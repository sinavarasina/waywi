use std::collections::HashMap;

use zbus::zvariant::{OwnedValue, Value};

use crate::arena::FrameSharedFn;
use crate::error::{Result, WaywiError};
use crate::subscription::{Subscription, SubscriptionSpec};

use super::super::client::{DbusSharedBus, owned_value_to_dbus};
use super::super::types::{Dbus, DbusBus, DbusValue};
use super::super::worker::ServiceWatchWorker;
use super::super::zvariant_helpers::unwrap_value;
use super::types::{
    PortalAccentColor, PortalColorScheme, PortalContrast, PortalReducedMotion,
    PortalSettingsSnapshot,
};
use super::{APPEARANCE_NAMESPACE, PORTAL_DEST, PORTAL_PATH, PORTAL_SETTINGS_IFACE, PortalClient};

impl Dbus {
    /// Subscribes to `org.freedesktop.portal.Settings` (`org.freedesktop.appearance`) changes on
    /// the session bus, emitting an initial snapshot followed by zero-polling signal updates.
    pub fn portal_settings<M: 'static>(
        map: impl Fn(PortalSettingsSnapshot) -> M + 'static,
    ) -> Subscription<M> {
        Subscription {
            spec: SubscriptionSpec::DbusPortalSettings {
                map: FrameSharedFn::new(map),
            },
        }
    }
}

impl PortalClient<'_> {
    /// Returns the latest cached `org.freedesktop.portal.Settings` appearance snapshot observed by
    /// an active [`Dbus::portal_settings`] subscription, or `None` if unsubscribed.
    #[must_use]
    pub fn cached_snapshot(&self) -> Option<PortalSettingsSnapshot> {
        self.0.cache.portal_settings.read().ok().and_then(|g| *g)
    }

    /// Reads the current `org.freedesktop.appearance` snapshot (`color-scheme`, `contrast`,
    /// `accent-color`) synchronously from `org.freedesktop.portal.Settings`.
    pub fn settings_blocking(&self) -> Result<PortalSettingsSnapshot> {
        let conn = self.0.async_connection(DbusBus::Session)?;
        self.0
            .block_on_fast("portal.Settings.ReadAll", read_portal_settings(&conn))
    }

    /// Reads an arbitrary setting `(namespace, key)` synchronously from
    /// `org.freedesktop.portal.Settings` using `ReadOne` (portal v2), falling back to deprecated
    /// `Read` (portal v1) automatically.
    pub fn read_setting_blocking(&self, namespace: &str, key: &str) -> Result<DbusValue> {
        let conn = self.0.async_connection(DbusBus::Session)?;
        let namespace = namespace.to_owned();
        let key = key.to_owned();
        self.0.block_on_fast("portal.Settings.Read", async move {
            let raw_val: OwnedValue = match conn
                .call_method(
                    Some(PORTAL_DEST),
                    PORTAL_PATH,
                    Some(PORTAL_SETTINGS_IFACE),
                    "ReadOne",
                    &(namespace.as_str(), key.as_str()),
                )
                .await
            {
                Ok(reply) => reply
                    .body()
                    .deserialize()
                    .map_err(|e| WaywiError::DbusError(e.to_string()))?,
                Err(_) => {
                    let reply = conn
                        .call_method(
                            Some(PORTAL_DEST),
                            PORTAL_PATH,
                            Some(PORTAL_SETTINGS_IFACE),
                            "Read",
                            &(namespace.as_str(), key.as_str()),
                        )
                        .await
                        .map_err(|e| {
                            WaywiError::DbusError(format!(
                                "portal Settings.Read({namespace}, {key}) failed: {e}"
                            ))
                        })?;
                    reply
                        .body()
                        .deserialize()
                        .map_err(|e| WaywiError::DbusError(e.to_string()))?
                }
            };
            let mut val = owned_value_to_dbus(&raw_val);
            while let DbusValue::Variant(inner) = val {
                val = *inner;
            }
            Ok(val)
        })
    }
}

async fn read_portal_settings(conn: &zbus::Connection) -> Result<PortalSettingsSnapshot> {
    let reply = conn
        .call_method(
            Some(PORTAL_DEST),
            PORTAL_PATH,
            Some(PORTAL_SETTINGS_IFACE),
            "ReadAll",
            &(&[APPEARANCE_NAMESPACE][..],),
        )
        .await
        .map_err(|e| WaywiError::DbusError(format!("portal Settings.ReadAll failed: {e}")))?;
    let all: HashMap<String, HashMap<String, OwnedValue>> = reply
        .body()
        .deserialize()
        .map_err(|e| WaywiError::DbusError(e.to_string()))?;
    Ok(parse_appearance_map(all.get(APPEARANCE_NAMESPACE)))
}

pub(crate) fn spawn_portal_settings_worker(
    sender: calloop::channel::Sender<PortalSettingsSnapshot>,
    shared: DbusSharedBus,
) -> ServiceWatchWorker {
    ServiceWatchWorker::spawn(
        DbusBus::Session,
        "waywi-dbus-portal-settings",
        Some(PORTAL_DEST),
        Some(PORTAL_SETTINGS_IFACE),
        sender,
        shared,
        |conn| async move { read_portal_settings(&conn).await.ok() },
    )
}

