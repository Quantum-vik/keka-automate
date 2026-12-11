use chrono::Timelike as _;
use keka_app::AppError;
use keka_app::ports::InstalledSchedule;

use super::{CommandRunner, InstalledJobs, Job};

// 1.0.24's `_is_keka_cron_line`, so an upgrade replaces source installs' and 1.0's lines too.
const KEKA_MARKERS: [&str; 5] = [
    "keka_punch",
    "keka_check",
    "--punch in",
    "--punch out",
    "--check",
];

// "keka" too, so a user's own line with `--check` in it survives.
fn is_keka_line(line: &str) -> bool {
    line.to_lowercase().contains("keka") && KEKA_MARKERS.iter().any(|marker| line.contains(marker))
}

fn render_line(job: Job, app_path: &str, desktop_env: &[(&str, String)], log_file: &str) -> String {
    let schedule = match job {
        Job::PunchIn(time) | Job::PunchOut(time) => {
            format!("{} {} * * 1-5", time.minute(), time.hour())
        }
        Job::Check => "0 */6 * * *".to_owned(),
    };
    let env_prefix = desktop_env
        .iter()
        .map(|(name, value)| [name, "=", &quote_for_shell(value), " "].concat())
        .collect::<String>();
    let command = std::iter::once(app_path)
        .chain(job.args().iter().copied())
        .map(quote_for_shell)
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "{schedule} {env_prefix}{command} >> {} 2>&1",
        quote_for_shell(log_file)
    )
}

// Python's `shlex.quote`, which writes 1.0.24's cron lines.
fn quote_for_shell(text: &str) -> String {
    let is_safe =
        |character: char| character.is_ascii_alphanumeric() || "@%+=:,./-_".contains(character);
    if text.is_empty() {
        "''".to_owned()
    } else if text.chars().all(is_safe) {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', "'\"'\"'"))
    }
}

// `None` when the crontab couldn't be read.
pub fn read_installed_jobs(runner: &impl CommandRunner) -> Option<InstalledJobs> {
    let lines = read_crontab(runner).ok()?;
    let has_line = |markers: [&str; 2]| {
        lines
            .iter()
            .any(|line| markers.iter().any(|marker| line.contains(marker)))
    };
    Some(InstalledJobs {
        has_punch_jobs: has_line(["keka_punch_in.py", "--punch in"]),
        has_check_job: has_line(["keka_check", "--check"]),
    })
}

// A crontab that couldn't be read is never rewritten: that would drop the user's own jobs.
fn read_crontab(runner: &impl CommandRunner) -> Result<Vec<String>, AppError> {
    let crontab = match runner.run(&["crontab", "-l"], None) {
        Ok(crontab) => crontab,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(AppError::InstallSchedule(format!("crontab -l: {error}"))),
    };
    if crontab.is_success {
        return Ok(crontab.stdout.lines().map(str::to_owned).collect());
    }
    if crontab.stderr.to_lowercase().contains("no crontab") {
        return Ok(Vec::new());
    }
    Err(AppError::InstallSchedule(format!(
        "crontab -l: {}",
        crontab.stderr.trim()
    )))
}

fn write_crontab(runner: &impl CommandRunner, lines: &[String]) -> Result<(), AppError> {
    let text = lines
        .iter()
        .flat_map(|line| [line.as_str(), "\n"])
        .collect::<String>();
    match runner.run(&["crontab", "-"], Some(&text)) {
        Ok(output) if output.is_success => Ok(()),
        _ => Err(AppError::InstallSchedule(
            "crontab refused the jobs".to_owned(),
        )),
    }
}

// Everyone else's lines stay; an untouched crontab isn't rewritten.
pub fn remove_keka_lines(runner: &impl CommandRunner) -> Result<(), AppError> {
    let lines = read_crontab(runner)?;
    let kept: Vec<String> = lines
        .iter()
        .filter(|line| !is_keka_line(line))
        .cloned()
        .collect();
    if kept.len() == lines.len() {
        return Ok(());
    }
    write_crontab(runner, &kept)
}

pub fn install(
    runner: &impl CommandRunner,
    jobs: &[Job],
    app_path: &str,
    desktop_env: &[(&str, String)],
    log_file: &str,
) -> Result<InstalledSchedule, AppError> {
    let mut lines: Vec<String> = read_crontab(runner)?
        .into_iter()
        .filter(|line| !is_keka_line(line))
        .collect();
    lines.extend(
        jobs.iter()
            .map(|job| render_line(*job, app_path, desktop_env, log_file)),
    );
    write_crontab(runner, &lines)?;
    Ok(InstalledSchedule::Cron)
}
