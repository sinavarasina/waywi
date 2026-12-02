use crate::arena::FrameSharedFn;
use crate::geometry::{Affine2D, Bounds, LogicalPx, Transform};
use crate::image::{ImageFilter, ImageFit, SourceRect};
use crate::input::{AccessibleProps, CursorShape, ElementKey, EventHandlers, HitTestNode, NodeId};
use crate::render::canvas::Painter;
use crate::render::style::{Border, BoxShadow, Color, CornerRadius, Fill};
use crate::sprite::{SpriteSheet, SpriteSourceState, SpriteTimeline};
use crate::text::{Font, SharedStr, TextAlign, TextBoundsMode, TextOverflow, TextSpan};

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PaintPayload {
    Rect {
        fill: Fill,
        corner_radius: CornerRadius,
        border: Option<Border>,
        shadow: Option<BoxShadow>,
    },
    Text {
        content: SharedStr,
        spans: Option<Box<[TextSpan]>>,
        font_size: LogicalPx,
        line_height_multiplier: f32,
        color: Color,
        font: Font,
        align: TextAlign,
        bounds_mode: TextBoundsMode,
        overflow: TextOverflow,
        max_lines: Option<usize>,
        wrap_to_width: bool,
    },
    Image {
        asset: crate::asset::ImageAsset,
        asset_revision: u64,
        fit: ImageFit,
        filter: ImageFilter,
        source_rect: Option<SourceRect>,
    },
    Canvas {
        cache_key: Option<u64>,
        draw: CanvasDrawHandle,
    },
    ClipPush {
        corner_radius: CornerRadius,
    },
    ClipPop,
}

#[derive(Clone)]
pub(crate) struct CanvasDrawHandle {
    pub(crate) func: FrameSharedFn<*mut Painter<'static>, ()>,
}

impl PartialEq for CanvasDrawHandle {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl std::fmt::Debug for CanvasDrawHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CanvasDrawHandle")
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DrawCommand {
    pub(crate) node_id: NodeId,
    pub(crate) local_rect: Bounds,
    pub(crate) affine: Affine2D,
    pub(crate) world_bounds: Bounds,
    pub(crate) clip_rect: Option<Bounds>,
    pub(crate) z_index: i32,
    pub(crate) paint_order: usize,
    pub(crate) opacity: f32,
    pub(crate) payload: PaintPayload,
}

/// Retained node tree built by the reconciler for one surface.
pub(crate) struct RetainedNode<M> {
    pub(crate) node_id: NodeId,
    pub(crate) key: Option<ElementKey>,
    pub(crate) kind_tag: u8,
    pub(crate) bounds: Bounds,
    pub(crate) world_bounds: Bounds,
    pub(crate) local_transform: Transform,
    pub(crate) local_affine: Affine2D,
    pub(crate) affine: Affine2D,
    pub(crate) clip_rect: Option<Bounds>,
    pub(crate) z_index: i32,
    pub(crate) visible: bool,
    pub(crate) input_enabled: bool,
    pub(crate) is_flow_auto: bool,
    pub(crate) opacity: f32,
    pub(crate) cursor: Option<CursorShape>,
    pub(crate) handlers: EventHandlers<M>,
    pub(crate) visual: RetainedVisual,
    #[cfg_attr(not(feature = "accessibility"), allow(dead_code))]
    pub(crate) a11y: AccessibleProps,
    pub(crate) sprite_timeline: Option<SpriteTimeline>,
    pub(crate) transitions: Option<Box<crate::animation::RetainedTransitions>>,
    pub(crate) on_animation_end: Option<M>,
    pub(crate) children: Vec<RetainedNode<M>>,
}

#[derive(Clone)]
pub(crate) enum RetainedVisual {
    Container,
    Rect {
        fill: Fill,
        corner_radius: CornerRadius,
        border: Option<Border>,
        shadow: Option<BoxShadow>,
    },
    Text {
        content: SharedStr,
        spans: Option<Box<[TextSpan]>>,
        font_size: LogicalPx,
        line_height_multiplier: f32,
        color: Color,
        font: Font,
        align: TextAlign,
        bounds_mode: TextBoundsMode,
        overflow: TextOverflow,
        max_lines: Option<usize>,
        wrap_to_width: bool,
    },
    Image {
        asset: crate::asset::ImageAsset,
        asset_revision: u64,
        fit: ImageFit,
        filter: ImageFilter,
        source_rect: Option<SourceRect>,
    },
    Sprite {
        sheet: SpriteSheet,
        asset_revision: u64,
        mode: SpriteSourceState,
        resolved_frame: usize,
        filter: ImageFilter,
    },
    Canvas {
        cache_key: Option<u64>,
        draw: CanvasDrawHandle,
    },
    Clip {
        corner_radius: CornerRadius,
    },
}

impl RetainedVisual {
    #[inline]
    pub(crate) fn dirty_bounds(&self, world_bounds: Bounds) -> Bounds {
        match self {
            Self::Rect {
                shadow: Some(shadow),
                ..
            } if shadow.is_visible() => shadow.expand_bounds(world_bounds),
            _ => world_bounds,
        }
    }

