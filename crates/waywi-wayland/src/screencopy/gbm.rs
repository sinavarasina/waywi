//! Audited runtime `dlopen("libgbm.so.1")` DMA-BUF buffer allocator for Wayland screen capture.
//!
//! Allocates single-plane explicit-modifier GBM buffer objects on the DRM render node matching
//! the compositor's advertised `dmabuf_device` (without requiring build-time `libgbm-dev` headers
//! or DRM master privileges), exporting independent `CLOEXEC` `OwnedFd`s for `zwp_linux_dmabuf_v1`
//! and Vulkan import.

use std::ffi::{CStr, c_int, c_void};
use std::fs::OpenOptions;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::OnceLock;

use rustix::io::fcntl_dupfd_cloexec;
use waywi_core::capture::{
    DRM_FORMAT_MOD_INVALID, DRM_FORMAT_MOD_LINEAR, DmabufBufferSpec, DmabufPlane,
};
use waywi_core::error::{Error as WaywiError, Result};

use super::MAX_CAPTURE_BYTES;

/// `GBM_BO_USE_RENDERING = 1 << 2` (allows compositor copy/render into the BO).
const GBM_BO_USE_RENDERING: u32 = 1 << 2;
/// `GBM_BO_USE_LINEAR = 1 << 4` (requests linear pitch layout for cross-GPU/PRIME fallback).
const GBM_BO_USE_LINEAR: u32 = 1 << 4;

#[repr(C)]
struct GbmDeviceRaw {
    _opaque: [u8; 0],
}

#[repr(C)]
struct GbmBoRaw {
    _opaque: [u8; 0],
}

type GbmCreateDeviceFn = unsafe extern "C" fn(fd: c_int) -> *mut GbmDeviceRaw;
type GbmDeviceDestroyFn = unsafe extern "C" fn(gbm: *mut GbmDeviceRaw);
type GbmBoCreateWithModifiers2Fn = unsafe extern "C" fn(
    gbm: *mut GbmDeviceRaw,
    width: u32,
    height: u32,
    format: u32,
    modifiers: *const u64,
    count: u32,
    flags: u32,
) -> *mut GbmBoRaw;
type GbmBoCreateWithModifiersFn = unsafe extern "C" fn(
    gbm: *mut GbmDeviceRaw,
    width: u32,
    height: u32,
    format: u32,
    modifiers: *const u64,
    count: u32,
) -> *mut GbmBoRaw;
type GbmBoCreateFn = unsafe extern "C" fn(
    gbm: *mut GbmDeviceRaw,
    width: u32,
    height: u32,
    format: u32,
    flags: u32,
) -> *mut GbmBoRaw;
type GbmBoDestroyFn = unsafe extern "C" fn(bo: *mut GbmBoRaw);
type GbmBoGetPlaneCountFn = unsafe extern "C" fn(bo: *mut GbmBoRaw) -> c_int;
type GbmBoGetModifierFn = unsafe extern "C" fn(bo: *mut GbmBoRaw) -> u64;
type GbmBoGetStrideForPlaneFn = unsafe extern "C" fn(bo: *mut GbmBoRaw, plane: c_int) -> u32;
type GbmBoGetOffsetFn = unsafe extern "C" fn(bo: *mut GbmBoRaw, plane: c_int) -> u32;
type GbmBoGetFdFn = unsafe extern "C" fn(bo: *mut GbmBoRaw) -> c_int;

struct LibGbm {
    _handle: *mut c_void,
    create_device: GbmCreateDeviceFn,
    device_destroy: GbmDeviceDestroyFn,
    bo_create_with_modifiers2: Option<GbmBoCreateWithModifiers2Fn>,
    bo_create_with_modifiers: Option<GbmBoCreateWithModifiersFn>,
    bo_create: GbmBoCreateFn,
    bo_destroy: GbmBoDestroyFn,
    bo_get_plane_count: GbmBoGetPlaneCountFn,
    bo_get_modifier: GbmBoGetModifierFn,
    bo_get_stride_for_plane: GbmBoGetStrideForPlaneFn,
    bo_get_offset: GbmBoGetOffsetFn,
    bo_get_fd: GbmBoGetFdFn,
}

