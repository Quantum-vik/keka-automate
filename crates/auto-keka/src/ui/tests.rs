use std::fmt::Write as _;
use std::fs;
use std::future::{Future, ready};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use chrono::NaiveDateTime;
use keka_app::AppError;
use keka_app::punch::PunchRunOutcome;
use keka_domain::attendance::TodayState;
use keka_domain::punch::{PunchAction, SkipReason};
use keka_domain::time_off::{TimeOff, TimeOffKind};
use keka_infra::browser::SignInError;
use keka_infra::os::scheduler::{CommandOutput, CommandRunner, OsScheduler, UserSession};
use keka_infra::store::{
    self,
    env_file::{read_env_file, update_env_file},
};
use rune::{Color, Env, Runtime, TextEdit};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use super::bridge::{Keka, Services};
use super::commands::{Command, Outcome};
use super::gates::{Screen, choose_screen};
use super::scenes::{SCENES, fixture_now};
use super::state::{License, OnboardingStep, UiState, read_status};
use super::tray::punch_from_tray;
use super::{WINDOW_SIZE, views};

fn scene_state(scene: &str) -> UiState {
    let (_, set_up) = SCENES.iter().find(|(name, _)| *name == scene).unwrap();
    let mut state = UiState::default();
    set_up(&mut state);
    state
}

fn render_in(state: UiState, is_dark: bool) -> Runtime<UiState> {
    let mut runtime = Runtime::new(state, views::view, WINDOW_SIZE, Env::new(is_dark, 1.0));
    runtime.frame(0.0);
    runtime
}

fn listen(state: &mut UiState) -> UnboundedReceiver<Command> {
    let (sender, receiver) = unbounded_channel();
    state.commands = Some(sender);
    receiver
}

type GateRow = (&'static str, &'static str, fn(&mut UiState), Screen);

#[test]
fn the_gates_go_license_then_setup_then_onboarding_then_main() {
    let rows: [GateRow; 6] = [
        (
            "unlicensed beats everything",
            "main",
            |state| {
                let status = state.status.as_mut().unwrap();
                status.license = License::Missing { machine_id: None };
                status.is_browser_ready = false;
                status.is_onboarded = false;
            },
            Screen::LicenseGate,
        ),
        (
            "setup beats onboarding",
            "main",
            |state| {
                let status = state.status.as_mut().unwrap();
                status.is_browser_ready = false;
                status.is_onboarded = false;
            },
            Screen::Setup,
        ),
        (
            "onboarded skips setup",
            "main",
            |state| {
                state.status.as_mut().unwrap().is_browser_ready = false;
            },
            Screen::Main,
        ),
        ("not onboarded", "onboarding", |_| {}, Screen::Onboarding),
        (
            "all set stays until dismissed",
            "onboarding-done",
            |_| {},
            Screen::Onboarding,
        ),
        (
            "nothing read yet",
            "main",
            |state| state.status = None,
            Screen::Loading,
        ),
    ];
    for (id, scene, adjust, screen) in rows {
        let mut state = scene_state(scene);
        adjust(&mut state);
        assert_eq!(choose_screen(&state), screen, "{id}");
    }
    assert!(
        render_in(scene_state("setup"), false)
            .find("setup-log")
            .is_some()
    );
}

#[test]
fn a_click_sends_its_command_unless_the_button_is_off() {
    let failure_timestamp_ms = scene_state("main-alerts")
        .status
        .and_then(|status| status.last_failure)
        .unwrap()
        .timestamp_ms;
    let wfh = TimeOff {
        date: "2026-12-24".to_owned(),
        kind: TimeOffKind::Wfh,
        note: String::new(),
    };
    let rows = [
        (
            "license",
            "activate",
            Some(Command::ActivateLicense("key".to_owned())),
        ),
        (
            "onboarding",
            "onboarding-continue",
            Some(Command::SaveTenantUrl("https://acme.keka.com".to_owned())),
        ),
        ("onboarding-sign-in", "sign-in", Some(Command::SignIn)),
        (
            "onboarding-schedule",
            "finish-setup",
            Some(Command::ApplySchedule {
                in_time: "09:00".to_owned(),
                out_time: "18:00".to_owned(),
            }),
        ),
        ("main", "clock-in", Some(Command::Punch(PunchAction::In))),
        ("main", "clock-out", Some(Command::Punch(PunchAction::Out))),
        ("main", "refresh", Some(Command::Refresh)),
        ("main", "automation", Some(Command::Pause)),
        ("main-alerts", "automation", Some(Command::Resume)),
        ("main-alerts", "sign-in-again", Some(Command::SignIn)),
        (
            "main-alerts",
            "failure-dismiss",
            Some(Command::DismissFailure(failure_timestamp_ms)),
        ),
        ("settings", "time-off-add", Some(Command::AddTimeOff(wfh))),
        (
            "settings",
            "time-off-remove-2026-12-11",
            Some(Command::RemoveTimeOff("2026-12-11".to_owned())),
        ),
        (
            "settings",
            "settings-save-schedule",
            Some(Command::ApplySchedule {
                in_time: "09:00".to_owned(),
                out_time: "18:00".to_owned(),
            }),
        ),
    ];
    for (scene, key, expected) in rows {
        let mut state = scene_state(scene);
        state.license_key = TextEdit::new(" key ");
        state.time_off_date = TextEdit::new("2026-12-24");
        state.time_off_kind = TimeOffKind::Wfh;
        let mut commands = listen(&mut state);
        let mut runtime = render_in(state, false);
        runtime.click(key);
        assert_eq!(commands.try_recv().ok(), expected, "{scene}/{key}");
    }
}