    pub(crate) fn visual_changed(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Container, Self::Container) => false,
            (
                Self::Rect {
                    fill: f1,
                    corner_radius: c1,
                    border: b1,
                    shadow: s1,
                },
                Self::Rect {
                    fill: f2,
                    corner_radius: c2,
                    border: b2,
                    shadow: s2,
                },
            ) => f1 != f2 || c1 != c2 || b1 != b2 || s1 != s2,
            (
                Self::Text {
                    content: t1,
                    spans: sp1,
                    font_size: fs1,
                    line_height_multiplier: lh1,
                    color: c1,
                    font: fn1,
                    align: a1,
                    bounds_mode: bm1,
                    overflow: ov1,
                    max_lines: ml1,
                    wrap_to_width: w1,
                },
                Self::Text {
                    content: t2,
                    spans: sp2,
                    font_size: fs2,
                    line_height_multiplier: lh2,
                    color: c2,
                    font: fn2,
                    align: a2,
                    bounds_mode: bm2,
                    overflow: ov2,
                    max_lines: ml2,
                    wrap_to_width: w2,
                },
            ) => {
                t1 != t2
                    || sp1 != sp2
                    || fs1 != fs2
                    || (lh1 - lh2).abs() > f32::EPSILON
                    || c1 != c2
                    || fn1 != fn2
                    || a1 != a2
                    || bm1 != bm2
                    || ov1 != ov2
                    || ml1 != ml2
                    || w1 != w2
            }
            (
                Self::Image {
                    asset: a1,
                    asset_revision: r1,
                    fit: f1,
                    filter: fl1,
                    source_rect: sr1,
                },
                Self::Image {
                    asset: a2,
                    asset_revision: r2,
                    fit: f2,
                    filter: fl2,
                    source_rect: sr2,
                },
            ) => a1 != a2 || r1 != r2 || f1 != f2 || fl1 != fl2 || sr1 != sr2,
            (
                Self::Sprite {
                    sheet: s1,
                    asset_revision: r1,
                    resolved_frame: rf1,
                    filter: fl1,
                    ..
                },
                Self::Sprite {
                    sheet: s2,
                    asset_revision: r2,
                    resolved_frame: rf2,
                    filter: fl2,
                    ..
                },
            ) => s1 != s2 || r1 != r2 || rf1 != rf2 || fl1 != fl2,
            (Self::Canvas { cache_key: k1, .. }, Self::Canvas { cache_key: k2, .. }) => {
                k1.is_none() || k1 != k2
            }
            (Self::Clip { corner_radius: c1 }, Self::Clip { corner_radius: c2 }) => c1 != c2,
            _ => true,
        }
    }
}

/// Flattens a retained tree into sorted `DrawCommand`s and `HitTestNode`s, returning `true` when
/// any visible input-enabled node declares a custom `.cursor(...)`.
pub(crate) fn collect_draw_and_hit<M: Clone + 'static>(
    roots: &[RetainedNode<M>],
    commands: &mut Vec<DrawCommand>,
    hit_nodes: &mut Vec<HitTestNode<M>>,
) -> bool {
    commands.clear();
    hit_nodes.clear();
    let mut order = 0_usize;
    let mut has_custom_cursors = false;
    for node in roots {
        collect_node_recursive(
            node,
            1.0,
            commands,
            hit_nodes,
            &mut order,
            &mut has_custom_cursors,
        );
    }
    commands.sort_by_key(|c| (c.z_index, c.paint_order));
    // Sort hit nodes descending by `(z_index, paint_order)` so hit-testing returns on the first hit.
    hit_nodes.sort_by_key(|a| std::cmp::Reverse((a.z_index, a.paint_order)));
    has_custom_cursors
}

