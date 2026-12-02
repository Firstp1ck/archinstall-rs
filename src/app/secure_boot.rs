use crate::app::AppState;
use crate::core::types::SecureBootState;
use std::path::Path;
use std::process::Command;

const EFIVARS_DIR: &str = "/sys/firmware/efi/efivars";
pub(crate) const SECURE_BOOT_EFIVAR: &str =
    "/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c";
pub(crate) const SETUP_MODE_EFIVAR: &str =
    "/sys/firmware/efi/efivars/SetupMode-8be4df61-93ca-11d2-aa0d-00e098032b8c";

/// Probe commands run in the C locale so their output is the English text the parsers expect.
const PROBE_ENV: &[(&str, &str)] = &[("LC_ALL", "C")];

/// Install gate issue for enforced Secure Boot.
pub const SECURE_BOOT_ENFORCED_ISSUE: &str = "Secure Boot is enforced on this machine, and \
     archinstall-rs signs nothing (no bootloader, kernel or UKI), so the installed system would \
     not boot. Disable Secure Boot in the firmware settings, then start the install again.";

/// Short note under the Enforced status in the review and info panes. The status line already
/// says the install is refused; the gate popup carries the full explanation.
pub const SECURE_BOOT_ENFORCED_NOTE: &str = "Disable it in the firmware settings.";

/// Short note under the Unknown status in the review and info panes.
pub const SECURE_BOOT_UNKNOWN_NOTE: &str = "If enforced, the install will not boot.";

/// A probe command and its environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProbeCommand {
    pub program: &'static str,
    pub args: &'static [&'static str],
    pub env: &'static [(&'static str, &'static str)],
}

/// What a probe command printed and whether it exited with status 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProbeOutput {
    pub stdout: String,
    pub success: bool,
}

/// What `/sys/firmware/efi/efivars` holds before detection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EfivarsDir {
    Missing,
    Empty,
    Populated,
    /// `read_dir` failed; the reason is logged.
    Unreadable(String),
}

/// The firmware reads and side effects of Secure Boot detection. Tests replace the host
/// implementation, so they neither read the host firmware nor mount anything.
pub(crate) trait FirmwareProbe {
    fn efivars_dir(&mut self) -> EfivarsDir;
    /// Mount efivarfs on the efivars directory; `Err` carries the reason.
    fn mount_efivarfs(&mut self) -> Result<(), String>;
    /// `Ok(None)` when the variable does not exist; `Err` carries why it could not be read.
    fn read_efivar(&mut self, path: &str) -> Result<Option<Vec<u8>>, String>;
    /// `None` when the program could not be started.
    fn run(&mut self, cmd: &ProbeCommand) -> Option<ProbeOutput>;
}

struct HostProbe;

impl FirmwareProbe for HostProbe {
    fn efivars_dir(&mut self) -> EfivarsDir {
        let dir = Path::new(EFIVARS_DIR);
        if !dir.is_dir() {
            return EfivarsDir::Missing;
        }
        match std::fs::read_dir(dir) {
            Ok(mut entries) => {
                if entries.next().is_none() {
                    EfivarsDir::Empty
                } else {
                    EfivarsDir::Populated
                }
            }
            Err(e) => EfivarsDir::Unreadable(e.to_string()),
        }
    }

