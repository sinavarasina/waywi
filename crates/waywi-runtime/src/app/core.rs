use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use wayland_client::Connection;

use crate::arena::FrameArenaPool;
use crate::asset::{AssetCache, AssetId};
use crate::capabilities::{Capabilities, Capability};
use crate::display::OutputInfo;
#[cfg(feature = "ext-workspace")]
use crate::effect::ExtWorkspaceAction;
#[cfg(feature = "foreign-toplevel")]
use crate::effect::ForeignToplevelAction;
#[cfg(feature = "gamma-control")]
use crate::effect::GammaAction;
#[cfg(feature = "output-power")]
use crate::effect::OutputPowerAction;
#[cfg(feature = "screencopy")]
use crate::effect::ScreencopyCallback;
#[cfg(feature = "virtual-keyboard")]
use crate::effect::VirtualKeyboardAction;
#[cfg(feature = "clipboard")]
use crate::effect::context::ClipboardSetter;
use crate::effect::{
    ActivationCallback, AssetCallback, AsyncAssetWorker, AsyncTaskWorker, BlockingTaskCallback,
    DragStartRequest, EffectCtx,
};
use crate::error::Result;
use crate::geometry::{LogicalSize, Point, ScaleFactor};
use crate::input::tablet::map_stylus_button_to_mouse;
use crate::input::{
    GestureEvent, Modifiers, MouseButton, TabletEvent, TabletToolEventKind, TabletToolId,
    TouchEvent, TouchPhase,
};
use crate::reconcile::surface::ReconcileReport;
use crate::reconcile::{PointerDispatch, ReconcileTargets, Reconciler, RetainedSurfaceKey};
use crate::render::{
    ActiveRenderer, MemoStore, RenderBackend, RendererPreference, enter_memo_scope,
};
use crate::surface::{SurfaceKey, Surfaces};
use crate::system::{SystemProviders, SystemSamplers};
use crate::text::SharedStr;
use crate::timer::TimerScheduler;

use super::memory::MemoryConfig;

/// Post-effect follow-up actions handled by the outer Wayland or headless runtime.
pub(crate) struct EffectPostWork<M> {
    pub(crate) activation_requests: Vec<(Option<String>, ActivationCallback<M>)>,
    pub(crate) surface_activations: Vec<(SurfaceKey, String)>,
    #[cfg(feature = "screencopy")]
    pub(crate) screencopy_requests: Vec<(
        crate::wayland_ext::ScreencopyTarget,
        crate::wayland_ext::ScreencopyOptions,
        ScreencopyCallback<M>,
    )>,
    pub(crate) dynamic_dirty_surfaces: Vec<RetainedSurfaceKey>,
    #[cfg(feature = "foreign-toplevel")]
    pub(crate) toplevel_actions: Vec<ForeignToplevelAction>,
    #[cfg(feature = "ext-workspace")]
    pub(crate) ext_workspace_actions: Vec<ExtWorkspaceAction>,
    #[cfg(feature = "virtual-keyboard")]
    pub(crate) virtual_keyboard_actions: Vec<VirtualKeyboardAction>,
    #[cfg(feature = "input-method")]
    pub(crate) input_method_updates: Vec<crate::wayland_ext::InputMethodUpdate>,
    pub(crate) drag_starts: Vec<DragStartRequest>,
    #[cfg(feature = "gamma-control")]
    pub(crate) gamma_actions: Vec<GammaAction>,
    #[cfg(feature = "output-power")]
    pub(crate) output_power_actions: Vec<OutputPowerAction>,
    pub(crate) inline_messages: Vec<M>,
    #[cfg(feature = "accessibility")]
    pub(crate) focus_changed: bool,
    #[cfg(feature = "ime")]
    pub(crate) ime_changed_surfaces: Vec<RetainedSurfaceKey>,
    pub(crate) trim_requested: bool,
}

