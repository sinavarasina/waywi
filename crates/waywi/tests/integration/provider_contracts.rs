use crate::support::temp_dir;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use waywi::capabilities::{Capabilities, CapabilitiesExt, Capability};
use waywi::desktop::{
    SpawnOptions, XdgIconLookup, filter_launcher_entries, parse_desktop_entry,
    scan_desktop_entries_in, search_desktop_entries, spawn_with,
};
use waywi::input::KeyboardLayoutInfo;
use waywi::system::cpu::CpuCounters;
use waywi::system::disk::{DiskSampler, parse_proc_diskstats, parse_proc_mounts};
use waywi::system::gpu::amd::parse_pp_dpm_active_mhz;
use waywi::system::gpu::intel::parse_drm_fdinfo_engines;
use waywi::system::gpu::nvidia::parse_nvidia_gpu_info;
use waywi::system::gpu::{GpuVendor, read_gpus_from};
use waywi::system::hardware::{
    VCP_LUMINANCE, decode_ddc_vcp_reply, encode_ddc_get_vcp, encode_ddc_set_vcp,
    read_backlights_from, read_sensors_from,
};
use waywi::system::memory::{ByteSize, parse_meminfo};
use waywi::system::network::{NetInterfaceKind, NetLinkState, NetworkSampler, parse_proc_net_dev};
use waywi::system::os::{parse_loadavg, parse_os_release, parse_uptime};
use waywi::system::privacy::{
    PipeWireNodeProps, PrivacyAccessKind, PrivacyAccessSource, classify_pipewire_node,
    scan_proc_fd_from,
};
use waywi::system::{DataRate, SystemProviders};

#[test]
fn cpu_delta_math_handles_zero_and_saturated_cases() {
    let c0 = CpuCounters {
        user: 100,
        nice: 0,
        system: 50,
        idle: 850,
        iowait: 0,
        irq: 0,
        softirq: 0,
        steal: 0,
    };
    let c1 = CpuCounters {
        user: 200,
        nice: 0,
        system: 150,
        idle: 1650,
        iowait: 0,
        irq: 0,
        softirq: 0,
        steal: 0,
    };
    assert_eq!(c0.utilization_since(c0), 0.0);
    // delta total = 1000, delta idle = 800 -> active = 20%
    let pct = c1.utilization_since(c0);
    assert!((pct - 20.0).abs() < 0.01, "expected ~20%, got {pct}");
}

#[test]
fn meminfo_parser_computes_consistent_used_bytes() {
    let sample = "\
MemTotal:       16384000 kB
MemFree:         2000000 kB
MemAvailable:    8192000 kB
Buffers:          500000 kB
Cached:          4000000 kB
SwapTotal:       4194304 kB
SwapFree:        3145728 kB
";
    let snap = parse_meminfo(sample, None).expect("valid meminfo");
    assert_eq!(snap.total, ByteSize::from_kib(16_384_000));
    assert_eq!(snap.available, ByteSize::from_kib(8_192_000));
    assert_eq!(snap.used, ByteSize::from_kib(8_192_000));
    assert_eq!(snap.swap_total, ByteSize::from_kib(4_194_304));
    assert_eq!(snap.swap_used, ByteSize::from_kib(1_048_576));
}

#[test]
fn os_release_parser_extracts_clean_fields() {
    let txt = r#"
NAME="Arch Linux"
PRETTY_NAME="Arch Linux"
ID=arch
VERSION_ID="2026.11"
"#;
    let info = parse_os_release(txt);
    assert_eq!(info.name.as_deref(), Some("Arch Linux"));
    assert_eq!(info.id.as_deref(), Some("arch"));
    assert_eq!(info.version_id.as_deref(), Some("2026.11"));
}

#[test]
fn system_providers_smoke_contracts() {
    let mut sys = SystemProviders::new();

    // First call sets baseline; second call yields real delta on Linux `/proc/stat`.
    let _first = sys.sample_cpu().expect("cpu baseline");
    let second = sys.sample_cpu().expect("cpu delta");
    if second.logical_cores > 0 {
        assert!((0.0..=100.0).contains(&second.total_percent));
    }

    let mem = sys.sample_memory().expect("memory snapshot");
    assert!(mem.total.as_bytes() > 0);
    assert!(mem.used <= mem.total);

    let t0 = sys.sample_time();
    let t1 = sys.sample_time();
    assert!(t1.monotonic >= t0.monotonic);
}

#[test]
fn capabilities_report_matches_compile_time_features() {
    let caps = Capabilities::from_compile_features();
    assert_eq!(
        caps.has(Capability::SoftwareRenderer),
        cfg!(feature = "renderer-software")
    );
    assert_eq!(
        caps.has(Capability::GpuRenderer),
        cfg!(feature = "renderer-gpu")
    );
    assert_eq!(caps.has(Capability::Text), cfg!(feature = "text"));
    assert_eq!(caps.has(Capability::ImagePng), cfg!(feature = "image-png"));
    assert_eq!(caps.has(Capability::ImageSvg), cfg!(feature = "image-svg"));
    assert_eq!(caps.has(Capability::ImageGif), cfg!(feature = "image-gif"));
    assert_eq!(
        caps.has(Capability::ImageWebp),
        cfg!(feature = "image-webp")
    );
    assert_eq!(caps.has(Capability::Animation), cfg!(feature = "animation"));
    assert_eq!(caps.has(Capability::Dbus), cfg!(feature = "dbus"));
    assert_eq!(caps.has(Capability::PipeWire), cfg!(feature = "pipewire"));
    assert_eq!(
        caps.has(Capability::PulseAudio),
        cfg!(feature = "pulseaudio")
    );
    assert_eq!(caps.has(Capability::Alsa), cfg!(feature = "alsa"));
    assert_eq!(
        caps.has(Capability::AudioPlayback),
        cfg!(any(
            feature = "audio-playback",
            feature = "pipewire",
            feature = "pulseaudio",
            feature = "alsa"
        ))
    );
    assert_eq!(
        caps.has(Capability::Accessibility),
        cfg!(feature = "accessibility")
    );
    assert_eq!(
        caps.has(Capability::ControlIpc),
        cfg!(feature = "control-ipc")
    );
    // Compositor IPC, portal global shortcuts & Wayland capabilities are session-probed at connection startup:
    assert!(!caps.has(Capability::Wayland));
    assert!(!caps.has(Capability::HyprlandIpc));
    assert!(!caps.has(Capability::SwayIpc));
    assert!(!caps.has(Capability::GlobalShortcuts));
    assert!(!caps.has(Capability::Clipboard));
    assert!(!caps.has(Capability::IdleNotify));
    assert!(!caps.has(Capability::KeyboardLayout));
}

