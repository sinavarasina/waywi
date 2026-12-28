//! Accessibility tree construction and $O(1)$ action dispatch directly over `waywi-ui`'s
//! flat generational [`NodeArena`].

use std::collections::{HashMap, HashSet, VecDeque};

use accesskit::{
    Action as AkAction, Node as AkNode, NodeId as AkNodeId, Rect as AkRect, Role as AkRole,
    TreeId as AkTreeId, TreeInfo as AkTreeInfo, TreeUpdate as AkTreeUpdate,
};
use waywi_core::display::RetainedSurfaceKey;
use waywi_core::geometry::{Bounds, LogicalPx, Point};
use waywi_ui::input::{AccessibleRole, Modifiers, MouseButton, NodeId, PointerEvent};
use waywi_ui::reconcile::{NodeArena, RetainedSurface, RetainedVisual, SlotLink};
use waywi_ui::surface::SurfaceKind;

use crate::types::{
    AccessibleAction, AccessibleActionRequest, AccessibleNode, AccessibleNodeId,
    AccessibleTreeSnapshot,
};

/// Fixed identifier for the top-level WayWi application node.
pub const ROOT_NODE_ID: AccessibleNodeId = AccessibleNodeId::ROOT;

/// Stable per-process mapping between retained WayWi surface keys and accessibility node IDs.
#[derive(Debug)]
pub struct AccessibilityTreeState {
    surface_ids: HashMap<RetainedSurfaceKey, u32>,
    next_surface_id: u32,
    pub focused_node: Option<AccessibleNodeId>,
}

impl Default for AccessibilityTreeState {
    fn default() -> Self {
        Self {
            surface_ids: HashMap::new(),
            next_surface_id: 2,
            focused_node: None,
        }
    }
}

impl AccessibilityTreeState {
    fn surface_node_id(&mut self, key: RetainedSurfaceKey) -> AccessibleNodeId {
        if let Some(&id) = self.surface_ids.get(&key) {
            return AccessibleNodeId(u64::from(id));
        }
        let mut id = self.next_surface_id;
        self.next_surface_id = self.next_surface_id.checked_add(1).unwrap_or(2);
        while self.surface_ids.values().any(|&v| v == id) {
            id = self.next_surface_id;
            self.next_surface_id = self.next_surface_id.checked_add(1).unwrap_or(2);
        }
        self.surface_ids.insert(key, id);
        AccessibleNodeId(u64::from(id))
    }

    fn prune_removed_surfaces<M>(
        &mut self,
        surfaces: &HashMap<RetainedSurfaceKey, RetainedSurface<M>>,
    ) {
        self.surface_ids.retain(|k, _| surfaces.contains_key(k));
    }

    fn contains_surface_node(&self, id: AccessibleNodeId) -> bool {
        if id == ROOT_NODE_ID || (id.0 >> 32) != 0 {
            return false;
        }
        let low = id.0 as u32;
        self.surface_ids.values().any(|&v| v == low)
    }
}

/// Encodes a UI element [`NodeId`] into a non-colliding [`AccessibleNodeId`].
#[inline]
#[must_use]
pub fn element_to_accessible_id(id: NodeId) -> AccessibleNodeId {
    AccessibleNodeId((u64::from(id.generation.get()) << 32) | u64::from(id.index))
}

/// Decodes an [`AccessibleNodeId`] back into a UI element [`NodeId`], returning `None` for the
/// root application node or surface container nodes.
#[inline]
#[must_use]
pub fn decode_element_node_id(id: AccessibleNodeId) -> Option<NodeId> {
    let generation = (id.0 >> 32) as u32;
    NodeId::from_raw(id.0 as u32, generation)
}

