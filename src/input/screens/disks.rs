use crate::app::{AppState, Focus, Screen};
use crate::core::storage::planner::StoragePlanner;
use crate::core::storage::{StoragePlan, ValidationError};

pub(crate) fn move_disks_up(app: &mut AppState) {
    if app.current_screen() == Screen::Disks && app.focus == Focus::Content {
        if app.disks_focus_index == 0 {
            app.disks_focus_index = 4;
        } else {
            app.disks_focus_index -= 1;
        }
    }
}
pub(crate) fn move_disks_down(app: &mut AppState) {
    if app.current_screen() == Screen::Disks && app.focus == Focus::Content {
        app.disks_focus_index = (app.disks_focus_index + 1) % 5;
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
        if prev_mode == 0 && app.disks_mode_index != 0 {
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
    } else if app.disks_focus_index == 3 {
        let has_btrfs_root = app.disks_partitions.iter().any(|p| {
            p.role
                .as_deref()
                .map(|r| r.eq_ignore_ascii_case("ROOT"))
                .unwrap_or(false)
                && p.fs.as_deref() == Some("btrfs")
        });
        // Match `preset_available` in `draw_disks` (src/app/disks.rs).
        if app.disks_mode_index == 0 || (app.disks_mode_index == 1 && has_btrfs_root) {
            app.open_btrfs_subvolume_preset_popup();
        }
    } else if app.disks_focus_index == 4 {
        // Validate storage plan before advancing from the Disks screen. Only manual and
        // pre-mounted modes reach this; neither takes a passphrase on a later screen, so a
        // credential error belongs here where the encrypt flag can be changed.
        if app.disks_mode_index == 1 || app.disks_mode_index == 2 {
            match StoragePlanner::compile_with_boot_notice(app) {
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
}
