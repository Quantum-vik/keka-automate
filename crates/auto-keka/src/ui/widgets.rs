mod activity_list;
mod banners;
mod device_pass;
mod next_punch;
mod stats_row;
mod status_hero;
mod week_strip;

use chrono::{Datelike as _, NaiveDate, NaiveTime, TimeDelta};
use rune::{El, Icon, IntoPressHandler, TextEdit, col, el, icon, row, text};
use rune_kit::TextInput;

pub use activity_list::activity_list;
pub use banners::banners;
pub use device_pass::device_pass;
pub use next_punch::next_punch;
pub use stats_row::stats_row;
pub use status_hero::status_hero;
pub use week_strip::week_strip;

use super::state::UiState;
use super::theme::{self, Theme};

macro_rules! line_icon {
    ($name:ident, $view:literal, $stroke:literal, $body:literal) => {
        pub static $name: Icon = Icon {
            name: concat!("auto-keka-", stringify!($name)),
            view: $view,
            body: concat!(
                r#"<g fill="none" stroke="currentColor" stroke-width=""#,
                $stroke,
                r#"" stroke-linecap="round" stroke-linejoin="round">"#,
                $body,
                "</g>"
            ),
        };
    };
}

line_icon!(
    BRAND,
    20.0,
    "1.6",
    r#"<rect x="2.5" y="4" width="15" height="13.5" rx="2"/><path d="M6.5 2v4M13.5 2v4M6.8 11.2l2.3 2.3 4.2-4.4"/>"#
);
line_icon!(
    SETTINGS,
    18.0,
    "1.5",
    r#"<path d="M2.5 5.5h13M2.5 12.5h13"/><circle cx="11.5" cy="5.5" r="2"/><circle cx="6.5" cy="12.5" r="2"/>"#
);
line_icon!(MINIMIZE, 12.0, "1.2", r#"<path d="M2 6.5h8"/>"#);
line_icon!(
    MAXIMIZE,
    12.0,
    "1.2",
    r#"<rect x="2.5" y="2.5" width="7" height="7" rx=".5"/>"#
);
line_icon!(
    CLOSE,
    12.0,
    "1.2",
    r#"<path d="M2.5 2.5l7 7M9.5 2.5l-7 7"/>"#
);
line_icon!(
    CLOCK_IN,
    20.0,
    "1.6",
    r#"<path d="M11 3.5h4a1.5 1.5 0 0 1 1.5 1.5v10a1.5 1.5 0 0 1-1.5 1.5h-4M3 10h9M8.5 6.5L12 10l-3.5 3.5"/>"#
);
line_icon!(
    CLOCK_OUT,
    20.0,
    "1.6",
    r#"<path d="M9 3.5H5A1.5 1.5 0 0 0 3.5 5v10A1.5 1.5 0 0 0 5 16.5h4M8 10h9M13.5 6.5L17 10l-3.5 3.5"/>"#
);
line_icon!(
    REFRESH,
    20.0,
    "1.6",
    r#"<path d="M16 10a6 6 0 1 1-1.8-4.3M16 3.5v3.5h-3.5"/>"#
);
line_icon!(
    UPDATE,
    20.0,
    "1.6",
    r#"<path d="M10 13.5V3.5M5.5 8L10 3.5 14.5 8M3.5 16.5h13"/>"#
);
line_icon!(
    ALERT,
    20.0,
    "1.6",
    r#"<path d="M10 2.8l7.8 13.7H2.2z"/><path d="M10 8v3.6M10 14.2v.1"/>"#
);
line_icon!(DISMISS, 14.0, "1.5", r#"<path d="M3 3l8 8M11 3l-8 8"/>"#);
line_icon!(
    PAUSED,
    20.0,
    "1.6",
    r#"<path d="M7.5 4.5v11M12.5 4.5v11"/>"#
);
line_icon!(
    LEAVE,
    20.0,
    "1.6",
    r#"<rect x="3" y="4.5" width="14" height="12.5" rx="2"/><path d="M7 2.5v4M13 2.5v4M3 9h14"/>"#
);
line_icon!(
    HOLIDAY,
    20.0,
    "1.6",
    r#"<rect x="3" y="4.5" width="14" height="12.5" rx="2"/><path d="M7 2.5v4M13 2.5v4M10 9l1.1 2.2 2.4.3-1.8 1.6.5 2.4-2.2-1.2-2.2 1.2.5-2.4-1.8-1.6 2.4-.3z"/>"#
);
line_icon!(
    WFH,
    20.0,
    "1.6",
    r#"<path d="M3 9.5L10 3.5l7 6M5 8v8.5h10V8M8.5 16.5v-4.5h3v4.5"/>"#
);
line_icon!(
    LICENSE,
    44.0,
    "2",
    r#"<circle cx="15" cy="22" r="8"/><path d="M23 22h17M34 22v6M39 22v4"/>"#
);
line_icon!(
    CALENDAR_CHECK,
    44.0,
    "2",
    r#"<rect x="5" y="8" width="34" height="31" rx="4"/><path d="M14 4v8M30 4v8M14.5 24.5l5.5 5.5 10-10.5"/>"#
);

pub fn primary_button<M>(
    theme: &Theme,
    key: &str,
    label: &str,
    on_press: impl IntoPressHandler<M>,
) -> El {
    let palette = &theme.kit.c;
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .h(40.0)
        .px(16.0)
        .center()
        .radius(theme::RADIUS)
        .fill(palette.bg_accent)
        .hover(palette.submit_hover)
        .on_press(on_press)
        .child(
            text(label)
                .font(theme::LABEL)
                .color(palette.text_inverse)
                .a11y_hidden(),
        )
}

pub fn ghost_button<M>(
    theme: &Theme,
    key: &str,
    label: &str,
    on_press: impl IntoPressHandler<M>,
) -> El {
    let palette = &theme.kit.c;
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .h(40.0)
        .px(16.0)
        .center()
        .radius(theme::RADIUS)
        .fill(palette.bg_base)
        .border(theme::HAIRLINE, palette.border_strong)
        .hover(palette.hover)
        .press(palette.pressed)
        .on_press(on_press)
        .child(
            text(label)
                .font(theme::LABEL)
                .color(palette.text_base)
                .a11y_hidden(),
        )
}

pub fn text_field(
    theme: &Theme,
    label: &str,
    placeholder: &str,
    edit: &TextEdit,
    lens: fn(&mut UiState) -> &mut TextEdit,
    height: f32,
) -> El {
    let input = TextInput::new(edit)
        .label(label)
        .placeholder(placeholder)
        .on_edit(lens);
    labelled(theme, label, framed_input(theme, input, height))
}

pub fn labelled(theme: &Theme, label: &str, field: El) -> El {
    col()
        .gap(5.0)
        .w_full()
        .child(
            text(label.to_owned())
                .font(theme::LABEL)
                .color(theme.kit.c.text_muted),
        )
        .child(field)
}

// The kit draws the stroke and the blue focus line; the wash outside it is DESIGN.md's halo.
pub fn framed_input(theme: &Theme, input: TextInput, height: f32) -> El {
    el().w_full()
        .radius(theme::FIELD_RADIUS)
        .focus_within_ring(3.0, 0.0, theme.kit.c.pressed)
        .child(
            input
                .width(None)
                .height(height)
                .text_style(theme::BODY)
                .build(&theme.kit),
        )
}

pub fn show_disabled(button: El) -> El {
    button.disabled(true).inert().opacity(0.55)
}

pub fn page_heading(theme: &Theme, label: &str) -> El {
    text(label).font(theme::LABEL).color(theme.kit.c.text_muted)
}

pub fn hairline(theme: &Theme) -> El {
    el().w_full()
        .h(theme::HAIRLINE)
        .fill(theme.kit.c.border_base)
        .a11y_hidden()
}

pub fn line_icon(glyph: &'static Icon, size: f32, color: rune::Color) -> El {
    icon(glyph, size).color(color).a11y_hidden()
}

pub fn format_clock(time: NaiveTime) -> String {
    time.format("%-I:%M %p").to_string()
}

pub fn format_duration(duration: TimeDelta) -> String {
    let seconds = duration.num_seconds().max(0);
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds % 3600 / 60,
        seconds % 60
    )
}

pub fn format_hours(minutes: i64) -> String {
    let minutes = minutes.max(0);
    if minutes >= 60 {
        format!("{}h {:02}m", minutes / 60, minutes % 60)
    } else {
        format!("{minutes}m")
    }
}

pub fn format_calendar_day(date: NaiveDate, today: NaiveDate) -> String {
    if date.year() == today.year() {
        date.format("%a, %b %-d").to_string()
    } else {
        date.format("%a, %b %-d, %Y").to_string()
    }
}

pub fn format_day(date: NaiveDate, today: NaiveDate) -> String {
    match (today - date).num_days() {
        0 => "Today".to_owned(),
        1 => "Yesterday".to_owned(),
        _ => format_calendar_day(date, today),
    }
}
