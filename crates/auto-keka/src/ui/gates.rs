use super::state::{OnboardingStep, UiState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Loading,
    LicenseGate,
    Setup,
    Onboarding,
    Main,
}

#[must_use]
pub fn choose_screen(state: &UiState) -> Screen {
    let Some(status) = &state.status else {
        return Screen::Loading;
    };
    if !status.is_licensed() {
        Screen::LicenseGate
    } else if status.needs_browser_setup() {
        Screen::Setup
    } else if !status.is_onboarded || state.onboarding_step == OnboardingStep::AllSet {
        Screen::Onboarding
    } else {
        Screen::Main
    }
}
