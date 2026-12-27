pub(crate) mod present;
pub(crate) mod sources;
pub(crate) mod wayland_dispatch;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use calloop::ping as calloop_ping;
use calloop::{EventLoop, LoopHandle};
use calloop_wayland_source::WaylandSource;
use wayland_client::{Connection, QueueHandle};

use crate::capabilities::Capability;
#[cfg(feature = "screencopy")]
use crate::effect::ScreencopyCallback;
use crate::effect::{ActivationCallback, EffectCtx};
use crate::error::{Result, WaywiError};
#[cfg(feature = "accessibility")]
use crate::reconcile::RetainedSurfaceKey;
use crate::text::SharedStr;
use crate::wayland::WaylandState;

#[cfg(feature = "screencopy")]
use super::capture_stream::CaptureStreamCoordinator;
use super::core::CoreEngine;
use super::runner::{App, Application};
use super::subscription_mgr::{LoopInbox, SubscriptionManager};

pub(crate) struct LoopRuntime<M: Clone + 'static> {
    pub(crate) conn: Connection,
    pub(crate) qh: QueueHandle<WaylandState>,
    pub(crate) loop_handle: LoopHandle<'static, WaylandState>,
    pub(crate) core: CoreEngine<M>,
    pub(crate) next_activation_req_id: u64,
    pub(crate) pending_activation_callbacks: HashMap<u64, ActivationCallback<M>>,
    #[cfg(feature = "screencopy")]
    pub(crate) next_screencopy_req_id: u64,
    #[cfg(feature = "screencopy")]
    pub(crate) pending_screencopy_callbacks: HashMap<u64, ScreencopyCallback<M>>,
    #[cfg(feature = "screencopy")]
    pub(crate) capture_streams: CaptureStreamCoordinator<M>,
    pub(crate) inbox: Rc<RefCell<LoopInbox<M>>>,
    pub(crate) sub_mgr: SubscriptionManager<M>,
    pub(crate) needs_view_sync: bool,
    #[cfg(feature = "control-ipc")]
    pub(crate) control_socket_override: Option<std::path::PathBuf>,
    #[cfg(feature = "accessibility")]
    pub(crate) a11y_bridge: crate::accessibility::AccessibilityBridge,
    #[cfg(feature = "accessibility")]
    pub(crate) a11y_dirty: bool,
    #[cfg(feature = "accessibility")]
    pub(crate) last_a11y_focused_surface: Option<RetainedSurfaceKey>,
}

