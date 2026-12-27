use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use crate::animation::MotionPreference;
use crate::capabilities::{Capabilities, Capability};
use crate::display::OutputInfo;
pub use crate::effect::DragStartRequest as HeadlessDragStart;
#[cfg(feature = "ext-workspace")]
pub use crate::effect::ExtWorkspaceAction as HeadlessExtWorkspaceAction;
#[cfg(feature = "foreign-toplevel")]
pub use crate::effect::ForeignToplevelAction as HeadlessToplevelAction;
#[cfg(feature = "gamma-control")]
pub use crate::effect::GammaAction as HeadlessGammaAction;
#[cfg(feature = "output-power")]
pub use crate::effect::OutputPowerAction as HeadlessOutputPowerAction;
#[cfg(feature = "virtual-keyboard")]
pub use crate::effect::VirtualKeyboardAction as HeadlessVirtualKeyboardAction;
use crate::error::{Result, WaywiError};
use crate::geometry::{Affine2D, Bounds, LogicalPx, LogicalSize, Point};
use crate::input::{
    CursorShape, DndEvent, ElementKey, GestureEvent, ImeConfig, ImeEvent, KeyEvent, Modifiers,
    MouseButton, PointerConstraintMode, RelativePointerEvent, ScrollEvent, ScrollSource,
    TabletEvent, TouchEvent,
};
use crate::reconcile::{NodeArena, RetainedSurfaceKey};
use crate::render::{FrameScene, RenderBackend, RendererPreference};
#[cfg(feature = "screencopy")]
use crate::subscription::SubscriptionKey;
use crate::surface::{BackgroundBlur, ColorSpace, SurfaceKey, WindowDecoration, WindowIcon};
use crate::text::SharedStr;
#[cfg(feature = "screencopy")]
use crate::wayland_ext::{
    CaptureFrameMeta, CaptureStreamConfig, CaptureStreamEvent, CaptureStreamFrame,
    CaptureTransport, ScreencopyFrame, ScreencopyTarget,
};

use super::core::{CoreEngine, EffectPostWork};
use super::memory::MemoryConfig;
use super::runner::Application;
use super::subscription_mgr::flatten_specs;

/// Read-only layout and transform snapshot of a retained UI node returned by
/// [`HeadlessRuntime::surface_node_layout`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HeadlessNodeLayout {
    pub key: Option<ElementKey>,
    pub bounds: Bounds,
    pub world_bounds: Bounds,
    pub affine: Affine2D,
    pub visible: bool,
    pub opacity: f32,
    pub depth: usize,
    pub child_count: usize,
}

fn collect_node_layouts<M>(
    arena: &NodeArena<M>,
    list: waywi_ui::reconcile::ChildList,
    depth: usize,
    out: &mut Vec<HeadlessNodeLayout>,
) {
    let mut cur = list.first;
    while let Some(link) = cur {
        let slot = arena.tree_slot(link);
        let geom = arena.geom(link);
        out.push(HeadlessNodeLayout {
            key: slot.key,
            bounds: geom.bounds,
            world_bounds: geom.world_bounds,
            affine: geom.affine,
            visible: slot.visible(),
            opacity: geom.opacity,
            depth,
            child_count: slot.child_count as usize,
        });
        collect_node_layouts(arena, slot.children(), depth + 1, out);
        cur = slot.next_sibling;
    }
}

#[cfg(feature = "screencopy")]
type HeadlessCaptureStreamSub<M> = (
    SubscriptionKey,
    ScreencopyTarget,
    CaptureStreamConfig,
    crate::arena::FrameSharedFn<CaptureStreamEvent, M>,
);

/// Deterministic headless runtime driving any [`Application`] without opening a Wayland socket.
///
/// Designed for unit/integration tests and Criterion event-dispatch benchmarks verifying view
/// reconciliation, memo skipping, zero steady-state arena leaks, hit-testing, timers, memory
/// trimming, and rendering pipelines cleanly.
pub struct HeadlessRuntime<A: Application> {
    state: A::State,
    outputs: Vec<OutputInfo>,
    core: CoreEngine<A::Message>,
    clock: Instant,
    inbox: VecDeque<A::Message>,
    frame_buffers: HashMap<RetainedSurfaceKey, Vec<u8>>,
    last_dirty_rects: HashMap<RetainedSurfaceKey, Vec<Bounds>>,
    pointer_focus: Option<(RetainedSurfaceKey, Point)>,
    activation_seq: u64,
    activated_surfaces: Vec<(SurfaceKey, String)>,
    #[cfg(feature = "screencopy")]
    synthetic_screencopy: Option<ScreencopyFrame>,
    #[cfg(feature = "screencopy")]
    capture_stream_subs: Vec<HeadlessCaptureStreamSub<A::Message>>,
    #[cfg(feature = "screencopy")]
    capture_stream_assets: HashMap<SubscriptionKey, crate::image::ImageAsset>,
    #[cfg(feature = "foreign-toplevel")]
    recorded_toplevel_actions: Vec<HeadlessToplevelAction>,
    #[cfg(feature = "ext-workspace")]
    recorded_ext_workspace_actions: Vec<HeadlessExtWorkspaceAction>,
    #[cfg(feature = "virtual-keyboard")]
    recorded_virtual_keyboard_actions: Vec<HeadlessVirtualKeyboardAction>,
    #[cfg(feature = "input-method")]
    recorded_input_method_updates: Vec<crate::wayland_ext::InputMethodUpdate>,
    #[cfg(feature = "input-method")]
    input_method_subs:
        Vec<crate::arena::FrameSharedFn<crate::wayland_ext::InputMethodEvent, A::Message>>,
    recorded_drag_starts: Vec<HeadlessDragStart>,
    #[cfg(feature = "gamma-control")]
    recorded_gamma_actions: Vec<HeadlessGammaAction>,
    #[cfg(feature = "output-power")]
    recorded_output_power_actions: Vec<HeadlessOutputPowerAction>,
    #[cfg(feature = "output-power")]
    output_power_subs:
        Vec<crate::arena::FrameSharedFn<crate::wayland_ext::OutputPowerEvent, A::Message>>,
    capabilities_subs: Vec<crate::arena::FrameSharedFn<Capabilities, A::Message>>,
    #[cfg(feature = "accessibility")]
    a11y_tree_state: crate::accessibility::AccessibilityTreeState,
}

impl<A: Application> std::fmt::Debug for HeadlessRuntime<A> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HeadlessRuntime")
            .field("outputs", &self.outputs.len())
            .finish_non_exhaustive()
    }
}

