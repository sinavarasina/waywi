//! Pure value types and D-Bus wire conversions for `org.freedesktop.PolicyKit1`.

use std::collections::HashMap;

use bitflags::bitflags;
use zbus::zvariant::{OwnedValue, Value};

use crate::zvariant_helpers::{dict_i32, dict_str, dict_u32, dict_u64};

pub(crate) const POLKIT_DEST: &str = "org.freedesktop.PolicyKit1";
pub(crate) const POLKIT_AUTHORITY_PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
pub(crate) const POLKIT_AUTHORITY_IFACE: &str = "org.freedesktop.PolicyKit1.Authority";
pub(crate) const POLKIT_AGENT_IFACE: &str = "org.freedesktop.PolicyKit1.AuthenticationAgent";
pub(crate) const DEFAULT_POLKIT_AGENT_PATH: &str = "/org/waywi/PolicyKit1/AuthenticationAgent";

pub(crate) type RawIdentity = (String, HashMap<String, OwnedValue>);
pub(crate) type RawSubject = (String, HashMap<String, OwnedValue>);
pub(crate) type WireSubject<'a> = (&'a str, HashMap<&'a str, Value<'a>>);

bitflags! {
    /// Feature flags advertised by `org.freedesktop.PolicyKit1.Authority.BackendFeatures`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct PolkitAuthorityFeatures: u32 {
        /// Authority supports temporary authorizations obtained through authentication.
        const TEMPORARY_AUTHORIZATION = 1 << 0;
    }
}

bitflags! {
    /// Flags passed to `org.freedesktop.PolicyKit1.Authority.CheckAuthorization`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct PolkitCheckFlags: u32 {
        /// Allow invoking an interactive authentication agent when authorization requires it.
        const ALLOW_USER_INTERACTION = 1 << 0;
        /// Evaluate policy rules even when the subject runs as root (`uid == 0`).
        const ALWAYS_CHECK = 1 << 1;
    }
}

/// Implicit authorization policy level on a [`PolkitActionDescription`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PolkitImplicitAuthorization {
    #[default]
    Unknown,
    NotAuthorized,
    AuthenticationRequired,
    AdministratorAuthenticationRequired,
    AuthenticationRequiredRetained,
    AdministratorAuthenticationRequiredRetained,
    Authorized,
}

impl PolkitImplicitAuthorization {
    #[must_use]
    pub const fn from_wire(raw: u32) -> Self {
        match raw {
            0 => Self::NotAuthorized,
            1 => Self::AuthenticationRequired,
            2 => Self::AdministratorAuthenticationRequired,
            3 => Self::AuthenticationRequiredRetained,
            4 => Self::AdministratorAuthenticationRequiredRetained,
            5 => Self::Authorized,
            _ => Self::Unknown,
        }
    }
}

/// Polkit subject identifying a process, login session, or system D-Bus peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolkitSubject {
    UnixProcess {
        pid: u32,
        start_time: u64,
        uid: Option<i32>,
    },
    UnixSession {
        session_id: String,
    },
    SystemBusName {
        name: String,
    },
    Other {
        kind: String,
        details: HashMap<String, String>,
    },
}

impl PolkitSubject {
    /// Builds a `unix-process` subject for the current process (`/proc/self/stat` start time + UID).
    #[must_use]
    pub fn current_process() -> Self {
        let pid = std::process::id();
        let uid = rustix::process::getuid().as_raw() as i32;
        let start_time = read_process_start_time(pid).unwrap_or(0);
        Self::UnixProcess {
            pid,
            start_time,
            uid: Some(uid),
        }
    }

    /// Builds an explicit `unix-process` subject.
    #[must_use]
    pub const fn unix_process(pid: u32, start_time: u64, uid: Option<i32>) -> Self {
        Self::UnixProcess {
            pid,
            start_time,
            uid,
        }
    }

    /// Builds a `unix-session` subject for `session_id`.
    #[must_use]
    pub fn unix_session(session_id: impl Into<String>) -> Self {
        Self::UnixSession {
            session_id: session_id.into(),
        }
    }

