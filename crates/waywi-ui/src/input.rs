//! Input events, focus management, hit-testing, accessibility metadata, and headless
//! interaction controllers (`TextInputState`, `ScrollState`, `SliderState`, `ListSelectionState`,
//! `VirtualListState`).

pub mod a11y;
pub mod cursor;
pub mod dnd;
pub mod events;
pub mod focus;
pub mod hit_test;
pub mod ime;
pub mod keyboard_layout;
pub mod keys;
pub mod list_selection;
pub mod props;
pub mod scroll;
pub mod slider;
pub mod tablet;
pub mod text_input;
pub mod virtual_list;

pub use self::a11y::{AccessibleProps, AccessibleRole};
pub use self::cursor::{CursorShape, PointerConstraintMode, RelativePointerEvent, VirtualKeyState};
pub use self::dnd::{DndAction, DndEvent};
pub use self::events::{
    EventHandlers, GestureEvent, GestureKind, GesturePhase, MouseButton, PointerEvent, ScrollEvent,
    ScrollSource, TouchEvent, TouchPhase,
};
pub use self::focus::{FocusEvent, FocusState};
pub use self::hit_test::{
    HitTestNode, hit_test, hit_test_cursor, hit_test_focusable, hit_test_gesture,
    hit_test_pointer_and_cursor, hit_test_scroll, hit_test_tablet, hit_test_touch, hit_test_where,
};
pub use self::ime::{
    ImeConfig, ImeContentHint, ImeContentPurpose, ImeEvent, ImePreedit, ImeSurroundingText,
    MAX_SURROUNDING_BYTES,
};
pub use self::keyboard_layout::{KeyboardLayoutInfo, short_label_from_name};
pub use self::keys::{ElementKey, IntoElementKey, Key, KeyChord, KeyEvent, Modifiers, NodeId};
pub use self::list_selection::ListSelectionState;
pub use self::props::{
    ColdProps, CommonProps, ElementProps, ElementTransitions, LayoutProps, PaintProps,
    SealedElement,
};
pub use self::scroll::ScrollState;
pub use self::slider::SliderState;
pub use self::tablet::{
    TabletEvent, TabletId, TabletPadAxisSource, TabletPadEvent, TabletPadEventKind, TabletPadId,
    TabletToolAxes, TabletToolEvent, TabletToolEventKind, TabletToolId, TabletToolType,
};
pub use self::text_input::{
    TextInputOutcome, TextInputState, snap_char_boundary, snap_char_boundary_up,
};
pub use self::virtual_list::VirtualListState;
