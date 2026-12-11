use std::fmt::Write as _;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{Local, NaiveDateTime};
use keka_app::AppError;
use keka_app::auth::{RefreshPolicy, obtain_access_token};
use keka_app::ports::{InstalledSchedule, SettingsRepo};
use keka_app::ports::{KekaApi as _, Scheduler as _};
use keka_app::schedule::apply_schedule;
use keka_domain::attendance::{TodayState, find_day};
use keka_domain::history::{HistoryEntry, HistoryKind};
use keka_domain::license::{PUBLIC_KEY, verify_license_key};
use keka_domain::punch::{PunchAction, PunchMode, WorkSchedule};
use keka_domain::stats::{find_last_punch_failure, write_history_csv};
use keka_domain::time_off::{TimeOff, is_valid_date};
use keka_infra::browser::SignInError;
use keka_infra::browser::chrome_for_testing::ensure_chrome_for_testing;
use keka_infra::browser::signin::{BrowserWindow, sign_in_with_keka};
use keka_infra::keka::{KEKA_TOKEN_URL, KekaClient, TokenClient};
use keka_infra::os::SystemClock;
use keka_infra::os::machine_id::read_machine_id;
use keka_infra::os::scheduler::{CommandRunner, OsScheduler};
use keka_infra::store::atomic::write_file_atomically;
use keka_infra::store::env_file::{read_env_file, update_env_file};
use keka_infra::store::history_file::{append_history_entry, read_history};
use keka_infra::store::session_file::TenantSession;
use keka_infra::store::time_off_file::{read_time_off_strict, write_time_off};
use keka_infra::store::{self, DataDirFiles};
use rune::AppHandle;
use tokio::runtime::Handle;
use tokio::sync::mpsc::unbounded_channel;
use url::Url;

use super::commands::{Command, CommandSender, Outcome};
use super::state::{UiState, read_status};
use crate::cli::connect_punch_services;

const KEKA_ANSWER_LIMIT: Duration = Duration::from_mins(1);
const ALL_HISTORY: usize = usize::MAX;

pub trait Keka: Send + Sync + 'static {
    fn install_browser(
        &self,
        browsers_dir: &Path,
    ) -> impl Future<Output = Result<(), SignInError>> + Send;
    fn sign_in(
        &self,
        browsers_dir: &Path,
        tenant_url: &str,
        data_dir: &Path,
    ) -> impl Future<Output = Result<(), SignInError>> + Send;
    fn read_today_state(
        &self,
        tenant_url: &str,
        data_dir: &Path,
        now: NaiveDateTime,
    ) -> impl Future<Output = Result<TodayState, AppError>> + Send;
    fn punch(
        &self,
        data_dir: &Path,
        action: PunchAction,
    ) -> impl Future<Output = anyhow::Result<()>> + Send;
}

#[derive(Debug)]
pub struct LiveKeka;

impl Keka for LiveKeka {
    async fn punch(&self, data_dir: &Path, action: PunchAction) -> anyhow::Result<()> {
        let services = connect_punch_services(data_dir.to_owned())?;
        services.run_punch(action, PunchMode::Manual).await?;
        Ok(())
    }

    async fn install_browser(&self, browsers_dir: &Path) -> Result<(), SignInError> {
        ensure_chrome_for_testing(browsers_dir).await.map(drop)
    }

    async fn sign_in(
        &self,
        browsers_dir: &Path,
        tenant_url: &str,
        data_dir: &Path,
    ) -> Result<(), SignInError> {
        let chrome = ensure_chrome_for_testing(browsers_dir).await?;
        sign_in_with_keka(&chrome, BrowserWindow::Visible, tenant_url, data_dir)
            .await
            .map(drop)
    }

    async fn read_today_state(
        &self,
        tenant_url: &str,
        data_dir: &Path,
        now: NaiveDateTime,
    ) -> Result<TodayState, AppError> {
        let unavailable = |error: io::Error| AppError::Unavailable(error.to_string());
        let keka = KekaClient::new(tenant_url, data_dir)
            .map_err(unavailable)?
            .without_token_wait();
        let session = TenantSession::new(data_dir, keka.tenant_origin());
        let token_client =
            TokenClient::new(KEKA_TOKEN_URL, keka.tenant_origin()).map_err(unavailable)?;
        obtain_access_token(&session, &token_client, RefreshPolicy::WhenDue).await?;
        let rows = keka.summary().await?;
        let keka_now = keka.current_date().await.unwrap_or(now);
        find_day(&rows, keka_now.date())
            .and_then(|today| today.today_state(keka_now))
            .ok_or_else(|| AppError::UnexpectedShape("no row for today".to_owned()))
    }
}