#[cfg(feature = "dbus")]
#[test]
fn dbus_value_conversions_are_safe() {
    use waywi::dbus::{DbusValue, MprisPlaybackStatus, MprisSnapshot};
    assert_eq!(
        DbusValue::String("Playing".into()).as_str(),
        Some("Playing")
    );
    assert_eq!(
        DbusValue::ObjectPath("/org/example/Obj".into()).as_object_path(),
        Some("/org/example/Obj")
    );
    assert_eq!(
        DbusValue::ObjectPath("/org/example/Obj".into()).as_str(),
        Some("/org/example/Obj")
    );
    assert_eq!(DbusValue::Bool(true).as_bool(), Some(true));
    assert_eq!(DbusValue::I32(-7).as_i32(), Some(-7));
    assert_eq!(DbusValue::I32(-7).as_i64(), Some(-7));
    assert_eq!(DbusValue::I32(-7).as_u32(), None);
    assert_eq!(DbusValue::U32(42).as_u32(), Some(42));
    assert_eq!(DbusValue::U32(42).as_u64(), Some(42));
    assert_eq!(DbusValue::U64(42).as_i64(), Some(42));
    assert_eq!(DbusValue::I64(-1).as_u64(), None);
    let prop = DbusValue::Struct(vec![
        DbusValue::String("CPUWeight".into()),
        DbusValue::variant(DbusValue::U64(200)),
    ]);
    let fields = prop.as_struct().expect("struct fields");
    assert_eq!(fields[0].as_str(), Some("CPUWeight"));
    assert_eq!(fields[1].as_u64(), Some(200));
    assert_eq!(fields[1].as_variant(), Some(&DbusValue::U64(200)));

    let mpris = MprisSnapshot {
        service_name: "org.mpris.MediaPlayer2.playerctld".into(),
        status: MprisPlaybackStatus::Playing,
        title: Some("Track".into()),
        artist: Some("Artist".into()),
        album: None,
        ..Default::default()
    };
    assert_eq!(mpris.status, MprisPlaybackStatus::Playing);
}

#[test]
fn gpu_vendor_sysfs_and_parsers_work_deterministically() {
    let dir = temp_dir::TestTempDir::new("gpu");
    let drm = dir.path().join("drm");
    let nv_proc = dir.path().join("nvidia_gpus");

    // Connector directory (must be ignored by DRM card discovery)
    std::fs::create_dir_all(drm.join("card0-DP-1")).unwrap();

    // AMD card0 + hwmon
    let amd_dev = drm.join("card0/device");
    let amd_hwmon = amd_dev.join("hwmon/hwmon0");
    std::fs::create_dir_all(&amd_hwmon).unwrap();
    std::fs::write(amd_dev.join("vendor"), "0x1002\n").unwrap();
    std::fs::write(amd_dev.join("device"), "0x73df\n").unwrap();
    std::fs::write(amd_dev.join("gpu_busy_percent"), "42\n").unwrap();
    std::fs::write(amd_dev.join("mem_info_vram_used"), "2147483648\n").unwrap();
    std::fs::write(amd_dev.join("mem_info_vram_total"), "17179869184\n").unwrap();
    std::fs::write(amd_dev.join("pp_dpm_sclk"), "0: 500Mhz \n1: 2150Mhz *\n").unwrap();
    std::fs::write(amd_hwmon.join("name"), "amdgpu\n").unwrap();
    std::fs::write(amd_hwmon.join("temp1_label"), "edge\n").unwrap();
    std::fs::write(amd_hwmon.join("temp1_input"), "51000\n").unwrap();
    std::fs::write(amd_hwmon.join("temp2_label"), "junction\n").unwrap();
    std::fs::write(amd_hwmon.join("temp2_input"), "63000\n").unwrap();
    std::fs::write(amd_hwmon.join("power1_average"), "45500000\n").unwrap();
    std::fs::write(amd_hwmon.join("fan1_input"), "1450\n").unwrap();
    std::fs::write(amd_hwmon.join("freq1_label"), "sclk\n").unwrap();
    std::fs::write(amd_hwmon.join("freq1_input"), "2150000000\n").unwrap();

    // Intel card1 (i915)
    let intel_card = drm.join("card1");
    std::fs::create_dir_all(intel_card.join("device")).unwrap();
    std::fs::write(intel_card.join("device/vendor"), "0x8086\n").unwrap();
    std::fs::write(intel_card.join("gt_cur_freq_mhz"), "1150\n").unwrap();

    // NVIDIA card2 + /proc/driver/nvidia model metadata
    let nv_dev = drm.join("card2/device");
    std::fs::create_dir_all(&nv_dev).unwrap();
    std::fs::write(nv_dev.join("vendor"), "0x10de\n").unwrap();
    std::fs::create_dir_all(nv_proc.join("0000:01:00.0")).unwrap();
    std::fs::write(
        nv_proc.join("0000:01:00.0/information"),
        "Model:\t\t NVIDIA GeForce RTX 4070\nIRQ:\t\t 16\n",
    )
    .unwrap();

    let snap = read_gpus_from(&drm, &nv_proc, Instant::now());
    assert_eq!(snap.gpus.len(), 3);

    let amd = &snap.gpus[0];
    assert_eq!(amd.card_name, "card0");
    assert_eq!(amd.vendor, GpuVendor::Amd);
    assert_eq!(amd.pci_vendor_id, Some(0x1002));
    assert_eq!(amd.utilization_percent, Some(42.0));
    assert_eq!(amd.vram_used, Some(ByteSize::from_bytes(2_147_483_648)));
    assert_eq!(amd.vram_total, Some(ByteSize::from_bytes(17_179_869_184)));
    assert_eq!(amd.core_clock_mhz, Some(2150));
    assert_eq!(amd.temperature_celsius, Some(51.0));
    assert_eq!(amd.hotspot_celsius, Some(63.0));
    assert_eq!(amd.power_watts, Some(45.5));
    assert_eq!(amd.fan_rpm, Some(1450));

    let intel = &snap.gpus[1];
    assert_eq!(intel.vendor, GpuVendor::Intel);
    assert_eq!(intel.core_clock_mhz, Some(1150));
    assert_eq!(intel.utilization_percent, None);

    let nv = &snap.gpus[2];
    assert_eq!(nv.vendor, GpuVendor::Nvidia);
    assert_eq!(nv.model_name.as_deref(), Some("NVIDIA GeForce RTX 4070"));
    assert_eq!(nv.utilization_percent, None);

    assert_eq!(
        parse_pp_dpm_active_mhz("0: 500Mhz *\n1: 2725Mhz \n"),
        Some(500)
    );
    let engines = parse_drm_fdinfo_engines(
        "drm-driver:\ti915\ndrm-engine-render:\t1234567 ns\ndrm-engine-copy:\t890 ns\n",
    );
    assert_eq!(engines.get("render"), Some(&1_234_567));
    assert_eq!(engines.get("copy"), Some(&890));
    assert_eq!(
        parse_nvidia_gpu_info("Model: \t NVIDIA RTX A2000\n"),
        Some("NVIDIA RTX A2000".to_owned())
    );
}