fn map_role_to_accesskit(role: AccessibleRole) -> AkRole {
    match role {
        AccessibleRole::Generic => AkRole::GenericContainer,
        AccessibleRole::Window => AkRole::Window,
        AccessibleRole::Panel => AkRole::Pane,
        AccessibleRole::Group | AccessibleRole::Row | AccessibleRole::Column => AkRole::Group,
        AccessibleRole::Button => AkRole::Button,
        AccessibleRole::Label => AkRole::Label,
        AccessibleRole::Image => AkRole::Image,
        AccessibleRole::Canvas => AkRole::Canvas,
        AccessibleRole::List => AkRole::List,
        AccessibleRole::ListItem => AkRole::ListItem,
        AccessibleRole::Switch => AkRole::Switch,
        AccessibleRole::CheckBox => AkRole::CheckBox,
        AccessibleRole::Slider => AkRole::Slider,
        AccessibleRole::ProgressIndicator => AkRole::ProgressIndicator,
        AccessibleRole::Status => AkRole::Status,
        _ => AkRole::GenericContainer,
    }
}

fn infer_node_role<M>(arena: &NodeArena<M>, link: SlotLink) -> AccessibleRole {
    if let Some(explicit) = arena.a11y(link).and_then(|a| a.role) {
        return explicit;
    }
    if arena
        .handlers(link)
        .is_some_and(|h| h.on_click.is_some() || h.on_pointer_down.is_some())
    {
        return AccessibleRole::Button;
    }
    match arena.visual(link) {
        RetainedVisual::Text { .. } => AccessibleRole::Label,
        RetainedVisual::Image { .. } | RetainedVisual::Sprite { .. } => AccessibleRole::Image,
        RetainedVisual::Canvas { .. } => AccessibleRole::Canvas,
        RetainedVisual::Box { .. } => AccessibleRole::Generic,
    }
}

fn push_retained_node<M>(
    arena: &NodeArena<M>,
    link: SlotLink,
    out: &mut Vec<AccessibleNode>,
    live_ids: &mut HashSet<AccessibleNodeId>,
) -> Option<AccessibleNodeId> {
    let slot = arena.tree_slot(link);
    if !slot.visible() || slot.is_ghost() || arena.a11y(link).is_some_and(|a| a.hidden) {
        return None;
    }

    let id = element_to_accessible_id(arena.node_id(link));
    live_ids.insert(id);

    let role = infer_node_role(arena, link);
    let label = if let Some(label) = arena.a11y(link).and_then(|a| a.label.as_ref()) {
        Some(label.as_str().to_owned())
    } else if let RetainedVisual::Text { content, .. } = arena.visual(link)
        && !content.is_empty()
    {
        Some(content.as_str().to_owned())
    } else {
        None
    };

    let description = arena
        .a11y(link)
        .and_then(|a| a.description.as_ref())
        .map(|s| s.as_str().to_owned());
    let value = arena
        .a11y(link)
        .and_then(|a| a.value.as_ref())
        .map(|s| s.as_str().to_owned());

    let r = arena.geom(link).world_bounds;
    let bounds = (r.width.0 >= 0.0 && r.height.0 >= 0.0).then_some(r);

    let clickable = slot.input_enabled()
        && arena
            .handlers(link)
            .is_some_and(|h| h.on_click.is_some() || h.on_pointer_down.is_some());
    let mut actions = Vec::new();
    if clickable {
        actions.push(AccessibleAction::Click);
        actions.push(AccessibleAction::Focus);
    } else if slot.input_enabled()
        && (slot.focusable()
            || matches!(
                arena.a11y(link).and_then(|a| a.role),
                Some(
                    AccessibleRole::Button
                        | AccessibleRole::Switch
                        | AccessibleRole::CheckBox
                        | AccessibleRole::Slider
                )
            ))
    {
        actions.push(AccessibleAction::Focus);
    }

    let mut children = Vec::with_capacity(slot.child_count as usize);
    let mut ch = slot.first_child;
    while let Some(child) = ch {
        let next = arena.next_sibling(child);
        if let Some(cid) = push_retained_node(arena, child, out, live_ids) {
            children.push(cid);
        }
        ch = next;
    }

    out.push(AccessibleNode {
        id,
        role,
        label,
        description,
        value,
        bounds,
        actions,
        children,
    });
    Some(id)
}