    /// Builds a `system-bus-name` subject for a unique D-Bus bus name (e.g. `":1.42"`).
    #[must_use]
    pub fn system_bus_name(name: impl Into<String>) -> Self {
        Self::SystemBusName { name: name.into() }
    }

    pub(crate) fn to_wire(&self) -> WireSubject<'_> {
        let mut details: HashMap<&str, Value<'_>> = HashMap::new();
        match self {
            Self::UnixProcess {
                pid,
                start_time,
                uid,
            } => {
                details.insert("pid", Value::from(*pid));
                details.insert("start-time", Value::from(*start_time));
                if let Some(u) = uid {
                    details.insert("uid", Value::from(*u));
                }
                ("unix-process", details)
            }
            Self::UnixSession { session_id } => {
                details.insert("session-id", Value::from(session_id.as_str()));
                ("unix-session", details)
            }
            Self::SystemBusName { name } => {
                details.insert("name", Value::from(name.as_str()));
                ("system-bus-name", details)
            }
            Self::Other { kind, details: map } => {
                for (k, v) in map {
                    details.insert(k.as_str(), Value::from(v.as_str()));
                }
                (kind.as_str(), details)
            }
        }
    }

    pub(crate) fn from_wire((kind, details): RawSubject) -> Self {
        match kind.as_str() {
            "unix-process" => Self::UnixProcess {
                pid: dict_u32(&details, "pid").unwrap_or(0),
                start_time: dict_u64(&details, "start-time").unwrap_or(0),
                uid: dict_i32(&details, "uid"),
            },
            "unix-session" => Self::UnixSession {
                session_id: dict_str(&details, "session-id").unwrap_or_default(),
            },
            "system-bus-name" => Self::SystemBusName {
                name: dict_str(&details, "name").unwrap_or_default(),
            },
            _ => {
                let mut out = HashMap::with_capacity(details.len());
                for (k, v) in details {
                    if let Ok(s) = String::try_from(v) {
                        out.insert(k, s);
                    }
                }
                Self::Other { kind, details: out }
            }
        }
    }
}

/// Classification of a [`PolkitIdentity`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PolkitIdentityKind {
    UnixUser,
    UnixGroup,
    UnixNetgroup,
    Other,
}

/// A Polkit identity selectable for authentication (`unix-user`, `unix-group`, or `unix-netgroup`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolkitIdentity {
    pub kind: String,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub user_name: Option<String>,
    pub group_name: Option<String>,
}

impl PolkitIdentity {
    /// Constructs a `unix-user` Polkit identity.
    #[must_use]
    pub fn unix_user(uid: u32, user_name: Option<String>) -> Self {
        Self {
            kind: "unix-user".to_owned(),
            uid: Some(uid),
            gid: None,
            user_name,
            group_name: None,
        }
    }

    /// Constructs a `unix-group` Polkit identity.
    #[must_use]
    pub fn unix_group(gid: u32, group_name: Option<String>) -> Self {
        Self {
            kind: "unix-group".to_owned(),
            uid: None,
            gid: Some(gid),
            user_name: None,
            group_name,
        }
    }

    /// Constructs a `unix-netgroup` Polkit identity.
    #[must_use]
    pub fn unix_netgroup(name: impl Into<String>) -> Self {
        Self {
            kind: "unix-netgroup".to_owned(),
            uid: None,
            gid: None,
            user_name: None,
            group_name: Some(name.into()),
        }
    }

    /// Classifies this identity kind.
    #[must_use]
    pub fn identity_kind(&self) -> PolkitIdentityKind {
        match self.kind.as_str() {
            "unix-user" => PolkitIdentityKind::UnixUser,
            "unix-group" => PolkitIdentityKind::UnixGroup,
            "unix-netgroup" => PolkitIdentityKind::UnixNetgroup,
            _ => PolkitIdentityKind::Other,
        }
    }

    /// Returns `true` if this identity represents a `unix-user`.
    #[must_use]
    pub fn is_unix_user(&self) -> bool {
        self.identity_kind() == PolkitIdentityKind::UnixUser
    }

