//! Read-only UEFI firmware and UAPI Boot Loader Interface (BLI) metadata readers
//! (`/sys/firmware/efi/efivars`).
//!
//! Pure standard-library, on-demand readers without root privileges or external CLI tools.
//! On non-EFI systems (legacy BIOS, containers, or restricted sandboxes), [`read_boot_info`]
//! returns `BootInfo { is_efi: false, .. }` cleanly without errors.

use std::fs;
use std::path::Path;

const DEFAULT_EFIVARS_DIR: &str = "/sys/firmware/efi/efivars";
const EFI_GLOBAL_GUID: &str = "8be4df61-93ca-11d2-aa0d-00e098032b8c";
const BLI_LOADER_GUID: &str = "4a67b082-0a4c-41cf-b6c7-440b29bb8c4f";

const EFIVARFS_ATTR_HEADER_LEN: usize = 4;
const EFI_LOAD_OPTION_HEADER_LEN: usize = 6; // u32 Attributes + u16 FilePathListLength
const EFI_LOAD_OPTION_ACTIVE: u32 = 0x0000_0001;
const MAX_EFI_BOOT_ENTRIES: usize = 256;

/// Single UEFI `BootXXXX` load option parsed from `EFI_LOAD_OPTION`.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EfiBootEntry {
    /// 16-bit UEFI boot number (e.g. `0x0001` for `Boot0001`).
    pub id: u16,
    /// Human-readable UTF-16LE label stored in the firmware load option.
    pub description: String,
    /// Whether `LOAD_OPTION_ACTIVE` (`0x0000_0001`) is set on the entry.
    pub active: bool,
}

/// Read-only snapshot of UEFI firmware boot manager and UAPI Boot Loader Interface (BLI)
/// metadata for the current boot.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BootInfo {
    /// `true` when `/sys/firmware/efi/efivars` is present and readable.
    pub is_efi: bool,
    /// Boot loader identification string from BLI `LoaderInfo` (for example `"systemd-boot 257"`).
    pub loader_info: Option<String>,
    /// Currently booted entry ID from BLI `LoaderEntrySelected` (matches IDs reported by
    /// `org.freedesktop.login1.Manager.BootLoaderEntries` on BLI-compliant boot loaders).
    pub loader_entry_selected: Option<String>,
    /// Firmware boot entry ID that started the current boot (`BootCurrent`).
    pub boot_current: Option<u16>,
    /// One-shot firmware boot entry ID armed for the next boot (`BootNext`).
    pub boot_next: Option<u16>,
    /// Firmware boot priority order (`BootOrder`).
    pub boot_order: Vec<u16>,
    /// Parsed `BootXXXX` entries referenced by `boot_order`, `boot_current`, or `boot_next`.
    pub boot_entries: Vec<EfiBootEntry>,
}

impl BootInfo {
    /// Returns the firmware boot entry matching [`Self::boot_current`], if available.
    #[must_use]
    pub fn current_efi_entry(&self) -> Option<&EfiBootEntry> {
        let id = self.boot_current?;
        self.boot_entries.iter().find(|entry| entry.id == id)
    }

    /// Returns the firmware boot entry matching [`Self::boot_next`], if available.
    #[must_use]
    pub fn next_efi_entry(&self) -> Option<&EfiBootEntry> {
        let id = self.boot_next?;
        self.boot_entries.iter().find(|entry| entry.id == id)
    }
}

/// Reads UEFI and UAPI Boot Loader Interface metadata on demand from `/sys/firmware/efi/efivars`.
///
/// Only reads the fixed BLI/UEFI boot variables and the `BootXXXX` entries referenced by
/// `BootOrder`, `BootCurrent`, and `BootNext` (no full directory scan).
#[must_use]
pub fn read_boot_info() -> BootInfo {
    read_boot_info_from(Path::new(DEFAULT_EFIVARS_DIR))
}

