//! Pure `/proc/<pid>/fd` privacy scanning and PipeWire node classification.
//!
//! Live PipeWire and GeoClue2 background feeds live in `waywi-audio` and `waywi-dbus`
//! respectively and are composed at the runtime layer.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// Category of sensitive desktop hardware or session capability currently accessed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PrivacyAccessKind {
    Camera,
    Microphone,
    AudioCapture,
    ScreenShare,
    Location,
}

/// Telemetry source that observed the hardware access.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PrivacyAccessSource {
    PipeWire,
    ProcFd,
    GeoClue2,
}

/// Single observed active hardware consumer.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PrivacyAccessEntry {
    pub kind: PrivacyAccessKind,
    pub source: PrivacyAccessSource,
    pub app_name: String,
    pub node_name: Option<String>,
    pub pid: Option<u32>,
    pub device_path: Option<String>,
}

/// Normalized snapshot of active camera, microphone, screen-share, audio-capture, and location consumers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PrivacySnapshot {
    pub active: Vec<PrivacyAccessEntry>,
    pub camera_in_use: bool,
    pub microphone_in_use: bool,
    pub audio_capture_in_use: bool,
    pub screen_share_in_use: bool,
    pub location_in_use: bool,
}

impl PrivacySnapshot {
    /// Returns `true` if any sensitive hardware or location capability is currently active.
    #[must_use]
    pub fn any_active(&self) -> bool {
        !self.active.is_empty()
    }

    /// Builds a normalized [`PrivacySnapshot`] from deduplicated entries.
    #[must_use]
    pub fn from_entries(entries: BTreeSet<PrivacyAccessEntry>) -> Self {
        let active: Vec<PrivacyAccessEntry> = entries.into_iter().collect();
        let has = |k: PrivacyAccessKind| active.iter().any(|e| e.kind == k);
        Self {
            camera_in_use: has(PrivacyAccessKind::Camera),
            microphone_in_use: has(PrivacyAccessKind::Microphone),
            audio_capture_in_use: has(PrivacyAccessKind::AudioCapture),
            screen_share_in_use: has(PrivacyAccessKind::ScreenShare),
            location_in_use: has(PrivacyAccessKind::Location),
            active,
        }
    }
}

/// Performs a stateless one-shot privacy scan of `/proc/<pid>/fd` for open `/dev/video*`
/// cameras and ALSA capture (`/dev/snd/pcm*c*`) devices without spawning or joining any
/// PipeWire or D-Bus background threads.
///
/// # Blocking
/// Performs synchronous `/proc/<pid>/fd` directory traversal and symlink reads.
#[must_use]
pub fn sample_privacy_oneshot() -> PrivacySnapshot {
    sample_privacy_oneshot_from(Path::new("/proc"), std::process::id())
}

/// Performs a stateless one-shot privacy scan against an explicit procfs root (for unit tests).
#[must_use]
pub fn sample_privacy_oneshot_from(proc_root: &Path, self_pid: u32) -> PrivacySnapshot {
    let entries: BTreeSet<PrivacyAccessEntry> =
        scan_proc_fd_from(proc_root, self_pid).into_iter().collect();
    PrivacySnapshot::from_entries(entries)
}

/// PipeWire node properties and optional link-graph context passed to [`classify_pipewire_node`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PipeWireNodeProps<'a> {
    pub media_class: &'a str,
    pub media_role: Option<&'a str>,
    pub node_name: Option<&'a str>,
    pub media_name: Option<&'a str>,
    pub app_name: Option<&'a str>,
    pub device_api: Option<&'a str>,
    pub target_object: Option<&'a str>,
    pub pid: Option<u32>,
    pub is_running: bool,
    /// `true` when PipeWire reports `stream.capture.sink = "true" | "1"`.
    pub stream_capture_sink: bool,
    /// `true` when PipeWire reports `stream.monitor = "true" | "1"`.
    pub stream_monitor: bool,
    /// Authoritative PipeWire link-graph classification for `Stream/Input/Audio`:
    /// - `Some(true)`: linked from an `Audio/Sink` or `Stream/Output/Audio` (output monitor/loopback)
    /// - `Some(false)`: linked from an `Audio/Source` (microphone/input)
    /// - `None`: no active graph link observed; fall back to node properties
    pub linked_from_output_monitor: Option<bool>,
    /// Authoritative PipeWire link-graph classification for `Stream/Input/Video`:
    /// - `Some(true)`: linked from a screen-capture `Video/Source`
    /// - `Some(false)`: linked from a physical camera `Video/Source` (`v4l2`/`libcamera`)
    /// - `None`: no active graph link observed; fall back to node properties
    pub linked_from_screencast: Option<bool>,
}