/// Builds a full deterministic neutral [`AccessibleTreeSnapshot`] from all retained surfaces.
pub fn build_tree_snapshot<M: 'static>(
    state: &mut AccessibilityTreeState,
    surfaces: &HashMap<RetainedSurfaceKey, RetainedSurface<M>>,
    arena: &NodeArena<M>,
    focused_surface: Option<RetainedSurfaceKey>,
    app_name: &str,
) -> AccessibleTreeSnapshot {
    state.prune_removed_surfaces(surfaces);

    let mut sorted_keys: Vec<RetainedSurfaceKey> = surfaces.keys().copied().collect();
    sorted_keys.sort_by_key(|k| (k.surface_key.0, k.output_id.map_or(0, |o| o.0)));

    let mut nodes: Vec<AccessibleNode> = Vec::new();
    let mut live_ids: HashSet<AccessibleNodeId> = HashSet::new();
    live_ids.insert(ROOT_NODE_ID);

    let mut root_children = Vec::with_capacity(sorted_keys.len());
    let mut focused_surface_id = None;
    let mut runtime_focused_id = None;

    for rk in sorted_keys {
        let Some(surf) = surfaces.get(&rk) else {
            continue;
        };
        if surf.spec.a11y.hidden {
            continue;
        }
        let surf_id = state.surface_node_id(rk);
        live_ids.insert(surf_id);
        root_children.push(surf_id);

        if focused_surface == Some(rk) {
            focused_surface_id = Some(surf_id);
        }

        let default_role = match surf.spec.kind {
            SurfaceKind::Window | SurfaceKind::SessionLock => AccessibleRole::Window,
            SurfaceKind::Popup
            | SurfaceKind::Panel
            | SurfaceKind::Floating
            | SurfaceKind::Overlay => AccessibleRole::Panel,
        };
        let role = surf.spec.a11y.role.unwrap_or(default_role);
        let label = if let Some(ref label) = surf.spec.a11y.label {
            Some(label.as_str().to_owned())
        } else if !surf.spec.title.is_empty() {
            Some(surf.spec.title.as_str().to_owned())
        } else {
            None
        };
        let description = surf
            .spec
            .a11y
            .description
            .as_ref()
            .map(|s| s.as_str().to_owned());

        let eff = surf.effective_logical_size();
        let bounds = Some(Bounds::new(
            LogicalPx::ZERO,
            LogicalPx::ZERO,
            eff.width,
            eff.height,
        ));

        let mut surf_children = Vec::with_capacity(surf.roots.len());
        let mut root = surf.roots.first;
        while let Some(r_link) = root {
            let next = arena.next_sibling(r_link);
            if let Some(cid) = push_retained_node(arena, r_link, &mut nodes, &mut live_ids) {
                surf_children.push(cid);
            }
            root = next;
        }
        if let Some(fid) = surf.focused_node
            && (focused_surface == Some(rk)
                || (focused_surface.is_none() && runtime_focused_id.is_none()))
        {
            let a_fid = element_to_accessible_id(fid);
            if live_ids.contains(&a_fid) {
                runtime_focused_id = Some(a_fid);
            }
        }
        nodes.push(AccessibleNode {
            id: surf_id,
            role,
            label,
            description,
            value: None,
            bounds,
            actions: vec![AccessibleAction::Focus],
            children: surf_children,
        });
    }

    nodes.push(AccessibleNode {
        id: ROOT_NODE_ID,
        role: AccessibleRole::Window,
        label: Some(if app_name.is_empty() {
            "waywi".to_owned()
        } else {
            app_name.to_owned()
        }),
        description: None,
        value: None,
        bounds: None,
        actions: Vec::new(),
        children: root_children,
    });

    if let Some(prev_focus) = state.focused_node
        && !live_ids.contains(&prev_focus)
    {
        state.focused_node = None;
    }

    let focus = runtime_focused_id
        .or(state.focused_node)
        .or(focused_surface_id)
        .unwrap_or(ROOT_NODE_ID);

    AccessibleTreeSnapshot {
        toolkit_name: "waywi".to_owned(),
        toolkit_version: env!("CARGO_PKG_VERSION").to_owned(),
        root: ROOT_NODE_ID,
        focus,
        nodes,
    }
}