#[test]
fn a_running_command_holds_its_button_until_its_own_answer() {
    let mut state = scene_state("onboarding");
    let mut commands = listen(&mut state);
    let mut runtime = render_in(state, false);
    let answer = |runtime: &mut Runtime<UiState>, command: Command, outcome: Outcome| {
        runtime.update(move |state, tx| state.apply_outcome(&command, outcome, tx));
        runtime.frame(0.0);
    };

    let skipped = Outcome::Notice("Clock-out skipped — not clocked in".to_owned());
    answer(&mut runtime, Command::Punch(PunchAction::Out), skipped);
    assert_eq!(
        commands.try_recv().ok(),
        Some(Command::Refresh),
        "Keka says where the day is"
    );
    assert_eq!(runtime.state.keka_today, None);

    runtime.click("onboarding-continue");
    answer(&mut runtime, commands.try_recv().unwrap(), Outcome::Done);
    assert_eq!(runtime.state.onboarding_step, OnboardingStep::SignIn);

    runtime.click("sign-in");
    assert_eq!(commands.try_recv().ok(), Some(Command::SignIn));
    runtime.update(|state, _| state.send(Command::SignIn));
    assert!(
        commands.try_recv().is_err(),
        "a second click opens no second Chrome"
    );
    answer(&mut runtime, Command::Refresh, Outcome::NeedsSignIn);
    assert!(
        runtime.state.is_running(&Command::SignIn),
        "a stray answer frees nothing"
    );
    assert!(runtime.find("sign-in-waiting").is_some());

    answer(
        &mut runtime,
        Command::SignIn,
        Outcome::Failed("closed".to_owned()),
    );
    assert_eq!(runtime.state.onboarding_step, OnboardingStep::SignIn);
    assert!(runtime.find("form-error").is_some() && runtime.find("toast").is_none());
    runtime.click("sign-in");
    let sign_in = commands.try_recv().unwrap();
    runtime.update(UiState::request_quit);
    assert!(
        runtime.state.has_unfinished_work(),
        "a quit waits for the sign-in"
    );
    answer(&mut runtime, sign_in, Outcome::SignedIn);
    assert_eq!(runtime.state.onboarding_step, OnboardingStep::Schedule);
    assert!(runtime.state.is_quitting && !runtime.state.has_unfinished_work());
}

#[test]
fn the_tray_punches_only_from_an_idle_dashboard() {
    let rows = [
        ("license gate", "license", false, None),
        ("onboarding", "onboarding", false, None),
        ("busy dashboard", "main", true, None),
        (
            "idle dashboard",
            "main",
            false,
            Some(Command::Punch(PunchAction::In)),
        ),
    ];
    for (id, scene, is_busy, expected) in rows {
        let mut state = scene_state(scene);
        let mut commands = listen(&mut state);
        if is_busy {
            state.running.push(Command::Refresh);
        }
        punch_from_tray(&mut state, PunchAction::In);
        assert_eq!(commands.try_recv().ok(), expected, "{id}");
    }
}

fn hash_bytes(hash: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        *hash = (*hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
    }
}

// Colours to 8 bits a channel: macOS on arm64 decodes a few sRGB values (`powf` in
// `srgb_decode`) a last bit apart from Linux and Windows, which changed only the scenes holding
// those colours (`main`, `main-alerts`, `settings` in dark).
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "channels are 0..=1"
)]
fn hash_color(hash: &mut u64, color: Color) {
    for channel in [color.r, color.g, color.b, color.a] {
        hash_bytes(hash, &[(channel.clamp(0.0, 1.0) * 255.0).round() as u8]);
    }
}

