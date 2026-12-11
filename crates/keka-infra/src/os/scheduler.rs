mod autostart;
mod cron;
mod launchd;
mod schtasks;
mod systemd;

use std::io::{self, Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use chrono::NaiveTime;
use keka_app::AppError;
use keka_app::ports::{InstalledSchedule, Scheduler};

use crate::paths::locate_app_executable;
use crate::store::atomic::write_file_atomically;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Job {
    PunchIn(NaiveTime),
    PunchOut(NaiveTime),
    Check,
}

impl Job {
    #[must_use]
    pub fn all(in_time: NaiveTime, out_time: NaiveTime) -> [Self; 3] {
        [
            Self::PunchIn(in_time),
            Self::PunchOut(out_time),
            Self::Check,
        ]
    }

    #[must_use]
    pub fn args(self) -> &'static [&'static str] {
        match self {
            Self::PunchIn(_) => &["--punch", "in", "--scheduled"],
            Self::PunchOut(_) => &["--punch", "out", "--scheduled"],
            Self::Check => &["--check"],
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandOutput {
    pub is_success: bool,
    pub stdout: String,
    pub stderr: String,
}

// Every scheduler command goes through this, so tests never touch the machine's schedules.
pub trait CommandRunner {
    // An error means the command never ran to its end: missing, or killed after the time limit.
    fn run(&self, argv: &[&str], stdin: Option<&str>) -> io::Result<CommandOutput>;

    fn succeeds(&self, argv: &[&str]) -> bool {
        self.run(argv, None).is_ok_and(|output| output.is_success)
    }
}

// 1.0.24 gave these commands 15 to 30 s; a hung `systemctl` must not hang the window.
const COMMAND_TIME_LIMIT: Duration = Duration::from_secs(30);
const COMMAND_POLL_INTERVAL: Duration = Duration::from_millis(50);
// The window app has no console; without this every schtasks call flashes one.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Copy)]
pub struct SystemRunner;

impl CommandRunner for SystemRunner {
    fn run(&self, argv: &[&str], stdin: Option<&str>) -> io::Result<CommandOutput> {
        let (program, arguments) = argv
            .split_first()
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        let mut command = Command::new(program);
        command
            .args(arguments)
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW);
        let mut child = command.spawn()?;
        if let (Some(text), Some(mut child_stdin)) = (stdin, child.stdin.take()) {
            let _ = child_stdin.write_all(text.as_bytes());
        }
        // Read on threads, so a full pipe can't stall the child while it is polled.
        let stdout_reader = child
            .stdout
            .take()
            .map(|pipe| thread::spawn(|| read_pipe(pipe)));
        let stderr_reader = child
            .stderr
            .take()
            .map(|pipe| thread::spawn(|| read_pipe(pipe)));
        let started_at = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if started_at.elapsed() > COMMAND_TIME_LIMIT {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::from(io::ErrorKind::TimedOut));
            }
            thread::sleep(COMMAND_POLL_INTERVAL);
        };
        let join_reader = |reader: Option<thread::JoinHandle<String>>| {
            reader
                .and_then(|reader| reader.join().ok())
                .unwrap_or_default()
        };
        Ok(CommandOutput {
            is_success: status.success(),
            stdout: join_reader(stdout_reader),
            stderr: join_reader(stderr_reader),
        })
    }
}