/// Converts a neutral [`AccessibleTreeSnapshot`] into an `accesskit::TreeUpdate`.
pub(crate) fn snapshot_to_accesskit(snapshot: &AccessibleTreeSnapshot) -> AkTreeUpdate {
    let mut ak_nodes = Vec::with_capacity(snapshot.nodes.len());
    for node in &snapshot.nodes {
        let role = if node.id == ROOT_NODE_ID {
            AkRole::Application
        } else {
            map_role_to_accesskit(node.role)
        };
        let mut ak = AkNode::new(role);
        if let Some(ref label) = node.label {
            ak.set_label(label.as_str());
        }
        if let Some(ref desc) = node.description {
            ak.set_description(desc.as_str());
        }
        if let Some(ref val) = node.value {
            ak.set_value(val.as_str());
        }
        if let Some(r) = node.bounds {
            ak.set_bounds(AkRect {
                x0: f64::from(r.x.0),
                y0: f64::from(r.y.0),
                x1: f64::from(r.x.0 + r.width.0),
                y1: f64::from(r.y.0 + r.height.0),
            });
        }
        for &action in &node.actions {
            match action {
                AccessibleAction::Focus => ak.add_action(AkAction::Focus),
                AccessibleAction::Click => ak.add_action(AkAction::Click),
            }
        }
        if !node.children.is_empty() {
            ak.set_children(
                node.children
                    .iter()
                    .map(|id| AkNodeId(id.as_u64()))
                    .collect::<Vec<_>>(),
            );
        }
        ak_nodes.push((AkNodeId(node.id.as_u64()), ak));
    }

    let mut info = AkTreeInfo::new(AkNodeId(snapshot.root.as_u64()));
    info.toolkit_name = Some(snapshot.toolkit_name.clone());
    info.toolkit_version = Some(snapshot.toolkit_version.clone());

    AkTreeUpdate {
        nodes: ak_nodes,
        tree: Some(info),
        tree_id: AkTreeId::ROOT,
        focus: AkNodeId(snapshot.focus.as_u64()),
    }
}

/// Builds a raw `accesskit::TreeUpdate` directly from retained surfaces (opt-in `accessibility-raw`).
#[cfg(feature = "accessibility-raw")]
pub fn build_raw_tree_update<M: 'static>(
    state: &mut AccessibilityTreeState,
    surfaces: &HashMap<RetainedSurfaceKey, RetainedSurface<M>>,
    arena: &NodeArena<M>,
    focused_surface: Option<RetainedSurfaceKey>,
    app_name: &str,
) -> AkTreeUpdate {
    let snap = build_tree_snapshot(state, surfaces, arena, focused_surface, app_name);
    snapshot_to_accesskit(&snap)
}

/// Checks in $O(\text{depth})$ whether `link` and every ancestor are visible and not a11y-hidden,
/// and belongs to a non-hidden surface.
fn is_visible_in_accessible_surface<M>(
    surfaces: &HashMap<RetainedSurfaceKey, RetainedSurface<M>>,
    arena: &NodeArena<M>,
    link: SlotLink,
) -> bool {
    let mut cur = Some(link);
    let mut top = link;
    while let Some(node) = cur {
        let slot = arena.tree_slot(node);
        if !slot.is_alive()
            || !slot.visible()
            || slot.is_ghost()
            || arena.a11y(node).is_some_and(|a| a.hidden)
        {
            return false;
        }
        top = node;
        cur = slot.parent;
    }
    surfaces.values().any(|s| {
        if s.spec.a11y.hidden {
            return false;
        }
        let mut r = s.roots.first;
        while let Some(rl) = r {
            if rl == top {
                return true;
            }
            r = arena.next_sibling(rl);
        }
        false
    })
}

