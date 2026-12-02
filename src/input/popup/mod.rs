use crate::app::AppState;
use crossterm::event::KeyCode;

mod enter;
mod left_right;
mod nav;
mod space;
mod text;

pub(crate) fn handle_popup_keys(app: &mut AppState, code: KeyCode) -> bool {
    match code {
        KeyCode::Esc => {
            app.debug_log("popup: close (ESC)");
            // A cancelled edit must not turn the next created partition into an update. The
            // refusal of a mountpoint belongs to the editor too: Esc there ends the edit.
            if text::is_manual_partition_popup(app.popup_kind)
                || app.info_reopen
                    == Some(crate::core::types::InfoReopen::ManualPartitionMountpoint)
            {
                app.manual_edit_index = None;
            }
            app.close_popup();
            return false;
        }
        KeyCode::Enter => {
            return enter::handle_enter(app);
        }
        // Text input editing for specific popups
        KeyCode::Backspace => {
            if text::handle_text_backspace(app) {
                app.debug_log("popup: text backspace");
                return false;
            }
            if text::handle_search_backspace(app) {
                app.debug_log("popup: search backspace");
                return false;
            }
        }
        // A text field or an active search owns every printable key, so URLs, CIDR addresses
        // and passwords can contain `q`, `/` and spaces.
        KeyCode::Char(c) if text::takes_text(app) => {
            text::handle_text_char(app, c);
        }
        KeyCode::Char(c) if app.popup_in_search => {
            text::handle_search_char(app, c);
        }
        KeyCode::Char('q') => {
            app.debug_log("popup: close (q)");
            app.close_popup();
        }
        KeyCode::Char('/') => {
            // Partition popups have no search; their text fields are handled above.
            if !text::is_manual_partition_popup(app.popup_kind) && text::handle_search_slash(app) {
                app.debug_log("popup: enter search mode");
            }
        }
        KeyCode::Char(' ') => {
            return space::handle_space(app);
        }
        KeyCode::Char(c) => match c {
            'k' => return nav::handle_nav_up(app),
            'j' => return nav::handle_nav_down(app),
            'h' => return left_right::handle_left(app),
            'l' => return left_right::handle_right(app),
            _ => {}
        },
        KeyCode::Up => {
            return nav::handle_nav_up(app);
        }
        KeyCode::Down => {
            return nav::handle_nav_down(app);
        }
        KeyCode::Left => {
            return left_right::handle_left(app);
        }
        KeyCode::Right => {
            return left_right::handle_right(app);
        }
        _ => {}
    }
    false
}
