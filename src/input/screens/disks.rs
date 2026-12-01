use crate::app::disks::{
    DISKS_ROW_BTRFS_PRESET, DISKS_ROW_CONTINUE, DISKS_ROW_COUNT, DISKS_ROW_ROOT_FS,
};
use crate::app::{AppState, Focus, Screen};
use crate::core::storage::planner::StoragePlanner;
use crate::core::storage::{StoragePlan, ValidationError};

pub(crate) fn move_disks_up(app: &mut AppState) {
    if app.current_screen() == Screen::Disks && app.focus == Focus::Content {
        if app.disks_focus_index == 0 {
            app.disks_focus_index = DISKS_ROW_COUNT - 1;
        } else {
            app.disks_focus_index -= 1;
        }
    }
}
pub(crate) fn move_disks_down(app: &mut AppState) {
    if app.current_screen() == Screen::Disks && app.focus == Focus::Content {
        app.disks_focus_index = (app.disks_focus_index + 1) % DISKS_ROW_COUNT;
    }
}
pub(crate) fn change_disks_value(app: &mut AppState, _next: bool) {
    if app.current_screen() == Screen::Disks && app.focus == Focus::Content {
        // Selecting a partitioning mode should happen explicitly on Enter.
        // Left/Right on this screen do not implicitly change the selected mode.
    }
}

pub(crate) fn handle_enter_disks(app: &mut AppState) {
    if app.disks_focus_index <= 2 {
        let prev_mode = app.disks_mode_index;
        app.disks_mode_index = app.disks_focus_index;
        if app.disks_mode_index == 2 {
            app.refresh_pre_mounted_probe_cache();
        }
        // The passphrase belongs to the volumes of one mode (the automatic root or the
        // partitions marked in manual mode), so any mode change clears it.
        if prev_mode != app.disks_mode_index {
            app.disk_encryption_type_index = 0;
            app.disk_encryption_password.clear();
            app.disk_encryption_password_confirm.clear();
            app.disk_encryption_selected_partition = None;
            app.diskenc_focus_index = 0;
        }
        if app.disks_mode_index == 0 || app.disks_mode_index == 1 {
            app.open_disks_device_list();
        } else if app.disks_mode_index == 2 {
            match StoragePlanner::compile_with_boot_notice(app) {
                Ok((plan, notice)) => {
                    let summary = pre_mounted_summary(&plan, notice.as_ref());
                    app.open_info_popup(summary);
                }
                Err(errors) => {
                    let msg = errors
                        .iter()
                        .map(|e| e.message.as_str())
                        .collect::<Vec<_>>()
                        .join("\n- ");
                    app.open_info_popup(format!("Pre-mounted mode validation failed:\n- {msg}"));
                }
            }
        }
    } else if app.disks_focus_index == DISKS_ROW_ROOT_FS {
        // Manual mode sets the filesystem per partition; pre-mounted mode creates none.
        if app.disks_mode_index == 0 {
            app.open_auto_root_filesystem_popup();
        }
    } else if app.disks_focus_index == DISKS_ROW_BTRFS_PRESET {
        if app.btrfs_preset_available() {
            app.open_btrfs_subvolume_preset_popup();
        }
    } else if app.disks_focus_index == DISKS_ROW_CONTINUE {
        // Validate the layout before advancing from the Disks screen. Only manual and
        // pre-mounted modes reach this. The passphrase is not checked here: manual mode sets
        // it on the Disk Encryption screen, which comes next, and pre-mounted mode needs none.
        if app.disks_mode_index == 1 || app.disks_mode_index == 2 {
            match StoragePlanner::compile_layout_with_boot_notice(app) {
                Ok((_, notice)) => {
                    super::common::advance(app);
                    if let Some(notice) = notice {
                        app.open_info_popup(boot_notice_text(&notice));
                    }
                }
                Err(errors) => {
                    let msg = errors
                        .into_iter()
                        .map(|e| e.message)
                        .collect::<Vec<_>>()
                        .join("\n- ");
                    app.open_info_popup(format!("Partition layout issues:\n- {msg}"));
                }
            }
            return;
        }
        super::common::advance(app);
    }
}

