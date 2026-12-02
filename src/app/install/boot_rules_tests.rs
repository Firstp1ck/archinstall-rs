//! Boot rules: the one UKI compatibility rule (F18) and the enforced Secure Boot refusal (F19).
//! Every state here is set through `firmware_uefi_override` and `secure_boot_override`, or the
//! scripted firmware in `secure_boot::fake`, so the results do not depend on the host's firmware.

use super::flow::InstallGate;
use crate::app::AppState;
use crate::app::secure_boot::fake::{self, FakeFirmware};
use crate::app::secure_boot::{
    BOOTCTL_STATUS, EfivarsDir, MOKUTIL_SB_STATE, SECURE_BOOT_ENFORCED_ISSUE, SETUP_MODE_EFIVAR,
    efivar_bool, parse_bootctl_secure_boot, parse_mokutil_secure_boot, probe_firmware,
    state_from_efivars,
};
use crate::core::services::bootloader::BootloaderService;
use crate::core::services::sysconfig::SysConfigService;
use crate::core::services::system::SystemService;
use crate::core::storage::planner::StoragePlanner;
use crate::core::types::{Focus, PopupKind, Screen, SecureBootState};

const LOADERS: [(usize, &str); 4] = [
    (0, "systemd-boot"),
    (1, "GRUB"),
    (2, "EFISTUB"),
    (3, "Limine"),
];
const STATES: [SecureBootState; 4] = [
    SecureBootState::Enforced,
    SecureBootState::Disabled,
    SecureBootState::SetupMode,
    SecureBootState::Unknown,
];

/// An automatic-mode state that passes every install requirement.
fn ready_state(uefi: bool, bootloader: usize, secure_boot: SecureBootState) -> AppState {
    let mut state = AppState::new(true);
    state.pacman_host_override = Some(crate::app::repos::test_pacman_host());
    state.firmware_uefi_override = Some(uefi);
    state.secure_boot_override = Some(secure_boot);
    state.bootloader_index = bootloader;
    state.disks_selected_device = Some("/dev/archinstall-rs-test-disk".into());
    state.target_lsblk_override = Some(
        r#"{"blockdevices":[{"name":"archinstall-rs-test-disk","path":"/dev/archinstall-rs-test-disk","type":"disk","mountpoints":[null],"children":[]}]}"#
            .into(),
    );
    state.mnt_findmnt_override = Some(String::new());
    state.experience_mode_index = 1;
    state.hostname_value = "host".into();
    state.root_password = "pw".into();
    state.root_password_confirm = "pw".into();
    state.timezone_value = "UTC".into();
    state.users.push(crate::core::types::UserAccount {
        username: "user".into(),
        password: "pw".into(),
        password_hash: None,
        is_sudo: false,
    });
    state
}

#[test]
fn the_gate_refuses_only_enforced_secure_boot_for_every_loader() {
    for (bootloader, name) in LOADERS {
        for sb in STATES {
            let mut state = ready_state(true, bootloader, sb);
            let gate = state.install_gate(true);
            if sb == SecureBootState::Enforced {
                let InstallGate::Blocked(msg) = gate else {
                    panic!("{name} {sb:?}: expected a refusal, got {gate:?}");
                };
                assert!(msg.contains(SECURE_BOOT_ENFORCED_ISSUE), "{name}: {msg}");
                assert!(msg.contains("signs nothing"), "{msg}");
                assert!(
                    msg.contains("Disable Secure Boot in the firmware settings"),
                    "{msg}"
                );
            } else {
                assert_eq!(gate, InstallGate::Proceed, "{name} {sb:?}");
            }
        }
    }
}

