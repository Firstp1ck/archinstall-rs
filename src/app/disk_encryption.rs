use serde_json;
use std::process::Command;

use super::AppState;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};

impl AppState {
    #[allow(dead_code)]
    pub fn init_disk_encryption(&mut self) {
        // TODO: Implement encryption password prompts and partition selection UX.
    }

    pub fn disk_encryption_available(&self) -> bool {
        self.disks_mode_index == 0
    }

    /// Manual mode: the screen takes the one passphrase for the partitions marked
    /// "Encrypt with LUKS2?" in the partition editor.
    pub(crate) fn disk_encryption_manual_passphrase(&self) -> bool {
        self.disks_mode_index == 1
    }

    /// Focusable rows of the Disk Encryption screen, `[ Continue ]` last.
    /// Best-effort: type (+ password, confirm, partition with LUKS); manual: password,
    /// confirm; pre-mounted: nothing to set.
    pub(crate) fn diskenc_row_count(&self) -> usize {
        if self.disk_encryption_manual_passphrase() {
            3
        } else if !self.disk_encryption_available() {
            1
        } else if self.disk_encryption_type_index == 1 {
            5
        } else {
            2
        }
    }

    /// What will be encrypted, for the summary and info panels: the automatic root, or each
    /// manual partition marked for encryption as `<mountpoint> (<mapper>)`. Empty when
    /// nothing is encrypted. Pre-mounted volumes are the user's own and listed by the
    /// pre-mounted probe instead.
    pub(crate) fn encrypted_partition_labels(&self) -> Vec<String> {
        match self.disks_mode_index {
            0 if self.disk_encryption_type_index == 1 => {
                vec!["Root partition (automatic, cryptroot)".into()]
            }
            1 => self
                .disks_partitions
                .iter()
                .filter(|spec| spec.encrypt.unwrap_or(false))
                .filter(|spec| match (&spec.name, &self.disks_selected_device) {
                    (Some(spec_device), Some(selected)) => spec_device == selected,
                    _ => true,
                })
                .map(crate::core::storage::planner::manual_encrypted_label)
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Manual mode: whether the passphrase is used, i.e. some partition on the selected
    /// disk is marked for encryption. A passphrase entered earlier is kept (not cleared
    /// behind the user's back) but shown as unused while nothing needs it.
    pub(crate) fn manual_passphrase_in_use(&self) -> bool {
        crate::core::storage::planner::luks_requested(self)
    }

    /// How the Disk Encryption screen shows a passphrase field in manual mode: masked when
    /// it is used, `(not used)` when no partition is marked for encryption.
    pub(crate) fn manual_passphrase_field(&self, value: &str) -> String {
        if self.manual_passphrase_in_use() {
            "*".repeat(value.chars().count())
        } else {
            "(not used: no partition is marked for encryption)".into()
        }
    }

    pub fn open_disk_encryption_type_popup(&mut self) {
        self.popup_kind = Some(super::PopupKind::DiskEncryptionType);
        self.popup_items = vec!["None".into(), "LUKS".into()];
        self.popup_visible_indices = (0..self.popup_items.len()).collect();
        self.popup_selected_visible = self
            .disk_encryption_type_index
            .min(self.popup_items.len().saturating_sub(1));
        self.popup_in_search = false;
        self.popup_search_query.clear();
        self.popup_open = true;
    }

    pub fn open_disk_encryption_password_input(&mut self) {
        self.popup_kind = Some(super::PopupKind::DiskEncryptionPassword);
        self.custom_input_buffer.clear();
        self.popup_items.clear();
        self.popup_visible_indices.clear();
        self.popup_selected_visible = 0;
        self.popup_in_search = false;
        self.popup_search_query.clear();
        self.popup_open = true;
    }

    pub fn open_disk_encryption_password_confirm_input(&mut self) {
        self.popup_kind = Some(super::PopupKind::DiskEncryptionPasswordConfirm);
        self.custom_input_buffer.clear();
        self.popup_items.clear();
        self.popup_visible_indices.clear();
        self.popup_selected_visible = 0;
        self.popup_in_search = false;
        self.popup_search_query.clear();
        self.popup_open = true;
    }

    pub fn open_disk_encryption_partition_list(&mut self) {
        self.popup_kind = Some(super::PopupKind::DiskEncryptionPartitionList);
        let selected_device = self.disks_selected_device.clone();
        self.popup_items = Self::collect_partitions(selected_device.as_deref());
        self.popup_visible_indices = (0..self.popup_items.len()).collect();
        self.popup_selected_visible = 0;
        self.popup_in_search = false;
        self.popup_search_query.clear();
        self.popup_open = true;
    }

    fn collect_partitions(device_filter: Option<&str>) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        if device_filter.is_none() {
            return lines;
        }
        if let Ok(output) = Command::new("lsblk")
            .args(["-J", "-b", "-o", "NAME,PATH,TYPE,SIZE"])
            .output()
            && output.status.success()
        {
            let text = String::from_utf8_lossy(&output.stdout);
            if let Ok(json) = serde_json::from_str::<serde_json::Value>(&text)
                && let Some(blockdevices) = json.get("blockdevices").and_then(|v| v.as_array())
            {
                for dev in blockdevices {
                    if let Some(children) = dev.get("children").and_then(|v| v.as_array()) {
                        for ch in children {
                            let typ = ch.get("type").and_then(|v| v.as_str()).unwrap_or("");
                            if typ != "part" {
                                continue;
                            }
                            let name = ch.get("name").and_then(|v| v.as_str()).unwrap_or("");
                            let path = ch.get("path").and_then(|v| v.as_str()).unwrap_or("");
                            if let Some(filter) = device_filter
                                && !path.starts_with(filter)
                            {
                                continue;
                            }
                            let size_b = ch.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
                            let size = Self::human_bytes(size_b);
                            lines.push(format!("{name:<15} | {path:<20} | {size:<10}"));
                        }
                    }
                }
            }
        }
        lines
    }
}

pub fn draw_disk_encryption(frame: &mut ratatui::Frame, app: &mut AppState, area: Rect) {
    let title = Span::styled(
        "Disk Encryption",
        Style::default()
            .fg(Color::Green)
            .add_modifier(Modifier::BOLD),
    );

    let mut lines: Vec<Line> = vec![Line::from(title), Line::from("")];

    if app.disk_encryption_manual_passphrase() {
        draw_manual_passphrase(frame, app, area, lines);
        return;
    }

    if !app.disk_encryption_available() {
        let notice_style = Style::default().fg(Color::DarkGray);
        lines.push(Line::from(Span::styled(
            "Pre-mounted configuration: nothing to set here.",
            notice_style,
        )));
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "Open LUKS volumes before mounting them at /mnt; the installed system asks for \
             their passphrase at boot.",
            notice_style,
        )));

        lines.push(Line::from(""));
        let continue_style =
            if app.diskenc_focus_index == 0 && matches!(app.focus, super::Focus::Content) {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };
        lines.push(Line::from(Span::styled("[ Continue ]", continue_style)));

        let content = Paragraph::new(lines)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(match app.focus {
                        super::Focus::Content => " Decision Menu (focused) ",
                        _ => " Decision Menu ",
                    }),
            )
            .wrap(Wrap { trim: false });
        frame.render_widget(content, area);
        return;
    }

    let enc_type = match app.disk_encryption_type_index {
        0 => "None",
        _ => "LUKS",
    };

    // Field 0: Encryption Type (always visible)
    let is_focused_line =
        app.diskenc_focus_index == 0 && matches!(app.focus, super::Focus::Content);
    let bullet = if app.diskenc_focus_index == 0 {
        "▶"
    } else {
        " "
    };
    let bullet_style = if is_focused_line {
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::White)
    };
    let label_style = if is_focused_line {
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::White)
    };
    let value_style = if is_focused_line {
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::White)
    };
    lines.push(Line::from(vec![
        Span::styled(format!("{bullet} "), bullet_style),
        Span::styled("Encryption Type: ", label_style),
        Span::styled(enc_type.to_string(), value_style),
    ]));

    // If LUKS selected, show password, confirm, and partition selector
    if app.disk_encryption_type_index == 1 {
        // Password
        let idx = 1;
        let is_act = app.diskenc_focus_index == idx && matches!(app.focus, super::Focus::Content);
        let bullet_style = if is_act {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        let label_style = if is_act {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        let value_style = if is_act {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        let masked = "*".repeat(app.disk_encryption_password.chars().count());
        lines.push(Line::from(vec![
            Span::styled(
                format!(
                    "{} ",
                    if app.diskenc_focus_index == idx {
                        "▶"
                    } else {
                        " "
                    }
                ),
                bullet_style,
            ),
            Span::styled("Password: ", label_style),
            Span::styled(masked, value_style),
        ]));

        // Confirm Password
        let idx = 2;
        let is_act = app.diskenc_focus_index == idx && matches!(app.focus, super::Focus::Content);
        let bullet_style = if is_act {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        let label_style = if is_act {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        let value_style = if is_act {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        let masked = "*".repeat(app.disk_encryption_password_confirm.chars().count());
        lines.push(Line::from(vec![
            Span::styled(
                format!(
                    "{} ",
                    if app.diskenc_focus_index == idx {
                        "▶"
                    } else {
                        " "
                    }
                ),
                bullet_style,
            ),
            Span::styled("Confirm Password: ", label_style),
            Span::styled(masked, value_style),
        ]));

        // Partition selector
        let idx = 3;
        let is_act = app.diskenc_focus_index == idx && matches!(app.focus, super::Focus::Content);
        let is_auto = app.disks_mode_index == 0;
        let bullet_style = if is_act {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        let label_style = if is_act {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        let value_style = if is_auto {
            Style::default().fg(Color::DarkGray)
        } else if is_act {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        let part = if is_auto {
            "Root partition (automatic)".to_string()
        } else {
            app.disk_encryption_selected_partition
                .clone()
                .unwrap_or_else(|| "(none)".into())
        };
        lines.push(Line::from(vec![
            Span::styled(
                format!(
                    "{} ",
                    if app.diskenc_focus_index == idx {
                        "▶"
                    } else {
                        " "
                    }
                ),
                bullet_style,
            ),
            Span::styled("Partition: ", label_style),
            Span::styled(part, value_style),
        ]));
    }

    // Continue
    let continue_index = if app.disk_encryption_type_index == 1 {
        4
    } else {
        1
    };
    let continue_style = if app.diskenc_focus_index == continue_index
        && matches!(app.focus, super::Focus::Content)
    {
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::White)
    };
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled("[ Continue ]", continue_style)));

    let content = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(match app.focus {
                    super::Focus::Content => " Desicion Menu (focused) ",
                    _ => " Desicion Menu ",
                }),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(content, area);
}

/// Manual mode: passphrase and confirmation for every partition marked for encryption.
fn draw_manual_passphrase(
    frame: &mut ratatui::Frame,
    app: &AppState,
    area: Rect,
    mut lines: Vec<Line<'static>>,
) {
    let focused = matches!(app.focus, super::Focus::Content);
    let row_style = |idx: usize| {
        if focused && app.diskenc_focus_index == idx {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        }
    };
    let bullet = |idx: usize| {
        if app.diskenc_focus_index == idx {
            "▶ "
        } else {
            "  "
        }
    };
    let notice_style = Style::default().fg(Color::DarkGray);

    let marked = app.encrypted_partition_labels();
    if marked.is_empty() {
        lines.push(Line::from(Span::styled(
            "No partition is marked for encryption. Mark ROOT or OTHER partitions with \
             \"Encrypt with LUKS2?\" in the Disk Partitioning editor.",
            notice_style,
        )));
    } else {
        lines.push(Line::from(Span::styled(
            "Encrypted with LUKS2 (one passphrase for all, asked at boot):",
            notice_style,
        )));
        for label in marked {
            lines.push(Line::from(Span::styled(
                format!("  - {label}"),
                notice_style,
            )));
        }
    }
    lines.push(Line::from(""));

    for (idx, label, value) in [
        (0, "Password: ", &app.disk_encryption_password),
        (
            1,
            "Confirm Password: ",
            &app.disk_encryption_password_confirm,
        ),
    ] {
        let style = row_style(idx);
        lines.push(Line::from(vec![
            Span::styled(bullet(idx), style),
            Span::styled(label, style),
            Span::styled(app.manual_passphrase_field(value), style),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled("[ Continue ]", row_style(2))));

    let content = Paragraph::new(lines)
        .block(Block::default().borders(Borders::ALL).title(if focused {
            " Desicion Menu (focused) "
        } else {
            " Desicion Menu "
        }))
        .wrap(Wrap { trim: false });
    frame.render_widget(content, area);
}

#[cfg(test)]
mod tests {
    use crate::app::AppState;
    use crate::core::types::DiskPartitionSpec;

    fn manual(encrypt: bool, mountpoint: Option<&str>, role: &str) -> AppState {
        let mut app = AppState::new(true);
        app.disks_mode_index = 1;
        app.disks_selected_device = Some("/dev/vda".into());
        app.disks_partitions = vec![DiskPartitionSpec {
            name: Some("/dev/vda".into()),
            role: Some(role.into()),
            fs: Some("ext4".into()),
            mountpoint: mountpoint.map(Into::into),
            encrypt: Some(encrypt),
            ..Default::default()
        }];
        app.disk_encryption_password = "secret".into();
        app.disk_encryption_password_confirm = "secret".into();
        app
    }

    fn screen(app: &mut AppState) -> String {
        let backend = ratatui::backend::TestBackend::new(100, 20);
        let mut terminal = ratatui::Terminal::new(backend).expect("terminal");
        terminal
            .draw(|f| super::draw_disk_encryption(f, app, f.area()))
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
    fn encrypted_partition_labels_never_invent_a_mapper() {
        assert_eq!(
            manual(true, None, "ROOT").encrypted_partition_labels(),
            ["/ (cryptroot)"]
        );
        assert_eq!(
            manual(true, Some("/home"), "OTHER").encrypted_partition_labels(),
            ["/home (crypt-home)"]
        );
        for mountpoint in [None, Some(""), Some("/my disk"), Some("/x/../y")] {
            let labels = manual(true, mountpoint, "OTHER").encrypted_partition_labels();
            assert_eq!(
                labels,
                ["OTHER partition (no valid mountpoint)"],
                "{mountpoint:?}"
            );
        }
    }

    #[test]
    fn a_passphrase_nothing_needs_is_shown_as_unused_and_kept() {
        let mut app = manual(false, Some("/home"), "OTHER");
        let text = screen(&mut app);
        assert!(text.contains("(not used: no partition is marked"), "{text}");
        assert!(!text.contains("******"), "{text}");
        assert_eq!(app.disk_encryption_password, "secret");

        let mut app = manual(true, Some("/home"), "OTHER");
        let text = screen(&mut app);
        assert!(text.contains("Password: ******"), "{text}");
    }
}
