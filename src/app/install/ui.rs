use crate::core::active_profile::TypePackages;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};

use crate::app::{AppState, Focus, Screen};

pub fn draw_install(frame: &mut ratatui::Frame, app: &mut AppState, area: Rect) {
    // Reset click targets for this render
    app.install_click_targets.clear();
    let uki_offered = app.uki_offered();
    // If installation is running (or has progress data), render a two-pane progress UI
    if app.install_running || !app.install_section_titles.is_empty() {
        // Make left pane wider (40 cols) and right pane narrower during installation
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(40), Constraint::Min(10)])
            .split(area);

        // Left: overall progress by sections
        let mut left_lines: Vec<Line> = Vec::new();
        left_lines.push(Line::from(Span::styled(
            "Overall Progress",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )));
        left_lines.push(Line::from(""));
        for (idx, title) in app.install_section_titles.iter().enumerate() {
            let is_done = app.install_section_done.get(idx).copied().unwrap_or(false);
            let is_current = app.install_current_section == Some(idx) && !is_done;
            let marker = if is_done {
                "[x]"
            } else if is_current {
                "[>]"
            } else {
                "[ ]"
            };
            let style = if is_current {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else if is_done {
                Style::default().fg(Color::Green)
            } else {
                Style::default().fg(Color::White)
            };
            left_lines.push(Line::from(vec![
                Span::styled(format!("{marker} "), style),
                Span::styled(title.clone(), style),
            ]));
        }
        let left_block = Block::default()
            .borders(Borders::ALL)
            .title(app.install_status_title());
        let left_par = Paragraph::new(left_lines)
            .block(left_block)
            .wrap(Wrap { trim: false });
        frame.render_widget(left_par, cols[0]);

        // Right: live command output
        let right_block = Block::default()
            .borders(Borders::ALL)
            .title(" Command output ");
        let inner_right = right_block.inner(cols[1]);
        frame.render_widget(right_block, cols[1]);
        let max_visible = inner_right.height.saturating_sub(1) as usize;
        let start = app.install_log.len().saturating_sub(max_visible);
        let visible_lines = &app.install_log[start..];
        let right_par = Paragraph::new(visible_lines.join("\n")).wrap(Wrap { trim: false });
        frame.render_widget(right_par, inner_right);
        return;
    }

    let title_span = Span::styled(
        "Install",
        Style::default()
            .fg(Color::Green)
            .add_modifier(Modifier::BOLD),
    );

    let mut sections: Vec<(String, Vec<Line>)> = Vec::new();
    sections.push(("".into(), vec![Line::from(title_span), Line::from("")]));

    let locales_items = vec![
        format!("Keyboard: {}", app.current_keyboard_layout()),
        format!("Language: {}", app.current_locale_language()),
        format!("Encoding: {}", app.current_locale_encoding()),
    ];
    push_section_lines(&mut sections, "Locales", &locales_items);

    {
        let mut items: Vec<String> = Vec::new();
        if !app.mirrors_regions_selected.is_empty() {
            let mut names: Vec<String> = app
                .mirrors_regions_selected
                .iter()
                .filter_map(|&i| app.mirrors_regions_options.get(i).cloned())
                .collect();
            names.sort();
            items.push(format!("Regions: {}", names.join(", ")));
        }
        if !app.optional_repos.is_empty() {
            items.push(format!(
                "Optional repos: {}",
                app.optional_repo_names().join(", ")
            ));
            if app.aur_selected() {
                let helper = match app.aur_helper_index {
                    Some(0) => "yay",
                    Some(1) => "paru",
                    _ => "(helper not selected)",
                };
                items.push(format!("AUR helper: {helper}"));
            }
        }
        if !app.mirrors_custom_servers.is_empty() {
            items.push(format!(
                "Custom servers: {}",
                app.mirrors_custom_servers.len()
            ));
        }
        if !app.custom_repos.is_empty() {
            let names: Vec<&str> = app.custom_repos.iter().map(|r| r.name.as_str()).collect();
            items.push(format!("Custom repos: {}", names.join(", ")));
        }
        let mirrors_items = items;
        push_section_lines(&mut sections, "Mirrors & Repositories", &mirrors_items);
    }

    {
        let mut items: Vec<String> = Vec::new();
        let mode = match app.disks_mode_index {
            0 => "Best-effort partition layout",
            1 => "Manual Partitioning",
            _ => "Pre-mounted configuration",
        };
        items.push(format!("Mode: {mode}"));
        if let Some(dev) = &app.disks_selected_device {
            items.push(format!("Device: {dev}"));
        }
        items.push(app.disk_erase_notice());
        let disks_items = items;
        push_section_lines(&mut sections, "Disks", &disks_items);
    }

    {
        let mut items: Vec<String> = Vec::new();
        let encrypted = app.encrypted_partition_labels();
        if app.disks_mode_index == 2 {
            items.push("Pre-mounted: LUKS volumes opened by you".into());
        } else if encrypted.is_empty() {
            items.push("Type: None".into());
        } else {
            items.push("Type: LUKS2".into());
            for label in encrypted {
                items.push(format!("Partition: {label}"));
            }
        }
        let diskenc_items = items;
        push_section_lines(&mut sections, "Disk Encryption", &diskenc_items);
    }

    let swap_items = vec![
        (if app.swap_enabled {
            "Enabled"
        } else {
            "Disabled"
        })
        .to_string(),
    ];
    push_section_lines(&mut sections, "Swap", &swap_items);

    let boot_items = vec![
        (match app.bootloader_index {
            0 => "systemd-boot",
            1 => "grub",
            2 => crate::app::bootloader::EFISTUB_SLUG_LABEL,
            _ => "limine",
        })
        .to_string(),
    ];
    push_section_lines(&mut sections, "Bootloader", &boot_items);

    let mut secure_boot_items = vec![app.secure_boot_status_text().to_string()];
    if let Some(note) = app.secure_boot_note() {
        secure_boot_items.push(note.to_string());
    }
    push_section_lines(&mut sections, "Secure Boot", &secure_boot_items);

    if let Some(uki) = app.uki_summary() {
        push_section_lines(&mut sections, "Unified Kernel Images", &vec![uki]);
    }

    {
        let mut items: Vec<String> = Vec::new();
        if !app.hostname_value.is_empty() {
            items.push(format!("Hostname: {}", app.hostname_value));
        }
        items.push(format!(
            "Automatic Time Sync: {}",
            if app.ats_enabled { "Yes" } else { "No" }
        ));
        if !app.timezone_value.is_empty() {
            items.push(format!("Timezone: {}", app.timezone_value));
        }
        let system_items = items;
        push_section_lines(&mut sections, "System", &system_items);
    }

    if !app.users.is_empty() {
        let ua_items = vec![format!("Users: {}", app.users.len())];
        push_section_lines(&mut sections, "User Accounts", &ua_items);
    }

    {
        let profile = app.active_profile();
        let mut items: Vec<String> = Vec::new();
        let mode = app.current_experience_mode_label();
        items.push(format!("Mode: {mode}"));
        let join_keys =
            |m: &TypePackages| m.keys().map(String::as_str).collect::<Vec<_>>().join(", ");
        if !profile.desktop_envs.is_empty() {
            items.push(format!("Desktops: {}", join_keys(&profile.desktop_envs)));
        }
        if let Some(lm) = &profile.login_manager {
            items.push(format!("Login manager: {lm}"));
        }
        if !profile.server_types.is_empty() {
            items.push(format!("Servers: {}", join_keys(&profile.server_types)));
        }
        if !profile.xorg_types.is_empty() {
            items.push(format!("Xorg: {}", join_keys(&profile.xorg_types)));
        }
        push_section_lines(&mut sections, "Experience Packages", &items);

        let mut exp_pkg_sec: Vec<Line> = Vec::new();
        exp_pkg_sec.push(Line::from(Span::styled(
            "Experience Packages",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )));
        push_type_package_lines(&mut exp_pkg_sec, &profile.desktop_envs);
        push_type_package_lines(&mut exp_pkg_sec, &profile.server_types);
        push_type_package_lines(&mut exp_pkg_sec, &profile.xorg_types);
        sections.push(("Experience Mode".into(), exp_pkg_sec));

        if !profile.graphic_drivers.is_empty() {
            let names: Vec<&str> = profile.graphic_drivers.iter().map(String::as_str).collect();
            let gdr_items = vec![names.join(", ")];
            push_section_lines(&mut sections, "Graphic Drivers", &gdr_items);
        }
    }

    if !app.selected_kernels.is_empty() {
        let mut names: Vec<&str> = app.selected_kernels.iter().map(|s| s.as_str()).collect();
        names.sort_unstable();
        let kern_items = vec![names.join(", ")];
        push_section_lines(&mut sections, "Kernels", &kern_items);
    }

    {
        let mut items: Vec<String> = Vec::new();
        items.push(app.current_network_label().to_string());
        if !app.network_configs.is_empty() {
            items.push(format!("Interfaces: {}", app.network_configs.len()));
        }
        let net_items = items;
        push_section_lines(&mut sections, "Network", &net_items);
    }

    if !app.additional_packages.is_empty() {
        let mut apkg_sec: Vec<Line> = Vec::new();
        apkg_sec.push(Line::from(Span::styled(
            "Additional Packages",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )));
        let count = app.additional_packages.len();
        apkg_sec.push(Line::from(format!("Packages ({count}):")));
        let mut entries: Vec<(String, String)> = app
            .additional_packages
            .iter()
            .map(|p| (p.name.clone(), p.description.clone()))
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        let max_line = area.width.saturating_sub(4) as usize; // account for indent
        let show_limit = 12usize;
        for (name, desc) in entries.into_iter().take(show_limit) {
            let mut line = format!("{name} — {desc}");
            if line.len() > max_line {
                line.truncate(max_line);
            }
            apkg_sec.push(Line::from(format!("  - {line}")));
        }
        if count > show_limit {
            apkg_sec.push(Line::from("  …"));
        }
        apkg_sec.push(Line::from(""));
        sections.push(("Additional Packages".into(), apkg_sec));
    }

    let title = match app.focus {
        Focus::Content => " Desicion Menu (focused) ",
        _ => " Desicion Menu ",
    };
    let outer = Block::default().borders(Borders::ALL).title(title);
    let inner = outer.inner(area);
    frame.render_widget(outer, area);

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(33),
            Constraint::Percentage(34),
            Constraint::Percentage(33),
        ])
        .split(inner);

    // Columns are narrow (about 14 cells at 120x30), so most lines wrap. Heights are counted
    // as rendered; counting source lines would place the click targets of every section below
    // a wrapped line on the wrong row.
    let narrowest = cols.iter().map(|c| c.width).min().unwrap_or(0);
    let section_heights: Vec<usize> = sections
        .iter()
        .map(|(_, s)| rendered_height(s, narrowest) as usize)
        .collect();
    let total_lines: usize = section_heights.iter().sum();
    let target1: usize = total_lines / 3;
    let target2: usize = (2 * total_lines) / 3;
    let mut acc: usize = 0;
    let mut split_index1: usize = sections.len();
    let mut split_index2: usize = sections.len();
    for (i, h) in section_heights.iter().enumerate() {
        if split_index1 == sections.len() && acc + h > target1 {
            split_index1 = i;
        }
        if acc + h > target2 {
            split_index2 = i;
            break;
        }
        acc += h;
    }
    let mut left_lines: Vec<Line> = Vec::new();
    let mut middle_lines: Vec<Line> = Vec::new();
    let mut right_lines: Vec<Line> = Vec::new();
    // We need to track header line Y positions to map clicks. Compute per-column placement.
    let mut cur_y_left: u16 = 0;
    let mut cur_y_mid: u16 = 0;
    let mut cur_y_right: u16 = 0;
    let inner_left = cols[0];
    let inner_mid = cols[1];
    let inner_right = cols[2];

    let mut header_meta: Vec<(
        Rect,
        crate::core::types::InstallClickTarget,
        usize,  // column: 0,1,2
        usize,  // line index within that column buffer
        String, // display text for header line
    )> = Vec::new();
    for (i, (name, sec)) in sections.into_iter().enumerate() {
        let target_col = if i < split_index1 {
            0
        } else if i < split_index2 {
            1
        } else {
            2
        };
        match target_col {
            0 => {
                // header at current y in left col
                if let Some(_first_line) = sec.first()
                    && !name.is_empty()
                {
                    let header_rect =
                        Rect::new(inner_left.x, inner_left.y + cur_y_left, inner_left.width, 1);
                    if let Some(target) = screen_for_section_name(&name, uki_offered) {
                        let line_idx = left_lines.len();
                        let display = name.clone();
                        header_meta.push((header_rect, target, 0, line_idx, display));
                    }
                }
                cur_y_left += rendered_height(&sec, inner_left.width);
                left_lines.extend(sec);
            }
            1 => {
                if let Some(_first_line) = sec.first()
                    && !name.is_empty()
                {
                    let header_rect =
                        Rect::new(inner_mid.x, inner_mid.y + cur_y_mid, inner_mid.width, 1);
                    if let Some(target) = screen_for_section_name(&name, uki_offered) {
                        let line_idx = middle_lines.len();
                        let display = name.clone();
                        header_meta.push((header_rect, target, 1, line_idx, display));
                    }
                }
                cur_y_mid += rendered_height(&sec, inner_mid.width);
                middle_lines.extend(sec);
            }
            _ => {
                if let Some(_first_line) = sec.first()
                    && !name.is_empty()
                {
                    let header_rect = Rect::new(
                        inner_right.x,
                        inner_right.y + cur_y_right,
                        inner_right.width,
                        1,
                    );
                    if let Some(target) = screen_for_section_name(&name, uki_offered) {
                        let line_idx = right_lines.len();
                        let display = name.clone();
                        header_meta.push((header_rect, target, 2, line_idx, display));
                    }
                }
                cur_y_right += rendered_height(&sec, inner_right.width);
                right_lines.extend(sec);
            }
        }
    }

    // Reserve one line at the bottom-right for the Install button
    let button_reserved_height: u16 = 1;
    let right_content_height = inner_right.height.saturating_sub(button_reserved_height);
    let button_rect = Rect::new(
        inner_right.x,
        inner_right.y + right_content_height,
        inner_right.width,
        button_reserved_height,
    );

    // Populate app.install_click_targets (for mouse) and highlight the focused header (for keyboard)
    // Clamp focus index including the footer button
    let total_targets = header_meta.len().saturating_add(1);
    if app.install_focus_index >= total_targets {
        app.install_focus_index = total_targets.saturating_sub(1);
    }
    app.install_click_targets.clear();

    for (idx, (rect, target, col, line_idx, display)) in header_meta.into_iter().enumerate() {
        let is_focused = app.current_screen() == Screen::Install
            && app.focus == Focus::Content
            && idx == app.install_focus_index;
        if is_focused {
            let style = Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD | Modifier::REVERSED);
            let styled = Line::from(Span::styled(display, style));
            match col {
                0 => {
                    if line_idx < left_lines.len() {
                        left_lines[line_idx] = styled;
                    }
                }
                1 => {
                    if line_idx < middle_lines.len() {
                        middle_lines[line_idx] = styled;
                    }
                }
                _ => {
                    if line_idx < right_lines.len() {
                        right_lines[line_idx] = styled;
                    }
                }
            }
        }
        app.install_click_targets.push((rect, target));
    }

    // Render columns; shrink right column to keep space for the footer button
    let left_par = Paragraph::new(left_lines).wrap(Wrap { trim: false });
    let middle_par = Paragraph::new(middle_lines).wrap(Wrap { trim: false });
    let right_par = Paragraph::new(right_lines).wrap(Wrap { trim: false });
    frame.render_widget(left_par, inner_left);
    frame.render_widget(middle_par, inner_mid);
    let right_content_rect = Rect::new(
        inner_right.x,
        inner_right.y,
        inner_right.width,
        right_content_height,
    );
    frame.render_widget(right_par, right_content_rect);

    // Draw the fixed Install button at the bottom-right
    let is_button_focused = app.current_screen() == Screen::Install
        && app.focus == Focus::Content
        && app.install_focus_index == total_targets.saturating_sub(1);
    let button_style = if is_button_focused {
        Style::default()
            .fg(Color::Magenta)
            .add_modifier(Modifier::BOLD | Modifier::REVERSED)
    } else {
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD)
    };
    let button_par = Paragraph::new(Line::from(Span::styled("[ Install ]", button_style)))
        .wrap(Wrap { trim: false });
    frame.render_widget(button_par, button_rect);

    // Add click target for the footer button
    app.install_click_targets.push((
        button_rect,
        crate::core::types::InstallClickTarget::InstallButton,
    ));
}