/// Returns `true` if PipeWire node properties indicate a physical V4L2/libcamera video device.
#[must_use]
pub fn is_physical_camera_api(device_api: Option<&str>, node_name: Option<&str>) -> bool {
    device_api.is_some_and(|api| {
        api.eq_ignore_ascii_case("v4l2") || api.eq_ignore_ascii_case("libcamera")
    }) || node_name
        .is_some_and(|n| n.starts_with("v4l2_input.") || n.starts_with("libcamera_input."))
}

/// Returns `true` if PipeWire `media.role` indicates a screen-capture / screencast stream.
#[must_use]
pub fn is_screencast_role(role: Option<&str>) -> bool {
    role.is_some_and(|r| r.eq_ignore_ascii_case("Screen") || r.eq_ignore_ascii_case("ScreenCast"))
}

fn is_audio_monitor_role(role: Option<&str>) -> bool {
    role.is_some_and(|r| {
        r.eq_ignore_ascii_case("Monitor")
            || r.eq_ignore_ascii_case("Screen")
            || r.eq_ignore_ascii_case("DSP")
    })
}

/// Classifies a live PipeWire node record into an active [`PrivacyAccessEntry`].
///
/// Prefers authoritative PipeWire link-graph topology and explicit protocol properties
/// (`stream.capture.sink`, `stream.monitor`, `media.role`, `device.api`, `target.object`) before
/// falling back to conservative naming conventions.
#[must_use]
pub fn classify_pipewire_node(props: PipeWireNodeProps<'_>) -> Option<PrivacyAccessEntry> {
    if !props.is_running {
        return None;
    }
    let resolved_app = props
        .app_name
        .filter(|s| !s.trim().is_empty())
        .or(props.node_name.filter(|s| !s.trim().is_empty()))
        .unwrap_or("unknown")
        .to_owned();

    let kind = match props.media_class {
        "Stream/Input/Audio" => {
            let is_output_monitor = match props.linked_from_output_monitor {
                Some(from_monitor) => from_monitor,
                None => {
                    props.stream_capture_sink
                        || props.stream_monitor
                        || is_audio_monitor_role(props.media_role)
                        || props.target_object.is_some_and(|t| t.ends_with(".monitor"))
                        || props.node_name.is_some_and(|n| {
                            let low = n.to_ascii_lowercase();
                            low.contains("loopback")
                                || low.ends_with(".monitor")
                                || low.ends_with("-monitor")
                                || low.ends_with("_monitor")
                        })
                }
            };
            if is_output_monitor {
                PrivacyAccessKind::AudioCapture
            } else {
                PrivacyAccessKind::Microphone
            }
        }
        "Stream/Input/Video" => {
            let is_screencast = match props.linked_from_screencast {
                Some(from_screen) => from_screen,
                None => {
                    if is_physical_camera_api(props.device_api, props.node_name)
                        || props
                            .media_role
                            .is_some_and(|r| r.eq_ignore_ascii_case("Camera"))
                    {
                        false
                    } else {
                        is_screencast_role(props.media_role)
                            || props
                                .media_name
                                .is_some_and(|m| m.to_ascii_lowercase().contains("screencast"))
                            || props.node_name.is_some_and(|n| {
                                let low = n.to_ascii_lowercase();
                                low.contains("screencast")
                                    || low.contains("xdg-desktop-portal")
                                    || low.starts_with("xdpw")
                            })
                            || resolved_app.to_ascii_lowercase().contains("screencast")
                    }
                }
            };
            if is_screencast {
                PrivacyAccessKind::ScreenShare
            } else {
                PrivacyAccessKind::Camera
            }
        }
        "Video/Source" => {
            let is_screencast = if is_physical_camera_api(props.device_api, props.node_name) {
                false
            } else {
                is_screencast_role(props.media_role)
                    || props.node_name.is_some_and(|n| {
                        let low = n.to_ascii_lowercase();
                        low.contains("screencast")
                            || low.contains("xdg-desktop-portal")
                            || low.starts_with("xdpw")
                    })
            };
            if is_screencast {
                PrivacyAccessKind::ScreenShare
            } else {
                PrivacyAccessKind::Camera
            }
        }
        _ => return None,
    };

    Some(PrivacyAccessEntry {
        kind,
        source: PrivacyAccessSource::PipeWire,
        app_name: resolved_app,
        node_name: props.node_name.map(str::to_owned),
        pid: props.pid,
        device_path: None,
    })
}

