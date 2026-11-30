use crate::app::{AppState, Focus, Screen};
use crate::core::storage::planner::{StoragePlanner, luks_credentials_error};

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
            match StoragePlanner::compile(app) {
                Ok(plan) => {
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
                    app.open_info_popup(format!(
                        "Pre-mounted mode: detected {} mount(s):\n{}",
                        plan.mounts.len(),
                        mount_summary.join("\n")
                    ));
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
        // Validate storage plan before advancing from the Disks screen. The LUKS passphrase
        // is entered on the later Disk Encryption screen, so it must not block this step.
        if app.disks_mode_index == 1 || app.disks_mode_index == 2 {
            let luks_issue = luks_credentials_error(app);
            let layout_errors: Vec<String> = match StoragePlanner::compile(app) {
                Ok(_) => Vec::new(),
                Err(errors) => errors
                    .into_iter()
                    .filter(|e| Some(e) != luks_issue.as_ref())
                    .map(|e| e.message)
                    .collect(),
            };
            if !layout_errors.is_empty() {
                let msg = layout_errors.join("\n- ");
                app.open_info_popup(format!("Partition layout issues:\n- {msg}"));
                return;
            }
        }
        super::common::advance(app);
    }
}
