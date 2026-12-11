use chrono::NaiveDate;
use keka_domain::history::HistoryKind;
use rune::{El, ScrollSpec, col, el, row, text};

use super::{format_calendar_day, format_day};
use crate::ui::state::{Status, UiState};
use crate::ui::theme::{self, Theme};

pub fn activity_list(state: &UiState, status: &Status, theme: &Theme) -> El {
    let palette = &theme.kit.c;
    let today = state.now.date();
    if status.activity.is_empty() {
        return text("Punches, sign-ins and errors will show up here.")
            .key("activity")
            .py(10.0)
            .font(theme::BODY)
            .color(palette.text_faint);
    }
    let mut rows = col().key("activity").w_full();
    for (index, entry) in status.activity.iter().enumerate() {
        let day = NaiveDate::parse_from_str(&entry.date, "%Y-%m-%d")
            .map_or_else(|_| entry.date.clone(), |date| format_day(date, today));
        let mark = el().size(8.0, 8.0).radius(4.0).a11y_hidden();
        let mark = match entry.kind {
            HistoryKind::In => mark.fill(palette.icon_accent),
            HistoryKind::Out => mark.fill(palette.text_muted),
            HistoryKind::Info => mark.border(theme::HAIRLINE, palette.text_faint),
        };
        let mut line = row()
            .key(format!("activity-{index}"))
            .w_full()
            .py(7.0)
            .gap(12.0)
            .center_y()
            .child(
                text(format!("{day} · {}", entry.time))
                    .w(136.0)
                    .font(theme::LEGEND)
                    .color(palette.text_muted),
            )
            .child(mark)
            .child(
                text(humanize_dates(&entry.message, today))
                    .shrink()
                    .truncate()
                    .font(theme::BODY)
                    .color(palette.text_base),
            );
        if index > 0 {
            line = line.border_sides([theme::HAIRLINE, 0.0, 0.0, 0.0], palette.border_base);
        }
        rows = rows.child(line);
    }
    rows.max_h(206.0).scroll(ScrollSpec::default())
}

// ISO dates inside a message read like the stamps; the history text itself is unchanged.
fn humanize_dates(message: &str, today: NaiveDate) -> String {
    let mut humanized = String::with_capacity(message.len());
    let mut rest = message;
    while let Some(start) = rest.find(|character: char| character.is_ascii_digit()) {
        let candidate = rest.get(start..start + 10).unwrap_or_default();
        humanized.push_str(&rest[..start]);
        match NaiveDate::parse_from_str(candidate, "%Y-%m-%d") {
            Ok(date) if candidate.len() == 10 => {
                humanized.push_str(&format_calendar_day(date, today));
                rest = &rest[start + 10..];
            }
            _ => {
                humanized.push_str(&rest[start..=start]);
                rest = &rest[start + 1..];
            }
        }
    }
    humanized.push_str(rest);
    humanized
}