// Paint only, and no x or width: those move with each platform's font widths.
fn hash_paint(runtime: &Runtime<UiState>) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325;
    for element in runtime.elements() {
        hash_bytes(&mut hash, element.key.as_deref().unwrap_or("").as_bytes());
        hash_bytes(&mut hash, element.role.as_bytes());
        for value in [element.radius, element.rect[1], element.rect[3]] {
            hash_bytes(&mut hash, &value.round().to_bits().to_le_bytes());
        }
        hash_color(&mut hash, element.fill);
        hash_color(
            &mut hash,
            element.border_color.unwrap_or(Color::TRANSPARENT),
        );
    }
    hash
}

#[test]
fn every_scene_keeps_its_pinned_look() {
    let baseline = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/look.txt");
    let mut looks = String::new();
    for (scene, _) in SCENES {
        for (appearance, is_dark) in [("light", false), ("dark", true)] {
            let mut runtime = render_in(scene_state(scene), is_dark);
            runtime.settle_all();
            runtime.frame(0.0);
            let _ = writeln!(looks, "{scene}|{appearance}|{:016x}", hash_paint(&runtime));
        }
    }
    if std::env::var("RUNE_BLESS").is_ok_and(|value| value != "0") {
        fs::write(&baseline, &looks).unwrap();
        return;
    }
    let pinned = fs::read_to_string(&baseline).expect("no baseline: run with RUNE_BLESS=1");
    assert_eq!(
        looks.lines().collect::<Vec<_>>(),
        pinned.lines().collect::<Vec<_>>(),
        "a scene's look changed; accept it with RUNE_BLESS=1"
    );
}

#[derive(Default)]
struct FakeKeka {
    sign_ins: Mutex<Vec<String>>,
}

impl Keka for FakeKeka {
    fn install_browser(
        &self,
        _browsers_dir: &Path,
    ) -> impl Future<Output = Result<(), SignInError>> {
        ready(Ok(()))
    }

    fn sign_in(
        &self,
        _browsers_dir: &Path,
        tenant_url: &str,
        _data_dir: &Path,
    ) -> impl Future<Output = Result<(), SignInError>> {
        self.sign_ins.lock().unwrap().push(tenant_url.to_owned());
        ready(Ok(()))
    }

    fn read_today_state(
        &self,
        _tenant_url: &str,
        _data_dir: &Path,
        _now: NaiveDateTime,
    ) -> impl Future<Output = Result<TodayState, AppError>> {
        ready(Err(AppError::Unauthorized))
    }

    fn punch(
        &self,
        _data_dir: &Path,
        action: PunchAction,
    ) -> impl Future<Output = anyhow::Result<PunchRunOutcome>> {
        ready(match action {
            PunchAction::In => Err(AppError::ClockInRequestUnconfirmed.into()),
            PunchAction::Out => Ok(PunchRunOutcome::Skipped(SkipReason::NotClockedIn)),
        })
    }
}

// One command each install runs once, whichever OS wrote the jobs.
fn is_install_command(command: &str) -> bool {
    command.starts_with("systemctl --user enable")
        || (command.starts_with("launchctl bootstrap") && command.contains("com.keka.punchin"))
        || command.starts_with(r"schtasks /Create /F /TN Keka\PunchIn")
}

// Answers like the OS: no jobs and an unreadable crontab until it has recorded an install, then
// every job, less the check job once a row removes it.
#[derive(Clone, Default)]
struct FakeRunner {
    commands: Arc<Mutex<Vec<String>>>,
    is_check_job_removed: Arc<AtomicBool>,
}

impl FakeRunner {
    fn count_installs(&self) -> usize {
        let commands = self.commands.lock().unwrap();
        commands
            .iter()
            .filter(|command| is_install_command(command))
            .count()
    }
}