/// Applies a single neutral [`AccessibleActionRequest`] into WayWi's message inbox in $O(1)$ lookup.
pub fn apply_accessibility_action<M: Clone + 'static>(
    state: &mut AccessibilityTreeState,
    surfaces: &HashMap<RetainedSurfaceKey, RetainedSurface<M>>,
    arena: &NodeArena<M>,
    request: AccessibleActionRequest,
    inbox: &mut VecDeque<M>,
) -> bool {
    let target = request.target_node;
    match request.action {
        AccessibleAction::Focus => {
            if target == ROOT_NODE_ID || state.contains_surface_node(target) {
                state.focused_node = Some(target);
                return true;
            }
            if let Some(nid) = decode_element_node_id(target)
                && let Some(link) = arena.resolve(nid)
                && is_visible_in_accessible_surface(surfaces, arena, link)
            {
                state.focused_node = Some(target);
                return true;
            }
            false
        }
        AccessibleAction::Click => {
            let Some(nid) = decode_element_node_id(target) else {
                return false;
            };
            let Some(link) = arena.resolve(nid) else {
                return false;
            };
            if !is_visible_in_accessible_surface(surfaces, arena, link) {
                return false;
            }
            if !arena.tree_slot(link).input_enabled() {
                return false;
            }
            let Some(handlers) = arena.handlers(link) else {
                return false;
            };
            if let Some(ref on_click) = handlers.on_click {
                inbox.push_back(on_click.clone());
                return true;
            }
            if let Some(ref on_down) = handlers.on_pointer_down {
                let geom = arena.geom(link);
                let cx = geom.world_bounds.x.0 + geom.world_bounds.width.0 * 0.5;
                let cy = geom.world_bounds.y.0 + geom.world_bounds.height.0 * 0.5;
                let lx = geom.bounds.width.0 * 0.5;
                let ly = geom.bounds.height.0 * 0.5;
                if let Some(msg) = on_down.call(PointerEvent {
                    position: Point::new(LogicalPx(cx), LogicalPx(cy)),
                    local_position: Point::new(LogicalPx(lx), LogicalPx(ly)),
                    button: Some(MouseButton::Left),
                    modifiers: Modifiers::empty(),
                }) {
                    inbox.push_back(msg);
                }
                return true;
            }
            false
        }
    }
}

pub(crate) fn from_accesskit_action(action: AkAction) -> Option<AccessibleAction> {
    match action {
        AkAction::Focus => Some(AccessibleAction::Focus),
        AkAction::Click => Some(AccessibleAction::Click),
        _ => None,
    }
}

