//! One real sign-in in a visible Chrome for Testing window, with the user at the machine.
//!
//! The session goes to `<scratch folder>/session.json`, never the real one; Chrome for Testing is
//! installed into the real `ms-playwright` folder, beside 1.0.24's browsers and unused by them.
//! The new file is then checked read-only: one `summary` GET with the new token.

use std::error::Error;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;
use std::{env, fs};

use keka_app::ports::KekaApi as _;
use keka_infra::browser::chrome_for_testing::ensure_chrome_for_testing;
use keka_infra::browser::signin::{BrowserWindow, sign_in_with_keka};
use keka_infra::keka::KekaClient;
use keka_infra::paths::{locate_browsers_dir, locate_data_dir};
use keka_infra::store::env_file::read_env_file;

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
    Ok(())
}