#[derive(Debug)]
pub struct Services<K, R> {
    pub data_dir: PathBuf,
    pub browsers_dir: PathBuf,
    pub export_dir: PathBuf,
    pub keka: K,
    pub scheduler: Option<OsScheduler<R>>,
}

// Onboarding finishes in the same `.env` write that saves the times the jobs really run at.
struct OnboardedSettings<'a>(&'a Path);

impl SettingsRepo for OnboardedSettings<'_> {
    fn save_work_times(&self, in_time: &str, out_time: &str) -> Result<(), AppError> {
        update_env_file(
            self.0,
            &[
                ("KEKA_IN_TIME", in_time),
                ("KEKA_OUT_TIME", out_time),
                ("KEKA_ONBOARDED", "1"),
            ],
        )
        .map_err(|error| AppError::SaveSettings(error.kind()))
    }
}

pub fn start_bridge<K: Keka, R: CommandRunner + Send + Sync + 'static>(
    runtime: &Handle,
    services: Services<K, R>,
    app: AppHandle<UiState>,
) -> CommandSender {
    let services = Arc::new(services);
    let (sender, mut receiver) = unbounded_channel::<Command>();
    runtime.spawn(async move {
        while let Some(command) = receiver.recv().await {
            let finished = run_and_show(Arc::clone(&services), app.clone(), command.clone());
            if command.runs_long() {
                tokio::spawn(finished);
            } else {
                finished.await;
            }
        }
    });
    sender
}

async fn run_and_show<K: Keka, R: CommandRunner + Send + Sync + 'static>(
    services: Arc<Services<K, R>>,
    app: AppHandle<UiState>,
    command: Command,
) {
    let outcome = services
        .run_command(command.clone(), Local::now().naive_local())
        .await;
    let status = read_status(
        &services.data_dir,
        &services.browsers_dir,
        Local::now().naive_local(),
    );
    app.update(move |state, tx| {
        state.show_status(status);
        state.apply_outcome(&command, outcome, tx);
        tx.instant();
    });
}

fn report_saved(result: io::Result<()>, notice: &str) -> Outcome {
    match result {
        Ok(()) => Outcome::Notice(notice.to_owned()),
        Err(error) => Outcome::Failed(format!("Could not save: {error}")),
    }
}

impl<K: Keka, R: CommandRunner> Services<K, R> {
    pub async fn run_command(&self, command: Command, now: NaiveDateTime) -> Outcome {
        match command {
            Command::Reload => Outcome::Done,
            Command::Refresh => self.read_today(now).await,
            Command::InstallBrowser => match self.keka.install_browser(&self.browsers_dir).await {
                Ok(()) => Outcome::Done,
                Err(error) => Outcome::Failed(error.to_string()),
            },
            Command::ActivateLicense(license_key) => self.activate_license(&license_key, now),
            Command::SaveTenantUrl(tenant_url) => self.save_tenant_url(&tenant_url),
            Command::SignIn => self.sign_in(now).await,
            Command::ApplySchedule { in_time, out_time } => {
                self.apply_schedule(&in_time, &out_time)
            }
            Command::RepairSchedule => self.repair_schedule(),
            Command::AddTimeOff(entry) => self.add_time_off(entry, now),
            Command::RemoveTimeOff(date) => self.remove_time_off(&date),
            Command::Pause => {
                let result = store::pause(&self.data_dir);
                self.log_history(now, "Automation paused");
                report_saved(result, "Automation paused")
            }
            Command::Resume => {
                let result = store::resume(&self.data_dir);
                self.log_history(now, "Automation resumed");
                report_saved(result, "Automation resumed")
            }
            Command::Punch(action) => match self.keka.punch(&self.data_dir, action).await {
                Ok(()) => Outcome::Punched(action),
                Err(error) => Outcome::Failed(format!("Clock-{action} failed: {error:#}")),
            },
            Command::ExportCsv => self.export_csv(now),
            Command::DismissFailure(failure_timestamp_ms) => {
                self.dismiss_failure(failure_timestamp_ms)
            }
        }
    }