#[test]
fn disk_mounts_diskstats_and_sampler_compute_clean_deltas() {
    let mounts_txt = "\
/dev/nvme0n1p4 / btrfs rw,noatime 0 0
/dev/nvme0n1p4 /\\040My\\040Drive ext4 rw 0 0
proc /proc proc rw 0 0
tmpfs /run tmpfs rw 0 0
192.168.1.5:/share /mnt/nas nfs4 rw 0 0
";
    let entries = parse_proc_mounts(mounts_txt);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].mount_point, PathBuf::from("/"));
    assert_eq!(entries[1].mount_point, PathBuf::from("/ My Drive"));

    let s0 = "\
   7       0 loop0 0 0 0 0 0 0 0 0 0 0 0
 259       0 nvme0n1 100 0 2000 10 50 0 1000 5 0 0 0
 259       1 nvme0n1p1 100 0 2000 10 50 0 1000 5 0 0 0
";
    let s1 = "\
   7       0 loop0 0 0 0 0 0 0 0 0 0 0 0
 259       0 nvme0n1 300 0 6000 20 150 0 5000 15 0 0 0
 259       1 nvme0n1p1 300 0 6000 20 150 0 5000 15 0 0 0
";
    let parsed = parse_proc_diskstats(s0);
    assert_eq!(parsed.len(), 2);
    assert!(parsed[0].is_whole_disk);
    assert!(!parsed[1].is_whole_disk);

    let mut sampler = DiskSampler::new();
    let t0 = Instant::now();
    let snap0 = sampler.feed_snapshot(Vec::new(), s0, t0);
    assert_eq!(snap0.total_read_rate, DataRate::ZERO);

    // After 2s: +4000 read sectors (2,048,000 B -> 1,024,000 B/s), +4000 write sectors,
    // without double-counting partition `nvme0n1p1`.
    let snap1 = sampler.feed_snapshot(Vec::new(), s1, t0 + Duration::from_secs(2));
    assert!((snap1.total_read_rate.as_bytes_per_sec() - 1_024_000.0).abs() < 1.0);
    assert!((snap1.total_write_rate.as_bytes_per_sec() - 1_024_000.0).abs() < 1.0);
    assert!((snap1.io[0].read_iops - 100.0).abs() < 0.01);
    assert!((snap1.io[0].write_iops - 50.0).abs() < 0.01);
}

#[test]
fn network_sampler_excludes_loopback_and_reads_sysfs_links() {
    let dir = temp_dir::TestTempDir::new("net");
    let base = dir.path();
    std::fs::create_dir_all(base.join("wlan0/wireless")).unwrap();
    std::fs::write(base.join("wlan0/operstate"), "up\n").unwrap();
    std::fs::write(base.join("wlan0/carrier"), "1\n").unwrap();
    std::fs::create_dir_all(base.join("enp9s0")).unwrap();
    std::fs::write(base.join("enp9s0/operstate"), "down\n").unwrap();
    std::fs::write(base.join("enp9s0/speed"), "-1\n").unwrap();

    let n0 = "\
Inter-|   Receive                                                |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed
    lo: 1000 10 0 0 0 0 0 0 1000 10 0 0 0 0 0 0
enp9s0: 2000 20 0 0 0 0 0 0 500 5 0 0 0 0 0 0
 wlan0: 10000 100 0 0 0 0 0 0 4000 40 0 0 0 0 0 0
";
    let n1 = "\
Inter-|   Receive                                                |  Transmit
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed
    lo: 99999 999 0 0 0 0 0 0 99999 999 0 0 0 0 0 0
enp9s0: 2000 20 0 0 0 0 0 0 500 5 0 0 0 0 0 0
 wlan0: 14000 120 0 0 0 0 0 0 6000 50 0 0 0 0 0 0
";
    assert_eq!(parse_proc_net_dev(n0).len(), 3);

    let mut sampler = NetworkSampler::new();
    let t0 = Instant::now();
    let _ = sampler.feed_proc_net_dev(n0, base, t0);
    let snap = sampler.feed_proc_net_dev(n1, base, t0 + Duration::from_secs(2));

    // Loopback excluded from total rates -> total reflects wlan0 (+4000 rx / 2s = 2000, +2000 tx / 2s = 1000)
    assert!((snap.total_rx_bytes_per_sec - 2000.0).abs() < 0.01);
    assert!((snap.total_tx_bytes_per_sec - 1000.0).abs() < 0.01);

    let wlan = snap.interfaces.iter().find(|i| i.name == "wlan0").unwrap();
    assert_eq!(wlan.kind, NetInterfaceKind::Wifi);
    assert_eq!(wlan.link_state, NetLinkState::Up);
    assert_eq!(wlan.carrier, Some(true));

    let eth = snap.interfaces.iter().find(|i| i.name == "enp9s0").unwrap();
    assert_eq!(eth.kind, NetInterfaceKind::Ethernet);
    assert_eq!(eth.link_state, NetLinkState::Down);
    assert_eq!(eth.link_speed_mbps, None);
}

#[test]
fn hwmon_sensors_uptime_and_live_system_providers_contracts() {
    let dir = temp_dir::TestTempDir::new("hwmon");
    let base = dir.path();
    let hw0 = base.join("hwmon0");
    std::fs::create_dir_all(&hw0).unwrap();
    std::fs::write(hw0.join("name"), "k10temp\n").unwrap();
    std::fs::write(hw0.join("temp1_label"), "Tctl\n").unwrap();
    std::fs::write(hw0.join("temp1_input"), "54250\n").unwrap();
    std::fs::write(hw0.join("temp1_crit"), "95000\n").unwrap();

    let sensors = read_sensors_from(base).unwrap();
    assert_eq!(sensors.len(), 1);
    assert_eq!(sensors[0].hwmon_name, "k10temp");
    assert_eq!(sensors[0].label, "Tctl");
    assert!((sensors[0].celsius - 54.25).abs() < 0.01);
    assert_eq!(sensors[0].critical_celsius, Some(95.0));

    let (up, idle) = parse_uptime("86828.50 991136.00\n").unwrap();
    assert!((up.as_secs_f64() - 86828.50).abs() < 0.01);
    assert!((idle.as_secs_f64() - 991136.00).abs() < 0.01);

    let load = parse_loadavg("1.11 0.83 1.09 5/1210 2582113\n").unwrap();
    assert!((load.one - 1.11).abs() < 0.001);
    assert_eq!(load.running_tasks, 5);
    assert_eq!(load.total_tasks, 1210);

    let mut sys = SystemProviders::new();
    let up_live = sys.uptime().expect("/proc/uptime readable");
    assert!(up_live.uptime > Duration::ZERO);
    let _gpus_live = sys.sample_gpu().expect("gpu snapshot");
    let _disk_live = sys.sample_disk().expect("disk snapshot");
    let net_live = sys.sample_network().expect("network snapshot");
    assert!(!net_live.interfaces.is_empty());
}