impl CommandRunner for FakeRunner {
    fn run(&self, argv: &[&str], _stdin: Option<&str>) -> io::Result<CommandOutput> {
        let command = argv.join(" ");
        let is_installed = self.count_installs() > 0;
        let is_job_present = |job: &str| {
            is_installed
                && !((job.contains("check") || job.contains("Reauth"))
                    && self.is_check_job_removed.load(Ordering::Relaxed))
        };
        let (is_success, stdout) = match argv {
            ["systemctl", "--user", "is-enabled", timer] => (
                true,
                if is_job_present(timer) {
                    "enabled"
                } else {
                    "disabled"
                },
            ),
            ["crontab", "-l"] => (is_installed, ""),
            ["schtasks", "/Query", "/TN", task] => (is_job_present(task), ""),
            // As on a desktop with no polkit agent to authorise it.
            ["loginctl", "enable-linger", ..] => (false, ""),
            _ => (true, ""),
        };
        self.commands.lock().unwrap().push(command);
        Ok(CommandOutput {
            is_success,
            stdout: stdout.to_owned(),
            stderr: String::new(),
        })
    }
}

fn fake_services(data_dir: &Path) -> Arc<Services<FakeKeka, FakeRunner>> {
    let home_dir = data_dir.join("home");
    Arc::new(Services {
        data_dir: data_dir.to_owned(),
        browsers_dir: data_dir.join("ms-playwright"),
        export_dir: data_dir.join("export"),
        keka: FakeKeka::default(),
        schedule_lock: Mutex::new(()),
        scheduler: Some(OsScheduler {
            runner: FakeRunner::default(),
            app_path: data_dir.join("Auto-Keka.AppImage"),
            logs_dir: data_dir.join("logs"),
            systemd_user_dir: home_dir.join(".config/systemd/user"),
            home_dir,
            user: UserSession {
                user_name: "tester".to_owned(),
                user_id: "1000".to_owned(),
                desktop_env: Vec::new(),
                is_cron_forced: false,
            },
        }),
    })
}

fn run_commands(
    services: &Arc<Services<FakeKeka, FakeRunner>>,
    commands: Vec<Command>,
) -> Vec<Outcome> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    commands
        .into_iter()
        .map(|command| runtime.block_on(services.run_command(command, fixture_now())))
        .collect()
}

fn fake_runner(services: &Services<FakeKeka, FakeRunner>) -> &FakeRunner {
    &services.scheduler.as_ref().unwrap().runner
}

fn leave(date: &str) -> TimeOff {
    TimeOff {
        date: date.to_owned(),
        kind: TimeOffKind::Leave,
        note: String::new(),
    }
}

fn name_outcome(outcome: &Outcome) -> &'static str {
    match outcome {
        Outcome::Done => "done",
        Outcome::Notice(_) => "notice",
        Outcome::Failed(_) => "failed",
        Outcome::ReadToday(_) => "read today",
        Outcome::ScheduleSaved { .. } => "schedule saved",
        Outcome::NeedsSignIn => "needs sign-in",
        Outcome::SignedIn => "signed in",
    }
}