    /// Best human-readable display name for UI identity selectors.
    #[must_use]
    pub fn display_name(&self) -> Option<&str> {
        self.user_name.as_deref().or(self.group_name.as_deref())
    }
}

/// Action policy metadata returned by `org.freedesktop.PolicyKit1.Authority.EnumerateActions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolkitActionDescription {
    pub action_id: String,
    pub description: String,
    pub message: String,
    pub vendor_name: String,
    pub vendor_url: String,
    pub icon_name: String,
    pub implicit_any: PolkitImplicitAuthorization,
    pub implicit_inactive: PolkitImplicitAuthorization,
    pub implicit_active: PolkitImplicitAuthorization,
    pub annotations: HashMap<String, String>,
}

/// Active temporary authorization returned by
/// `org.freedesktop.PolicyKit1.Authority.EnumerateTemporaryAuthorizations`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolkitTemporaryAuthorization {
    pub id: String,
    pub action_id: String,
    pub subject: PolkitSubject,
    /// Unix timestamp (seconds) when the temporary authorization was obtained.
    pub time_obtained: u64,
    /// Unix timestamp (seconds) when the temporary authorization expires.
    pub time_expires: u64,
}

/// Snapshot of `org.freedesktop.PolicyKit1.Authority` backend metadata and temporary
/// authorizations for the current session/process.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PolkitAuthoritySnapshot {
    pub backend_name: String,
    pub backend_version: String,
    pub backend_features: PolkitAuthorityFeatures,
    pub temporary_authorizations: Vec<PolkitTemporaryAuthorization>,
}

/// Incoming authentication challenge from `org.freedesktop.PolicyKit1.Authority`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolkitAuthRequest {
    pub cookie: String,
    pub action_id: String,
    pub message: String,
    pub icon_name: String,
    pub details: HashMap<String, String>,
    pub identities: Vec<PolkitIdentity>,
}

/// Configuration for registering an `org.freedesktop.PolicyKit1.AuthenticationAgent` via
/// `Dbus::polkit_agent_with`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PolkitAgentOptions {
    /// Explicit locale string (defaults to `$LANG` or `"en_US.UTF-8"`).
    pub locale: Option<String>,
    /// Explicit D-Bus object path (defaults to `/org/waywi/PolicyKit1/AuthenticationAgent`).
    pub object_path: Option<String>,
    /// When `true`, registers via `RegisterAuthenticationAgentWithOptions` with `fallback = true`
    /// so another primary session agent is not displaced.
    pub fallback: bool,
    /// Explicit registration subject (defaults to current login1 session, falling back to current
    /// `unix-process`).
    pub subject: Option<PolkitSubject>,
}

impl PolkitAgentOptions {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn locale(mut self, locale: impl Into<String>) -> Self {
        self.locale = Some(locale.into());
        self
    }

    #[must_use]
    pub fn object_path(mut self, path: impl Into<String>) -> Self {
        self.object_path = Some(path.into());
        self
    }

    #[must_use]
    pub const fn fallback(mut self, fallback: bool) -> Self {
        self.fallback = fallback;
        self
    }

    #[must_use]
    pub fn subject(mut self, subject: PolkitSubject) -> Self {
        self.subject = Some(subject);
        self
    }
}

/// Application reply to a pending [`PolkitAuthRequest`].
#[derive(Clone, PartialEq, Eq)]
pub enum PolkitAgentReply {
    /// Authenticate `user` with an initial `response` (password/PIN) via `polkit-agent-helper-1`.
    /// If PAM requests additional interactive prompts (e.g. 2FA/OTP), follow up with
    /// [`PolkitClient::submit_response`](super::PolkitClient::submit_response).
    Authenticate { user: String, response: String },
    /// Start an interactive `polkit-agent-helper-1` PAM conversation for `user` without an upfront
    /// password; reply to each [`PolkitAgentEvent::HelperPrompt`] via
    /// [`PolkitClient::submit_response`](super::PolkitClient::submit_response).
    StartSession { user: String },
    /// Authentication was already completed externally (completes the D-Bus call cleanly).
    Complete,
    /// User cancelled or dismissed the prompt (returns `org.freedesktop.PolicyKit1.Error.Cancelled`).
    Cancel,
}

