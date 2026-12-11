// The one place that builds live adapters; the command line and the window both start here.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::{env, io};

use anyhow::Context as _;
use chrono::NaiveDateTime;
use keka_app::AppError;
use keka_app::auth::{RefreshPolicy, obtain_access_token};
use keka_app::ports::KekaApi as _;
use keka_app::punch::{PunchRunOutcome, PunchServices};
use keka_app::watchdog::WatchdogServices;
use keka_domain::attendance::{TodayState, find_day};
use keka_domain::punch::{PunchAction, PunchMode, WorkSchedule};
use keka_infra::browser::SignInError;
use keka_infra::browser::chrome_for_testing::ensure_chrome_for_testing;
use keka_infra::browser::signin::{BrowserWindow, sign_in_with_keka};
use keka_infra::keka::{KEKA_TOKEN_URL, KekaClient, TokenClient};
use keka_infra::os::scheduler::{OsScheduler, SystemRunner};
use keka_infra::os::{DesktopNotifier, SystemClock};
use keka_infra::store::session_file::TenantSession;
use keka_infra::store::{DataDirFiles, env_file};

use crate::ui::bridge::{Keka, Services};

pub struct PunchSetup {
    pub data_dir: PathBuf,
    pub tenant_url: String,
    pub files: DataDirFiles,
}

impl PunchSetup {
    pub fn connect_keka(&self) -> io::Result<KekaClient> {
        KekaClient::new(&self.tenant_url, &self.data_dir)
    }

    fn connect_session(&self, tenant_origin: &str) -> io::Result<(TenantSession, TokenClient)> {
        Ok((
            TenantSession::new(&self.data_dir, tenant_origin),
            TokenClient::new(KEKA_TOKEN_URL, tenant_origin)?,
        ))
    }
}

pub fn read_punch_setup(data_dir: PathBuf) -> anyhow::Result<PunchSetup> {
    let env_file = env_file::read_env_file(&data_dir).context("reading .env")?;
    let schedule =
        WorkSchedule::from_settings(env_file.get("KEKA_IN_TIME"), env_file.get("KEKA_OUT_TIME"));
    let tenant_url = env_file
        .setting_with_env_override("KEKA_BASE_URL")
        .context("KEKA_BASE_URL is not set")?;
    Ok(PunchSetup {
        files: DataDirFiles::new(&data_dir, schedule),
        data_dir,
        tenant_url,
    })
}

pub type LivePunchServices = PunchServices<
    KekaClient,
    TenantSession,
    TokenClient,
    DataDirFiles,
    SystemClock,
    DesktopNotifier,
>;

pub fn connect_punch_services(data_dir: PathBuf) -> anyhow::Result<LivePunchServices> {
    let setup = read_punch_setup(data_dir)?;
    let keka = setup.connect_keka()?.without_token_wait();
    let (session, token_endpoint) = setup.connect_session(keka.tenant_origin())?;
    Ok(PunchServices {
        keka,
        session,
        token_endpoint,
        files: setup.files,
        clock: SystemClock,
        notifier: DesktopNotifier,
    })
}

pub fn connect_watchdog_services(
    data_dir: PathBuf,
) -> anyhow::Result<
    WatchdogServices<TenantSession, TokenClient, DataDirFiles, SystemClock, DesktopNotifier>,
> {
    let setup = read_punch_setup(data_dir)?;
    let tenant_origin = url::Url::parse(&setup.tenant_url)
        .context("KEKA_BASE_URL is not a URL")?
        .origin()
        .ascii_serialization();
    let (session, token_endpoint) = setup.connect_session(&tenant_origin)?;
    Ok(WatchdogServices {
        session,
        token_endpoint,
        files: setup.files,
        clock: SystemClock,
        notifier: DesktopNotifier,
    })
}

pub fn connect_window_services(
    data_dir: PathBuf,
    browsers_dir: PathBuf,
) -> Services<LiveKeka, SystemRunner> {
    let export_dir = env::home_dir()
        .map(|home| home.join("Desktop"))
        .filter(|desktop| desktop.is_dir())
        .unwrap_or_else(|| data_dir.clone());
    Services {
        scheduler: OsScheduler::for_this_user(&data_dir),
        data_dir,
        browsers_dir,
        export_dir,
        keka: LiveKeka,
        schedule_lock: Mutex::new(()),
    }
}

#[derive(Debug)]
pub struct LiveKeka;

impl Keka for LiveKeka {
    async fn punch(&self, data_dir: &Path, action: PunchAction) -> anyhow::Result<PunchRunOutcome> {
        let services = connect_punch_services(data_dir.to_owned())?;
        Ok(services.run_punch(action, PunchMode::Manual).await?)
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
