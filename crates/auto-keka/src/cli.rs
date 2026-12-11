use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context as _;
use chrono::Local;
use clap::{ArgAction, ArgGroup, Parser};
use keka_app::AppError;
use keka_app::ports::PunchFiles as _;
use keka_app::punch::PunchServices;
use keka_app::shadow::record_scheduled_punch;
use keka_app::watchdog::WatchdogServices;
use keka_domain::punch::{PunchAction, PunchMode, WorkSchedule};
use keka_infra::keka::{KEKA_TOKEN_URL, KekaClient, TokenClient};
use keka_infra::os::{DesktopNotifier, SystemClock};
use keka_infra::paths::{locate_app_executable, locate_data_dir};
use keka_infra::store::session_file::TenantSession;
use keka_infra::store::{DataDirFiles, env_file, history_file};
use url::Url;

use crate::logging::start_logging;

// 1.0.24's text, less `--serve`, which only its Swift client used.
const USAGE: &str = "Auto-Keka — automatic Keka attendance
  Auto-Keka                 open the dashboard window (default)
  Auto-Keka --punch in|out [--scheduled]
                            clock in/out once (the scheduler adds --scheduled)
  Auto-Keka --check         check the Keka sign-in and remind about a missing clock-out
  Auto-Keka --version       print the version and exit
  Auto-Keka --app-path      print the path the scheduler launches and exit
  Auto-Keka --machine-id    print this machine's id (for a machine-locked key)
  Auto-Keka --help          show this help
";

// A usage error exits 2, as 1.0.24's unknown options do.
#[derive(Debug, Parser)]
#[allow(clippy::struct_excessive_bools, reason = "clap flags")]
#[command(
    name = "Auto-Keka",
    version,
    disable_version_flag = true,
    override_help = USAGE,
    group(ArgGroup::new("run").args(["punch", "check", "app_path", "machine_id"]))
)]
pub struct Cli {
    #[arg(long, value_parser = parse_punch_action)]
    punch: Option<PunchAction>,
    #[arg(long, requires = "punch")]
    scheduled: bool,
    #[arg(long, hide = true, requires = "scheduled")]
    shadow: bool,
    #[arg(long)]
    check: bool,
    #[arg(long)]
    app_path: bool,
    #[arg(long)]
    machine_id: bool,
    #[arg(short = 'v', long, action = ArgAction::Version)]
    version: (),
}

fn parse_punch_action(text: &str) -> Result<PunchAction, String> {
    match text {
        "in" => Ok(PunchAction::In),
        "out" => Ok(PunchAction::Out),
        _ => Err("expected in or out".to_owned()),
    }
}

// `None` when no command-line run was asked for, so the window opens.
pub fn run(cli: &Cli) -> Option<ExitCode> {
    let result = if cli.app_path {
        print_app_path()
    } else if cli.machine_id {
        print_machine_id();
        Ok(())
    } else if cli.check {
        run_logged("keka_reauth.log", "check", run_check)
    } else {
        let action = cli.punch?;
        let mode = if cli.scheduled {
            PunchMode::Scheduled
        } else {
            PunchMode::Manual
        };
        // The shadow run never logs: 1.0.24 still writes these files on this machine.
        if cli.shadow {
            run_shadow_punch(action)
        } else {
            let run_log_name = format!("keka_punch_{action}.log");
            run_logged(&run_log_name, &format!("clock-{action}"), || {
                run_real_punch(action, mode)
            })
        }
    };
    Some(match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Auto-Keka: {error:#}");
            exit_code_for(&error)
        }
    })
}

fn run_logged(
    run_log_name: &str,
    run_name: &str,
    body: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    if let Some(data_dir) = locate_data_dir() {
        start_logging(&data_dir, Some(run_log_name));
    }
    tracing::info!("Auto-Keka {} {run_name} started", env!("CARGO_PKG_VERSION"));
    let result = body();
    match &result {
        Ok(()) => tracing::info!("{run_name} finished"),
        Err(error) => tracing::error!("{run_name} failed: {error:#}"),
    }
    result
}

fn exit_code_for(error: &anyhow::Error) -> ExitCode {
    ExitCode::from(
        error
            .downcast_ref::<AppError>()
            .map_or(1, AppError::exit_code),
    )
}

#[allow(clippy::print_stdout, reason = "CLI output")]
fn print_app_path() -> anyhow::Result<()> {
    let app_path = locate_app_executable().context("can't find this program's own path")?;
    println!("{}", app_path.display());
    Ok(())
}