impl<M: Clone + 'static> LoopRuntime<M> {
    fn new(
        conn: Connection,
        wl: &mut WaylandState,
        qh: QueueHandle<WaylandState>,
        loop_handle: LoopHandle<'static, WaylandState>,
        ping_tx: calloop_ping::Ping,
        app_cfg: App,
        app_name: String,
    ) -> Result<Self> {
        wl.set_loop_handle(loop_handle.clone());
        #[cfg(feature = "accessibility")]
        let mut capabilities = compose_live_capabilities(wl);
        #[cfg(not(feature = "accessibility"))]
        let capabilities = compose_live_capabilities(wl);

        #[cfg(feature = "accessibility")]
        let a11y_bridge = {
            let p = ping_tx.clone();
            capabilities.set(
                Capability::Accessibility,
                crate::accessibility::atspi_runtime_available(),
            );
            crate::accessibility::AccessibilityBridge::new(app_name.clone(), move || p.ping())
        };

        let mut core = CoreEngine::new(
            capabilities,
            app_cfg.renderer_preference,
            Some(&conn),
            app_cfg.memory_config,
            SharedStr::from(app_name),
            true,
        )?;
        #[cfg(feature = "screencopy")]
        {
            use crate::render::RenderBackend;
            let dmabuf_ok = core.capabilities.has(Capability::Screencopy)
                && wl.supports_dmabuf_capture()
                && core.renderer.supports_dmabuf_import();
            core.capabilities
                .set(Capability::ScreencopyDmabuf, dmabuf_ok);
        }
        core.reconciler.motion_preference = app_cfg.motion_preference;
        #[cfg(feature = "screencopy")]
        let capture_streams = {
            let coord = CaptureStreamCoordinator::new();
            let p = ping_tx.clone();
            coord.decode_worker.set_wakeup(move || p.ping());
            coord
        };
        #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
        {
            let p = ping_tx.clone();
            core.audio_client.set_wakeup(move || p.ping());
        }
        {
            let p = ping_tx.clone();
            core.asset_worker.set_wakeup(move || p.ping());
        }
        {
            let p = ping_tx.clone();
            core.task_worker.set_wakeup(move || p.ping());
        }
        {
            let p = ping_tx.clone();
            core.system_samplers.set_wakeup(move || p.ping());
        }
        core.system.set_wakeup(move || ping_tx.ping());

        Ok(Self {
            conn,
            qh,
            loop_handle,
            core,
            next_activation_req_id: 1,
            pending_activation_callbacks: HashMap::new(),
            #[cfg(feature = "screencopy")]
            next_screencopy_req_id: 1,
            #[cfg(feature = "screencopy")]
            pending_screencopy_callbacks: HashMap::new(),
            #[cfg(feature = "screencopy")]
            capture_streams,
            inbox: Rc::new(RefCell::new(LoopInbox::default())),
            sub_mgr: SubscriptionManager::new(),
            needs_view_sync: true,
            #[cfg(feature = "control-ipc")]
            control_socket_override: app_cfg.control_socket_override,
            #[cfg(feature = "accessibility")]
            a11y_bridge,
            #[cfg(feature = "accessibility")]
            a11y_dirty: true,
            #[cfg(feature = "accessibility")]
            last_a11y_focused_surface: None,
        })
    }

    fn run_effect<R>(
        &mut self,
        wl: &mut WaylandState,
        f: impl FnOnce(&mut EffectCtx<'_, M>) -> R,
    ) -> R {
        let now = Instant::now();
        let (res, post) = {
            #[cfg(feature = "clipboard")]
            {
                let qh_ref = &self.qh;
                let core = &mut self.core;
                wl.with_outputs_and_clipboard(qh_ref, |outputs_slice, set_clip| {
                    core.run_effect(outputs_slice, Some(set_clip), now, f)
                })
            }
            #[cfg(not(feature = "clipboard"))]
            {
                self.core.run_effect(&wl.outputs[..], now, f)
            }
        };

        if post.trim_requested {
            wl.trim_idle_shm_pools();
        }
        for rk in post.dynamic_dirty_surfaces {
            if let Some(s) = self.core.reconciler.surfaces.get(&rk) {
                let rects = s.dirty_buffer_rects();
                wl.notify_surface_damage(rk, &rects, s.full_redraw);
            }
        }
        if !post.inline_messages.is_empty() {
            self.inbox
                .borrow_mut()
                .messages
                .extend(post.inline_messages);
        }
        #[cfg(feature = "accessibility")]
        if post.focus_changed {
            self.a11y_dirty = true;
        }

        let mut flush_wayland = false;
        #[cfg(feature = "ime")]
        for rk in post.ime_changed_surfaces {
            if let Some(surf) = self.core.reconciler.surfaces.get(&rk) {
                wl.sync_ime_for_surface(rk, &surf.spec.ime);
                flush_wayland = true;
            }
        }
        for (app_id, cb) in post.activation_requests {
            let req_id = self.next_activation_req_id;
            self.next_activation_req_id = self.next_activation_req_id.wrapping_add(1);
            if wl.request_activation_token(&self.qh, req_id, app_id) {
                self.pending_activation_callbacks.insert(req_id, cb);
                flush_wayland = true;
            } else {
                self.inbox.borrow_mut().messages.push_back(cb(Err(
                    WaywiError::unsupported_capability(Capability::XdgActivation),
                )));
            }
        }
        for (surface_key, token) in post.surface_activations {
            if wl.activate_surface(surface_key, token) {
                flush_wayland = true;
            }
        }
        #[cfg(feature = "screencopy")]
        for (target, options, cb) in post.screencopy_requests {
            let req_id = self.next_screencopy_req_id;
            self.next_screencopy_req_id = self.next_screencopy_req_id.wrapping_add(1).max(1);
            match wl.start_screencopy(&self.qh, req_id, &target, options) {
                Ok(()) => {
                    self.pending_screencopy_callbacks.insert(req_id, cb);
                    flush_wayland = true;
                }
                Err(err) => {
                    self.inbox.borrow_mut().messages.push_back(cb(Err(err)));
                }
            }
        }
        #[cfg(feature = "foreign-toplevel")]
        for action in post.toplevel_actions {
            if wl.apply_foreign_toplevel_action(&action) {
                flush_wayland = true;
            }
        }
        #[cfg(feature = "ext-workspace")]
        {
            let mut ws_acted = false;
            for action in post.ext_workspace_actions {
                if wl.apply_ext_workspace_action(&action) {
                    ws_acted = true;
                }
            }
            if ws_acted {
                wl.commit_ext_workspace();
                flush_wayland = true;
            }
        }
        #[cfg(feature = "virtual-keyboard")]
        for action in post.virtual_keyboard_actions {
            if wl.apply_virtual_keyboard_action(&self.qh, &action).is_ok() {
                flush_wayland = true;
            }
        }
        #[cfg(feature = "input-method")]
        for update in post.input_method_updates {
            if wl.apply_input_method_update(&update).is_ok() {
                flush_wayland = true;
            }
        }
        for drag in post.drag_starts {
            if wl.start_drag(&self.qh, drag) {
                flush_wayland = true;
            }
        }
        #[cfg(feature = "gamma-control")]
        for action in post.gamma_actions {
            if wl.apply_gamma_action(&self.qh, &action) {
                flush_wayland = true;
            }
        }
        #[cfg(feature = "output-power")]
        for action in post.output_power_actions {
            if wl.apply_output_power_action(&self.qh, &action) {
                flush_wayland = true;
            }
        }
        if flush_wayland {
            let _ = self.conn.flush();
        }
        res
    }
}