/// Shared runtime engine owning all Wayland-independent subsystems used by both
/// [`LoopRuntime`](super::event_loop::LoopRuntime) and [`HeadlessRuntime`](super::HeadlessRuntime).
pub(crate) struct CoreEngine<M: Clone + 'static> {
    pub(crate) capabilities: Capabilities,
    pub(crate) memory: MemoryConfig,
    pub(crate) app_name: SharedStr,
    pub(crate) assets: AssetCache,
    pub(crate) asset_worker: AsyncAssetWorker,
    pub(crate) next_asset_job_id: u64,
    pub(crate) pending_asset_callbacks: HashMap<u64, AssetCallback<M>>,
    pub(crate) task_worker: AsyncTaskWorker,
    pub(crate) next_task_job_id: u64,
    pub(crate) pending_task_callbacks: HashMap<u64, BlockingTaskCallback<M>>,
    pub(crate) run_blocking_inline: bool,
    pub(crate) system: SystemProviders,
    pub(crate) system_samplers: SystemSamplers<M>,
    pub(crate) renderer: ActiveRenderer,
    pub(crate) arena: FrameArenaPool,
    pub(crate) memo_store: MemoStore,
    pub(crate) reconciler: Reconciler<M>,
    pub(crate) timers: TimerScheduler<M>,
    pub(crate) configured_sizes: HashMap<RetainedSurfaceKey, LogicalSize>,
    pub(crate) surface_scales: HashMap<RetainedSurfaceKey, ScaleFactor>,
    pub(crate) primary_touch_id: Option<i32>,
    pub(crate) claimed_touch_ids: Vec<i32>,
    pub(crate) claimed_tablet_tools: Vec<TabletToolId>,
    pub(crate) fallback_down_tablet_tools: Vec<TabletToolId>,
    pub(crate) deferred_focus_actions: Vec<crate::effect::FocusAction>,
    pub(crate) quit_requested: bool,

    #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
    pub(crate) audio_client: crate::audio::AudioClient,
    #[cfg(any(
        feature = "pipewire",
        feature = "pulseaudio",
        feature = "alsa",
        feature = "audio-playback"
    ))]
    pub(crate) player: crate::audio::AudioPlayer,
    #[cfg(feature = "hyprland-ipc")]
    pub(crate) hyprland_client: Option<crate::compositor::hyprland::HyprlandClient>,
    #[cfg(feature = "sway-ipc")]
    pub(crate) sway_client: Option<crate::compositor::sway::SwayClient>,
    #[cfg(feature = "dbus")]
    pub(crate) dbus_client: crate::dbus::DbusClient,
    #[cfg(feature = "pam")]
    pub(crate) pam_client: crate::pam::PamClient,
}

