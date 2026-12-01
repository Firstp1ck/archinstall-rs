use crate::app::AppState;

pub(crate) fn handle_enter_mirrors(app: &mut AppState) {
    match app.mirrors_focus_index {
        0 => app.open_mirrors_regions_popup(),
        4 => super::common::advance(app),
        2 => app.open_optional_repos_popup(),
        1 => app.open_mirrors_custom_server_input(),
        3 => app.open_mirrors_custom_repo_flow(),
        _ => {}
    }
}

pub(crate) fn move_mirrors_repos_up(app: &mut AppState) {
    if app.current_screen() != crate::app::Screen::MirrorsRepos
        || app.focus != crate::app::Focus::Content
    {
        return;
    }
    if app.mirrors_focus_index == 0 {
        app.mirrors_focus_index = 4;
    } else {
        app.mirrors_focus_index -= 1;
    }
}

pub(crate) fn move_mirrors_repos_down(app: &mut AppState) {
    if app.current_screen() != crate::app::Screen::MirrorsRepos
        || app.focus != crate::app::Focus::Content
    {
        return;
    }
    app.mirrors_focus_index = (app.mirrors_focus_index + 1) % 5;
}

/// Left/Right on "Add custom repository" moves the highlight among the custom repositories.
pub(crate) fn change_mirrors_value(app: &mut AppState, next: bool) {
    if app.current_screen() != crate::app::Screen::MirrorsRepos
        || app.focus != crate::app::Focus::Content
        || app.mirrors_focus_index != 3
    {
        return;
    }
    app.cycle_custom_repo_selection(next);
}