fn collect_node_recursive<M: Clone + 'static>(
    node: &RetainedNode<M>,
    inherited_opacity: f32,
    commands: &mut Vec<DrawCommand>,
    hit_nodes: &mut Vec<HitTestNode<M>>,
    order: &mut usize,
    has_custom_cursors: &mut bool,
) {
    if !node.visible {
        return;
    }

    let effective_opacity = (node.opacity * inherited_opacity).clamp(0.0, 1.0);
    let paint_order = *order;
    *order += 1;

    if node.input_enabled && (node.handlers.has_pointer_handlers() || node.cursor.is_some()) {
        if node.cursor.is_some() {
            *has_custom_cursors = true;
        }
        hit_nodes.push(HitTestNode {
            node_id: node.node_id,
            local_rect: node.bounds,
            affine: node.affine,
            inverse_affine: node.affine.inverse(),
            clip_rect: node.clip_rect,
            z_index: node.z_index,
            paint_order,
            cursor: node.cursor,
            handlers: node.handlers.clone(),
        });
    }

    let payload = match &node.visual {
        RetainedVisual::Container => None,
        RetainedVisual::Rect {
            fill,
            corner_radius,
            border,
            shadow,
        } => Some(PaintPayload::Rect {
            fill: fill.clone(),
            corner_radius: *corner_radius,
            border: *border,
            shadow: *shadow,
        }),
        RetainedVisual::Text {
            content,
            spans,
            font_size,
            line_height_multiplier,
            color,
            font,
            align,
            bounds_mode,
            overflow,
            max_lines,
            wrap_to_width,
        } => Some(PaintPayload::Text {
            content: content.clone(),
            spans: spans.clone(),
            font_size: *font_size,
            line_height_multiplier: *line_height_multiplier,
            color: *color,
            font: font.clone(),
            align: *align,
            bounds_mode: *bounds_mode,
            overflow: *overflow,
            max_lines: *max_lines,
            wrap_to_width: *wrap_to_width,
        }),
        RetainedVisual::Image {
            asset,
            asset_revision,
            fit,
            filter,
            source_rect,
        } => Some(PaintPayload::Image {
            asset: *asset,
            asset_revision: *asset_revision,
            fit: *fit,
            filter: *filter,
            source_rect: *source_rect,
        }),
        RetainedVisual::Sprite {
            sheet,
            asset_revision,
            resolved_frame,
            filter,
            ..
        } => Some(PaintPayload::Image {
            asset: sheet.asset,
            asset_revision: *asset_revision,
            fit: ImageFit::Fill,
            filter: *filter,
            source_rect: Some(SourceRect::from(sheet.frame_source_rect(*resolved_frame))),
        }),
        RetainedVisual::Canvas { cache_key, draw } => Some(PaintPayload::Canvas {
            cache_key: *cache_key,
            draw: draw.clone(),
        }),
        RetainedVisual::Clip { corner_radius } => Some(PaintPayload::ClipPush {
            corner_radius: *corner_radius,
        }),
    };

    if let Some(payload) = payload {
        let is_clip = matches!(payload, PaintPayload::ClipPush { .. });
        if is_clip {
            // `Clip` establishes a stacking context: sort descendants internally, then stamp the
            // entire `[ClipPush, ...children..., ClipPop]` block with the clip's `(z_index, paint_order)`
            // so stable outer sorting keeps all clipped children strictly inside `ClipPush..ClipPop`.
            let mut clip_children = Vec::new();
            for child in &node.children {
                collect_node_recursive(
                    child,
                    effective_opacity,
                    &mut clip_children,
                    hit_nodes,
                    order,
                    has_custom_cursors,
                );
            }
            clip_children.sort_by_key(|c| (c.z_index, c.paint_order));
            commands.push(DrawCommand {
                node_id: node.node_id,
                local_rect: node.bounds,
                affine: node.affine,
                world_bounds: node.world_bounds,
                clip_rect: node.clip_rect,
                z_index: node.z_index,
                paint_order,
                opacity: effective_opacity,
                payload,
            });
            for mut child_cmd in clip_children {
                child_cmd.z_index = node.z_index;
                child_cmd.paint_order = paint_order;
                commands.push(child_cmd);
            }
            *order += 1;
            commands.push(DrawCommand {
                node_id: node.node_id,
                local_rect: node.bounds,
                affine: node.affine,
                world_bounds: node.world_bounds,
                clip_rect: node.clip_rect,
                z_index: node.z_index,
                paint_order,
                opacity: effective_opacity,
                payload: PaintPayload::ClipPop,
            });
        } else {
            let cmd_world_bounds = match &payload {
                PaintPayload::Rect {
                    shadow: Some(shadow),
                    ..
                } if shadow.is_visible() => shadow.expand_bounds(node.world_bounds),
                _ => node.world_bounds,
            };
            commands.push(DrawCommand {
                node_id: node.node_id,
                local_rect: node.bounds,
                affine: node.affine,
                world_bounds: cmd_world_bounds,
                clip_rect: node.clip_rect,
                z_index: node.z_index,
                paint_order,
                opacity: effective_opacity,
                payload,
            });
            for child in &node.children {
                collect_node_recursive(
                    child,
                    effective_opacity,
                    commands,
                    hit_nodes,
                    order,
                    has_custom_cursors,
                );
            }
        }
    } else {
        for child in &node.children {
            collect_node_recursive(
                child,
                effective_opacity,
                commands,
                hit_nodes,
                order,
                has_custom_cursors,
            );
        }
    }
}