impl<A: Application> HeadlessRuntime<A> {
    /// Boots `A` against a synthetic output list and explicit [`Capabilities`].
    ///
    /// Note that [`Capability::GpuRenderer`] is reconciled on startup to reflect whether the
    /// active renderer actually initialized with GPU acceleration (which may fall back to
    /// software on headless/CI hosts without a Vulkan/GLES adapter).
    pub fn new(capabilities: Capabilities, outputs: Vec<OutputInfo>) -> Result<Self> {
        Self::with_memory(
            capabilities,
            outputs,
            RendererPreference::Auto,
            MemoryConfig::default(),
        )
    }

    /// Boots `A` against synthetic outputs using an explicit [`RendererPreference`].
    pub fn new_with_renderer(
        capabilities: Capabilities,
        outputs: Vec<OutputInfo>,
        renderer_pref: RendererPreference,
    ) -> Result<Self> {
        Self::with_memory(
            capabilities,
            outputs,
            renderer_pref,
            MemoryConfig::default(),
        )
    }

    /// Boots `A` against synthetic outputs using an explicit [`RendererPreference`] and
    /// [`MemoryConfig`].
    pub fn with_memory(
        capabilities: Capabilities,
        outputs: Vec<OutputInfo>,
        renderer_pref: RendererPreference,
        memory: MemoryConfig,
    ) -> Result<Self> {
        let mut core = CoreEngine::new(
            capabilities,
            renderer_pref,
            None,
            memory,
            SharedStr::from_static("waywi-headless"),
            false,
        )?;
        let now = Instant::now();
        let (init_res, post) = core.run_effect(
            &outputs,
            #[cfg(feature = "clipboard")]
            None,
            now,
            |ctx| A::init(ctx),
        );
        let state = init_res?;

        let mut rt = Self {
            state,
            outputs,
            core,
            clock: now,
            inbox: VecDeque::new(),
            frame_buffers: HashMap::new(),
            last_dirty_rects: HashMap::new(),
            pointer_focus: None,
            activation_seq: 0,
            activated_surfaces: Vec::new(),
            #[cfg(feature = "screencopy")]
            synthetic_screencopy: None,
            #[cfg(feature = "screencopy")]
            capture_stream_subs: Vec::new(),
            #[cfg(feature = "screencopy")]
            capture_stream_assets: HashMap::new(),
            #[cfg(feature = "foreign-toplevel")]
            recorded_toplevel_actions: Vec::new(),
            #[cfg(feature = "ext-workspace")]
            recorded_ext_workspace_actions: Vec::new(),
            #[cfg(feature = "virtual-keyboard")]
            recorded_virtual_keyboard_actions: Vec::new(),
            #[cfg(feature = "input-method")]
            recorded_input_method_updates: Vec::new(),
            #[cfg(feature = "input-method")]
            input_method_subs: Vec::new(),
            recorded_drag_starts: Vec::new(),
            #[cfg(feature = "gamma-control")]
            recorded_gamma_actions: Vec::new(),
            #[cfg(feature = "output-power")]
            recorded_output_power_actions: Vec::new(),
            #[cfg(feature = "output-power")]
            output_power_subs: Vec::new(),
            capabilities_subs: Vec::new(),
            #[cfg(feature = "accessibility")]
            a11y_tree_state: crate::accessibility::AccessibilityTreeState::default(),
        };
        rt.drain_post_work(post);
        rt.step_at(now)?;
        Ok(rt)
    }

    fn drain_post_work(&mut self, post: EffectPostWork<A::Message>) {
        self.inbox.extend(post.inline_messages);
        let supported = self.core.capabilities.has(Capability::XdgActivation);
        for (_app_id, callback) in post.activation_requests {
            let result = if supported {
                self.activation_seq = self.activation_seq.saturating_add(1);
                Ok(format!("headless-activation-token-{}", self.activation_seq))
            } else {
                Err(WaywiError::unsupported_capability(
                    Capability::XdgActivation,
                ))
            };
            self.inbox.push_back(callback(result));
        }
        if supported {
            self.activated_surfaces.extend(post.surface_activations);
        }

        #[cfg(feature = "screencopy")]
        {
            for (target, _options, callback) in post.screencopy_requests {
                let required_cap = match target {
                    #[cfg(feature = "foreign-toplevel")]
                    crate::wayland_ext::ScreencopyTarget::Toplevel(_)
                    | crate::wayland_ext::ScreencopyTarget::ToplevelIdentifier(_) => {
                        Capability::ToplevelScreencopy
                    }
                    _ => Capability::Screencopy,
                };
                let result = if !self.core.capabilities.has(required_cap) {
                    Err(WaywiError::unsupported_capability(required_cap))
                } else if let Some(frame) = self.synthetic_screencopy.clone() {
                    Ok(frame)
                } else {
                    Err(WaywiError::invalid_state(
                        "no synthetic screencopy frame configured on HeadlessRuntime; call set_synthetic_screencopy(...)"
                            .to_owned(),
                    ))
                };
                self.inbox.push_back(callback(result));
            }
        }

        #[cfg(feature = "foreign-toplevel")]
        if self
            .core
            .capabilities
            .has(Capability::ForeignToplevelControl)
        {
            self.recorded_toplevel_actions.extend(post.toplevel_actions);
        }

        #[cfg(feature = "ext-workspace")]
        if self.core.capabilities.has(Capability::ExtWorkspace) {
            self.recorded_ext_workspace_actions
                .extend(post.ext_workspace_actions);
        }

        #[cfg(feature = "virtual-keyboard")]
        if self.core.capabilities.has(Capability::VirtualKeyboard) {
            self.recorded_virtual_keyboard_actions
                .extend(post.virtual_keyboard_actions);
        }

        #[cfg(feature = "input-method")]
        if self.core.capabilities.has(Capability::InputMethod) {
            self.recorded_input_method_updates
                .extend(post.input_method_updates);
        }

        if self.core.capabilities.has(Capability::DragAndDrop) {
            self.recorded_drag_starts.extend(post.drag_starts);
        }

        #[cfg(feature = "gamma-control")]
        if self.core.capabilities.has(Capability::GammaControl) {
            self.recorded_gamma_actions.extend(post.gamma_actions);
        }

        #[cfg(feature = "output-power")]
        if self.core.capabilities.has(Capability::OutputPower) {
            self.recorded_output_power_actions
                .extend(post.output_power_actions);
        }
    }