pub(super) fn value_as_u32(val: &Value<'_>) -> Option<u32> {
    match unwrap_value(val) {
        Value::U32(v) => Some(*v),
        Value::I32(v) => u32::try_from(*v).ok(),
        Value::U64(v) => u32::try_from(*v).ok(),
        Value::U16(v) => Some(u32::from(*v)),
        Value::U8(v) => Some(u32::from(*v)),
        _ => None,
    }
}

pub(super) fn value_as_accent_color(val: &Value<'_>) -> Option<PortalAccentColor> {
    let Value::Structure(st) = unwrap_value(val) else {
        return None;
    };
    let fields = st.fields();
    if fields.len() != 3 {
        return None;
    }
    let as_f64 = |v: &Value<'_>| match unwrap_value(v) {
        Value::F64(f) => Some(*f),
        _ => None,
    };
    PortalAccentColor::from_rgb_f64(
        as_f64(&fields[0])?,
        as_f64(&fields[1])?,
        as_f64(&fields[2])?,
    )
}

/// Parses an `org.freedesktop.appearance` dictionary from `Settings.ReadAll`.
pub(crate) fn parse_appearance_map(
    map: Option<&HashMap<String, OwnedValue>>,
) -> PortalSettingsSnapshot {
    let Some(map) = map else {
        return PortalSettingsSnapshot::default();
    };
    let color_scheme = map
        .get("color-scheme")
        .and_then(|v| value_as_u32(v))
        .map(PortalColorScheme::from_portal_u32)
        .unwrap_or_default();
    let contrast = map
        .get("contrast")
        .and_then(|v| value_as_u32(v))
        .map(PortalContrast::from_portal_u32)
        .unwrap_or_default();
    let accent_color = map
        .get("accent-color")
        .and_then(|v| value_as_accent_color(v));
    let reduced_motion = map
        .get("reduced-motion")
        .and_then(|v| value_as_u32(v))
        .map(PortalReducedMotion::from_portal_u32)
        .unwrap_or_default();
    PortalSettingsSnapshot {
        color_scheme,
        contrast,
        accent_color,
        reduced_motion,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::animation::MotionPreference;
    use crate::render::Color;

    #[test]
    fn parses_appearance_color_scheme_contrast_accent_and_reduced_motion() {
        let mut map: HashMap<String, OwnedValue> = HashMap::new();
        map.insert("color-scheme".to_owned(), OwnedValue::from(1u32));
        map.insert("contrast".to_owned(), OwnedValue::from(1u32));
        map.insert("reduced-motion".to_owned(), OwnedValue::from(1u32));
        let accent_struct = zbus::zvariant::StructureBuilder::new()
            .add_field(0.25f64)
            .add_field(0.5f64)
            .add_field(1.0f64)
            .build()
            .unwrap();
        map.insert(
            "accent-color".to_owned(),
            OwnedValue::try_from(Value::from(accent_struct)).unwrap(),
        );

        let snap = parse_appearance_map(Some(&map));
        assert_eq!(snap.color_scheme, PortalColorScheme::PreferDark);
        assert_eq!(snap.contrast, PortalContrast::High);
        assert_eq!(snap.reduced_motion, PortalReducedMotion::Reduced);
        assert_eq!(
            snap.reduced_motion.to_motion_preference(),
            MotionPreference::Reduced
        );
        let accent = snap.accent_color.expect("valid accent color");
        assert_eq!(
            accent,
            PortalAccentColor {
                r: 0.25,
                g: 0.5,
                b: 1.0
            }
        );
        assert_eq!(accent.to_color(), Color::rgb(64, 128, 255));
    }

    #[test]
    fn rejects_out_of_range_accent_color_and_unknown_enums_fallback_cleanly() {
        let mut map: HashMap<String, OwnedValue> = HashMap::new();
        map.insert("color-scheme".to_owned(), OwnedValue::from(99u32));
        map.insert("contrast".to_owned(), OwnedValue::from(42u32));
        map.insert("reduced-motion".to_owned(), OwnedValue::from(7u32));
        let bad_accent = zbus::zvariant::StructureBuilder::new()
            .add_field(-0.1f64)
            .add_field(0.5f64)
            .add_field(1.2f64)
            .build()
            .unwrap();
        map.insert(
            "accent-color".to_owned(),
            OwnedValue::try_from(Value::from(bad_accent)).unwrap(),
        );

        let snap = parse_appearance_map(Some(&map));
        assert_eq!(snap.color_scheme, PortalColorScheme::NoPreference);
        assert_eq!(snap.contrast, PortalContrast::Normal);
        assert_eq!(snap.reduced_motion, PortalReducedMotion::NoPreference);
        assert_eq!(
            snap.reduced_motion.to_motion_preference(),
            MotionPreference::Full
        );
        assert_eq!(snap.accent_color, None);
    }
}
