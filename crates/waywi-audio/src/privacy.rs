//! PipeWire graph-level privacy access observer.
//!
//! Tracks active PipeWire `Stream/Input/Audio`, `Stream/Input/Video`, and `Video/Source` nodes
//! together with their upstream link-graph producers and publishes neutral
//! [`PipeWireNodeObservation`] records. Classification into `PrivacySnapshot` is handled at the
//! runtime layer (`waywi-runtime`), keeping `waywi-audio` decoupled from `waywi-system`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use pipewire as pw;
use pw::node::{Node, NodeListener, NodeState};
use pw::types::ObjectType;
use waywi_core::sync::{lock_recover, retire_thread};

use crate::pipewire::ensure_pipewire_init;

type WakeupFn = Arc<dyn Fn() + Send + Sync>;

/// Owned observation of a tracked PipeWire node and its resolved link-graph producer context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipeWireNodeObservation {
    pub media_class: String,
    pub media_role: Option<String>,
    pub node_name: Option<String>,
    pub media_name: Option<String>,
    pub app_name: Option<String>,
    pub device_api: Option<String>,
    pub target_object: Option<String>,
    pub pid: Option<u32>,
    pub is_running: bool,
    pub stream_capture_sink: bool,
    pub stream_monitor: bool,
    pub linked_from_output_monitor: Option<bool>,
    pub linked_from_screencast: Option<bool>,
}

/// Lazy background PipeWire registry observer for hardware privacy indicators.
///
/// Zero background threads are spawned until [`Self::start`] is called, and [`Self::stop`] /
/// [`Drop`] retire the thread cleanly.
pub struct PipeWirePrivacyMonitor {
    observations: Arc<Mutex<Vec<PipeWireNodeObservation>>>,
    dirty: Arc<AtomicBool>,
    wakeup: Arc<Mutex<Option<WakeupFn>>>,
    stop_tx: Option<pw::channel::Sender<()>>,
    join: Option<JoinHandle<()>>,
}

impl fmt::Debug for PipeWirePrivacyMonitor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PipeWirePrivacyMonitor")
            .field("active", &self.join.is_some())
            .field("dirty", &self.dirty.load(Ordering::Acquire))
            .finish_non_exhaustive()
    }
}

impl Default for PipeWirePrivacyMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for PipeWirePrivacyMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

impl PipeWirePrivacyMonitor {
    /// Creates an idle [`PipeWirePrivacyMonitor`] with zero background threads.
    #[must_use]
    pub fn new() -> Self {
        Self {
            observations: Arc::new(Mutex::new(Vec::new())),
            dirty: Arc::new(AtomicBool::new(false)),
            wakeup: Arc::new(Mutex::new(None)),
            stop_tx: None,
            join: None,
        }
    }

    /// Registers a wakeup callback invoked whenever the observed PipeWire node set changes.
    pub fn set_wakeup<F>(&self, wake: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        *lock_recover(&self.wakeup) = Some(Arc::new(wake));
    }

    /// Returns `true` if fresh PipeWire observations are ready to read.
    #[inline]
    #[must_use]
    pub fn has_dirty(&self) -> bool {
        self.dirty.load(Ordering::Acquire)
    }

