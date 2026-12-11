use chrono::NaiveDate;
use keka_domain::time_off::{TimeOff, TimeOffKind};
use rune::{El, ScrollSpec, TextStyle, col, el, row, text};

use super::onboarding::schedule_fields;
use super::titlebar::TITLEBAR_HEIGHT;
use crate::ui::commands::Command;
use crate::ui::state::{Status, UiState};
use crate::ui::theme::{self, Theme};
use crate::ui::widgets::{
    CLOSE, format_calendar_day, ghost_button, hairline, line_icon, primary_button, show_disabled,
    text_field,
};

const SHEET_WIDTH: f32 = 480.0;
const SHEET_TITLE: TextStyle = TextStyle {
    size: 24.0,
    ..theme::TITLE
};

pub fn view(state: &UiState, theme: &Theme) -> El {
    let palette = &theme.kit.c;
    let Some(status) = &state.status else {
        return el();
    };
    let header = row()
        .w_full()
        .h(56.0)
        .center_y()
        .justify_between()
        .child(text("Settings").font(SHEET_TITLE).color(palette.text_base))
        .child(
            row()
                .key("settings-close")
                .role("button")
                .label("Close settings")
                .focusable(true)
                .size(32.0, 32.0)
                .center()
                .radius(theme::FIELD_RADIUS)
                .hover(palette.hover)
                .on_press(close_settings)
                .child(line_icon(&CLOSE, 14.0, palette.text_muted)),
        );
    let sheet = col()
        .key("settings")
        .role("dialog")
        .label("Settings")
        .modal(true, close_settings)
        .w(SHEET_WIDTH)
        .shrink()
        .min_h(0.0)
        .px(24.0)
        .pb(18.0)
        .radius(theme::SHEET_RADIUS)
        .fill(palette.bg_base)
        .shadow(
            12.0,
            32.0,
            palette.black.alpha(if theme.kit.dark { 0.5 } else { 0.16 }),
        )
        .scroll(ScrollSpec::default())
        .child(header)
        .child(account_section(state, status, theme))
        .child(schedule_section(state, theme))
        .child(time_off_section(state, status, theme))
        .child(automation_section(status, theme))
        .child(version_footer(theme));
    col()
        .key("settings-scrim")
        .absolute(0.0, TITLEBAR_HEIGHT)
        .w_full()
        .h_full()
        .pt(12.0)
        .pb(TITLEBAR_HEIGHT + 12.0)
        .items_center()
        .fill(theme.scrim)
        .on_press(close_settings)
        .child(sheet)
}

fn close_settings(state: &mut UiState) {
    state.settings_open = false;
}

fn section(theme: &Theme, key: &str, title: &str) -> El {
    col()
        .key(key)
        .w_full()
        .gap(12.0)
        .pb(18.0)
        .child(hairline(theme))
        .child(
            text(title.to_owned())
                .mt(6.0)
                .font(theme::SECTION)
                .color(theme.kit.c.text_base),
        )
}

fn meta(theme: &Theme, message: String) -> El {
    text(message)
        .w_full()
        .wrap()
        .font(theme::BODY)
        .color(theme.kit.c.text_muted)
}

fn account_section(state: &UiState, status: &Status, theme: &Theme) -> El {
    let signed_in = if status.has_session && !state.needs_sign_in {
        "Signed in to Keka on this computer."
    } else {
        "Not signed in to Keka."
    };
    let mut sign_in_button = ghost_button(
        theme,
        "settings-sign-in",
        "Sign in with Keka",
        |state: &mut UiState| state.send(Command::SignIn),
    );
    if state.is_running(&Command::SignIn) {
        sign_in_button = show_disabled(sign_in_button);
    }
    section(theme, "settings-account", "Keka account")
        .child(text_field(
            theme,
            "Keka URL",
            "https://your-company.keka.com",
            &state.tenant_url,
            |state| &mut state.tenant_url,
            theme::FIELD_HEIGHT,
        ))
        .child(meta(theme, signed_in.to_owned()))
        .child(
            row()
                .w_full()
                .gap(10.0)
                .justify_end()
                .child(sign_in_button)
                .child(primary_button(
                    theme,
                    "settings-save-url",
                    "Save URL",
                    |state: &mut UiState| {
                        let tenant_url = state.tenant_url.text.trim().to_owned();
                        state.send(Command::SaveTenantUrl(tenant_url));
                    },
                )),
        )
}

fn schedule_section(state: &UiState, theme: &Theme) -> El {
    section(theme, "settings-schedule", "Schedule, Monday to Friday")
        .child(schedule_fields(state, theme, theme::FIELD_HEIGHT))
        .child(
            row()
                .w_full()
                .justify_end()
                .child(show_disabled(primary_button(
                    theme,
                    "settings-save-schedule",
                    "Save & apply schedule",
                    |state: &mut UiState| {
                        state.send(Command::ApplySchedule {
                            in_time: state.in_time.text.clone(),
                            out_time: state.out_time.text.clone(),
                        });
                    },
                ))),
        )
}