    fn tenant_url(&self) -> Option<String> {
        read_env_file(&self.data_dir)
            .ok()?
            .setting_with_env_override("KEKA_BASE_URL")
    }

    async fn read_today(&self, now: NaiveDateTime) -> Outcome {
        let Some(tenant_url) = self.tenant_url() else {
            return Outcome::NeedsSignIn;
        };
        let today_state = self.keka.read_today_state(&tenant_url, &self.data_dir, now);
        match tokio::time::timeout(KEKA_ANSWER_LIMIT, today_state).await {
            Ok(Ok(today_state)) => Outcome::ReadToday(today_state),
            Ok(Err(error)) if error.exit_code() == 2 || error == AppError::Unauthorized => {
                Outcome::NeedsSignIn
            }
            Ok(Err(error)) => Outcome::Failed(format!("Could not read Keka: {error}")),
            Err(_) => Outcome::Failed("Keka did not answer within a minute".to_owned()),
        }
    }

    fn activate_license(&self, license_key: &str, now: NaiveDateTime) -> Outcome {
        let machine_id = read_machine_id();
        let checked_at = std::time::SystemTime::now();
        let Some(claims) =
            verify_license_key(license_key, &PUBLIC_KEY, machine_id.as_ref(), checked_at)
        else {
            return Outcome::Failed("Invalid or expired license key".to_owned());
        };
        if let Err(error) = store::write_license_key(&self.data_dir, license_key) {
            return Outcome::Failed(format!("Could not save the license: {error}"));
        }
        self.log_history(now, "License activated");
        Outcome::Notice(format!("Licensed to {}", claims.name))
    }

    fn save_tenant_url(&self, tenant_url: &str) -> Outcome {
        let tenant_url = tenant_url.trim().trim_end_matches('/');
        let is_tenant_url = Url::parse(tenant_url)
            .is_ok_and(|url| url.scheme() == "https" && url.host_str().is_some());
        if !is_tenant_url {
            return Outcome::Failed(
                "Enter your company's Keka address, like https://your-company.keka.com".to_owned(),
            );
        }
        match update_env_file(&self.data_dir, &[("KEKA_BASE_URL", tenant_url)]) {
            Ok(()) => Outcome::Done,
            Err(error) => Outcome::Failed(format!("Could not save: {error}")),
        }
    }

    async fn sign_in(&self, now: NaiveDateTime) -> Outcome {
        let Some(tenant_url) = self.tenant_url() else {
            return Outcome::Failed("Enter your company's Keka address first".to_owned());
        };
        match self
            .keka
            .sign_in(&self.browsers_dir, &tenant_url, &self.data_dir)
            .await
        {
            Ok(()) => {
                self.log_history(now, "Signed in to Keka");
                Outcome::SignedIn
            }
            Err(error) => Outcome::Failed(format!("Sign-in did not finish: {error}")),
        }
    }

    fn apply_schedule(&self, in_time: &str, out_time: &str) -> Outcome {
        let Some(scheduler) = &self.scheduler else {
            return Outcome::Failed("Can't find this program's own path to schedule".to_owned());
        };
        let files = DataDirFiles::new(&self.data_dir, WorkSchedule::from_settings(None, None));
        let settings = OnboardedSettings(&self.data_dir);
        let applied = apply_schedule(
            &settings,
            scheduler,
            &files,
            &SystemClock,
            in_time,
            out_time,
        );
        let installed = match applied {
            Ok(installed) => installed,
            Err(error) => return Outcome::Failed(error.to_string()),
        };
        let mut notice = "Schedule saved".to_owned();
        if let Err(error) = scheduler.install_autostart() {
            let _ = write!(notice, ", but opening at login isn't set up: {error}");
        }
        // 1.0.24's `linger_warning`: `loginctl enable-linger` can fail with nothing to ask for
        // authorisation, and then the timers die at logout.
        if installed
            == (InstalledSchedule::SystemdTimers {
                is_lingering: false,
            })
        {
            let _ = write!(
                notice,
                ". Timers only run while you're logged in. To punch even when logged out, run \
                 this once:\n    loginctl enable-linger {}",
                scheduler.user.user_name
            );
        }
        Outcome::Notice(notice)
    }

