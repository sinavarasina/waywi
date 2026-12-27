//! Neutral Linux-PAM domain types, validation helpers, and service discovery.

use std::path::Path;

use waywi_core::error::{Error as WaywiError, Result};

const MAX_SERVICE_NAME_BYTES: usize = 255;
const MAX_USERNAME_BYTES: usize = 255;
const MAX_ITEM_BYTES: usize = 255;

/// Standard PAM service configuration directories searched by [`pam_service_exists`].
pub(crate) const DEFAULT_PAM_DIRS: &[&str] = &["/etc/pam.d", "/usr/lib/pam.d"];

/// Typed outcome code mapped from Linux-PAM return statuses.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PamStatus {
    /// Authentication or validation succeeded (`PAM_SUCCESS`).
    Success,
    /// Supplied credentials were rejected (`PAM_AUTH_ERR`).
    AuthError,
    /// Maximum authentication attempts exceeded (`PAM_MAXTRIES`).
    MaxTries,
    /// Target user is unknown to the PAM stack (`PAM_USER_UNKNOWN`).
    UserUnknown,
    /// User account has expired (`PAM_ACCT_EXPIRED`).
    AccountExpired,
    /// User authentication token has expired and must be updated (`PAM_NEW_AUTHTOK_REQD`).
    NewAuthTokRequired,
    /// Caller lacks sufficient credentials to query authentication data (`PAM_CRED_INSUFFICIENT`).
    CredInsufficient,
    /// Underlying authentication backend cannot retrieve information (`PAM_AUTHINFO_UNAVAIL`).
    AuthInfoUnavailable,
    /// Permission denied by PAM policy (`PAM_PERM_DENIED`).
    PermissionDenied,
    /// Conversation callback failed or was cancelled (`PAM_CONV_ERR`).
    ConversationError,
    /// Critical PAM module abort (`PAM_ABORT`).
    Abort,
    /// Unmapped numeric Linux-PAM return code.
    Other(i32),
}

impl PamStatus {
    /// Maps a raw Linux-PAM return code into a [`PamStatus`].
    #[must_use]
    pub const fn from_raw(code: i32) -> Self {
        match code {
            0 => Self::Success,
            6 => Self::PermissionDenied,
            7 => Self::AuthError,
            8 => Self::CredInsufficient,
            9 => Self::AuthInfoUnavailable,
            10 => Self::UserUnknown,
            11 => Self::MaxTries,
            12 => Self::NewAuthTokRequired,
            13 => Self::AccountExpired,
            19 => Self::ConversationError,
            26 => Self::Abort,
            other => Self::Other(other),
        }
    }

    /// Returns `true` when this status represents `PAM_SUCCESS`.
    #[must_use]
    pub const fn is_success(self) -> bool {
        matches!(self, Self::Success)
    }
}

/// Configuration for a Linux-PAM authentication transaction.
///
/// The caller must supply the PAM `service` name explicitly (matching an installed file in
/// `/etc/pam.d/<service>` or `/usr/lib/pam.d/<service>`). Use [`pam_service_exists`] to probe
/// available service configurations without guessing policy.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PamAuthOptions {
    /// PAM service name passed to `pam_start` (for example `"login"`, `"swaylock"`, or an
    /// application-specific `/etc/pam.d/<service>` name).
    pub service: String,
    /// Unix username to authenticate.
    pub username: String,
    /// Run `pam_acct_mgmt` after `pam_authenticate` to verify account validity (default: `true`).
    pub check_account: bool,
    /// Refresh session credentials via `pam_setcred(PAM_REFRESH_CRED)` after successful
    /// authentication (default: `true`; best-effort when unused by the PAM stack).
    pub refresh_credentials: bool,
    /// Pass `PAM_DISALLOW_NULL_AUTHTOK` to reject empty passwords (default: `false`).
    pub disallow_null_authtok: bool,
    /// Pass `PAM_SILENT` to suppress PAM module output where supported (default: `false`).
    pub silent: bool,
    /// Optional `PAM_TTY` item value (for example `"tty1"`).
    pub tty: Option<String>,
    /// Optional `PAM_XDISPLAY` item value (for example `":0"` or `"wayland-0"`).
    pub xdisplay: Option<String>,
}

