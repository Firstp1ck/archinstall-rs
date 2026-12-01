use crossterm::event::{
    Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

use super::screens::{
    change_value, move_menu_down, move_menu_up, move_screen_down, move_screen_up,
};
use super::{cmdline::handle_cmdline_keys, popup::handle_popup_keys};
use crate::app::{AppState, Focus, Screen};

// Returns true if the app should quit
pub fn handle_event(app: &mut AppState, ev: Event) -> bool {
    match ev {
        Event::Key(key) if key.kind == KeyEventKind::Press => match key.code {
            // Quit only with Ctrl-C; ESC never quits. A running install is stopped first.
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return app.handle_quit_request();
            }
            // Popups and the command line route their own keys first: `q` is text there
            // (a password, a URL, the `:wq` command), and only Esc closes them.
            _ if app.popup_open => {
                return handle_popup_keys(app, key.code);
            }
            _ if app.cmdline_open => {
                app.debug_log("handle_event: cmdline_open branch");
                return handle_cmdline_keys(app, key.code);
            }
            KeyCode::Esc | KeyCode::Char('q') => {
                if app.focus == Focus::Content {
                    if app.current_screen() == Screen::Locales {
                        app.discard_locales_edit();
                    }
                    app.debug_log("handle_event: ESC/q -> focus Menu");
                    app.focus = Focus::Menu;
                }
                return false;
            }
            // Vim motions for menu and decision navigation
            KeyCode::Up => {
                if app.focus == Focus::Menu {
                    move_menu_up(app);
                } else {
                    // In Additional Packages screen, Up moves selection within packages
                    if app.current_screen() == Screen::AdditionalPackages {
                        super::screens::move_addpkgs_up(app);
                    } else {
                        move_screen_up(app);
                    }
                }
            }
            KeyCode::Down => {
                if app.focus == Focus::Menu {
                    move_menu_down(app);
                } else if app.current_screen() == Screen::AdditionalPackages {
                    super::screens::move_addpkgs_down(app);
                } else {
                    move_screen_down(app);
                }
            }
            KeyCode::Char('k') => {
                if app.focus == Focus::Menu {
                    move_menu_up(app);
                } else if app.current_screen() == Screen::AdditionalPackages {
                    // Match ↑/↓: move highlight in the package list (actions use ←/→ / Tab)
                    super::screens::move_addpkgs_up(app);
                } else {
                    move_screen_up(app);
                }
            }
            KeyCode::Char('j') => {
                if app.focus == Focus::Menu {
                    move_menu_down(app);
                } else if app.current_screen() == Screen::AdditionalPackages {
                    super::screens::move_addpkgs_down(app);
                } else {
                    move_screen_down(app);
                }
            }

            KeyCode::Enter => {
                // On Install screen, log the current selection and if dispatcher will start install
                if app.current_screen() == Screen::Install {
                    let will_start_install = true; // dispatcher::handle_enter may start it based on focus
                    app.debug_log(&format!(
                        "handle_event: Enter on Install screen (will_start_install={will_start_install})"
                    ));
                }
                super::screens::handle_enter(app);
            }
            KeyCode::Tab => {
                if app.focus == Focus::Content && app.current_screen() == Screen::AdditionalPackages
                {
                    super::screens::change_value(app, true);
                } else {
                    super::screens::move_locales_focus(app, true);
                }
            }
            KeyCode::BackTab => {
                if app.focus == Focus::Content && app.current_screen() == Screen::AdditionalPackages
                {
                    super::screens::change_value(app, false);
                } else {
                    super::screens::move_locales_focus(app, false);
                }
            }
            // Vim motions inside decision menu
            KeyCode::Left | KeyCode::Char('h') => change_value(app, false),
            KeyCode::Right | KeyCode::Char('l') => change_value(app, true),
            KeyCode::Backspace | KeyCode::Delete => {
                if app.focus == Focus::Content
                    && app.current_screen() == Screen::MirrorsRepos
                    && app.mirrors_focus_index == 3
                {
                    app.remove_selected_custom_repo();
                } else if app.focus == Focus::Content
                    && app.current_screen() == Screen::AdditionalPackages
                    && !app.additional_packages.is_empty()
                    && app.addpkgs_selected_index < app.additional_packages.len()
                {
                    app.additional_packages.remove(app.addpkgs_selected_index);
                    if app.addpkgs_selected_index >= app.additional_packages.len() {
                        app.addpkgs_selected_index =
                            app.additional_packages.len().saturating_sub(1);
                    }
                }
            }
            // Open command line (Locales)
            KeyCode::Char(':') if app.focus == Focus::Content => {
                app.debug_log("handle_event: entering cmdline");
                app.cmdline_open = true;
                app.cmdline_buffer.clear();
            }
            _ => {}
        },
        Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            ..
        }) => {
            // Only handle clicks in Install screen decision menu
            if app.current_screen() == Screen::Install && !app.popup_open {
                let x = column;
                let y = row;
                app.debug_log(&format!("handle_event: mouse click at ({x}, {y})"));
                // Check click against computed targets
                for (i, (rect, target)) in app.install_click_targets.clone().into_iter().enumerate()
                {
                    if x >= rect.x
                        && x < rect.x + rect.width
                        && y >= rect.y
                        && y < rect.y + rect.height
                    {
                        app.install_focus_index = i;
                        app.debug_log(&format!("handle_event: install_focus_index -> {i}"));
                        match target {
                            crate::core::types::InstallClickTarget::Section(screen) => {
                                app.debug_log(&format!(
                                    "handle_event: click matched Section({screen:?})"
                                ));
                                if let Some(idx) =
                                    app.menu_entries.iter().position(|m| m.screen == screen)
                                {
                                    app.selected_index = idx;
                                    app.list_state.select(Some(idx));
                                    app.focus = Focus::Content;
                                }
                            }
                            crate::core::types::InstallClickTarget::InstallButton => {
                                app.debug_log("handle_event: click matched InstallButton");
                                super::screens::dispatcher::handle_enter(app);
                            }
                        }
                        break;
                    }
                }
            }
        }
        // No mouse support in TTY for other events
        Event::Resize(_, _) => {}
        _ => {}
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::types::PopupKind;
    use crossterm::event::KeyEvent;

    fn press(app: &mut AppState, code: KeyCode) {
        handle_event(app, Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    }

    fn type_str(app: &mut AppState, text: &str) {
        for c in text.chars() {
            press(app, KeyCode::Char(c));
        }
    }

    fn text_popup(kind: PopupKind) -> AppState {
        let mut app = AppState::new(true);
        app.popup_open = true;
        app.popup_kind = Some(kind);
        app.custom_input_buffer.clear();
        app
    }

    #[test]
    fn text_fields_keep_q_slash_and_space() {
        for (kind, text) in [
            (PopupKind::NetworkIP, "10.0.0.2/24"),
            (
                PopupKind::MirrorsCustomServerInput,
                "https://quick.example/$repo/os/$arch",
            ),
            (PopupKind::RootPassword, "a q/b"),
            (PopupKind::AdditionalPackageInput, "qemu-full"),
        ] {
            let mut app = text_popup(kind);
            type_str(&mut app, text);
            assert!(app.popup_open, "{kind:?} closed while typing {text:?}");
            assert!(!app.popup_in_search, "{kind:?} entered search");
            assert_eq!(app.custom_input_buffer, text, "{kind:?}");
        }
    }

    #[test]
    fn q_and_escape_still_close_list_popups() {
        let mut app = AppState::new(true);
        app.open_kernels_popup();
        assert!(app.popup_open);
        press(&mut app, KeyCode::Char('q'));
        assert!(!app.popup_open);
        let mut app = text_popup(PopupKind::HostnameInput);
        press(&mut app, KeyCode::Esc);
        assert!(!app.popup_open);
    }

    #[test]
    fn search_takes_q_as_a_query_character() {
        let mut app = AppState::new(true);
        app.open_kernels_popup();
        type_str(&mut app, "/q");
        assert!(app.popup_open);
        assert!(app.popup_in_search);
        assert_eq!(app.popup_search_query, "q");
    }

    #[test]
    fn command_line_accepts_q_and_wq() {
        let mut app = AppState::new(true);
        app.focus = Focus::Content;
        type_str(&mut app, ":q");
        assert!(app.cmdline_open);
        assert_eq!(app.cmdline_buffer, "q");
        press(&mut app, KeyCode::Enter);
        assert!(!app.cmdline_open);
        assert_eq!(app.focus, Focus::Menu);

        app.focus = Focus::Content;
        type_str(&mut app, ":wq");
        assert_eq!(app.cmdline_buffer, "wq");
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.focus, Focus::Menu);
    }
}