#[test]
fn the_gate_detects_secure_boot_again_before_validation() {
    // Keys enrolled after startup: the startup reading is stale and only a fresh probe sees
    // Enforced. The fake answers only detection; `secure_boot_state()` never consults it.
    for stale in [SecureBootState::Disabled, SecureBootState::SetupMode] {
        let mut state = ready_state(true, 0, stale);
        state.secure_boot_override = None;
        state.secure_boot_detected = stale;
        fake::install(FakeFirmware::with_efivars(1, 0));
        let gate = state.install_gate(true);
        fake::take();
        let InstallGate::Blocked(msg) = gate else {
            panic!("stale {stale:?}: expected a refusal, got {gate:?}");
        };
        assert!(msg.contains(SECURE_BOOT_ENFORCED_ISSUE), "{msg}");
        assert_eq!(state.secure_boot_detected, SecureBootState::Enforced);
    }
}

#[test]
fn enforced_secure_boot_is_refused_before_the_network_manager_switch_is_offered() {
    let desktop = |sb| {
        let mut state = ready_state(true, 0, sb);
        state.experience_mode_index = 0;
        state.selected_desktop_envs = ["KDE Plasma".to_string()].into_iter().collect();
        state.network_mode_index = 0;
        assert!(state.active_profile().requires_network_manager());
        state
    };
    let mut state = desktop(SecureBootState::Enforced);
    let gate = state.install_gate(true);
    assert!(
        matches!(&gate, InstallGate::Blocked(msg) if msg.contains(SECURE_BOOT_ENFORCED_ISSUE)),
        "{gate:?}"
    );
    state.start_install();
    assert_eq!(state.popup_kind, Some(PopupKind::Info));
    assert!(
        state
            .popup_items
            .join("\n")
            .contains("Secure Boot is enforced"),
        "{:?}",
        state.popup_items
    );
    assert_eq!(state.network_mode_index, 0, "the network mode is unchanged");

    // Without Secure Boot the switch is still offered first.
    let mut state = desktop(SecureBootState::Disabled);
    assert_eq!(state.install_gate(true), InstallGate::NeedsNetworkManager);
}

#[test]
fn detection_and_the_effective_state_agree_on_bios() {
    for sb in STATES {
        let mut state = ready_state(false, 1, sb);
        state.secure_boot_detected = SecureBootState::Unknown;
        state.detect_secure_boot_state();
        assert_eq!(
            state.secure_boot_detected,
            SecureBootState::Disabled,
            "{sb:?}"
        );
        assert_eq!(state.secure_boot_detected, state.secure_boot_state());
    }
}

#[test]
fn bios_is_never_enforced() {
    for sb in STATES {
        let mut state = ready_state(false, 1, sb);
        assert_eq!(
            state.secure_boot_state(),
            SecureBootState::Disabled,
            "{sb:?}"
        );
        assert_eq!(state.secure_boot_issue(), None);
        assert_eq!(state.install_gate(true), InstallGate::Proceed, "{sb:?}");
        assert_eq!(
            state.secure_boot_status_text(),
            "Not available (BIOS firmware)"
        );
    }
}

#[test]
fn status_text_and_notes_for_each_state() {
    let text = |sb| {
        let state = ready_state(true, 0, sb);
        (state.secure_boot_status_text(), state.secure_boot_note())
    };
    let (enforced, note) = text(SecureBootState::Enforced);
    assert!(enforced.starts_with("Enforced"), "{enforced}");
    assert!(enforced.contains("install refused"), "{enforced}");
    assert_eq!(note, Some("Disable it in the firmware settings."));
    assert_eq!(text(SecureBootState::Disabled), ("Disabled", None));
    let (setup, note) = text(SecureBootState::SetupMode);
    assert!(setup.starts_with("Setup Mode"), "{setup}");
    assert_eq!(note, None);
    let (unknown, note) = text(SecureBootState::Unknown);
    assert_eq!(unknown, "Unknown");
    assert!(
        note.is_some_and(|n| n.contains("enforced") && n.contains("will not boot")),
        "{note:?}"
    );
}

#[test]
fn setup_mode_wins_over_the_secure_boot_variable() {
    assert_eq!(
        state_from_efivars(Some(true), Some(true)),
        Some(SecureBootState::SetupMode)
    );
    assert_eq!(
        state_from_efivars(Some(true), Some(false)),
        Some(SecureBootState::Enforced)
    );
    assert_eq!(
        state_from_efivars(Some(false), None),
        Some(SecureBootState::Disabled)
    );
    assert_eq!(state_from_efivars(None, None), None);
}

