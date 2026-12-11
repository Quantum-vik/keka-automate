pub mod bridge;
mod commands;
mod gates;
mod scenes;
mod state;
mod theme;
mod tray;
mod views;
mod widgets;

#[cfg(test)]
mod tests;

use std::time::Duration;

use chrono::{Local, Timelike as _};
use keka_infra::paths::{locate_browsers_dir, locate_data_dir};
use rune::{App, AppSpec, QuitResponse, Titlebar, Tx};

use crate::logging::start_logging;
use crate::wiring::connect_window_services;
use bridge::start_bridge;
use commands::Command;
use state::UiState;
use views::titlebar::TITLEBAR_HEIGHT;

const APP_ID: &str = "com.keka.autokeka";
const WINDOW_SIZE: (f32, f32) = (860.0, 760.0);
const MIN_WINDOW_SIZE: (f32, f32) = (560.0, 640.0);

fn app() -> App<UiState> {
    App::new(AppSpec {
        scenes: scenes::SCENES,
        min_size: Some(MIN_WINDOW_SIZE),
        poll: Some(tick_clock),
        ..AppSpec::new("Auto-Keka", WINDOW_SIZE, UiState::default, views::view)
    })
    .titlebar(
        Titlebar::new(TITLEBAR_HEIGHT)
            .controls(false)
            .own_frame(true),
    )
}

pub fn run() {
    if rune::is_headless() {
        app().run();
        return;
    }
    if !rune::single_instance(APP_ID) {
        return;
    }
    let (Some(data_dir), Some(browsers_dir)) = (locate_data_dir(), locate_browsers_dir()) else {
        eprintln!("Auto-Keka: no home folder");
        return;
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("Auto-Keka: could not start: {error}");
            return;
        }
    };
    let app = app()
        .keep_running()
        .on_close(|state, tx| {
            if !state.has_tray_icon {
                state.request_quit(tx);
            }
        })
        .on_quit_request(|state, tx| {
            state.request_quit(tx);
            QuitResponse::Defer
        });
    start_logging(&data_dir, None);
    let services = connect_window_services(data_dir, browsers_dir);
    let commands = start_bridge(runtime.handle(), services, app.handle());
    let ready_commands = commands.clone();
    let tray_app = app.handle();
    let mut tray = None;
    app.init(move || UiState {
        commands: Some(commands),
        now: Local::now().naive_local(),
        ..UiState::default()
    })
    .on_ready(move |_| {
        let _ = ready_commands.send(Command::Reload);
        // A development build would repoint the real jobs at `target/debug`.
        if !cfg!(debug_assertions) {
            tray_app.update(|state, _| state.send(Command::RepairSchedule));
        }
        if tray.is_none() {
            tray = tray::install_tray(tray_app.clone());
        }
    })
    .run();
}

// Only a live window, which has a bridge, follows the wall clock; scenes keep their fixed time.
fn tick_clock(state: &mut UiState, clock: f64, tx: &mut Tx) -> bool {
    let mut has_changed = false;
    if state
        .notice
        .as_ref()
        .and_then(|notice| notice.hides_at)
        .is_some_and(|hides_at| clock >= hides_at)
    {
        state.notice = None;
        has_changed = true;
    }
    let Some(commands) = &state.commands else {
        return has_changed;
    };
    let now = Local::now().naive_local();
    if now.minute() != state.now.minute() {
        let _ = commands.send(Command::Reload);
    }
    has_changed |= now.with_nanosecond(0) != state.now.with_nanosecond(0);
    state.now = now;
    let to_next_second = 1_000_000_000_u32.saturating_sub(now.nanosecond());
    tx.wake_after(Duration::from_nanos(u64::from(to_next_second)));
    has_changed
}