    pub fn enqueue(&mut self, msg: A::Message) {
        self.inbox.push_back(msg);
    }

    /// Immediately trims all reclaimable caches and transient buffers in the headless engine.
    pub fn trim_memory(&mut self) {
        self.core.trim_memory();
    }

    /// Current synthetic clock timestamp used by [`Self::advance`] and
    /// [`Self::advance_animations`].
    #[must_use]
    pub const fn clock(&self) -> Instant {
        self.clock
    }

    /// Returns the active [`MotionPreference`] governing retained element transitions.
    #[must_use]
    pub const fn motion_preference(&self) -> MotionPreference {
        self.core.reconciler.motion_preference
    }

    /// Sets the active [`MotionPreference`] (`Full` or `Reduced`).
    pub fn set_motion_preference(&mut self, preference: MotionPreference) {
        self.core.reconciler.motion_preference = preference;
    }

    pub fn step(&mut self) -> Result<()> {
        self.step_at(Instant::now())
    }

    /// Deterministically advances the synthetic clock by `delta` and executes one full runtime
    /// step (`step_at`).
    pub fn advance(&mut self, delta: Duration) -> Result<()> {
        self.clock += delta;
        self.step_at(self.clock)
    }

    /// Deterministically advances the synthetic clock by `delta` and ticks active sprite timelines
    /// and retained transitions without rebuilding `Application::view`.
    pub fn advance_animations(&mut self, delta: Duration) -> Result<bool> {
        self.clock += delta;
        self.tick_animations_at(self.clock)
    }

    /// Runs one deterministic runtime cycle at `now`: collects due core timers/samplers,
    /// drains queued messages through `Application::update`, reconciles `Application::subscriptions`
    /// and `Application::view`, and renders dirty surfaces.
    pub fn step_at(&mut self, now: Instant) -> Result<()> {
        if now > self.clock {
            self.clock = now;
        }
        let _ = self.core.collect_core_due(now, &mut self.inbox);

        while let Some(msg) = self.inbox.pop_front() {
            let (res, post) = self.core.run_effect(
                &self.outputs,
                #[cfg(feature = "clipboard")]
                None,
                now,
                |ctx| A::update(&mut self.state, msg, ctx),
            );
            res?;
            self.drain_post_work(post);
        }

        const MAX_LAYOUT_FEEDBACK_PASSES: usize = 4;
        let pointer_hit_seq_before = self.pointer_focus.and_then(|(fk, _)| {
            self.core
                .reconciler
                .surfaces
                .get(&fk)
                .map(|s| (fk, s.hit_layout_seq))
        });
        let mut stationary_hover_rechecked = false;

        for layout_iter in 0..=MAX_LAYOUT_FEEDBACK_PASSES {
            let report = {
                let _arena_guard = self.core.arena.enter_scope();
                if layout_iter == 0 {
                    let subs = A::subscriptions(&self.state);
                    let mut flat = Vec::new();
                    flatten_specs(&subs, &mut flat);
                    self.core.timers.reconcile(flat.iter().copied(), now);
                    self.core
                        .system_samplers
                        .reconcile(flat.iter().copied(), &mut self.core.system);
                    let had_caps_subs = !self.capabilities_subs.is_empty();
                    self.capabilities_subs.clear();
                    #[cfg(feature = "output-power")]
                    self.output_power_subs.clear();
                    #[cfg(feature = "screencopy")]
                    self.capture_stream_subs.clear();
                    #[cfg(feature = "input-method")]
                    self.input_method_subs.clear();
                    for spec in &flat {
                        match spec {
                            crate::subscription::SubscriptionSpec::AnimationFrame {
                                map, ..
                            } => {
                                self.inbox.push_back(map.call(now));
                            }
                            crate::subscription::SubscriptionSpec::Capabilities { map } => {
                                self.capabilities_subs.push(map.clone());
                            }
                            #[cfg(feature = "output-power")]
                            crate::subscription::SubscriptionSpec::OutputPower { map } => {
                                self.output_power_subs.push(map.clone());
                            }
                            #[cfg(feature = "screencopy")]
                            crate::subscription::SubscriptionSpec::ScreencopyStream(spec) => {
                                self.capture_stream_subs.push((
                                    spec.key,
                                    spec.target.clone(),
                                    spec.config,
                                    spec.map.clone(),
                                ));
                            }
                            #[cfg(feature = "input-method")]
                            crate::subscription::SubscriptionSpec::InputMethod { map } => {
                                self.input_method_subs.push(map.clone());
                            }
                            _ => {}
                        }
                    }
                    #[cfg(feature = "screencopy")]
                    {
                        let active_keys: Vec<SubscriptionKey> = self
                            .capture_stream_subs
                            .iter()
                            .map(|(k, _, _, _)| *k)
                            .collect();
                        let stale_keys: Vec<SubscriptionKey> = self
                            .capture_stream_assets
                            .keys()
                            .filter(|k| !active_keys.contains(k))
                            .copied()
                            .collect();
                        for k in stale_keys {
                            if let Some(asset) = self.capture_stream_assets.remove(&k) {
                                self.core.renderer.drop_live_texture(asset.id);
                                self.core.assets.unload(asset.id);
                            }
                        }
                    }
                    if !had_caps_subs && !self.capabilities_subs.is_empty() {
                        let caps = self.core.capabilities.clone();
                        for sub in &self.capabilities_subs {
                            self.inbox.push_back(sub.call(caps.clone()));
                        }
                    }
                }

                self.core
                    .reconcile_view(&self.outputs, now, || A::view(&self.state))
            };

            for rk in &report.removed_surfaces {
                self.frame_buffers.remove(rk);
                self.last_dirty_rects.remove(rk);
                if self.pointer_focus.is_some_and(|(fk, _)| fk == *rk) {
                    self.pointer_focus = None;
                }
                self.core.renderer.drop_surface_target(*rk);
                self.core.configured_sizes.remove(rk);
                self.core.surface_scales.remove(rk);
            }

            let mut feedback_msgs = report.layout_events;
            feedback_msgs.extend(report.focus_events);
            feedback_msgs.extend(report.hover_events);
            if feedback_msgs.is_empty() && !stationary_hover_rechecked {
                stationary_hover_rechecked = true;
                if let Some((focus_rk, pos)) = self.pointer_focus
                    && self
                        .core
                        .reconciler
                        .surfaces
                        .get(&focus_rk)
                        .is_some_and(|s| {
                            pointer_hit_seq_before != Some((focus_rk, s.hit_layout_seq))
                        })
                {
                    let inbox = &mut self.inbox;
                    let _ = self.core.reconcile_stationary_hover(focus_rk, pos, |msg| {
                        if layout_iter < MAX_LAYOUT_FEEDBACK_PASSES {
                            feedback_msgs.push(msg);
                        } else {
                            inbox.push_back(msg);
                        }
                    });
                }
            }
            if feedback_msgs.is_empty() || layout_iter == MAX_LAYOUT_FEEDBACK_PASSES {
                break;
            }

            for msg in feedback_msgs {
                let (res, post) = self.core.run_effect(
                    &self.outputs,
                    #[cfg(feature = "clipboard")]
                    None,
                    now,
                    |ctx| A::update(&mut self.state, msg, ctx),
                );
                res?;
                self.drain_post_work(post);
            }
        }

        self.render_dirty_surfaces()?;

        Ok(())
    }

