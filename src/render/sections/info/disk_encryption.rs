use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};

use crate::app::AppState;

pub(super) fn render(frame: &mut Frame, app: &mut AppState, area: Rect) {
    let mut info_lines = vec![Line::from(Span::styled(
        "Info",
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    ))];

    let set_label = |value: &str| {
        if app.disk_encryption_manual_passphrase() && !app.manual_passphrase_in_use() {
            "(not used)"
        } else if value.is_empty() {
            "(not set)"
        } else {
            "(set)"
        }
    };
    if app.disk_encryption_manual_passphrase() {
        info_lines.push(Line::from("Disk mode: Manual Partitioning"));
        let encrypted = app.encrypted_partition_labels();
        if encrypted.is_empty() {
            info_lines.push(Line::from("No partition is marked for encryption."));
        } else {
            info_lines.push(Line::from("Encrypted with LUKS2:"));
            for label in encrypted {
                info_lines.push(Line::from(format!("- {label}")));
            }
        }
        info_lines.push(Line::from(format!(
            "Password: {}",
            set_label(&app.disk_encryption_password)
        )));
        info_lines.push(Line::from(format!(
            "Confirm: {}",
            set_label(&app.disk_encryption_password_confirm)
        )));
    } else if !app.disk_encryption_available() {
        info_lines.push(Line::from("Disk mode: Pre-mounted configuration"));
        info_lines.push(Line::from(""));
        info_lines.push(Line::from("Open LUKS volumes yourself before mounting"));
        info_lines.push(Line::from("them at /mnt; the installer writes"));
        info_lines.push(Line::from("crypttab and boot options for them."));
    } else {
        let enc_type = if app.disk_encryption_type_index == 1 {
            "LUKS"
        } else {
            "None"
        };
        info_lines.push(Line::from(format!("Type: {enc_type}")));
        if app.disk_encryption_type_index == 1 {
            let pwd_set = if app.disk_encryption_password.is_empty() {
                "(not set)"
            } else {
                "(set)"
            };
            let pwd_conf = if app.disk_encryption_password_confirm.is_empty() {
                "(not set)"
            } else {
                "(set)"
            };
            info_lines.push(Line::from(format!("Password: {pwd_set}")));
            info_lines.push(Line::from(format!("Confirm: {pwd_conf}")));
            let part = app
                .disk_encryption_selected_partition
                .clone()
                .unwrap_or_else(|| "(none)".into());
            info_lines.push(Line::from(format!("Partition: {part}")));
        }
    }

    let mut desc_lines = vec![Line::from(Span::styled(
        "Description",
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    ))];
    desc_lines.push(Line::from("Disk encryption protects data by converting the contents of a drive into unreadable code, accessible only with a key or password. This ensures sensitive information remains secure even if the device is lost or stolen, safeguarding system and user data against unauthorized access."));

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(45), Constraint::Percentage(55)])
        .split(area);

    let description = Paragraph::new(desc_lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Description "),
        )
        .wrap(Wrap { trim: true });
    frame.render_widget(description, chunks[0]);

    let info = Paragraph::new(info_lines)
        .block(Block::default().borders(Borders::ALL).title(" Info "))
        .wrap(Wrap { trim: true });
    frame.render_widget(info, chunks[1]);
}

#[cfg(test)]
mod tests {
    use crate::app::AppState;
    use crate::core::types::DiskPartitionSpec;

    fn info_text(encrypt: bool) -> String {
        let mut app = AppState::new(true);
        app.disks_mode_index = 1;
        app.disks_selected_device = Some("/dev/vda".into());
        app.disks_partitions = vec![DiskPartitionSpec {
            name: Some("/dev/vda".into()),
            role: Some("OTHER".into()),
            fs: Some("ext4".into()),
            mountpoint: Some("/home".into()),
            encrypt: Some(encrypt),
            ..Default::default()
        }];
        app.disk_encryption_password = "secret".into();
        app.disk_encryption_password_confirm = "secret".into();
        let backend = ratatui::backend::TestBackend::new(200, 40);
        let mut terminal = ratatui::Terminal::new(backend).expect("terminal");
        terminal
            .draw(|f| super::render(f, &mut app, f.area()))
            .expect("draw");
        let buf = terminal.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
                    + "\n"
            })
            .collect()
    }

    #[test]
    fn a_stored_passphrase_nothing_needs_is_reported_as_unused() {
        let unused = info_text(false);
        assert!(unused.contains("Password: (not used)"), "{unused}");
        assert!(unused.contains("Confirm: (not used)"), "{unused}");
        let used = info_text(true);
        assert!(used.contains("Password: (set)"), "{used}");
        assert!(used.contains("- /home (crypt-home)"), "{used}");
    }
}
