use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

use crate::app::{AppState, PopupKind};

mod config_load;
mod desktop;
mod general;
mod info;
mod minimal_confirm;
mod server;
mod sudo_select;
mod text_input;
mod wipe_confirm;
mod xorg;

pub fn draw_popup(frame: &mut Frame, app: &mut AppState) {
    let t = crate::render::theme::catppuccin_mocha();
    let area = frame.area();
    let (width, height) = if matches!(app.popup_kind, Some(PopupKind::Info)) {
        let body = app.popup_items.first().map(|s| s.as_str()).unwrap_or("");
        let longest_display = body.lines().map(|l| l.width()).max().unwrap_or(20);
        // +4 for border + padding on each side; +2 horizontal margin inside block
        let w_raw = longest_display.saturating_add(6);
        let w = u16::try_from(w_raw)
            .unwrap_or(u16::MAX)
            .clamp(40, area.width.saturating_sub(4).max(40));
        // Lines longer than the popup wrap, so count rows at the text width (border + margin).
        let line_count = info::body_paragraph(body)
            .line_count(w.saturating_sub(4))
            .max(1);
        let h_raw = line_count.saturating_add(6);
        let h = u16::try_from(h_raw)
            .unwrap_or(u16::MAX)
            .clamp(10, area.height.saturating_sub(2).max(10));
        (w, h)
    } else if matches!(
        app.popup_kind,
        Some(PopupKind::AbortConfirm)
            | Some(PopupKind::HostnameInput)
            | Some(PopupKind::RootPassword)
            | Some(PopupKind::RootPasswordConfirm)
            | Some(PopupKind::UserAddUsername)
            | Some(PopupKind::UserEditUsername)
            | Some(PopupKind::UserAddPassword)
            | Some(PopupKind::UserAddPasswordConfirm)
            | Some(PopupKind::AdditionalPackageInput)
            | Some(PopupKind::UserAddSudo)
            | Some(PopupKind::MinimalClearConfirm)
            | Some(PopupKind::DiskEncryptionPassword)
            | Some(PopupKind::DiskEncryptionPasswordConfirm)
            | Some(PopupKind::NetworkIP)
            | Some(PopupKind::NetworkGateway)
            | Some(PopupKind::NetworkDNS)
            | Some(PopupKind::AurHelperSelect)
            | Some(PopupKind::BtrfsSubvolumePreset)
            | Some(PopupKind::AutoRootFilesystem)
    ) {
        let w = area.width.clamp(28, 56);
        let h = area.height.clamp(9, 12);
        (w, h)
    } else if matches!(app.popup_kind, Some(PopupKind::WipeConfirm)) {
        // Wide enough that the device path and short options fit on one row at 80 columns.
        (
            area.width.saturating_sub(4).min(76),
            area.height.saturating_sub(2).min(14),
        )
    } else if matches!(app.popup_kind, Some(PopupKind::ConfigLoadSelect)) {
        let w = area
            .width
            .saturating_mul(9)
            .saturating_div(10)
            .max(72)
            .min(area.width);
        let h = area
            .height
            .saturating_mul(4)
            .saturating_div(5)
            .max(16)
            .min(area.height);
        (w, h)
    } else {
        (
            area.width.saturating_mul(2) / 3,
            area.height.saturating_mul(2) / 3,
        )
    };
    let x = area.x + (area.width - width) / 2;
    let y = area.y + (area.height - height) / 2;
    let popup_rect = Rect {
        x,
        y,
        width,
        height,
    };

    let title_text = match app.popup_kind {
        Some(PopupKind::KeyboardLayout) => " Select Keyboard layout ",
        Some(PopupKind::LocaleLanguage) => " Select Locale language ",
        Some(PopupKind::LocaleEncoding) => " Select Locale encoding ",
        Some(PopupKind::MirrorsRegions) => " Select Regions (space to toggle) ",
        Some(PopupKind::MirrorsCustomServerInput) => " Add custom server URL (Enter to add) ",
        Some(PopupKind::MirrorsCustomRepoName) => " Custom repo: name ",
        Some(PopupKind::MirrorsCustomRepoUrl) => " Custom repo: URL ",
        Some(PopupKind::MirrorsCustomRepoSig) => " Custom repo: signature (Enter) ",
        Some(PopupKind::MirrorsCustomRepoSignOpt) => " Custom repo: sign option (Enter) ",
        Some(PopupKind::MirrorsCustomRepoKey) => " Custom repo: key fingerprint (40 hex digits) ",
        Some(PopupKind::OptionalRepos) => " Optional repositories (space to toggle) ",
        Some(PopupKind::HostnameInput) => " Enter Hostname ",
        Some(PopupKind::AdditionalPackageInput) => " Add package (Enter to add) ",
        Some(PopupKind::AdditionalPackageGroupSelect) => " Select package group ",
        Some(PopupKind::AdditionalPackageGroupPackages) => " Select group packages ",
        Some(PopupKind::RootPassword) => " Enter Root Password ",
        Some(PopupKind::RootPasswordConfirm) => " Confirm Root Password ",
        Some(PopupKind::NetworkInterfaces) => " Select interface ",
        Some(PopupKind::NetworkMode) => " Select mode ",
        Some(PopupKind::NetworkIP) => " Enter IPv4 address/prefix ",
        Some(PopupKind::NetworkGateway) => " Enter Gateway/Router (optional) ",
        Some(PopupKind::NetworkDNS) => " Enter DNS (optional, e.g., 1.1.1.1, 9.9.9.9) ",
        Some(PopupKind::UserAddUsername) => " Enter Username ",
        Some(PopupKind::UserAddPassword) => " Enter User Password ",
        Some(PopupKind::UserAddPasswordConfirm) => " Confirm User Password ",
        Some(PopupKind::UserAddSudo) => " Should User be Superuser (sudo)? ",
        Some(PopupKind::MinimalClearConfirm) => " Clear selections for Minimal? ",
        Some(PopupKind::ServerTypeSelect) => " Select Server Type (space to toggle) ",
        Some(PopupKind::XorgTypeSelect) => " Select Xorg (space to toggle)",
        Some(PopupKind::DisksDeviceList) => " Available Drives ",
        Some(PopupKind::ManualPartitionTable) => {
            " Partitions and Free Space (the whole disk is erased on install) "
        }
        Some(PopupKind::ManualPartitionCreate) => " Create Partition ",
        Some(PopupKind::ManualPartitionKindSelect) => " Create Partition: Type ",
        Some(PopupKind::ManualPartitionFilesystem) => " Create Partition: Filesystem ",
        Some(PopupKind::ManualPartitionEncrypt) => " Create Partition: Encrypt with LUKS2? ",
        Some(PopupKind::ManualPartitionMountpoint) => " Create Partition: Mountpoint ",
        Some(PopupKind::ManualPartitionEdit) => " Edit Partition ",
        Some(PopupKind::DiskEncryptionType) => " Encryption Type (not implemented yet) ",
        Some(PopupKind::DiskEncryptionPassword) => " Enter encryption password ",
        Some(PopupKind::DiskEncryptionPasswordConfirm) => " Confirm encryption password ",
        Some(PopupKind::DiskEncryptionPartitionList) => " Select Partition to encrypt ",
        Some(PopupKind::AbortConfirm) => " Confirm Abort (Exit) ",
        Some(PopupKind::WipeConfirm) => " Erase entire disk? ",
        Some(PopupKind::StopInstallConfirm) => " Stop the installation? ",
        Some(PopupKind::NetworkManagerSwitchConfirm) => " NetworkManager required ",
        Some(PopupKind::DesktopEnvSelect) => {
            " Select Desktop/WM (space to toggle, Enter to close) "
        }
        Some(PopupKind::Info) => " Info ",
        Some(PopupKind::KernelSelect) => " Select Kernels (space to toggle) ",
        Some(PopupKind::UserSelectEdit) => " Select user to edit ",
        Some(PopupKind::UserSelectDelete) => " Select user to delete ",
        Some(PopupKind::UserEditUsername) => " Edit username ",
        Some(PopupKind::TimezoneSelect) => " Select Timezone ",
        Some(PopupKind::AurHelperSelect) => " Choose AUR helper ",
        Some(PopupKind::BtrfsSubvolumePreset) => " Btrfs Subvolume Layout ",
        Some(PopupKind::AutoRootFilesystem) => " Root Filesystem ",
        Some(PopupKind::ConfigLoadSelect) => " Load Configuration (Enter to select) ",
        None => " Select ",
    };

    // Specialized popups that do not use the common search chrome
    if matches!(app.popup_kind, Some(PopupKind::Info)) {
        info::draw(frame, app, popup_rect, title_text);
        return;
    }

    if matches!(
        app.popup_kind,
        Some(
            PopupKind::HostnameInput
                | PopupKind::RootPassword
                | PopupKind::RootPasswordConfirm
                | PopupKind::UserAddUsername
                | PopupKind::UserEditUsername
                | PopupKind::UserAddPassword
                | PopupKind::UserAddPasswordConfirm
                | PopupKind::DiskEncryptionPassword
                | PopupKind::DiskEncryptionPasswordConfirm
                | PopupKind::AdditionalPackageInput
                | PopupKind::NetworkIP
                | PopupKind::NetworkGateway
                | PopupKind::NetworkDNS
                | PopupKind::MirrorsCustomRepoName
                | PopupKind::MirrorsCustomRepoUrl
                | PopupKind::MirrorsCustomRepoKey
                | PopupKind::MirrorsCustomServerInput
        )
    ) {
        text_input::draw(frame, app, popup_rect, title_text);
        return;
    }

    if matches!(app.popup_kind, Some(PopupKind::UserAddSudo)) {
        sudo_select::draw(frame, app, popup_rect, title_text);
        return;
    }

    if matches!(app.popup_kind, Some(PopupKind::MinimalClearConfirm)) {
        minimal_confirm::draw(frame, app, popup_rect, title_text);
        return;
    }

    if matches!(app.popup_kind, Some(PopupKind::WipeConfirm)) {
        wipe_confirm::draw(frame, app, popup_rect, title_text);
        return;
    }

    // Common chrome for searchable, list-based popups
    frame.render_widget(ratatui::widgets::Clear, popup_rect);
    let popup_block = Block::default()
        .borders(Borders::ALL)
        .title(title_text)
        .border_style(Style::default().fg(t.highlight));
    let content_rect = popup_block.inner(popup_rect);
    frame.render_widget(popup_block, popup_rect);

    // Split inside the border so the search box does not cover the popup's title.
    let inner = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(3)])
        .split(content_rect);

    // Hide search bar during all Manual Partitioning popups to allow entering '/'
    let hide_search = matches!(
        app.popup_kind,
        Some(PopupKind::ManualPartitionTable)
            | Some(PopupKind::ManualPartitionCreate)
            | Some(PopupKind::ManualPartitionKindSelect)
            | Some(PopupKind::ManualPartitionFilesystem)
            | Some(PopupKind::ManualPartitionEncrypt)
            | Some(PopupKind::ManualPartitionMountpoint)
            | Some(PopupKind::ManualPartitionEdit)
            | Some(PopupKind::AurHelperSelect)
            | Some(PopupKind::BtrfsSubvolumePreset)
            | Some(PopupKind::AutoRootFilesystem)
    );
    if !hide_search {
        let search_label = if app.popup_in_search { "/" } else { "" };
        let search = Paragraph::new(Line::from(vec![
            ratatui::text::Span::styled(
                search_label,
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD),
            ),
            ratatui::text::Span::raw(app.popup_search_query.clone()),
        ]))
        .block(Block::default().borders(Borders::ALL).title(" Search "))
        .wrap(Wrap { trim: false });
        frame.render_widget(search, inner[0]);
    } else {
        // render an empty block to keep layout consistent
        let blank = Paragraph::new(Line::from(""))
            .block(Block::default().borders(Borders::ALL).title(" "))
            .wrap(Wrap { trim: false });
        frame.render_widget(blank, inner[0]);
    }

    match app.popup_kind {
        Some(PopupKind::DesktopEnvSelect) => desktop::draw(frame, app, inner[1]),
        Some(PopupKind::ServerTypeSelect) => server::draw(frame, app, inner[1]),
        Some(PopupKind::XorgTypeSelect) => xorg::draw(frame, app, inner[1]),
        Some(PopupKind::ConfigLoadSelect) => config_load::draw(frame, app, inner[1]),
        _ => general::draw(frame, app, inner[1]),
    }
}

