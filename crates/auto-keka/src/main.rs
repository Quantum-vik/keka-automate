//! Auto-Keka 2.0. Parses the command line before any UI starts, so timer runs never need a display.

mod ui;

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context as _;
use chrono::Local;
use keka_app::AppError;
use keka_app::ports::PunchFiles as _;
use keka_app::punch::PunchServices;
use keka_app::shadow::record_scheduled_punch;
use keka_domain::punch::{PunchAction, PunchMode, WorkSchedule};
use keka_infra::keka::{KEKA_TOKEN_URL, KekaClient, TokenClient};
use keka_infra::os::{DesktopNotifier, SystemClock};
use keka_infra::paths::locate_data_dir;
use keka_infra::store::session_file::TenantSession;
use keka_infra::store::{DataDirFiles, env_file, history_file};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("--version" | "-v") => print_version(),
        Some("--machine-id") => print_machine_id(),
        Some("--punch") => return run_punch(&args[2..]),
        Some(flag @ ("--check" | "--app-path" | "--help" | "-h" | "--serve")) => {
            eprintln!("Auto-Keka: {flag} is not yet implemented in 2.0");
            return ExitCode::FAILURE;
        }
        // 1.0.24 exits 2 on an unknown option rather than opening the window.
        Some(flag) if flag.starts_with('-') => {
            eprintln!("unknown option: {flag}");
            return ExitCode::from(2);
        }
        _ => ui::run(),
    }
    ExitCode::SUCCESS
}

#[allow(clippy::print_stdout, reason = "CLI output")]
fn print_version() {
    println!("Auto-Keka {}", env!("CARGO_PKG_VERSION"));
}

#[allow(clippy::print_stdout, reason = "CLI output")]
fn print_machine_id() {
    match keka_infra::os::machine_id::read_machine_id() {
        Some(id) => println!("{id}"),
        None => println!("unavailable on this machine"),
    }
}

fn run_punch(args: &[String]) -> ExitCode {
    let action = match args.first().map(String::as_str) {
        Some("in") => PunchAction::In,
        Some("out") => PunchAction::Out,
        _ => {
            eprintln!("usage: --punch in|out [--scheduled]");
            return ExitCode::from(2);
        }
    };
    let has_flag = |flag: &str| args[1..].iter().any(|arg| arg == flag);
    let mode = if has_flag("--scheduled") {
        PunchMode::Scheduled
    } else {
        PunchMode::Manual
    };
    if !has_flag("--shadow") {
        return match run_real_punch(action, mode) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("Auto-Keka punch failed: {error:#}");
                exit_code_for(&error)
            }
        };
    }
    if mode != PunchMode::Scheduled {
        eprintln!("Auto-Keka: --shadow runs only with --scheduled");
        return ExitCode::FAILURE;
    }
    match run_shadow_punch(action) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Auto-Keka shadow run failed: {error:#}");
            exit_code_for(&error)
        }
    }
}

fn exit_code_for(error: &anyhow::Error) -> ExitCode {
    ExitCode::from(
        error
            .downcast_ref::<AppError>()
            .map_or(1, AppError::exit_code),
    )
}

struct PunchSetup {
    data_dir: PathBuf,
    tenant_url: String,
    files: DataDirFiles,
}

fn read_punch_setup() -> anyhow::Result<PunchSetup> {
    let data_dir = locate_data_dir().context("no home folder")?;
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

fn run_real_punch(action: PunchAction, mode: PunchMode) -> anyhow::Result<()> {
    let setup = read_punch_setup()?;
    let keka = KekaClient::new(&setup.tenant_url, &setup.data_dir)?.without_token_wait();
    let services = PunchServices {
        session: TenantSession::new(&setup.data_dir, keka.tenant_origin()),
        token_endpoint: TokenClient::new(KEKA_TOKEN_URL, keka.tenant_origin())?,
        keka,
        files: setup.files,
        clock: SystemClock,
        notifier: DesktopNotifier,
    };
    build_runtime()?.block_on(services.run_punch(action, mode))?;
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