// SAFETY: `libgbm.so.1` stays resident for process lifetime and its function pointers are immutable.
unsafe impl Send for LibGbm {}
// SAFETY: `LibGbm` holds only immutable C function pointers.
unsafe impl Sync for LibGbm {}

/// # Safety
/// `handle` must be a valid non-null handle returned by `libc::dlopen`.
unsafe fn load_sym(handle: *mut c_void, name: &CStr) -> Option<*mut c_void> {
    // SAFETY: `handle` is valid and `name` is a NUL-terminated static C string.
    let ptr = unsafe { libc::dlsym(handle, name.as_ptr()) };
    if ptr.is_null() { None } else { Some(ptr) }
}

fn load_libgbm() -> Option<&'static LibGbm> {
    static LIB: OnceLock<Option<LibGbm>> = OnceLock::new();
    LIB.get_or_init(|| {
        const CANDIDATES: [&CStr; 2] = [c"libgbm.so.1", c"libgbm.so"];
        let mut handle: *mut c_void = std::ptr::null_mut();
        for lib in CANDIDATES {
            // SAFETY: Loading standard system `libgbm.so.1` lazily without polluting global symbols.
            let h = unsafe { libc::dlopen(lib.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
            if !h.is_null() {
                handle = h;
                break;
            }
        }
        if handle.is_null() {
            return None;
        }
        // SAFETY: `handle` is non-null from `dlopen`; each symbol name matches `libgbm` C ABI.
        let p_create_dev = unsafe { load_sym(handle, c"gbm_create_device") }?;
        // SAFETY: `handle` is non-null from `dlopen`.
        let p_destroy_dev = unsafe { load_sym(handle, c"gbm_device_destroy") }?;
        // SAFETY: `handle` is non-null from `dlopen`.
        let p_bo_create_mod2 = unsafe { load_sym(handle, c"gbm_bo_create_with_modifiers2") };
        // SAFETY: `handle` is non-null from `dlopen`.
        let p_bo_create_mod = unsafe { load_sym(handle, c"gbm_bo_create_with_modifiers") };
        // SAFETY: `handle` is non-null from `dlopen`.
        let p_bo_create = unsafe { load_sym(handle, c"gbm_bo_create") }?;
        // SAFETY: `handle` is non-null from `dlopen`.
        let p_bo_destroy = unsafe { load_sym(handle, c"gbm_bo_destroy") }?;
        // SAFETY: `handle` is non-null from `dlopen`.
        let p_plane_count = unsafe { load_sym(handle, c"gbm_bo_get_plane_count") }?;
        // SAFETY: `handle` is non-null from `dlopen`.
        let p_modifier = unsafe { load_sym(handle, c"gbm_bo_get_modifier") }?;
        // SAFETY: `handle` is non-null from `dlopen`.
        let p_stride = unsafe { load_sym(handle, c"gbm_bo_get_stride_for_plane") }?;
        // SAFETY: `handle` is non-null from `dlopen`.
        let p_offset = unsafe { load_sym(handle, c"gbm_bo_get_offset") }?;
        // SAFETY: `handle` is non-null from `dlopen`.
        let p_fd = unsafe { load_sym(handle, c"gbm_bo_get_fd") }?;

        // SAFETY: Transmuting non-null `dlsym` pointers to their exact `libgbm` C signatures.
        let create_device: GbmCreateDeviceFn = unsafe { std::mem::transmute(p_create_dev) };
        // SAFETY: Exact C signature for `gbm_device_destroy`.
        let device_destroy: GbmDeviceDestroyFn = unsafe { std::mem::transmute(p_destroy_dev) };
        // SAFETY: Exact C signature for `gbm_bo_create_with_modifiers2`.
        let bo_create_with_modifiers2: Option<GbmBoCreateWithModifiers2Fn> =
            p_bo_create_mod2.map(|p| unsafe { std::mem::transmute(p) });
        // SAFETY: Exact C signature for `gbm_bo_create_with_modifiers`.
        let bo_create_with_modifiers: Option<GbmBoCreateWithModifiersFn> =
            p_bo_create_mod.map(|p| unsafe { std::mem::transmute(p) });
        // SAFETY: Exact C signature for `gbm_bo_create`.
        let bo_create: GbmBoCreateFn = unsafe { std::mem::transmute(p_bo_create) };
        // SAFETY: Exact C signature for `gbm_bo_destroy`.
        let bo_destroy: GbmBoDestroyFn = unsafe { std::mem::transmute(p_bo_destroy) };
        // SAFETY: Exact C signature for `gbm_bo_get_plane_count`.
        let bo_get_plane_count: GbmBoGetPlaneCountFn =
            unsafe { std::mem::transmute(p_plane_count) };
        // SAFETY: Exact C signature for `gbm_bo_get_modifier`.
        let bo_get_modifier: GbmBoGetModifierFn = unsafe { std::mem::transmute(p_modifier) };
        // SAFETY: Exact C signature for `gbm_bo_get_stride_for_plane`.
        let bo_get_stride_for_plane: GbmBoGetStrideForPlaneFn =
            unsafe { std::mem::transmute(p_stride) };
        // SAFETY: Exact C signature for `gbm_bo_get_offset`.
        let bo_get_offset: GbmBoGetOffsetFn = unsafe { std::mem::transmute(p_offset) };
        // SAFETY: Exact C signature for `gbm_bo_get_fd`.
        let bo_get_fd: GbmBoGetFdFn = unsafe { std::mem::transmute(p_fd) };

        Some(LibGbm {
            _handle: handle,
            create_device,
            device_destroy,
            bo_create_with_modifiers2,
            bo_create_with_modifiers,
            bo_create,
            bo_destroy,
            bo_get_plane_count,
            bo_get_modifier,
            bo_get_stride_for_plane,
            bo_get_offset,
            bo_get_fd,
        })
    })
    .as_ref()
}

/// Returns `true` if `libgbm.so.1` can be loaded at runtime.
#[must_use]
pub(crate) fn is_gbm_available() -> bool {
    load_libgbm().is_some()
}

/// Decodes a native-endian Linux `dev_t` byte array (`ext_image_copy_capture_session_v1::dmabuf_device`)
/// into `(major, minor)`.
#[must_use]
pub(crate) fn parse_dev_t_bytes(bytes: &[u8]) -> Option<(u32, u32)> {
    let raw: u64 = match bytes.len() {
        8 => u64::from_ne_bytes(bytes.try_into().ok()?),
        4 => u64::from(u32::from_ne_bytes(bytes.try_into().ok()?)),
        _ => return None,
    };
    let major = (((raw >> 8) & 0x0000_0fff) | ((raw >> 32) & 0xffff_f000)) as u32;
    let minor = ((raw & 0x0000_00ff) | ((raw >> 12) & 0xffff_ff00)) as u32;
    Some((major, minor))
}

/// Resolves a DRM render node path (`/dev/dri/renderD*`) corresponding to `(major, minor)` under
/// `sys_dev_char_root` (`/sys/dev/char`) and `dev_dri_root` (`/dev/dri`).
pub(crate) fn resolve_render_node_in(
    sys_dev_char_root: &Path,
    dev_dri_root: &Path,
    dev_major_minor: Option<(u32, u32)>,
) -> Option<PathBuf> {
    if let Some((major, minor)) = dev_major_minor {
        let drm_dir = sys_dev_char_root
            .join(format!("{major}:{minor}"))
            .join("device")
            .join("drm");
        if let Ok(entries) = std::fs::read_dir(&drm_dir) {
            let mut render_names: Vec<String> = entries
                .filter_map(|e| e.ok())
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|name| name.starts_with("renderD"))
                .collect();
            render_names.sort();
            if let Some(first) = render_names.first() {
                let candidate = dev_dri_root.join(first);
                if candidate.exists() {
                    return Some(candidate);
                }
            }
        }
    }

    let Ok(entries) = std::fs::read_dir(dev_dri_root) else {
        return None;
    };
    let mut render_nodes: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.starts_with("renderD"))
        })
        .map(|e| e.path())
        .collect();
    render_nodes.sort();
    render_nodes.into_iter().next()
}

