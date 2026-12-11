use rune::{El, col, el, row, text};

use super::{primary_button, show_disabled};
use crate::ui::commands::Command;
use crate::ui::state::{Mark, SessionExpiry, Status, Today, UiState, days_until};
use crate::ui::theme::{self, Theme};

const PASS_DAYS: i64 = 14;
const LOW_DAYS: i64 = 3;

pub fn device_pass(state: &UiState, status: &Status, today: &Today, theme: &Theme) -> El {
    let palette = &theme.kit.c;
    let panel = col().key("device-pass").grow(1.0).gap(4.0);
    if today.mark == Mark::Expired {
        let mut sign_in = primary_button(
            theme,
            "sign-in-again",
            "Sign in again",
            |state: &mut UiState| state.send(Command::SignIn),
        )
        .w_full()
        .mt(6.0);
        if state.is_running(&Command::SignIn) {
            sign_in = show_disabled(sign_in);
        }
        return panel
            .child(
                text("Session expired")
                    .font(theme::TITLE)
                    .color(palette.danger.fg),
            )
            .child(
                text("Keka signed this device out. Sign in again to resume automation.")
                    .w_full()
                    .wrap()
                    .font(theme::BODY)
                    .color(palette.text_muted),
            )
            .child(pass_cells(0, palette.danger.bg, palette.danger.bg))
            .child(sign_in);
    }
    match status.session_expiry {
        Some(SessionExpiry::DevicePass(expires_at)) => {
            let days = days_until(expires_at, state.now);
            let tone = if days <= LOW_DAYS {
                palette.warning.icon
            } else {
                palette.icon_accent
            };
            panel
                .child(
                    text(format!("{days} of {PASS_DAYS} days left"))
                        .key("device-pass-days")
                        .font(theme::TITLE)
                        .color(if days <= LOW_DAYS {
                            palette.warning.fg
                        } else {
                            palette.text_base
                        }),
                )
                .child(
                    text(format!(
                        "Device pass, re-auth by {}",
                        expires_at.format("%b %-d")
                    ))
                    .font(theme::BODY)
                    .color(palette.text_muted),
                )
                .child(pass_cells(days, tone, theme.cell))
        }
        Some(SessionExpiry::AccessToken(expires_at)) => panel
            .child(
                text("Signed in")
                    .key("device-pass-days")
                    .font(theme::TITLE)
                    .color(palette.text_base),
            )
            .child(
                text(format!(
                    "Keka session until {}, renewed automatically",
                    expires_at.format("%a %-I:%M %p")
                ))
                .w_full()
                .wrap()
                .font(theme::BODY)
                .color(palette.text_muted),
            ),
        None => panel,
    }
}

fn pass_cells(days: i64, filled: rune::Color, empty: rune::Color) -> El {
    let mut cells = row().w_full().h(12.0).gap(3.0).mt(6.0).a11y_hidden();
    for day in 0..PASS_DAYS {
        cells = cells.child(el().grow(1.0).h_full().radius(2.0).fill(if day < days {
            filled
        } else {
            empty
        }));
    }
    cells
}
