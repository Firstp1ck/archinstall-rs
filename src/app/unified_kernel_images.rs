use super::{AppState, Focus, MenuEntry, Screen};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};

impl AppState {
    /// Delegates to `update_unified_kernel_images_visibility` so the UKI menu matches the bootloader.
    pub fn init_unified_kernel_images(&mut self) {
        self.update_unified_kernel_images_visibility();
    }

    /// Whether a UKI can be used with the current firmware and bootloader: UEFI and a loader
    /// other than GRUB (systemd-boot, EFISTUB, Limine). A UKI is an EFI executable, so BIOS
    /// cannot run it, and GRUB here boots plain kernels only.
    pub fn uki_offered(&self) -> bool {
        self.is_uefi() && self.bootloader_index != 1
    }

    /// The one UKI rule: a UKI is built and booted only when it is offered and the flag is
    /// set. Menu visibility, config load, packages, presets and boot entries all follow it.
    pub fn uki_applies(&self) -> bool {
        self.uki_enabled && self.uki_offered()
    }

    /// Install summary text for UKI; `None` when the flag is off and UKI is not offered.
    pub fn uki_summary(&self) -> Option<String> {
        if self.uki_offered() {
            Some(
                if self.uki_enabled {
                    "Enabled"
                } else {
                    "Disabled"
                }
                .into(),
            )
        } else if self.uki_enabled {
            let why = if self.is_uefi() { "GRUB" } else { "BIOS" };
            Some(format!("Set, not used ({why})"))
        } else {
            None
        }
    }

    pub fn update_unified_kernel_images_visibility(&mut self) {
        let should_show = self.uki_offered();
        let uki_pos = self
            .menu_entries
            .iter()
            .position(|e| matches!(e.screen, Screen::UnifiedKernelImages));
        if should_show {
            if uki_pos.is_none()
                && let Some(bl_idx) = self
                    .menu_entries
                    .iter()
                    .position(|e| matches!(e.screen, Screen::Bootloader))
            {
                let insert_at = bl_idx + 1;
                self.menu_entries.insert(
                    insert_at,
                    MenuEntry {
                        label: "Unified Kernel Images".into(),
                        content: String::new(),
                        screen: Screen::UnifiedKernelImages,
                    },
                );
                if self.selected_index >= insert_at {
                    self.selected_index += 1;
                    self.list_state.select(Some(self.selected_index));
                }
            }
        } else if let Some(idx) = uki_pos {
            // If currently selected, move selection away first
            if self.selected_index == idx {
                if idx + 1 < self.menu_entries.len() {
                    self.selected_index += 1;
                } else if idx > 0 {
                    self.selected_index -= 1;
                }
                self.list_state.select(Some(self.selected_index));
            }
            self.menu_entries.remove(idx);
            if self.selected_index > idx {
                self.selected_index = self.selected_index.saturating_sub(1);
                self.list_state.select(Some(self.selected_index));
            }
        }
    }
}

pub fn draw_unified_kernel_images(frame: &mut ratatui::Frame, app: &mut AppState, area: Rect) {
    let title = Span::styled(
        "Unified Kernel Images",
        Style::default()
            .fg(Color::Green)
            .add_modifier(Modifier::BOLD),
    );

    let mut lines: Vec<Line> = vec![Line::from(title), Line::from("")];

    let options = vec![(
        "UKI",
        if app.uki_enabled {
            "Enabled"
        } else {
            "Disabled"
        },
        app.uki_focus_index == 0,
    )];

    for (label, value, is_focused_line) in options {
        let is_active_line = is_focused_line && matches!(app.focus, Focus::Content);
        let bullet = if is_focused_line { "▶" } else { " " };
        let bullet_style = if is_active_line {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        let label_style = if is_active_line {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        let value_style = if is_active_line {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        let line = Line::from(vec![
            Span::styled(format!("{bullet} "), bullet_style),
            Span::styled(format!("{label}: "), label_style),
            Span::styled(value.to_string(), value_style),
        ]);
        lines.push(line);
    }

    // Continue
    let continue_style = if app.uki_focus_index == 1 && matches!(app.focus, Focus::Content) {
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
                    Focus::Content => " Desicion Menu (focused) ",
                    _ => " Desicion Menu ",
                }),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(content, area);
}
