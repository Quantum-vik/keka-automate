use chrono::NaiveTime;
use keka_app::AppError;
use keka_app::ports::InstalledSchedule;

use super::{CommandRunner, InstalledJobs, Job};

fn task_name(job: Job) -> &'static str {
    match job {
        Job::PunchIn(_) => r"Keka\PunchIn",
        Job::PunchOut(_) => r"Keka\PunchOut",
        Job::Check => r"Keka\Reauth",
    }
}

// `None` when `schtasks` itself couldn't run; a task it can't find just reads as missing.
pub fn read_installed_jobs(runner: &impl CommandRunner) -> Option<InstalledJobs> {
    let is_present = |job| -> Option<bool> {
        let query = runner.run(&["schtasks", "/Query", "/TN", task_name(job)], None);
        query.ok().map(|output| output.is_success)
    };
    Some(InstalledJobs {
        has_punch_jobs: is_present(Job::PunchIn(NaiveTime::MIN))?,
        has_check_job: is_present(Job::Check)?,
    })
}

pub fn install(
    runner: &impl CommandRunner,
    jobs: &[Job],
    app_path: &str,
) -> Result<InstalledSchedule, AppError> {
    let create_task = |task_name: &str, job: Job, trigger: &[&str]| {
        let task_command = format!("\"{app_path}\" {}", job.args().join(" "));
        let mut argv = vec![
            "schtasks",
            "/Create",
            "/F",
            "/TN",
            task_name,
            "/TR",
            &task_command,
        ];
        argv.extend(trigger);
        runner.succeeds(&argv)
    };
    let mut are_tasks_created = true;
    for job in jobs {
        are_tasks_created &= match job {
            Job::PunchIn(time) | Job::PunchOut(time) => {
                let start = time.format("%H:%M").to_string();
                let weekly = ["/SC", "WEEKLY", "/D", "MON,TUE,WED,THU,FRI", "/ST", &start];
                create_task(task_name(*job), *job, &weekly)
            }
            Job::Check => create_task(task_name(*job), *job, &["/SC", "HOURLY", "/MO", "6"]),
        };
    }
    // A logon trigger can need elevation; the 6-hourly task covers the check without it.
    create_task(r"Keka\ReauthLogon", Job::Check, &["/SC", "ONLOGON"]);
    if !are_tasks_created {
        return Err(AppError::InstallSchedule(
            "schtasks refused a task".to_owned(),
        ));
    }
    Ok(InstalledSchedule::ScheduledTasks)
}