#[test]
fn efivars_with_one_variable_missing() {
    // A readable SecureBoot=1 without SetupMode fails closed.
    assert_eq!(
        state_from_efivars(Some(true), None),
        Some(SecureBootState::Enforced)
    );
    assert_eq!(
        state_from_efivars(None, Some(true)),
        Some(SecureBootState::SetupMode)
    );
    assert_eq!(state_from_efivars(None, Some(false)), None);
}

#[test]
fn only_a_five_byte_zero_or_one_efivar_is_a_boolean() {
    assert_eq!(efivar_bool(&[6, 0, 0, 0, 1]), Some(true));
    assert_eq!(efivar_bool(&[6, 0, 0, 0, 0]), Some(false));
    assert_eq!(efivar_bool(&[6, 0, 0, 0]), None, "truncated");
    assert_eq!(efivar_bool(&[]), None, "empty");
    assert_eq!(efivar_bool(&[6, 0, 0, 0, 1, 0]), None, "oversized");
    assert_eq!(efivar_bool(&[6, 0, 0, 0, 2]), None, "value 2");

    // A malformed SecureBoot variable falls through to bootctl instead of reading Disabled.
    let mut fw = FakeFirmware::with_efivars(2, 0).with_output(
        "bootctl",
        "Secure Boot: enabled (user)\n",
        true,
    );
    fw.efivars.insert(SETUP_MODE_EFIVAR, vec![6, 0, 0, 0, 0, 0]);
    assert_eq!(
        probe_firmware(&mut fw, false, &mut Vec::new()),
        (SecureBootState::Enforced, "bootctl")
    );
}

#[test]
fn bootctl_output_counts_when_bootctl_exits_non_zero() {
    // `bootctl status` exits 1 on a live ISO without a mounted ESP but still prints the
    // firmware section.
    let stdout = "System:\n      Firmware: UEFI 2.70\n   Secure Boot: enabled (user)\n\
                  Couldn't find EFI system partition.\n";
    let mut state = AppState::new(true);
    state.firmware_uefi_override = Some(true);
    fake::install(FakeFirmware::default().with_output("bootctl", stdout, false));
    state.detect_secure_boot_state();
    let fw = fake::take();
    assert_eq!(state.secure_boot_detected, SecureBootState::Enforced);
    assert_eq!(fw.ran, vec![BOOTCTL_STATUS]);

    // mokutil likewise, after bootctl gave no Secure Boot line.
    let mut fw = FakeFirmware::default()
        .with_output("bootctl", "Couldn't find EFI system partition.\n", false)
        .with_output("mokutil", "SecureBoot enabled\n", false);
    assert_eq!(
        probe_firmware(&mut fw, false, &mut Vec::new()),
        (SecureBootState::Enforced, "mokutil")
    );
    assert_eq!(fw.ran, vec![BOOTCTL_STATUS, MOKUTIL_SB_STATE]);
}

#[test]
fn probe_commands_run_in_the_c_locale() {
    let mut fw = FakeFirmware::default();
    assert_eq!(
        probe_firmware(&mut fw, false, &mut Vec::new()),
        (SecureBootState::Unknown, "no probe answered")
    );
    assert_eq!(fw.ran.len(), 2);
    for cmd in &fw.ran {
        assert!(cmd.env.contains(&("LC_ALL", "C")), "{cmd:?}");
    }
}