    /// Advances active sprite timelines and retained element transitions up to `now` and re-renders
    /// any dirtied surfaces **without** calling `Application::view(state)`.
    ///
    /// Returns `true` if any surface still has active transitions or dirtied pixels.
    pub fn tick_animations_at(&mut self, now: Instant) -> Result<bool> {
        if now > self.clock {
            self.clock = now;
        }
        let pointer_before = self.pointer_focus.and_then(|(fk, pos)| {
            self.core
                .reconciler
                .surfaces
                .get(&fk)
                .map(|s| (fk, pos, s.hit_layout_seq))
        });
        let (dirty, _, msgs) =
            self.core
                .reconciler
                .tick_animations(now, &mut self.core.renderer, &self.core.assets);
        self.inbox.extend(msgs);
        if let Some((fk, pos, prev_seq)) = pointer_before
            && self
                .core
                .reconciler
                .surfaces
                .get(&fk)
                .is_some_and(|s| s.hit_layout_seq != prev_seq)
        {
            let inbox = &mut self.inbox;
            let _ = self
                .core
                .reconcile_stationary_hover(fk, pos, |msg| inbox.push_back(msg));
        }
        let had_dirty = !dirty.is_empty();
        self.render_dirty_surfaces()?;
        let still_active = self
            .core
            .reconciler
            .surfaces
            .values()
            .any(|s| s.has_active_transitions || s.next_animation_deadline.is_some());
        Ok(had_dirty || still_active)
    }

    fn render_dirty_surfaces(&mut self) -> Result<()> {
        let mut reclaim_candidates = Vec::new();
        for (rk, surf) in &mut self.core.reconciler.surfaces {
            if !surf.needs_redraw {
                if let Some(prev_dirty) = self.last_dirty_rects.get_mut(rk) {
                    prev_dirty.clear();
                }
                continue;
            }
            {
                let recorded = self.last_dirty_rects.entry(*rk).or_default();
                recorded.clear();
                recorded.extend_from_slice(&surf.dirty_logical_rects);
            }
            self.core.assets.ensure_decoded_for_commands(&surf.commands);
            let eff = surf.effective_logical_size();
            let (bw, bh) = eff.to_buffer_ceil(surf.scale);
            let len = (bw.0 as usize) * (bh.0 as usize) * 4;
            let buf = self.frame_buffers.entry(*rk).or_default();
            if buf.len() != len {
                buf.resize(len, 0);
                surf.full_redraw = true;
            }
            let damage = surf.dirty_buffer_rects();
            if cfg!(any(feature = "renderer-software", feature = "renderer-gpu")) {
                self.core.renderer.render_argb8888(
                    buf,
                    bw,
                    bh,
                    &damage,
                    FrameScene {
                        scale: surf.scale,
                        background: surf.spec.background,
                        commands: &surf.commands,
                        assets: &self.core.assets,
                        frame_seq: self.core.reconciler.frame_seq,
                    },
                )?;
            }
            surf.needs_redraw = false;
            surf.full_redraw = false;
            surf.dirty_logical_rects.clear();
            self.core
                .assets
                .collect_reclaimable_from_commands(&surf.commands, &mut reclaim_candidates);
        }
        self.core.assets.reclaim_assets(&reclaim_candidates);
        Ok(())
    }

    fn surface_key_match(
        &self,
        surface_key: impl crate::surface::IntoSurfaceKey,
    ) -> Option<RetainedSurfaceKey> {
        let skey = surface_key.into_surface_key();
        self.core
            .reconciler
            .surfaces
            .keys()
            .filter(|rk| rk.surface_key == skey)
            .min_by_key(|rk| rk.output_id)
            .copied()
    }

    fn surface_by_key(
        &self,
        surface_key: impl crate::surface::IntoSurfaceKey,
    ) -> Option<&crate::reconcile::surface::RetainedSurface<A::Message>> {
        let rk = self.surface_key_match(surface_key)?;
        self.core.reconciler.surfaces.get(&rk)
    }

    pub fn click_surface_point(
        &mut self,
        surface_key: impl crate::surface::IntoSurfaceKey,
        x: f32,
        y: f32,
    ) -> bool {
        let pos = Point::new(LogicalPx(x), LogicalPx(y));
        let dispatch = self
            .surface_by_key(surface_key)
            .map(|surf| surf.dispatch_click_at(pos));
        dispatch.is_some_and(|d| self.core.dispatch_pointer_result(d, &mut self.inbox))
    }

    /// Simulates a pointer press on a surface point, triggering matching node `on_pointer_down`,
    /// `on_click`, `on_click_sound`, and focus changes on `.focusable(true)` targets.
    pub fn pointer_down_surface_point(
        &mut self,
        surface_key: impl crate::surface::IntoSurfaceKey,
        x: f32,
        y: f32,
        button: MouseButton,
    ) -> bool {
        let Some(rk) = self.surface_key_match(surface_key) else {
            return false;
        };
        let pos = Point::new(LogicalPx(x), LogicalPx(y));
        let crate::reconcile::Reconciler {
            surfaces, arena, ..
        } = &mut self.core.reconciler;
        let dispatch = surfaces
            .get_mut(&rk)
            .map(|surf| surf.dispatch_pointer_down_at(arena, pos, button, Modifiers::empty()));
        dispatch.is_some_and(|d| self.core.dispatch_pointer_result(d, &mut self.inbox))
    }

