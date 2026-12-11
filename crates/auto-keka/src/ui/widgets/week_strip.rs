use keka_domain::stats::WeekDay;
use keka_domain::time_off::{TimeOff, TimeOffKind};
use rune::{El, col, el, row, text};

use super::{format_hours, hairline};
use crate::ui::state::{Status, UiState};
use crate::ui::theme::{self, Theme};

pub fn week_strip(state: &UiState, status: &Status, is_live: bool, theme: &Theme) -> El {
    let mut days = row().key("week").w_full();
    for (index, day) in status.week.iter().enumerate() {
        if index > 0 {
            days = days.child(
                el().w(theme::HAIRLINE)
                    .h_full()
                    .fill(theme.kit.c.border_base),
            );
        }
        days = days.child(week_day(state, status, day, is_live, theme));
    }
    col().w_full().gap(10.0).child(hairline(theme)).child(days)
}

fn week_day(state: &UiState, status: &Status, day: &WeekDay, is_live: bool, theme: &Theme) -> El {
    let palette = &theme.kit.c;
    let time_off = status.time_off_on(day.date);
    let is_off = time_off.is_some_and(|entry| entry.kind != TimeOffKind::Wfh);
    let is_left_open = day.is_left_open && !is_off;
    let worked_minutes = match (day.punches.first_in, day.punches.last_out) {
        (Some(first_in), None) if day.is_today && is_live => {
            (state.now.time() - first_in).num_minutes()
        }
        _ => day.punches.worked_minutes(),
    };
    let worked = if worked_minutes > 0 {
        format_hours(worked_minutes)
    } else {
        String::new()
    };
    let numeral_color = if is_off {
        palette.danger.fg
    } else if day.is_today {
        palette.text_accent
    } else if day.is_future {
        palette.text_faint
    } else {
        palette.text_base
    };
    let mut numeral = el()
        .size(46.0, 46.0)
        .ml(-7.0)
        .mt(2.0)
        .mb(4.0)
        .center()
        .child(
            text(day.date.format("%-d").to_string())
                .font(theme::HEADLINE)
                .color(numeral_color),
        );
    if day.is_today {
        numeral = numeral.radius(23.0).border(2.5, palette.icon_accent);
    }
    let note = if is_left_open {
        text("No clock-out")
            .font(theme::SMALL_STRONG)
            .color(palette.warning.fg)
    } else {
        text(worked.clone())
            .font(theme::NUMERAL_SMALL)
            .color(palette.text_base)
    };
    let detail = describe_day(day, time_off, is_off, !worked.is_empty(), theme);
    let weekday_color = if day.is_today {
        palette.text_accent
    } else {
        palette.text_muted
    };
    col()
        .key(day.date.format("day-%a").to_string().to_lowercase())
        .grow(1.0)
        .pt(8.0)
        .px(12.0)
        .pb(2.0)
        .child(
            text(day.date.format("%a").to_string())
                .font(theme::LABEL)
                .color(weekday_color),
        )
        .child(numeral)
        .child(note.min_h(24.0))
        .child(detail)
}

fn describe_day(
    day: &WeekDay,
    time_off: Option<&TimeOff>,
    is_off: bool,
    has_worked: bool,
    theme: &Theme,
) -> El {
    let palette = &theme.kit.c;
    match time_off {
        Some(entry) if !has_worked => {
            let label = match entry.kind {
                TimeOffKind::Holiday => "Holiday",
                TimeOffKind::Wfh => "Off-site",
                TimeOffKind::Leave => "Leave",
            };
            let note = if entry.note.is_empty() {
                label
            } else {
                entry.note.as_str()
            };
            let color = if is_off {
                palette.danger.fg
            } else {
                palette.text_muted
            };
            text(note.to_owned()).font(theme::SMALL_STRONG).color(color)
        }
        _ => {
            let format_clock_time = |time: Option<chrono::NaiveTime>| {
                time.map(|time| time.format("%H:%M").to_string())
                    .unwrap_or_default()
            };
            let times = match day.punches.first_in {
                Some(_) => format!(
                    "{}–{}",
                    format_clock_time(day.punches.first_in),
                    format_clock_time(day.punches.last_out)
                ),
                None => "—".to_owned(),
            };
            let color = if day.is_future {
                palette.text_faint
            } else {
                palette.text_muted
            };
            text(times).font(theme::SMALL).color(color)
        }
    }
}
