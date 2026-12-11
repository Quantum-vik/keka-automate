mod license_gate;
mod main_view;
mod onboarding;
mod settings;
mod setup;
pub mod titlebar;

use rune::{Color, Cx, El, col, el, row, text};

use super::gates::{Screen, choose_screen};
use super::state::UiState;
use super::theme::{self, Theme};

pub fn view(state: &UiState, cx: &mut Cx<UiState>) -> El {
    let theme = Theme::for_appearance(cx.system_dark());
    let screen = choose_screen(state);
    let body = match screen {
        Screen::Loading => el(),
        Screen::LicenseGate => license_gate::view(state, &theme),
        Screen::Setup => setup::view(state, &theme),
        Screen::Onboarding => onboarding::view(state, &theme),
        Screen::Main => main_view::view(state, &theme),
    };
    let mut root = col()
        .key("window")
        .w_full()
        .h_full()
        .fill(theme.kit.c.page)
        .child(titlebar::view(state, &theme, screen == Screen::Main))
        .child(
            col()
                .key("screen")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(body),
        );
    if screen == Screen::Main && state.settings_open {
        root = root.child(settings::view(state, &theme));
    }
    if let Some(notice) = state.notice.as_ref().filter(|_| screen == Screen::Main) {
        root = root.child(toast(&notice.text, notice.is_error, &theme));
    }
    root
}

fn first_run_page(key: &str, theme: &Theme) -> El {
    col()
        .key(key)
        .w(440.0)
        .self_center()
        .pt(48.0)
        .gap(14.0)
        .fill(theme.kit.c.page)
}

fn first_run_title(text_value: &str, lead: &str, theme: &Theme) -> El {
    col()
        .gap(8.0)
        .child(
            text(text_value.to_owned())
                .font(theme::HEADLINE)
                .color(theme.kit.c.text_base),
        )
        .child(
            text(lead.to_owned())
                .w_full()
                .wrap()
                .font(theme::BODY)
                .color(theme.kit.c.text_muted),
        )
}

fn form_error(state: &UiState, theme: &Theme) -> Option<El> {
    let notice = state.notice.as_ref().filter(|notice| notice.is_error)?;
    Some(
        text(notice.text.clone())
            .key("form-error")
            .role("alert")
            .w_full()
            .wrap()
            .font(theme::LABEL)
            .color(theme.kit.c.danger.fg),
    )
}

fn toast(message: &str, is_error: bool, theme: &Theme) -> El {
    let palette = &theme.kit.c;
    let (fill, ink) = if is_error {
        (theme.fail_fill, Color::WHITE)
    } else {
        (palette.bg_inverse, palette.text_inverse)
    };
    row()
        .key("toast-layer")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .justify_center()
        .items_end()
        .pb(24.0)
        .child(
            row()
                .key("toast")
                .role("status")
                .max_w(520.0)
                .px(16.0)
                .py(11.0)
                .radius(theme::RADIUS)
                .fill(fill)
                .shadow(12.0, 32.0, palette.black.alpha(0.16))
                .on_press(|state: &mut UiState| state.notice = None)
                .child(
                    text(message.to_owned())
                        .shrink()
                        .wrap()
                        .font(theme::BODY)
                        .color(ink),
                ),
        )
}
