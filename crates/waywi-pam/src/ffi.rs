//! Audited runtime `dlopen("libpam.so.0")` FFI bridge to Linux-PAM.
//!
//! Uses `RTLD_NOW | RTLD_GLOBAL` so dynamically loaded PAM modules (such as `pam_unix.so` or
//! third-party TOTP/FIDO2 modules) can resolve `libpam` symbols without requiring build-time
//! `-lpam` linking.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::sync::OnceLock;

use waywi_core::error::{Error as WaywiError, Result};
use waywi_core::secret::zeroize_bytes;

use crate::conversation::{PamConversationHandler, PamPromptKind, PamTransactionRunner};
use crate::types::{PamAuthOptions, PamAuthOutcome, PamStatus};

const PAM_SUCCESS: c_int = 0;
const PAM_CONV_ERR: c_int = 19;

const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_PROMPT_ECHO_ON: c_int = 2;
const PAM_ERROR_MSG: c_int = 3;
const PAM_TEXT_INFO: c_int = 4;

const PAM_TTY: c_int = 3;
const PAM_XDISPLAY: c_int = 11;

const PAM_DISALLOW_NULL_AUTHTOK: c_int = 0x0001;
const PAM_REFRESH_CRED: c_int = 0x0010;
const PAM_SILENT: c_int = 0x8000;

/// Maximum PAM conversation messages accepted in a single callback invocation.
const MAX_CONV_MESSAGES: usize = 64;

#[repr(C)]
struct PamHandle {
    _opaque: [u8; 0],
}

#[repr(C)]
struct PamMessage {
    msg_style: c_int,
    msg: *const c_char,
}

#[repr(C)]
struct PamResponse {
    resp: *mut c_char,
    resp_retcode: c_int,
}

type PamConvFn = unsafe extern "C" fn(
    num_msg: c_int,
    msg: *const *const PamMessage,
    resp: *mut *mut PamResponse,
    appdata_ptr: *mut c_void,
) -> c_int;

#[repr(C)]
struct PamConv {
    conv: Option<PamConvFn>,
    appdata_ptr: *mut c_void,
}

const _: () = {
    assert!(size_of::<PamMessage>() == 2 * size_of::<usize>());
    assert!(size_of::<PamResponse>() == 2 * size_of::<usize>());
    assert!(size_of::<PamConv>() == 2 * size_of::<usize>());
};

type PamStartFn = unsafe extern "C" fn(
    service_name: *const c_char,
    user: *const c_char,
    pam_conversation: *const PamConv,
    pamh: *mut *mut PamHandle,
) -> c_int;
type PamEndFn = unsafe extern "C" fn(pamh: *mut PamHandle, pam_status: c_int) -> c_int;
type PamAuthenticateFn = unsafe extern "C" fn(pamh: *mut PamHandle, flags: c_int) -> c_int;
type PamAcctMgmtFn = unsafe extern "C" fn(pamh: *mut PamHandle, flags: c_int) -> c_int;
type PamSetCredFn = unsafe extern "C" fn(pamh: *mut PamHandle, flags: c_int) -> c_int;
type PamSetItemFn =
    unsafe extern "C" fn(pamh: *mut PamHandle, item_type: c_int, item: *const c_void) -> c_int;
type PamStrerrorFn = unsafe extern "C" fn(pamh: *mut PamHandle, errnum: c_int) -> *const c_char;

struct LibPam {
    _handle: *mut c_void,
    pam_start: PamStartFn,
    pam_end: PamEndFn,
    pam_authenticate: PamAuthenticateFn,
    pam_acct_mgmt: PamAcctMgmtFn,
    pam_setcred: PamSetCredFn,
    pam_set_item: PamSetItemFn,
    pam_strerror: PamStrerrorFn,
}

// SAFETY: `LibPam` stores an immutable `dlopen` handle (never closed for process lifetime) and
// immutable function pointers resolved once at load time.
unsafe impl Send for LibPam {}
// SAFETY: All function pointers are process-global immutable symbols safe to invoke across
// threads on independent `pam_handle_t` instances.
unsafe impl Sync for LibPam {}

static LIBPAM: OnceLock<std::result::Result<LibPam, String>> = OnceLock::new();