fn time_off_section(state: &UiState, status: &Status, theme: &Theme) -> El {
    let palette = &theme.kit.c;
    let mut kinds = row().key("time-off-kind").gap(6.0);
    for (kind, label) in [
        (TimeOffKind::Leave, "Leave"),
        (TimeOffKind::Holiday, "Holiday"),
        (TimeOffKind::Wfh, "WFH / off"),
    ] {
        let is_chosen = state.time_off_kind == kind;
        kinds = kinds.child(
            row()
                .key(format!("time-off-{label}").to_lowercase())
                .role("radio")
                .label(label)
                .checked(is_chosen)
                .focusable(true)
                .h(40.0)
                .px(12.0)
                .center()
                .radius(theme::FIELD_RADIUS)
                .fill(if is_chosen {
                    palette.pressed
                } else {
                    palette.bg_base
                })
                .border(
                    theme::HAIRLINE,
                    if is_chosen {
                        palette.icon_accent
                    } else {
                        palette.border_strong
                    },
                )
                .on_press(move |state: &mut UiState| state.time_off_kind = kind)
                .child(
                    text(label)
                        .font(theme::LABEL)
                        .color(palette.text_base)
                        .a11y_hidden(),
                ),
        );
    }
    let add = row()
        .w_full()
        .gap(10.0)
        .items_end()
        .child(
            text_field(
                theme,
                "Date",
                "YYYY-MM-DD",
                &state.time_off_date,
                |state| &mut state.time_off_date,
                theme::FIELD_HEIGHT,
            )
            .grow(1.0),
        )
        .child(kinds)
        .child(primary_button(
            theme,
            "time-off-add",
            "Add",
            |state: &mut UiState| {
                state.send(Command::AddTimeOff(TimeOff {
                    date: state.time_off_date.text.trim().to_owned(),
                    kind: state.time_off_kind,
                    note: String::new(),
                }));
            },
        ));
    let mut list = col().key("time-off-list").w_full();
    if status.time_off.is_empty() {
        list = list.child(
            text("No time off scheduled.")
                .font(theme::BODY)
                .color(palette.text_faint),
        );
    }
    let today = state.now.date();
    for entry in &status.time_off {
        list = list.child(time_off_row(entry, today, theme));
    }
    section(theme, "settings-time-off", "Time off")
        .child(meta(
            theme,
            "Auto-punch skips these dates: holidays, leave, or days you handle yourself."
                .to_owned(),
        ))
        .child(add)
        .child(list)
}

fn time_off_row(entry: &TimeOff, today: NaiveDate, theme: &Theme) -> El {
    let palette = &theme.kit.c;
    let date = NaiveDate::parse_from_str(&entry.date, "%Y-%m-%d").ok();
    let is_past = date.is_some_and(|date| date < today);
    let label = match entry.kind {
        TimeOffKind::Leave => "Leave",
        TimeOffKind::Holiday => "Holiday",
        TimeOffKind::Wfh => "WFH / off",
    };
    let removed_date = entry.date.clone();
    row()
        .key(format!("time-off-{}", entry.date))
        .w_full()
        .py(8.0)
        .gap(10.0)
        .center_y()
        .opacity(if is_past { 0.55 } else { 1.0 })
        .child(
            text(date.map_or_else(
                || entry.date.clone(),
                |date| format_calendar_day(date, today),
            ))
            .w(120.0)
            .font(theme::BODY_STRONG)
            .color(palette.text_base),
        )
        .child(
            text(if entry.note.is_empty() {
                label.to_owned()
            } else {
                entry.note.clone()
            })
            .grow(1.0)
            .shrink()
            .truncate()
            .font(theme::BODY)
            .color(if entry.kind == TimeOffKind::Wfh {
                palette.text_muted
            } else {
                palette.danger.fg
            }),
        )
        .child(
            row()
                .key(format!("time-off-remove-{}", entry.date))
                .role("button")
                .label("Remove")
                .focusable(true)
                .h(30.0)
                .px(10.0)
                .center()
                .radius(theme::FIELD_RADIUS)
                .hover(palette.hover)
                .on_press(move |state: &mut UiState| {
                    state.send(Command::RemoveTimeOff(removed_date.clone()));
                })
                .child(
                    text("Remove")
                        .font(theme::LABEL)
                        .color(palette.text_muted)
                        .a11y_hidden(),
                ),
        )
}

fn automation_section(status: &Status, theme: &Theme) -> El {
    let (sub_line, toggle_label, toggle) = if status.is_paused {
        (
            "Paused. Nothing is punched until you resume.",
            "Resume",
            Command::Resume,
        )
    } else {
        ("Running on your schedule.", "Pause", Command::Pause)
    };
    section(theme, "settings-automation", "Automation")
        .child(
            row()
                .w_full()
                .center_y()
                .justify_between()
                .child(
                    col()
                        .gap(2.0)
                        .child(
                            text("Auto clock-in and clock-out")
                                .font(theme::BODY_STRONG)
                                .color(theme.kit.c.text_base),
                        )
                        .child(meta(theme, sub_line.to_owned())),
                )
                .child(ghost_button(
                    theme,
                    "settings-pause",
                    toggle_label,
                    move |state: &mut UiState| state.send(toggle.clone()),
                )),
        )
        .child(row().w_full().justify_end().child(ghost_button(
            theme,
            "settings-export",
            "Export attendance (CSV)",
            |state: &mut UiState| state.send(Command::ExportCsv),
        )))
}

fn version_footer(theme: &Theme) -> El {
    text(concat!("Auto-Keka ", env!("CARGO_PKG_VERSION")))
        .key("settings-version")
        .w_full()
        .pt(12.0)
        .border_sides([theme::HAIRLINE, 0.0, 0.0, 0.0], theme.kit.c.border_base)
        .font(theme::LABEL)
        .color(theme.kit.c.text_faint)
}