impl std::fmt::Debug for PolkitAgentReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Authenticate { user, response: _ } => f
                .debug_struct("Authenticate")
                .field("user", user)
                .field("response", &"<redacted>")
                .finish(),
            Self::StartSession { user } => {
                f.debug_struct("StartSession").field("user", user).finish()
            }
            Self::Complete => f.write_str("Complete"),
            Self::Cancel => f.write_str("Cancel"),
        }
    }
}

/// Events emitted by `Dbus::polkit_agent` and
/// `Dbus::polkit_agent_with`.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolkitAgentEvent {
    Ready,
    BeginAuthentication(Box<PolkitAuthRequest>),
    CancelAuthentication {
        cookie: String,
    },
    HelperPrompt {
        cookie: String,
        prompt: String,
        echo: bool,
    },
    HelperInfo {
        cookie: String,
        message: String,
    },
    HelperError {
        cookie: String,
        message: String,
    },
    /// A `polkit-agent-helper-1` authentication attempt returned `FAILURE`, while the Polkit
    /// cookie remains active so the UI can prompt the user to retry or cancel.
    AttemptFailed {
        cookie: String,
    },
    Completed {
        cookie: String,
        authorized: bool,
    },
    Error(String),
}

/// Outcome of [`PolkitClient::check_authorization`](super::PolkitClient::check_authorization)
/// and [`PolkitClient::check_authorization_with`](super::PolkitClient::check_authorization_with),
/// delivered inside `DbusActionReply::PolkitAuth`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PolkitAuthResult {
    pub is_authorized: bool,
    pub is_challenge: bool,
    pub details: HashMap<String, String>,
}

impl PolkitAuthResult {
    /// Returns `true` when the user dismissed/cancelled the interactive authentication dialog
    /// (`polkit.dismissed == "true"`).
    #[must_use]
    pub fn is_dismissed(&self) -> bool {
        self.details
            .get("polkit.dismissed")
            .is_some_and(|v| v == "true")
    }

    /// Returns the temporary authorization ID if this check retained a temporary grant
    /// (`polkit.temporary_authorization_id`).
    #[must_use]
    pub fn temporary_authorization_id(&self) -> Option<&str> {
        self.details
            .get("polkit.temporary_authorization_id")
            .map(String::as_str)
    }

    /// Returns `true` when the authorization is backed by a retained temporary grant.
    #[must_use]
    pub fn is_temporary(&self) -> bool {
        self.temporary_authorization_id().is_some()
            || self
                .details
                .get("polkit.retains_authorization_after_challenge")
                .is_some_and(|v| v == "true")
    }
}

pub(crate) fn read_process_start_time(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_comm = stat.rsplit_once(')')?.1;
    // Field 22 (1-based) is starttime; after `)` field 3 is index 0 -> index 19.
    after_comm.split_whitespace().nth(19)?.parse::<u64>().ok()
}

/// Parses an `org.freedesktop.login1.User.Display` `(so)` D-Bus property value into
/// `(session_id, session_object_path)`.
pub(crate) fn parse_login1_user_display(val: &OwnedValue) -> Option<(String, String)> {
    let Value::Structure(structure) = crate::zvariant_helpers::unwrap_value(val) else {
        return None;
    };
    let fields = structure.fields();
    if fields.len() < 2 {
        return None;
    }
    let Value::Str(sid) = crate::zvariant_helpers::unwrap_value(&fields[0]) else {
        return None;
    };
    let path = match crate::zvariant_helpers::unwrap_value(&fields[1]) {
        Value::ObjectPath(p) => p.as_str(),
        Value::Str(p) => p.as_str(),
        _ => return None,
    };
    let sid = sid.trim();
    let path = path.trim();
    if sid.is_empty() || path.is_empty() || path == "/" {
        return None;
    }
    Some((sid.to_owned(), path.to_owned()))
}