/// Loads a required symbol from an opened `libpam` handle.
///
/// # Safety
/// `handle` must be a valid non-null handle returned by `libc::dlopen`.
unsafe fn load_symbol(
    handle: *mut c_void,
    name: &CStr,
) -> std::result::Result<*mut c_void, String> {
    // SAFETY: Caller guarantees `handle` is valid and `name` is a NUL-terminated C string.
    let sym = unsafe { libc::dlsym(handle, name.as_ptr()) };
    if sym.is_null() {
        return Err(format!(
            "missing required symbol `{}` in libpam.so.0",
            name.to_string_lossy()
        ));
    }
    Ok(sym)
}

fn load_libpam() -> std::result::Result<&'static LibPam, WaywiError> {
    let loaded = LIBPAM.get_or_init(|| {
        const CANDIDATES: &[&CStr] = &[c"libpam.so.0", c"libpam.so"];
        let mut handle = ptr::null_mut();
        for lib in CANDIDATES {
            // SAFETY: `lib` is a valid static NUL-terminated C string; `RTLD_NOW | RTLD_GLOBAL`
            // exposes `libpam` symbols to dynamically loaded PAM modules (e.g. `pam_unix.so`).
            let h = unsafe { libc::dlopen(lib.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL) };
            if !h.is_null() {
                handle = h;
                break;
            }
        }
        if handle.is_null() {
            return Err("libpam.so.0 is not available on this system".to_owned());
        }

        // SAFETY: `handle` is a valid non-null `dlopen` handle for Linux-PAM, and each symbol name
        // matches the official `<security/pam_appl.h>` C ABI signature.
        let pam_start_ptr = unsafe { load_symbol(handle, c"pam_start") }?;
        // SAFETY: `handle` is valid; symbol name is NUL-terminated.
        let pam_end_ptr = unsafe { load_symbol(handle, c"pam_end") }?;
        // SAFETY: `handle` is valid; symbol name is NUL-terminated.
        let pam_authenticate_ptr = unsafe { load_symbol(handle, c"pam_authenticate") }?;
        // SAFETY: `handle` is valid; symbol name is NUL-terminated.
        let pam_acct_mgmt_ptr = unsafe { load_symbol(handle, c"pam_acct_mgmt") }?;
        // SAFETY: `handle` is valid; symbol name is NUL-terminated.
        let pam_setcred_ptr = unsafe { load_symbol(handle, c"pam_setcred") }?;
        // SAFETY: `handle` is valid; symbol name is NUL-terminated.
        let pam_set_item_ptr = unsafe { load_symbol(handle, c"pam_set_item") }?;
        // SAFETY: `handle` is valid; symbol name is NUL-terminated.
        let pam_strerror_ptr = unsafe { load_symbol(handle, c"pam_strerror") }?;

        // SAFETY: Linux-PAM guarantees `pam_start` matches `PamStartFn`.
        let pam_start: PamStartFn = unsafe { std::mem::transmute(pam_start_ptr) };
        // SAFETY: Linux-PAM guarantees `pam_end` matches `PamEndFn`.
        let pam_end: PamEndFn = unsafe { std::mem::transmute(pam_end_ptr) };
        // SAFETY: Linux-PAM guarantees `pam_authenticate` matches `PamAuthenticateFn`.
        let pam_authenticate: PamAuthenticateFn =
            unsafe { std::mem::transmute(pam_authenticate_ptr) };
        // SAFETY: Linux-PAM guarantees `pam_acct_mgmt` matches `PamAcctMgmtFn`.
        let pam_acct_mgmt: PamAcctMgmtFn = unsafe { std::mem::transmute(pam_acct_mgmt_ptr) };
        // SAFETY: Linux-PAM guarantees `pam_setcred` matches `PamSetCredFn`.
        let pam_setcred: PamSetCredFn = unsafe { std::mem::transmute(pam_setcred_ptr) };
        // SAFETY: Linux-PAM guarantees `pam_set_item` matches `PamSetItemFn`.
        let pam_set_item: PamSetItemFn = unsafe { std::mem::transmute(pam_set_item_ptr) };
        // SAFETY: Linux-PAM guarantees `pam_strerror` matches `PamStrerrorFn`.
        let pam_strerror: PamStrerrorFn = unsafe { std::mem::transmute(pam_strerror_ptr) };

        Ok(LibPam {
            _handle: handle,
            pam_start,
            pam_end,
            pam_authenticate,
            pam_acct_mgmt,
            pam_setcred,
            pam_set_item,
            pam_strerror,
        })
    });
    loaded
        .as_ref()
        .map_err(|msg| WaywiError::provider_unavailable(msg.clone()))
}