/// Reads UEFI and UAPI Boot Loader Interface metadata from a custom `efivars` directory
/// (useful for deterministic tests).
#[must_use]
pub fn read_boot_info_from(efivars_dir: &Path) -> BootInfo {
    if !efivars_dir.is_dir() {
        return BootInfo::default();
    }

    let loader_info = read_var_bytes(efivars_dir, "LoaderInfo", BLI_LOADER_GUID)
        .and_then(|raw| parse_efi_utf16_var(&raw));
    let loader_entry_selected = read_var_bytes(efivars_dir, "LoaderEntrySelected", BLI_LOADER_GUID)
        .and_then(|raw| parse_efi_utf16_var(&raw));
    let boot_current = read_var_bytes(efivars_dir, "BootCurrent", EFI_GLOBAL_GUID)
        .and_then(|raw| parse_efi_u16_var(&raw));
    let boot_next = read_var_bytes(efivars_dir, "BootNext", EFI_GLOBAL_GUID)
        .and_then(|raw| parse_efi_u16_var(&raw));
    let boot_order = read_var_bytes(efivars_dir, "BootOrder", EFI_GLOBAL_GUID)
        .map(|raw| parse_efi_u16_list_var(&raw))
        .unwrap_or_default();

    let mut entry_ids: Vec<u16> = Vec::with_capacity(boot_order.len().min(MAX_EFI_BOOT_ENTRIES));
    for &id in boot_order.iter().take(MAX_EFI_BOOT_ENTRIES) {
        if !entry_ids.contains(&id) {
            entry_ids.push(id);
        }
    }
    for extra in [boot_current, boot_next].into_iter().flatten() {
        if entry_ids.len() < MAX_EFI_BOOT_ENTRIES && !entry_ids.contains(&extra) {
            entry_ids.push(extra);
        }
    }

    let mut boot_entries = Vec::with_capacity(entry_ids.len());
    for id in entry_ids {
        let name = format!("Boot{id:04X}");
        if let Some(raw) = read_var_bytes(efivars_dir, &name, EFI_GLOBAL_GUID)
            && let Some(entry) = parse_efi_load_option(id, &raw)
        {
            boot_entries.push(entry);
        }
    }

    BootInfo {
        is_efi: true,
        loader_info,
        loader_entry_selected,
        boot_current,
        boot_next,
        boot_order,
        boot_entries,
    }
}

