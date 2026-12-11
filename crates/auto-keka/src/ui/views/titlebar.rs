use rune::{Color, El, Icon, Tx, el, row, text};

use crate::ui::commands::Command;
use crate::ui::state::UiState;
use crate::ui::theme::{self, Theme};
use crate::ui::widgets::{BRAND, CLOSE, MAXIMIZE, MINIMIZE, SETTINGS, line_icon};

pub const TITLEBAR_HEIGHT: f32 = 44.0;

pub fn view(state: &UiState, theme: &Theme, shows_controls: bool) -> El {
    let brand = row()
        .key("brand")
        .center_y()
        .gap(8.0)
        .child(line_icon(&BRAND, 20.0, Color::WHITE))
        .child(
            text("Auto\u{2060}-\u{2060}Keka")
                .font(theme::WORDMARK)
                .color(Color::WHITE),
        );
    let mut titlebar = row()
        .key("titlebar")
        .w_full()
        .h(TITLEBAR_HEIGHT)
        .pl(14.0)
        .pr(6.0)
        .gap(6.0)
        .center_y()
        .fill(theme.band)
        .window_drag()
        .child(brand)
        .child(el().grow(1.0));
    if shows_controls {
        titlebar = titlebar.child(automation_switch(state, theme)).child(
            band_button(theme, "settings", "Settings", &SETTINGS, 18.0, 34.0)
                .on_press(|state: &mut UiState| state.settings_open = !state.settings_open),
        );
    }
    titlebar.child(window_controls(theme))
}

fn automation_switch(state: &UiState, theme: &Theme) -> El {
    let is_on = !state.status.as_ref().is_some_and(|status| status.is_paused);
    let knob_x = if is_on { 14.0 } else { 2.0 };
    let track = el()
        .size(28.0, 16.0)
        .radius(8.0)
        .fill(if is_on {
            Color::WHITE.alpha(0.9)
        } else {
            theme.band_hover
        })
        .child(
            el().size(12.0, 12.0)
                .absolute(knob_x, 2.0)
                .radius(6.0)
                .fill(if is_on { theme.band } else { Color::WHITE }),
        );
    row()
        .key("automation")
        .role("switch")
        .label("Automation")
        .checked(is_on)
        .focusable(true)
        .h(30.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(theme::RADIUS)
        .hover(theme.band_hover)
        .on_press(move |state: &mut UiState| {
            state.send(if is_on {
                Command::Pause
            } else {
                Command::Resume
            });
        })
        .child(
            text(if is_on {
                "Automation on"
            } else {
                "Automation paused"
            })
            .font(theme::LABEL)
            .color(Color::WHITE)
            .a11y_hidden(),
        )
        .child(track.a11y_hidden())
}

fn band_button(
    theme: &Theme,
    key: &str,
    label: &str,
    glyph: &'static Icon,
    glyph_size: f32,
    width: f32,
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .size(width, 30.0)
        .center()
        .radius(theme::RADIUS)
        .hover(theme.band_hover)
        .child(line_icon(glyph, glyph_size, Color::WHITE))
}

fn window_controls(theme: &Theme) -> El {
    row()
        .key("window-controls")
        .gap(2.0)
        .ml(4.0)
        .pl(6.0)
        .border_sides([0.0, 0.0, 0.0, theme::HAIRLINE], theme.band_hover)
        .child(
            band_button(theme, "window-minimize", "Minimize", &MINIMIZE, 12.0, 34.0)
                .on_press(|_: &mut UiState, tx: &mut Tx| tx.minimize()),
        )
        .child(
            band_button(theme, "window-maximize", "Maximize", &MAXIMIZE, 12.0, 34.0)
                .on_press(|_: &mut UiState, tx: &mut Tx| tx.toggle_maximized()),
        )
        .child(
            band_button(theme, "window-close", "Close", &CLOSE, 12.0, 34.0)
                .hover(theme.close_hover)
                .on_press(|_: &mut UiState, tx: &mut Tx| tx.close_window()),
        )
}