/// Returns `true` if `libpam.so.0` can be loaded at runtime on this host.
#[must_use]
pub(crate) fn is_libpam_available() -> bool {
    load_libpam().is_ok()
}

struct PamHandleGuard<'a> {
    lib: &'a LibPam,
    handle: *mut PamHandle,
    last_status: c_int,
}

impl Drop for PamHandleGuard<'_> {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // Best-effort teardown in `Drop`; `pam_end` return status cannot be propagated.
            // SAFETY: `self.handle` was returned by `pam_start` and has not yet been passed to
            // `pam_end`.
            let _ = unsafe { (self.lib.pam_end)(self.handle, self.last_status) };
            self.handle = ptr::null_mut();
        }
    }
}

struct ConvContext<'a> {
    handler: &'a mut dyn PamConversationHandler,
    cancelled: bool,
}

/// Frees and volatile-zeroizes `count` initialized `PamResponse` entries plus the response array.
///
/// # Safety
/// `array` must have been allocated with `libc::calloc(total, size_of::<PamResponse>())` and
/// every non-null `resp` pointer in `0..count` must have been allocated with `libc::calloc`.
unsafe fn zeroize_and_free_responses(array: *mut PamResponse, count: usize) {
    for idx in 0..count {
        // SAFETY: `idx < count`, within the allocated `PamResponse` array.
        let slot_ptr = unsafe { array.add(idx) };
        // SAFETY: `slot_ptr` points to an initialized `PamResponse` inside `array`.
        let resp_ptr = unsafe { (*slot_ptr).resp };
        if !resp_ptr.is_null() {
            // SAFETY: `resp_ptr` is a NUL-terminated buffer allocated via `libc::calloc`.
            let len = unsafe { libc::strlen(resp_ptr) };
            if len > 0 {
                // SAFETY: `resp_ptr` is valid for `len` writable bytes.
                let slice = unsafe { std::slice::from_raw_parts_mut(resp_ptr.cast::<u8>(), len) };
                zeroize_bytes(slice);
            }
            // SAFETY: `resp_ptr` was allocated with `libc::calloc` and is freed once here.
            unsafe { libc::free(resp_ptr.cast::<c_void>()) };
        }
    }
    // SAFETY: `array` was allocated with `libc::calloc` and is freed once here.
    unsafe { libc::free(array.cast::<c_void>()) };
}

/// Copies a secret string into a NUL-terminated `libc::calloc` buffer owned by `libpam`.
fn alloc_c_secret(secret: &str) -> Option<*mut c_char> {
    if secret.as_bytes().contains(&0) {
        return None;
    }
    let total = secret.len().checked_add(1)?;
    // SAFETY: Allocating `total` zeroed bytes via `libc::calloc` so `libpam` can `free()` it.
    let raw = unsafe { libc::calloc(total, 1) }.cast::<u8>();
    if raw.is_null() {
        return None;
    }
    if !secret.is_empty() {
        // SAFETY: `raw` is freshly allocated with `secret.len() + 1` bytes and does not overlap
        // `secret`.
        unsafe { ptr::copy_nonoverlapping(secret.as_ptr(), raw, secret.len()) };
    }
    Some(raw.cast::<c_char>())
}