/// Filters compositor-advertised DRM format modifiers down to explicit modifiers accepted by
/// Vulkan `VK_EXT_image_drm_format_modifier`.
#[must_use]
pub(crate) fn filter_explicit_modifiers(modifiers: &[u64]) -> Vec<u64> {
    let mut out = Vec::with_capacity(modifiers.len());
    for &m in modifiers {
        if m != DRM_FORMAT_MOD_INVALID && !out.contains(&m) {
            out.push(m);
        }
    }
    out
}

/// Owned `gbm_device` handle keeping the underlying DRM render-node FD open until destruction.
pub(crate) struct GbmDevice {
    // DROP ORDER MATTERS:
    // `raw` MUST be destroyed via `gbm_device_destroy` BEFORE `drm_fd` closes.
    lib: &'static LibGbm,
    raw: *mut GbmDeviceRaw,
    _drm_fd: OwnedFd,
}

impl Drop for GbmDevice {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: `self.raw` was created by `gbm_create_device` and has not been destroyed.
            unsafe { (self.lib.device_destroy)(self.raw) };
            self.raw = std::ptr::null_mut();
        }
    }
}

/// Owned `gbm_bo` handle pinning its parent [`GbmDevice`] until after `gbm_bo_destroy`.
pub(crate) struct GbmBo {
    // DROP ORDER MATTERS:
    // `raw` MUST be destroyed via `gbm_bo_destroy` BEFORE `device` drops.
    raw: *mut GbmBoRaw,
    device: Rc<GbmDevice>,
}