/// Scans `/proc/<pid>/fd` symlinks owned by the current user for open `/dev/video*` or ALSA
/// capture (`/dev/snd/pcm*c*`) device descriptors.
///
/// # Blocking
/// Performs synchronous `/proc/<pid>/fd` directory traversal and symlink reads.
#[must_use]
pub fn scan_proc_fd() -> Vec<PrivacyAccessEntry> {
    scan_proc_fd_from(Path::new("/proc"), std::process::id())
}

/// Scans an explicit procfs root cleanly (used by unit tests with synthetic fixtures).
#[must_use]
pub fn scan_proc_fd_from(proc_root: &Path, self_pid: u32) -> Vec<PrivacyAccessEntry> {
    let Ok(rd) = fs::read_dir(proc_root) else {
        return Vec::new();
    };
    let mut found: BTreeSet<PrivacyAccessEntry> = BTreeSet::new();

    for entry in rd.flatten() {
        let fname = entry.file_name();
        let Some(pid_str) = fname.to_str() else {
            continue;
        };
        let Ok(pid) = pid_str.parse::<u32>() else {
            continue;
        };
        if pid == self_pid {
            continue;
        }
        let proc_dir = entry.path();
        let fd_dir = proc_dir.join("fd");
        let Ok(fd_entries) = fs::read_dir(&fd_dir) else {
            continue;
        };
        let mut matched: Vec<(PrivacyAccessKind, String)> = Vec::new();
        for fd_item in fd_entries.flatten() {
            let Ok(target) = fs::read_link(fd_item.path()) else {
                continue;
            };
            let target_str = target.to_string_lossy();
            if is_v4l2_video_dev(&target_str) {
                matched.push((PrivacyAccessKind::Camera, target_str.into_owned()));
            } else if is_alsa_capture_dev(&target_str) {
                matched.push((PrivacyAccessKind::Microphone, target_str.into_owned()));
            }
        }
        if matched.is_empty() {
            continue;
        }
        let app_name = read_proc_name(&proc_dir).unwrap_or_else(|| format!("pid:{pid}"));
        for (kind, dev_path) in matched {
            found.insert(PrivacyAccessEntry {
                kind,
                source: PrivacyAccessSource::ProcFd,
                app_name: app_name.clone(),
                node_name: None,
                pid: Some(pid),
                device_path: Some(dev_path),
            });
        }
    }

    found.into_iter().collect()
}

fn strip_deleted_suffix(path: &str) -> &str {
    path.strip_suffix(" (deleted)").unwrap_or(path)
}

