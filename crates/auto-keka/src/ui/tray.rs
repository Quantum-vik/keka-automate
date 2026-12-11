use keka_domain::punch::PunchAction;
use rune::{AppHandle, Tray, TrayEvent, TrayIcon, TrayItem, TraySpec};

use super::APP_ID;
use super::commands::Command;
use super::gates::{Screen, choose_screen};
use super::state::UiState;

const ICON_SIDE_PX: u32 = 32;
const BAND_RGBA: [u8; 4] = [0x2a, 0x39, 0xa8, 0xff];

pub fn install_tray(app: AppHandle<UiState>) -> Option<Tray> {
    let menu = vec![
        TrayItem::action("show", "Show Auto-Keka"),
        TrayItem::Separator,
        TrayItem::action("clock-in", "Clock in"),
        TrayItem::action("clock-out", "Clock out"),
        TrayItem::Separator,
        TrayItem::action("quit", "Quit"),
    ];
    let spec = TraySpec::new(APP_ID, "Auto-Keka", draw_tray_icon())
        .tooltip("Auto-Keka")
        .menu(menu);
    let punch = |app: &AppHandle<UiState>, action| {
        app.open();
        app.update(move |state, _| punch_from_tray(state, action));
    };
    let host_app = app.clone();
    Tray::new(spec, move |event| match event {
        TrayEvent::Activate { token: Some(token) } => app.activate(token),
        TrayEvent::Activate { token: None } => app.open(),
        TrayEvent::Menu(id) => match id.as_str() {
            "show" => app.open(),
            "clock-in" => punch(&app, PunchAction::In),
            "clock-out" => punch(&app, PunchAction::Out),
            "quit" => app.update(UiState::request_quit),
            _ => {}
        },
        TrayEvent::HostChanged(is_shown) => {
            app.update(move |state, _| state.has_tray_icon = is_shown);
        }
        _ => {}
    })
    .inspect(|tray| {
        let is_shown = tray.host_shown() == Some(true);
        host_app.update(move |state, _| state.has_tray_icon = is_shown);
    })
    .inspect_err(|error| eprintln!("Auto-Keka: no tray icon ({error})"))
    .ok()
}

pub fn punch_from_tray(state: &mut UiState, action: PunchAction) {
    if choose_screen(state) == Screen::Main && !state.is_busy() {
        state.send(Command::Punch(action));
    }
}

// The band's ultramarine page with a white calendar header, drawn so no asset ships.
fn draw_tray_icon() -> TrayIcon {
    let mut pixels = Vec::new();
    for y in 0..ICON_SIDE_PX {
        for x in 0..ICON_SIDE_PX {
            let inner = 3..ICON_SIDE_PX - 3;
            let is_corner = !inner.contains(&x) && !inner.contains(&y);
            let is_header = (8..11).contains(&y) && (5..ICON_SIDE_PX - 5).contains(&x);
            let pixel = match (is_corner, is_header) {
                (true, _) => [0; 4],
                (false, true) => [0xff; 4],
                (false, false) => BAND_RGBA,
            };
            pixels.extend_from_slice(&pixel);
        }
    }
    TrayIcon::rgba(ICON_SIDE_PX, ICON_SIDE_PX, pixels)
}