impl Drop for GbmBo {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: `self.raw` was created on `self.device` and has not been destroyed.
            unsafe { (self.device.lib.bo_destroy)(self.raw) };
            self.raw = std::ptr::null_mut();
        }
    }
}

/// Opens the DRM render node matching `dev_t_bytes` (with `O_CLOEXEC`) and creates a `GbmDevice`.
pub(crate) fn open_gbm_device(dev_t_bytes: Option<&[u8]>) -> Result<Rc<GbmDevice>> {
    let lib = load_libgbm()
        .ok_or_else(|| WaywiError::surface("libgbm.so.1 unavailable for DMA-BUF allocation"))?;
    let major_minor = dev_t_bytes.and_then(parse_dev_t_bytes);
    let node_path = resolve_render_node_in(
        Path::new("/sys/dev/char"),
        Path::new("/dev/dri"),
        major_minor,
    )
    .ok_or_else(|| WaywiError::surface("no accessible /dev/dri/renderD* node found"))?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_CLOEXEC)
        .open(&node_path)
        .map_err(|err| {
            WaywiError::surface(format!(
                "failed to open DRM render node {}: {err}",
                node_path.display()
            ))
        })?;
    let drm_fd: OwnedFd = file.into();
    // SAFETY: `drm_fd` is a valid open DRM render-node descriptor; `GbmDevice` keeps it alive.
    let raw = unsafe { (lib.create_device)(drm_fd.as_raw_fd()) };
    if raw.is_null() {
        return Err(WaywiError::surface(format!(
            "gbm_create_device failed on {}",
            node_path.display()
        )));
    }
    Ok(Rc::new(GbmDevice {
        lib,
        raw,
        _drm_fd: drm_fd,
    }))
}