fn boot_notice_text(notice: &ValidationError) -> String {
    format!(
        "Note for the current Bootloader/UKI selection:\n{}\nInstall refuses this combination \
         until the selection or the ESP mountpoint changes.",
        notice.message
    )
}

fn pre_mounted_summary(plan: &StoragePlan, notice: Option<&ValidationError>) -> String {
    let mount_summary: Vec<String> = plan
        .mounts
        .iter()
        .map(|m| {
            if m.is_swap {
                format!("  swap: {}", m.source)
            } else {
                format!("  {} -> {} ({})", m.source, m.target, m.fstype)
            }
        })
        .collect();
    let mut text = format!(
        "Pre-mounted mode: detected {} mount(s):\n{}",
        plan.mounts.len(),
        mount_summary.join("\n")
    );
    if let Some(notice) = notice {
        text.push_str("\n\n");
        text.push_str(&boot_notice_text(notice));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::storage::{PlannedMount, StorageMode};

    fn plan_with_esp_at(target: &str) -> StoragePlan {
        let mount = |source: &str, target: &str, fstype: &str| PlannedMount {
            source: source.into(),
            target: target.into(),
            fstype: fstype.into(),
            options: vec![],
            is_swap: false,
            subvolume: None,
        };
        StoragePlan {
            devices: vec![],
            mounts: vec![
                mount("/dev/vda2", "/mnt", "ext4"),
                mount("/dev/vda1", target, "vfat"),
            ],
            mode: StorageMode::PreMounted,
            existing_luks: Vec::new(),
            stacks: vec![],
        }
    }

    #[test]
    fn pre_mounted_summary_lists_mounts_and_appends_the_boot_notice() {
        let plan = plan_with_esp_at("/mnt/efi");
        let mut state = AppState::new(true);
        state.firmware_uefi_override = Some(true);
        let notice = crate::core::storage::planner::boot_layout_error(&state, &plan)
            .expect("default systemd-boot without UKI conflicts with an ESP at /efi");
        let text = pre_mounted_summary(&plan, Some(&notice));
        assert!(
            text.starts_with("Pre-mounted mode: detected 2 mount(s):"),
            "{text}"
        );
        assert!(text.contains("/dev/vda1 -> /mnt/efi (vfat)"), "{text}");
        assert!(text.contains("systemd-boot without UKI"), "{text}");
        assert!(!text.contains("validation failed"), "{text}");

        state.bootloader_index = 1;
        assert!(crate::core::storage::planner::boot_layout_error(&state, &plan).is_none());
        let plain = pre_mounted_summary(&plan, None);
        assert!(!plain.contains("Note for"), "{plain}");
    }

    #[test]
    fn any_mode_change_clears_the_passphrase() {
        for (from, to) in [(0, 1), (1, 0), (1, 2), (2, 1)] {
            let mut app = AppState::new(true);
            app.disks_mode_index = from;
            app.disk_encryption_password = "pass".into();
            app.disk_encryption_password_confirm = "pass".into();
            app.disks_focus_index = to;
            handle_enter_disks(&mut app);
            assert!(
                app.disk_encryption_password.is_empty()
                    && app.disk_encryption_password_confirm.is_empty(),
                "{from} -> {to}"
            );
        }
        let mut app = AppState::new(true);
        app.disks_mode_index = 1;
        app.disk_encryption_password = "pass".into();
        app.disks_focus_index = 1;
        handle_enter_disks(&mut app);
        assert_eq!(
            app.disk_encryption_password, "pass",
            "re-choosing manual keeps it"
        );
    }

    fn auto_state() -> AppState {
        let mut state = AppState::new(true);
        state.disks_mode_index = 0;
        state
    }

    /// Picks `fs` in the open root-filesystem popup the way a user does: move, then Enter.
    fn choose_in_popup(state: &mut AppState, fs: crate::core::storage::AutoRootFilesystem) {
        use crate::core::storage::AutoRootFilesystem;
        use crossterm::event::KeyCode;
        let row = AutoRootFilesystem::ALL
            .iter()
            .position(|f| *f == fs)
            .unwrap();
        while state.popup_selected_visible < row {
            crate::input::popup::handle_popup_keys(state, KeyCode::Down);
        }
        crate::input::popup::handle_popup_keys(state, KeyCode::Enter);
    }

    #[test]
    fn root_filesystem_row_selects_the_auto_root_in_automatic_mode_only() {
        use crate::core::storage::AutoRootFilesystem;
        let mut state = auto_state();
        state.auto_root_filesystem = AutoRootFilesystem::Ext4;
        state.disks_focus_index = DISKS_ROW_ROOT_FS;
        handle_enter_disks(&mut state);
        assert_eq!(
            state.popup_kind,
            Some(crate::core::types::PopupKind::AutoRootFilesystem)
        );
        assert_eq!(state.popup_items, ["btrfs", "ext4", "xfs"]);
        assert_eq!(
            state.popup_selected_visible, 1,
            "opens on the current choice"
        );
        choose_in_popup(&mut state, AutoRootFilesystem::Xfs);
        assert!(!state.popup_open);
        assert_eq!(state.auto_root_filesystem, AutoRootFilesystem::Xfs);

        for mode in [1, 2] {
            let mut state = auto_state();
            state.disks_mode_index = mode;
            state.disks_focus_index = DISKS_ROW_ROOT_FS;
            handle_enter_disks(&mut state);
            assert!(!state.popup_open, "mode {mode}");
        }
    }

    #[test]
    fn btrfs_subvolume_row_needs_a_btrfs_root() {
        use crate::core::storage::AutoRootFilesystem;
        for (fs, available) in [
            (AutoRootFilesystem::Btrfs, true),
            (AutoRootFilesystem::Ext4, false),
            (AutoRootFilesystem::Xfs, false),
        ] {
            let mut state = auto_state();
            state.auto_root_filesystem = fs;
            assert_eq!(state.btrfs_preset_available(), available, "{fs:?}");
            state.disks_focus_index = DISKS_ROW_BTRFS_PRESET;
            handle_enter_disks(&mut state);
            assert_eq!(state.popup_open, available, "{fs:?}");
        }

        // Manual mode follows its ROOT partition, not the automatic choice.
        let mut state = auto_state();
        state.disks_mode_index = 1;
        state.auto_root_filesystem = AutoRootFilesystem::Btrfs;
        assert!(!state.btrfs_preset_available());
        state
            .disks_partitions
            .push(crate::core::types::DiskPartitionSpec {
                role: Some("ROOT".into()),
                fs: Some("btrfs".into()),
                ..Default::default()
            });
        state.auto_root_filesystem = AutoRootFilesystem::Xfs;
        assert!(state.btrfs_preset_available());
    }

    #[test]
    fn focus_cycles_through_every_disks_row() {
        let mut state = auto_state();
        state.focus = Focus::Content;
        while state.current_screen() != Screen::Disks {
            state.selected_index += 1;
        }
        let mut seen = vec![state.disks_focus_index];
        for _ in 1..DISKS_ROW_COUNT {
            move_disks_down(&mut state);
            seen.push(state.disks_focus_index);
        }
        assert_eq!(seen, (0..DISKS_ROW_COUNT).collect::<Vec<_>>());
        move_disks_down(&mut state);
        assert_eq!(state.disks_focus_index, 0);
        move_disks_up(&mut state);
        assert_eq!(state.disks_focus_index, DISKS_ROW_CONTINUE);
    }
}