impl<M: Clone + 'static> CoreEngine<M> {
    pub(crate) fn new(
        mut capabilities: Capabilities,
        renderer_pref: RendererPreference,
        wayland_conn: Option<&Connection>,
        memory: MemoryConfig,
        app_name: SharedStr,
        probe_session_ipc: bool,
    ) -> Result<Self> {
        let display_owner = wayland_conn.map(crate::wayland::raw_handles::boxed_display_owner);
        let renderer = ActiveRenderer::from_preference(renderer_pref, display_owner, &memory)?;
        capabilities.set(Capability::GpuRenderer, renderer.is_gpu_active());

        #[cfg(feature = "hyprland-ipc")]
        let hyprland_client = if probe_session_ipc {
            let client = crate::compositor::hyprland::HyprlandClient::from_env().ok();
            capabilities.set(Capability::HyprlandIpc, client.is_some());
            client
        } else {
            None
        };

        #[cfg(feature = "sway-ipc")]
        let sway_client = if probe_session_ipc {
            let client = crate::compositor::sway::SwayClient::from_env().ok();
            capabilities.set(Capability::SwayIpc, client.is_some());
            client
        } else {
            None
        };

        #[cfg(feature = "dbus")]
        let dbus_client = crate::dbus::DbusClient::with_config(
            memory.dbus_cache_snapshots,
            memory.dbus_idle_disconnect,
        );

        #[cfg(feature = "global-shortcuts")]
        if probe_session_ipc {
            capabilities.set(
                Capability::GlobalShortcuts,
                capabilities.has(Capability::Dbus),
            );
        }

        let _ = probe_session_ipc;

        Ok(Self {
            capabilities,
            assets: AssetCache::with_default_retention(memory.default_asset_retention),
            asset_worker: AsyncAssetWorker::new(),
            next_asset_job_id: 1,
            pending_asset_callbacks: HashMap::new(),
            task_worker: AsyncTaskWorker::new(),
            next_task_job_id: 1,
            pending_task_callbacks: HashMap::new(),
            run_blocking_inline: !probe_session_ipc,
            system: SystemProviders::new(),
            system_samplers: if probe_session_ipc {
                SystemSamplers::new_background()
            } else {
                SystemSamplers::new()
            },
            renderer,
            arena: FrameArenaPool::with_limits(
                memory.arena_initial_bytes,
                memory.arena_max_retain_bytes,
            ),
            memo_store: MemoStore::default(),
            reconciler: Reconciler::new(),
            timers: TimerScheduler::new(),
            configured_sizes: HashMap::new(),
            surface_scales: HashMap::new(),
            primary_touch_id: None,
            claimed_touch_ids: Vec::new(),
            claimed_tablet_tools: Vec::new(),
            fallback_down_tablet_tools: Vec::new(),
            deferred_focus_actions: Vec::new(),
            quit_requested: false,
            #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
            audio_client: crate::audio::AudioClient::new(),
            #[cfg(any(
                feature = "pipewire",
                feature = "pulseaudio",
                feature = "alsa",
                feature = "audio-playback"
            ))]
            player: crate::audio::AudioPlayer::with_cache_limit(memory.sound_cache_max_bytes),
            #[cfg(feature = "hyprland-ipc")]
            hyprland_client,
            #[cfg(feature = "sway-ipc")]
            sway_client,
            #[cfg(feature = "dbus")]
            dbus_client,
            #[cfg(feature = "pam")]
            pam_client: crate::pam::PamClient::new(),
            memory,
            app_name,
        })
    }

    pub(crate) fn run_effect<R>(
        &mut self,
        outputs: &[OutputInfo],
        #[cfg(feature = "clipboard")] clipboard_writer: Option<ClipboardSetter<'_>>,
        now: Instant,
        f: impl FnOnce(&mut EffectCtx<'_, M>) -> R,
    ) -> (R, EffectPostWork<M>) {
        let mut trim_requested = false;
        let mut pending_after: Vec<(Duration, M)> = Vec::new();
        let mut pending_asset_jobs = Vec::new();
        let mut pending_blocking_tasks = Vec::new();
        let mut reloaded_assets: Vec<crate::effect::context::ReloadedAssetUpdate> = Vec::new();
        let mut dynamic_asset_updates: Vec<crate::effect::context::DynamicAssetUpdate> = Vec::new();
        let mut evicted_assets: Vec<AssetId> = Vec::new();
        let mut activation_requests = Vec::new();
        let mut surface_activations = Vec::new();
        #[cfg(feature = "screencopy")]
        let mut screencopy_requests = Vec::new();
        #[cfg(feature = "foreign-toplevel")]
        let mut toplevel_actions = Vec::new();
        #[cfg(feature = "ext-workspace")]
        let mut ext_workspace_actions = Vec::new();
        #[cfg(feature = "virtual-keyboard")]
        let mut virtual_keyboard_actions = Vec::new();
        #[cfg(feature = "input-method")]
        let mut input_method_updates = Vec::new();
        let mut drag_starts = Vec::new();
        let mut focus_actions = Vec::new();
        #[cfg(feature = "gamma-control")]
        let mut gamma_actions = Vec::new();
        #[cfg(feature = "output-power")]
        let mut output_power_actions = Vec::new();

        #[cfg(feature = "clipboard")]
        let has_clipboard = clipboard_writer.is_some();
        #[cfg(feature = "clipboard")]
        let mut clip_holder = clipboard_writer;
        #[cfg(feature = "clipboard")]
        let mut clip_forward = |sel: crate::clipboard::ClipboardSelection,
                                entries: Vec<(String, Vec<u8>)>| {
            clip_holder
                .as_deref_mut()
                .expect("clipboard_writer present")(sel, entries)
        };

        #[cfg(feature = "text")]
        let frame_seq = self.reconciler.frame_seq;

        let result = {
            let mut ctx = EffectCtx {
                quit_requested: &mut self.quit_requested,
                trim_requested: &mut trim_requested,
                capabilities: &self.capabilities,
                outputs,
                memory_config: &self.memory,
                assets: &mut self.assets,
                pending_asset_jobs: &mut pending_asset_jobs,
                pending_blocking_tasks: &mut pending_blocking_tasks,
                system: &mut self.system,
                pending_after: &mut pending_after,
                reloaded_assets: &mut reloaded_assets,
                dynamic_asset_updates: &mut dynamic_asset_updates,
                evicted_assets: &mut evicted_assets,
                pending_activation_requests: &mut activation_requests,
                pending_surface_activations: &mut surface_activations,
                #[cfg(feature = "screencopy")]
                pending_screencopy_requests: &mut screencopy_requests,
                #[cfg(feature = "foreign-toplevel")]
                pending_toplevel_actions: &mut toplevel_actions,
                #[cfg(feature = "ext-workspace")]
                pending_ext_workspace_actions: &mut ext_workspace_actions,
                #[cfg(feature = "virtual-keyboard")]
                pending_virtual_keyboard_actions: &mut virtual_keyboard_actions,
                #[cfg(feature = "input-method")]
                pending_input_method_updates: &mut input_method_updates,
                pending_drag_starts: &mut drag_starts,
                pending_focus_actions: &mut focus_actions,
                #[cfg(feature = "gamma-control")]
                pending_gamma_actions: &mut gamma_actions,
                #[cfg(feature = "output-power")]
                pending_output_power_actions: &mut output_power_actions,
                #[cfg(any(feature = "pipewire", feature = "pulseaudio", feature = "alsa"))]
                audio: &self.audio_client,
                #[cfg(any(
                    feature = "pipewire",
                    feature = "pulseaudio",
                    feature = "alsa",
                    feature = "audio-playback"
                ))]
                player: &self.player,
                #[cfg(feature = "hyprland-ipc")]
                hyprland: self.hyprland_client.as_ref(),
                #[cfg(feature = "sway-ipc")]
                sway: self.sway_client.as_ref(),
                #[cfg(feature = "dbus")]
                dbus: &self.dbus_client,
                #[cfg(feature = "pam")]
                pam: &self.pam_client,
                #[cfg(feature = "clipboard")]
                clipboard_writer: if has_clipboard {
                    Some(&mut clip_forward)
                } else {
                    None
                },
                #[cfg(feature = "text")]
                text_engine: &mut self.renderer.text_engine,
                #[cfg(feature = "text")]
                frame_seq,
            };
            f(&mut ctx)
        };

        for (delay, msg) in pending_after {
            self.timers.push_imperative(now + delay, msg);
        }
        for (path, cb) in pending_asset_jobs {
            let job_id = self.next_asset_job_id;
            self.next_asset_job_id = self.next_asset_job_id.wrapping_add(1);
            self.pending_asset_callbacks.insert(job_id, cb);
            self.asset_worker.submit(job_id, path);
        }
        let mut inline_messages = Vec::new();
        for (job, cb) in pending_blocking_tasks {
            if self.run_blocking_inline {
                let payload = job();
                inline_messages.push(cb(payload));
            } else {
                let job_id = self.next_task_job_id;
                self.next_task_job_id = self.next_task_job_id.wrapping_add(1);
                self.pending_task_callbacks.insert(job_id, cb);
                self.task_worker.submit(job_id, job);
            }
        }
        for (aid, rev, new_dims) in reloaded_assets {
            self.reconciler.invalidate_asset(aid, rev, new_dims);
        }
        let mut dynamic_dirty_surfaces = Vec::new();
        for (aid, rev, new_dims, damage) in dynamic_asset_updates {
            if let Some(img) = self.assets.get(aid) {
                self.renderer.sync_dynamic_rgba(
                    aid,
                    img.width,
                    img.height,
                    img.pixels.as_ref(),
                    damage,
                    crate::image::ImageFilter::Bilinear,
                );
            }
            self.reconciler.invalidate_asset_in_place(
                aid,
                rev,
                new_dims,
                &mut dynamic_dirty_surfaces,
            );
        }
        for aid in evicted_assets {
            self.renderer.evict_asset(aid);
        }
        if trim_requested {
            self.trim_memory();
        }
        #[cfg_attr(not(feature = "accessibility"), allow(unused_mut, unused_variables))]
        let mut focus_changed = false;
        let mut ime_changed_surfaces = Vec::new();
        for action in focus_actions {
            if !self.apply_focus_action(action, &mut inline_messages, &mut ime_changed_surfaces) {
                self.deferred_focus_actions.push(action);
            } else {
                #[cfg(feature = "accessibility")]
                {
                    focus_changed = true;
                }
            }
        }
        #[cfg(not(feature = "ime"))]
        let _ = ime_changed_surfaces;

        (
            result,
            EffectPostWork {
                activation_requests,
                surface_activations,
                #[cfg(feature = "screencopy")]
                screencopy_requests,
                dynamic_dirty_surfaces,
                #[cfg(feature = "foreign-toplevel")]
                toplevel_actions,
                #[cfg(feature = "ext-workspace")]
                ext_workspace_actions,
                #[cfg(feature = "virtual-keyboard")]
                virtual_keyboard_actions,
                #[cfg(feature = "input-method")]
                input_method_updates,
                drag_starts,
                #[cfg(feature = "gamma-control")]
                gamma_actions,
                #[cfg(feature = "output-power")]
                output_power_actions,
                inline_messages,
                #[cfg(feature = "accessibility")]
                focus_changed,
                #[cfg(feature = "ime")]
                ime_changed_surfaces,
                trim_requested,
            },
        )
    }

    fn apply_focus_action(
        &mut self,
        action: crate::effect::FocusAction,
        out_msgs: &mut Vec<M>,
        ime_changed_surfaces: &mut Vec<RetainedSurfaceKey>,
    ) -> bool {
        let mut matched_surface = false;
        match action {
            crate::effect::FocusAction::Focus(surface_key, element_key) => {
                let crate::reconcile::Reconciler {
                    surfaces, arena, ..
                } = &mut self.reconciler;
                for (&rk, surf) in surfaces {
                    if rk.surface_key != surface_key {
                        continue;
                    }
                    matched_surface = true;
                    let (_, ime_changed, on_blur, on_focus) =
                        surf.focus_element_key(arena, element_key);
                    if ime_changed && !ime_changed_surfaces.contains(&rk) {
                        ime_changed_surfaces.push(rk);
                    }
                    if let Some(m) = on_blur {
                        out_msgs.push(m);
                    }
                    if let Some(m) = on_focus {
                        out_msgs.push(m);
                    }
                }
            }
            crate::effect::FocusAction::Blur(surface_key) => {
                let crate::reconcile::Reconciler {
                    surfaces, arena, ..
                } = &mut self.reconciler;
                for (&rk, surf) in surfaces {
                    if rk.surface_key != surface_key {
                        continue;
                    }
                    matched_surface = true;
                    let (_, ime_changed, on_blur) = surf.blur_focus(arena);
                    if ime_changed && !ime_changed_surfaces.contains(&rk) {
                        ime_changed_surfaces.push(rk);
                    }
                    if let Some(m) = on_blur {
                        out_msgs.push(m);
                    }
                }
            }
        }
        matched_surface
    }

    pub(crate) fn trim_memory(&mut self) {
        self.assets.trim_reclaimable();
        self.renderer.trim_memory();
        self.reconciler.trim_memory();
        self.arena.trim();
        self.memo_store.trim();
        self.system.trim_memory();
        self.system_samplers.trim();
        #[cfg(any(
            feature = "pipewire",
            feature = "pulseaudio",
            feature = "alsa",
            feature = "audio-playback"
        ))]
        self.player.trim_memory();
        #[cfg(feature = "dbus")]
        self.dbus_client.trim_cache();
    }

    /// Collects due timers, system sampler ticks, completed async asset loads, and sprite
    /// animation frames, returning surface keys dirtied by animations.
    pub(crate) fn collect_core_due(
        &mut self,
        now: Instant,
        out_msgs: &mut VecDeque<M>,
    ) -> Vec<RetainedSurfaceKey> {
        self.collect_core_due_with_scope(now, crate::reconcile::AnimationTickScope::All, out_msgs)
    }

    pub(crate) fn collect_core_due_with_scope(
        &mut self,
        now: Instant,
        anim_scope: crate::reconcile::AnimationTickScope,
        out_msgs: &mut VecDeque<M>,
    ) -> Vec<RetainedSurfaceKey> {
        out_msgs.extend(self.timers.collect_due(now));
        out_msgs.extend(self.system_samplers.collect_due(now, &mut self.system));

        let mut redecoded_dirty: Vec<RetainedSurfaceKey> = Vec::new();
        for done in self.asset_worker.drain_completed() {
            match done {
                crate::effect::worker::AsyncAssetCompletion::Loaded {
                    job_id,
                    path,
                    format,
                    content_hash,
                    decoded,
                } => {
                    let asset_res = decoded.map(|dec| {
                        self.assets
                            .commit_worker_decoded(Some(path), format, content_hash, dec)
                    });
                    if let Some(cb) = self.pending_asset_callbacks.remove(&job_id) {
                        out_msgs.push_back(cb(asset_res));
                    }
                }
                crate::effect::worker::AsyncAssetCompletion::Redecoded { asset_id, decoded } => {
                    if self.assets.commit_redecoded(asset_id, decoded).is_some() {
                        self.reconciler
                            .mark_surfaces_using_asset_dirty(asset_id, &mut redecoded_dirty);
                    }
                }
            }
        }

        for done in self.task_worker.drain_completed() {
            if let Some(cb) = self.pending_task_callbacks.remove(&done.job_id)
                && let Some(payload) = done.payload
            {
                out_msgs.push_back(cb(payload));
            }
        }

        let (mut anim_dirty, _, anim_msgs) = self.reconciler.tick_animations_scoped(
            anim_scope,
            now,
            &mut self.renderer,
            &self.assets,
        );
        for rk in redecoded_dirty {
            if !anim_dirty.contains(&rk) {
                anim_dirty.push(rk);
            }
        }
        out_msgs.extend(anim_msgs);
        anim_dirty
    }

    #[must_use]
    pub(crate) fn next_core_deadline(&self, now: Instant) -> Option<Instant> {
        if self.system.has_async_updates() {
            return Some(now);
        }
        let next_timer = self.timers.next_deadline();
        let next_sys = self.system_samplers.next_deadline(now);
        let next_anim = self.reconciler.next_animation_deadline();
        [next_timer, next_sys, next_anim]
            .into_iter()
            .flatten()
            .min()
    }

    pub(crate) fn reconcile_view(
        &mut self,
        outputs: &[OutputInfo],
        now: Instant,
        build_view: impl FnOnce() -> Surfaces<M>,
    ) -> ReconcileReport<M> {
        let targets = ReconcileTargets {
            outputs,
            configured_sizes: &self.configured_sizes,
            surface_scales: &self.surface_scales,
            default_buffer_retention: self.memory.default_buffer_retention,
            app_name: &self.app_name,
        };
        let mut report = {
            let _memo_guard = enter_memo_scope(&mut self.memo_store);
            let declared = build_view();
            self.reconciler
                .reconcile(declared, &targets, &mut self.renderer, &self.assets, now)
        };
        if !self.deferred_focus_actions.is_empty() {
            let deferred = std::mem::take(&mut self.deferred_focus_actions);
            let mut deferred_ime_changed = Vec::new();
            for action in deferred {
                let _ = self.apply_focus_action(
                    action,
                    &mut report.focus_events,
                    &mut deferred_ime_changed,
                );
            }
            for rk in deferred_ime_changed {
                if !report.created_surfaces.contains(&rk) && !report.updated_surfaces.contains(&rk)
                {
                    report.updated_surfaces.push(rk);
                }
            }
        }
        self.memo_store.prune_stale();
        report
    }

    pub(crate) fn dispatch_pointer_result(
        &self,
        d: PointerDispatch<M>,
        out_msgs: &mut VecDeque<M>,
    ) -> bool {
        let mut dispatched = false;
        if let Some(msg) = d.on_blur {
            out_msgs.push_back(msg);
            dispatched = true;
        }
        if let Some(msg) = d.on_focus {
            out_msgs.push_back(msg);
            dispatched = true;
        }
        if d.focus_changed {
            dispatched = true;
        }
        if let Some(msg) = d.on_click {
            out_msgs.push_back(msg);
            dispatched = true;
        }
        #[cfg(any(
            feature = "pipewire",
            feature = "pulseaudio",
            feature = "alsa",
            feature = "audio-playback"
        ))]
        if let Some(sound) = d.click_sound {
            self.player.play_trigger(sound);
            dispatched = true;
        }
        if let Some(msg) = d.on_pointer {
            out_msgs.push_back(msg);
            dispatched = true;
        }
        if let Some(msg) = d.on_surface {
            out_msgs.push_back(msg);
            dispatched = true;
        }
        dispatched
    }

    pub(crate) fn dispatch_pointer_move(
        &mut self,
        key: RetainedSurfaceKey,
        pos: Point,
        modifiers: Modifiers,
        emit_move: bool,
        out_msgs: &mut VecDeque<M>,
    ) -> (bool, Option<crate::input::CursorShape>) {
        let Some(surf) = self.reconciler.surfaces.get_mut(&key) else {
            return (false, None);
        };
        let move_dispatch = surf.dispatch_pointer_move_at(pos, modifiers, emit_move);
        let cursor = move_dispatch.cursor;
        let mut dispatched = false;
        if let Some(tr) = move_dispatch.hover {
            if let Some(msg) = tr.on_leave {
                out_msgs.push_back(msg);
                dispatched = true;
            }
            if let Some(msg) = tr.on_hover {
                out_msgs.push_back(msg);
                dispatched = true;
            }
            #[cfg(any(
                feature = "pipewire",
                feature = "pulseaudio",
                feature = "alsa",
                feature = "audio-playback"
            ))]
            if let Some(sound) = tr.on_hover_sound {
                self.player.play_trigger(sound);
                dispatched = true;
            }
        }
        if let Some(msg) = move_dispatch.on_node_move {
            out_msgs.push_back(msg);
            dispatched = true;
        }
        if let Some(msg) = move_dispatch.on_surface_move {
            out_msgs.push_back(msg);
            dispatched = true;
        }
        (dispatched, Some(cursor))
    }

    /// Re-evaluates pointer hover and resolves [`CursorShape`](crate::input::CursorShape) on
    /// `key` at stationary `pos` after a layout or retained-transition change.
    ///
    /// Intentionally suppresses `on_hover_sound` on passive layout shifts so scrolling and reflow
    /// do not spam audio triggers; real pointer motion continues to play `on_hover_sound`.
    pub(crate) fn reconcile_stationary_hover(
        &mut self,
        key: RetainedSurfaceKey,
        pos: Point,
        mut push_msg: impl FnMut(M),
    ) -> Option<crate::input::CursorShape> {
        let surf = self.reconciler.surfaces.get_mut(&key)?;
        let (hover, cursor) = surf.reconcile_hover_and_cursor_at(pos);
        if let Some(tr) = hover {
            if let Some(msg) = tr.on_leave {
                push_msg(msg);
            }
            if let Some(msg) = tr.on_hover {
                push_msg(msg);
            }
        }
        Some(cursor)
    }

    /// Dispatches a multi-touch contact event to matching `on_touch` handlers, falling back
    /// the unclaimed primary contact to pointer down/move/up so buttons and sliders work on
    /// touchscreens without double-firing.
    pub(crate) fn dispatch_touch(
        &mut self,
        key: RetainedSurfaceKey,
        event: TouchEvent,
        out_msgs: &mut VecDeque<M>,
    ) -> bool {
        let Some(surf) = self.reconciler.surfaces.get_mut(&key) else {
            if matches!(event.phase, TouchPhase::Up | TouchPhase::Cancel) {
                self.claimed_touch_ids.retain(|id| *id != event.id);
                if self.primary_touch_id == Some(event.id) {
                    self.primary_touch_id = None;
                }
            }
            return false;
        };

        let mut dispatched = false;
        let td = surf.dispatch_touch(event);
        if let Some(msg) = td.on_node {
            out_msgs.push_back(msg);
            dispatched = true;
        }
        if let Some(msg) = td.on_surface {
            out_msgs.push_back(msg);
            dispatched = true;
        }

        match event.phase {
            TouchPhase::Down => {
                if td.handled_by_touch {
                    if !self.claimed_touch_ids.contains(&event.id) {
                        self.claimed_touch_ids.push(event.id);
                    }
                } else {
                    if self.primary_touch_id.is_none() {
                        self.primary_touch_id = Some(event.id);
                    }
                    if self.primary_touch_id == Some(event.id) {
                        let ptr = surf.dispatch_pointer_down_at(
                            &self.reconciler.arena,
                            event.position,
                            MouseButton::Left,
                            event.modifiers,
                        );
                        dispatched |= self.dispatch_pointer_result(ptr, out_msgs);
                    }
                }
            }
            TouchPhase::Move => {
                if !self.claimed_touch_ids.contains(&event.id)
                    && self.primary_touch_id == Some(event.id)
                {
                    dispatched |= self
                        .dispatch_pointer_move(key, event.position, event.modifiers, true, out_msgs)
                        .0;
                }
            }
            TouchPhase::Up | TouchPhase::Cancel => {
                let was_claimed = if let Some(idx) =
                    self.claimed_touch_ids.iter().position(|id| *id == event.id)
                {
                    self.claimed_touch_ids.swap_remove(idx);
                    true
                } else {
                    false
                };
                let was_primary = self.primary_touch_id == Some(event.id);
                if was_primary {
                    self.primary_touch_id = None;
                }
                if !was_claimed && was_primary {
                    let ptr = surf.dispatch_pointer_up_at(
                        event.position,
                        MouseButton::Left,
                        event.modifiers,
                    );
                    let leave_msg = surf.update_hover(None).and_then(|tr| tr.on_leave);
                    dispatched |= self.dispatch_pointer_result(ptr, out_msgs);
                    if let Some(msg) = leave_msg {
                        out_msgs.push_back(msg);
                        dispatched = true;
                    }
                }
            }
        }

        dispatched
    }

    /// Dispatches a touchpad multi-finger gesture event to hit-tested element and surface
    /// `on_gesture` handlers.
    pub(crate) fn dispatch_gesture(
        &self,
        key: RetainedSurfaceKey,
        event: GestureEvent,
        out_msgs: &mut VecDeque<M>,
    ) -> bool {
        let Some(surf) = self.reconciler.surfaces.get(&key) else {
            return false;
        };
        let gd = surf.dispatch_gesture(event);
        let mut dispatched = false;
        if let Some(msg) = gd.on_node {
            out_msgs.push_back(msg);
            dispatched = true;
        }
        if let Some(msg) = gd.on_surface {
            out_msgs.push_back(msg);
            dispatched = true;
        }
        dispatched
    }

    /// Dispatches a pen tablet tool or pad event to matching `on_tablet` handlers, falling
    /// back unclaimed stylus actions to pointer hover/down/move/up so standard buttons and
    /// sliders keep working even when a compositor disables pointer emulation for `tablet-v2`.
    pub(crate) fn dispatch_tablet(
        &mut self,
        key: RetainedSurfaceKey,
        event: TabletEvent,
        out_msgs: &mut VecDeque<M>,
    ) -> bool {
        let Some(surf) = self.reconciler.surfaces.get_mut(&key) else {
            if let TabletEvent::Tool(ref tool_ev) = event
                && matches!(
                    tool_ev.kind,
                    TabletToolEventKind::Up | TabletToolEventKind::ProximityOut
                )
            {
                self.claimed_tablet_tools
                    .retain(|id| *id != tool_ev.tool_id);
                self.fallback_down_tablet_tools
                    .retain(|id| *id != tool_ev.tool_id);
            }
            return false;
        };

        let td = surf.dispatch_tablet(event);
        let mut dispatched = false;
        if let Some(msg) = td.on_node {
            out_msgs.push_back(msg);
            dispatched = true;
        }
        if let Some(msg) = td.on_surface {
            out_msgs.push_back(msg);
            dispatched = true;
        }

        let TabletEvent::Tool(tool_ev) = event else {
            return dispatched;
        };

        let tool_id = tool_ev.tool_id;
        let is_fallback_down = self.fallback_down_tablet_tools.contains(&tool_id);
        let is_claimed = self.claimed_tablet_tools.contains(&tool_id);

        match tool_ev.kind {
            TabletToolEventKind::ProximityIn => {
                if !td.handled_by_tablet && !is_claimed {
                    dispatched |= self
                        .dispatch_pointer_move(
                            key,
                            tool_ev.position,
                            tool_ev.modifiers,
                            false,
                            out_msgs,
                        )
                        .0;
                }
            }
            TabletToolEventKind::Motion => {
                if is_fallback_down || (!td.handled_by_tablet && !is_claimed) {
                    dispatched |= self
                        .dispatch_pointer_move(
                            key,
                            tool_ev.position,
                            tool_ev.modifiers,
                            true,
                            out_msgs,
                        )
                        .0;
                }
            }
            TabletToolEventKind::Down => {
                if td.handled_by_tablet {
                    self.fallback_down_tablet_tools.retain(|id| *id != tool_id);
                    if !self.claimed_tablet_tools.contains(&tool_id) {
                        self.claimed_tablet_tools.push(tool_id);
                    }
                } else {
                    self.claimed_tablet_tools.retain(|id| *id != tool_id);
                    if !self.fallback_down_tablet_tools.contains(&tool_id) {
                        self.fallback_down_tablet_tools.push(tool_id);
                    }
                    let ptr = surf.dispatch_pointer_down_at(
                        &self.reconciler.arena,
                        tool_ev.position,
                        MouseButton::Left,
                        tool_ev.modifiers,
                    );
                    dispatched |= self.dispatch_pointer_result(ptr, out_msgs);
                }
            }
            TabletToolEventKind::Up => {
                let was_claimed = if let Some(idx) = self
                    .claimed_tablet_tools
                    .iter()
                    .position(|id| *id == tool_id)
                {
                    self.claimed_tablet_tools.swap_remove(idx);
                    true
                } else {
                    false
                };
                let was_fallback_down = if let Some(idx) = self
                    .fallback_down_tablet_tools
                    .iter()
                    .position(|id| *id == tool_id)
                {
                    self.fallback_down_tablet_tools.swap_remove(idx);
                    true
                } else {
                    false
                };
                if was_fallback_down || (!was_claimed && !td.handled_by_tablet) {
                    let ptr = surf.dispatch_pointer_up_at(
                        tool_ev.position,
                        MouseButton::Left,
                        tool_ev.modifiers,
                    );
                    dispatched |= self.dispatch_pointer_result(ptr, out_msgs);
                }
            }
            TabletToolEventKind::ProximityOut => {
                let was_claimed = if let Some(idx) = self
                    .claimed_tablet_tools
                    .iter()
                    .position(|id| *id == tool_id)
                {
                    self.claimed_tablet_tools.swap_remove(idx);
                    true
                } else {
                    false
                };
                let was_fallback_down = if let Some(idx) = self
                    .fallback_down_tablet_tools
                    .iter()
                    .position(|id| *id == tool_id)
                {
                    self.fallback_down_tablet_tools.swap_remove(idx);
                    true
                } else {
                    false
                };
                if was_fallback_down {
                    let ptr = surf.dispatch_pointer_up_at(
                        tool_ev.position,
                        MouseButton::Left,
                        tool_ev.modifiers,
                    );
                    dispatched |= self.dispatch_pointer_result(ptr, out_msgs);
                }
                if (was_fallback_down || (!was_claimed && !td.handled_by_tablet))
                    && let Some(surf) = self.reconciler.surfaces.get_mut(&key)
                    && let Some(tr) = surf.update_hover(None)
                    && let Some(msg) = tr.on_leave
                {
                    out_msgs.push_back(msg);
                    dispatched = true;
                }
            }
            TabletToolEventKind::Button { button, pressed } => {
                if !is_claimed && !td.handled_by_tablet {
                    let mb = map_stylus_button_to_mouse(button);
                    let ptr = if pressed {
                        surf.dispatch_pointer_down_at(
                            &self.reconciler.arena,
                            tool_ev.position,
                            mb,
                            tool_ev.modifiers,
                        )
                    } else {
                        surf.dispatch_pointer_up_at(tool_ev.position, mb, tool_ev.modifiers)
                    };
                    dispatched |= self.dispatch_pointer_result(ptr, out_msgs);
                }
            }
        }

        dispatched
    }
}