    fn mount_efivarfs(&mut self) -> Result<(), String> {
        let out = Command::new("mount")
            .args(["-t", "efivarfs", "efivarfs", EFIVARS_DIR])
            .output()
            .map_err(|e| format!("could not run mount: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!(
                "mount exited with {}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    }

    fn read_efivar(&mut self, path: &str) -> Result<Option<Vec<u8>>, String> {
        match std::fs::read(path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn run(&mut self, cmd: &ProbeCommand) -> Option<ProbeOutput> {
        let out = Command::new(cmd.program)
            .args(cmd.args)
            .envs(cmd.env.iter().copied())
            .output()
            .ok()?;
        Some(ProbeOutput {
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            success: out.status.success(),
        })
    }
}

pub(crate) const BOOTCTL_STATUS: ProbeCommand = ProbeCommand {
    program: "bootctl",
    args: &["status", "--no-pager"],
    env: PROBE_ENV,
};
pub(crate) const MOKUTIL_SB_STATE: ProbeCommand = ProbeCommand {
    program: "mokutil",
    args: &["--sb-state"],
    env: PROBE_ENV,
};

impl AppState {
    /// Detect the Secure Boot state again. BIOS firmware has no Secure Boot; otherwise the
    /// override (tests) wins over every probe. Dry-run reads what is visible but mounts nothing.
    pub fn detect_secure_boot_state(&mut self) {
        let (state, source) = if !self.is_uefi() {
            (SecureBootState::Disabled, "BIOS firmware")
        } else if let Some(s) = self.secure_boot_override {
            (s, "override")
        } else {
            let mount = !self.dry_run;
            let mut log = Vec::new();
            let found = with_probe(|probe| probe_firmware(probe, mount, &mut log));
            for line in &log {
                self.debug_log(&format!("secure_boot: {line}"));
            }
            found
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

    /// Short note to show under the Secure Boot status (review and info panes).
    pub fn secure_boot_note(&self) -> Option<&'static str> {
        match self.secure_boot_state() {
            SecureBootState::Enforced => Some(SECURE_BOOT_ENFORCED_NOTE),
            SecureBootState::Unknown => Some(SECURE_BOOT_UNKNOWN_NOTE),
            SecureBootState::Disabled | SecureBootState::SetupMode => None,
        }
    }
}

#[cfg(not(test))]
fn with_probe<T>(f: impl FnOnce(&mut dyn FirmwareProbe) -> T) -> T {
    f(&mut HostProbe)
}

/// Unit tests never reach the host: detection without an installed fake panics.
#[cfg(test)]
fn with_probe<T>(f: impl FnOnce(&mut dyn FirmwareProbe) -> T) -> T {
    // Keeps the host probe compiled (and linted) in test builds without ever calling it.
    let _ = HostProbe;
    fake::INSTALLED.with(|slot| {
        let mut slot = slot.borrow_mut();
        let probe = slot.as_mut().expect(
            "a unit test probed the host firmware; set secure_boot_override or install a \
             fake with secure_boot::fake::install",
        );
        f(probe)
    })
}

/// Read the firmware through `probe`. Each step that gives no answer falls through to the
/// next: efivars, then `bootctl status`, then `mokutil --sb-state`.
pub(crate) fn probe_firmware(
    probe: &mut dyn FirmwareProbe,
    mount_efivarfs: bool,
    log: &mut Vec<String>,
) -> (SecureBootState, &'static str) {
    if mount_efivarfs {
        ensure_efivarfs_mounted(probe, log);
    }
    let mut efivar = |path: &str| match probe.read_efivar(path) {
        Ok(Some(bytes)) => {
            let value = efivar_bool(&bytes);
            if value.is_none() {
                log.push(format!(
                    "{path} is not a boolean efivar ({} bytes)",
                    bytes.len()
                ));
            }
            value
        }
        Ok(None) => None,
        Err(e) => {
            log.push(format!("cannot read {path}: {e}"));
            None
        }
    };
    let secure_boot = efivar(SECURE_BOOT_EFIVAR);
    let setup_mode = efivar(SETUP_MODE_EFIVAR);
    if let Some(s) = state_from_efivars(secure_boot, setup_mode) {
        return (s, "efivars");
    }
    // bootctl exits non-zero when no ESP is mounted (the usual live-ISO state) yet still
    // prints the firmware section, so stdout is parsed whatever the exit status.
    if let Some(s) = probe
        .run(&BOOTCTL_STATUS)
        .and_then(|out| parse_bootctl_secure_boot(&out.stdout))
    {
        return (s, "bootctl");
    }
    if let Some(s) = probe
        .run(&MOKUTIL_SB_STATE)
        .and_then(|out| parse_mokutil_secure_boot(&out.stdout))
    {
        return (s, "mokutil");
    }
    (SecureBootState::Unknown, "no probe answered")
}

fn ensure_efivarfs_mounted(probe: &mut dyn FirmwareProbe, log: &mut Vec<String>) {
    match probe.efivars_dir() {
        EfivarsDir::Missing | EfivarsDir::Populated => return,
        EfivarsDir::Empty => {}
        EfivarsDir::Unreadable(reason) => {
            log.push(format!(
                "cannot list {EFIVARS_DIR} ({reason}); mounting efivarfs"
            ));
        }
    }
    if let Err(reason) = probe.mount_efivarfs() {
        log.push(format!("mounting efivarfs failed: {reason}"));
    }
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

/// A boolean EFI variable: 4 attribute bytes, then one payload byte that is 0 or 1. Any
/// other shape gives `None`, so detection falls through to the next probe.
pub(crate) fn efivar_bool(bytes: &[u8]) -> Option<bool> {
    match bytes {
        [_, _, _, _, 0] => Some(false),
        [_, _, _, _, 1] => Some(true),
        _ => None,
    }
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

/// A scripted firmware for unit tests.
#[cfg(test)]
pub(crate) mod fake {
    use super::{EfivarsDir, FirmwareProbe, ProbeCommand, ProbeOutput};
    use std::cell::RefCell;
    use std::collections::HashMap;

    #[derive(Debug, Clone)]
    pub(crate) struct FakeFirmware {
        pub dir: EfivarsDir,
        pub efivars: HashMap<&'static str, Vec<u8>>,
        /// Efivars whose read fails with this reason.
        pub efivar_errors: HashMap<&'static str, String>,
        pub outputs: HashMap<&'static str, ProbeOutput>,
        /// Every command run, in order.
        pub ran: Vec<ProbeCommand>,
        pub mount_attempts: usize,
        pub mount_result: Result<(), String>,
    }

    impl Default for FakeFirmware {
        fn default() -> Self {
            Self {
                dir: EfivarsDir::Populated,
                efivars: HashMap::new(),
                efivar_errors: HashMap::new(),
                outputs: HashMap::new(),
                ran: Vec::new(),
                mount_attempts: 0,
                mount_result: Ok(()),
            }
        }
    }

    impl FakeFirmware {
        /// Both efivars as 5-byte variables with these payload values.
        pub fn with_efivars(secure_boot: u8, setup_mode: u8) -> Self {
            let mut f = Self::default();
            f.efivars
                .insert(super::SECURE_BOOT_EFIVAR, vec![6, 0, 0, 0, secure_boot]);
            f.efivars
                .insert(super::SETUP_MODE_EFIVAR, vec![6, 0, 0, 0, setup_mode]);
            f
        }

        pub fn with_output(mut self, program: &'static str, stdout: &str, success: bool) -> Self {
            self.outputs.insert(
                program,
                ProbeOutput {
                    stdout: stdout.into(),
                    success,
                },
            );
            self
        }
    }

    impl FirmwareProbe for FakeFirmware {
        fn efivars_dir(&mut self) -> EfivarsDir {
            self.dir.clone()
        }
        fn mount_efivarfs(&mut self) -> Result<(), String> {
            self.mount_attempts += 1;
            self.mount_result.clone()
        }
        fn read_efivar(&mut self, path: &str) -> Result<Option<Vec<u8>>, String> {
            match self.efivar_errors.get(path) {
                Some(e) => Err(e.clone()),
                None => Ok(self.efivars.get(path).cloned()),
            }
        }
        fn run(&mut self, cmd: &ProbeCommand) -> Option<ProbeOutput> {
            self.ran.push(cmd.clone());
            self.outputs.get(cmd.program).cloned()
        }
    }

    thread_local! {
        pub(super) static INSTALLED: RefCell<Option<FakeFirmware>> = const { RefCell::new(None) };
    }

    /// Answer this thread's detections with `fake` until `take` is called.
    pub(crate) fn install(fake: FakeFirmware) {
        INSTALLED.with(|slot| *slot.borrow_mut() = Some(fake));
    }

    /// Remove the installed fake and return it with what it recorded.
    pub(crate) fn take() -> FakeFirmware {
        INSTALLED.with(|slot| slot.borrow_mut().take().expect("no fake installed"))
    }
}
