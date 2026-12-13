use std::any::TypeId;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use crate::arena::FrameSharedFn;
use crate::subscription::{Subscription, SubscriptionKey, SubscriptionSpec};

/// Target D-Bus bus selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DbusBus {
    #[default]
    Session,
    System,
}

/// Typed D-Bus value wrapper avoiding raw stringly-typed APIs where stable.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub enum DbusValue {
    String(String),
    ObjectPath(String),
    Bool(bool),
    I32(i32),
    U32(u32),
    I64(i64),
    U64(u64),
    F64(f64),
    Array(Vec<DbusValue>),
    Dict(HashMap<String, DbusValue>),
    /// D-Bus structure/tuple (`(...)`), e.g. `(sv)` when paired with [`DbusValue::Variant`].
    Struct(Vec<DbusValue>),
    /// Explicit D-Bus variant container (`v`), required for signatures such as `(sv)` / `a(sv)`.
    Variant(Box<DbusValue>),
}

impl DbusValue {
    /// Wraps `value` in an explicit [`DbusValue::Variant`] (`v`).
    #[must_use]
    pub fn variant(value: Self) -> Self {
        Self::Variant(Box::new(value))
    }

    /// Unwraps any nested [`DbusValue::Variant`] layers to inspect the underlying concrete value.
    #[must_use]
    pub fn unwrap_variant(&self) -> &Self {
        let mut cur = self;
        while let Self::Variant(inner) = cur {
            cur = inner;
        }
        cur
    }

    /// Returns the inner value when this value is [`DbusValue::Variant`].
    #[must_use]
    pub fn as_variant(&self) -> Option<&Self> {
        match self {
            Self::Variant(inner) => Some(inner),
            _ => None,
        }
    }

    /// Returns field slice when this value (or its inner variant) is [`DbusValue::Struct`].
    #[must_use]
    pub fn as_struct(&self) -> Option<&[Self]> {
        match self.unwrap_variant() {
            Self::Struct(fields) => Some(fields.as_slice()),
            _ => None,
        }
    }

