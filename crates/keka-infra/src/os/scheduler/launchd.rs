use std::fmt::Write as _;
use std::path::Path;

use chrono::{NaiveTime, Timelike as _};
use keka_app::AppError;
use keka_app::ports::InstalledSchedule;

use super::{CommandRunner, InstalledJobs, Job, require_utf8, write_job_file};

pub const PLIST_HEADER: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\"><dict>\n";

fn launchd_label(job: Job) -> &'static str {
    match job {
        Job::PunchIn(_) => "com.keka.punchin",
        Job::PunchOut(_) => "com.keka.punchout",
        Job::Check => "com.keka.reauth",
    }
}

fn log_name(job: Job) -> &'static str {
    match job {
        Job::PunchIn(_) => "keka_punch_in.log",
        Job::PunchOut(_) => "keka_punch_out.log",
        Job::Check => "keka_reauth.log",
    }
}

#[must_use]
pub fn read_installed_jobs(launch_agents_dir: &Path) -> InstalledJobs {
    let has_plist = |job| {
        launch_agents_dir
            .join(format!("{}.plist", launchd_label(job)))
            .is_file()
    };
    InstalledJobs {
        has_punch_jobs: has_plist(Job::PunchIn(NaiveTime::MIN))
            && has_plist(Job::PunchOut(NaiveTime::MIN)),
        has_check_job: has_plist(Job::Check),
    }
}

// 1.0.24 wrote paths unescaped, so a `&` in one broke the whole plist.
#[must_use]
pub fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn render_plist(job: Job, app_path: &str, logs_dir: &str) -> String {
    let program_arguments = std::iter::once(app_path)
        .chain(job.args().iter().copied())
        .map(|arg| ["<string>", &escape_xml(arg), "</string>"].concat())
        .collect::<String>();
    // The check also runs every 6 h of uptime and at login: one calendar slot is easy to sleep through.
    let when = match job {
        Job::PunchIn(time) | Job::PunchOut(time) => {
            let weekdays = (1..=5).fold(String::new(), |mut weekdays, weekday| {
                let _ = write!(
                    weekdays,
                    "<dict><key>Weekday</key><integer>{weekday}</integer>\
                     <key>Hour</key><integer>{}</integer>\
                     <key>Minute</key><integer>{}</integer></dict>",
                    time.hour(),
                    time.minute()
                );
                weekdays
            });
            format!("<key>StartCalendarInterval</key><array>{weekdays}</array>")
        }
        Job::Check => {
            "<key>StartInterval</key><integer>21600</integer><key>RunAtLoad</key><true/>".to_owned()
        }
    };
    let log_file = escape_xml(&format!("{logs_dir}/{}", log_name(job)));
    format!(
        "{PLIST_HEADER}  <key>Label</key><string>{}</string>\n  \
         <key>ProgramArguments</key><array>{program_arguments}</array>\n  {when}\n  \
         <key>StandardOutPath</key><string>{log_file}</string>\n  \
         <key>StandardErrorPath</key><string>{log_file}</string>\n</dict></plist>\n",
        launchd_label(job)
    )
}

// As 1.0.24: a refused bootstrap still leaves the plist, which launchd loads at the next login.
pub fn install(
    runner: &impl CommandRunner,
    launch_agents_dir: &Path,
    jobs: &[Job],
    app_path: &str,
    logs_dir: &str,
    user_id: &str,
) -> Result<InstalledSchedule, AppError> {
    let domain = format!("gui/{user_id}");
    for job in jobs {
        let plist = launch_agents_dir.join(format!("{}.plist", launchd_label(*job)));
        write_job_file(&plist, &render_plist(*job, app_path, logs_dir))?;
        let plist = require_utf8(&plist, "LaunchAgents path")?;
        let label = format!("{domain}/{}", launchd_label(*job));
        let _ = runner.run(&["launchctl", "bootout", &label], None);
        let _ = runner.run(&["launchctl", "bootstrap", &domain, plist], None);
    }
    Ok(InstalledSchedule::LaunchAgents)
}