    /// Simulates pointer motion on a surface point, triggering hover transitions (`on_leave`,
    /// `on_hover`, `on_hover_sound`) and node/surface `on_pointer_move`.
    pub fn pointer_move_surface_point(
        &mut self,
        surface_key: impl crate::surface::IntoSurfaceKey,
        x: f32,
        y: f32,
    ) -> bool {
        let Some(rk) = self.surface_key_match(surface_key) else {
            return false;
        };
        let pos = Point::new(LogicalPx(x), LogicalPx(y));
        self.pointer_focus = Some((rk, pos));
        self.core
            .dispatch_pointer_move(rk, pos, Modifiers::empty(), true, &mut self.inbox)
            .0
    }

    /// Simulates the pointer leaving a surface, firing `on_leave` for the currently hovered node.
    pub fn pointer_leave_surface(
        &mut self,
        surface_key: impl crate::surface::IntoSurfaceKey,
    ) -> bool {
        let Some(rk) = self.surface_key_match(surface_key) else {
            return false;
        };
        if self.pointer_focus.is_some_and(|(fk, _)| fk == rk) {
            self.pointer_focus = None;
        }
        let Some(surf) = self.core.reconciler.surfaces.get_mut(&rk) else {
            return false;
        };
        if let Some(tr) = surf.update_hover(None)
            && let Some(msg) = tr.on_leave
        {
            self.inbox.push_back(msg);
            return true;
        }
        false
    }

    /// Simulates a pointer release on a surface point, triggering node/surface `on_pointer_up`.
    pub fn pointer_up_surface_point(
        &mut self,
        surface_key: impl crate::surface::IntoSurfaceKey,
        x: f32,
        y: f32,
        button: MouseButton,
    ) -> bool {
        let pos = Point::new(LogicalPx(x), LogicalPx(y));
        let dispatch = self
            .surface_by_key(surface_key)
            .map(|surf| surf.dispatch_pointer_up_at(pos, button, Modifiers::empty()));
        dispatch.is_some_and(|d| self.core.dispatch_pointer_result(d, &mut self.inbox))
    }

    /// Simulates a pointer scroll/wheel event on a surface point with `(delta_x, delta_y)` and
    /// `(discrete_x, discrete_y)`, triggering the topmost matching `on_scroll` handler.
    pub fn scroll_surface_point(
        &mut self,
        surface_key: impl crate::surface::IntoSurfaceKey,
        x: f32,
        y: f32,
        delta: (f32, f32),
        discrete: (i32, i32),
    ) -> bool {
        self.scroll_surface_event(
            surface_key,
            ScrollEvent {
                position: Point::new(LogicalPx(x), LogicalPx(y)),
                local_position: Point::ZERO,
                delta_x: LogicalPx(delta.0),
                delta_y: LogicalPx(delta.1),
                discrete_x: discrete.0,
                discrete_y: discrete.1,
                source: ScrollSource::Unknown,
                stop_x: false,
                stop_y: false,
                modifiers: Modifiers::empty(),
            },
        )
    }

    /// Simulates a full [`ScrollEvent`] (including [`ScrollSource`], `stop_x`/`stop_y`, and
    /// modifiers) on a surface.
    pub fn scroll_surface_event(
        &mut self,
        surface_key: impl crate::surface::IntoSurfaceKey,
        event: ScrollEvent,
    ) -> bool {
        let msg = self
            .surface_by_key(surface_key)
            .and_then(|surf| surf.dispatch_scroll_at(event));
        if let Some(m) = msg {
            self.inbox.push_back(m);
            true
        } else {
            false
        }
    }

    /// Simulates a multi-touch [`TouchEvent`] on a surface (routing to `on_touch` handlers with
    /// per-contact capture, and falling back unclaimed primary contacts to pointer events).
    pub fn touch_surface(
        &mut self,
        surface_key: impl crate::surface::IntoSurfaceKey,
        event: TouchEvent,
    ) -> bool {
        let Some(rk) = self.surface_key_match(surface_key) else {
            return false;
        };
        self.core.dispatch_touch(rk, event, &mut self.inbox)
    }

    /// Simulates a touchpad multi-finger [`GestureEvent`] on a surface.
    pub fn gesture_surface(
        &mut self,
        surface_key: impl crate::surface::IntoSurfaceKey,
        event: GestureEvent,
    ) -> bool {
        let Some(rk) = self.surface_key_match(surface_key) else {
            return false;
        };
        self.core.dispatch_gesture(rk, event, &mut self.inbox)
    }

    /// Simulates a pen tablet / stylus / pad [`TabletEvent`] on a surface (routing to `on_tablet`
    /// handlers with per-tool capture, and falling back unclaimed stylus actions to pointer
    /// events).
    pub fn tablet_surface(
        &mut self,
        surface_key: impl crate::surface::IntoSurfaceKey,
        event: TabletEvent,
    ) -> bool {
        let Some(rk) = self.surface_key_match(surface_key) else {
            return false;
        };
        self.core.dispatch_tablet(rk, event, &mut self.inbox)
    }

    /// Simulates a keyboard key event targeting the surface's focused element `.on_key(...)`,
    /// built-in `Tab` / `Shift+Tab` focus ring traversal, and surface-level `.on_key(...)` fallback.
    pub fn key_surface(
        &mut self,
        surface_key: impl crate::surface::IntoSurfaceKey,
        event: KeyEvent,
    ) -> bool {
        let Some(rk) = self.surface_key_match(surface_key) else {
            return false;
        };
        let mut out = Vec::new();
        let crate::reconcile::Reconciler {
            surfaces, arena, ..
        } = &mut self.core.reconciler;
        let handled = surfaces
            .get_mut(&rk)
            .is_some_and(|surf| surf.dispatch_key(arena, event, &mut out).0);
        self.inbox.extend(out);
        handled
    }

    /// Returns the currently focused [`crate::input::ElementKey`] on `surface_key`, if any.
    #[must_use]
    pub fn focused_element(
        &self,
        surface_key: impl crate::surface::IntoSurfaceKey,
    ) -> Option<crate::input::ElementKey> {
        self.surface_by_key(surface_key).and_then(|s| s.focused_key)
    }

    /// Simulates a Wayland IME event (`Enter`, `Leave`, `Update`) targeting the surface's `on_ime`
    /// handler.
    pub fn simulate_ime(
        &mut self,
        surface_key: impl crate::surface::IntoSurfaceKey,
        event: ImeEvent,
    ) -> bool {
        let msg = self
            .surface_by_key(surface_key)
            .and_then(|surf| surf.on_ime.as_ref())
            .and_then(|on_ime| on_ime.call(event));
        if let Some(m) = msg {
            self.inbox.push_back(m);
            true
        } else {
            false
        }
    }