#[test]
fn commands_validate_then_change_only_their_data_folder() {
    let data_dir = tempfile::tempdir().unwrap();
    fs::create_dir(data_dir.path().join("export")).unwrap();
    let schedule = |in_time: &str| Command::ApplySchedule {
        in_time: in_time.to_owned(),
        out_time: "18:15".to_owned(),
    };
    let tenant = |url: &str| Command::SaveTenantUrl(url.to_owned());
    let add = |date: &str| Command::AddTimeOff(leave(date));
    let remove = |date: &str| Command::RemoveTimeOff(date.to_owned());
    let rows = [
        ("sign-in before a tenant", Command::SignIn, "failed"),
        ("bad url", tenant("acme"), "failed"),
        ("url", tenant("https://acme.keka.com/"), "done"),
        ("sign-in goes to the fake", Command::SignIn, "signed in"),
        (
            "a 401 asks for a sign-in",
            Command::Refresh,
            "needs sign-in",
        ),
        ("punch", Command::Punch(PunchAction::In), "failed"),
        (
            "a skipped punch says why",
            Command::Punch(PunchAction::Out),
            "notice",
        ),
        ("bad schedule", schedule("25:00"), "failed"),
        (
            "schedule without linger",
            schedule("9:30"),
            "schedule saved",
        ),
        ("bad date", add("2026-13-01"), "failed"),
        ("time off", add("2026-12-24"), "notice"),
        ("second time off", add("2026-12-31"), "notice"),
        ("remove", remove("2026-12-24"), "notice"),
        ("pause", Command::Pause, "notice"),
        ("resume", Command::Resume, "notice"),
        (
            "bad license",
            Command::ActivateLicense("not-a-key".to_owned()),
            "failed",
        ),
        ("dismiss nothing", Command::DismissFailure(1), "failed"),
        ("export", Command::ExportCsv, "notice"),
    ];
    let services = fake_services(data_dir.path());
    let commands = rows.iter().map(|(_, command, _)| command.clone()).collect();
    let outcomes = run_commands(&services, commands);
    for ((id, _, expected), outcome) in rows.iter().zip(&outcomes) {
        assert_eq!(name_outcome(outcome), *expected, "{id}: {outcome:?}");
    }
    assert_eq!(
        *services.keka.sign_ins.lock().unwrap(),
        ["https://acme.keka.com"]
    );
    assert_eq!(fake_runner(&services).count_installs(), 1);
    if cfg!(target_os = "linux") {
        let linger_hint = "run this once:\n    loginctl enable-linger tester";
        let schedule_saved = &outcomes[rows
            .iter()
            .position(|row| row.0 == "schedule without linger")
            .unwrap()];
        assert!(
            matches!(schedule_saved, Outcome::ScheduleSaved { warning: Some(warning) } if warning.ends_with(linger_hint)),
            "{schedule_saved:?}"
        );
    }

    let status = read_status(
        data_dir.path(),
        &PathBuf::from("ms-playwright"),
        fixture_now(),
    );
    assert_eq!(status.tenant_url, "https://acme.keka.com");
    assert_eq!(status.schedule_in.format("%H:%M").to_string(), "09:30");
    let dates: Vec<_> = status
        .time_off
        .iter()
        .map(|entry| entry.date.as_str())
        .collect();
    assert_eq!(dates, ["2026-12-31"]);
    assert!(!status.is_paused && !status.is_licensed());
    assert!(
        store::read_license_key(data_dir.path()).is_none(),
        "a refused key is not saved"
    );
    let env_file = read_env_file(data_dir.path()).unwrap();
    assert_eq!(env_file.get("KEKA_OUT_TIME"), Some("18:15"));
    assert_eq!(
        env_file.get("KEKA_ONBOARDED"),
        Some("1"),
        "set up in the same write"
    );
    assert!(
        data_dir
            .path()
            .join("export/auto-keka-attendance-20261210.csv")
            .is_file()
    );
}

#[test]
fn an_unreadable_time_off_file_is_never_overwritten() {
    let data_dir = tempfile::tempdir().unwrap();
    let time_off_file = data_dir.path().join("timeoff.json");
    fs::write(&time_off_file, "[{").unwrap();
    let outcomes = run_commands(
        &fake_services(data_dir.path()),
        vec![
            Command::AddTimeOff(leave("2026-12-25")),
            Command::RemoveTimeOff("2026-12-31".to_owned()),
        ],
    );
    assert!(
        outcomes
            .iter()
            .all(|outcome| name_outcome(outcome) == "failed")
    );
    assert_eq!(
        fs::read_to_string(&time_off_file).unwrap(),
        "[{",
        "an unreadable file is kept"
    );
}

#[test]
fn the_window_adds_back_only_a_missing_check_job_after_setup() {
    let data_dir = tempfile::tempdir().unwrap();
    let services = fake_services(data_dir.path());
    let runner = fake_runner(&services);
    let times = [("KEKA_IN_TIME", "09:00"), ("KEKA_OUT_TIME", "18:00")];
    update_env_file(data_dir.path(), &times).unwrap();
    let onboard = || update_env_file(data_dir.path(), &[("KEKA_ONBOARDED", "1")]).unwrap();
    let install = || {
        let saved = run_commands(
            &services,
            vec![Command::ApplySchedule {
                in_time: "09:00".to_owned(),
                out_time: "18:00".to_owned(),
            }],
        );
        assert_eq!(name_outcome(&saved[0]), "schedule saved");
    };
    let remove_check_job = || {
        runner.is_check_job_removed.store(true, Ordering::Relaxed);
        let _ = fs::remove_file(
            data_dir
                .path()
                .join("home/Library/LaunchAgents/com.keka.reauth.plist"),
        );
    };
    let rows: [(&str, &dyn Fn(), usize); 4] = [
        ("before setup", &|| {}, 0),
        ("no jobs, or the OS can't say", &onboard, 0),
        (
            "check job missing beside the punches",
            &|| {
                install();
                remove_check_job();
            },
            2,
        ),
        (
            "everything present",
            &|| runner.is_check_job_removed.store(false, Ordering::Relaxed),
            2,
        ),
    ];
    for (id, arrange, expected_installs) in rows {
        arrange();
        assert_eq!(
            run_commands(&services, vec![Command::RepairSchedule]),
            [Outcome::Done],
            "{id}"
        );
        assert_eq!(runner.count_installs(), expected_installs, "{id}");
    }
}