/// `uki_offered` is false when the UKI screen is not in the menu (BIOS or GRUB); its summary
/// line then explains why the flag is unused, and the Bootloader screen is where that changes.
fn screen_for_section_name(
    name: &str,
    uki_offered: bool,
) -> Option<crate::core::types::InstallClickTarget> {
    use crate::core::types::InstallClickTarget as ICT;
    let t = match name {
        "Locales" => ICT::Section(Screen::Locales),
        "Mirrors & Repositories" => ICT::Section(Screen::MirrorsRepos),
        "Disks" => ICT::Section(Screen::Disks),
        "Disk Encryption" => ICT::Section(Screen::DiskEncryption),
        "Swap" => ICT::Section(Screen::SwapPartition),
        "Bootloader" => ICT::Section(Screen::Bootloader),
        "Secure Boot" => ICT::Section(Screen::Bootloader),
        "Unified Kernel Images" if uki_offered => ICT::Section(Screen::UnifiedKernelImages),
        "Unified Kernel Images" => ICT::Section(Screen::Bootloader),
        "System" => ICT::Section(Screen::Hostname), // maps to first of system-related
        "User Accounts" => ICT::Section(Screen::UserAccount),
        "Experience" => ICT::Section(Screen::ExperienceMode),
        "Experience Mode" => ICT::Section(Screen::ExperienceMode),
        "Experience Packages" => ICT::Section(Screen::ExperienceMode),
        "Graphic Drivers" => ICT::Section(Screen::ExperienceMode),
        "Kernels" => ICT::Section(Screen::Kernels),
        "Network" => ICT::Section(Screen::NetworkConfiguration),
        "Additional Packages" => ICT::Section(Screen::AdditionalPackages),
        "__INSTALL_BUTTON__" => ICT::InstallButton,
        _ => return None,
    };
    Some(t)
}