pub(crate) fn run_event_loop<A: Application>(app_cfg: App, conn: Connection) -> Result<()> {
    let app_name = app_cfg.name.clone().unwrap_or_else(|| "waywi".to_string());

    let (mut wl, queue, qh) = WaylandState::init(&conn)?;
    let mut event_loop: EventLoop<'static, WaylandState> = EventLoop::try_new().map_err(|e| {
        WaywiError::wayland_connection(format!("calloop EventLoop init failed: {e}"))
    })?;
    let loop_handle = event_loop.handle();

    WaylandSource::new(conn.clone(), queue)
        .insert(loop_handle.clone())
        .map_err(|e| WaywiError::wayland_connection(format!("WaylandSource insert failed: {e}")))?;

    let (ping_tx, ping_rx) = calloop_ping::make_ping()
        .map_err(|e| WaywiError::wayland_connection(format!("ping source creation failed: {e}")))?;
    let _ping_token = loop_handle
        .insert_source(ping_rx, |_, _, _| {})
        .map_err(|e| WaywiError::wayland_connection(format!("ping insert failed: {e}")))?;

    let mut rt: LoopRuntime<A::Message> = LoopRuntime::new(
        conn.clone(),
        &mut wl,
        qh,
        loop_handle,
        ping_tx,
        app_cfg,
        app_name,
    )?;

    let mut state = rt.run_effect(&mut wl, |ctx| A::init(ctx))?;

    if rt.core.quit_requested {
        wl.cleanup_loop_sources();
        rt.sub_mgr.cleanup(&rt.loop_handle);
        rt.core.system_samplers.stop_worker();
        rt.core.system.stop_idle_workers();
        crate::sync::drain_retired_threads();
        return Ok(());
    }

    // Establish initial surfaces and subscriptions from `init()`'s returned state before
    // collecting timers or dispatching `update()` messages so slow `init()` effects cannot cause
    // short `ctx.after(...)` timers to skip the initial view state.
    present::sync_view_until_settled::<A>(&mut rt, &mut wl, &mut state)?;
    present::present_dirty_surfaces(&mut rt, &mut wl)?;
    let _ = conn.flush();

    loop {
        let now = Instant::now();
        sources::collect_sources(&mut rt, &mut wl, now);
        wayland_dispatch::drain_wayland_events(&mut rt, &mut wl);

        // Phase 3: process queued application messages through update(state, msg, ctx).
        let mut pending_msgs = std::mem::take(&mut rt.inbox.borrow_mut().messages);
        if !pending_msgs.is_empty() {
            rt.needs_view_sync = true;
            for msg in pending_msgs.drain(..) {
                rt.run_effect(&mut wl, |ctx| A::update(&mut state, msg, ctx))?;
                if rt.core.quit_requested {
                    break;
                }
            }
        }
        if rt.core.quit_requested {
            break;
        }

        if rt.needs_view_sync {
            present::sync_view_until_settled::<A>(&mut rt, &mut wl, &mut state)?;
            if rt.core.quit_requested {
                break;
            }
        } else {
            #[cfg(feature = "accessibility")]
            if rt.a11y_dirty {
                rt.a11y_dirty = false;
                rt.last_a11y_focused_surface = wl.focused_keyboard_surface;
                rt.a11y_bridge.sync(
                    &rt.core.reconciler.surfaces,
                    &rt.core.reconciler.arena,
                    wl.focused_keyboard_surface,
                );
            }
        }
        present::present_dirty_surfaces(&mut rt, &mut wl)?;
        let _ = conn.flush();

        let timeout = present::compute_wakeup_timeout(&mut rt);
        event_loop
            .dispatch(timeout, &mut wl)
            .map_err(|e| WaywiError::wayland_connection(format!("calloop dispatch failed: {e}")))?;
    }

    present::shutdown_surfaces(&mut rt, &mut wl, &conn);
    Ok(())
}