    // 1.0.24's window re-adds the jobs when they went missing, but never before setup finished.
    fn repair_schedule(&self) -> Outcome {
        let Some(scheduler) = &self.scheduler else {
            return Outcome::Done;
        };
        let env_file = read_env_file(&self.data_dir).unwrap_or_default();
        let schedule = WorkSchedule::from_settings(
            env_file.get("KEKA_IN_TIME"),
            env_file.get("KEKA_OUT_TIME"),
        );
        let (Some(in_time), Some(out_time)) = (schedule.in_time, schedule.out_time) else {
            return Outcome::Done;
        };
        if env_file.get("KEKA_ONBOARDED") != Some("1") || scheduler.is_schedule_installed() {
            return Outcome::Done;
        }
        match scheduler.install_schedule(in_time, out_time) {
            Ok(_) => {
                tracing::info!("window start: the missing schedule jobs were added again");
                Outcome::Done
            }
            Err(error) => Outcome::Failed(error.to_string()),
        }
    }

    fn add_time_off(&self, entry: TimeOff, now: NaiveDateTime) -> Outcome {
        if !is_valid_date(&entry.date) {
            return Outcome::Failed("Pick a valid date (YYYY-MM-DD).".to_owned());
        }
        let message = format!(
            "Time off added · {} ({})",
            entry.date.trim(),
            entry.kind.as_label()
        );
        let mut entries = match read_time_off_strict(&self.data_dir) {
            Ok(entries) => entries,
            Err(error) => return refuse_time_off_edit(&error),
        };
        entries.push(entry);
        if let Err(error) = write_time_off(&self.data_dir, entries) {
            return Outcome::Failed(format!("Could not save: {error}"));
        }
        self.log_history(now, &message);
        Outcome::Notice("Time off added".to_owned())
    }

    fn remove_time_off(&self, date: &str) -> Outcome {
        let entries = match read_time_off_strict(&self.data_dir) {
            Ok(entries) => entries,
            Err(error) => return refuse_time_off_edit(&error),
        };
        let kept = entries
            .into_iter()
            .filter(|entry| entry.date != date)
            .collect();
        report_saved(
            write_time_off(&self.data_dir, kept).map(drop),
            "Time off removed",
        )
    }

    fn export_csv(&self, now: NaiveDateTime) -> Outcome {
        let path = self
            .export_dir
            .join(format!("auto-keka-attendance-{}.csv", now.format("%Y%m%d")));
        let csv = write_history_csv(&read_history(&self.data_dir, ALL_HISTORY));
        match write_file_atomically(&path, csv.as_bytes()) {
            Ok(()) => {
                self.log_history(now, "Attendance exported to CSV");
                Outcome::Notice(format!("Attendance exported to {}", path.display()))
            }
            Err(error) => Outcome::Failed(format!("Could not export: {error}")),
        }
    }

    // Only the failure on screen: dismissing any later one would silence it unseen.
    fn dismiss_failure(&self, failure_timestamp_ms: i64) -> Outcome {
        let history = read_history(&self.data_dir, ALL_HISTORY);
        let is_current = find_last_punch_failure(&history, 0)
            .is_some_and(|failure| failure.timestamp_ms == failure_timestamp_ms);
        if !is_current {
            return Outcome::Failed("Nothing to dismiss".to_owned());
        }
        match store::dismiss_failure(&self.data_dir, failure_timestamp_ms) {
            Ok(()) => Outcome::Done,
            Err(error) => Outcome::Failed(format!("Could not save: {error}")),
        }
    }

    // History is the activity feed, not a record a punch depends on, so a failed write is dropped.
    fn log_history(&self, now: NaiveDateTime, message: &str) {
        let timestamp_ms = now
            .and_local_timezone(Local)
            .earliest()
            .map_or(0, |stamped_at| stamped_at.timestamp_millis());
        let entry = HistoryEntry {
            timestamp_ms,
            time: now.format("%H:%M").to_string(),
            date: now.format("%Y-%m-%d").to_string(),
            kind: HistoryKind::Info,
            message: message.to_owned(),
        };
        let _ = append_history_entry(&self.data_dir, &entry);
    }
}

fn refuse_time_off_edit(error: &io::Error) -> Outcome {
    Outcome::Failed(format!(
        "timeoff.json can't be read ({error}), so it was left as it is"
    ))
}