#[test]
fn backlight_sysfs_and_ddc_packet_codec_contracts() {
    let dir = temp_dir::TestTempDir::new("backlight");
    let dev = dir.path().join("amdgpu_bl1");
    std::fs::create_dir_all(&dev).unwrap();
    std::fs::write(dev.join("max_brightness"), "255\n").unwrap();
    std::fs::write(dev.join("actual_brightness"), "128\n").unwrap();
    std::fs::write(dev.join("brightness"), "128\n").unwrap();
    std::fs::write(dev.join("type"), "raw\n").unwrap();

    let backlights = read_backlights_from(dir.path()).unwrap();
    assert_eq!(backlights.len(), 1);
    assert_eq!(backlights[0].name, "amdgpu_bl1");
    assert_eq!(backlights[0].max_brightness, 255);
    assert!((backlights[0].percent() - (128.0 / 255.0) * 100.0).abs() < 0.1);
    assert_eq!(backlights[0].device_type.as_deref(), Some("raw"));

    let get_pkt = encode_ddc_get_vcp(VCP_LUMINANCE);
    assert_eq!(get_pkt[0], 0x51);
    assert_eq!(get_pkt[3], VCP_LUMINANCE);
    let set_pkt = encode_ddc_set_vcp(VCP_LUMINANCE, 75);
    assert_eq!(set_pkt[0], 0x51);
    assert_eq!(set_pkt[5], 75);

    let mut reply = [
        0x6E,
        0x88,
        0x02,
        0x00,
        VCP_LUMINANCE,
        0x00,
        0x00,
        100,
        0x00,
        65,
        0x00,
    ];
    let mut chk = 0x50u8;
    for &b in &reply[..10] {
        chk ^= b;
    }
    reply[10] = chk;
    assert_eq!(decode_ddc_vcp_reply(&reply, VCP_LUMINANCE), Some((65, 100)));
    reply[10] ^= 0x01;
    assert_eq!(decode_ddc_vcp_reply(&reply, VCP_LUMINANCE), None);
}

#[test]
fn privacy_classifiers_and_proc_fd_scanner_contracts() {
    let cam = classify_pipewire_node(PipeWireNodeProps {
        media_class: "Video/Source",
        media_role: Some("Camera"),
        node_name: Some("v4l2_input.pci-0000"),
        media_name: Some("Integrated Camera"),
        app_name: Some("obs"),
        device_api: Some("v4l2"),
        pid: Some(4242),
        is_running: true,
        ..Default::default()
    })
    .expect("running video source classified");
    assert_eq!(cam.kind, PrivacyAccessKind::Camera);
    assert_eq!(cam.source, PrivacyAccessSource::PipeWire);
    assert_eq!(cam.app_name, "obs");

    let share = classify_pipewire_node(PipeWireNodeProps {
        media_class: "Stream/Input/Video",
        media_role: Some("Screen"),
        node_name: Some("xdg-desktop-portal-wlr"),
        media_name: Some("Screen Cast"),
        app_name: Some("chromium"),
        pid: Some(1337),
        is_running: true,
        ..Default::default()
    })
    .expect("screencast stream classified");
    assert_eq!(share.kind, PrivacyAccessKind::ScreenShare);

    assert!(
        classify_pipewire_node(PipeWireNodeProps {
            media_class: "Video/Source",
            node_name: Some("cam"),
            app_name: Some("app"),
            is_running: false,
            ..Default::default()
        })
        .is_none()
    );

    let proc_dir = temp_dir::TestTempDir::new("proc");
    let pid_dir = proc_dir.path().join("99901");
    let fd_dir = pid_dir.join("fd");
    std::fs::create_dir_all(&fd_dir).unwrap();
    std::fs::write(pid_dir.join("comm"), "firefox\n").unwrap();
    std::os::unix::fs::symlink("/dev/video0", fd_dir.join("11")).unwrap();
    std::os::unix::fs::symlink("/dev/snd/pcmC0D0c", fd_dir.join("12")).unwrap();

    let entries = scan_proc_fd_from(proc_dir.path(), 1);
    assert_eq!(entries.len(), 2);
    assert!(
        entries
            .iter()
            .any(|e| e.kind == PrivacyAccessKind::Camera && e.app_name == "firefox")
    );
    assert!(
        entries
            .iter()
            .any(|e| e.kind == PrivacyAccessKind::Microphone
                && e.device_path.as_deref() == Some("/dev/snd/pcmC0D0c"))
    );
}

#[test]
fn desktop_entry_icon_lookup_keyboard_layout_and_sfx_preset_contracts() {
    let dir = temp_dir::TestTempDir::new("desktop");
    let apps_dir = dir.path().join("applications");
    let icons_dir = dir.path().join("icons");
    let svg_dir = icons_dir.join("CustomTheme/scalable/apps");
    std::fs::create_dir_all(&apps_dir).unwrap();
    std::fs::create_dir_all(&svg_dir).unwrap();
    std::fs::write(
        icons_dir.join("CustomTheme/index.theme"),
        "[Icon Theme]\nName=CustomTheme\nDirectories=scalable/apps\n\n[scalable/apps]\nSize=48\nType=Scalable\nMinSize=16\nMaxSize=512\n",
    )
    .unwrap();
    let expected_icon = svg_dir.join("waywi-demo.webp");
    std::fs::write(&expected_icon, b"RIFF....WEBP").unwrap();

    let desktop_file = apps_dir.join("org.waywi.Demo.desktop");
    let work_dir = dir.path().join("work");
    std::fs::create_dir_all(&work_dir).unwrap();
    let bin_dir = dir.path().join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let try_bin = bin_dir.join("waywi-demo-check");
    std::fs::write(&try_bin, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&try_bin).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&try_bin, perms).unwrap();
    }

    std::fs::write(
        &desktop_file,
        format!(
            "[Desktop Entry]\nType=Application\nName=WayWi Demo\nExec=/usr/bin/waywi-demo --flag %u %i\nTryExec={}\nPath={}\nIcon=waywi-demo\nKeywords=demo;launcher;\nStartupWMClass=WayWiDemo\n",
            try_bin.display(),
            work_dir.display()
        ),
    )
    .unwrap();
    let term_file = apps_dir.join("org.waywi.TermTool.desktop");
    std::fs::write(
        &term_file,
        "[Desktop Entry]\nType=Application\nName=Term Tool\nExec=htop -C\nTerminal=true\nTryExec=/definitely/missing/waywi-binary\n",
    )
    .unwrap();

    let scanned = scan_desktop_entries_in(std::slice::from_ref(&apps_dir));
    assert_eq!(scanned.len(), 2);
    assert_eq!(filter_launcher_entries(&scanned).len(), 1);
    let hits = search_desktop_entries(&scanned, "launcher");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].entry.id, "org.waywi.Demo.desktop");

    let parsed = parse_desktop_entry(
        &std::fs::read_to_string(&desktop_file).unwrap(),
        "org.waywi.Demo.desktop",
        &desktop_file,
    )
    .expect("valid desktop entry");
    assert!(parsed.try_exec_available());
    assert_eq!(parsed.working_dir.as_deref(), Some(work_dir.as_path()));
    assert_eq!(
        parsed.exec_argv().unwrap(),
        vec!["/usr/bin/waywi-demo", "--flag", "--icon", "waywi-demo"]
    );

    let term_parsed = parse_desktop_entry(
        &std::fs::read_to_string(&term_file).unwrap(),
        "org.waywi.TermTool.desktop",
        &term_file,
    )
    .expect("valid terminal desktop entry");
    assert!(!term_parsed.try_exec_available());
    assert_eq!(
        term_parsed.terminal_argv(Some("alacritty")).unwrap(),
        vec!["alacritty", "-e", "htop", "-C"]
    );
    assert!(
        spawn_with(
            "true",
            std::iter::empty::<&str>(),
            &SpawnOptions::new().working_dir(&work_dir),
        )
        .is_ok()
    );

    let mut lookup = XdgIconLookup::with_dirs(vec![icons_dir], "CustomTheme");
    assert_eq!(lookup.resolve("waywi-demo", 48), Some(expected_icon));

    let kbd =
        KeyboardLayoutInfo::from_layouts(vec!["English (US)".to_owned(), "Japanese".to_owned()], 0);
    assert_eq!(kbd.short_label(), "US");
}

