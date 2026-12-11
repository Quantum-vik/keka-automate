use chrono::NaiveDate;
use keka_domain::time_off::TimeOffKind;
use rune::{Color, El, Icon, Tx, col, row, text};

use super::{ALERT, DISMISS, HOLIDAY, LEAVE, PAUSED, UPDATE, WFH, format_day, line_icon};
use crate::ui::commands::Command;
use crate::ui::state::{Status, UiState};
use crate::ui::theme::{self, Theme};

pub const RELEASES_PAGE: &str = "https://github.com/Quantum-vik/keka-automate/releases/latest";

pub fn banners(state: &UiState, status: &Status, theme: &Theme) -> El {
    let palette = &theme.kit.c;
    let today = state.now.date();
    let mut column = col().key("banners").w_full().gap(10.0);
    if let Some(latest) = &state.update_available {
        let download = row()
            .key("update-download")
            .role("link")
            .label("Download")
            .focusable(true)
            .h(32.0)
            .px(12.0)
            .center()
            .radius(theme::RADIUS)
            .fill(palette.bg_accent)
            .hover(palette.submit_hover)
            .on_press(|_: &mut UiState, tx: &mut Tx| {
                let _ = tx.open_url(RELEASES_PAGE);
            })
            .child(
                text("Download")
                    .font(theme::LABEL)
                    .color(palette.text_inverse)
                    .a11y_hidden(),
            );
        column = column.child(
            banner(
                "update-banner",
                palette.info.bg,
                &UPDATE,
                palette.icon_accent,
                format!(
                    "Version {latest} is available. You have {}.",
                    env!("CARGO_PKG_VERSION")
                ),
                palette.text_base,
            )
            .child(download),
        );
    }
    if status.is_paused {
        column = column.child(banner(
            "off-banner",
            theme.quiet_strip,
            &PAUSED,
            palette.text_muted,
            "Automation is paused. No auto clock-in or clock-out until you resume.".to_owned(),
            palette.text_base,
        ));
    } else if let Some(time_off) = status.time_off_on(today) {
        let (label, glyph) = match time_off.kind {
            TimeOffKind::Holiday => ("Holiday", &HOLIDAY),
            TimeOffKind::Wfh => ("Working off-site", &WFH),
            TimeOffKind::Leave => ("On leave", &LEAVE),
        };
        let note = if time_off.note.is_empty() {
            String::new()
        } else {
            format!(": {}", time_off.note)
        };
        column = column.child(banner(
            "off-banner",
            palette.info.bg,
            glyph,
            palette.danger.icon,
            format!("{label} today{note}. Auto-punch is skipped."),
            palette.text_base,
        ));
    }
    if let Some(failure) = &status.last_failure {
        let failure_timestamp_ms = failure.timestamp_ms;
        let stamp = NaiveDate::parse_from_str(&failure.date, "%Y-%m-%d")
            .map(|date| format!("{} · {} — ", format_day(date, today), failure.time))
            .unwrap_or_default();
        let dismiss = row()
            .key("failure-dismiss")
            .role("button")
            .label("Dismiss punch failure alert")
            .focusable(true)
            .size(30.0, 30.0)
            .center()
            .radius(6.0)
            .hover(theme.band_hover)
            .on_press(move |state: &mut UiState| {
                state.send(Command::DismissFailure(failure_timestamp_ms));
            })
            .child(line_icon(&DISMISS, 14.0, Color::WHITE));
        column = column.child(
            banner(
                "failure-banner",
                theme.fail_fill,
                &ALERT,
                Color::WHITE,
                format!("{stamp}{}. Check Keka.", failure.message),
                Color::WHITE,
            )
            .role("alert")
            .child(dismiss),
        );
    }
    column
}

fn banner(
    key: &str,
    fill: Color,
    glyph: &'static Icon,
    glyph_color: Color,
    message: String,
    ink: Color,
) -> El {
    row()
        .key(key)
        .w_full()
        .min_h(44.0)
        .pl(14.0)
        .pr(12.0)
        .py(10.0)
        .gap(10.0)
        .center_y()
        .radius(theme::RADIUS)
        .fill(fill)
        .child(line_icon(glyph, 20.0, glyph_color))
        .child(
            text(message)
                .grow(1.0)
                .shrink()
                .wrap()
                .font(theme::BODY_STRONG)
                .color(ink),
        )
}