    /// Returns string content for `String` and `ObjectPath` values.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self.unwrap_variant() {
            Self::String(s) | Self::ObjectPath(s) => Some(s.as_str()),
            _ => None,
        }
    }

    /// Returns the D-Bus object path string when this value is [`DbusValue::ObjectPath`].
    #[must_use]
    pub fn as_object_path(&self) -> Option<&str> {
        match self.unwrap_variant() {
            Self::ObjectPath(p) => Some(p.as_str()),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        match self.unwrap_variant() {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_i32(&self) -> Option<i32> {
        match self.unwrap_variant() {
            Self::I32(v) => Some(*v),
            Self::I64(v) => i32::try_from(*v).ok(),
            Self::U32(v) => i32::try_from(*v).ok(),
            Self::U64(v) => i32::try_from(*v).ok(),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_u32(&self) -> Option<u32> {
        match self.unwrap_variant() {
            Self::U32(v) => Some(*v),
            Self::U64(v) => u32::try_from(*v).ok(),
            Self::I32(v) => u32::try_from(*v).ok(),
            Self::I64(v) => u32::try_from(*v).ok(),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_i64(&self) -> Option<i64> {
        match self.unwrap_variant() {
            Self::I64(v) => Some(*v),
            Self::I32(v) => Some(i64::from(*v)),
            Self::U32(v) => Some(i64::from(*v)),
            Self::U64(v) => i64::try_from(*v).ok(),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_u64(&self) -> Option<u64> {
        match self.unwrap_variant() {
            Self::U64(v) => Some(*v),
            Self::U32(v) => Some(u64::from(*v)),
            Self::I32(v) if *v >= 0 => Some(*v as u64),
            Self::I64(v) if *v >= 0 => Some(*v as u64),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_f64(&self) -> Option<f64> {
        match self.unwrap_variant() {
            Self::F64(v) => Some(*v),
            Self::I32(v) => Some(f64::from(*v)),
            Self::U32(v) => Some(f64::from(*v)),
            Self::I64(v) => Some(*v as f64),
            Self::U64(v) => Some(*v as f64),
            _ => None,
        }
    }
}

/// Server-side D-Bus match filter for [`Dbus::subscribe_signal_filtered`].
///
/// Every configured field translates directly into a `zbus::MatchRule` clause evaluated by the
/// D-Bus broker so non-matching traffic never wakes the client thread.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DbusSignalFilter {
    pub bus: DbusBus,
    pub sender: Option<String>,
    pub interface: Option<String>,
    pub member: Option<String>,
    pub path: Option<String>,
    pub path_namespace: Option<String>,
    pub arg0: Option<String>,
}

impl DbusSignalFilter {
    /// Creates an empty signal filter targeting `bus`.
    #[must_use]
    pub const fn new(bus: DbusBus) -> Self {
        Self {
            bus,
            sender: None,
            interface: None,
            member: None,
            path: None,
            path_namespace: None,
            arg0: None,
        }
    }

    /// Matches only signals emitted by `sender` (well-known or unique bus name).
    #[must_use]
    pub fn sender(mut self, sender: impl Into<String>) -> Self {
        self.sender = Some(sender.into());
        self
    }

    /// Matches only signals on `interface`.
    #[must_use]
    pub fn interface(mut self, interface: impl Into<String>) -> Self {
        self.interface = Some(interface.into());
        self
    }

    /// Matches only signals with member name `member`.
    #[must_use]
    pub fn member(mut self, member: impl Into<String>) -> Self {
        self.member = Some(member.into());
        self
    }

    /// Matches only signals emitted from exact object path `path`.
    #[must_use]
    pub fn path(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }

    /// Matches signals emitted from any object path beneath `path_namespace`.
    #[must_use]
    pub fn path_namespace(mut self, path_namespace: impl Into<String>) -> Self {
        self.path_namespace = Some(path_namespace.into());
        self
    }

    /// Matches only signals whose first string argument (`arg0`) equals `arg0`.
    #[must_use]
    pub fn arg0(mut self, arg0: impl Into<String>) -> Self {
        self.arg0 = Some(arg0.into());
        self
    }
}

/// Signal payload emitted by a [`Dbus::subscribe_signal`] or [`Dbus::subscribe_signal_filtered`]
/// subscription.
#[derive(Debug, Clone, PartialEq)]
pub struct DbusSignalEvent {
    pub sender: Option<String>,
    pub path: Option<String>,
    pub interface: String,
    pub member: String,
    pub args: Vec<DbusValue>,
}

/// Bus-name lifecycle event emitted by [`Dbus::watch_name`] (`org.freedesktop.DBus.NameOwnerChanged`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbusNameOwnerEvent {
    pub name: String,
    pub old_owner: Option<String>,
    pub new_owner: Option<String>,
}

impl DbusNameOwnerEvent {
    /// Returns `true` when `name` is currently owned by an active D-Bus connection.
    #[must_use]
    pub fn is_present(&self) -> bool {
        self.new_owner.as_deref().is_some_and(|s| !s.is_empty())
    }
}

/// Property snapshot/delta event emitted by [`Dbus::watch_properties`]
/// (`org.freedesktop.DBus.Properties.PropertiesChanged`).
#[derive(Debug, Clone, PartialEq)]
pub struct DbusPropertiesEvent {
    pub destination: String,
    pub path: String,
    pub interface: String,
    pub changed: HashMap<String, DbusValue>,
    pub invalidated: Vec<String>,
}

/// D-Bus subscription builder namespace.
pub struct Dbus;

impl Dbus {
    /// Subscribes to a D-Bus signal on the session or system bus.
    pub fn subscribe_signal<M: 'static>(
        bus: DbusBus,
        interface: impl Into<String>,
        member: impl Into<String>,
        path: Option<String>,
        map: impl Fn(DbusSignalEvent) -> M + 'static,
    ) -> Subscription<M> {
        let mut filter = DbusSignalFilter::new(bus)
            .interface(interface)
            .member(member);
        if let Some(p) = path {
            filter = filter.path(p);
        }
        Self::subscribe_signal_filtered(filter, map)
    }

    /// Subscribes to D-Bus signals matching a server-side [`DbusSignalFilter`].
    pub fn subscribe_signal_filtered<M: 'static>(
        filter: DbusSignalFilter,
        map: impl Fn(DbusSignalEvent) -> M + 'static,
    ) -> Subscription<M> {
        let mut hasher = DefaultHasher::new();
        TypeId::of::<DbusSignalFilter>().hash(&mut hasher);
        filter.hash(&mut hasher);
        let key = SubscriptionKey(hasher.finish());
        Subscription {
            spec: SubscriptionSpec::DbusSignal(Box::new(
                crate::subscription::spec::DbusSignalSpec {
                    key,
                    filter,
                    map: FrameSharedFn::new(map),
                },
            )),
        }
    }

    /// Watches a well-known D-Bus service name via `org.freedesktop.DBus.NameOwnerChanged`.
    ///
    /// Emits an initial [`DbusNameOwnerEvent`] reflecting the current owner (or `new_owner: None`
    /// if absent), followed by server-filtered owner transitions.
    pub fn watch_name<M: 'static>(
        bus: DbusBus,
        well_known_name: impl Into<String>,
        map: impl Fn(DbusNameOwnerEvent) -> M + 'static,
    ) -> Subscription<M> {
        let name = well_known_name.into();
        let mut hasher = DefaultHasher::new();
        TypeId::of::<DbusNameOwnerEvent>().hash(&mut hasher);
        bus.hash(&mut hasher);
        name.hash(&mut hasher);
        let key = SubscriptionKey(hasher.finish());
        Subscription {
            spec: SubscriptionSpec::DbusWatchName(Box::new(
                crate::subscription::spec::DbusWatchNameSpec {
                    key,
                    bus,
                    name,
                    map: FrameSharedFn::new(map),
                },
            )),
        }
    }

    /// Watches `org.freedesktop.DBus.Properties.PropertiesChanged` for `(destination, path, interface)`.
    ///
    /// Emits an initial snapshot fetched via `Properties.GetAll` when the target is active,
    /// followed by coalesced property change deltas.
    pub fn watch_properties<M: 'static>(
        bus: DbusBus,
        destination: impl Into<String>,
        path: impl Into<String>,
        interface: impl Into<String>,
        map: impl Fn(DbusPropertiesEvent) -> M + 'static,
    ) -> Subscription<M> {
        let destination = destination.into();
        let path = path.into();
        let interface = interface.into();
        let mut hasher = DefaultHasher::new();
        TypeId::of::<DbusPropertiesEvent>().hash(&mut hasher);
        bus.hash(&mut hasher);
        destination.hash(&mut hasher);
        path.hash(&mut hasher);
        interface.hash(&mut hasher);
        let key = SubscriptionKey(hasher.finish());
        Subscription {
            spec: SubscriptionSpec::DbusWatchProperties(Box::new(
                crate::subscription::spec::DbusWatchPropertiesSpec {
                    key,
                    bus,
                    destination,
                    path,
                    interface,
                    map: FrameSharedFn::new(map),
                },
            )),
        }
    }
}
