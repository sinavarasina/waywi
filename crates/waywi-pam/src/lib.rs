//! Neutral Linux-PAM authentication primitives for native screen lockers and desktop tools.
//!
//! Loads `libpam.so.0` dynamically at runtime (`dlopen`) so applications compile without C PAM
//! development headers and degrade cleanly when `libpam.so.0` is absent.
//!
//! Callers choose the PAM service configuration explicitly (such as `"login"`, `"swaylock"`, or a
//! custom `/etc/pam.d/<service>` file) and handle all UI policy independently.

pub mod conversation;
mod ffi;
pub mod types;

use waywi_core::SecretString;
use waywi_core::error::Result;

pub use self::conversation::{PamAuthWorker, PamClient};
pub use self::types::{
    PamAuthOptions, PamAuthOutcome, PamEvent, PamStatus, pam_service_exists, pam_service_exists_in,
    validate_service_name,
};

/// Returns `true` if `libpam.so.0` is available and loadable at runtime on this host.
#[must_use]
pub fn is_pam_available() -> bool {
    ffi::is_libpam_available()
}

/// Runs a synchronous one-shot Linux-PAM password authentication transaction.
///
/// The supplied `password` is wrapped in [`SecretString`] and volatile-zeroized on drop.
/// Unprivileged processes can authenticate the calling user via `pam_unix` (`unix_chkpwd`),
/// whereas authenticating another user requires root privileges.
///
/// # Blocking
/// PAM authentication routinely blocks for 2–3 seconds on failed passwords (`pam_faildelay`) and
/// may block longer on biometric or hardware-token modules. In interactive UI callbacks, run this
/// inside `EffectCtx::spawn_blocking` or use [`PamClient::spawn_auth_worker`] /
/// `Pam::authenticate`.
pub fn authenticate_blocking(
    options: &PamAuthOptions,
    password: impl Into<SecretString>,
) -> Result<PamAuthOutcome> {
    let mut handler = conversation::OneShotHandler::new(password.into());
    ffi::run_system_pam(options, &mut handler)
}