/// Matches Linux V4L2 device nodes strictly (`/dev/video<digits>`).
fn is_v4l2_video_dev(path: &str) -> bool {
    let clean = strip_deleted_suffix(path);
    clean
        .strip_prefix("/dev/video")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

/// Matches Linux ALSA PCM capture device nodes strictly (`/dev/snd/pcmC<card>D<dev>c`).
fn is_alsa_capture_dev(path: &str) -> bool {
    let clean = strip_deleted_suffix(path);
    let Some(rest) = clean.strip_prefix("/dev/snd/pcmC") else {
        return false;
    };
    let Some(after_c) = rest.strip_suffix('c') else {
        return false;
    };
    let Some((card, dev)) = after_c.split_once('D') else {
        return false;
    };
    !card.is_empty()
        && !dev.is_empty()
        && card.bytes().all(|b| b.is_ascii_digit())
        && dev.bytes().all(|b| b.is_ascii_digit())
}

fn read_proc_name(proc_dir: &Path) -> Option<String> {
    if let Ok(comm) = fs::read_to_string(proc_dir.join("comm")) {
        let trimmed = comm.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    if let Ok(bytes) = fs::read(proc_dir.join("cmdline")) {
        let first = bytes.split(|&b| b == 0).next().unwrap_or(&[]);
        if let Ok(s) = std::str::from_utf8(first)
            && !s.is_empty()
        {
            let name = Path::new(s)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(s);
            return Some(name.to_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_pipewire_mic_monitor_camera_and_screencast_accurately() {
        let mic = classify_pipewire_node(PipeWireNodeProps {
            media_class: "Stream/Input/Audio",
            media_role: Some("Communication"),
            node_name: Some("obs-mic"),
            app_name: Some("OBS Studio"),
            pid: Some(1234),
            is_running: true,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(mic.kind, PrivacyAccessKind::Microphone);
        assert_eq!(mic.app_name, "OBS Studio");

        let waywi_mon = classify_pipewire_node(PipeWireNodeProps {
            media_class: "Stream/Input/Audio",
            media_role: Some("Monitor"),
            node_name: Some("waywi-capture"),
            app_name: Some("waywi"),
            pid: Some(2000),
            is_running: true,
            stream_capture_sink: true,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(waywi_mon.kind, PrivacyAccessKind::AudioCapture);

        let linked_monitor = classify_pipewire_node(PipeWireNodeProps {
            media_class: "Stream/Input/Audio",
            node_name: Some("obs-audio"),
            app_name: Some("OBS"),
            is_running: true,
            linked_from_output_monitor: Some(true),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(linked_monitor.kind, PrivacyAccessKind::AudioCapture);

        let linked_mic = classify_pipewire_node(PipeWireNodeProps {
            media_class: "Stream/Input/Audio",
            node_name: Some("studio-monitor-mic"),
            app_name: Some("DAW"),
            is_running: true,
            linked_from_output_monitor: Some(false),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(linked_mic.kind, PrivacyAccessKind::Microphone);

        let screen = classify_pipewire_node(PipeWireNodeProps {
            media_class: "Stream/Input/Video",
            media_role: Some("Screen"),
            node_name: Some("xdg-desktop-portal-wlr"),
            media_name: Some("screencast"),
            app_name: Some("Chromium"),
            pid: Some(4567),
            is_running: true,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(screen.kind, PrivacyAccessKind::ScreenShare);

        let cam = classify_pipewire_node(PipeWireNodeProps {
            media_class: "Video/Source",
            media_role: Some("Camera"),
            node_name: Some("v4l2_input.pci-screencam"),
            device_api: Some("v4l2"),
            app_name: Some("Firefox"),
            pid: Some(999),
            is_running: true,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(cam.kind, PrivacyAccessKind::Camera);

        assert!(
            classify_pipewire_node(PipeWireNodeProps {
                media_class: "Stream/Input/Audio",
                app_name: Some("IdleApp"),
                pid: Some(1),
                is_running: false,
                ..Default::default()
            })
            .is_none()
        );
    }

    #[test]
    fn validates_alsa_and_v4l2_device_paths_strictly() {
        assert!(is_alsa_capture_dev("/dev/snd/pcmC0D0c"));
        assert!(is_alsa_capture_dev("/dev/snd/pcmC12D3c (deleted)"));
        assert!(!is_alsa_capture_dev("/dev/snd/pcmC0D0p"));
        assert!(!is_alsa_capture_dev("/dev/snd/pcmC0D0p (deleted)"));
        assert!(!is_alsa_capture_dev("/dev/snd/pcm_custom"));
        assert!(is_v4l2_video_dev("/dev/video0"));
        assert!(is_v4l2_video_dev("/dev/video12 (deleted)"));
        assert!(!is_v4l2_video_dev("/dev/video_loopback"));
    }

    #[cfg(unix)]
    #[test]
    fn scans_proc_fd_symlinks_for_video_and_alsa_capture() {
        let root = std::env::temp_dir().join(format!("waywi-privacy-proc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let fd_dir = root.join("55555/fd");
        fs::create_dir_all(&fd_dir).unwrap();
        fs::write(root.join("55555/comm"), "cheese\n").unwrap();
        std::os::unix::fs::symlink("/dev/video0", fd_dir.join("3")).unwrap();
        std::os::unix::fs::symlink("/dev/snd/pcmC0D0c", fd_dir.join("4")).unwrap();
        std::os::unix::fs::symlink("/dev/snd/pcmC0D0p", fd_dir.join("5")).unwrap();

        let snap = sample_privacy_oneshot_from(&root, 1);
        assert!(snap.any_active());
        assert!(snap.camera_in_use);
        assert!(snap.microphone_in_use);
        assert!(!snap.screen_share_in_use);
        assert!(!snap.location_in_use);
        assert_eq!(snap.active.len(), 2);
        assert!(
            snap.active
                .iter()
                .any(|e| e.kind == PrivacyAccessKind::Camera && e.app_name == "cheese")
        );
        assert!(
            snap.active
                .iter()
                .any(|e| e.kind == PrivacyAccessKind::Microphone && e.app_name == "cheese")
        );

        let _ = fs::remove_dir_all(&root);
    }
}