#[cfg(test)]
mod tests {
    use crate::app::AppState;

    fn screen_text(state: &mut AppState, width: u16, height: u16) -> String {
        let backend = ratatui::backend::TestBackend::new(width, height);
        let mut terminal = ratatui::Terminal::new(backend).expect("terminal");
        terminal
            .draw(|f| crate::render::draw(f, state))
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
    fn a_list_popup_title_stays_above_its_search_box() {
        let mut state = AppState::new(false);
        state.open_kernels_popup();
        let text = screen_text(&mut state, 100, 30);
        assert!(text.contains("Select Kernels (space to toggle)"), "{text}");
        assert!(text.contains("Search"), "{text}");
    }

    #[test]
    fn an_info_popup_grows_to_show_wrapped_lines_at_80_columns() {
        let mut state = AppState::new(false);
        let long = "systemd-boot without UKI requires the ESP mounted at /boot (kernel files \
                    must reside on the ESP). Either mount the ESP at /boot, enable Unified \
                    Kernel Images, or choose GRUB.";
        state.open_info_popup(format!("{long}\n\n{long}\n\nLast line of the notice."));
        let text = screen_text(&mut state, 80, 24);
        assert!(text.contains("Last line of the notice."), "{text}");
        assert!(text.contains("to close"), "{text}");
    }
}