/// Allocates a single-plane explicit-modifier DMA-BUF `gbm_bo` and exports two independent
/// `CLOEXEC` `OwnedFd`s: one for `zwp_linux_dmabuf_v1` and one packaged inside [`DmabufBufferSpec`]
/// for Vulkan import.
pub(crate) fn allocate_single_plane_dmabuf(
    device: &Rc<GbmDevice>,
    width: u32,
    height: u32,
    drm_fourcc: u32,
    modifiers: &[u64],
    force_linear: bool,
) -> Result<(GbmBo, OwnedFd, DmabufBufferSpec)> {
    if width == 0 || height == 0 {
        return Err(WaywiError::surface("DMA-BUF dimensions must be non-zero"));
    }
    if !DmabufBufferSpec::is_supported_fourcc(drm_fourcc) {
        return Err(WaywiError::surface(format!(
            "unsupported DMA-BUF fourcc 0x{drm_fourcc:08x}"
        )));
    }
    let min_stride = width
        .checked_mul(4)
        .ok_or_else(|| WaywiError::surface("DMA-BUF width stride overflow"))?;
    let est_size = (min_stride as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| WaywiError::surface("DMA-BUF byte size overflow"))?;
    if est_size > MAX_CAPTURE_BYTES {
        return Err(WaywiError::surface(format!(
            "DMA-BUF size {est_size} exceeds capture bound {MAX_CAPTURE_BYTES}"
        )));
    }

    let explicit_mods: Vec<u64> = if force_linear {
        vec![DRM_FORMAT_MOD_LINEAR]
    } else {
        filter_explicit_modifiers(modifiers)
    };

    let lib = device.lib;
    let raw_bo = if !explicit_mods.is_empty() {
        let count = u32::try_from(explicit_mods.len()).unwrap_or(u32::MAX);
        let flags = if force_linear {
            GBM_BO_USE_RENDERING | GBM_BO_USE_LINEAR
        } else {
            GBM_BO_USE_RENDERING
        };
        if let Some(create_mod2) = lib.bo_create_with_modifiers2 {
            // SAFETY: `device.raw` is valid and `explicit_mods` is live for `count` elements.
            unsafe {
                create_mod2(
                    device.raw,
                    width,
                    height,
                    drm_fourcc,
                    explicit_mods.as_ptr(),
                    count,
                    flags,
                )
            }
        } else if let Some(create_mod) = lib.bo_create_with_modifiers {
            // SAFETY: `device.raw` is valid and `explicit_mods` is live for `count` elements.
            unsafe {
                create_mod(
                    device.raw,
                    width,
                    height,
                    drm_fourcc,
                    explicit_mods.as_ptr(),
                    count,
                )
            }
        } else {
            std::ptr::null_mut()
        }
    } else if force_linear {
        // SAFETY: `device.raw` is a valid `gbm_device`.
        unsafe {
            (lib.bo_create)(
                device.raw,
                width,
                height,
                drm_fourcc,
                GBM_BO_USE_RENDERING | GBM_BO_USE_LINEAR,
            )
        }
    } else {
        std::ptr::null_mut()
    };

    if raw_bo.is_null() {
        return Err(WaywiError::surface(
            "gbm_bo allocation failed for advertised DMA-BUF modifiers",
        ));
    }

    let bo = GbmBo {
        raw: raw_bo,
        device: Rc::clone(device),
    };

    // SAFETY: `bo.raw` is a live `gbm_bo`.
    let plane_count = unsafe { (lib.bo_get_plane_count)(bo.raw) };
    if plane_count != 1 {
        return Err(WaywiError::surface(format!(
            "multi-plane DMA-BUF ({plane_count} planes) is unsupported by Vulkan single-plane import"
        )));
    }
    // SAFETY: `bo.raw` is a live `gbm_bo`.
    let modifier = unsafe { (lib.bo_get_modifier)(bo.raw) };
    if modifier == DRM_FORMAT_MOD_INVALID {
        return Err(WaywiError::surface(
            "GBM returned implicit DRM_FORMAT_MOD_INVALID modifier",
        ));
    }
    // SAFETY: `bo.raw` is a live `gbm_bo` with `plane_count == 1`.
    let stride = unsafe { (lib.bo_get_stride_for_plane)(bo.raw, 0) };
    // SAFETY: `bo.raw` is a live `gbm_bo` with `plane_count == 1`.
    let offset = unsafe { (lib.bo_get_offset)(bo.raw, 0) };
    if stride < min_stride {
        return Err(WaywiError::surface(format!(
            "GBM stride {stride} smaller than minimum row size {min_stride}"
        )));
    }
    let total_bytes = (stride as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_add(offset as usize))
        .ok_or_else(|| WaywiError::surface("DMA-BUF plane byte size overflow"))?;
    if total_bytes > MAX_CAPTURE_BYTES {
        return Err(WaywiError::surface(format!(
            "DMA-BUF plane size {total_bytes} exceeds capture bound {MAX_CAPTURE_BYTES}"
        )));
    }

    // SAFETY: `bo.raw` is a live `gbm_bo`; `gbm_bo_get_fd` returns a new prime FD or `-1`.
    let raw_fd = unsafe { (lib.bo_get_fd)(bo.raw) };
    if raw_fd < 0 {
        return Err(WaywiError::surface("gbm_bo_get_fd failed"));
    }
    // SAFETY: `raw_fd` is a newly allocated owned file descriptor from `gbm_bo_get_fd`.
    let wl_fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
    let gpu_fd = fcntl_dupfd_cloexec(wl_fd.as_fd(), 0)
        .map_err(|err| WaywiError::surface(format!("DMA-BUF fd dup failed: {err}")))?;

    let spec = DmabufBufferSpec {
        width,
        height,
        drm_fourcc,
        drm_modifier: modifier,
        plane: DmabufPlane {
            fd: gpu_fd,
            offset,
            stride,
        },
    };
    Ok((bo, wl_fd, spec))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_dev_t_and_filter_modifiers_handle_edge_cases() {
        // Linux makedev(226, 128) = (226 << 8) | 128 = 0xe280
        let dev64: u64 = (226 << 8) | 128;
        assert_eq!(parse_dev_t_bytes(&dev64.to_ne_bytes()), Some((226, 128)));
        let dev32: u32 = (226 << 8) | 1;
        assert_eq!(parse_dev_t_bytes(&dev32.to_ne_bytes()), Some((226, 1)));
        assert_eq!(parse_dev_t_bytes(&[1, 2, 3]), None);

        let filtered = filter_explicit_modifiers(&[
            DRM_FORMAT_MOD_INVALID,
            DRM_FORMAT_MOD_LINEAR,
            42,
            DRM_FORMAT_MOD_LINEAR,
            DRM_FORMAT_MOD_INVALID,
        ]);
        assert_eq!(filtered, vec![DRM_FORMAT_MOD_LINEAR, 42]);
    }

    #[test]
    fn resolve_render_node_maps_card_dev_t_to_sibling_render_node() {
        let tmp = std::env::temp_dir().join(format!(
            "waywi-gbm-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let sys_root = tmp.join("sys/dev/char");
        let drm_dir = sys_root.join("226:1/device/drm");
        let dri_root = tmp.join("dev/dri");
        std::fs::create_dir_all(&drm_dir).unwrap();
        std::fs::create_dir_all(&dri_root).unwrap();
        std::fs::write(drm_dir.join("card1"), "").unwrap();
        std::fs::write(drm_dir.join("renderD128"), "").unwrap();
        std::fs::write(dri_root.join("renderD128"), "").unwrap();

        let resolved = resolve_render_node_in(&sys_root, &dri_root, Some((226, 1)));
        assert_eq!(resolved, Some(dri_root.join("renderD128")));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