impl PamAuthOptions {
    /// Creates authentication options for `service` and `username` with `check_account = true`
    /// and `refresh_credentials = true`.
    #[must_use]
    pub fn new(service: impl Into<String>, username: impl Into<String>) -> Self {
        Self {
            service: service.into(),
            username: username.into(),
            check_account: true,
            refresh_credentials: true,
            disallow_null_authtok: false,
            silent: false,
            tty: None,
            xdisplay: None,
        }
    }

    #[must_use]
    pub const fn check_account(mut self, enabled: bool) -> Self {
        self.check_account = enabled;
        self
    }

    #[must_use]
    pub const fn refresh_credentials(mut self, enabled: bool) -> Self {
        self.refresh_credentials = enabled;
        self
    }

    #[must_use]
    pub const fn disallow_null_authtok(mut self, disallow: bool) -> Self {
        self.disallow_null_authtok = disallow;
        self
    }

    #[must_use]
    pub const fn silent(mut self, silent: bool) -> Self {
        self.silent = silent;
        self
    }

    #[must_use]
    pub fn tty(mut self, tty: impl Into<String>) -> Self {
        self.tty = Some(tty.into());
        self
    }

    #[must_use]
    pub fn xdisplay(mut self, display: impl Into<String>) -> Self {
        self.xdisplay = Some(display.into());
        self
    }

    /// Validates that service, username, and optional PAM items contain no NUL bytes or path
    /// traversal characters.
    pub fn validate(&self) -> Result<()> {
        validate_service_name(&self.service)?;
        validate_username(&self.username)?;
        if let Some(ref tty) = self.tty {
            validate_pam_item("tty", tty)?;
        }
        if let Some(ref display) = self.xdisplay {
            validate_pam_item("xdisplay", display)?;
        }
        Ok(())
    }
}

/// Interactive conversation and completion events emitted during a PAM authentication session.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PamEvent {
    /// PAM requested user input (`echo = false` for passwords/PINs, `echo = true` for visible
    /// prompts such as usernames or OTP codes). Reply via `PamClient::submit_response`.
    Prompt { message: String, echo: bool },
    /// Informational message emitted by a PAM module (`PAM_TEXT_INFO`).
    Info(String),
    /// Diagnostic error message emitted by a PAM module (`PAM_ERROR_MSG`).
    ErrorMsg(String),
    /// Authentication (and optional account check) succeeded.
    Authenticated,
    /// Authentication failed with a structured [`PamStatus`] and diagnostic message.
    Failed { status: PamStatus, message: String },
    /// The PAM conversation was cancelled before completion.
    Cancelled,
}

/// Terminal result returned by synchronous one-shot PAM authentication.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PamAuthOutcome {
    /// Authentication (and optional account check) succeeded.
    Authenticated,
    /// Authentication failed with a structured [`PamStatus`] and diagnostic message.
    Failed { status: PamStatus, message: String },
    /// Authentication was cancelled.
    Cancelled,
}

/// Validates a PAM service name against empty strings, NUL bytes, and path-traversal separators.
pub fn validate_service_name(service: &str) -> Result<()> {
    if service.is_empty() || service.trim().is_empty() {
        return Err(WaywiError::invalid_state(
            "PAM service name cannot be empty",
        ));
    }
    if service.len() > MAX_SERVICE_NAME_BYTES {
        return Err(WaywiError::invalid_state(
            "PAM service name exceeds 255-byte limit",
        ));
    }
    if service == "."
        || service == ".."
        || service
            .bytes()
            .any(|b| b == b'/' || b == b'\\' || b == 0 || b == b'\n' || b == b'\r')
    {
        return Err(WaywiError::invalid_state(
            "PAM service name contains forbidden path or control characters",
        ));
    }
    Ok(())
}

