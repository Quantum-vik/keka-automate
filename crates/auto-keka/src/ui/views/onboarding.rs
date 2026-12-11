use rune::{El, col, el, row, text};
use rune_kit::Loader;

use super::{first_run_page, first_run_title, form_error};
use crate::ui::commands::Command;
use crate::ui::state::{OnboardingStep, UiState};
use crate::ui::theme::{self, Theme};
use crate::ui::widgets::{CALENDAR_CHECK, line_icon, primary_button, show_disabled, text_field};

pub fn view(state: &UiState, theme: &Theme) -> El {
    let page = first_run_page("onboarding", theme);
    let page = if state.onboarding_step == OnboardingStep::AllSet {
        page
    } else {
        page.child(step_rules(state.onboarding_step, theme))
    };
    let page = match state.onboarding_step {
        OnboardingStep::Account => account_step(state, theme, page),
        OnboardingStep::SignIn => sign_in_step(state, theme, page),
        OnboardingStep::Schedule => schedule_step(state, theme, page),
        OnboardingStep::AllSet => all_set_step(state, theme, page),
    };
    match form_error(state, theme) {
        Some(error) if state.onboarding_step != OnboardingStep::AllSet => page.child(error),
        _ => page,
    }
}

fn step_rules(current: OnboardingStep, theme: &Theme) -> El {
    let palette = &theme.kit.c;
    let mut rules = row().key("onboarding-steps").w_full().gap(8.0).mb(8.0);
    for (step, label) in [
        (OnboardingStep::Account, "Account"),
        (OnboardingStep::SignIn, "Sign in"),
        (OnboardingStep::Schedule, "Schedule"),
    ] {
        let is_current = step == current;
        rules = rules.child(
            col()
                .grow(1.0)
                .gap(6.0)
                .child(el().w_full().h(3.0).fill(if is_current {
                    palette.icon_accent
                } else {
                    palette.border_base
                }))
                .child(text(label).font(theme::LABEL).color(if is_current {
                    palette.text_accent
                } else {
                    palette.text_faint
                })),
        );
    }
    rules
}

fn account_step(state: &UiState, theme: &Theme, page: El) -> El {
    page.child(first_run_title(
        "Connect your Keka account",
        "Enter your company's Keka address. You sign in on Keka's own page next, so Auto-Keka \
         never sees your password.",
        theme,
    ))
    .child(text_field(
        theme,
        "Company Keka URL",
        "https://your-company.keka.com",
        &state.tenant_url,
        |state| &mut state.tenant_url,
        theme::FIRST_RUN_FIELD_HEIGHT,
    ))
    .child(
        primary_button(
            theme,
            "onboarding-continue",
            "Continue",
            |state: &mut UiState| {
                let tenant_url = state.tenant_url.text.trim().to_owned();
                state.send(Command::SaveTenantUrl(tenant_url));
            },
        )
        .w_full(),
    )
}

fn sign_in_step(state: &UiState, theme: &Theme, page: El) -> El {
    let page = page.child(first_run_title(
        "Sign in to Keka",
        "A Keka window opens. Sign in there with Microsoft, your password or a one-time code; it \
         closes by itself once you're in.",
        theme,
    ));
    if state.is_running(&Command::SignIn) {
        return page.child(
            row()
                .key("sign-in-waiting")
                .gap(10.0)
                .center_y()
                .child(
                    Loader::new()
                        .size(18.0)
                        .color(theme.kit.c.icon_accent)
                        .build(&theme.kit),
                )
                .child(
                    text("Waiting for you to finish in the Keka window…")
                        .font(theme::BODY)
                        .color(theme.kit.c.text_muted),
                ),
        );
    }
    page.child(
        primary_button(
            theme,
            "sign-in",
            "Sign in with Keka",
            |state: &mut UiState| {
                state.send(Command::SignIn);
            },
        )
        .w_full(),
    )
}

fn schedule_step(state: &UiState, theme: &Theme, page: El) -> El {
    page.child(first_run_title(
        "When should I clock you in?",
        "Pick your daily times. I'll clock you in and out automatically, Monday to Friday, even \
         when this window is closed.",
        theme,
    ))
    .child(schedule_fields(state, theme, theme::FIRST_RUN_FIELD_HEIGHT))
    .child(schedule_button(state, theme, "finish-setup", "Finish setup").w_full())
}

pub fn schedule_button(state: &UiState, theme: &Theme, key: &str, label: &str) -> El {
    let button = primary_button(theme, key, label, |state: &mut UiState| {
        state.send(Command::ApplySchedule {
            in_time: state.in_time.text.clone(),
            out_time: state.out_time.text.clone(),
        });
    });
    let is_applying = state
        .running
        .iter()
        .any(|command| matches!(command, Command::ApplySchedule { .. }));
    if is_applying {
        show_disabled(button)
    } else {
        button
    }
}

pub fn schedule_fields(state: &UiState, theme: &Theme, height: f32) -> El {
    row()
        .key("schedule-fields")
        .w_full()
        .gap(12.0)
        .child(
            text_field(
                theme,
                "Clock-in time",
                "09:00",
                &state.in_time,
                |state| &mut state.in_time,
                height,
            )
            .grow(1.0),
        )
        .child(
            text_field(
                theme,
                "Clock-out time",
                "18:00",
                &state.out_time,
                |state| &mut state.out_time,
                height,
            )
            .grow(1.0),
        )
}

fn all_set_step(state: &UiState, theme: &Theme, page: El) -> El {
    let palette = &theme.kit.c;
    let mut page = page
        .child(line_icon(&CALENDAR_CHECK, 44.0, palette.icon_accent))
        .child(first_run_title(
            "You're all set",
            "Auto-Keka will clock you in and out on schedule from now on.",
            theme,
        ))
        .child(
            text(
                "It keeps running in the background even if you close this window. If Keka ever \
                 signs this computer out, the window asks you to sign in again.",
            )
            .w_full()
            .wrap()
            .padding(12.0)
            .radius(theme::RADIUS)
            .fill(palette.info.bg)
            .font(theme::BODY)
            .color(palette.text_base),
        );
    if let Some(warning) = state.notice.as_ref().filter(|notice| !notice.is_error) {
        page = page.child(
            text(warning.text.clone())
                .key("all-set-warning")
                .w_full()
                .wrap()
                .padding(12.0)
                .radius(theme::RADIUS)
                .fill(palette.warning.bg)
                .font(theme::BODY)
                .color(palette.text_base),
        );
    }
    page.child(
        primary_button(
            theme,
            "open-dashboard",
            "Open dashboard",
            |state: &mut UiState| {
                state.onboarding_step = OnboardingStep::Account;
                state.send(Command::Refresh);
            },
        )
        .w_full(),
    )
}
