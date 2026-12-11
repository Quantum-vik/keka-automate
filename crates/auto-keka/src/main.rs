//! Auto-Keka 2.0: the binary. Parses the command line before any UI starts, so timer runs
//! (`--punch`, `--check`) never need a display; with no arguments it opens the window.

mod ui;

use std::process::ExitCode;

use anyhow::Context as _;
use chrono::Local;
use keka_app::shadow::record_scheduled_punch;
use keka_domain::punch::{PunchAction, PunchGates, WorkSchedule};
use keka_infra::keka::KekaClient;
use keka_infra::paths::locate_data_dir;
use keka_infra::store::{self, env_file, history_file, time_off_file};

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

/// What a buyer sends the seller to get a key that only unlocks this machine; 1.0.24's output.
#[allow(clippy::print_stdout, reason = "CLI output")]
fn print_machine_id() {
    match keka_infra::os::machine_id::read_machine_id() {
        Some(id) => println!("{id}"),
        None => println!("unavailable on this machine"),
    }
}

/// `--punch in|out [--scheduled]`. Only the shadow run (`--scheduled --shadow`) exists so far.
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
    if !(has_flag("--scheduled") && has_flag("--shadow")) {
        eprintln!("Auto-Keka: --punch is not yet implemented in 2.0 (only --scheduled --shadow)");
        return ExitCode::FAILURE;
    }
    match run_shadow_punch(action) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Auto-Keka shadow run failed: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// Decides the scheduled punch from live Keka data without punching, refreshing or writing
/// `session.json`, and appends the decision to `logs/shadow.jsonl`. A skip still exits 0.
fn run_shadow_punch(action: PunchAction) -> anyhow::Result<()> {
    // Every gate is judged at the start, however long the network or a fresh token takes.
    let started_at = Local::now();
    let data_dir = locate_data_dir().context("no home folder")?;
    let env_file = env_file::read_env_file(&data_dir).context("reading .env")?;
    let gates = PunchGates {
        schedule: WorkSchedule::from_settings(
            env_file.get("KEKA_IN_TIME"),
            env_file.get("KEKA_OUT_TIME"),
        ),
        is_paused: store::is_paused(&data_dir),
        time_off: time_off_file::read_time_off(&data_dir),
    };
    let tenant_url = env_file
        .setting_with_env_override("KEKA_BASE_URL")
        .context("KEKA_BASE_URL is not set")?;
    let keka = KekaClient::new(&tenant_url, &data_dir)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let record = runtime.block_on(record_scheduled_punch(&keka, action, &gates, started_at));
    history_file::append_shadow_record(&data_dir, &record).context("writing shadow.jsonl")
}
