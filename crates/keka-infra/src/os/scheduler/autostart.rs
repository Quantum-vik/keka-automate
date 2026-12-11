use std::path::Path;

use keka_app::AppError;

use super::launchd::{PLIST_HEADER, escape_xml};
use super::{CommandRunner, require_utf8, write_job_file};

// The desktop entry spec's quoting: `\ " ` $` are backslash-escaped, `%` is a field code.
#[must_use]
pub fn render_desktop_entry(app_path: &str) -> String {
    let mut exec_path = String::new();
    for character in app_path.chars() {
        match character {
            '\\' | '"' | '`' | '$' => exec_path.extend(['\\', character]),
            '%' => exec_path.push_str("%%"),
            _ => exec_path.push(character),
        }
    }
    format!(
        "[Desktop Entry]\nType=Application\nName=Auto-Keka\nExec=\"{exec_path}\"\n\
         X-GNOME-Autostart-enabled=true\nTerminal=false\n"
    )
}

// Opening the bundle through LaunchServices gives the Dock the app's name and icon.
fn render_login_plist(app_path: &str) -> String {
    let program = match app_path.split_once(".app/") {
        Some((bundle, _)) => format!(
            "<string>/usr/bin/open</string><string>-a</string><string>{}.app</string>",
            escape_xml(bundle)
        ),
        None => format!("<string>{}</string>", escape_xml(app_path)),
    };
    format!(
        "{PLIST_HEADER}  <key>Label</key><string>com.keka.app</string>\n  \
         <key>ProgramArguments</key><array>{program}</array>\n  \
         <key>RunAtLoad</key><true/>\n  \
         <key>ProcessType</key><string>Interactive</string>\n</dict></plist>\n"
    )
}

pub fn install_login_agent(
    runner: &impl CommandRunner,
    launch_agents_dir: &Path,
    app_path: &str,
) -> Result<(), AppError> {
    let plist = launch_agents_dir.join("com.keka.app.plist");
    write_job_file(&plist, &render_login_plist(app_path))?;
    let plist = require_utf8(&plist, "LaunchAgents path")?;
    let _ = runner.run(&["launchctl", "unload", plist], None);
    let _ = runner.run(&["launchctl", "load", plist], None);
    Ok(())
}

pub fn write_run_value(runner: &impl CommandRunner, app_path: &str) -> Result<(), AppError> {
    let run_value = format!("\"{app_path}\"");
    let argv = [
        "reg",
        "add",
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
        "/v",
        "AutoKeka",
        "/d",
        &run_value,
        "/f",
    ];
    if !runner.succeeds(&argv) {
        return Err(AppError::InstallSchedule(
            "reg refused the autostart entry".to_owned(),
        ));
    }
    Ok(())
}
