use std::path::Path;

use keka_app::AppError;
use keka_app::ports::InstalledSchedule;

use super::{CommandRunner, Job, cron, write_job_file};

const HEADER: &str =
    "# Written by Auto-Keka — re-apply the schedule from the app instead of editing.\n";

fn unit_name(job: Job) -> &'static str {
    match job {
        Job::PunchIn(_) => "keka-punch-in",
        Job::PunchOut(_) => "keka-punch-out",
        Job::Check => "keka-check",
    }
}

fn unit_description(job: Job) -> &'static str {
    match job {
        Job::PunchIn(_) => "Auto-Keka clock-in",
        Job::PunchOut(_) => "Auto-Keka clock-out",
        Job::Check => "Auto-Keka sign-in watchdog",
    }
}

fn render_service(job: Job, app_path: &str, log_file: &str) -> String {
    let exec_start = std::iter::once(app_path)
        .chain(job.args().iter().copied())
        .map(quote_exec_arg)
        .collect::<Vec<_>>()
        .join(" ");
    let log_file = log_file.replace('%', "%%");
    format!(
        "{HEADER}[Unit]\nDescription={}\n\n[Service]\nType=oneshot\nExecStart={exec_start}\n\
         StandardOutput=append:{log_file}\nStandardError=append:{log_file}\n",
        unit_description(job)
    )
}

fn render_timer(job: Job) -> String {
    let on_calendar = match job {
        Job::PunchIn(time) | Job::PunchOut(time) => format!("Mon..Fri {}", time.format("%H:%M")),
        Job::Check => "*-*-* 00/6:00".to_owned(),
    };
    format!(
        "{HEADER}[Unit]\nDescription={} schedule\n\n[Timer]\nOnCalendar={on_calendar}\n\
         Persistent=true\nAccuracySec=1s\n\n[Install]\nWantedBy=timers.target\n",
        unit_description(job)
    )
}

// Systemd expands `%` specifiers and `$` variables inside quoted ExecStart arguments too.
fn quote_exec_arg(arg: &str) -> String {
    let escaped = arg.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{}\"", escaped.replace('%', "%%").replace('$', "$$"))
}

pub fn is_timer_enabled(runner: &impl CommandRunner, job: Job) -> bool {
    let timer = format!("{}.timer", unit_name(job));
    runner
        .run(&["systemctl", "--user", "is-enabled", &timer], None)
        .is_ok_and(|output| output.stdout.trim() == "enabled")
}

pub fn is_user_manager_running(runner: &impl CommandRunner) -> bool {
    runner.succeeds(&["systemctl", "--user", "show-environment"])
}

pub fn install(
    runner: &impl CommandRunner,
    unit_dir: &Path,
    jobs: &[Job],
    app_path: &str,
    log_file: &str,
    user_name: &str,
) -> Result<InstalledSchedule, AppError> {
    for job in jobs {
        let name = unit_name(*job);
        write_job_file(
            &unit_dir.join(format!("{name}.service")),
            &render_service(*job, app_path, log_file),
        )?;
        write_job_file(&unit_dir.join(format!("{name}.timer")), &render_timer(*job))?;
    }
    let timers: Vec<String> = jobs
        .iter()
        .map(|job| format!("{}.timer", unit_name(*job)))
        .collect();
    let run_on_timers = |action: &str| {
        let mut argv = vec!["systemctl", "--user", action];
        argv.extend(timers.iter().map(String::as_str));
        runner.succeeds(&argv)
    };
    // The old cron jobs stay until the timers really run, so the schedule is never left empty.
    if !(runner.succeeds(&["systemctl", "--user", "daemon-reload"])
        && run_on_timers("enable")
        && run_on_timers("restart"))
    {
        return Err(AppError::InstallSchedule(
            "systemctl --user could not start the timers".to_owned(),
        ));
    }
    // Cron jobs left from an earlier install would punch a second time.
    let removed_cron_jobs = cron::remove_keka_lines(runner);
    let is_lingering = ensure_lingering(runner, user_name);
    removed_cron_jobs?;
    Ok(InstalledSchedule::SystemdTimers { is_lingering })
}

fn ensure_lingering(runner: &impl CommandRunner, user_name: &str) -> bool {
    let linger = runner.run(
        &[
            "loginctl",
            "show-user",
            user_name,
            "-p",
            "Linger",
            "--value",
        ],
        None,
    );
    linger.is_ok_and(|linger| linger.stdout.trim() == "yes")
        || runner.succeeds(&["loginctl", "enable-linger", user_name])
}