#[test]
fn bootctl_and_mokutil_output_is_classified() {
    let bootctl = |v: &str| {
        parse_bootctl_secure_boot(&format!(
            "System:\n      Firmware: UEFI 2.70 (EDK II 1.00)\n   Secure Boot: {v}\n  TPM2 Support: yes\n"
        ))
    };
    assert_eq!(
        bootctl("disabled (setup)"),
        Some(SecureBootState::SetupMode)
    );
    assert_eq!(bootctl("enabled (user)"), Some(SecureBootState::Enforced));
    assert_eq!(
        bootctl("enabled (deployed)"),
        Some(SecureBootState::Enforced)
    );
    assert_eq!(bootctl("disabled (audit)"), Some(SecureBootState::Disabled));
    assert_eq!(bootctl("disabled"), Some(SecureBootState::Disabled));
    assert_eq!(parse_bootctl_secure_boot("Firmware: n/a\n"), None);

    assert_eq!(
        parse_mokutil_secure_boot("SecureBoot enabled\n"),
        Some(SecureBootState::Enforced)
    );
    assert_eq!(
        parse_mokutil_secure_boot("SecureBoot disabled\nPlatform is in Setup Mode\n"),
        Some(SecureBootState::SetupMode)
    );
    assert_eq!(
        parse_mokutil_secure_boot("SecureBoot disabled\n"),
        Some(SecureBootState::Disabled)
    );
    assert_eq!(
        parse_mokutil_secure_boot("This system doesn't support Secure Boot\n"),
        None
    );
}

#[test]
fn only_a_real_install_mounts_an_empty_efivars_directory() {
    let detect = |dry_run: bool, dir: EfivarsDir| {
        let mut state = AppState::new(dry_run);
        state.firmware_uefi_override = Some(true);
        let mut fw = FakeFirmware::with_efivars(0, 0);
        fw.dir = dir;
        fake::install(fw);
        state.detect_secure_boot_state();
        assert_eq!(state.secure_boot_detected, SecureBootState::Disabled);
        fake::take().mount_attempts
    };
    assert_eq!(detect(true, EfivarsDir::Empty), 0, "dry-run never mounts");
    assert_eq!(detect(false, EfivarsDir::Empty), 1);
    assert_eq!(detect(false, EfivarsDir::Unreadable("EACCES".into())), 1);
    assert_eq!(detect(false, EfivarsDir::Populated), 0);
    assert_eq!(detect(false, EfivarsDir::Missing), 0);
}

#[test]
fn a_failed_efivarfs_mount_is_logged_and_detection_continues() {
    let mut fw = FakeFirmware::default().with_output("bootctl", "Secure Boot: disabled\n", false);
    fw.dir = EfivarsDir::Empty;
    fw.mount_result = Err("mount exited with 32: permission denied".into());
    let mut log = Vec::new();
    assert_eq!(
        probe_firmware(&mut fw, true, &mut log),
        (SecureBootState::Disabled, "bootctl")
    );
    assert!(
        log.iter()
            .any(|l| l.contains("mounting efivarfs failed") && l.contains("permission denied")),
        "{log:?}"
    );

    let mut fw = FakeFirmware {
        dir: EfivarsDir::Unreadable("Permission denied (os error 13)".into()),
        ..FakeFirmware::default()
    };
    let mut log = Vec::new();
    probe_firmware(&mut fw, true, &mut log);
    assert!(
        log.iter()
            .any(|l| l.contains("cannot list") && l.contains("os error 13")),
        "{log:?}"
    );
}

#[test]
fn an_unreadable_efivar_is_logged_and_detection_falls_through() {
    use crate::app::secure_boot::{SECURE_BOOT_EFIVAR, SETUP_MODE_EFIVAR};
    let mut fw =
        FakeFirmware::default().with_output("bootctl", "Secure Boot: enabled (user)\n", false);
    fw.efivar_errors
        .insert(SECURE_BOOT_EFIVAR, "Permission denied (os error 13)".into());
    fw.efivars.insert(SETUP_MODE_EFIVAR, vec![6, 0, 0, 0, 7]);
    let mut log = Vec::new();
    assert_eq!(
        probe_firmware(&mut fw, false, &mut log),
        (SecureBootState::Enforced, "bootctl")
    );
    assert!(
        log.iter().any(|l| l.contains("cannot read")
            && l.contains(SECURE_BOOT_EFIVAR)
            && l.contains("os error 13")),
        "{log:?}"
    );
    assert!(
        log.iter()
            .any(|l| l.contains(SETUP_MODE_EFIVAR) && l.contains("not a boolean")),
        "{log:?}"
    );
}

