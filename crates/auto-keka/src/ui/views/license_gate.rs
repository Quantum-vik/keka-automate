use rune::{El, Tx, row, text};
use rune_kit::TextInput;

use super::{first_run_page, first_run_title, form_error};
use crate::ui::commands::Command;
use crate::ui::state::{License, UiState};
use crate::ui::theme::{self, Theme};
use crate::ui::widgets::{LICENSE, framed_input, labelled, line_icon, primary_button};

pub fn view(state: &UiState, theme: &Theme) -> El {
    let palette = &theme.kit.c;
    let key_input = TextInput::new(&state.license_key)
        .label("License key")
        .placeholder("Paste your key here")
        .on_edit(|state: &mut UiState| &mut state.license_key)
        .on_submit(|state: &mut UiState, _| activate(state));
    let key_field = framed_input(theme, key_input, theme::FIRST_RUN_FIELD_HEIGHT);
    let mut page = first_run_page("license-gate", theme)
        .child(line_icon(&LICENSE, 44.0, palette.icon_accent))
        .child(first_run_title(
            "Activate Auto-Keka",
            "Enter your license key to unlock the app.",
            theme,
        ))
        .child(labelled(theme, "License key", key_field));
    if let Some(error) = form_error(state, theme) {
        page = page.child(error);
    }
    page = page.child(primary_button(theme, "activate", "Activate", activate).w_full());
    if let Some(License::Missing {
        machine_id: Some(machine_id),
    }) = state.status.as_ref().map(|status| &status.license)
    {
        let copied_id = machine_id.clone();
        page = page.child(
            row()
                .gap(8.0)
                .center_y()
                .child(
                    text("This computer's id:")
                        .font(theme::BODY)
                        .color(palette.text_muted),
                )
                .child(
                    text(machine_id.clone())
                        .key("machine-id")
                        .selectable(true)
                        .font(theme::MONO)
                        .color(palette.text_base),
                )
                .child(
                    row()
                        .key("copy-machine-id")
                        .role("button")
                        .label("Copy")
                        .focusable(true)
                        .h(28.0)
                        .px(8.0)
                        .center()
                        .radius(theme::FIELD_RADIUS)
                        .hover(palette.hover)
                        .on_press(move |_: &mut UiState, tx: &mut Tx| tx.copy(copied_id.clone()))
                        .child(
                            text("Copy")
                                .font(theme::LABEL)
                                .color(palette.text_accent)
                                .a11y_hidden(),
                        ),
                ),
        );
    }
    page
}

fn activate(state: &mut UiState) {
    let license_key = state.license_key.text.trim().to_owned();
    if !license_key.is_empty() {
        state.send(Command::ActivateLicense(license_key));
    }
}
