//! Top-level retained UI [`Reconciler<M>`] orchestrating Pass 1 (Diff), Pass 2 (Layout),
//! Pass 3 (Compose), animation ticks, and surface lifecycle over [`NodeArena<M>`].

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use waywi_core::asset::{AssetId, SourceRect};
use waywi_core::display::{Output, OutputInfo, resolve_outputs, select_primary_output};
use waywi_core::geometry::{Affine2D, Length, LogicalPx, LogicalSize, ScaleFactor};
use waywi_core::memory::BufferRetention;
use waywi_core::shared_str::SharedStr;

use crate::animation::MotionPreference;
use crate::input::{AccessibleProps, ImeConfig, NodeId};
use crate::surface::{InputMode, Surface, SurfaceKind, Surfaces};
use crate::traits::{AssetMetadata, TextMeasurer};

use super::animation::{NodeTickCtx, tick_node_animations, update_asset_rev_in_list};
use super::arena::{ChildList, NodeArena};
use super::compose::{ComposeCtx, compose_roots};
use super::focus;
use super::layout::{
    LayoutCtx, LayoutScratch, compute_selective_input_rects, layout_roots,
    resolve_surface_size_from_roots,
};
use super::pass::PassOutput;
use super::retained::{PaintPayload, collect_draw_and_hit};
use super::surface::{ReconcileReport, RetainedSurface, RetainedSurfaceKey, SurfaceSpec};
use super::tree::{DiffPass, prune_finished_ghosts};

/// Controls which animation clocks advance during a tick pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnimationTickScope {
    /// Advance both sprite timelines and retained element transitions across all surfaces.
    All,
    /// Advance only deadline-driven sprite timelines across all surfaces.
    SpritesOnly,
    /// Advance both sprite timelines and retained transitions for a single surface on VSync.
    SurfaceVSync(RetainedSurfaceKey),
}

/// Teardown metadata returned by [`Reconciler::remove_surface`].
#[derive(Debug)]
pub struct RemovedSurface<M> {
    pub on_close: Option<M>,
    pub on_leave: Option<M>,
    pub on_blur: Option<M>,
    pub retired_node_ids: Vec<NodeId>,
}

/// Borrowed Wayland output and surface target state passed into [`Reconciler::reconcile`].
#[derive(Debug)]
pub struct ReconcileTargets<'a> {
    pub outputs: &'a [OutputInfo],
    pub configured_sizes: &'a HashMap<RetainedSurfaceKey, LogicalSize>,
    pub surface_scales: &'a HashMap<RetainedSurfaceKey, ScaleFactor>,
    pub default_buffer_retention: BufferRetention,
    pub app_name: &'a SharedStr,
}

struct SurfacePass<'a, M, R: TextMeasurer + ?Sized, A: AssetMetadata + ?Sized> {
    targets: &'a ReconcileTargets<'a>,
    measurer: &'a mut R,
    assets: &'a A,
    now: Instant,
    seen_keys: HashSet<RetainedSurfaceKey>,
    layout_scratch: LayoutScratch,
    pass_output: PassOutput<M>,
    report: ReconcileReport<M>,
}

/// Retained UI reconciler managing keyed surfaces, SoA [`NodeArena`], dirty rects, and timelines.
pub struct Reconciler<M> {
    pub surfaces: HashMap<RetainedSurfaceKey, RetainedSurface<M>>,
    pub arena: NodeArena<M>,
    pub frame_seq: u64,
    pub motion_preference: MotionPreference,
    seen_keys_scratch: HashSet<RetainedSurfaceKey>,
    layout_scratch: LayoutScratch,
    pass_output: PassOutput<M>,
}

impl<M> std::fmt::Debug for Reconciler<M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reconciler")
            .field("surfaces", &self.surfaces.len())
            .field("arena", &self.arena)
            .field("frame_seq", &self.frame_seq)
            .field("motion_preference", &self.motion_preference)
            .finish_non_exhaustive()
    }
}

