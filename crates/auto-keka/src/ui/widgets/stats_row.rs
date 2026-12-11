use rune::{El, row, text};

use super::format_hours;
use crate::ui::state::Status;
use crate::ui::theme::{self, Theme};

pub fn stats_row(status: &Status, theme: &Theme) -> El {
    let palette = &theme.kit.c;
    let week = status.stats.week;
    let stat = |key: &str, figure: String, label: &str, is_warning: bool| {
        row()
            .key(key)
            .center_y()
            .gap(6.0)
            .child(
                text(figure)
                    .font(theme::NUMERAL_SMALL)
                    .color(if is_warning {
                        palette.warning.fg
                    } else {
                        palette.text_base
                    }),
            )
            .child(
                text(label.to_owned())
                    .font(theme::BODY)
                    .color(palette.text_muted),
            )
    };
    row()
        .key("stats")
        .w_full()
        .gap(22.0)
        .center_y()
        .child(stat(
            "stat-worked",
            format_hours(week.worked_minutes),
            "worked",
            false,
        ))
        .child(stat(
            "stat-days",
            week.days_present.to_string(),
            "days present",
            false,
        ))
        .child(stat(
            "stat-late",
            week.late_days.to_string(),
            "late",
            week.late_days > 0,
        ))
        .child(rune::el().grow(1.0))
        .child(stat(
            "stat-month",
            format_hours(status.stats.month.worked_minutes),
            "this month",
            false,
        ))
}