/// Rows `lines` take when rendered with `Wrap { trim: false }` in a column `width` cells wide.
fn rendered_height(lines: &[Line], width: u16) -> u16 {
    if width == 0 {
        return lines.len() as u16;
    }
    Paragraph::new(lines.to_vec())
        .wrap(Wrap { trim: false })
        .line_count(width) as u16
}

fn push_section_lines(sections: &mut Vec<(String, Vec<Line>)>, name: &str, items: &Vec<String>) {
    if items.is_empty() {
        return;
    }
    let mut sec: Vec<Line> = Vec::new();
    sec.push(Line::from(Span::styled(
        name.to_string(),
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
    )));
    for item in items {
        sec.push(Line::from(format!("- {item}")));
    }
    sec.push(Line::from(""));
    sections.push((name.to_string(), sec));
}

/// Lists each active type with its packages. A type with no stored set shows
/// the `packages.rs` defaults even though pacstrap installs nothing for it; that
/// display gap predates the active-profile helper and is tracked separately.
fn push_type_package_lines(out: &mut Vec<Line>, active: &TypePackages) {
    if active.is_empty() {
        return;
    }
    for (name, set) in active {
        let pkgs: Vec<&str> = set.iter().map(String::as_str).collect();
        out.push(Line::from(format!(
            "- {} ({}): {}",
            name,
            pkgs.len(),
            pkgs.join(", ")
        )));
    }
    out.push(Line::from(""));
}

#[cfg(test)]
mod section_target_tests {
    use super::screen_for_section_name;
    use crate::app::Screen;
    use crate::core::types::InstallClickTarget as ICT;

    #[test]
    fn an_unused_uki_summary_leads_to_the_bootloader_screen() {
        assert!(matches!(
            screen_for_section_name("Unified Kernel Images", true),
            Some(ICT::Section(Screen::UnifiedKernelImages))
        ));
        assert!(matches!(
            screen_for_section_name("Unified Kernel Images", false),
            Some(ICT::Section(Screen::Bootloader))
        ));
    }
}
