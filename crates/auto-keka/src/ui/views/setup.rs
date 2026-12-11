use keka_infra::browser::chrome_for_testing::CHROME_VERSION;
use rune::{El, col, text};
use rune_kit::Loader;

use super::{first_run_page, first_run_title};
use crate::ui::commands::Command;
use crate::ui::state::UiState;
use crate::ui::theme::{self, Theme};
use crate::ui::widgets::ghost_button;

pub fn view(state: &UiState, theme: &Theme) -> El {
    let palette = &theme.kit.c;
    let failure = state.notice.as_ref().filter(|notice| notice.is_error);
    let mut log = col()
        .key("setup-log")
        .w_full()
        .h(140.0)
        .py(10.0)
        .px(12.0)
        .radius(theme::RADIUS)
        .fill(palette.layer_01)
        .child(log_line(
            theme,
            format!("Chrome for Testing {CHROME_VERSION}: downloading into the app's own folder"),
        ));
    if let Some(failure) = failure {
        log = log.child(log_line(theme, format!("Failed: {}", failure.text)));
    }
    let mut page = first_run_page("setup", theme);
    if failure.is_none() {
        page = page.child(
            Loader::new()
                .size(28.0)
                .color(palette.icon_accent)
                .build(&theme.kit)
                .key("setup-spinner"),
        );
    }
    page = page
        .child(first_run_title(
            "Setting up Auto-Keka",
            "Downloading the browser window you sign in to Keka with. This happens only once and \
             takes a minute or two.",
            theme,
        ))
        .child(log);
    if failure.is_some() {
        page = page.child(ghost_button(
            theme,
            "setup-retry",
            "Try again",
            |state: &mut UiState| state.send(Command::InstallBrowser),
        ));
    }
    page
}

fn log_line(theme: &Theme, line: String) -> El {
    text(line)
        .w_full()
        .truncate()
        .font(theme::CODE)
        .color(theme.kit.c.text_muted)
}
