use keka_domain::punch::PunchAction;
use rune::{El, col, row, text};

use super::format_clock;
use crate::ui::state::{Status, Today, UiState};
use crate::ui::theme::{self, Theme};

pub fn next_punch(state: &UiState, status: &Status, today: &Today, theme: &Theme) -> El {
    let palette = &theme.kit.c;
    let panel = col().key("next-punch").grow(1.0).gap(4.0);
    if status.is_paused {
        return panel
            .child(
                text("No automatic punch")
                    .font(theme::TITLE)
                    .color(palette.text_base),
            )
            .child(
                text("Automation is paused. Resume it from the switch in the title bar.")
                    .w_full()
                    .wrap()
                    .font(theme::BODY)
                    .color(palette.text_muted),
            );
    }
    let next = &today.next_punch;
    let now = state.now;
    let title = match next.action {
        PunchAction::In => "Auto clock-in",
        PunchAction::Out => "Auto clock-out",
    };
    let at = format_clock(next.due_at.time());
    let day = match (next.due_at.date() - now.date()).num_days() {
        0 => "Today".to_owned(),
        1 => "Tomorrow".to_owned(),
        _ => next.due_at.format("%A").to_string(),
    };
    let when = if next.is_overdue {
        format!("Overdue, was {at}")
    } else {
        format!("{day}, {at}")
    };
    let skipped = if status.time_off_on(now.date()).is_some() {
        "Skipped today. Next: "
    } else {
        ""
    };
    let minutes = (next.due_at - now).num_minutes().abs();
    let countdown = if minutes >= 60 {
        format!("{}h {:02}m", minutes / 60, minutes % 60)
    } else {
        format!("{minutes}m")
    };
    let tone = if next.is_overdue {
        palette.warning.fg
    } else {
        palette.text_base
    };
    panel
        .child(text(title).key("next-title").font(theme::TITLE).color(tone))
        .child(
            text(format!("{skipped}{when}"))
                .key("next-when")
                .font(theme::BODY)
                .color(palette.text_muted),
        )
        .child(
            row()
                .center_y()
                .gap(6.0)
                .child(text(countdown).font(theme::TITLE).color(tone))
                .child(
                    text(if next.is_overdue { "late" } else { "from now" })
                        .font(theme::BODY)
                        .color(palette.text_muted),
                ),
        )
}
