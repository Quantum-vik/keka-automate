#![allow(clippy::unwrap_used, reason = "test helpers")]

use std::cell::RefCell;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use chrono::NaiveTime;
use keka_app::AppError;
use keka_app::ports::InstalledSchedule;
use keka_infra::os::scheduler::{CommandOutput, CommandRunner, OsScheduler, UserSession};
use serde::Deserialize;
use tempfile::TempDir;

// The same inputs `fixtures/gen_schedule_fixtures.py` gives 1.0.24's own writers.
const LINUX_APP: &str = "/home/user/Apps 100%/Auto-Keka $HOME.AppImage";
const MACOS_APP: &str = "/Applications/Auto-Keka.app/Contents/MacOS/Auto-Keka";
const WINDOWS_APP: &str = r"C:\Users\user\AppData\Local\Programs\Auto-Keka\Auto-Keka.exe";
const LINUX_LOGS: &str = "/home/user/.local/share/Auto-Keka/logs";
const MACOS_LOGS: &str = "/Users/user/Library/Application Support/Auto-Keka/logs";
const OLD_CRONTAB: &str = "@reboot /usr/bin/true\n\
                           0 9 * * 1-5 /old/Auto-Keka --punch in --scheduled\n\
                           0 */6 * * * /old/Auto-Keka --check\n";
const SHADOW_TIMER: &str = "keka-shadow-in.timer";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
struct RecordedCommand {
    argv: Vec<String>,
    stdin: Option<String>,
}

struct FakeRunner {
    is_systemd_running: bool,
    failing_command: Option<&'static [&'static str]>,
    crontab_read_error: Option<&'static str>,
    crontab: RefCell<String>,
    commands: RefCell<Vec<RecordedCommand>>,
}

impl CommandRunner for FakeRunner {
    fn run(&self, argv: &[&str], stdin: Option<&str>) -> io::Result<CommandOutput> {
        self.commands.borrow_mut().push(RecordedCommand {
            argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
            stdin: stdin.map(str::to_owned),
        });
        let succeed = |stdout: String| CommandOutput {
            is_success: true,
            stdout,
            stderr: String::new(),
        };
        Ok(match argv {
            _ if self.failing_command == Some(argv) => CommandOutput::default(),
            ["systemctl", "--user", "show-environment"] => CommandOutput {
                is_success: self.is_systemd_running,
                ..CommandOutput::default()
            },
            ["crontab", "-l"] => match self.crontab_read_error {
                Some(stderr) => CommandOutput {
                    stderr: stderr.to_owned(),
                    ..CommandOutput::default()
                },
                None => succeed(self.crontab.borrow().clone()),
            },
            ["crontab", "-"] => {
                self.crontab.replace(stdin.unwrap_or_default().to_owned());
                succeed(String::new())
            }
            ["loginctl", "show-user", ..] => succeed("no\n".to_owned()),
            _ => succeed(String::new()),
        })
    }
}

fn fixture_path(relative_path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/schedules")
        .join(relative_path)
}

fn read_dir_texts(dir: &Path, root: &str) -> Vec<(String, String)> {
    let mut texts: Vec<(String, String)> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            (name, fs::read_to_string(&path).unwrap().replace(root, ""))
        })
        .collect();
    texts.sort();
    texts
}

fn work_times() -> (NaiveTime, NaiveTime) {
    (
        NaiveTime::from_hms_opt(9, 5, 0).unwrap(),
        NaiveTime::from_hms_opt(18, 30, 0).unwrap(),
    )
}

type Install = fn(&OsScheduler<FakeRunner>) -> Result<Option<InstalledSchedule>, AppError>;

struct Case {
    name: &'static str,
    app_path: &'static str,
    logs_dir: &'static str,
    user_id: &'static str,
    is_systemd_running: bool,
    failing_command: Option<&'static [&'static str]>,
    crontab_read_error: Option<&'static str>,
    has_installed_timers: bool,
    crontab: &'static str,
    install: Install,
    expected: Result<Option<InstalledSchedule>, AppError>,
    // (fixture folder, folder the writer fills, relative to the fake home)
    written_files: Option<(&'static str, &'static str)>,
    commands: Option<&'static str>,
}