    /// Consumes the dirty flag, returning `true` if observations changed since the previous check.
    #[inline]
    #[must_use]
    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
    }

    /// Returns the latest snapshot of tracked PipeWire node observations.
    #[must_use]
    pub fn observations(&self) -> Vec<PipeWireNodeObservation> {
        lock_recover(&self.observations).clone()
    }

    /// Starts the PipeWire registry observer thread if not already running.
    pub fn start(&mut self) {
        if self.join.is_some() {
            return;
        }
        let shared = Arc::clone(&self.observations);
        let dirty = Arc::clone(&self.dirty);
        let wakeup = Arc::clone(&self.wakeup);
        let (stop_tx, stop_rx) = pw::channel::channel::<()>();
        match std::thread::Builder::new()
            .name("waywi-privacy-pw".to_owned())
            .spawn(move || run_pipewire_privacy_thread(shared, dirty, wakeup, stop_rx))
        {
            Ok(join) => {
                self.stop_tx = Some(stop_tx);
                self.join = Some(join);
            }
            Err(err) => {
                tracing::warn!(
                    target: "waywi::audio::privacy",
                    ?err,
                    "failed to spawn PipeWire privacy monitor thread"
                );
            }
        }
    }

    /// Stops the background observer thread non-blockingly and clears cached observations.
    pub fn stop(&mut self) {
        self.dirty.store(false, Ordering::Release);
        if let Some(tx) = self.stop_tx.take()
            && tx.send(()).is_err()
        {
            tracing::debug!(
                target: "waywi::audio::privacy",
                "PipeWire privacy stop channel already closed"
            );
        }
        if let Some(j) = self.join.take() {
            retire_thread(j);
        }
        lock_recover(&self.observations).clear();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GraphSourceKind {
    AudioSinkOrOutput,
    AudioSource,
    VideoCamera,
    VideoScreenCast,
}

struct TrackedNode {
    media_class: String,
    media_role: Option<String>,
    node_name: Option<String>,
    media_name: Option<String>,
    app_name: Option<String>,
    device_api: Option<String>,
    target_object: Option<String>,
    pid: Option<u32>,
    stream_capture_sink: bool,
    stream_monitor: bool,
    running: bool,
    _node: Node,
    _listener: NodeListener,
}

struct PwPrivacyState {
    nodes: HashMap<u32, TrackedNode>,
    source_kinds: HashMap<u32, GraphSourceKind>,
    links: HashMap<u32, (u32, u32)>,
    dirty: Arc<AtomicBool>,
    wakeup: Arc<Mutex<Option<WakeupFn>>>,
}

impl PwPrivacyState {
    fn resolve_audio_link_monitor(&self, input_node_id: u32) -> Option<bool> {
        let mut saw_monitor = false;
        let mut saw_mic = false;
        for &(out_id, in_id) in self.links.values() {
            if in_id != input_node_id {
                continue;
            }
            match self.source_kinds.get(&out_id) {
                Some(GraphSourceKind::AudioSinkOrOutput) => saw_monitor = true,
                Some(GraphSourceKind::AudioSource) => saw_mic = true,
                _ => {}
            }
        }
        if saw_mic {
            Some(false)
        } else if saw_monitor {
            Some(true)
        } else {
            None
        }
    }

    fn resolve_video_link_screencast(&self, input_node_id: u32) -> Option<bool> {
        let mut saw_screen = false;
        let mut saw_camera = false;
        for &(out_id, in_id) in self.links.values() {
            if in_id != input_node_id {
                continue;
            }
            match self.source_kinds.get(&out_id) {
                Some(GraphSourceKind::VideoScreenCast) => saw_screen = true,
                Some(GraphSourceKind::VideoCamera) => saw_camera = true,
                _ => {}
            }
        }
        if saw_camera {
            Some(false)
        } else if saw_screen {
            Some(true)
        } else {
            None
        }
    }

    fn publish(&self, shared: &Arc<Mutex<Vec<PipeWireNodeObservation>>>) {
        let mut entries: Vec<PipeWireNodeObservation> = self
            .nodes
            .iter()
            .map(|(&id, n)| {
                let linked_from_output_monitor = if n.media_class == "Stream/Input/Audio" {
                    self.resolve_audio_link_monitor(id)
                } else {
                    None
                };
                let linked_from_screencast = if n.media_class == "Stream/Input/Video" {
                    self.resolve_video_link_screencast(id)
                } else {
                    None
                };
                PipeWireNodeObservation {
                    media_class: n.media_class.clone(),
                    media_role: n.media_role.clone(),
                    node_name: n.node_name.clone(),
                    media_name: n.media_name.clone(),
                    app_name: n.app_name.clone(),
                    device_api: n.device_api.clone(),
                    target_object: n.target_object.clone(),
                    pid: n.pid,
                    is_running: n.running,
                    stream_capture_sink: n.stream_capture_sink,
                    stream_monitor: n.stream_monitor,
                    linked_from_output_monitor,
                    linked_from_screencast,
                }
            })
            .collect();
        entries.sort_by(|a, b| {
            a.pid
                .cmp(&b.pid)
                .then_with(|| a.node_name.cmp(&b.node_name))
                .then_with(|| a.media_class.cmp(&b.media_class))
        });

        let changed = {
            let mut g = lock_recover(shared);
            if *g == entries {
                false
            } else {
                *g = entries;
                true
            }
        };
        if changed {
            self.dirty.store(true, Ordering::Release);
            let wake = lock_recover(&self.wakeup).clone();
            if let Some(w) = wake {
                w();
            }
        }
    }
}

fn parse_pw_bool(val: Option<&str>) -> bool {
    matches!(
        val.map(str::trim),
        Some("true" | "TRUE" | "True" | "1" | "yes" | "YES")
    )
}

fn is_physical_camera_api(device_api: Option<&str>, node_name: Option<&str>) -> bool {
    device_api.is_some_and(|api| {
        api.eq_ignore_ascii_case("v4l2") || api.eq_ignore_ascii_case("libcamera")
    }) || node_name
        .is_some_and(|n| n.starts_with("v4l2_input.") || n.starts_with("libcamera_input."))
}

fn is_screencast_role(role: Option<&str>) -> bool {
    role.is_some_and(|r| r.eq_ignore_ascii_case("Screen") || r.eq_ignore_ascii_case("ScreenCast"))
}

fn classify_graph_source(props: &pw::spa::utils::dict::DictRef) -> Option<GraphSourceKind> {
    let media_class = props.get("media.class")?;
    if media_class == "Audio/Sink"
        || media_class == "Audio/Duplex"
        || media_class.starts_with("Stream/Output/Audio")
    {
        Some(GraphSourceKind::AudioSinkOrOutput)
    } else if media_class == "Audio/Source" || media_class == "Audio/Source/Virtual" {
        Some(GraphSourceKind::AudioSource)
    } else if media_class == "Video/Source" {
        if is_physical_camera_api(props.get("device.api"), props.get("node.name")) {
            Some(GraphSourceKind::VideoCamera)
        } else if is_screencast_role(props.get("media.role"))
            || props.get("node.name").is_some_and(|n| {
                let low = n.to_ascii_lowercase();
                low.contains("screencast")
                    || low.contains("xdg-desktop-portal")
                    || low.starts_with("xdpw")
            })
        {
            Some(GraphSourceKind::VideoScreenCast)
        } else {
            Some(GraphSourceKind::VideoCamera)
        }
    } else {
        None
    }
}

fn run_pipewire_privacy_thread(
    shared: Arc<Mutex<Vec<PipeWireNodeObservation>>>,
    dirty: Arc<AtomicBool>,
    wakeup: Arc<Mutex<Option<WakeupFn>>>,
    stop_rx: pw::channel::Receiver<()>,
) {
    ensure_pipewire_init();
    let Ok(mainloop) = pw::main_loop::MainLoopRc::new(None) else {
        return;
    };
    let ml_stop = mainloop.downgrade();
    let _stop_listener = stop_rx.attach(mainloop.loop_(), move |()| {
        if let Some(ml) = ml_stop.upgrade() {
            ml.quit();
        }
    });
    let Ok(ctx) = pw::context::ContextRc::new(&mainloop, None) else {
        return;
    };
    let Ok(core) = ctx.connect_rc(None) else {
        return;
    };
    let ml_err = mainloop.downgrade();
    let _core_listener = core
        .add_listener_local()
        .error(move |id, _seq, _res, _msg| {
            if id == 0
                && let Some(ml) = ml_err.upgrade()
            {
                ml.quit();
            }
        })
        .register();
    let Ok(registry) = core.get_registry_rc() else {
        return;
    };
    let reg_weak = registry.downgrade();
    let state = Rc::new(RefCell::new(PwPrivacyState {
        nodes: HashMap::new(),
        source_kinds: HashMap::new(),
        links: HashMap::new(),
        dirty,
        wakeup,
    }));

    let state_add = Rc::clone(&state);
    let shared_add = Arc::clone(&shared);
    let state_rem = Rc::clone(&state);
    let shared_rem = Arc::clone(&shared);

    let _reg_listener = registry
        .add_listener_local()
        .global(move |obj| {
            let Some(props) = obj.props else {
                return;
            };
            if obj.type_ == ObjectType::Link {
                let Some(out_id) = props
                    .get("link.output.node")
                    .and_then(|s| s.parse::<u32>().ok())
                else {
                    return;
                };
                let Some(in_id) = props
                    .get("link.input.node")
                    .and_then(|s| s.parse::<u32>().ok())
                else {
                    return;
                };
                let mut st = state_add.borrow_mut();
                st.links.insert(obj.id, (out_id, in_id));
                if st.nodes.contains_key(&in_id) {
                    st.publish(&shared_add);
                }
                return;
            }
            if obj.type_ != ObjectType::Node {
                return;
            }
            if let Some(src_kind) = classify_graph_source(props) {
                let mut st = state_add.borrow_mut();
                st.source_kinds.insert(obj.id, src_kind);
            }
            let Some(media_class) = props.get("media.class") else {
                return;
            };
            if !matches!(
                media_class,
                "Stream/Input/Audio" | "Stream/Input/Video" | "Video/Source"
            ) {
                return;
            }
            let Some(registry) = reg_weak.upgrade() else {
                return;
            };
            let Ok(node): std::result::Result<Node, _> = registry.bind(obj) else {
                return;
            };
            let id = obj.id;
            let media_class = media_class.to_owned();
            let media_role = props.get("media.role").map(str::to_owned);
            let node_name = props.get("node.name").map(str::to_owned);
            let media_name = props.get("media.name").map(str::to_owned);
            let app_name = props.get("application.name").map(str::to_owned);
            let device_api = props.get("device.api").map(str::to_owned);
            let target_object = props
                .get("target.object")
                .or_else(|| props.get("node.target"))
                .map(str::to_owned);
            let pid = props
                .get("application.process.id")
                .and_then(|s| s.parse::<u32>().ok());
            let stream_capture_sink = parse_pw_bool(props.get("stream.capture.sink"));
            let stream_monitor = parse_pw_bool(props.get("stream.monitor"));

            let state_node = Rc::clone(&state_add);
            let shared_node = Arc::clone(&shared_add);
            let listener = node
                .add_listener_local()
                .info(move |info| {
                    let running = matches!(info.state(), NodeState::Running);
                    let mut st = state_node.borrow_mut();
                    let mut changed = false;
                    if let Some(rec) = st.nodes.get_mut(&id) {
                        if rec.running != running {
                            rec.running = running;
                            changed = true;
                        }
                        if let Some(p) = info.props() {
                            if let Some(a) = p.get("application.name")
                                && rec.app_name.as_deref() != Some(a)
                            {
                                rec.app_name = Some(a.to_owned());
                                changed = true;
                            }
                            if let Some(m) = p.get("media.name")
                                && rec.media_name.as_deref() != Some(m)
                            {
                                rec.media_name = Some(m.to_owned());
                                changed = true;
                            }
                            if let Some(r) = p.get("media.role")
                                && rec.media_role.as_deref() != Some(r)
                            {
                                rec.media_role = Some(r.to_owned());
                                changed = true;
                            }
                            if let Some(n) = p.get("node.name")
                                && rec.node_name.as_deref() != Some(n)
                            {
                                rec.node_name = Some(n.to_owned());
                                changed = true;
                            }
                            if let Some(api) = p.get("device.api")
                                && rec.device_api.as_deref() != Some(api)
                            {
                                rec.device_api = Some(api.to_owned());
                                changed = true;
                            }
                            if let Some(t) = p.get("target.object").or_else(|| p.get("node.target"))
                                && rec.target_object.as_deref() != Some(t)
                            {
                                rec.target_object = Some(t.to_owned());
                                changed = true;
                            }
                            let cap_sink = parse_pw_bool(p.get("stream.capture.sink"));
                            if cap_sink && !rec.stream_capture_sink {
                                rec.stream_capture_sink = true;
                                changed = true;
                            }
                            let mon = parse_pw_bool(p.get("stream.monitor"));
                            if mon && !rec.stream_monitor {
                                rec.stream_monitor = true;
                                changed = true;
                            }
                        }
                    }
                    if changed {
                        st.publish(&shared_node);
                    }
                })
                .register();

            let mut st = state_add.borrow_mut();
            st.nodes.insert(
                id,
                TrackedNode {
                    media_class,
                    media_role,
                    node_name,
                    media_name,
                    app_name,
                    device_api,
                    target_object,
                    pid,
                    stream_capture_sink,
                    stream_monitor,
                    running: false,
                    _node: node,
                    _listener: listener,
                },
            );
        })
        .global_remove(move |id| {
            let mut st = state_rem.borrow_mut();
            let removed_node = st.nodes.remove(&id).is_some();
            let removed_src = st.source_kinds.remove(&id).is_some();
            let removed_link = st.links.remove(&id);
            if removed_node
                || removed_src
                || removed_link.is_some_and(|(_, in_id)| st.nodes.contains_key(&in_id))
            {
                st.publish(&shared_rem);
            }
        })
        .register();

    mainloop.run();
}