    /// Returns the currently reconciled effective [`ImeConfig`] for a retained surface (taking
    /// any focused element's `.ime(...)` override into account), if present.
    #[must_use]
    pub fn surface_ime_config(
        &self,
        surface_key: impl crate::surface::IntoSurfaceKey,
    ) -> Option<&ImeConfig> {
        self.surface_by_key(surface_key).map(|surf| &surf.spec.ime)
    }

    /// Returns how many times the effective [`ImeConfig`] on `surface_key` actually changed and
    /// would have been committed to Wayland (`zwp_text_input_v3`).
    #[must_use]
    pub fn surface_ime_sync_count(
        &self,
        surface_key: impl crate::surface::IntoSurfaceKey,
    ) -> usize {
        self.surface_by_key(surface_key)
            .map_or(0, |surf| surf.ime_sync_count)
    }

    /// Resolves the effective [`CursorShape`] at surface-local `(x, y)`.
    #[must_use]
    pub fn surface_cursor_at(
        &self,
        surface_key: impl crate::surface::IntoSurfaceKey,
        x: f32,
        y: f32,
    ) -> Option<CursorShape> {
        self.surface_by_key(surface_key)
            .map(|surf| surf.cursor_at(Point::new(LogicalPx(x), LogicalPx(y))))
    }

    /// Returns the reconciled [`WindowDecoration`] mode for a retained surface.
    #[must_use]
    pub fn surface_decoration(
        &self,
        surface_key: impl crate::surface::IntoSurfaceKey,
    ) -> Option<WindowDecoration> {
        self.surface_by_key(surface_key)
            .map(|surf| surf.spec.decoration)
    }

    /// Returns the reconciled [`BackgroundBlur`] configuration for a retained surface.
    #[must_use]
    pub fn surface_background_blur(
        &self,
        surface_key: impl crate::surface::IntoSurfaceKey,
    ) -> Option<BackgroundBlur> {
        self.surface_by_key(surface_key)
            .map(|surf| surf.spec.background_blur)
    }

    /// Returns the reconciled [`WindowIcon`] for a retained surface, if set.
    #[must_use]
    pub fn surface_window_icon(
        &self,
        surface_key: impl crate::surface::IntoSurfaceKey,
    ) -> Option<&WindowIcon> {
        self.surface_by_key(surface_key)
            .and_then(|surf| surf.spec.window_icon.as_ref())
    }

    /// Returns the reconciled [`ColorSpace`] for a retained surface.
    #[must_use]
    pub fn surface_color_space(
        &self,
        surface_key: impl crate::surface::IntoSurfaceKey,
    ) -> Option<ColorSpace> {
        self.surface_by_key(surface_key)
            .map(|surf| surf.spec.color_space)
    }

    /// Returns all `zwlr_gamma_control_manager_v1` actions recorded so far.
    #[cfg(feature = "gamma-control")]
    #[must_use]
    pub fn recorded_gamma_actions(&self) -> &[HeadlessGammaAction] {
        &self.recorded_gamma_actions
    }

    /// Returns whether a retained surface currently requests idle inhibition.
    #[must_use]
    pub fn surface_inhibits_idle(
        &self,
        surface_key: impl crate::surface::IntoSurfaceKey,
    ) -> Option<bool> {
        self.surface_by_key(surface_key)
            .map(|surf| surf.spec.inhibit_idle)
    }

    /// Returns the reconciled [`PointerConstraintMode`] for a retained surface.
    #[must_use]
    pub fn surface_pointer_constraint(
        &self,
        surface_key: impl crate::surface::IntoSurfaceKey,
    ) -> Option<PointerConstraintMode> {
        self.surface_by_key(surface_key)
            .map(|surf| surf.spec.pointer_constraint)
    }

    /// Simulates a `zwp_relative_pointer_v1` event targeting the surface's `on_relative_pointer`.
    pub fn simulate_relative_pointer(
        &mut self,
        surface_key: impl crate::surface::IntoSurfaceKey,
        event: RelativePointerEvent,
    ) -> bool {
        let msg = self
            .surface_by_key(surface_key)
            .and_then(|surf| surf.on_relative_pointer.as_ref())
            .and_then(|h| h.call(event));
        if let Some(m) = msg {
            self.inbox.push_back(m);
            true
        } else {
            false
        }
    }

    /// Simulates a `wl_data_device` Drag & Drop event targeting the surface's `on_dnd`.
    pub fn simulate_dnd(
        &mut self,
        surface_key: impl crate::surface::IntoSurfaceKey,
        event: DndEvent,
    ) -> bool {
        let msg = self
            .surface_by_key(surface_key)
            .and_then(|surf| surf.on_dnd.as_ref())
            .and_then(|h| h.call(event));
        if let Some(m) = msg {
            self.inbox.push_back(m);
            true
        } else {
            false
        }
    }

    #[must_use]
    pub fn capabilities(&self) -> &Capabilities {
        &self.core.capabilities
    }

    /// Replaces the synthetic runtime [`Capabilities`] and notifies active
    /// [`CapabilitiesExt::subscribe`](crate::capabilities::CapabilitiesExt::subscribe) subscribers when the capability set changes.
    ///
    /// To toggle individual flags relative to the runtime's initialized state (including the
    /// resolved [`Capability::GpuRenderer`] flag), clone [`Self::capabilities`] before mutating.
    pub fn set_capabilities(&mut self, capabilities: Capabilities) {
        if self.core.capabilities != capabilities {
            self.core.capabilities = capabilities.clone();
            self.core.memo_store.invalidate_all();
            for sub in &self.capabilities_subs {
                self.inbox.push_back(sub.call(capabilities.clone()));
            }
        }
    }

    #[must_use]
    pub fn memory_config(&self) -> &MemoryConfig {
        &self.core.memory
    }

    #[must_use]
    pub fn state(&self) -> &A::State {
        &self.state
    }

    #[must_use]
    pub fn quit_requested(&self) -> bool {
        self.core.quit_requested
    }

    #[must_use]
    pub fn surface_count(&self) -> usize {
        self.core.reconciler.surfaces.len()
    }

    #[must_use]
    pub fn surface_logical_size(
        &self,
        surface_key: impl crate::surface::IntoSurfaceKey,
    ) -> Option<LogicalSize> {
        self.surface_by_key(surface_key)
            .map(|s| s.effective_logical_size())
    }