// F18: the one UKI rule.

#[test]
fn uki_applies_only_on_uefi_without_grub_and_with_the_flag() {
    for uefi in [true, false] {
        for (bootloader, name) in LOADERS {
            for flag in [true, false] {
                let mut state = AppState::new(true);
                state.firmware_uefi_override = Some(uefi);
                state.bootloader_index = bootloader;
                state.uki_enabled = flag;
                assert_eq!(
                    state.uki_applies(),
                    uefi && bootloader != 1 && flag,
                    "uefi={uefi} {name} flag={flag}"
                );
            }
        }
    }
}

fn has_uki_entry(state: &AppState) -> bool {
    state
        .menu_entries
        .iter()
        .any(|e| e.screen == Screen::UnifiedKernelImages)
}

#[test]
fn bios_hides_the_uki_screen_for_every_loader() {
    for (bootloader, name) in LOADERS {
        let mut state = AppState::new(true);
        state.firmware_uefi_override = Some(false);
        state.bootloader_index = bootloader;
        state.update_unified_kernel_images_visibility();
        assert!(!has_uki_entry(&state), "{name}");

        state.firmware_uefi_override = Some(true);
        state.update_unified_kernel_images_visibility();
        assert_eq!(has_uki_entry(&state), bootloader != 1, "{name}");
    }
}

#[test]
fn left_right_on_the_bootloader_screen_refreshes_uki_visibility() {
    let mut state = AppState::new(true);
    state.firmware_uefi_override = Some(true);
    state.bootloader_index = 0;
    state.update_unified_kernel_images_visibility();
    state.selected_index = state
        .menu_entries
        .iter()
        .position(|e| e.screen == Screen::Bootloader)
        .expect("bootloader entry");
    state.focus = Focus::Content;

    state.bootloader_focus_index = 1; // GRUB
    crate::input::screens::bootloader::change_bootloader_value(&mut state, true);
    assert_eq!(state.bootloader_index, 1);
    assert!(!has_uki_entry(&state));
    assert_eq!(state.current_screen(), Screen::Bootloader);

    state.bootloader_focus_index = 3; // Limine
    crate::input::screens::bootloader::change_bootloader_value(&mut state, false);
    assert!(has_uki_entry(&state));
    assert_eq!(state.current_screen(), Screen::Bootloader);
}

#[test]
fn the_uki_toggle_is_never_locked_by_secure_boot() {
    let mut state = AppState::new(true);
    state.firmware_uefi_override = Some(true);
    state.secure_boot_override = Some(SecureBootState::Enforced);
    state.bootloader_index = 2;
    state.uki_enabled = true;
    state.update_unified_kernel_images_visibility();
    state.selected_index = state
        .menu_entries
        .iter()
        .position(|e| e.screen == Screen::UnifiedKernelImages)
        .expect("UKI entry on UEFI EFISTUB");
    state.focus = Focus::Content;
    state.uki_focus_index = 0;
    crate::input::screens::uki::change_uki_value(&mut state, true);
    assert!(!state.uki_enabled);
    crate::input::screens::uki::handle_enter_uki(&mut state);
    assert!(state.uki_enabled);
}