#[cfg(any(
    feature = "pipewire",
    feature = "pulseaudio",
    feature = "alsa",
    feature = "audio-playback"
))]
#[test]
fn audio_player_presets_and_cache_contracts() {
    use waywi::audio::{AudioPlayer, SoundData, SoundPlay, SoundPreset};

    let click = SoundData::from_preset(SoundPreset::Click);
    assert_eq!(click.channels, 2);
    assert!(!click.samples.is_empty());
    let player = AudioPlayer::new();
    let a = player.load_preset(SoundPreset::DragTick);
    let b = player.load_preset(SoundPreset::DragTick);
    assert_eq!(a.id, b.id);
    let _play_asset: SoundPlay = a.into();
    let _play_scaled: SoundPlay = (a, 0.75).into();
    let _play_preset: SoundPlay = SoundPreset::Hover.into();
    assert!(player.unload(a));
    assert!(!player.unload(a));
    player.clear_cache();
}

#[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
#[test]
fn audio_volume_and_orthogonal_target_contracts() {
    use waywi::audio::{
        AudioChannelPosition, AudioDirection, AudioPortTarget, AudioTarget, AudioVolume,
    };

    let vol = AudioVolume {
        linear: 0.8,
        channels: vec![0.8, 0.4],
        channel_map: vec![
            AudioChannelPosition::FrontLeft,
            AudioChannelPosition::FrontRight,
        ],
        db: Some(-1.9),
        muted: false,
    };
    assert_eq!(vol.channel_count(), 2);
    assert!((vol.percent() - 80.0).abs() < 0.01);
    assert!(vol.balance().is_some_and(|b| b < 0.0));
    assert_ne!(AudioTarget::DefaultSink, AudioTarget::DefaultSource);
    assert_ne!(AudioPortTarget::Sink(1), AudioPortTarget::Source(1));
    assert_ne!(AudioDirection::Output, AudioDirection::Input);
}