unsafe extern "C" fn pam_conv_callback(
    num_msg: c_int,
    msg: *const *const PamMessage,
    resp: *mut *mut PamResponse,
    appdata_ptr: *mut c_void,
) -> c_int {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let Ok(count) = usize::try_from(num_msg) else {
            return PAM_CONV_ERR;
        };
        if count == 0
            || count > MAX_CONV_MESSAGES
            || msg.is_null()
            || resp.is_null()
            || appdata_ptr.is_null()
        {
            return PAM_CONV_ERR;
        }

        // SAFETY: `appdata_ptr` points to a live `ConvContext` owned by `run_system_pam` on this
        // thread for the duration of the PAM call.
        let ctx = unsafe { &mut *appdata_ptr.cast::<ConvContext<'_>>() };

        // SAFETY: Linux-PAM requires `resp` to be allocated with C `calloc`/`malloc` so `libpam`
        // can release it with `free()`.
        let out_arr =
            unsafe { libc::calloc(count, size_of::<PamResponse>()) }.cast::<PamResponse>();
        if out_arr.is_null() {
            return PAM_CONV_ERR;
        }

        for idx in 0..count {
            // SAFETY: `msg` points to an array of `count` `const struct pam_message *` pointers.
            let msg_slot = unsafe { msg.add(idx) };
            // SAFETY: `msg_slot` is within the `count`-element `msg` array.
            let msg_ptr = unsafe { *msg_slot };
            if msg_ptr.is_null() {
                // SAFETY: `out_arr` holds `idx` initialized slots allocated via `libc::calloc`.
                unsafe { zeroize_and_free_responses(out_arr, idx) };
                return PAM_CONV_ERR;
            }
            // SAFETY: `msg_ptr` is non-null and valid for the duration of the callback.
            let style = unsafe { (*msg_ptr).msg_style };
            // SAFETY: `msg_ptr` is valid; `msg` pointer may be null or a NUL-terminated C string.
            let raw_text = unsafe { (*msg_ptr).msg };
            let text = if raw_text.is_null() {
                String::new()
            } else {
                // SAFETY: Non-null `pam_message.msg` is NUL-terminated per Linux-PAM contract.
                unsafe { CStr::from_ptr(raw_text) }
                    .to_string_lossy()
                    .into_owned()
            };

            let kind = match style {
                PAM_PROMPT_ECHO_OFF => PamPromptKind::EchoOff,
                PAM_PROMPT_ECHO_ON => PamPromptKind::EchoOn,
                PAM_ERROR_MSG => PamPromptKind::ErrorMsg,
                PAM_TEXT_INFO => PamPromptKind::TextInfo,
                _ => {
                    // Unknown/binary prompt styles cannot be answered safely by text prompts.
                    // SAFETY: `out_arr` holds `idx` initialized slots.
                    unsafe { zeroize_and_free_responses(out_arr, idx) };
                    return PAM_CONV_ERR;
                }
            };

            let Some(answer) = ctx.handler.on_prompt(kind, &text) else {
                ctx.cancelled = true;
                // SAFETY: `out_arr` holds `idx` initialized slots.
                unsafe { zeroize_and_free_responses(out_arr, idx) };
                return PAM_CONV_ERR;
            };

            if matches!(kind, PamPromptKind::EchoOff | PamPromptKind::EchoOn) {
                let Some(c_buf) = alloc_c_secret(answer.expose_secret()) else {
                    drop(answer);
                    // SAFETY: `out_arr` holds `idx` initialized slots.
                    unsafe { zeroize_and_free_responses(out_arr, idx) };
                    return PAM_CONV_ERR;
                };
                drop(answer);
                // SAFETY: `idx < count`, within `out_arr`.
                let slot = unsafe { out_arr.add(idx) };
                // SAFETY: `slot` points to a valid `PamResponse` inside `out_arr`.
                unsafe { (*slot).resp = c_buf };
            } else {
                drop(answer);
            }
        }

        // SAFETY: `resp` is non-null and expects ownership of the `calloc`-allocated `out_arr`.
        unsafe { *resp = out_arr };
        PAM_SUCCESS
    }));

    result.unwrap_or(PAM_CONV_ERR)
}