/// Resolves the calling user's primary graphical display `(session_id, session_object_path)` via
/// `org.freedesktop.login1.Manager.GetUser(uid)` -> `User.Display`.
///
/// Works even when the caller runs inside a `systemd --user` service outside the login session
/// cgroup where `GetSessionByPID` fails.
pub(crate) async fn resolve_user_display_session(
    conn: &zbus::Connection,
) -> Option<(String, String)> {
    let uid = rustix::process::getuid().as_raw();
    let user_reply = conn
        .call_method(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1",
            Some("org.freedesktop.login1.Manager"),
            "GetUser",
            &(uid,),
        )
        .await
        .ok()?;
    let user_path: zbus::zvariant::OwnedObjectPath = user_reply.body().deserialize().ok()?;
    let disp_reply = conn
        .call_method(
            Some("org.freedesktop.login1"),
            user_path.as_str(),
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &("org.freedesktop.login1.User", "Display"),
        )
        .await
        .ok()?;
    let val: OwnedValue = disp_reply.body().deserialize().ok()?;
    parse_login1_user_display(&val)
}

pub(crate) async fn resolve_current_session_id(conn: &zbus::Connection) -> Option<String> {
    if let Ok(sid) = std::env::var("XDG_SESSION_ID")
        && !sid.trim().is_empty()
    {
        return Some(sid);
    }
    if let Ok(reply) = conn
        .call_method(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1",
            Some("org.freedesktop.login1.Manager"),
            "GetSessionByPID",
            &(std::process::id(),),
        )
        .await
        && let Ok(path) = reply
            .body()
            .deserialize::<zbus::zvariant::OwnedObjectPath>()
        && let Ok(id_reply) = conn
            .call_method(
                Some("org.freedesktop.login1"),
                path.as_str(),
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &("org.freedesktop.login1.Session", "Id"),
            )
            .await
        && let Ok(val) = id_reply.body().deserialize::<OwnedValue>()
        && let Value::Str(s) = crate::zvariant_helpers::unwrap_value(&val)
        && !s.is_empty()
    {
        return Some(s.to_string());
    }
    resolve_user_display_session(conn).await.map(|(sid, _)| sid)
}

/// Resolves the default subject for authority/agent operations: current login1 `unix-session`
/// when available, falling back to `unix-process`.
pub(crate) async fn resolve_default_subject(conn: &zbus::Connection) -> PolkitSubject {
    if let Some(sid) = resolve_current_session_id(conn).await {
        PolkitSubject::UnixSession { session_id: sid }
    } else {
        PolkitSubject::current_process()
    }
}

pub(crate) fn parse_polkit_identities(raw: &[RawIdentity]) -> Vec<PolkitIdentity> {
    let need_passwd = raw.iter().any(|(k, _)| k == "unix-user");
    let need_group = raw.iter().any(|(k, _)| k == "unix-group");
    let passwd_map = if need_passwd {
        load_id_name_table("/etc/passwd")
    } else {
        HashMap::new()
    };
    let group_map = if need_group {
        load_id_name_table("/etc/group")
    } else {
        HashMap::new()
    };

    raw.iter()
        .map(|(kind, details)| match kind.as_str() {
            "unix-user" => {
                let uid = dict_u32(details, "uid");
                let user_name = uid.and_then(|u| passwd_map.get(&u).cloned());
                PolkitIdentity {
                    kind: kind.clone(),
                    uid,
                    gid: None,
                    user_name,
                    group_name: None,
                }
            }
            "unix-group" => {
                let gid = dict_u32(details, "gid");
                let group_name = gid.and_then(|g| group_map.get(&g).cloned());
                PolkitIdentity {
                    kind: kind.clone(),
                    uid: None,
                    gid,
                    user_name: None,
                    group_name,
                }
            }
            "unix-netgroup" => PolkitIdentity {
                kind: kind.clone(),
                uid: None,
                gid: None,
                user_name: None,
                group_name: dict_str(details, "name"),
            },
            _ => {
                let uid = dict_u32(details, "uid");
                let gid = dict_u32(details, "gid");
                PolkitIdentity {
                    kind: kind.clone(),
                    uid,
                    gid,
                    user_name: dict_str(details, "name"),
                    group_name: None,
                }
            }
        })
        .collect()
}