#[cfg(feature = "dbus")]
#[test]
fn dbus_client_subhandles_and_options_contracts() {
    use waywi::dbus::{
        AvahiServiceEntry, BluetoothAgentReply, DbusActionLane, DbusActionReply, DbusBus,
        DbusClient, HotspotOptions, NmSecretAgentReply, OutgoingNotification, PackageKitUpdate,
        PolkitAgentReply, PolkitAuthResult, PortalBackgroundOptions, PortalFileChooserOptions,
        PortalInhibitFlags, PortalOpenUriOptions, PortalPersistMode, PortalReply,
        PortalRestoreToken, PortalScreenCastCapabilities, PortalScreenCastCursorMode,
        PortalScreenCastOptions, PortalScreenCastSourceType, PortalScreenshotOptions, PowerAction,
        TrayMenuLayout, UDisksFormatOptions, UDisksMountOptions, WifiConnectOptions,
        WifiEnterpriseOptions,
    };

    let client = DbusClient::new();
    assert!(client.mpris().cached_snapshots().is_none());
    assert!(client.nm().cached_snapshot().is_none());
    assert!(client.bluetooth().cached_snapshot().is_none());
    assert!(client.udisks().cached_snapshot().is_none());
    assert!(client.logind().cached_snapshot().is_none());
    assert!(client.tray().cached_items().is_none());
    assert!(client.power_profiles().cached_snapshot().is_none());
    assert!(client.upower().cached_snapshot().is_none());
    assert!(client.modem().cached_snapshot().is_none());
    assert!(client.sensors().cached_snapshot().is_none());
    assert!(client.systemd().cached_snapshot(DbusBus::Session).is_none());
    assert!(client.systemd().cached_snapshot(DbusBus::System).is_none());
    assert!(client.timedate().cached_snapshot().is_none());
    assert!(client.accounts().cached_snapshot().is_none());
    assert!(client.gamemode().cached_snapshot().is_none());
    assert!(client.fwupd().cached_snapshot().is_none());
    assert!(client.kdeconnect().cached_snapshot().is_none());
    assert!(client.colord().cached_snapshot().is_none());
    let _ = client.notifications().capabilities();
    let _ = client.portal();
    let _ = client.screensaver();
    let _ = client.geoclue();
    let _ = client.polkit();
    let _ = client.hostname();
    let _ = client.locale();
    let _ = client.fprint();
    let _ = client.secrets();
    let _ = client.packagekit();
    let _ = client.avahi();
    client.trim_cache();

    // Validation contracts reject invalid inputs synchronously before scheduling D-Bus lanes.
    assert!(
        client
            .mpris()
            .set_rate("org.mpris.MediaPlayer2.test", 0.0)
            .is_err()
    );
    assert!(
        client
            .mpris()
            .open_uri("org.mpris.MediaPlayer2.test", "")
            .is_err()
    );
    assert!(client.nm().start_hotspot(&HotspotOptions::new("")).is_err());
    assert!(
        client
            .nm()
            .reply_secret_agent(999, NmSecretAgentReply::Cancelled)
            .is_err()
    );
    assert!(
        client
            .polkit()
            .reply("missing-cookie", PolkitAgentReply::Cancel)
            .is_err()
    );
    assert!(client.systemd().start_unit(DbusBus::Session, "").is_err());
    assert!(client.timedate().set_timezone("", false).is_err());
    assert!(
        client
            .bluetooth()
            .connect_profile("/org/bluez/hci0/dev_00", "")
            .is_err()
    );
    assert!(
        client
            .udisks()
            .format_block(
                "/org/freedesktop/UDisks2/block_devices/sdb1",
                &UDisksFormatOptions::new("")
            )
            .is_err()
    );
    assert!(
        client
            .portal()
            .open_uri("", &PortalOpenUriOptions::new())
            .is_err()
    );
    assert!(
        client
            .portal()
            .screencast_open_pipewire_remote_blocking("not-a-valid-path")
            .is_err()
    );
    assert!(client.polkit().check_authorization("", false).is_err());
    assert!(
        client
            .avahi()
            .browse_services("", "", std::time::Duration::from_secs(1))
            .is_err()
    );
    assert!(client.tray().menu_layout("", "/MenuBar").is_err());
    assert!(
        client
            .tray()
            .about_to_show("org.example.App", "bad", 0)
            .is_err()
    );
    assert!(client.fwupd().verify_device("").is_err());
    assert!(client.kdeconnect().ping("", "hi").is_err());

    let wifi = WifiConnectOptions::new()
        .password("secret")
        .hidden(true)
        .enterprise(WifiEnterpriseOptions::new("peap", "user@corp"));
    assert!(wifi.hidden);
    assert!(wifi.enterprise.is_some());

    let mount = UDisksMountOptions::new().fs_type("ext4").interactive(false);
    assert!(!mount.interactive);
    assert_eq!(mount.fs_type.as_deref(), Some("ext4"));

    let _ = OutgoingNotification::new("Title").body("Body");
    let _ = PortalScreenshotOptions::new().interactive(true);
    let _ = PortalFileChooserOptions::new("Open");
    let _ = PortalBackgroundOptions::new().autostart(true);
    let sc_opts = PortalScreenCastOptions::new()
        .types(PortalScreenCastSourceType::MONITOR | PortalScreenCastSourceType::WINDOW)
        .multiple(true)
        .cursor_mode(PortalScreenCastCursorMode::Embedded)
        .persist_mode(PortalPersistMode::UntilRevoked)
        .restore_token("opaque-token");
    assert!(sc_opts.multiple);
    assert_eq!(sc_opts.persist_mode, PortalPersistMode::UntilRevoked);
    let tok_dbg = format!("{:?}", PortalRestoreToken::new("opaque-token"));
    assert!(!tok_dbg.contains("opaque-token"));
    let caps = PortalScreenCastCapabilities::default();
    assert!(!caps.supports_persistence());
    let _ = DbusActionLane::Portal;
    let _ = DbusActionLane::System;
    assert_eq!(
        DbusActionReply::from(PortalReply::Screenshot(None)),
        DbusActionReply::Portal(Box::new(PortalReply::Screenshot(None)))
    );
    assert_eq!(DbusActionReply::from(true), DbusActionReply::Bool(true));
    assert_eq!(
        DbusActionReply::from(PolkitAuthResult::default()),
        DbusActionReply::PolkitAuth(Box::default())
    );
    assert_eq!(
        DbusActionReply::from(TrayMenuLayout::default()),
        DbusActionReply::TrayMenu(Box::default())
    );
    let _ = DbusActionReply::PackageUpdates(Vec::<PackageKitUpdate>::new());
    let _ = DbusActionReply::AvahiServices(Vec::<AvahiServiceEntry>::new());
    assert!(PortalInhibitFlags::IDLE.contains(PortalInhibitFlags::IDLE));

    assert_eq!(DbusActionReply::default(), DbusActionReply::Unit);
    assert_ne!(PowerAction::Suspend, PowerAction::Reboot);
    let _ = BluetoothAgentReply::Reject;
}

#[cfg(feature = "clipboard")]
#[test]
fn clipboard_privacy_hints_policies_and_outbound_markers_contracts() {
    use waywi::clipboard::{
        Clipboard, ClipboardPrivacyHint, ClipboardSelection, ClipboardSensitivePolicy,
        ClipboardSnapshot, ClipboardWatchOptions, MIME_AUTO_GENERATED_TYPE,
        MIME_CAN_INCLUDE_IN_HISTORY, MIME_CONCEALED_TYPE, MIME_EXCLUDE_FROM_MONITOR,
        MIME_KDE_PASSWORD_MANAGER_HINT, MIME_TRANSIENT_TYPE, classify_clipboard_privacy,
        is_metadata_mime, is_sensitive_clipboard_offer, select_preferred_mime,
        with_secret_privacy_hints,
    };

    let opts = ClipboardWatchOptions::new();
    assert_eq!(opts.selection, None);
    assert_eq!(
        opts.sensitive_policy,
        ClipboardSensitivePolicy::MetadataOnly
    );

    let custom = ClipboardWatchOptions::new()
        .selection(ClipboardSelection::Primary)
        .sensitive_policy(ClipboardSensitivePolicy::Ignore);
    assert_eq!(custom.selection, Some(ClipboardSelection::Primary));
    assert_eq!(custom.sensitive_policy, ClipboardSensitivePolicy::Ignore);

    let _sub_default = Clipboard::subscribe(|_| ());
    let _sub_with = Clipboard::subscribe_with(custom, |_| ());

    let kde_pw = vec![
        "text/plain;charset=utf-8".to_owned(),
        MIME_KDE_PASSWORD_MANAGER_HINT.to_owned(),
    ];
    assert_eq!(
        classify_clipboard_privacy(&kde_pw),
        Some(ClipboardPrivacyHint::PasswordManager)
    );
    assert!(is_sensitive_clipboard_offer(&kde_pw));
    assert_eq!(
        select_preferred_mime(&kde_pw),
        Some("text/plain;charset=utf-8")
    );

    let keepass = vec!["application/x-keepass-entry".to_owned()];
    assert_eq!(
        classify_clipboard_privacy(&keepass),
        Some(ClipboardPrivacyHint::PasswordManager)
    );

    let concealed = vec![MIME_CONCEALED_TYPE.to_owned(), "text/plain".to_owned()];
    assert_eq!(
        classify_clipboard_privacy(&concealed),
        Some(ClipboardPrivacyHint::Concealed)
    );

    for marker in [
        MIME_EXCLUDE_FROM_MONITOR,
        MIME_CAN_INCLUDE_IN_HISTORY,
        MIME_TRANSIENT_TYPE,
        MIME_AUTO_GENERATED_TYPE,
        "application/x-qt-windows-mime;value=\"ExcludeClipboardContentFromMonitorProcessing\"",
    ] {
        let offers = vec![marker.to_owned()];
        assert_eq!(
            classify_clipboard_privacy(&offers),
            Some(ClipboardPrivacyHint::ExcludeFromHistory),
            "expected ExcludeFromHistory for {marker}"
        );
        assert!(is_metadata_mime(marker));
        assert_eq!(select_preferred_mime(&offers), None);
    }

    let plain = vec![
        "text/plain;charset=utf-8".to_owned(),
        "image/png".to_owned(),
    ];
    assert_eq!(classify_clipboard_privacy(&plain), None);
    assert!(!is_sensitive_clipboard_offer(&plain));

    let mut outbound = vec![("text/plain;charset=utf-8".to_owned(), b"hunter2".to_vec())];
    with_secret_privacy_hints(&mut outbound);
    assert!(
        outbound
            .iter()
            .any(|(m, v)| m == MIME_KDE_PASSWORD_MANAGER_HINT && v == b"secret")
    );
    assert!(outbound.iter().any(|(m, _)| m == MIME_CONCEALED_TYPE));
    assert!(
        outbound
            .iter()
            .any(|(m, v)| m == MIME_EXCLUDE_FROM_MONITOR && v == b"1")
    );
    // Idempotent when called twice.
    let len_after_first = outbound.len();
    with_secret_privacy_hints(&mut outbound);
    assert_eq!(outbound.len(), len_after_first);

    let snap = ClipboardSnapshot {
        selection: ClipboardSelection::Clipboard,
        mime_types: kde_pw,
        text: None,
        bytes: Vec::new(),
        primary_mime: Some("text/plain;charset=utf-8".to_owned()),
        cleared: false,
        sensitive: true,
        privacy_hint: Some(ClipboardPrivacyHint::PasswordManager),
    };
    assert!(snap.is_sensitive());
}