fn linux_schedule_case(name: &'static str) -> Case {
    Case {
        name,
        app_path: LINUX_APP,
        logs_dir: LINUX_LOGS,
        user_id: "1000",
        is_systemd_running: true,
        failing_command: None,
        crontab_read_error: None,
        has_installed_timers: false,
        crontab: OLD_CRONTAB,
        install: |scheduler| {
            let (in_time, out_time) = work_times();
            scheduler
                .install_linux_schedule(in_time, out_time)
                .map(Some)
        },
        expected: Ok(Some(InstalledSchedule::SystemdTimers {
            is_lingering: true,
        })),
        written_files: Some(("linux/systemd", "config/systemd/user")),
        commands: Some("linux/systemd-commands.json"),
    }
}

fn writer_cases() -> Vec<Case> {
    let windows_case = |name| Case {
        app_path: WINDOWS_APP,
        user_id: "",
        written_files: None,
        ..linux_schedule_case(name)
    };
    let mut cases = vec![
        Case {
            install: |scheduler| {
                let (in_time, out_time) = work_times();
                scheduler
                    .install_windows_schedule(in_time, out_time)
                    .map(Some)
            },
            expected: Ok(Some(InstalledSchedule::ScheduledTasks)),
            commands: Some("windows/schtasks-commands.json"),
            ..windows_case("Windows scheduled tasks")
        },
        Case {
            install: |scheduler| scheduler.install_windows_autostart().map(|()| None),
            expected: Ok(None),
            commands: Some("windows/autostart-commands.json"),
            ..windows_case("Windows Run key, through reg")
        },
    ];
    // Their paths are Unix paths; built on every OS so Windows still type-checks them.
    if cfg!(unix) {
        cases.extend(unix_writer_cases());
    }
    cases
}

fn unix_writer_cases() -> [Case; 9] {
    let cron_case = |name| Case {
        is_systemd_running: false,
        expected: Ok(Some(InstalledSchedule::Cron)),
        written_files: None,
        commands: Some("linux/cron-commands.json"),
        ..linux_schedule_case(name)
    };
    let schedule_refused = |message: &str| Err(AppError::InstallSchedule(message.to_owned()));
    [
        linux_schedule_case("systemd timers, old cron jobs removed, lingering enabled"),
        Case {
            failing_command: Some(&[
                "systemctl",
                "--user",
                "enable",
                "keka-punch-in.timer",
                "keka-punch-out.timer",
                "keka-check.timer",
            ]),
            expected: schedule_refused("systemctl --user could not start the timers"),
            commands: None,
            ..linux_schedule_case("timers refused, cron left as it was")
        },
        cron_case("cron when there is no systemd user manager"),
        Case {
            crontab: "0 7 * * * /usr/local/bin/backup --check\n",
            commands: None,
            ..cron_case("a user's own --check line survives")
        },
        Case {
            crontab_read_error: Some("crontab: permission denied"),
            expected: schedule_refused("crontab -l: crontab: permission denied"),
            commands: None,
            ..cron_case("unreadable crontab is never rewritten")
        },
        Case {
            has_installed_timers: true,
            expected: schedule_refused(
                "the systemd timers are installed but the user manager can't be reached",
            ),
            commands: None,
            ..cron_case("no cron beside installed timers")
        },
        Case {
            app_path: MACOS_APP,
            logs_dir: MACOS_LOGS,
            user_id: "501",
            install: |scheduler| {
                let (in_time, out_time) = work_times();
                scheduler
                    .install_macos_schedule(in_time, out_time)
                    .map(Some)
            },
            expected: Ok(Some(InstalledSchedule::LaunchAgents)),
            written_files: Some(("macos/launchd", "Library/LaunchAgents")),
            commands: Some("macos/launchd-commands.json"),
            ..linux_schedule_case("launchd agents")
        },
        Case {
            install: |scheduler| scheduler.install_linux_autostart().map(|()| None),
            expected: Ok(None),
            written_files: Some(("linux/autostart", ".config/autostart")),
            commands: None,
            ..linux_schedule_case("Linux autostart entry")
        },
        Case {
            app_path: MACOS_APP,
            logs_dir: MACOS_LOGS,
            user_id: "501",
            install: |scheduler| scheduler.install_macos_autostart().map(|()| None),
            expected: Ok(None),
            written_files: Some(("macos/autostart", "Library/LaunchAgents")),
            commands: Some("macos/autostart-commands.json"),
            ..linux_schedule_case("macOS login agent opens the app bundle")
        },
    ]
}

