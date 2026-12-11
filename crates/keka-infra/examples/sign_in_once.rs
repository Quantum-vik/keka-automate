//! One real sign-in in a visible Chrome for Testing window, with the user at the machine.
//!
//! The session goes to `<scratch folder>/session.json`, never the real one; Chrome for Testing is
//! installed into the real `ms-playwright` folder, beside 1.0.24's browsers and unused by them.
//! The new file is then checked read-only: one `summary` GET with the new token, and 1.0.24's own
//! `session_health` on it.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Duration;
use std::{env, fs};

use keka_app::ports::KekaApi as _;
use keka_infra::browser::chrome_for_testing::ensure_chrome_for_testing;
use keka_infra::browser::signin::{BrowserWindow, sign_in_with_keka};
use keka_infra::keka::KekaClient;
use keka_infra::paths::{locate_browsers_dir, locate_data_dir};
use keka_infra::store::env_file::read_env_file;

// 1.0.24's `session_health`, compiled alone from its source with `SESSION_FILE` pointed at the
// scratch file: importing keka_common would touch the real data folder and need Playwright.
const SESSION_HEALTH_SCRIPT: &str = r#"
import ast, base64, json, os, sys, time
repo, session_file = sys.argv[1:]
src = ast.parse(open(os.path.join(repo, "keka_common.py"), encoding="utf-8").read())
ns = {"os": os, "json": json, "time": time, "base64": base64, "SESSION_FILE": session_file}
exec(compile(ast.Module([n for n in src.body if getattr(n, "name", "") in {"_jwt_exp", "session_health"}], []),
             "keka_common.py", "exec"), ns)
print(json.dumps(ns["session_health"]()["alive"]))
"#;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match sign_in_once().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[allow(clippy::print_stdout, reason = "the check's output")]
async fn sign_in_once() -> Result<(), Box<dyn Error>> {
    let scratch_dir = PathBuf::from(
        env::args_os()
            .nth(1)
            .ok_or("usage: sign_in_once <scratch folder>")?,
    );
    let data_dir = locate_data_dir().ok_or("no home folder")?;
    fs::create_dir_all(&scratch_dir)?;
    if fs::canonicalize(&scratch_dir).ok() == fs::canonicalize(&data_dir).ok() {
        return Err("that is the real data folder: pass a scratch folder".into());
    }
    let tenant_url = read_env_file(&data_dir)?
        .setting_with_env_override("KEKA_BASE_URL")
        .ok_or("KEKA_BASE_URL is not set")?;
    let chrome_executable =
        ensure_chrome_for_testing(&locate_browsers_dir().ok_or("no home folder")?).await?;
    let session_path = scratch_dir.join("session.json");

    let state = match sign_in_with_keka(
        &chrome_executable,
        BrowserWindow::Visible,
        &tenant_url,
        &scratch_dir,
    )
    .await
    {
        Ok(state) => state,
        Err(error) => {
            println!("outcome: {error}");
            return Err("not signed in".into());
        }
    };
    println!("outcome: signed in");
    println!("cookies: {}", state.cookies.len());
    let keka = KekaClient::new(&tenant_url, &scratch_dir)?;
    let token_keys: Vec<&str> = ["access_token", "refresh_token", "id_token", "expires_at"]
        .into_iter()
        .filter(|key| {
            state
                .find_local_storage_value(keka.tenant_origin(), key)
                .is_some()
        })
        .collect();
    println!("token keys: {}", token_keys.join(", "));

    match tokio::time::timeout(Duration::from_mins(1), keka.summary()).await {
        Ok(Ok(rows)) => println!("summary: HTTP 200, {} rows", rows.len()),
        Ok(Err(error)) => println!("summary failed: {error}"),
        Err(_) => println!("summary: no answer within a minute"),
    }
    println!(
        "session_health alive: {}",
        read_session_health(&session_path)?
    );
    Ok(())
}

fn read_session_health(session_path: &Path) -> Result<String, Box<dyn Error>> {
    let python = ["python3", "python"]
        .into_iter()
        .find(|name| {
            Command::new(name)
                .arg("--version")
                .output()
                .is_ok_and(|output| output.status.success())
        })
        .ok_or("no python3 or python on PATH for 1.0.24's session_health")?;
    let output = Command::new(python)
        .args(["-c", SESSION_HEALTH_SCRIPT])
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .arg(session_path)
        .output()?;
    if !output.status.success() {
        return Err("1.0.24's session_health failed".into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}