#[allow(clippy::print_stdout, reason = "CLI output")]
fn print_machine_id() {
    match keka_infra::os::machine_id::read_machine_id() {
        Some(id) => println!("{id}"),
        None => println!("unavailable on this machine"),
    }
}

struct PunchSetup {
    data_dir: PathBuf,
    tenant_url: String,
    files: DataDirFiles,
}

fn read_punch_setup() -> anyhow::Result<PunchSetup> {
    read_punch_setup_in(locate_data_dir().context("no home folder")?)
}

fn read_punch_setup_in(data_dir: PathBuf) -> anyhow::Result<PunchSetup> {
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

fn build_runtime() -> anyhow::Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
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
    let setup = read_punch_setup_in(data_dir)?;
    let keka = KekaClient::new(&setup.tenant_url, &setup.data_dir)?.without_token_wait();
    Ok(PunchServices {
        session: TenantSession::new(&setup.data_dir, keka.tenant_origin()),
        token_endpoint: TokenClient::new(KEKA_TOKEN_URL, keka.tenant_origin())?,
        keka,
        files: setup.files,
        clock: SystemClock,
        notifier: DesktopNotifier,
    })
}

fn run_real_punch(action: PunchAction, mode: PunchMode) -> anyhow::Result<()> {
    let services = connect_punch_services(locate_data_dir().context("no home folder")?)?;
    build_runtime()?.block_on(services.run_punch(action, mode))?;
    Ok(())
}

// 1.0.24's check exits 0 even when it asks for a sign-in; the notification is the signal.
fn run_check() -> anyhow::Result<()> {
    let setup = read_punch_setup()?;
    let tenant_origin = Url::parse(&setup.tenant_url)
        .context("KEKA_BASE_URL is not a URL")?
        .origin()
        .ascii_serialization();
    let watchdog = WatchdogServices {
        session: TenantSession::new(&setup.data_dir, &tenant_origin),
        token_endpoint: TokenClient::new(KEKA_TOKEN_URL, &tenant_origin)?,
        files: setup.files,
        clock: SystemClock,
        notifier: DesktopNotifier,
    };
    build_runtime()?.block_on(watchdog.run_check());
    Ok(())
}

fn run_shadow_punch(action: PunchAction) -> anyhow::Result<()> {
    // Every gate is judged at the start, however long the network or a fresh token takes.
    let started_at = Local::now();
    let setup = read_punch_setup()?;
    let gates = setup.files.read_punch_gates();
    let keka = KekaClient::new(&setup.tenant_url, &setup.data_dir)?;
    let record =
        build_runtime()?.block_on(record_scheduled_punch(&keka, action, &gates, started_at));
    history_file::append_shadow_record(&setup.data_dir, &record).context("writing shadow.jsonl")
}

#[cfg(test)]
mod tests {
    use chrono::NaiveTime;
    use keka_infra::os::scheduler::Job;

    use super::*;

    // The scheduler's own job argv, so the writers and this parser can't drift apart.
    #[test]
    fn every_scheduled_job_command_line_parses_to_its_run() {
        let any_time = NaiveTime::MIN;
        let mut cases: Vec<_> = Job::all(any_time, any_time)
            .into_iter()
            .map(|job| {
                let punch = match job {
                    Job::PunchIn(_) => Some(PunchAction::In),
                    Job::PunchOut(_) => Some(PunchAction::Out),
                    Job::Check => None,
                };
                (
                    format!("{job:?} job"),
                    job.args().to_vec(),
                    punch,
                    punch.is_some(),
                    false,
                )
            })
            .collect();
        cases.extend([
            (
                "app's own clock-in button".to_owned(),
                vec!["--punch", "in"],
                Some(PunchAction::In),
                false,
                false,
            ),
            (
                "shadow timer".to_owned(),
                vec!["--punch", "out", "--scheduled", "--shadow"],
                Some(PunchAction::Out),
                true,
                true,
            ),
        ]);
        for (name, args, punch, scheduled, shadow) in cases {
            let cli = Cli::try_parse_from(std::iter::once("Auto-Keka").chain(args)).unwrap();
            assert_eq!(
                (cli.punch, cli.scheduled, cli.shadow, cli.check),
                (punch, scheduled, shadow, punch.is_none()),
                "{name}"
            );
        }
    }

    #[test]
    fn a_failure_that_needs_sign_in_exits_2_even_under_context() {
        let error = anyhow::Error::from(AppError::NeedsSignIn).context("punching");
        assert_eq!(exit_code_for(&error), ExitCode::from(2));
    }
}