#[test]
fn writers_produce_1_0_24s_jobs_and_a_rerun_replaces_them_in_place() {
    for case in writer_cases() {
        let name = case.name;
        let home = TempDir::new().unwrap();
        let root = home.path().to_string_lossy().into_owned();
        let unit_dir = home.path().join("config/systemd/user");
        fs::create_dir_all(&unit_dir).unwrap();
        fs::write(unit_dir.join(SHADOW_TIMER), "shadow").unwrap();
        if case.has_installed_timers {
            fs::write(unit_dir.join("keka-punch-in.timer"), "").unwrap();
        }
        let scheduler = OsScheduler {
            runner: FakeRunner {
                is_systemd_running: case.is_systemd_running,
                failing_command: case.failing_command,
                crontab_read_error: case.crontab_read_error,
                crontab: RefCell::new(case.crontab.to_owned()),
                commands: RefCell::new(Vec::new()),
            },
            app_path: PathBuf::from(case.app_path),
            logs_dir: PathBuf::from(format!("{root}{}", case.logs_dir)),
            home_dir: home.path().to_owned(),
            systemd_user_dir: unit_dir.clone(),
            user: UserSession {
                user_name: "user".to_owned(),
                user_id: case.user_id.to_owned(),
                desktop_env: vec![
                    ("DISPLAY", ":0".to_owned()),
                    ("XDG_RUNTIME_DIR", "/run/user/1000".to_owned()),
                    (
                        "DBUS_SESSION_BUS_ADDRESS",
                        "unix:path=/run/user/1000/bus".to_owned(),
                    ),
                ],
                is_cron_forced: false,
            },
        };

        assert_eq!((case.install)(&scheduler), case.expected, "{name}");
        let recorded: Vec<RecordedCommand> = scheduler
            .runner
            .commands
            .borrow()
            .iter()
            .map(|command| RecordedCommand {
                argv: command
                    .argv
                    .iter()
                    .map(|arg| arg.replace(&root, ""))
                    .collect(),
                stdin: command.stdin.as_ref().map(|stdin| stdin.replace(&root, "")),
            })
            .collect();
        if let Some(fixture) = case.commands {
            let expected: Vec<RecordedCommand> =
                serde_json::from_slice(&fs::read(fixture_path(fixture)).unwrap()).unwrap();
            assert_eq!(recorded, expected, "{name}");
        }
        let crontab = scheduler.runner.crontab.borrow().clone();
        for user_line in case.crontab.lines().filter(|line| !line.contains("Keka")) {
            assert!(crontab.contains(user_line), "{name}: {user_line} kept");
        }
        if case.expected.is_err() {
            assert_eq!(crontab, case.crontab, "{name}");
            assert!(
                recorded
                    .iter()
                    .all(|command| command.argv != ["crontab", "-"]),
                "{name}"
            );
            continue;
        }
        let written_dir = case.written_files.map(|(_, dir)| home.path().join(dir));
        let first_files = written_dir.as_ref().map(|dir| read_dir_texts(dir, &root));

        (case.install)(&scheduler).unwrap();
        assert_eq!(*scheduler.runner.crontab.borrow(), crontab, "{name}");
        if let (Some(dir), Some((fixture, _))) = (&written_dir, case.written_files) {
            let mut expected = read_dir_texts(&fixture_path(fixture), "");
            if dir == &unit_dir {
                expected.push((SHADOW_TIMER.to_owned(), "shadow".to_owned()));
                expected.sort();
            }
            assert_eq!(read_dir_texts(dir, &root), expected, "{name}");
            assert_eq!(first_files.as_ref(), Some(&expected), "{name}");
        }
    }
}