#[cfg(feature = "dbus")]
#[test]
fn polkit1_types_subscriptions_and_validation_contracts() {
    use std::collections::HashMap;
    use waywi::dbus::{
        Dbus, DbusClient, PolkitAgentOptions, PolkitAgentReply, PolkitAuthResult,
        PolkitAuthorityFeatures, PolkitCheckFlags, PolkitIdentity, PolkitIdentityKind,
        PolkitImplicitAuthorization, PolkitSubject,
    };

    assert!(
        PolkitAuthorityFeatures::TEMPORARY_AUTHORIZATION
            .contains(PolkitAuthorityFeatures::TEMPORARY_AUTHORIZATION)
    );
    assert!(
        (PolkitCheckFlags::ALLOW_USER_INTERACTION | PolkitCheckFlags::ALWAYS_CHECK)
            .contains(PolkitCheckFlags::ALWAYS_CHECK)
    );
    assert_eq!(
        PolkitImplicitAuthorization::from_wire(5),
        PolkitImplicitAuthorization::Authorized
    );
    assert_eq!(
        PolkitImplicitAuthorization::from_wire(3),
        PolkitImplicitAuthorization::AuthenticationRequiredRetained
    );
    assert_eq!(
        PolkitImplicitAuthorization::from_wire(99),
        PolkitImplicitAuthorization::Unknown
    );

    let subj = PolkitSubject::current_process();
    assert!(matches!(subj, PolkitSubject::UnixProcess { pid, .. } if pid == std::process::id()));
    let sess = PolkitSubject::unix_session("42");
    assert_eq!(
        sess,
        PolkitSubject::UnixSession {
            session_id: "42".to_owned()
        }
    );
    let bus = PolkitSubject::system_bus_name(":1.55");
    assert_eq!(
        bus,
        PolkitSubject::SystemBusName {
            name: ":1.55".to_owned()
        }
    );

    let opts = PolkitAgentOptions::new()
        .subject(sess.clone())
        .locale("id_ID.UTF-8")
        .object_path("/org/example/PolkitAgent")
        .fallback(true);
    assert_eq!(opts.subject, Some(sess));
    assert_eq!(opts.locale.as_deref(), Some("id_ID.UTF-8"));
    assert_eq!(
        opts.object_path.as_deref(),
        Some("/org/example/PolkitAgent")
    );
    assert!(opts.fallback);

    let _sub_agent = Dbus::polkit_agent(|_| ());
    let _sub_agent_with = Dbus::polkit_agent_with(opts, |_| ());
    let _sub_authority = Dbus::polkit_authority(|_| ());

    let user = PolkitIdentity::unix_user(1000, Some("alice".to_owned()));
    assert_eq!(user.identity_kind(), PolkitIdentityKind::UnixUser);
    assert!(user.is_unix_user());
    assert_eq!(user.display_name(), Some("alice"));
    let group = PolkitIdentity::unix_group(27, Some("sudo".to_owned()));
    assert_eq!(group.identity_kind(), PolkitIdentityKind::UnixGroup);
    assert!(!group.is_unix_user());
    assert_eq!(group.display_name(), Some("sudo"));
    let netgroup = PolkitIdentity::unix_netgroup("admins");
    assert_eq!(netgroup.identity_kind(), PolkitIdentityKind::UnixNetgroup);
    assert_eq!(netgroup.display_name(), Some("admins"));

    let mut details = HashMap::new();
    details.insert("polkit.dismissed".to_owned(), "true".to_owned());
    details.insert(
        "polkit.temporary_authorization_id".to_owned(),
        "tmpauth1".to_owned(),
    );
    let res = PolkitAuthResult {
        is_authorized: false,
        is_challenge: false,
        details,
    };
    assert!(res.is_dismissed());
    assert!(res.is_temporary());
    assert_eq!(res.temporary_authorization_id(), Some("tmpauth1"));

    let client = DbusClient::new();
    let polkit = client.polkit();
    assert!(polkit.cached_authority().is_none());
    assert!(polkit.reply("missing", PolkitAgentReply::Cancel).is_err());
    assert!(polkit.start_session("missing", "root").is_err());
    assert!(polkit.authenticate("missing", "root", "pw").is_err());
    assert!(polkit.submit_response("missing", "otp").is_err());
    assert!(polkit.cancel("missing").is_err());
    assert!(polkit.cancel_check_authorization("").is_err());
    assert!(polkit.revoke_temporary_authorization_by_id("").is_err());
}