pub(crate) fn validate_username(username: &str) -> Result<()> {
    if username.is_empty() || username.trim().is_empty() {
        return Err(WaywiError::invalid_state("PAM username cannot be empty"));
    }
    if username.len() > MAX_USERNAME_BYTES {
        return Err(WaywiError::invalid_state(
            "PAM username exceeds 255-byte limit",
        ));
    }
    if username.bytes().any(|b| b == 0 || b == b'\n' || b == b'\r') {
        return Err(WaywiError::invalid_state(
            "PAM username contains forbidden control characters",
        ));
    }
    Ok(())
}

fn validate_pam_item(label: &str, value: &str) -> Result<()> {
    if value.len() > MAX_ITEM_BYTES {
        return Err(WaywiError::invalid_state(format!(
            "PAM {label} item exceeds {MAX_ITEM_BYTES}-byte limit"
        )));
    }
    if value.bytes().any(|b| b == 0 || b == b'\n' || b == b'\r') {
        return Err(WaywiError::invalid_state(format!(
            "PAM {label} item contains forbidden control characters"
        )));
    }
    Ok(())
}

/// Pure directory-injectable probe checking whether a PAM service configuration file exists in
/// any of `dirs`.
#[must_use]
pub fn pam_service_exists_in(service: &str, dirs: &[&Path]) -> bool {
    if validate_service_name(service).is_err() {
        return false;
    }
    dirs.iter().any(|dir| dir.join(service).is_file())
}

/// Checks whether a PAM configuration file for `service` exists in standard system PAM
/// directories (`/etc/pam.d` or `/usr/lib/pam.d`).
///
/// # Blocking
/// Performs up to two `stat(2)` filesystem checks.
#[must_use]
pub fn pam_service_exists(service: &str) -> bool {
    let dirs = [
        Path::new(DEFAULT_PAM_DIRS[0]),
        Path::new(DEFAULT_PAM_DIRS[1]),
    ];
    pam_service_exists_in(service, &dirs)
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<PamStatus>();
    assert_send_sync::<PamAuthOptions>();
    assert_send_sync::<PamEvent>();
    assert_send_sync::<PamAuthOutcome>();
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_pam_status_codes_and_validates_service_names() {
        assert_eq!(PamStatus::from_raw(0), PamStatus::Success);
        assert!(PamStatus::Success.is_success());
        assert_eq!(PamStatus::from_raw(7), PamStatus::AuthError);
        assert!(!PamStatus::AuthError.is_success());
        assert_eq!(PamStatus::from_raw(11), PamStatus::MaxTries);
        assert_eq!(PamStatus::from_raw(13), PamStatus::AccountExpired);
        assert_eq!(PamStatus::from_raw(19), PamStatus::ConversationError);
        assert_eq!(PamStatus::from_raw(99), PamStatus::Other(99));

        assert!(validate_service_name("login").is_ok());
        assert!(validate_service_name("system-auth").is_ok());
        assert!(validate_service_name("").is_err());
        assert!(validate_service_name("   ").is_err());
        assert!(validate_service_name("../etc/passwd").is_err());
        assert!(validate_service_name("foo/bar").is_err());
        assert!(validate_service_name("..").is_err());
        assert!(validate_service_name("bad\0name").is_err());
    }

    #[test]
    fn pam_service_exists_in_probes_injected_directories_safely() {
        let dir = std::env::temp_dir().join(format!("waywi-pam-dir-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let svc_file = dir.join("waywi-test-svc");
        std::fs::write(&svc_file, "auth required pam_deny.so\n").unwrap();

        assert!(pam_service_exists_in("waywi-test-svc", &[dir.as_path()]));
        assert!(!pam_service_exists_in("missing-svc", &[dir.as_path()]));
        assert!(!pam_service_exists_in(
            "../waywi-test-svc",
            &[dir.as_path()]
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