fn load_id_name_table(path: &str) -> HashMap<u32, String> {
    let Ok(content) = std::fs::read_to_string(path) else {
        return HashMap::new();
    };
    let mut map = HashMap::new();
    for line in content.lines() {
        let mut parts = line.split(':');
        let Some(name) = parts.next() else {
            continue;
        };
        let Some(_pw) = parts.next() else {
            continue;
        };
        let Some(id_str) = parts.next() else {
            continue;
        };
        if let Ok(id) = id_str.parse::<u32>() {
            map.entry(id).or_insert_with(|| name.to_owned());
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unix_user_group_and_netgroup_identities() {
        let mut user_d = HashMap::new();
        user_d.insert("uid".into(), OwnedValue::from(0u32));
        let mut group_d = HashMap::new();
        group_d.insert("gid".into(), OwnedValue::from(0u32));
        let mut net_d = HashMap::new();
        net_d.insert(
            "name".into(),
            OwnedValue::try_from(Value::from("wheel")).unwrap(),
        );
        let raw = vec![
            ("unix-user".to_owned(), user_d),
            ("unix-group".to_owned(), group_d),
            ("unix-netgroup".to_owned(), net_d),
        ];
        let parsed = parse_polkit_identities(&raw);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].identity_kind(), PolkitIdentityKind::UnixUser);
        assert_eq!(parsed[0].uid, Some(0));
        assert_eq!(parsed[0].display_name(), Some("root"));
        assert_eq!(parsed[1].identity_kind(), PolkitIdentityKind::UnixGroup);
        assert_eq!(parsed[1].gid, Some(0));
        assert_eq!(parsed[2].identity_kind(), PolkitIdentityKind::UnixNetgroup);
        assert_eq!(parsed[2].display_name(), Some("wheel"));
    }

    #[test]
    fn subject_wire_roundtrip_and_auth_result_helpers() {
        let subj = PolkitSubject::unix_session("42");
        let (kind, map) = subj.to_wire();
        assert_eq!(kind, "unix-session");
        let owned: HashMap<String, OwnedValue> = map
            .into_iter()
            .map(|(k, v)| (k.to_owned(), OwnedValue::try_from(v).unwrap()))
            .collect();
        assert_eq!(PolkitSubject::from_wire((kind.to_owned(), owned)), subj);

        let mut details = HashMap::new();
        details.insert("polkit.dismissed".into(), "true".into());
        details.insert(
            "polkit.temporary_authorization_id".into(),
            "tmpauth1".into(),
        );
        let res = PolkitAuthResult {
            is_authorized: false,
            is_challenge: false,
            details,
        };
        assert!(res.is_dismissed());
        assert!(res.is_temporary());
        assert_eq!(res.temporary_authorization_id(), Some("tmpauth1"));
    }

    #[test]
    fn polkit_agent_reply_redacts_response_in_debug_and_parses_user_display() {
        let reply = PolkitAgentReply::Authenticate {
            user: "alice".into(),
            response: "top-secret-password".into(),
        };
        let dbg = format!("{reply:?}");
        assert!(dbg.contains("alice"));
        assert!(dbg.contains("<redacted>"));
        assert!(!dbg.contains("top-secret-password"));

        let path =
            zbus::zvariant::ObjectPath::try_from("/org/freedesktop/login1/session/_32").unwrap();
        let display_struct: zbus::zvariant::Structure<'_> = ("2", path).into();
        let val = OwnedValue::try_from(Value::Structure(display_struct)).unwrap();
        assert_eq!(
            parse_login1_user_display(&val),
            Some(("2".into(), "/org/freedesktop/login1/session/_32".into()))
        );

        let empty_path = zbus::zvariant::ObjectPath::try_from("/").unwrap();
        let empty_struct: zbus::zvariant::Structure<'_> = ("", empty_path).into();
        let empty_val = OwnedValue::try_from(Value::Structure(empty_struct)).unwrap();
        assert_eq!(parse_login1_user_display(&empty_val), None);
    }
}