fn pam_error_string(lib: &LibPam, handle: *mut PamHandle, code: c_int) -> String {
    // SAFETY: `handle` is a live `pam_handle_t` (or null) and `pam_strerror` returns a static or
    // handle-scoped NUL-terminated string.
    let ptr = unsafe { (lib.pam_strerror)(handle, code) };
    if ptr.is_null() {
        return format!("PAM error {code}");
    }
    // SAFETY: Non-null pointer returned by `pam_strerror` is a valid C string.
    unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

pub(crate) fn run_system_pam(
    options: &PamAuthOptions,
    handler: &mut dyn PamConversationHandler,
) -> Result<PamAuthOutcome> {
    options.validate()?;
    let lib = load_libpam()?;

    let c_service = CString::new(options.service.as_str())
        .map_err(|_| WaywiError::invalid_state("PAM service name contains interior NUL"))?;
    let c_user = CString::new(options.username.as_str())
        .map_err(|_| WaywiError::invalid_state("PAM username contains interior NUL"))?;

    let mut conv_ctx = ConvContext {
        handler,
        cancelled: false,
    };
    let conv = PamConv {
        conv: Some(pam_conv_callback),
        appdata_ptr: (&raw mut conv_ctx).cast::<c_void>(),
    };

    let mut raw_handle: *mut PamHandle = ptr::null_mut();
    // SAFETY: `c_service`, `c_user`, `conv`, and `raw_handle` are valid for this call; `conv`
    // remains alive on the stack until `PamHandleGuard` drops before returning.
    let start_rc = unsafe {
        (lib.pam_start)(
            c_service.as_ptr(),
            c_user.as_ptr(),
            &raw const conv,
            &raw mut raw_handle,
        )
    };
    if start_rc != PAM_SUCCESS || raw_handle.is_null() {
        let msg = pam_error_string(lib, raw_handle, start_rc);
        if !raw_handle.is_null() {
            // Best-effort cleanup of a failed `pam_start` handle; original `start_rc` is reported.
            // SAFETY: Clean up partially initialized handle returned by `pam_start`.
            let _ = unsafe { (lib.pam_end)(raw_handle, start_rc) };
        }
        return Ok(PamAuthOutcome::Failed {
            status: PamStatus::from_raw(start_rc),
            message: msg,
        });
    }

    let mut guard = PamHandleGuard {
        lib,
        handle: raw_handle,
        last_status: PAM_SUCCESS,
    };

    if let Some(ref tty) = options.tty
        && let Ok(c_tty) = CString::new(tty.as_str())
    {
        // Best-effort optional PAM metadata hint; authentication proceeds if unsupported.
        // SAFETY: `guard.handle` is valid and `c_tty` is a valid NUL-terminated string.
        let _ = unsafe { (lib.pam_set_item)(guard.handle, PAM_TTY, c_tty.as_ptr().cast()) };
    }
    if let Some(ref display) = options.xdisplay
        && let Ok(c_disp) = CString::new(display.as_str())
    {
        // Best-effort optional PAM metadata hint; authentication proceeds if unsupported.
        // SAFETY: `guard.handle` is valid and `c_disp` is a valid NUL-terminated string.
        let _ = unsafe { (lib.pam_set_item)(guard.handle, PAM_XDISPLAY, c_disp.as_ptr().cast()) };
    }

    let mut auth_flags: c_int = 0;
    if options.disallow_null_authtok {
        auth_flags |= PAM_DISALLOW_NULL_AUTHTOK;
    }
    if options.silent {
        auth_flags |= PAM_SILENT;
    }

    // SAFETY: `guard.handle` is a valid `pam_handle_t` and `conv_ctx` is live on stack.
    let auth_rc = unsafe { (lib.pam_authenticate)(guard.handle, auth_flags) };
    guard.last_status = auth_rc;
    if conv_ctx.cancelled {
        return Ok(PamAuthOutcome::Cancelled);
    }
    if auth_rc != PAM_SUCCESS {
        let msg = pam_error_string(lib, guard.handle, auth_rc);
        return Ok(PamAuthOutcome::Failed {
            status: PamStatus::from_raw(auth_rc),
            message: msg,
        });
    }

    if options.check_account {
        let acct_flags = if options.silent { PAM_SILENT } else { 0 };
        // SAFETY: `guard.handle` is a valid authenticated `pam_handle_t`.
        let acct_rc = unsafe { (lib.pam_acct_mgmt)(guard.handle, acct_flags) };
        guard.last_status = acct_rc;
        if conv_ctx.cancelled {
            return Ok(PamAuthOutcome::Cancelled);
        }
        if acct_rc != PAM_SUCCESS {
            let msg = pam_error_string(lib, guard.handle, acct_rc);
            return Ok(PamAuthOutcome::Failed {
                status: PamStatus::from_raw(acct_rc),
                message: msg,
            });
        }
    }

    if options.refresh_credentials {
        let mut cred_flags = PAM_REFRESH_CRED;
        if options.silent {
            cred_flags |= PAM_SILENT;
        }
        // SAFETY: `guard.handle` is a valid authenticated `pam_handle_t`.
        let cred_rc = unsafe { (lib.pam_setcred)(guard.handle, cred_flags) };
        if cred_rc != PAM_SUCCESS {
            let msg = pam_error_string(lib, guard.handle, cred_rc);
            tracing::warn!(
                status = cred_rc,
                message = %msg,
                "pam_setcred(PAM_REFRESH_CRED) returned non-success after authentication"
            );
        }
    }

    Ok(PamAuthOutcome::Authenticated)
}

pub(crate) struct SystemPamRunner;

impl PamTransactionRunner for SystemPamRunner {
    fn run(
        &self,
        options: &PamAuthOptions,
        handler: &mut dyn PamConversationHandler,
    ) -> Result<PamAuthOutcome> {
        run_system_pam(options, handler)
    }
}