/// Composes live runtime capabilities from compile-time flags, Wayland protocol globals, and
/// Layer-3 audio / compositor / D-Bus runtime probes (orchestrated strictly at Layer 4).
fn compose_live_capabilities(wl: &WaylandState) -> crate::capabilities::Capabilities {
    use crate::capabilities::{Capabilities, CapabilitiesExt, Capability};

    let mut caps = Capabilities::from_compile_features();
    wl.populate_wayland_capabilities(&mut caps);
    #[cfg(feature = "pipewire")]
    caps.set(
        Capability::PipeWire,
        crate::audio::backend::pipewire_runtime_available(),
    );
    #[cfg(not(feature = "pipewire"))]
    caps.set(Capability::PipeWire, false);
    #[cfg(feature = "pulseaudio")]
    caps.set(
        Capability::PulseAudio,
        crate::audio::backend::pulseaudio_runtime_available(),
    );
    #[cfg(not(feature = "pulseaudio"))]
    caps.set(Capability::PulseAudio, false);
    #[cfg(feature = "alsa")]
    caps.set(
        Capability::Alsa,
        crate::audio::backend::alsa_runtime_available(),
    );
    #[cfg(not(feature = "alsa"))]
    caps.set(Capability::Alsa, false);
    caps.set(
        Capability::AudioPlayback,
        cfg!(feature = "audio-playback")
            || caps.has(Capability::PipeWire)
            || caps.has(Capability::PulseAudio)
            || caps.has(Capability::Alsa),
    );
    caps.set(
        Capability::AudioCapture,
        caps.has(Capability::PipeWire)
            || caps.has(Capability::PulseAudio)
            || caps.has(Capability::Alsa),
    );
    caps.set(
        Capability::HyprlandIpc,
        cfg!(feature = "hyprland-ipc") && std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some(),
    );
    caps.set(
        Capability::SwayIpc,
        cfg!(feature = "sway-ipc") && std::env::var_os("SWAYSOCK").is_some(),
    );
    caps.set(
        Capability::Dbus,
        cfg!(feature = "dbus") && dbus_socket_available(),
    );
    #[cfg(feature = "pam")]
    caps.set(Capability::Pam, crate::pam::is_pam_available());
    #[cfg(not(feature = "pam"))]
    caps.set(Capability::Pam, false);
    caps
}

fn dbus_socket_available() -> bool {
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some()
        || std::env::var_os("DBUS_SYSTEM_BUS_ADDRESS").is_some()
        || std::path::Path::new("/run/dbus/system_bus_socket").exists()
    {
        return true;
    }
    if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR")
        && std::path::Path::new(&runtime_dir).join("bus").exists()
    {
        return true;
    }
    false
}