    /// Returns a pre-order snapshot of every retained node's resolved `bounds`, `world_bounds`,
    /// `affine`, visibility, and depth for `surface_key`.
    #[must_use]
    pub fn surface_node_layout(
        &self,
        surface_key: impl crate::surface::IntoSurfaceKey,
    ) -> Option<Vec<HeadlessNodeLayout>> {
        let surf = self.surface_by_key(surface_key)?;
        let mut out = Vec::new();
        collect_node_layouts(&self.core.reconciler.arena, surf.roots, 0, &mut out);
        Some(out)
    }

    /// Returns the logical dirty rectangles recorded during the most recent render pass for
    /// `surface_key` (empty when the latest step performed no redraw).
    #[must_use]
    pub fn surface_last_dirty_rects(
        &self,
        surface_key: impl crate::surface::IntoSurfaceKey,
    ) -> &[Bounds] {
        let Some(rk) = self.surface_key_match(surface_key) else {
            return &[];
        };
        self.last_dirty_rects.get(&rk).map_or(&[], Vec::as_slice)
    }

    /// Simulates a compositor `xdg_popup.popup_done` dismissal on a popup surface, firing its
    /// `on_close` message without requesting application exit.
    pub fn simulate_popup_dismiss(
        &mut self,
        surface_key: impl crate::surface::IntoSurfaceKey,
    ) -> bool {
        let Some(surf) = self.surface_by_key(surface_key) else {
            return false;
        };
        if surf.spec.kind != crate::surface::SurfaceKind::Popup {
            return false;
        }
        if let Some(msg) = surf.on_close.clone() {
            self.inbox.push_back(msg);
            true
        } else {
            false
        }
    }

    /// Returns all `(SurfaceKey, token)` pairs recorded via
    /// [`EffectCtx::activate_surface`](crate::effect::EffectCtx::activate_surface) when
    /// [`Capability::XdgActivation`] is enabled.
    #[must_use]
    pub fn activated_surfaces(&self) -> &[(SurfaceKey, String)] {
        &self.activated_surfaces
    }

    /// Injects a synthetic [`ScreencopyFrame`] returned by
    /// [`EffectCtx::capture_screen`](crate::effect::EffectCtx::capture_screen) when
    /// [`Capability::Screencopy`] is enabled. Passing `None` causes headless screencopy requests
    /// to return `Err(WaywiError::invalid_state(..))`.
    #[cfg(feature = "screencopy")]
    pub fn set_synthetic_screencopy(&mut self, frame: Option<ScreencopyFrame>) {
        self.synthetic_screencopy = frame;
    }

    /// Returns metadata for all currently subscribed [`Screencopy::stream`](crate::wayland_ext::Screencopy::stream)
    /// sessions (`(key, target, config)`).
    #[cfg(feature = "screencopy")]
    #[must_use]
    pub fn active_capture_streams(
        &self,
    ) -> Vec<(SubscriptionKey, ScreencopyTarget, CaptureStreamConfig)> {
        self.capture_stream_subs
            .iter()
            .map(|(k, t, c, _)| (*k, t.clone(), *c))
            .collect()
    }

    /// Dispatches a synthetic [`CaptureStreamEvent`] directly to active
    /// [`Screencopy::stream`](crate::wayland_ext::Screencopy::stream) subscribers matching `key`.
    #[cfg(feature = "screencopy")]
    pub fn push_capture_stream_event(
        &mut self,
        key: impl crate::subscription::IntoSubscriptionKey,
        event: CaptureStreamEvent,
    ) {
        let target_key = key.into_subscription_key();
        for (k, _, _, map) in &self.capture_stream_subs {
            if *k == target_key {
                self.inbox.push_back(map.call(event.clone()));
            }
        }
    }

    /// Injects synthetic raw pixel data into an active headless capture stream, updating its
    /// reusable dynamic [`ImageAsset`](crate::image::ImageAsset) in place and performing localized
    /// reconciler invalidation just like live capture.
    #[cfg(feature = "screencopy")]
    pub fn push_capture_stream_pixels(
        &mut self,
        key: impl crate::subscription::IntoSubscriptionKey,
        width: u32,
        height: u32,
        format: crate::image::RawPixelFormat,
        data: &[u8],
        damage: Vec<crate::geometry::BufferRect>,
    ) -> Result<Option<crate::image::ImageAsset>> {
        let target_key = key.into_subscription_key();
        if !self
            .capture_stream_subs
            .iter()
            .any(|(k, _, _, _)| *k == target_key)
        {
            return Ok(None);
        }
        let rowstride = (width as usize).saturating_mul(format.bytes_per_pixel());
        let (asset, size_changed) = match self.capture_stream_assets.get(&target_key).copied() {
            Some(existing) => self.core.assets.update_dynamic_rgba(
                existing.id,
                width,
                height,
                rowstride,
                format,
                data,
            )?,
            None => (
                self.core
                    .assets
                    .create_dynamic_rgba(width, height, rowstride, format, data)?,
                true,
            ),
        };
        self.capture_stream_assets.insert(target_key, asset);
        let rev = self.core.assets.revision_of(asset.id);
        let new_dims = size_changed.then_some((width, height));
        let mut dirty = Vec::new();
        self.core
            .reconciler
            .invalidate_asset_in_place(asset.id, rev, new_dims, &mut dirty);

        let event = CaptureStreamEvent::Frame(CaptureStreamFrame {
            asset: Some(asset),
            pixels: None,
            meta: CaptureFrameMeta::new(
                width,
                height,
                CaptureTransport::Shm,
                crate::display::OutputTransform::Normal,
                damage,
                None,
            ),
        });
        for (k, _, _, map) in &self.capture_stream_subs {
            if *k == target_key {
                self.inbox.push_back(map.call(event.clone()));
            }
        }
        Ok(Some(asset))
    }

    /// Returns all foreign-toplevel actions recorded via [`EffectCtx`](crate::effect::EffectCtx)
    /// when [`Capability::ForeignToplevelControl`] is enabled.
    #[cfg(feature = "foreign-toplevel")]
    #[must_use]
    pub fn recorded_toplevel_actions(&self) -> &[HeadlessToplevelAction] {
        &self.recorded_toplevel_actions
    }

    /// Returns all `ext_workspace_v1` actions recorded via [`EffectCtx`](crate::effect::EffectCtx)
    /// when [`Capability::ExtWorkspace`] is enabled.
    #[cfg(feature = "ext-workspace")]
    #[must_use]
    pub fn recorded_ext_workspace_actions(&self) -> &[HeadlessExtWorkspaceAction] {
        &self.recorded_ext_workspace_actions
    }

