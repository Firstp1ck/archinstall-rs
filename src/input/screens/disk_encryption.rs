use crate::app::{AppState, Focus, Screen};

pub(crate) fn move_diskenc_up(app: &mut AppState) {
    if app.current_screen() != Screen::DiskEncryption || app.focus != Focus::Content {
        return;
    }
    let max = app.diskenc_row_count();
    if app.diskenc_focus_index == 0 || app.diskenc_focus_index >= max {
        app.diskenc_focus_index = max - 1;
    } else {
        app.diskenc_focus_index -= 1;
    }
}
pub(crate) fn move_diskenc_down(app: &mut AppState) {
    if app.current_screen() != Screen::DiskEncryption || app.focus != Focus::Content {
        return;
    }
    let max = app.diskenc_row_count();
    app.diskenc_focus_index = (app.diskenc_focus_index + 1) % max;
}
pub(crate) fn change_diskenc_value(app: &mut AppState, next: bool) {
    if app.current_screen() != Screen::DiskEncryption || app.focus != Focus::Content {
        return;
    }
    if !app.disk_encryption_available() {
        return;
    }
    if app.diskenc_focus_index == 0 {
        let mut idx = app.disk_encryption_type_index;
        if next {
            idx = (idx + 1) % 2;
        } else {
            idx = (idx + 2 - 1) % 2;
        }
        app.disk_encryption_type_index = idx;
        if idx == 1 && app.disks_mode_index == 0 {
            app.disk_encryption_selected_partition = Some("Root partition (automatic)".into());
        } else if idx == 0 {
            app.disk_encryption_selected_partition = None;
        }
    }
}

pub(crate) fn handle_enter_diskenc(app: &mut AppState) {
    if app.disk_encryption_manual_passphrase() {
        match app.diskenc_focus_index {
            0 => app.open_disk_encryption_password_input(),
            1 => app.open_disk_encryption_password_confirm_input(),
            _ => super::common::advance(app),
        }
        return;
    }
    if !app.disk_encryption_available() {
        super::common::advance(app);
        return;
    }
    let continue_index = app.diskenc_row_count() - 1;
    if app.diskenc_focus_index == 0 {
        app.open_disk_encryption_type_popup();
    } else if app.disk_encryption_type_index == 1 {
        match app.diskenc_focus_index {
            1 => app.open_disk_encryption_password_input(),
            2 => app.open_disk_encryption_password_confirm_input(),
            3 => app.open_info_popup(
                "Best-effort mode encrypts the root partition automatically.".into(),
            ),
            idx if idx == continue_index => super::common::advance(app),
            _ => {}
        }
    } else if app.diskenc_focus_index == continue_index {
        super::common::advance(app);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::types::DiskPartitionSpec;

    fn on_disk_encryption(mode: usize) -> AppState {
        let mut app = AppState::new(true);
        app.selected_index = app
            .menu_entries
            .iter()
            .position(|e| e.screen == Screen::DiskEncryption)
            .expect("Disk Encryption entry");
        app.focus = Focus::Content;
        app.disks_mode_index = mode;
        app
    }

    #[test]
    fn manual_mode_offers_passphrase_confirm_and_continue_only() {
        let mut app = on_disk_encryption(1);
        assert_eq!(app.diskenc_row_count(), 3);
        handle_enter_diskenc(&mut app);
        assert_eq!(
            app.popup_kind,
            Some(crate::core::types::PopupKind::DiskEncryptionPassword)
        );
        app.close_popup();
        move_diskenc_down(&mut app);
        handle_enter_diskenc(&mut app);
        assert_eq!(
            app.popup_kind,
            Some(crate::core::types::PopupKind::DiskEncryptionPasswordConfirm)
        );
        app.close_popup();
        move_diskenc_down(&mut app);
        let screen = app.selected_index;
        handle_enter_diskenc(&mut app);
        assert_eq!(app.selected_index, screen + 1, "row 2 is Continue");
        // The type selector of best-effort mode does nothing here.
        app.selected_index = screen;
        app.diskenc_focus_index = 0;
        change_diskenc_value(&mut app, true);
        assert_eq!(app.disk_encryption_type_index, 0);
    }

    #[test]
    fn manual_mode_lists_the_marked_partitions_with_their_mappers() {
        let mut app = on_disk_encryption(1);
        app.disks_selected_device = Some("/dev/vda".into());
        let part = |mp: &str, encrypt| DiskPartitionSpec {
            name: Some("/dev/vda".into()),
            role: Some(if mp == "/" { "ROOT" } else { "OTHER" }.into()),
            mountpoint: Some(mp.into()),
            encrypt: Some(encrypt),
            ..Default::default()
        };
        app.disks_partitions = vec![part("/", true), part("/srv", false), part("/home/", true)];
        assert_eq!(
            app.encrypted_partition_labels(),
            ["/ (cryptroot)", "/home (crypt-home)"]
        );
    }

    #[test]
    fn best_effort_rows_are_unchanged() {
        let mut app = on_disk_encryption(0);
        assert_eq!(app.diskenc_row_count(), 2);
        app.disk_encryption_type_index = 1;
        assert_eq!(app.diskenc_row_count(), 5);
        assert_eq!(on_disk_encryption(2).diskenc_row_count(), 1);
    }
}
