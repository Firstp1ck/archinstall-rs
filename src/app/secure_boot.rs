use crate::app::AppState;
use crate::core::types::SecureBootState;
use std::path::Path;
use std::process::Command;

const SECURE_BOOT_EFIVAR: &str =
    "/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c";
const SETUP_MODE_EFIVAR: &str =
    "/sys/firmware/efi/efivars/SetupMode-8be4df61-93ca-11d2-aa0d-00e098032b8c";

/// Install gate issue for enforced Secure Boot.
pub const SECURE_BOOT_ENFORCED_ISSUE: &str = "Secure Boot is enforced on this machine, and \
     archinstall-rs signs nothing (no bootloader, kernel or UKI), so the installed system would \
     not boot. Disable Secure Boot in the firmware settings, then start the install again.";

/// Shown wherever the Secure Boot state is listed while detection gave no answer.
pub const SECURE_BOOT_UNKNOWN_WARNING: &str = "Secure Boot state could not be detected. If it is \
     enforced, the installed system will not boot: archinstall-rs signs nothing.";

impl AppState {
    /// Detect the Secure Boot state again. The override (tests) wins over every probe; BIOS
    /// firmware has no Secure Boot. Dry-run reads what is visible but mounts nothing.
    pub fn detect_secure_boot_state(&mut self) {
        let (state, source) = if let Some(s) = self.secure_boot_override {
            (s, "override")
        } else if !self.is_uefi() {
            (SecureBootState::Disabled, "BIOS firmware")
        } else {
            probe_firmware(!self.dry_run)
        };
        self.secure_boot_detected = state;
        self.debug_log(&format!("secure_boot: {state:?} (from {source})"));
    }

    /// Effective Secure Boot state: the override when set, otherwise the last detection.
    /// BIOS firmware is never `Enforced`.
    pub fn secure_boot_state(&self) -> SecureBootState {
        if !self.is_uefi() {
            return SecureBootState::Disabled;
        }
        self.secure_boot_override
            .unwrap_or(self.secure_boot_detected)
    }

    pub fn secure_boot_status_text(&self) -> &'static str {
        if !self.is_uefi() {
            return "Not available (BIOS firmware)";
        }
        match self.secure_boot_state() {
            SecureBootState::SetupMode => "Setup Mode (no keys enrolled)",
            SecureBootState::Enforced => "Enforced (install refused: nothing is signed)",
            SecureBootState::Disabled => "Disabled",
            SecureBootState::Unknown => "Unknown",
        }
    }

    /// Install gate issue for the current Secure Boot state, if it stops the install.
    pub fn secure_boot_issue(&self) -> Option<&'static str> {
        (self.secure_boot_state() == SecureBootState::Enforced)
            .then_some(SECURE_BOOT_ENFORCED_ISSUE)
    }

    /// Note to show next to the Secure Boot state (refusal or detection warning).
    pub fn secure_boot_note(&self) -> Option<&'static str> {
        match self.secure_boot_state() {
            SecureBootState::Enforced => Some(SECURE_BOOT_ENFORCED_ISSUE),
            SecureBootState::Unknown => Some(SECURE_BOOT_UNKNOWN_WARNING),
            SecureBootState::Disabled | SecureBootState::SetupMode => None,
        }
    }
}

fn probe_firmware(mount_efivarfs: bool) -> (SecureBootState, &'static str) {
    if mount_efivarfs {
        ensure_efivarfs_mounted();
    }
    if let Some(s) = state_from_efivars(
        read_efivar_bool(SECURE_BOOT_EFIVAR),
        read_efivar_bool(SETUP_MODE_EFIVAR),
    ) {
        return (s, "efivars");
    }
    if let Some(s) = command_stdout("bootctl", &["status", "--no-pager"])
        .as_deref()
        .and_then(parse_bootctl_secure_boot)
    {
        return (s, "bootctl");
    }
    if let Some(s) = command_stdout("mokutil", &["--sb-state"])
        .as_deref()
        .and_then(parse_mokutil_secure_boot)
    {
        return (s, "mokutil");
    }
    (SecureBootState::Unknown, "no probe answered")
}

/// Classify the `SecureBoot` and `SetupMode` EFI variables.
///
/// Setup Mode is checked first: some firmware reports `SecureBoot=1` while no keys are
/// enrolled, and it then boots unsigned images.
pub fn state_from_efivars(
    secure_boot: Option<bool>,
    setup_mode: Option<bool>,
) -> Option<SecureBootState> {
    if setup_mode == Some(true) {
        return Some(SecureBootState::SetupMode);
    }
    secure_boot.map(|on| {
        if on {
            SecureBootState::Enforced
        } else {
            SecureBootState::Disabled
        }
    })
}

/// Parse the `Secure Boot:` line of `bootctl status` (`enabled (user)`, `disabled (setup)`, …).
pub fn parse_bootctl_secure_boot(text: &str) -> Option<SecureBootState> {
    let line = text
        .lines()
        .map(|l| l.trim().to_lowercase())
        .find(|l| l.starts_with("secure boot:"))?;
    let value = line.trim_start_matches("secure boot:").trim();
    if value.contains("(setup)") {
        Some(SecureBootState::SetupMode)
    } else if value.starts_with("enabled") {
        Some(SecureBootState::Enforced)
    } else if value.starts_with("disabled") {
        Some(SecureBootState::Disabled)
    } else {
        None
    }
}

/// Parse `mokutil --sb-state`.
pub fn parse_mokutil_secure_boot(text: &str) -> Option<SecureBootState> {
    let text = text.to_lowercase();
    if text.contains("setup mode") {
        Some(SecureBootState::SetupMode)
    } else if text.contains("secureboot enabled") {
        Some(SecureBootState::Enforced)
    } else if text.contains("secureboot disabled") {
        Some(SecureBootState::Disabled)
    } else {
        None
    }
}

#[cfg(test)]
thread_local! {
    /// Counts calls of `ensure_efivarfs_mounted`, so tests can check that dry-run never mounts.
    pub(crate) static EFIVARFS_MOUNT_ATTEMPTS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

fn ensure_efivarfs_mounted() {
    #[cfg(test)]
    EFIVARFS_MOUNT_ATTEMPTS.with(|n| n.set(n.get() + 1));
    let efivars = Path::new("/sys/firmware/efi/efivars");
    if efivars.is_dir() && std::fs::read_dir(efivars).map_or(true, |mut d| d.next().is_none()) {
        let _ = Command::new("mount")
            .args(["-t", "efivarfs", "efivarfs", "/sys/firmware/efi/efivars"])
            .output();
    }
}

fn read_efivar_bool(path: &str) -> Option<bool> {
    // EFI var format: first 4 bytes are attributes, payload starts at byte 4.
    let bytes = std::fs::read(path).ok()?;
    let value = *bytes.get(4)?;
    Some(value == 1)
}

fn command_stdout(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}
