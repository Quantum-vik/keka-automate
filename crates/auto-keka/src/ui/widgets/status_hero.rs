use chrono::NaiveDate;
use rune::{Cycle, El, col, el, row, text};

use super::{format_clock, format_duration};
use crate::ui::state::{Mark, Status, Today, UiState};
use crate::ui::theme::{self, Theme};

pub fn status_hero(state: &UiState, status: &Status, today: &Today, theme: &Theme) -> El {
    let palette = &theme.kit.c;
    let (mark_color, headline_color) = match today.mark {
        Mark::Live => (palette.icon_accent, palette.text_base),
        Mark::Out => (palette.text_faint, palette.text_base),
        Mark::Overdue | Mark::Carried => (palette.warning.icon, palette.text_base),
        Mark::Expired => (palette.danger.icon, palette.danger.fg),
    };
    let headline = match (today.mark, today.is_clocked_in) {
        (Mark::Expired, _) => "Session expired",
        (_, true) => "Clocked in",
        (_, false) => "Clocked out",
    };
    let (sub_line_style, sub_line_color) = match today.mark {
        Mark::Overdue | Mark::Carried => (theme::BODY_STRONG, palette.warning.fg),
        _ => (theme::BODY, palette.text_muted),
    };
    let (timer, timer_color) = if today.is_start_unknown {
        ("--:--:--".to_owned(), palette.text_faint)
    } else {
        let worked = today.worked.unwrap_or_default();
        let color = if today.is_carried || today.mark == Mark::Expired {
            palette.text_faint
        } else {
            palette.text_base
        };
        (format_duration(worked), color)
    };
    col()
        .key("hero")
        .w_full()
        .gap(6.0)
        .child(
            text(state.now.format("%A, %B %-d").to_string())
                .key("hero-date")
                .font(theme::LABEL)
                .color(palette.text_muted),
        )
        .child(
            row()
                .key("hero-status")
                .role("status")
                .label(headline)
                .center_y()
                .gap(12.0)
                .child(state_mark(today.mark, mark_color))
                .child(
                    text(headline)
                        .font(theme::DISPLAY)
                        .color(headline_color)
                        .a11y_hidden(),
                ),
        )
        .child(
            text(describe_punches(state, status, today))
                .key("hero-sub")
                .w_full()
                .wrap()
                .font(sub_line_style)
                .color(sub_line_color),
        )
        .child(
            row()
                .center_y()
                .gap(10.0)
                .mt(4.0)
                .child(
                    text(timer)
                        .key("hero-timer")
                        .font(theme::TITLE)
                        .color(timer_color),
                )
                .child(
                    text("worked today")
                        .font(theme::BODY)
                        .color(palette.text_muted),
                ),
        )
        .child(day_rail(status, today, theme))
}

fn state_mark(mark: Mark, color: rune::Color) -> El {
    let state_mark = el().w(8.0).h(29.0).radius(2.0).fill(color).a11y_hidden();
    if mark != Mark::Live {
        return state_mark;
    }
    state_mark.cycle(Cycle {
        period: 2.4,
        phase: 0.0,
        stops: &[(0.0, 1.0), (0.5, 0.35), (1.0, 1.0)],
        still: 1.0,
        fps: Cycle::DISPLAY_RATE,
    })
}

fn describe_punches(state: &UiState, status: &Status, today: &Today) -> String {
    let scheduled_out = format_clock(status.schedule_out);
    let clock = |moment: chrono::NaiveDateTime| format_clock(moment.time());
    let since = status.clocked_in_at.map(clock);
    match today.mark {
        Mark::Expired => {
            "Keka signed this device out. Use “Sign in again” under the device pass.".to_owned()
        }
        Mark::Overdue => format!(
            "{}The {scheduled_out} auto clock-out hasn't happened. Clock out now if you're done.",
            since
                .map(|since| format!("Since {since}. "))
                .unwrap_or_default()
        ),
        Mark::Carried => format!(
            "Still clocked in from {}. Clock out in Keka if you're done.",
            status
                .unclosed_day
                .map(|day| name_recent_day(day, state.now.date()))
                .unwrap_or_default()
        ),
        Mark::Live | Mark::Out if today.is_clocked_in => match since {
            Some(since) => format!("Since {since}, by automation"),
            None => "Clock-in time not recorded here".to_owned(),
        },
        Mark::Live | Mark::Out => match (status.clocked_out_at, since) {
            (Some(clocked_out_at), _) if today.has_clocked_out_after_in => {
                match (status.clocked_in_at, today.worked) {
                    (Some(_), Some(worked)) => format!(
                        "At {}, after {}",
                        clock(clocked_out_at),
                        format_duration(worked)
                    ),
                    _ => format!("At {}", clock(clocked_out_at)),
                }
            }
            (_, Some(since)) => format!("In at {since}, no clock-out recorded"),
            _ => "No punches today".to_owned(),
        },
    }
}

fn name_recent_day(day: NaiveDate, today: NaiveDate) -> String {
    if (today - day).num_days() < 6 {
        day.format("%A").to_string()
    } else {
        day.format("%b %-d").to_string()
    }
}

// Solid up to now over a dashed track to the scheduled clock-out; it fills only from a real
// clock-in.
#[allow(
    clippy::cast_precision_loss,
    reason = "minutes within one day are exact in f32"
)]
fn day_rail(status: &Status, today: &Today, theme: &Theme) -> El {
    let palette = &theme.kit.c;
    let window_minutes = (status.schedule_out - status.schedule_in)
        .num_minutes()
        .max(1);
    let filled = status
        .clocked_in_at
        .zip(today.worked)
        .map(|(clocked_in_at, worked)| {
            let work_end = clocked_in_at + worked;
            let minutes = (work_end - work_end.date().and_time(status.schedule_in)).num_minutes();
            minutes.clamp(0, window_minutes) as f32 / window_minutes as f32
        });
    let bar_color = match today.mark {
        Mark::Live => palette.icon_accent,
        Mark::Overdue => palette.warning.icon,
        Mark::Expired => palette.danger.icon.alpha(0.5),
        Mark::Out | Mark::Carried => palette.text_faint,
    };
    let mut rail = row()
        .key("hero-rail")
        .w_full()
        .h(12.0)
        .mt(8.0)
        .center_y()
        .a11y_hidden()
        .child(
            el().absolute(0.0, 5.0)
                .w_full()
                .h(2.0)
                .border_sides([2.0, 0.0, 0.0, 0.0], palette.border_strong)
                .border_dash(4.0, 4.0),
        );
    if let Some(filled) = filled {
        rail = rail.child(
            row()
                .w_frac(filled)
                .h(4.0)
                .radius(2.0)
                .fill(bar_color)
                .center_y()
                .justify_end()
                .child(el().w(2.0).h(12.0).mr(-1.0).radius(1.0).fill(bar_color)),
        );
    }
    col().w_full().gap(6.0).child(rail).child(
        row()
            .w_full()
            .justify_between()
            .child(rail_label(theme, format_clock(status.schedule_in)))
            .child(rail_label(theme, format_clock(status.schedule_out))),
    )
}

fn rail_label(theme: &Theme, label: String) -> El {
    text(label)
        .font(theme::LEGEND)
        .color(theme.kit.c.text_muted)
}