#[test]
fn system_boot_info_and_efi_parsers_contract() {
    use waywi::system::{
        BootInfo, EfiBootEntry, SystemProviders, parse_efi_load_option, parse_efi_u16_list_var,
        parse_efi_u16_var, parse_efi_utf16_var, read_boot_info_from,
    };

    let missing: BootInfo = read_boot_info_from(std::path::Path::new("/nonexistent/waywi-efi"));
    assert!(!missing.is_efi);
    assert!(missing.current_efi_entry().is_none());
    assert!(missing.next_efi_entry().is_none());

    // 4-byte efivarfs header + UTF-16LE "OK\0"
    assert_eq!(
        parse_efi_utf16_var(&[0x07, 0x00, 0x00, 0x00, b'O', 0, b'K', 0, 0, 0]).as_deref(),
        Some("OK")
    );
    assert_eq!(
        parse_efi_u16_var(&[0x06, 0x00, 0x00, 0x00, 0x05, 0x00]),
        Some(5)
    );
    assert_eq!(
        parse_efi_u16_list_var(&[0x07, 0x00, 0x00, 0x00, 0x01, 0x00, 0x02, 0x00]),
        vec![1, 2]
    );

    let mut raw_opt = vec![0x07, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00];
    for unit in "Arch".encode_utf16() {
        raw_opt.extend_from_slice(&unit.to_le_bytes());
    }
    raw_opt.extend_from_slice(&0u16.to_le_bytes());
    let entry: EfiBootEntry = parse_efi_load_option(0x0001, &raw_opt).unwrap();
    assert_eq!(entry.id, 1);
    assert!(entry.active);
    assert_eq!(entry.description, "Arch");

    let providers = SystemProviders::new();
    let _ = providers.boot_info();
}

#[cfg(feature = "dbus")]
#[test]
fn logind_boot_control_and_scheduled_shutdown_contracts() {
    use waywi::dbus::{
        DbusClient, LogindPowerCapabilities, LogindSnapshot, PowerActionSupport,
        ScheduledShutdownAction,
    };

    assert!(PowerActionSupport::from_logind_str("inhibited").is_inhibited());
    assert!(PowerActionSupport::from_logind_str("inhibited").is_supported());
    assert!(PowerActionSupport::from_logind_str("inhibited").needs_auth());
    assert!(!PowerActionSupport::from_logind_str("inhibitor-blocked").is_supported());
    assert!(PowerActionSupport::from_logind_str("inhibitor-blocked").is_inhibited());
    assert!(PowerActionSupport::from_logind_str("challenge-inhibitor-blocked").needs_auth());
    assert!(!PowerActionSupport::from_logind_str("challenge-inhibitor-blocked").is_supported());

    assert_eq!(
        ScheduledShutdownAction::PowerOff.as_logind_str(),
        "poweroff"
    );
    assert!(ScheduledShutdownAction::DryReboot.is_dry_run());
    assert_eq!(
        ScheduledShutdownAction::from_logind_str("dry-halt"),
        Some(ScheduledShutdownAction::DryHalt)
    );

    let caps = LogindPowerCapabilities::default();
    assert_eq!(
        caps.reboot_to_boot_loader_entry,
        PowerActionSupport::NotAvailable
    );
    assert_eq!(
        caps.reboot_to_boot_loader_menu,
        PowerActionSupport::NotAvailable
    );
    assert_eq!(caps.reboot_parameter, PowerActionSupport::NotAvailable);

    let snap = LogindSnapshot::default();
    assert!(snap.boot_loader_entries.is_empty());
    assert_eq!(snap.reboot_to_boot_loader_entry, None);
    assert_eq!(snap.reboot_to_boot_loader_menu_timeout_us, None);
    assert!(!snap.reboot_to_firmware_setup);
    assert_eq!(snap.reboot_parameter, None);
    assert_eq!(snap.scheduled_shutdown, None);

    let client = DbusClient::new();
    let logind = client.logind();
    assert!(
        logind
            .set_reboot_to_boot_loader_entry(Some(""), false)
            .is_err()
    );
    assert!(
        logind
            .set_reboot_to_boot_loader_entry(Some("   "), true)
            .is_err()
    );
    assert!(logind.reboot_to_boot_loader_entry("", false).is_err());
    assert!(
        logind
            .set_reboot_to_boot_loader_menu(Some(u64::MAX), false)
            .is_err()
    );
    assert!(logind.reboot_to_boot_loader_menu(u64::MAX, false).is_err());
    assert!(logind.set_reboot_parameter(Some(""), false).is_err());
    assert!(!snap.docked);
    assert!(!snap.lid_closed);
    assert!(!snap.on_external_power);
}

#[test]
fn sysfs_battery_summary_and_fuel_gauge_contract() {
    use waywi::system::{BatteryInfo, BatterySummary, PowerStatus, summarize_batteries};

    let empty: BatterySummary = summarize_batteries(&[]);
    assert_eq!(empty.battery_count, 0);
    assert_eq!(empty.capacity_percent, None);

    let mut b0 = BatteryInfo::default();
    b0.name = "BAT0".into();
    b0.status = PowerStatus::Charging;
    b0.energy_now_uwh = Some(20_000_000);
    b0.energy_full_uwh = Some(40_000_000);
    b0.energy_full_design_uwh = Some(50_000_000);
    b0.power_now_uw = Some(20_000_000);

    let mut b1 = BatteryInfo::default();
    b1.name = "BAT1".into();
    b1.status = PowerStatus::Full;
    b1.charge_now_uah = Some(2_000_000);
    b1.charge_full_uah = Some(2_000_000);
    b1.voltage_now_uv = Some(10_000_000);
    b1.current_now_ua = Some(0);

    assert!(b0.health_percent().is_some_and(|h| (h - 80.0).abs() < 0.1));
    assert_eq!(b1.effective_energy_now_uwh(), Some(20_000_000));
    let summary = summarize_batteries(&[b0, b1]);
    assert_eq!(summary.battery_count, 2);
    assert_eq!(summary.status, PowerStatus::Charging);
    assert_eq!(summary.capacity_percent, Some(67));
    assert_eq!(summary.estimated_time_to_full_secs, Some(3600));
}

#[cfg(feature = "dbus")]
#[test]
fn upower_thresholds_kbd_backlight_and_validation_contracts() {
    use waywi::dbus::{
        DbusClient, UPowerBatteryLevel, UPowerChargeThresholdSettings, UPowerDevice,
        UPowerDeviceKind, UPowerKbdBacklight, UPowerSnapshot, UPowerWarningLevel,
    };

    assert_eq!(
        UPowerWarningLevel::from_u32(4),
        UPowerWarningLevel::Critical
    );
    assert_eq!(UPowerBatteryLevel::from_u32(8), UPowerBatteryLevel::Full);
    assert!(
        (UPowerChargeThresholdSettings::START | UPowerChargeThresholdSettings::END)
            .contains(UPowerChargeThresholdSettings::END)
    );
    let mut kbd = UPowerKbdBacklight::default();
    kbd.brightness = 1;
    kbd.max_brightness = 2;
    assert!((kbd.percent() - 50.0).abs() < 0.01);

    let mut snap = UPowerSnapshot::default();
    let mut dev = UPowerDevice::default();
    dev.kind = UPowerDeviceKind::Battery;
    dev.power_supply = true;
    snap.devices.push(dev);
    assert_eq!(snap.system_batteries().count(), 1);

    let client = DbusClient::new();
    let upower = client.upower();
    assert!(
        upower
            .enable_charge_threshold("relative/path", true)
            .is_err()
    );
    assert!(upower.set_kbd_backlight(-1).is_err());
}
