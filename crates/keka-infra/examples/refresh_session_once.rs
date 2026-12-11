//! One real token refresh: it rotates the live refresh token, so run it by hand only.
//!
//! Quit the 1.0.24 app first: its page can rotate the token too. Restore the backup only if no
//! HTTP 200 came back; after a 200 the backup's refresh token is spent, and sending it again may
//! revoke the sign-in.

use std::error::Error;
use std::fs;
use std::process::ExitCode;
use std::time::Duration;

use chrono::{Local, Utc};
use keka_app::AppError;
use keka_app::auth::{RefreshPolicy, obtain_access_token};
use keka_app::ports::{KekaApi as _, SessionRepo as _};
use keka_infra::keka::{KEKA_TOKEN_URL, KekaClient, TokenClient};
use keka_infra::paths::locate_data_dir;
use keka_infra::store::atomic::write_file_atomically;
use keka_infra::store::env_file::read_env_file;
use keka_infra::store::session_file::TenantSession;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match refresh_session_once().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[allow(clippy::print_stdout, reason = "the check's output")]
async fn refresh_session_once() -> Result<(), Box<dyn Error>> {
    let data_dir = locate_data_dir().ok_or("no home folder")?;
    let tenant_url = read_env_file(&data_dir)?
        .setting_with_env_override("KEKA_BASE_URL")
        .ok_or("KEKA_BASE_URL is not set")?;
    let keka = KekaClient::new(&tenant_url, &data_dir)?;
    let session = TenantSession::new(&data_dir, keka.tenant_origin())
        .with_lock_timeout(Duration::from_secs(5));
    let token_client = TokenClient::new(KEKA_TOKEN_URL, keka.tenant_origin())?;

    let backup_path = data_dir.join(format!(
        "session.json.phase4-backup-{}",
        Local::now().format("%Y%m%d-%H%M%S")
    ));
    write_file_atomically(&backup_path, &fs::read(data_dir.join("session.json"))?)?;
    println!("backup: {}", backup_path.display());

    let before = session.read_tokens()?;
    match obtain_access_token(&session, &token_client, RefreshPolicy::Always).await {
        Ok(_) => println!("token endpoint: HTTP 200"),
        Err(AppError::SessionLockBusy) => {
            return Err("session.lock busy: quit the 1.0.24 app and retry".into());
        }
        Err(AppError::SaveSession(_)) => {
            return Err(
                "token used, new one not saved: sign in again, don't restore the backup".into(),
            );
        }
        Err(error) => return Err(error.into()),
    }
    let after = session.read_tokens()?;
    println!(
        "refresh token rotated: {}",
        after.refresh_token != before.refresh_token
    );
    let minutes_left = (after.expires_at_ms - Utc::now().timestamp_millis()) / 60_000;
    println!(
        "new expiry: in {} h {} min",
        minutes_left / 60,
        minutes_left % 60
    );

    match tokio::time::timeout(Duration::from_mins(1), keka.summary()).await {
        Ok(Ok(rows)) => println!("summary: HTTP 200, {} rows", rows.len()),
        Ok(Err(error)) => println!("summary failed: {error}"),
        Err(_) => println!("summary: no answer within a minute"),
    }
    Ok(())
}
