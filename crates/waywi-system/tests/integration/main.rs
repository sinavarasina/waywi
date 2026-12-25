//! Consolidated headless integration and property tests for `waywi-system`.

use proptest::prelude::*;
use waywi_system::{
    ByteSize, DataRate, FreqUnit, PipeWireNodeProps, SystemProviders, VCP_LUMINANCE,
    classify_pipewire_node, decode_ddc_vcp_reply, encode_ddc_get_vcp, encode_ddc_set_vcp,
    parse_process_cgroup,
};

#[test]
fn pure_system_providers_sample_without_pipewire_or_dbus() {
    let mut providers = SystemProviders::new();
    let _time = providers.sample_time();
    let _boot = providers.boot_info();
    let _privacy = providers.sample_privacy();
    let _mem = providers.sample_memory();
    let _cpu = providers.sample_cpu();
    assert!(providers.cpu_sample_count() >= 1);
    providers.trim_memory();
}

#[test]
fn ddc_vcp_packet_roundtrip_and_pipewire_classifier() {
    let get = encode_ddc_get_vcp(VCP_LUMINANCE);
    assert_eq!(get.len(), 5);
    let set = encode_ddc_set_vcp(VCP_LUMINANCE, 75);
    assert_eq!(set.len(), 7);

    let entry = classify_pipewire_node(PipeWireNodeProps {
        media_class: "Stream/Input/Audio",
        node_name: Some("discord-capture"),
        app_name: Some("Discord"),
        pid: Some(4242),
        is_running: true,
        ..Default::default()
    })
    .expect("mic input classified");
    assert_eq!(entry.app_name, "Discord");

    assert!(!ByteSize::from_bytes(1024).to_string().is_empty());
    assert!(
        !DataRate::from_bytes_per_sec(1_000_000.0)
            .to_string()
            .is_empty()
    );
    assert_eq!(FreqUnit::Mhz.format_khz(2_400_000), "2400 MHz");
}

proptest! {
    #[test]
    fn ddc_reply_decoder_never_panics_on_arbitrary_bytes(
        buf in proptest::collection::vec(any::<u8>(), 0..128),
        vcp in any::<u8>(),
    ) {
        let _decoded = decode_ddc_vcp_reply(&buf, vcp);
    }

    #[test]
    fn cgroup_parser_never_panics_on_arbitrary_input(text in "\\PC{0,512}") {
        let _cg = parse_process_cgroup(42, &text);
    }
}