#[test]
fn bios_with_the_uki_flag_builds_no_uki_for_any_loader() {
    for (bootloader, name) in LOADERS {
        let mut state = AppState::new(true);
        state.firmware_uefi_override = Some(false);
        state.disks_selected_device = Some("/dev/sda".into());
        state.bootloader_index = bootloader;
        state.uki_enabled = true;
        let storage = StoragePlanner::compile(&state).expect("auto plan should compile");

        // A dry run looks up every package in the host's repositories (seconds each); the
        // package list is the same without it.
        state.dry_run = false;
        let pacstrap = SystemService::build_pacstrap_plan(&state, &storage)
            .commands
            .join("\n");
        state.dry_run = true;
        assert!(!pacstrap.contains("systemd-ukify"), "{name}: {pacstrap}");

        let sysconfig = SysConfigService::build_plan(&state, &storage)
            .commands
            .iter()
            .map(|c| format!("{c:?}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!sysconfig.contains("default_uki"), "{name}");
        assert!(!sysconfig.contains("/etc/kernel/cmdline"), "{name}");

        let boot = BootloaderService::build_plan(&state, "/dev/sda", &storage)
            .commands
            .join("\n");
        assert!(!boot.contains("EFI/Linux"), "{name}: {boot}");
        if bootloader == 3 {
            assert!(boot.contains("protocol: linux"), "{boot}");
            assert!(!boot.contains("protocol: efi"), "{boot}");
            assert!(boot.contains("limine bios-install /dev/sda"), "{boot}");
        }
    }
}

#[test]
fn uefi_with_the_uki_flag_still_builds_a_uki_for_limine() {
    let mut state = AppState::new(true);
    state.firmware_uefi_override = Some(true);
    state.disks_selected_device = Some("/dev/sda".into());
    state.bootloader_index = 3;
    state.uki_enabled = true;
    let storage = StoragePlanner::compile(&state).expect("auto plan should compile");
    let boot = BootloaderService::build_plan(&state, "/dev/sda", &storage)
        .commands
        .join("\n");
    assert!(boot.contains("protocol: efi"), "{boot}");
}

#[test]
fn uki_summary_says_when_the_flag_is_set_but_not_used() {
    let summary = |uefi: bool, bootloader: usize, flag: bool| {
        let mut state = AppState::new(true);
        state.firmware_uefi_override = Some(uefi);
        state.bootloader_index = bootloader;
        state.uki_enabled = flag;
        state.uki_summary()
    };
    assert_eq!(summary(true, 0, true).as_deref(), Some("Enabled"));
    assert_eq!(summary(true, 3, false).as_deref(), Some("Disabled"));
    assert_eq!(
        summary(true, 1, true).as_deref(),
        Some("Set, not used (GRUB)")
    );
    for bootloader in [0, 2, 3] {
        assert_eq!(
            summary(false, bootloader, true).as_deref(),
            Some("Set, not used (BIOS)")
        );
    }
    assert_eq!(summary(false, 3, false), None);
    assert_eq!(summary(true, 1, false), None);
}

fn review_text(state: &mut AppState) -> String {
    let backend = ratatui::backend::TestBackend::new(160, 80);
    let mut terminal = ratatui::Terminal::new(backend).expect("terminal");
    terminal
        .draw(|f| crate::app::install::draw_install(f, state, f.area()))
        .expect("draw");
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

#[test]
fn the_review_lists_secure_boot_and_an_unused_uki_flag() {
    let mut state = ready_state(false, 3, SecureBootState::Disabled);
    state.uki_enabled = true;
    let text = review_text(&mut state);
    assert!(text.contains("Set, not used (BIOS)"), "{text}");
    assert!(text.contains("Not available (BIOS firmware)"), "{text}");

    let mut state = ready_state(true, 0, SecureBootState::Unknown);
    let text = review_text(&mut state);
    assert!(text.contains("Secure Boot"), "{text}");
    assert!(text.contains("Unknown"), "{text}");
    assert!(text.contains("If enforced,"), "{text}");
}

/// The review's click targets and the header text on their rows, as drawn by the whole app at
/// `width`x`height`. Targets below the bottom row are left out.
fn review_targets(
    state: &mut AppState,
    width: u16,
    height: u16,
) -> Vec<(String, crate::core::types::InstallClickTarget)> {
    use crate::core::types::InstallClickTarget;
    state.selected_index = state
        .menu_entries
        .iter()
        .position(|e| e.screen == Screen::Install)
        .expect("install entry");
    let backend = ratatui::backend::TestBackend::new(width, height);
    let mut terminal = ratatui::Terminal::new(backend).expect("terminal");
    terminal
        .draw(|f| crate::render::draw(f, state))
        .expect("draw");
    let buf = terminal.backend().buffer();
    state
        .install_click_targets
        .iter()
        .filter(|(r, t)| {
            !matches!(t, InstallClickTarget::InstallButton) && r.y < buf.area.height - 1
        })
        .map(|(r, t)| {
            let text: String = (r.x..r.x + r.width)
                .map(|x| buf[(x, r.y)].symbol().to_string())
                .collect();
            (text.trim().to_string(), *t)
        })
        .collect()
}

/// Section headers the review draws; a narrow column may wrap one, so a row holds a prefix.
const REVIEW_HEADERS: [&str; 17] = [
    "Locales",
    "Mirrors & Repositories",
    "Disks",
    "Disk Encryption",
    "Swap",
    "Bootloader",
    "Secure Boot",
    "Unified Kernel Images",
    "System",
    "User Accounts",
    "Experience Packages",
    "Experience Mode",
    "Graphic Drivers",
    "Kernels",
    "Network",
    "Additional Packages",
    "Experience",
];

/// Each review click target sits on the row that shows its header, for each Secure Boot
/// state. At 120x30 the review columns are about 14 cells wide, so the Secure Boot lines
/// (and most others) wrap.
#[test]
fn review_click_targets_land_on_their_headers() {
    let cases = [
        (true, SecureBootState::Enforced),
        (true, SecureBootState::Unknown),
        (true, SecureBootState::SetupMode),
        (false, SecureBootState::Disabled),
    ];
    for (width, height) in [(120, 30), (120, 40), (160, 40)] {
        for (uefi, sb) in cases {
            let mut state = ready_state(uefi, if uefi { 0 } else { 1 }, sb);
            let targets = review_targets(&mut state, width, height);
            let size = format!("{width}x{height} {sb:?}");
            for (text, target) in &targets {
                assert!(
                    !text.is_empty() && REVIEW_HEADERS.iter().any(|h| h.starts_with(text.as_str())),
                    "{size}: target {target:?} points at {text:?}, not a header: {targets:?}"
                );
            }
            if height < 40 {
                continue;
            }
            // Tall enough that the Secure Boot section and the one after it are on screen.
            let sb_at = targets
                .iter()
                .position(|(text, _)| text == "Secure Boot")
                .unwrap_or_else(|| panic!("{size}: no Secure Boot header: {targets:?}"));
            let next = &targets
                .get(sb_at + 1)
                .unwrap_or_else(|| panic!("{size}: no header after Secure Boot: {targets:?}"))
                .0;
            assert!(
                ["Unified", "System"].iter().any(|h| next.starts_with(h)),
                "{size}: the target after Secure Boot points at {next:?}"
            );
        }
    }
}

#[test]
fn loading_a_uki_config_on_bios_warns_that_uki_is_uefi_only() {
    let load = |uefi: bool| {
        let mut app = AppState::new(true);
        app.firmware_uefi_override = Some(uefi);
        app.locales_loaded = true;
        app.mirrors_loaded = true;
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("archinstall-rs.config.toml");
        std::fs::write(
            &path,
            "[bootloader]\nkind = \"limine\"\n[unified_kernel_images]\nenabled = true\n",
        )
        .expect("write config");
        app.load_config_from_path(&path).expect("load config");
        app
    };
    let bios = load(false);
    assert!(bios.uki_enabled, "the flag is kept, it only has no effect");
    assert!(!has_uki_entry(&bios));
    assert!(
        bios.last_load_warnings
            .iter()
            .any(|w| w.contains("UKI applies to UEFI firmware only")),
        "{:?}",
        bios.last_load_warnings
    );
    let uefi = load(true);
    assert!(has_uki_entry(&uefi));
    assert!(
        !uefi
            .last_load_warnings
            .iter()
            .any(|w| w.contains("Unified Kernel Images")),
        "{:?}",
        uefi.last_load_warnings
    );
}