/// Parses a UTF-16LE EFI variable payload from raw `efivarfs` bytes (including the 4-byte
/// `efivarfs` attribute header).
#[must_use]
pub fn parse_efi_utf16_var(raw: &[u8]) -> Option<String> {
    let payload = strip_efivarfs_header(raw)?;
    let decoded = decode_utf16le_nul(payload);
    let trimmed = decoded.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Parses a single `u16` little-endian EFI variable (such as `BootCurrent` or `BootNext`)
/// from raw `efivarfs` bytes.
#[must_use]
pub fn parse_efi_u16_var(raw: &[u8]) -> Option<u16> {
    let payload = strip_efivarfs_header(raw)?;
    if payload.len() < 2 {
        return None;
    }
    Some(u16::from_le_bytes([payload[0], payload[1]]))
}

/// Parses a packed list of `u16` little-endian IDs (such as `BootOrder`) from raw `efivarfs`
/// bytes.
#[must_use]
pub fn parse_efi_u16_list_var(raw: &[u8]) -> Vec<u16> {
    let Some(payload) = strip_efivarfs_header(raw) else {
        return Vec::new();
    };
    payload
        .as_chunks::<2>()
        .0
        .iter()
        .take(MAX_EFI_BOOT_ENTRIES)
        .map(|chunk| u16::from_le_bytes(*chunk))
        .collect()
}

/// Parses a UEFI `BootXXXX` `EFI_LOAD_OPTION` record from raw `efivarfs` bytes.
#[must_use]
pub fn parse_efi_load_option(id: u16, raw: &[u8]) -> Option<EfiBootEntry> {
    let payload = strip_efivarfs_header(raw)?;
    if payload.len() < EFI_LOAD_OPTION_HEADER_LEN {
        return None;
    }
    let attrs = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
    let active = (attrs & EFI_LOAD_OPTION_ACTIVE) != 0;
    let description = decode_utf16le_nul(&payload[EFI_LOAD_OPTION_HEADER_LEN..])
        .trim()
        .to_owned();
    Some(EfiBootEntry {
        id,
        description,
        active,
    })
}

fn read_var_bytes(dir: &Path, name: &str, guid: &str) -> Option<Vec<u8>> {
    fs::read(dir.join(format!("{name}-{guid}"))).ok()
}

fn strip_efivarfs_header(raw: &[u8]) -> Option<&[u8]> {
    (raw.len() >= EFIVARFS_ATTR_HEADER_LEN).then(|| &raw[EFIVARFS_ATTR_HEADER_LEN..])
}

fn decode_utf16le_nul(bytes: &[u8]) -> String {
    let mut units = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.as_chunks::<2>().0 {
        let code = u16::from_le_bytes(*chunk);
        if code == 0 {
            break;
        }
        units.push(code);
    }
    String::from_utf16_lossy(&units)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn efivar_with_utf16(text: &str, nul_terminated: bool) -> Vec<u8> {
        let mut out = vec![0x07, 0x00, 0x00, 0x00]; // typical NV|BS|RT attributes
        for unit in text.encode_utf16() {
            out.extend_from_slice(&unit.to_le_bytes());
        }
        if nul_terminated {
            out.extend_from_slice(&0u16.to_le_bytes());
        }
        out
    }

    fn efivar_load_option(attrs: u32, desc: &str) -> Vec<u8> {
        let mut out = vec![0x07, 0x00, 0x00, 0x00];
        out.extend_from_slice(&attrs.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // file_path_list_length
        for unit in desc.encode_utf16() {
            out.extend_from_slice(&unit.to_le_bytes());
        }
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&[0x7f, 0xff, 0x04, 0x00]); // trailing device path end node
        out
    }

    #[test]
    fn parses_efi_utf16_u16_and_load_option_vars() {
        assert_eq!(
            parse_efi_utf16_var(&efivar_with_utf16("systemd-boot 257", true)).as_deref(),
            Some("systemd-boot 257")
        );
        assert_eq!(
            parse_efi_utf16_var(&efivar_with_utf16("arch-zen.conf", false)).as_deref(),
            Some("arch-zen.conf")
        );
        assert_eq!(parse_efi_utf16_var(&[0x07, 0x00, 0x00]), None);
        assert_eq!(
            parse_efi_utf16_var(&[0x07, 0x00, 0x00, 0x00, 0x00, 0x00]),
            None
        );

        assert_eq!(
            parse_efi_u16_var(&[0x06, 0x00, 0x00, 0x00, 0x03, 0x00]),
            Some(0x0003)
        );
        assert_eq!(parse_efi_u16_var(&[0x06, 0x00, 0x00, 0x00, 0x03]), None);

        assert_eq!(
            parse_efi_u16_list_var(&[0x07, 0x00, 0x00, 0x00, 0x01, 0x00, 0x04, 0x00, 0x02, 0x00]),
            vec![0x0001, 0x0004, 0x0002]
        );
        assert!(parse_efi_u16_list_var(&[0x07, 0x00]).is_empty());

        let active_entry = parse_efi_load_option(
            0x0001,
            &efivar_load_option(EFI_LOAD_OPTION_ACTIVE, "Linux Boot Manager"),
        )
        .unwrap();
        assert_eq!(active_entry.id, 0x0001);
        assert_eq!(active_entry.description, "Linux Boot Manager");
        assert!(active_entry.active);

        let inactive_entry =
            parse_efi_load_option(0x0002, &efivar_load_option(0, "Windows Boot Manager")).unwrap();
        assert!(!inactive_entry.active);
        assert_eq!(inactive_entry.description, "Windows Boot Manager");

        assert_eq!(
            parse_efi_load_option(0x0003, &[0x07, 0x00, 0x00, 0x00, 0x01]),
            None
        );
    }

    #[test]
    fn reads_synthetic_efivars_directory_and_handles_non_efi_gracefully() {
        let missing = read_boot_info_from(Path::new("/nonexistent/waywi-efivars-test"));
        assert!(!missing.is_efi);
        assert!(missing.boot_entries.is_empty());

        let dir = std::env::temp_dir().join(format!(
            "waywi-efivars-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        fs::create_dir_all(&dir).unwrap();

        fs::write(
            dir.join(format!("LoaderInfo-{BLI_LOADER_GUID}")),
            efivar_with_utf16("systemd-boot 257", true),
        )
        .unwrap();
        fs::write(
            dir.join(format!("LoaderEntrySelected-{BLI_LOADER_GUID}")),
            efivar_with_utf16("gentoo-dist-bin.efi", true),
        )
        .unwrap();
        fs::write(
            dir.join(format!("BootCurrent-{EFI_GLOBAL_GUID}")),
            [0x06, 0x00, 0x00, 0x00, 0x01, 0x00],
        )
        .unwrap();
        fs::write(
            dir.join(format!("BootNext-{EFI_GLOBAL_GUID}")),
            [0x07, 0x00, 0x00, 0x00, 0x0A, 0x00],
        )
        .unwrap();
        fs::write(
            dir.join(format!("BootOrder-{EFI_GLOBAL_GUID}")),
            [0x07, 0x00, 0x00, 0x00, 0x01, 0x00, 0x02, 0x00],
        )
        .unwrap();
        fs::write(
            dir.join(format!("Boot0001-{EFI_GLOBAL_GUID}")),
            efivar_load_option(EFI_LOAD_OPTION_ACTIVE, "Linux Boot Manager"),
        )
        .unwrap();
        fs::write(
            dir.join(format!("Boot0002-{EFI_GLOBAL_GUID}")),
            efivar_load_option(EFI_LOAD_OPTION_ACTIVE, "UEFI Shell"),
        )
        .unwrap();
        fs::write(
            dir.join(format!("Boot000A-{EFI_GLOBAL_GUID}")),
            efivar_load_option(EFI_LOAD_OPTION_ACTIVE, "Windows Boot Manager"),
        )
        .unwrap();

        let info = read_boot_info_from(&dir);
        let _ = fs::remove_dir_all(&dir);

        assert!(info.is_efi);
        assert_eq!(info.loader_info.as_deref(), Some("systemd-boot 257"));
        assert_eq!(
            info.loader_entry_selected.as_deref(),
            Some("gentoo-dist-bin.efi")
        );
        assert_eq!(info.boot_current, Some(0x0001));
        assert_eq!(info.boot_next, Some(0x000A));
        assert_eq!(info.boot_order, vec![0x0001, 0x0002]);
        assert_eq!(info.boot_entries.len(), 3);
        assert_eq!(
            info.current_efi_entry().map(|e| e.description.as_str()),
            Some("Linux Boot Manager")
        );
        assert_eq!(
            info.next_efi_entry().map(|e| e.description.as_str()),
            Some("Windows Boot Manager")
        );
    }
}
