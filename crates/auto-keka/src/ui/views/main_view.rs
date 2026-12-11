use keka_domain::punch::PunchAction;
use rune::{El, Icon, LoopSpec, ScrollSpec, col, el, row, text};

use crate::ui::commands::Command;
use crate::ui::state::{Mark, Today, UiState};
use crate::ui::theme::{self, Theme};
use crate::ui::widgets::{
    CLOCK_IN, CLOCK_OUT, REFRESH, activity_list, banners, device_pass, hairline, line_icon,
    next_punch, page_heading, stats_row, status_hero, week_strip,
};

const CONTENT_WIDTH: f32 = 820.0;
const SECTION_GAP: f32 = 22.0;

pub fn view(state: &UiState, theme: &Theme) -> El {
    let Some(status) = &state.status else {
        return el();
    };
    let today = state.summarize_today(status);
    let content = col()
        .key("dashboard")
        .w_full()
        .max_w(CONTENT_WIDTH)
        .self_center()
        .px(24.0)
        .pt(20.0)
        .pb(28.0)
        .gap(SECTION_GAP)
        .child(banners(state, status, theme))
        .child(status_hero(state, status, &today, theme))
        .child(actions(state, &today, theme))
        .child(
            row()
                .w_full()
                .gap(24.0)
                .child(next_punch(state, status, &today, theme))
                .child(el().w(theme::HAIRLINE).fill(theme.kit.c.border_base))
                .child(device_pass(state, status, &today, theme)),
        )
        .child(
            col()
                .w_full()
                .gap(12.0)
                .child(page_heading(theme, "This week"))
                .child(week_strip(state, status, today.is_live, theme))
                .child(stats_row(status, theme)),
        )
        .child(
            col()
                .w_full()
                .gap(8.0)
                .child(page_heading(theme, "Activity"))
                .child(hairline(theme))
                .child(activity_list(state, status, theme)),
        );
    col()
        .key("dashboard-scroll")
        .w_full()
        .h_full()
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(content)
}

fn actions(state: &UiState, today: &Today, theme: &Theme) -> El {
    let clock_out_label = if today.is_carried {
        "Records the clock-out in Keka now, closing the session left open"
    } else {
        "Clock out now"
    };
    let is_overdue = today.mark == Mark::Overdue;
    row()
        .key("actions")
        .w_full()
        .gap(10.0)
        .child(action_button(
            state,
            theme,
            &ActionLook {
                key: "clock-in",
                label: "Clock in",
                help: if today.is_live {
                    "Already clocked in"
                } else {
                    "Clock in now"
                },
                glyph: &CLOCK_IN,
                command: Command::Punch(PunchAction::In),
                is_done: today.is_live,
                is_urged: false,
            },
        ))
        .child(action_button(
            state,
            theme,
            &ActionLook {
                key: "clock-out",
                label: "Clock out",
                help: if is_clocked_out(state, today) {
                    "Already clocked out"
                } else {
                    clock_out_label
                },
                glyph: &CLOCK_OUT,
                command: Command::Punch(PunchAction::Out),
                is_done: is_clocked_out(state, today),
                is_urged: is_overdue,
            },
        ))
        .child(action_button(
            state,
            theme,
            &ActionLook {
                key: "refresh",
                label: "Refresh",
                help: "Ask Keka for today's state",
                glyph: &REFRESH,
                command: Command::Refresh,
                is_done: false,
                is_urged: false,
            },
        ))
}

fn is_clocked_out(state: &UiState, today: &Today) -> bool {
    !today.is_clocked_in && !state.needs_sign_in
}

struct ActionLook {
    key: &'static str,
    label: &'static str,
    help: &'static str,
    glyph: &'static Icon,
    command: Command,
    is_done: bool,
    is_urged: bool,
}

fn action_button(state: &UiState, theme: &Theme, look: &ActionLook) -> El {
    let palette = &theme.kit.c;
    let is_working = state.is_running(&look.command);
    let is_waiting = state.is_busy() && !is_working;
    let (fill, stroke, ink, glyph_color) = if look.is_urged {
        (
            palette.bg_accent,
            palette.bg_accent,
            palette.text_inverse,
            palette.text_inverse,
        )
    } else if is_working {
        (
            palette.bg_base,
            palette.icon_accent,
            palette.text_accent,
            palette.icon_accent,
        )
    } else if look.is_done {
        (
            palette.bg_base,
            palette.border_base,
            palette.text_faint,
            palette.text_faint,
        )
    } else {
        (
            palette.bg_base,
            palette.border_strong,
            palette.text_base,
            palette.icon_accent,
        )
    };
    let command = look.command.clone();
    let mut button = row()
        .key(look.key)
        .role("button")
        .label(look.label)
        .help(look.help)
        .focusable(true)
        .grow(1.0)
        .h(44.0)
        .gap(8.0)
        .center()
        .radius(theme::RADIUS)
        .fill(fill)
        .border(theme::HAIRLINE, stroke)
        .hover(if look.is_urged {
            palette.submit_hover
        } else {
            palette.hover
        })
        .press(palette.pressed)
        .on_press(move |state: &mut UiState| {
            if !state.is_busy() {
                state.send(command.clone());
            }
        })
        .child(line_icon(look.glyph, 18.0, glyph_color))
        .child(text(look.label).font(theme::LABEL).color(ink).a11y_hidden());
    if is_working {
        button = button.inert().clip_rounded(theme::RADIUS).child(
            el().absolute(0.0, 41.0)
                .w_frac(0.35)
                .h(3.0)
                .fill(palette.icon_accent)
                .looping(LoopSpec::slide(1.4, [-1.0, 0.0], [2.9, 0.0]))
                .a11y_hidden(),
        );
    } else if is_waiting {
        button = button.opacity(0.45).inert();
    }
    button
}