/// Applies a raw `accesskit::ActionRequest` into WayWi's message inbox (opt-in `accessibility-raw`).
#[cfg(feature = "accessibility-raw")]
pub fn apply_raw_accessibility_action<M: Clone + 'static>(
    state: &mut AccessibilityTreeState,
    surfaces: &HashMap<RetainedSurfaceKey, RetainedSurface<M>>,
    arena: &NodeArena<M>,
    request: accesskit::ActionRequest,
    inbox: &mut VecDeque<M>,
) -> bool {
    let Some(action) = from_accesskit_action(request.action) else {
        return false;
    };
    apply_accessibility_action(
        state,
        surfaces,
        arena,
        AccessibleActionRequest::new(action, AccessibleNodeId(request.target_node.0)),
        inbox,
    )
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use waywi_core::color::Color;
    use waywi_core::display::{OutputId, SurfaceKey};
    use waywi_core::geometry::{Bounds, Edges, LogicalSize, ScaleFactor};
    use waywi_core::memory::BufferRetention;
    use waywi_core::shared_str::SharedStr;
    use waywi_ui::input::{
        AccessibleProps, ColdProps, CursorShape, EventHandlers, ImeConfig, PointerConstraintMode,
    };
    use waywi_ui::reconcile::{
        GeometrySlot, LayoutSlot, NodeCold, TREE_FLAG_INPUT_ENABLED, TREE_FLAG_VISIBLE, TreeSlot,
    };
    use waywi_ui::surface::{
        Anchor, BackgroundBlur, ColorSpace, InputMode, KeyboardInteractivity, Layer, SurfaceSpec,
        WindowDecoration,
    };
    use waywi_ui::text::{Font, TextAlign, TextBoundsMode, TextOverflow};

    use super::*;

    #[test]
    fn encodes_element_ids_without_colliding_with_root_or_surfaces() {
        let mut tree_state = AccessibilityTreeState::default();
        let rk = RetainedSurfaceKey {
            surface_key: SurfaceKey::from_hashable(&"bar"),
            output_id: Some(OutputId(1)),
        };
        let sid = tree_state.surface_node_id(rk);
        let eid = element_to_accessible_id(NodeId::new(0, NonZeroU32::MIN));
        assert_ne!(sid, ROOT_NODE_ID);
        assert_ne!(eid, ROOT_NODE_ID);
        assert_ne!(eid, sid);
        assert_eq!(decode_element_node_id(ROOT_NODE_ID), None);
        assert_eq!(decode_element_node_id(sid), None);
        assert_eq!(
            decode_element_node_id(eid),
            Some(NodeId::new(0, NonZeroU32::MIN))
        );
    }

    #[test]
    fn builds_snapshot_and_dispatches_click_action_into_inbox() {
        let mut tree_state = AccessibilityTreeState::default();
        let rk = RetainedSurfaceKey {
            surface_key: SurfaceKey::from_hashable(&"panel"),
            output_id: Some(OutputId(1)),
        };
        let btn_handlers = EventHandlers {
            on_click: Some("activated"),
            ..Default::default()
        };

        let mut arena = NodeArena::new();
        let btn_bounds = Bounds::new(
            LogicalPx(10.0),
            LogicalPx(4.0),
            LogicalPx(80.0),
            LogicalPx(28.0),
        );
        let btn_link = arena.alloc(
            TreeSlot {
                key: None,
                generation: NonZeroU32::MIN,
                parent: None,
                first_child: None,
                last_child: None,
                next_sibling: None,
                prev_sibling: None,
                z_index: 0,
                child_count: 0,
                flags: TREE_FLAG_VISIBLE | TREE_FLAG_INPUT_ENABLED,
                diff_flags: 0,
                kind_tag: 1,
            },
            GeometrySlot {
                bounds: btn_bounds,
                world_bounds: btn_bounds,
                ..GeometrySlot::default()
            },
            LayoutSlot::default(),
            RetainedVisual::Text {
                content: SharedStr::from_static("Launch"),
                spans: None,
                font_size: LogicalPx(14.0),
                line_height_multiplier: 1.25,
                wrap_to_width: false,
                color: Color::WHITE,
                font: Font::default(),
                align: TextAlign::Left,
                bounds_mode: TextBoundsMode::Typographic,
                overflow: TextOverflow::Clip,
                max_lines: None,
                underline: false,
                strikethrough: false,
                letter_spacing: LogicalPx::ZERO,
                shadow: waywi_ui::text::TextShadow::NONE,
            },
            Some(Box::new(NodeCold {
                props: Some(Box::new(ColdProps {
                    handlers: btn_handlers,
                    a11y: AccessibleProps {
                        role: Some(AccessibleRole::Button),
                        label: Some(SharedStr::from_static("Launcher")),
                        description: Some(SharedStr::from_static("Open app drawer")),
                        value: None,
                        hidden: false,
                    },
                    ..Default::default()
                })),
                ..NodeCold::default()
            })),
        );
        let btn_id = arena.node_id(btn_link);
        let roots = arena.relink_children(None, &[btn_link]);

        let surf = RetainedSurface {
            spec: SurfaceSpec {
                kind: SurfaceKind::Panel,
                output_id: Some(OutputId(1)),
                layer: Layer::Top,
                anchor: Anchor::TOP,
                margin: Edges::ZERO,
                logical_size: LogicalSize::new(LogicalPx(800.0), LogicalPx(36.0)),
                exclusive_zone: 36,
                keyboard_interactivity: KeyboardInteractivity::None,
                input_mode: InputMode::Full,
                buffer_retention: BufferRetention::Retain,
                popup: None,
                background: Color::BLACK,
                title: SharedStr::from_static("Top Panel"),
                namespace: SharedStr::from_static("waywi"),
                cursor: CursorShape::Default,
                decoration: WindowDecoration::Server,
                background_blur: BackgroundBlur::None,
                window_icon: None,
                color_space: ColorSpace::Default,
                inhibit_idle: false,
                pointer_constraint: PointerConstraintMode::None,
                accepts_dnd: false,
                dnd_mime_types: Vec::new(),
                a11y: AccessibleProps::default(),
                ime: ImeConfig::disabled(),
            },
            scale: ScaleFactor::ONE,
            roots,
            commands: Vec::new(),
            hit_nodes: Vec::new(),
            hit_layout_seq: 0,
            has_custom_cursors: false,
            hovered_node: None,
            focused_node: None,
            focused_key: None,
            surface_ime: ImeConfig::disabled(),
            ime_sync_count: 0,
            on_close: None,
            on_key: None,
            on_ime: None,
            on_pointer_move: None,
            on_pointer_up: None,
            on_relative_pointer: None,
            on_dnd: None,
            on_touch: None,
            on_gesture: None,
            on_tablet: None,
            touch_captures: Vec::new(),
            tablet_captures: Vec::new(),
            dirty_logical_rects: Vec::new(),
            needs_redraw: false,
            full_redraw: false,
            input_region_dirty: false,
            selective_input_rects: Vec::new(),
            next_animation_deadline: None,
            has_active_transitions: false,
        };

        let mut surfaces = HashMap::new();
        surfaces.insert(rk, surf);

        let snap = build_tree_snapshot(&mut tree_state, &surfaces, &arena, Some(rk), "waywi-test");
        let target = element_to_accessible_id(btn_id);
        assert!(snap.nodes.iter().any(|n| {
            n.id == target
                && n.role() == AccessibleRole::Button
                && n.label() == Some("Launcher")
                && n.description() == Some("Open app drawer")
                && n.supports_action(AccessibleAction::Click)
        }));

        let mut inbox = VecDeque::new();
        assert!(apply_accessibility_action(
            &mut tree_state,
            &surfaces,
            &arena,
            AccessibleActionRequest::new(AccessibleAction::Focus, target),
            &mut inbox
        ));
        assert!(apply_accessibility_action(
            &mut tree_state,
            &surfaces,
            &arena,
            AccessibleActionRequest::new(AccessibleAction::Click, target),
            &mut inbox
        ));
        assert_eq!(inbox.pop_front(), Some("activated"));
        assert_eq!(tree_state.focused_node, Some(target));
    }

    #[test]
    fn surface_node_id_handles_wrap_collision_without_infinite_loop() {
        let mut state = AccessibilityTreeState::default();
        let k1 = RetainedSurfaceKey {
            surface_key: SurfaceKey(1),
            output_id: None,
        };
        let k2 = RetainedSurfaceKey {
            surface_key: SurfaceKey(2),
            output_id: None,
        };
        let id1 = state.surface_node_id(k1);
        state.next_surface_id = id1.as_u64() as u32;
        let id2 = state.surface_node_id(k2);
        assert_ne!(id1, id2);
    }
}