fn read_pipe(mut pipe: impl Read) -> String {
    let mut bytes = Vec::new();
    let _ = pipe.read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).into_owned()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserSession {
    pub user_name: String,
    pub user_id: String,
    // Cron jobs get the desktop's variables, so a punch can still show its notification.
    pub desktop_env: Vec<(&'static str, String)>,
    pub is_cron_forced: bool,
}

impl UserSession {
    #[must_use]
    pub fn read(runner: &impl CommandRunner) -> Self {
        let read_var = |name: &str| env::var(name).ok().filter(|value| !value.is_empty());
        let user_id = if cfg!(unix) {
            runner
                .run(&["id", "-u"], None)
                .map(|output| output.stdout.trim().to_owned())
                .unwrap_or_default()
        } else {
            String::new()
        };
        let runtime_dir =
            read_var("XDG_RUNTIME_DIR").unwrap_or_else(|| format!("/run/user/{user_id}"));
        let bus_address = read_var("DBUS_SESSION_BUS_ADDRESS")
            .unwrap_or_else(|| format!("unix:path=/run/user/{user_id}/bus"));
        let desktop_env = [
            ("DISPLAY", read_var("DISPLAY")),
            ("WAYLAND_DISPLAY", read_var("WAYLAND_DISPLAY")),
            ("XDG_RUNTIME_DIR", Some(runtime_dir)),
            ("DBUS_SESSION_BUS_ADDRESS", Some(bus_address)),
        ]
        .into_iter()
        .filter_map(|(name, value)| Some((name, value?)))
        .collect();
        Self {
            user_name: read_var("USER")
                .or_else(|| read_var("LOGNAME"))
                .unwrap_or_default(),
            user_id,
            desktop_env,
            is_cron_forced: read_var("KEKA_SCHEDULER")
                .is_some_and(|scheduler| scheduler.eq_ignore_ascii_case("cron")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstalledJobs {
    pub has_punch_jobs: bool,
    pub has_check_job: bool,
}

#[derive(Debug, Clone)]
pub struct OsScheduler<Runner> {
    pub runner: Runner,
    pub app_path: PathBuf,
    pub logs_dir: PathBuf,
    pub home_dir: PathBuf,
    pub systemd_user_dir: PathBuf,
    pub user: UserSession,
}

impl OsScheduler<SystemRunner> {
    #[must_use]
    pub fn for_this_user(data_dir: &Path) -> Option<Self> {
        let home_dir = env::home_dir()?;
        let config_dir = env::var_os("XDG_CONFIG_HOME")
            .filter(|value| !value.is_empty())
            .map_or_else(|| home_dir.join(".config"), PathBuf::from);
        Some(Self {
            runner: SystemRunner,
            app_path: locate_app_executable()?,
            logs_dir: data_dir.join("logs"),
            systemd_user_dir: config_dir.join("systemd").join("user"),
            user: UserSession::read(&SystemRunner),
            home_dir,
        })
    }
}

impl<Runner: CommandRunner> OsScheduler<Runner> {
    fn launch_agents_dir(&self) -> PathBuf {
        self.home_dir.join("Library").join("LaunchAgents")
    }

    fn create_logs_dir(&self) -> Result<(), AppError> {
        fs::create_dir_all(&self.logs_dir).map_err(|error| {
            AppError::InstallSchedule(format!("{}: {error}", self.logs_dir.display()))
        })
    }

    // Systemd timers catch up a punch missed while asleep or off; cron only fires on time.
    pub fn install_linux_schedule(
        &self,
        in_time: NaiveTime,
        out_time: NaiveTime,
    ) -> Result<InstalledSchedule, AppError> {
        let jobs = Job::all(in_time, out_time);
        let app_path = require_utf8(&self.app_path, "app path")?;
        let log_file = self.logs_dir.join("cron.log");
        let log_file = require_utf8(&log_file, "log path")?;
        self.create_logs_dir()?;
        if self.user.is_cron_forced || !systemd::is_user_manager_running(&self.runner) {
            // Cron lines beside the timers would run every job twice.
            if self.systemd_user_dir.join("keka-punch-in.timer").exists() {
                return Err(AppError::InstallSchedule(
                    "the systemd timers are installed but the user manager can't be reached"
                        .to_owned(),
                ));
            }
            return cron::install(
                &self.runner,
                &jobs,
                app_path,
                &self.user.desktop_env,
                log_file,
            );
        }
        systemd::install(
            &self.runner,
            &self.systemd_user_dir,
            &jobs,
            app_path,
            log_file,
            &self.user.user_name,
        )
    }

    pub fn install_macos_schedule(
        &self,
        in_time: NaiveTime,
        out_time: NaiveTime,
    ) -> Result<InstalledSchedule, AppError> {
        self.create_logs_dir()?;
        launchd::install(
            &self.runner,
            &self.launch_agents_dir(),
            &Job::all(in_time, out_time),
            require_utf8(&self.app_path, "app path")?,
            require_utf8(&self.logs_dir, "log path")?,
            &self.user.user_id,
        )
    }

    pub fn install_windows_schedule(
        &self,
        in_time: NaiveTime,
        out_time: NaiveTime,
    ) -> Result<InstalledSchedule, AppError> {
        schtasks::install(
            &self.runner,
            &Job::all(in_time, out_time),
            require_utf8(&self.app_path, "app path")?,
        )
    }

    // 1.0.24's `schedule_status`, with its job names; `None` when the OS couldn't be asked.
    pub fn read_installed_jobs(&self) -> Option<InstalledJobs> {
        if cfg!(target_os = "macos") {
            Some(launchd::read_installed_jobs(&self.launch_agents_dir()))
        } else if cfg!(windows) {
            schtasks::read_installed_jobs(&self.runner)
        } else if systemd::is_timer_enabled(&self.runner, Job::PunchIn(NaiveTime::MIN)) {
            Some(InstalledJobs {
                has_punch_jobs: true,
                has_check_job: systemd::is_timer_enabled(&self.runner, Job::Check),
            })
        } else {
            cron::read_installed_jobs(&self.runner)
        }
    }

    pub fn install_linux_autostart(&self) -> Result<(), AppError> {
        let autostart_dir = self.home_dir.join(".config").join("autostart");
        write_job_file(
            &autostart_dir.join("auto-keka.desktop"),
            &autostart::render_desktop_entry(require_utf8(&self.app_path, "app path")?),
        )
    }

    pub fn install_macos_autostart(&self) -> Result<(), AppError> {
        autostart::install_login_agent(
            &self.runner,
            &self.launch_agents_dir(),
            require_utf8(&self.app_path, "app path")?,
        )
    }

    pub fn install_windows_autostart(&self) -> Result<(), AppError> {
        autostart::write_run_value(&self.runner, require_utf8(&self.app_path, "app path")?)
    }
}

impl<Runner: CommandRunner> Scheduler for OsScheduler<Runner> {
    fn install_schedule(
        &self,
        in_time: NaiveTime,
        out_time: NaiveTime,
    ) -> Result<InstalledSchedule, AppError> {
        if cfg!(target_os = "macos") {
            self.install_macos_schedule(in_time, out_time)
        } else if cfg!(windows) {
            self.install_windows_schedule(in_time, out_time)
        } else {
            self.install_linux_schedule(in_time, out_time)
        }
    }

    fn install_autostart(&self) -> Result<(), AppError> {
        if cfg!(target_os = "macos") {
            self.install_macos_autostart()
        } else if cfg!(windows) {
            self.install_windows_autostart()
        } else {
            self.install_linux_autostart()
        }
    }
}

// A lossy path would point the jobs at a file that doesn't exist.
fn require_utf8<'path>(path: &'path Path, what: &str) -> Result<&'path str, AppError> {
    path.to_str()
        .ok_or_else(|| AppError::InstallSchedule(format!("{what} is not UTF-8")))
}

fn write_job_file(path: &Path, contents: &str) -> Result<(), AppError> {
    write_file_atomically(path, contents.as_bytes())
        .map_err(|error| AppError::InstallSchedule(format!("{}: {error}", path.display())))
}