impl<M: Clone + 'static> Default for Reconciler<M> {
    fn default() -> Self {
        Self::new()
    }
}

impl<M: Clone + 'static> Reconciler<M> {
    #[must_use]
    pub fn new() -> Self {
        Self {
            surfaces: HashMap::new(),
            arena: NodeArena::new(),
            frame_seq: 0,
            motion_preference: MotionPreference::Full,
            seen_keys_scratch: HashSet::new(),
            layout_scratch: LayoutScratch::default(),
            pass_output: PassOutput::default(),
        }
    }

    /// Trims pooled scratch buffers back to bounded baselines.
    pub fn trim_memory(&mut self) {
        self.layout_scratch.trim();
        self.pass_output.trim();
        self.seen_keys_scratch.clear();
        self.seen_keys_scratch.shrink_to(32);
    }

    /// Reconciles declared [`Surfaces<M>`] against the retained surface table.
    pub fn reconcile<R: TextMeasurer + ?Sized, A: AssetMetadata + ?Sized>(
        &mut self,
        declared: Surfaces<M>,
        targets: &ReconcileTargets<'_>,
        measurer: &mut R,
        assets: &A,
        now: Instant,
    ) -> ReconcileReport<M> {
        self.frame_seq += 1;
        let mut seen_keys = std::mem::take(&mut self.seen_keys_scratch);
        seen_keys.clear();
        let layout_scratch = std::mem::take(&mut self.layout_scratch);
        let pass_output = std::mem::take(&mut self.pass_output);
        let mut pass = SurfacePass {
            targets,
            measurer,
            assets,
            now,
            seen_keys,
            layout_scratch,
            pass_output,
            report: ReconcileReport::default(),
        };

        for surface in declared {
            if surface.memo_hit {
                for (&rk, existing) in &mut self.surfaces {
                    if rk.surface_key != surface.key {
                        continue;
                    }
                    pass.seen_keys.insert(rk);
                    pass.report.skipped_memo_surfaces += 1;
                    if let Some(dl) = existing.next_animation_deadline {
                        pass.report.next_animation_deadline = Some(
                            pass.report
                                .next_animation_deadline
                                .map_or(dl, |prev| prev.min(dl)),
                        );
                    }
                }
                continue;
            }

            let single_target: Option<Option<&OutputInfo>> = match surface.kind {
                SurfaceKind::Window => Some(None),
                _ if matches!(surface.output, Output::Primary) => {
                    Some(select_primary_output(pass.targets.outputs))
                }
                _ => None,
            };

            if let Some(opt_out) = single_target {
                if !surface.visible {
                    let rk = RetainedSurfaceKey {
                        surface_key: surface.key,
                        output_id: opt_out.map(|o| o.id),
                    };
                    if let Some(removed) = self.surfaces.remove(&rk) {
                        self.retire_removed_surface(rk, removed, &mut pass.report);
                    }
                } else {
                    self.reconcile_surface_instance(opt_out, surface, &mut pass);
                }
                continue;
            }

            let expanded_targets: Vec<Option<&OutputInfo>> = {
                let matched = resolve_outputs(&surface.output, pass.targets.outputs);
                if matched.is_empty() {
                    Vec::new()
                } else {
                    matched.into_iter().map(Some).collect()
                }
            };

            let target_count = expanded_targets.len();
            if target_count == 0 {
                continue;
            }

            if !surface.visible {
                for opt_out in expanded_targets {
                    let rk = RetainedSurfaceKey {
                        surface_key: surface.key,
                        output_id: opt_out.map(|o| o.id),
                    };
                    if let Some(removed) = self.surfaces.remove(&rk) {
                        self.retire_removed_surface(rk, removed, &mut pass.report);
                    }
                }
                continue;
            }

            if target_count == 1 {
                self.reconcile_surface_instance(expanded_targets[0], surface, &mut pass);
            } else {
                let mut surf_opt = Some(surface);
                for (idx, opt_out) in expanded_targets.into_iter().enumerate() {
                    let surf = if idx + 1 == target_count {
                        surf_opt.take().expect("last expanded target owns surface")
                    } else {
                        surf_opt.as_ref().expect("surface present").clone()
                    };
                    self.reconcile_surface_instance(opt_out, surf, &mut pass);
                }
            }
        }

        if self.surfaces.len() > pass.seen_keys.len() {
            let stale_keys: Vec<RetainedSurfaceKey> = self
                .surfaces
                .keys()
                .filter(|k| !pass.seen_keys.contains(k))
                .copied()
                .collect();
            for rk in stale_keys {
                if let Some(removed) = self.surfaces.remove(&rk) {
                    self.retire_removed_surface(rk, removed, &mut pass.report);
                }
            }
        }

        pass.measurer
            .drop_canvas_cache_for(&pass.report.retired_node_ids);
        self.seen_keys_scratch = pass.seen_keys;
        self.layout_scratch = pass.layout_scratch;
        self.pass_output = pass.pass_output;
        pass.report
    }

    fn reconcile_surface_instance<R: TextMeasurer + ?Sized, A: AssetMetadata + ?Sized>(
        &mut self,
        opt_out: Option<&OutputInfo>,
        surf: Surface<M>,
        pass: &mut SurfacePass<'_, M, R, A>,
    ) {
        let output_id = opt_out.map(|o| o.id);
        let rk = RetainedSurfaceKey {
            surface_key: surf.key,
            output_id,
        };
        pass.seen_keys.insert(rk);

        let output_size = opt_out
            .map(|o| o.logical_size)
            .unwrap_or(LogicalSize::new(LogicalPx(1920.0), LogicalPx(1080.0)));
        let scale = pass
            .targets
            .surface_scales
            .get(&rk)
            .copied()
            .or_else(|| opt_out.map(|o| o.scale_factor))
            .unwrap_or(ScaleFactor::ONE);

        let prev_opt = self.surfaces.remove(&rk);
        let is_new = prev_opt.is_none();
        let mut roots = ChildList::EMPTY;
        let mut commands = Vec::new();
        let mut hit_nodes = Vec::new();
        let mut prev_hovered = None;
        let mut prev_hovered_leave = None;
        let mut prev_hit_layout_seq = 0_u64;
        let mut prev_focused_node = None;
        let mut prev_focused_key = None;
        let mut prev_focused_blur = None;
        let mut prev_ime_sync_count = 0usize;
        let mut prev_touch_captures = Vec::new();
        let mut prev_tablet_captures = Vec::new();
        let mut prev_spec = None;
        let mut prev_scale = scale;
        let mut prev_full_redraw = true;
        let mut prev_needs_redraw = false;
        let mut dirty_rects = Vec::new();
        let mut prev_selective_rects = Vec::new();

        if let Some(prev) = prev_opt {
            prev_focused_blur = prev.focused_blur_message(&self.arena);
            prev_hovered_leave = prev.hovered_leave_message();
            prev_hit_layout_seq = prev.hit_layout_seq;
            prev_spec = Some(prev.spec);
            prev_scale = prev.scale;
            prev_full_redraw = prev.full_redraw;
            prev_needs_redraw = prev.needs_redraw;
            dirty_rects = prev.dirty_logical_rects;
            prev_selective_rects = prev.selective_input_rects;
            prev_focused_node = prev.focused_node;
            prev_focused_key = prev.focused_key;
            prev_ime_sync_count = prev.ime_sync_count;
            prev_hovered = prev.hovered_node;
            roots = prev.roots;
            commands = prev.commands;
            commands.clear();
            hit_nodes = prev.hit_nodes;
            hit_nodes.clear();
            prev_touch_captures = prev.touch_captures;
            prev_tablet_captures = prev.tablet_captures;
        }

        pass.pass_output.clear();
        std::mem::swap(&mut pass.pass_output.dirty_rects, &mut dirty_rects);

        // Pass 1 (Pure Diff, zero geometry).
        {
            let mut diff_pass = DiffPass {
                assets: pass.assets,
                now: pass.now,
                out: &mut pass.pass_output,
            };
            let (next_roots, _) =
                self.reconcile_children_diff(None, surf.children, roots, &mut diff_pass);
            roots = next_roots;
        }

        // Pass 2 (Pure Layout on retained roots).
        let (declared_size, target_size) = {
            let mut layout_ctx = LayoutCtx {
                scale,
                surface_size: output_size,
                now: pass.now,
                measurer: pass.measurer,
                assets: pass.assets,
                frame_seq: self.frame_seq,
                scratch: &mut pass.layout_scratch,
            };
            let declared_size = resolve_surface_size_from_roots(
                &mut self.arena,
                surf.size,
                roots,
                output_size,
                surf.margin,
                &mut layout_ctx,
            );
            let configured = pass
                .targets
                .configured_sizes
                .get(&rk)
                .copied()
                .map(|cfg| match surf.kind {
                    SurfaceKind::Window | SurfaceKind::Popup | SurfaceKind::SessionLock => cfg,
                    SurfaceKind::Panel | SurfaceKind::Floating | SurfaceKind::Overlay => {
                        LogicalSize::new(
                            if matches!(surf.size.width, Length::Fill) {
                                cfg.width
                            } else {
                                declared_size.width
                            },
                            if matches!(surf.size.height, Length::Fill) {
                                cfg.height
                            } else {
                                declared_size.height
                            },
                        )
                    }
                });
            let target_size = configured.unwrap_or(declared_size);
            layout_ctx.surface_size = target_size;
            layout_roots(&mut self.arena, roots, target_size, &mut layout_ctx);
            (declared_size, target_size)
        };

        // Pass 3 (Pure Compose).
        {
            let mut compose_ctx = ComposeCtx {
                now: pass.now,
                out: &mut pass.pass_output,
            };
            compose_roots(&mut self.arena, roots, &mut compose_ctx);
        }
        std::mem::swap(&mut pass.pass_output.dirty_rects, &mut dirty_rects);
        let anim_deadline = pass.pass_output.next_deadline;
        let has_active_transitions = pass.pass_output.has_active_transitions;
        pass.report.merge_pass(&mut pass.pass_output);

        // Unpack lazily-boxed `SurfaceCold` once.
        let (
            popup,
            window_icon,
            dnd_mime_types,
            a11y,
            surface_ime,
            on_close,
            on_key,
            on_ime,
            on_pointer_move,
            on_pointer_up,
            on_relative_pointer,
            on_dnd,
            on_touch,
            on_gesture,
            on_tablet,
        ) = match surf.cold {
            Some(c) => {
                let c = *c;
                (
                    c.popup,
                    c.window_icon,
                    c.dnd_mime_types,
                    c.a11y,
                    c.ime,
                    c.on_close,
                    c.on_key,
                    c.on_ime,
                    c.on_pointer_move,
                    c.on_pointer_up,
                    c.on_relative_pointer,
                    c.on_dnd,
                    c.on_touch,
                    c.on_gesture,
                    c.on_tablet,
                )
            }
            None => (
                None,
                None,
                Vec::new(),
                AccessibleProps::default(),
                ImeConfig::disabled(),
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            ),
        };

        let popup = popup.map(|mut p| {
            p.desired_size = Some(declared_size);
            p
        });

        let title = if surf.title.is_empty() {
            pass.targets.app_name.clone()
        } else {
            surf.title
        };
        let namespace = if surf.namespace.is_empty() {
            pass.targets.app_name.clone()
        } else {
            surf.namespace
        };

        let (focused_node, focused_key) = if let Some(fid) = prev_focused_node {
            if let Some(live) = self.arena.resolve(fid)
                && focus::is_node_focusable(&self.arena, live)
            {
                (
                    Some(fid),
                    self.arena.tree_slot(live).key.or(prev_focused_key),
                )
            } else {
                if let Some(blur_msg) = prev_focused_blur {
                    pass.report.focus_events.push(blur_msg);
                }
                (None, None)
            }
        } else {
            (None, None)
        };

        let effective_ime = focus::resolve_effective_ime(&self.arena, focused_node, &surface_ime);

        let spec = SurfaceSpec {
            kind: surf.kind,
            output_id,
            layer: surf.layer,
            anchor: surf.anchor,
            margin: surf.margin,
            logical_size: target_size,
            exclusive_zone: surf.exclusive_zone,
            keyboard_interactivity: surf.keyboard_interactivity,
            input_mode: surf.input_mode,
            buffer_retention: surf
                .buffer_retention
                .unwrap_or(pass.targets.default_buffer_retention),
            popup,
            background: surf.background,
            title,
            namespace,
            cursor: surf.cursor,
            decoration: surf.decoration,
            background_blur: surf.background_blur,
            window_icon,
            color_space: surf.color_space,
            inhibit_idle: surf.inhibit_idle,
            pointer_constraint: surf.pointer_constraint,
            accepts_dnd: on_dnd.is_some(),
            dnd_mime_types,
            a11y,
            ime: effective_ime,
        };

        let (config_dirty, full_redraw, prev_spec_input_mode, ime_sync_count) = match prev_spec {
            Some(prev) => {
                let ime_changed = prev.ime != spec.ime;
                let cfg_dirty = prev.kind != spec.kind
                    || prev.layer != spec.layer
                    || prev.anchor != spec.anchor
                    || prev.margin != spec.margin
                    || prev.exclusive_zone != spec.exclusive_zone
                    || prev.keyboard_interactivity != spec.keyboard_interactivity
                    || prev.title != spec.title
                    || prev.logical_size != spec.logical_size
                    || prev.buffer_retention != spec.buffer_retention
                    || prev.popup != spec.popup
                    || prev.decoration != spec.decoration
                    || prev.background_blur != spec.background_blur
                    || prev.window_icon != spec.window_icon
                    || prev.color_space != spec.color_space
                    || prev.inhibit_idle != spec.inhibit_idle
                    || prev.pointer_constraint != spec.pointer_constraint
                    || prev.accepts_dnd != spec.accepts_dnd
                    || prev.dnd_mime_types != spec.dnd_mime_types
                    || ime_changed
                    || prev_scale != scale;
                let f_redraw = prev_full_redraw
                    || prev.background != spec.background
                    || prev.logical_size != spec.logical_size
                    || prev_scale != scale;
                let next_ime_syncs = prev_ime_sync_count + usize::from(ime_changed);
                (cfg_dirty, f_redraw, Some(prev.input_mode), next_ime_syncs)
            }
            None => (true, true, None, usize::from(spec.ime.enabled)),
        };

        let has_custom_cursors =
            collect_draw_and_hit(&self.arena, roots, &mut commands, &mut hit_nodes);

        let selective_input_rects = if spec.input_mode == InputMode::Selective {
            compute_selective_input_rects(&hit_nodes)
        } else {
            Vec::new()
        };

        let input_region_dirty = prev_spec_input_mode != Some(spec.input_mode)
            || prev_selective_rects != selective_input_rects;
        let needs_redraw = prev_needs_redraw || full_redraw || !dirty_rects.is_empty();

        let hovered_node = prev_hovered.filter(|id| {
            hit_nodes
                .iter()
                .any(|n| n.node_id == *id && n.handlers.has_pointer_handlers())
        });
        if prev_hovered.is_some()
            && hovered_node.is_none()
            && let Some(leave_msg) = prev_hovered_leave
        {
            pass.report.hover_events.push(leave_msg);
        }
        prev_touch_captures.retain(|(_, id)| hit_nodes.iter().any(|n| n.node_id == *id));
        prev_tablet_captures.retain(|(_, id)| hit_nodes.iter().any(|n| n.node_id == *id));

        let retained = RetainedSurface {
            spec,
            scale,
            roots,
            commands,
            hit_nodes,
            hit_layout_seq: prev_hit_layout_seq.wrapping_add(1),
            has_custom_cursors,
            hovered_node,
            focused_node,
            focused_key,
            surface_ime,
            ime_sync_count,
            on_close,
            on_key,
            on_ime,
            on_pointer_move,
            on_pointer_up,
            on_relative_pointer,
            on_dnd,
            on_touch,
            on_gesture,
            on_tablet,
            touch_captures: prev_touch_captures,
            tablet_captures: prev_tablet_captures,
            dirty_logical_rects: dirty_rects,
            needs_redraw,
            full_redraw,
            input_region_dirty,
            selective_input_rects,
            next_animation_deadline: anim_deadline,
            has_active_transitions,
        };

        self.surfaces.insert(rk, retained);
        if is_new {
            pass.report.created_surfaces.push(rk);
        } else if needs_redraw || config_dirty || input_region_dirty {
            pass.report.updated_surfaces.push(rk);
        }
    }

    /// Earliest scheduled sprite animation deadline across retained surfaces.
    #[must_use]
    pub fn next_animation_deadline(&self) -> Option<Instant> {
        self.surfaces
            .values()
            .filter_map(|s| s.next_animation_deadline)
            .min()
    }

    /// Advances active keyed sprite animations and retained element transitions across all surfaces.
    pub fn tick_animations<R: TextMeasurer + ?Sized, A: AssetMetadata + ?Sized>(
        &mut self,
        now: Instant,
        measurer: &mut R,
        assets: &A,
    ) -> (Vec<RetainedSurfaceKey>, Option<Instant>, Vec<M>) {
        self.tick_animations_scoped(AnimationTickScope::All, now, measurer, assets)
    }

    /// Advances active animations according to `scope`.
    pub fn tick_animations_scoped<R: TextMeasurer + ?Sized, A: AssetMetadata + ?Sized>(
        &mut self,
        scope: AnimationTickScope,
        now: Instant,
        measurer: &mut R,
        assets: &A,
    ) -> (Vec<RetainedSurfaceKey>, Option<Instant>, Vec<M>) {
        let mut dirty_surfaces = Vec::new();
        let mut next_deadline: Option<Instant> = None;
        let mut emitted_messages = Vec::new();
        let (surface_filter, tick_transitions) = match scope {
            AnimationTickScope::All => (None, true),
            AnimationTickScope::SpritesOnly => (None, false),
            AnimationTickScope::SurfaceVSync(rk) => (Some(rk), true),
        };

        let mut layout_scratch = std::mem::take(&mut self.layout_scratch);
        let mut pass_output = std::mem::take(&mut self.pass_output);
        let frame_seq = self.frame_seq;
        let Self {
            surfaces, arena, ..
        } = self;
        let mut all_retired_ids: Vec<NodeId> = Vec::new();

        for (&rk, surface) in surfaces.iter_mut() {
            if let Some(target) = surface_filter
                && rk != target
            {
                if let Some(dl) = surface.next_animation_deadline {
                    next_deadline = Some(next_deadline.map_or(dl, |p| p.min(dl)));
                }
                continue;
            }
            if !tick_transitions && surface.next_animation_deadline.is_none() {
                continue;
            }
            if surface.next_animation_deadline.is_none() && !surface.has_active_transitions {
                continue;
            }
            let mut changed_frames: Vec<(NodeId, SourceRect)> = Vec::new();
            let mut transitions_changed = false;
            pass_output.clear();

            {
                let mut tick_ctx = NodeTickCtx {
                    now,
                    tick_transitions,
                    changed_frames: &mut changed_frames,
                    dirty_rects: &mut pass_output.dirty_rects,
                    next_deadline: &mut pass_output.next_deadline,
                    emitted_messages: &mut pass_output.layout_events,
                    transitions_changed: &mut transitions_changed,
                    needs_layout: &mut pass_output.needs_layout,
                    has_active_transitions: &mut pass_output.has_active_transitions,
                };
                let mut cur = surface.roots.first;
                while let Some(link) = cur {
                    let next = arena.next_sibling(link);
                    tick_node_animations(
                        arena,
                        link,
                        Affine2D::IDENTITY,
                        false,
                        false,
                        None,
                        &mut tick_ctx,
                    );
                    cur = next;
                }
            }

            if tick_transitions
                && prune_finished_ghosts(
                    arena,
                    &mut surface.roots,
                    now,
                    &mut pass_output.dirty_rects,
                    &mut pass_output.retired_ids,
                    &mut pass_output.needs_layout,
                )
            {
                transitions_changed = true;
            }

            if pass_output.needs_layout {
                let mut layout_ctx = LayoutCtx {
                    scale: surface.scale,
                    surface_size: surface.spec.logical_size,
                    now,
                    measurer,
                    assets,
                    frame_seq,
                    scratch: &mut layout_scratch,
                };
                layout_roots(
                    arena,
                    surface.roots,
                    surface.spec.logical_size,
                    &mut layout_ctx,
                );
                let mut compose_ctx = ComposeCtx {
                    now,
                    out: &mut pass_output,
                };
                compose_roots(arena, surface.roots, &mut compose_ctx);
            }

            surface.next_animation_deadline = pass_output.next_deadline;
            if tick_transitions {
                surface.has_active_transitions = pass_output.has_active_transitions;
            }
            if let Some(dl) = pass_output.next_deadline {
                next_deadline = Some(next_deadline.map_or(dl, |p| p.min(dl)));
            }
            if !pass_output.layout_events.is_empty() {
                emitted_messages.append(&mut pass_output.layout_events);
            }
            if !pass_output.retired_ids.is_empty() {
                all_retired_ids.append(&mut pass_output.retired_ids);
            }

            if transitions_changed {
                surface.commands.clear();
                surface.hit_nodes.clear();
                surface.has_custom_cursors = collect_draw_and_hit(
                    arena,
                    surface.roots,
                    &mut surface.commands,
                    &mut surface.hit_nodes,
                );
                surface.hit_layout_seq = surface.hit_layout_seq.wrapping_add(1);
                if surface.spec.input_mode == InputMode::Selective {
                    let next_rects = compute_selective_input_rects(&surface.hit_nodes);
                    if next_rects != surface.selective_input_rects {
                        surface.selective_input_rects = next_rects;
                        surface.input_region_dirty = true;
                    }
                }
                surface
                    .dirty_logical_rects
                    .append(&mut pass_output.dirty_rects);
                surface.needs_redraw = true;
                dirty_surfaces.push(rk);
            } else if !changed_frames.is_empty() {
                for cmd in &mut surface.commands {
                    if let PaintPayload::Image {
                        ref mut source_rect,
                        ..
                    } = cmd.payload
                        && let Some(&(_, next_rect)) =
                            changed_frames.iter().find(|&&(nid, _)| nid == cmd.node_id)
                    {
                        *source_rect = Some(next_rect);
                    }
                }
                surface
                    .dirty_logical_rects
                    .append(&mut pass_output.dirty_rects);
                surface.needs_redraw = true;
                dirty_surfaces.push(rk);
            }
        }

        if !all_retired_ids.is_empty() {
            measurer.drop_canvas_cache_for(&all_retired_ids);
        }
        self.layout_scratch = layout_scratch;
        self.pass_output = pass_output;
        (dirty_surfaces, next_deadline, emitted_messages)
    }

    /// Marks surfaces whose current draw commands reference `asset_id` as needing redraw.
    pub fn mark_surfaces_using_asset_dirty(
        &mut self,
        asset_id: AssetId,
        out: &mut Vec<RetainedSurfaceKey>,
    ) {
        for (&rk, surface) in &mut self.surfaces {
            let uses_asset = surface.commands.iter().any(|cmd| {
                matches!(cmd.payload, PaintPayload::Image { asset, .. } if asset.id == asset_id)
            });
            if uses_asset {
                surface.needs_redraw = true;
                if !out.contains(&rk) {
                    out.push(rk);
                }
            }
        }
    }

    /// Updates cached revisions/dimensions for `asset_id` in place and dirties only the
    /// `world_bounds` of referencing `Image` nodes (without forcing `full_redraw` or rebuilding
    /// `hit_nodes` when dimensions are unchanged).
    ///
    /// Appends every affected [`RetainedSurfaceKey`] to `out_dirty_surfaces` so live Wayland
    /// hosts can forward localized buffer damage immediately.
    pub fn invalidate_asset_in_place(
        &mut self,
        asset_id: AssetId,
        new_rev: u64,
        new_dims: Option<(u32, u32)>,
        out_dirty_surfaces: &mut Vec<RetainedSurfaceKey>,
    ) {
        let Self {
            surfaces, arena, ..
        } = self;
        for (&rk, surface) in surfaces {
            if !update_asset_rev_in_list(arena, surface.roots, asset_id, new_rev, new_dims) {
                continue;
            }
            let mut matched_cmd = false;
            for cmd in &mut surface.commands {
                if let PaintPayload::Image {
                    asset,
                    asset_revision,
                    ..
                } = &mut cmd.payload
                    && asset.id == asset_id
                {
                    *asset_revision = new_rev;
                    if let Some((w, h)) = new_dims {
                        asset.width = w;
                        asset.height = h;
                    }
                    surface.dirty_logical_rects.push(cmd.world_bounds);
                    matched_cmd = true;
                }
            }
            if matched_cmd {
                surface.needs_redraw = true;
                if !out_dirty_surfaces.contains(&rk) {
                    out_dirty_surfaces.push(rk);
                }
            }
        }
    }

    /// Marks every surface referencing `asset_id` for redraw (used after `ctx.reload_image`),
    /// propagating updated dimensions and falling back to localized dirty bounds when the asset
    /// dimensions did not change.
    pub fn invalidate_asset(
        &mut self,
        asset_id: AssetId,
        new_rev: u64,
        new_dims: Option<(u32, u32)>,
    ) {
        if new_dims.is_none() {
            let mut dirty = Vec::new();
            self.invalidate_asset_in_place(asset_id, new_rev, None, &mut dirty);
            return;
        }
        let Self {
            surfaces, arena, ..
        } = self;
        for surface in surfaces.values_mut() {
            if update_asset_rev_in_list(arena, surface.roots, asset_id, new_rev, new_dims) {
                surface.commands.clear();
                surface.hit_nodes.clear();
                surface.has_custom_cursors = collect_draw_and_hit(
                    arena,
                    surface.roots,
                    &mut surface.commands,
                    &mut surface.hit_nodes,
                );
                surface.hit_layout_seq = surface.hit_layout_seq.wrapping_add(1);
                surface.full_redraw = true;
                surface.needs_redraw = true;
            }
        }
    }

    fn retire_removed_surface(
        &mut self,
        rk: RetainedSurfaceKey,
        removed: RetainedSurface<M>,
        report: &mut ReconcileReport<M>,
    ) {
        if let Some(leave_msg) = removed.hovered_leave_message() {
            report.hover_events.push(leave_msg);
        }
        if let Some(blur_msg) = removed.focused_blur_message(&self.arena) {
            report.focus_events.push(blur_msg);
        }
        self.arena
            .retire_child_list(removed.roots, &mut report.retired_node_ids);
        report.removed_surfaces.push(rk);
    }

    /// Removes a retained surface directly, retiring its node slots and returning teardown messages.
    pub fn remove_surface(&mut self, rk: RetainedSurfaceKey) -> Option<RemovedSurface<M>> {
        let removed = self.surfaces.remove(&rk)?;
        let on_leave = removed.hovered_leave_message();
        let on_blur = removed.focused_blur_message(&self.arena);
        let mut retired_node_ids = Vec::new();
        self.arena
            .retire_child_list(removed.roots, &mut retired_node_ids);
        Some(RemovedSurface {
            on_close: removed.on_close,
            on_leave,
            on_blur,
            retired_node_ids,
        })
    }
}