    /// Returns all virtual-keyboard actions recorded via [`EffectCtx`](crate::effect::EffectCtx)
    /// when [`Capability::VirtualKeyboard`] is enabled.
    #[cfg(feature = "virtual-keyboard")]
    #[must_use]
    pub fn recorded_virtual_keyboard_actions(&self) -> &[HeadlessVirtualKeyboardAction] {
        &self.recorded_virtual_keyboard_actions
    }

    /// Injects a synthetic `zwp_input_method_v2` [`InputMethodEvent`](crate::wayland_ext::InputMethodEvent)
    /// to active [`InputMethod::subscribe`](crate::wayland_ext::InputMethod::subscribe)
    /// subscribers.
    #[cfg(feature = "input-method")]
    pub fn push_input_method_event(&mut self, event: crate::wayland_ext::InputMethodEvent) {
        for sub in &self.input_method_subs {
            self.inbox.push_back(sub.call(event.clone()));
        }
    }

    /// Returns all `zwp_input_method_v2` updates recorded via
    /// [`EffectCtx::input_method_commit_text`](crate::effect::EffectCtx::input_method_commit_text)
    /// / [`EffectCtx::input_method_apply`](crate::effect::EffectCtx::input_method_apply) when
    /// [`Capability::InputMethod`] is enabled.
    #[cfg(feature = "input-method")]
    #[must_use]
    pub fn recorded_input_method_updates(&self) -> &[crate::wayland_ext::InputMethodUpdate] {
        &self.recorded_input_method_updates
    }

    /// Returns all outgoing Drag & Drop requests recorded via
    /// [`EffectCtx::start_drag`](crate::effect::EffectCtx::start_drag) when
    /// [`Capability::DragAndDrop`] is enabled.
    #[must_use]
    pub fn recorded_drag_starts(&self) -> &[HeadlessDragStart] {
        &self.recorded_drag_starts
    }

    /// Returns all `zwlr_output_power_management_v1` DPMS actions recorded via
    /// [`EffectCtx::set_output_power`](crate::effect::EffectCtx::set_output_power) when
    /// [`Capability::OutputPower`] is enabled.
    #[cfg(feature = "output-power")]
    #[must_use]
    pub fn recorded_output_power_actions(&self) -> &[HeadlessOutputPowerAction] {
        &self.recorded_output_power_actions
    }

    /// Dispatches a synthetic `zwlr_output_power_management_v1`
    /// [`OutputPowerEvent`](crate::wayland_ext::OutputPowerEvent) directly to active
    /// [`OutputPower::subscribe`](crate::wayland_ext::OutputPower::subscribe) subscribers.
    #[cfg(feature = "output-power")]
    pub fn push_output_power_event(&mut self, event: crate::wayland_ext::OutputPowerEvent) {
        for sub in &self.output_power_subs {
            self.inbox.push_back(sub.call(event));
        }
    }

    /// Simulates a compositor `configure` event updating `configured_sizes` for a surface.
    pub fn simulate_surface_configure(
        &mut self,
        surface_key: impl crate::surface::IntoSurfaceKey,
        size: LogicalSize,
    ) -> bool {
        let skey = surface_key.into_surface_key();
        let keys: Vec<RetainedSurfaceKey> = self
            .core
            .reconciler
            .surfaces
            .keys()
            .filter(|rk| rk.surface_key == skey)
            .copied()
            .collect();
        if keys.is_empty() {
            return false;
        }
        let mut changed = false;
        for rk in keys {
            if self.core.configured_sizes.insert(rk, size) != Some(size) {
                changed = true;
            }
        }
        if changed {
            self.core.memo_store.invalidate_surface(skey.0);
        }
        true
    }

    #[must_use]
    pub fn arena_heap_fallbacks(&self) -> usize {
        self.core.arena.last_stats().heap_fallbacks
    }

    /// Returns `true` if `asset`'s decoded RGBA8 pixel buffer is currently resident in RAM.
    #[must_use]
    pub fn asset_pixels_resident(&self, asset: crate::image::ImageAsset) -> bool {
        self.core.assets.is_decoded(asset.id)
    }

    /// Returns total decoded RGBA8 pixel bytes currently resident in the internal asset cache.
    #[must_use]
    pub fn decoded_asset_bytes(&self) -> usize {
        self.core.assets.decoded_pixel_bytes()
    }

    /// Returns the rendered ARGB8888 pixel buffer for the lowest-`OutputId` instance of
    /// `surface_key`, guaranteeing deterministic selection when a surface targets multiple outputs.
    #[must_use]
    pub fn rendered_buffer(
        &self,
        surface_key: impl crate::surface::IntoSurfaceKey,
    ) -> Option<&[u8]> {
        let rk = self.surface_key_match(surface_key)?;
        self.frame_buffers.get(&rk).map(Vec::as_slice)
    }

    /// Returns the rendered ARGB8888 pixel buffer for `surface_key` on a specific `output_id`
    /// (or `None` for output-unscoped surfaces).
    #[must_use]
    pub fn rendered_buffer_on(
        &self,
        surface_key: impl crate::surface::IntoSurfaceKey,
        output_id: Option<crate::display::OutputId>,
    ) -> Option<&[u8]> {
        let rk = RetainedSurfaceKey {
            surface_key: surface_key.into_surface_key(),
            output_id,
        };
        self.frame_buffers.get(&rk).map(Vec::as_slice)
    }

    /// Builds a neutral accessibility tree snapshot for the current retained surfaces.
    #[cfg(feature = "accessibility")]
    #[must_use]
    pub fn accessibility_tree(&mut self) -> crate::accessibility::AccessibleTreeSnapshot {
        crate::accessibility::build_tree_snapshot(
            &mut self.a11y_tree_state,
            &self.core.reconciler.surfaces,
            &self.core.reconciler.arena,
            None,
            "waywi-headless",
        )
    }

    /// Dispatches a simulated AT-SPI2 / assistive-technology action request against retained
    /// surfaces.
    #[cfg(feature = "accessibility")]
    pub fn dispatch_accessibility_action(
        &mut self,
        request: crate::accessibility::AccessibleActionRequest,
    ) -> bool {
        crate::accessibility::apply_accessibility_action(
            &mut self.a11y_tree_state,
            &self.core.reconciler.surfaces,
            &self.core.reconciler.arena,
            request,
            &mut self.inbox,
        )
    }
}
