use std::time::Duration;

use chrono::{DateTime, Local, NaiveDateTime};
use keka_domain::attendance::TodayState;
use keka_domain::history::{HistoryEntry, HistoryKind};
use keka_domain::punch::{
    PunchAction, PunchMode, SkipReason, WorkSchedule, check_scheduled_window, find_keka_skip,
    find_local_skip,
};
use keka_domain::session::AccessToken;

use crate::AppError;
use crate::auth::{RefreshPolicy, obtain_access_token, refresh_holding_lock};
use crate::ports::{Clock, KekaApi, Notifier, PunchFiles, SessionRepo, TokenEndpoint};
use crate::shadow::read_keka_today;

const PUNCH_RETRIES: u32 = 8;
const PUNCH_RETRY_GAP: Duration = Duration::from_mins(15);
const CONFIRM_TIME_LIMIT: Duration = Duration::from_secs(30);
const CONFIRM_POLL_INTERVAL: Duration = Duration::from_secs(5);
const RECENT_HISTORY_ENTRIES: usize = 50;
const MISSED_CLOCK_OUT_NOTICE: &str = "Auto-Keka missed a clock-out while this computer was off or \
                                       asleep — open Keka and fix that day's clock-out by hand";

#[derive(Debug)]
pub struct PunchServices<Keka, Session, Endpoint, Files, Timer, Alerter> {
    pub keka: Keka,
    pub session: Session,
    pub token_endpoint: Endpoint,
    pub files: Files,
    pub clock: Timer,
    pub notifier: Alerter,
}

impl<Keka, Session, Endpoint, Files, Timer, Alerter>
    PunchServices<Keka, Session, Endpoint, Files, Timer, Alerter>
where
    Keka: KekaApi + Sync,
    Session: SessionRepo + Clone + Send + Sync + 'static,
    Endpoint: TokenEndpoint + Clone + Send + Sync + 'static,
    Files: PunchFiles,
    Timer: Clock,
    Alerter: Notifier,
{
    // Skips return Ok: only a punch that should have happened and didn't is an error.
    pub async fn run_punch(&self, action: PunchAction, mode: PunchMode) -> Result<(), AppError> {
        let started_at = self.clock.now();
        let gates = self.files.read_punch_gates();
        if let Some(reason) = find_local_skip(action, mode, started_at.naive_local(), &gates) {
            self.record_local_skip(action, reason);
            return Ok(());
        }
        if let Err(error) = self.keka.ensure_web_clock_in_allowed() {
            self.report_failure_now(action, &error);
            return Err(error);
        }
        let mut has_forced_refresh = false;
        if mode == PunchMode::Manual {
            let punched = self.punch_once(action, mode, &mut has_forced_refresh).await;
            if let Err(error) = &punched {
                self.report_failure_now(action, error);
            }
            return punched;
        }
        if let Some(due_time) = gates.schedule.due_time(action)
            && gates.schedule.is_catch_up(action, started_at.naive_local())
        {
            self.log_history(
                HistoryKind::Info,
                format!(
                    "Catching up missed auto clock-{action} (was due {})",
                    due_time.format("%H:%M")
                ),
            );
        }
        self.retry_scheduled_punch(action, started_at, gates.schedule, &mut has_forced_refresh)
            .await
    }

    // The schedulers can't retry on an exit code, so the run does.
    async fn retry_scheduled_punch(
        &self,
        action: PunchAction,
        started_at: DateTime<Local>,
        schedule: WorkSchedule,
        has_forced_refresh: &mut bool,
    ) -> Result<(), AppError> {
        let deadline = started_at.naive_local() + PUNCH_RETRY_GAP * PUNCH_RETRIES;
        let out_due = schedule
            .out_time
            .map(|out_time| started_at.date_naive().and_time(out_time));
        let mut attempt = 0;
        let (error, stop) = loop {
            let punched = self
                .punch_once(action, PunchMode::Scheduled, has_forced_refresh)
                .await;
            let error = match punched {
                Ok(()) => {
                    if attempt > 0 {
                        self.notifier.notify(&format!(
                            "Auto clock-{action} succeeded on retry at {}",
                            self.clock.now().format("%H:%M")
                        ));
                    }
                    return Ok(());
                }
                Err(error) => error,
            };
            self.record_failure(action, &error);
            if error.needs_user() {
                break (error, "can't be retried".to_owned());
            }
            let gave_up = format!("gave up after {} attempts", attempt + 1);
            let next_try_at = self.clock.now().naive_local() + PUNCH_RETRY_GAP;
            // A clock-in retry still running when the clock-out starts would leave the day open.
            let is_too_close_to_clock_out = action == PunchAction::In
                && out_due.is_some_and(|out_due| next_try_at + PUNCH_RETRY_GAP > out_due);
            if attempt == PUNCH_RETRIES || next_try_at > deadline || is_too_close_to_clock_out {
                break (error, gave_up);
            }
            if attempt == 0 {
                let plan = format!(
                    "will retry every {} min until {} at the latest",
                    PUNCH_RETRY_GAP.as_secs() / 60,
                    deadline.format("%H:%M")
                );
                self.log_history(HistoryKind::Info, format!("Auto clock-{action} {plan}"));
                self.notifier
                    .notify(&format!("Auto clock-{action} failed: {error} — {plan}"));
            }
            self.clock.sleep(PUNCH_RETRY_GAP).await;
            // A suspended machine sleeps longer than asked, so the clock decides.
            let now = self.clock.now().naive_local();
            if let Err(reason) = check_scheduled_window(action, now, schedule) {
                break (error, format!("stopped retrying — {reason}"));
            }
            if now > deadline {
                break (error, gave_up);
            }
            if let Some(reason) =
                self.find_reason_to_stop_quietly(action, now, started_at.timestamp_millis())
            {
                self.log_history(
                    HistoryKind::Info,
                    format!("Auto clock-{action} retries stopped — {reason}"),
                );
                return Ok(());
            }
            attempt += 1;
        };
        let fix = if error.needs_user() {
            format!("Open Auto-Keka, sign in, and clock {action} from the app.")
        } else {
            "Fix it in Keka by hand.".to_owned()
        };
        self.log_history(
            HistoryKind::Info,
            format!("Auto clock-{action} {stop} — {fix}"),
        );
        self.notifier.notify(&format!(
            "Auto clock-{action} failed: {error} — {stop}. {fix}"
        ));
        Err(error)
    }

    fn find_reason_to_stop_quietly(
        &self,
        action: PunchAction,
        now: NaiveDateTime,
        started_at_ms: i64,
    ) -> Option<String> {
        let gates = self.files.read_punch_gates();
        if gates.is_paused {
            return Some("automation paused".to_owned());
        }
        if gates.find_time_off_on(now.date()).is_some() {
            return Some("time off today".to_owned());
        }
        let punch_kind = HistoryKind::from(action);
        self.files
            .read_history(RECENT_HISTORY_ENTRIES)
            .iter()
            .any(|entry| entry.kind == punch_kind && entry.timestamp_ms >= started_at_ms)
            .then(|| format!("clocked {action} by hand"))
    }

    async fn punch_once(
        &self,
        action: PunchAction,
        mode: PunchMode,
        has_forced_refresh: &mut bool,
    ) -> Result<(), AppError> {
        if mode == PunchMode::Scheduled && !self.keka.wait_for_network().await {
            return Err(AppError::NoNetwork);
        }
        let mut access_token =
            obtain_access_token(&self.session, &self.token_endpoint, RefreshPolicy::WhenDue)
                .await?;
        // Held until the history line, so a second run can't read the same state and punch too.
        // Taken after `obtain_access_token`, which locks the same file itself.
        let mut lock = self
            .session
            .acquire_session_lock()
            .await
            .ok_or(AppError::SessionLockBusy)?;
        let keka_state = loop {
            match self.read_keka_state().await {
                Err(AppError::Unauthorized) => {
                    (lock, access_token) = self
                        .replace_rejected_token(lock, &access_token, has_forced_refresh)
                        .await?;
                }
                result => break result?,
            }
        };
        if find_keka_skip(action, keka_state).is_some() {
            self.log_history(
                HistoryKind::Info,
                format!("Already clocked {action} — no double-punch"),
            );
            return Ok(());
        }
        let sent = loop {
            let punched_at = self.clock.now().naive_local();
            match self.keka.send_web_clock_in(action, punched_at).await {
                Err(AppError::Unauthorized) => {
                    (lock, access_token) = self
                        .replace_rejected_token(lock, &access_token, has_forced_refresh)
                        .await?;
                }
                result => break result,
            }
        };
        // A timed-out POST may still have landed; failing it then would leave it unrecorded.
        if let Err(error) = &sent
            && !matches!(error, AppError::Unavailable(_))
        {
            return sent;
        }
        if !self.wait_for_keka_to_show(action).await {
            return Err(sent.err().unwrap_or(AppError::PunchUnconfirmed));
        }
        self.log_history(HistoryKind::from(action), format!("Clocked {action}"));
        drop(lock);
        Ok(())
    }

    // Keka may reject a token before its expiry: one forced refresh per run, then a sign-in.
    async fn replace_rejected_token(
        &self,
        lock: Session::Lock,
        rejected: &AccessToken,
        has_forced_refresh: &mut bool,
    ) -> Result<(Session::Lock, AccessToken), AppError> {
        let stored = self.session.read_tokens()?;
        if stored.access_token != *rejected {
            return Ok((lock, stored.access_token));
        }
        if *has_forced_refresh {
            return Err(AppError::NeedsSignIn);
        }
        *has_forced_refresh = true;
        refresh_holding_lock(&self.session, &self.token_endpoint, lock, stored).await
    }

    // Every entry counts, whatever this machine's clock says.
    async fn read_keka_state(&self) -> Result<TodayState, AppError> {
        Ok(read_keka_today(&self.keka, NaiveDateTime::MAX).await?.state)
    }
    async fn wait_for_keka_to_show(&self, action: PunchAction) -> bool {
        let mut waited = Duration::ZERO;
        loop {
            if let Ok(state) = self.read_keka_state().await
                && find_keka_skip(action, state).is_some()
            {
                return true;
            }
            if waited >= CONFIRM_TIME_LIMIT {
                return false;
            }
            self.clock.sleep(CONFIRM_POLL_INTERVAL).await;
            waited += CONFIRM_POLL_INTERVAL;
        }
    }

    fn record_local_skip(&self, action: PunchAction, reason: SkipReason) {
        if let SkipReason::Paused | SkipReason::TimeOff(_) = reason {
            self.log_history(
                HistoryKind::Info,
                format!("Auto clock-{action} skipped — {reason}"),
            );
            return;
        }
        self.log_history(
            HistoryKind::Info,
            format!("Missed auto clock-{action} not caught up — {reason}"),
        );
        // The weekend too: a clock-out punched late records a false time, so only a hand fix helps.
        if action == PunchAction::Out {
            self.notifier.notify(MISSED_CLOCK_OUT_NOTICE);
        }
    }

    // `info`, not `in`/`out`: those kinds are read back as real punch times.
    fn record_failure(&self, action: PunchAction, error: &AppError) {
        self.log_history(
            HistoryKind::Info,
            format!("Auto clock-{action} FAILED — {error}"),
        );
    }

    fn report_failure_now(&self, action: PunchAction, error: &AppError) {
        self.record_failure(action, error);
        self.notifier
            .notify(&format!("Auto clock-{action} failed: {error}"));
    }

    fn log_history(&self, kind: HistoryKind, message: String) {
        let now = self.clock.now();
        self.files.append_history(&HistoryEntry {
            timestamp_ms: now.timestamp_millis(),
            time: now.format("%H:%M").to_string(),
            date: now.format("%Y-%m-%d").to_string(),
            kind,
            message,
        });
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    use chrono::TimeZone as _;
    use keka_domain::attendance::{CaptureScheme, DaySummary, TimeEntry};
    use keka_domain::punch::PunchGates;
    use keka_domain::session::{AccessToken, RefreshToken, TokenSet};
    use keka_domain::time_off::{TimeOff, TimeOffKind};

    use super::*;

    #[derive(Debug, Clone)]
    struct FakeClock(Arc<Mutex<DateTime<Local>>>);

    impl FakeClock {
        fn advance(&self, duration: Duration) {
            let mut now = self.0.lock().unwrap();
            *now += duration;
        }
    }

    #[allow(clippy::unused_async_trait_impl, reason = "the fake answers at once")]
    impl Clock for FakeClock {
        fn now(&self) -> DateTime<Local> {
            *self.0.lock().unwrap()
        }
        async fn sleep(&self, duration: Duration) {
            self.advance(duration);
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum PostReply {
        Lands,
        IsLost,
        TimesOutAfterLanding,
        TimesOutUnlanded,
        Unauthorized,
    }

    struct FakeKeka {
        clock: FakeClock,
        state: Mutex<TodayState>,
        is_clock_in_allowed: bool,
        // One per attempt; past the end the network stays down.
        is_network_up_by_attempt: Mutex<VecDeque<bool>>,
        attempt_duration: Duration,
        attempts_started_at: Mutex<Vec<String>>,
        unauthorized_state_reads: Mutex<u32>,
        // One per POST; past the end the POST lands.
        post_replies: Mutex<VecDeque<PostReply>>,
        posts: Mutex<Vec<(PunchAction, NaiveDateTime)>>,
    }

    // Calls yield, so two runs at once interleave as they would on a real network.
    #[allow(
        clippy::unused_async_trait_impl,
        reason = "the network wait answers at once"
    )]
    impl KekaApi for FakeKeka {
        async fn summary(&self) -> Result<Vec<DaySummary>, AppError> {
            tokio::task::yield_now().await;
            let entry = |action: PunchAction| TimeEntry {
                timestamp: Some("2026-12-14T09:00:00".to_owned()),
                punch_status: Some(action.keka_punch_status()),
                is_deleted: Some(false),
            };
            let time_entries = match *self.state.lock().unwrap() {
                TodayState::NotStarted => Vec::new(),
                TodayState::ClockedIn => vec![entry(PunchAction::In)],
                TodayState::ClockedOut => vec![entry(PunchAction::In), entry(PunchAction::Out)],
            };
            Ok(vec![DaySummary {
                attendance_date: Some(self.clock.now().format("%Y-%m-%dT00:00:00Z").to_string()),
                day_type: Some(0),
                time_entries: Some(time_entries),
            }])
        }
        async fn current_date(&self) -> Result<NaiveDateTime, AppError> {
            tokio::task::yield_now().await;
            let mut unauthorized_state_reads = self.unauthorized_state_reads.lock().unwrap();
            if *unauthorized_state_reads > 0 {
                *unauthorized_state_reads -= 1;
                return Err(AppError::Unauthorized);
            }
            Ok(self.clock.now().naive_local())
        }
        async fn capture_scheme(&self) -> Result<CaptureScheme, AppError> {
            unreachable!("a punch doesn't read it")
        }
        async fn wait_for_network(&self) -> bool {
            self.attempts_started_at
                .lock()
                .unwrap()
                .push(self.clock.now().format("%H:%M").to_string());
            self.clock.advance(self.attempt_duration);
            self.is_network_up_by_attempt
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(false)
        }
        fn read_access_token_expiry_ms(&self) -> Option<i64> {
            None
        }
        fn ensure_web_clock_in_allowed(&self) -> Result<(), AppError> {
            if self.is_clock_in_allowed {
                Ok(())
            } else {
                Err(AppError::ClockInRequestUnconfirmed)
            }
        }
        async fn send_web_clock_in(
            &self,
            action: PunchAction,
            punched_at: NaiveDateTime,
        ) -> Result<(), AppError> {
            tokio::task::yield_now().await;
            self.posts.lock().unwrap().push((action, punched_at));
            let reply = self
                .post_replies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(PostReply::Lands);
            if matches!(reply, PostReply::Lands | PostReply::TimesOutAfterLanding) {
                *self.state.lock().unwrap() = match action {
                    PunchAction::In => TodayState::ClockedIn,
                    PunchAction::Out => TodayState::ClockedOut,
                };
            }
            match reply {
                PostReply::Lands | PostReply::IsLost => Ok(()),
                PostReply::TimesOutAfterLanding | PostReply::TimesOutUnlanded => {
                    Err(AppError::Unavailable("timed out".to_owned()))
                }
                PostReply::Unauthorized => Err(AppError::Unauthorized),
            }
        }
    }

    fn token_set(access_token: &str) -> TokenSet {
        TokenSet {
            access_token: AccessToken::new(access_token.to_owned()),
            refresh_token: Some(RefreshToken::new("fake-refresh-token".to_owned())),
            id_token: None,
            expires_at_ms: i64::MAX,
        }
    }

    #[derive(Debug, Clone)]
    struct FakeSession {
        stored: Arc<Mutex<Result<TokenSet, AppError>>>,
        // What another process stores once this run has read the session once.
        stored_by_another_process: Option<TokenSet>,
        reads: Arc<Mutex<u32>>,
        lock: Arc<tokio::sync::Mutex<()>>,
    }

    impl SessionRepo for FakeSession {
        type Lock = tokio::sync::OwnedMutexGuard<()>;
        async fn acquire_session_lock(&self) -> Option<Self::Lock> {
            Some(Arc::clone(&self.lock).lock_owned().await)
        }
        fn read_tokens(&self) -> Result<TokenSet, AppError> {
            let mut reads = self.reads.lock().unwrap();
            *reads += 1;
            match &self.stored_by_another_process {
                Some(tokens) if *reads > 1 => Ok(tokens.clone()),
                _ => self.stored.lock().unwrap().clone(),
            }
        }
        fn write_tokens(&self, _: &Self::Lock, tokens: &TokenSet, _: i64) -> Result<(), AppError> {
            *self.stored.lock().unwrap() = Ok(tokens.clone());
            Ok(())
        }
    }

    #[derive(Debug, Clone, Default)]
    struct FakeTokenEndpoint {
        refreshes: Arc<Mutex<u32>>,
    }

    #[allow(clippy::unused_async_trait_impl, reason = "the fake answers at once")]
    impl TokenEndpoint for FakeTokenEndpoint {
        async fn refresh(&self, _: &RefreshToken, _: i64) -> Result<TokenSet, AppError> {
            *self.refreshes.lock().unwrap() += 1;
            Ok(token_set("refreshed-access-token"))
        }
    }

    struct FakeFiles {
        gates: PunchGates,
        gates_after_the_first_read: Option<PunchGates>,
        gate_reads: Mutex<u32>,
        history: Mutex<Vec<HistoryEntry>>,
    }

    impl PunchFiles for FakeFiles {
        fn read_punch_gates(&self) -> PunchGates {
            let mut gate_reads = self.gate_reads.lock().unwrap();
            *gate_reads += 1;
            match &self.gates_after_the_first_read {
                Some(later_gates) if *gate_reads > 1 => later_gates.clone(),
                _ => self.gates.clone(),
            }
        }
        fn append_history(&self, entry: &HistoryEntry) {
            self.history.lock().unwrap().push(entry.clone());
        }
        fn read_history(&self, _: usize) -> Vec<HistoryEntry> {
            self.history.lock().unwrap().clone()
        }
    }

    #[derive(Default)]
    struct FakeNotifier(Mutex<Vec<String>>);

    impl Notifier for FakeNotifier {
        fn notify(&self, message: &str) {
            self.0.lock().unwrap().push(message.to_owned());
        }
    }

    type FakeServices =
        PunchServices<FakeKeka, FakeSession, FakeTokenEndpoint, FakeFiles, FakeClock, FakeNotifier>;

    // Mon 14 Dec 2026, a 09:00 to 18:00 day, clocked out, network up for every attempt.
    fn monday_at(hours_minutes: &str) -> FakeServices {
        let (hours, minutes) = hours_minutes.split_once(':').unwrap();
        let start = Local
            .with_ymd_and_hms(
                2026,
                12,
                14,
                hours.parse().unwrap(),
                minutes.parse().unwrap(),
                0,
            )
            .unwrap();
        let clock = FakeClock(Arc::new(Mutex::new(start)));
        PunchServices {
            keka: FakeKeka {
                clock: clock.clone(),
                state: Mutex::new(TodayState::NotStarted),
                is_network_up_by_attempt: Mutex::new(VecDeque::from(vec![true; 9])),
                attempt_duration: Duration::ZERO,
                attempts_started_at: Mutex::new(Vec::new()),
                is_clock_in_allowed: true,
                unauthorized_state_reads: Mutex::new(0),
                post_replies: Mutex::new(VecDeque::new()),
                posts: Mutex::new(Vec::new()),
            },
            session: FakeSession {
                stored: Arc::new(Mutex::new(Ok(token_set("fake-access-token")))),
                stored_by_another_process: None,
                reads: Arc::new(Mutex::new(0)),
                lock: Arc::new(tokio::sync::Mutex::new(())),
            },
            token_endpoint: FakeTokenEndpoint::default(),
            files: FakeFiles {
                gates: PunchGates {
                    schedule: WorkSchedule::from_settings(Some("09:00"), Some("18:00")),
                    is_paused: false,
                    time_off: Vec::new(),
                },
                gates_after_the_first_read: None,
                gate_reads: Mutex::new(0),
                history: Mutex::new(Vec::new()),
            },
            clock,
            notifier: FakeNotifier::default(),
        }
    }

    impl FakeServices {
        fn with_post_replies(&self, replies: &[PostReply]) {
            self.keka.post_replies.lock().unwrap().extend(replies);
        }

        fn refreshes(&self) -> u32 {
            *self.token_endpoint.refreshes.lock().unwrap()
        }

        fn with_network_by_attempt(self, is_network_up: &[bool]) -> Self {
            *self.keka.is_network_up_by_attempt.lock().unwrap() =
                is_network_up.iter().copied().collect();
            self
        }

        fn with_keka_state(self, state: TodayState) -> Self {
            *self.keka.state.lock().unwrap() = state;
            self
        }

        fn attempts_started_at(&self) -> Vec<String> {
            self.keka.attempts_started_at.lock().unwrap().clone()
        }

        fn notifications(&self) -> Vec<String> {
            self.notifier.0.lock().unwrap().clone()
        }

        fn history_messages(&self) -> Vec<String> {
            let history = self.files.history.lock().unwrap();
            history.iter().map(|entry| entry.message.clone()).collect()
        }

        fn history(&self) -> Vec<HistoryEntry> {
            self.files.history.lock().unwrap().clone()
        }

        async fn punch(&self, action: PunchAction) -> Result<(), AppError> {
            self.run_punch(action, PunchMode::Scheduled).await
        }
    }

    fn count_failures(messages: &[String]) -> usize {
        messages
            .iter()
            .filter(|message| message.contains("FAILED"))
            .count()
    }

    #[tokio::test]
    async fn pause_and_time_off_skip_every_run_and_the_window_skips_only_scheduled_ones() {
        let mut paused = monday_at("09:00");
        paused.files.gates.is_paused = true;
        assert_eq!(
            paused.run_punch(PunchAction::In, PunchMode::Manual).await,
            Ok(())
        );
        assert_eq!(
            paused.history_messages(),
            ["Auto clock-in skipped — automation paused"]
        );

        let mut on_leave = monday_at("18:00");
        on_leave.files.gates.time_off.push(TimeOff {
            date: "2026-12-14".to_owned(),
            kind: TimeOffKind::Leave,
            note: String::new(),
        });
        assert_eq!(on_leave.punch(PunchAction::Out).await, Ok(()));
        assert_eq!(
            on_leave.history_messages(),
            ["Auto clock-out skipped — leave day"]
        );

        let after_the_workday = monday_at("19:30");
        assert_eq!(after_the_workday.punch(PunchAction::In).await, Ok(()));
        assert_eq!(
            after_the_workday.history_messages(),
            ["Missed auto clock-in not caught up — the workday already ended at 18:00"]
        );
        assert_eq!(after_the_workday.notifications(), Vec::<String>::new());
        assert_eq!(
            after_the_workday.attempts_started_at(),
            Vec::<String>::new()
        );

        let next_morning = monday_at("08:50");
        assert_eq!(next_morning.punch(PunchAction::Out).await, Ok(()));
        assert!(next_morning.history_messages()[0].ends_with("check that day in Keka"));
        assert!(next_morning.notifications()[0].contains("missed a clock-out"));

        let saturday_evening = monday_at("19:00");
        saturday_evening.clock.advance(Duration::from_hours(5 * 24));
        assert_eq!(saturday_evening.punch(PunchAction::Out).await, Ok(()));
        assert_eq!(
            saturday_evening.history_messages(),
            ["Missed auto clock-out not caught up — it's the weekend"]
        );
        assert!(saturday_evening.notifications()[0].contains("missed a clock-out"));

        let manual = monday_at("19:30");
        assert_eq!(
            manual.run_punch(PunchAction::In, PunchMode::Manual).await,
            Ok(())
        );
        assert_eq!(
            manual.history_messages(),
            ["Clocked in"],
            "a button ignores the window"
        );
    }

    #[tokio::test]
    async fn a_punch_posts_once_and_records_it_when_summary_shows_it() {
        let services = monday_at("09:00");
        assert_eq!(services.punch(PunchAction::In).await, Ok(()));
        let posts = services.keka.posts.lock().unwrap().clone();
        assert_eq!(
            posts,
            [(PunchAction::In, "2026-12-14T09:00:00".parse().unwrap())]
        );
        let history = services.history();
        assert_eq!(history.len(), 1);
        assert_eq!(
            (
                history[0].kind,
                history[0].message.as_str(),
                history[0].time.as_str()
            ),
            (HistoryKind::In, "Clocked in", "09:00")
        );
        assert_eq!(history[0].date, "2026-12-14");
        assert_eq!(services.notifications(), Vec::<String>::new());
    }

    #[tokio::test]
    async fn already_in_the_wanted_state_skips_without_posting() {
        let cases = [
            (
                "09:00",
                PunchAction::In,
                TodayState::ClockedIn,
                "Already clocked in — no double-punch",
            ),
            (
                "18:00",
                PunchAction::Out,
                TodayState::ClockedOut,
                "Already clocked out — no double-punch",
            ),
            (
                "18:00",
                PunchAction::Out,
                TodayState::NotStarted,
                "Already clocked out — no double-punch",
            ),
        ];
        for (time, action, state, expected) in cases {
            let services = monday_at(time).with_keka_state(state);
            assert_eq!(services.punch(action).await, Ok(()));
            assert!(services.keka.posts.lock().unwrap().is_empty());
            assert_eq!(services.history_messages(), [expected]);
            assert_eq!(services.history()[0].kind, HistoryKind::Info);
        }
    }

    #[tokio::test]
    async fn a_post_summary_never_shows_is_retried_after_30_seconds_of_polling() {
        let services = monday_at("09:00");
        services.with_post_replies(&[PostReply::IsLost]);
        assert_eq!(services.punch(PunchAction::In).await, Ok(()));
        assert_eq!(services.keka.posts.lock().unwrap().len(), 2);
        assert_eq!(services.attempts_started_at(), ["09:00", "09:15"]);
        assert_eq!(
            services.history_messages(),
            [
                "Auto clock-in FAILED — Keka's summary never showed the punch; check Keka",
                "Auto clock-in will retry every 15 min until 11:00 at the latest",
                "Clocked in",
            ]
        );
        assert_eq!(
            services.clock.now().format("%H:%M:%S").to_string(),
            "09:15:30",
            "30 s of polling, then the 15 min gap"
        );
    }

    #[tokio::test]
    async fn a_late_run_notes_the_catch_up_once_and_checks_the_network_every_attempt() {
        let services = monday_at("11:40").with_network_by_attempt(&[]);
        let error = services.punch(PunchAction::In).await.unwrap_err();
        assert_eq!((&error, error.exit_code()), (&AppError::NoNetwork, 1));
        let messages = services.history_messages();
        let catch_up_notes = messages
            .iter()
            .filter(|message| *message == "Catching up missed auto clock-in (was due 09:00)");
        assert_eq!(catch_up_notes.count(), 1);
        assert_eq!(services.attempts_started_at().len(), 9);
        assert_eq!(count_failures(&messages), 9);
    }

    #[tokio::test]
    async fn a_failed_scheduled_punch_is_retried_every_15_minutes_until_it_lands() {
        let services = monday_at("18:00")
            .with_keka_state(TodayState::ClockedIn)
            .with_network_by_attempt(&[false, false, true]);
        assert_eq!(services.punch(PunchAction::Out).await, Ok(()));
        assert_eq!(services.attempts_started_at(), ["18:00", "18:15", "18:30"]);
        let notifications = services.notifications();
        assert_eq!(notifications.len(), 2);
        assert!(notifications[0].contains("will retry every 15 min until 20:00"));
        assert_eq!(
            notifications[1],
            "Auto clock-out succeeded on retry at 18:30"
        );
        assert_eq!(count_failures(&services.history_messages()), 2);
    }

    #[tokio::test]
    async fn retries_give_up_after_nine_attempts_with_one_final_notification() {
        let services = monday_at("18:00").with_network_by_attempt(&[]);
        let error = services.punch(PunchAction::Out).await.unwrap_err();
        assert_eq!(error.exit_code(), 1);
        assert_eq!(services.attempts_started_at().len(), 9);
        let notifications = services.notifications();
        assert_eq!(notifications.len(), 2);
        assert_eq!(
            notifications[1],
            "Auto clock-out failed: no network connection after 2 minutes — gave up after 9 \
             attempts. Fix it in Keka by hand."
        );
        assert_eq!(
            services.history_messages().last().unwrap(),
            "Auto clock-out gave up after 9 attempts — Fix it in Keka by hand."
        );
    }

    #[tokio::test]
    async fn clock_in_retries_stop_a_full_gap_before_the_clock_out() {
        let services = monday_at("17:20").with_network_by_attempt(&[]);
        assert!(services.punch(PunchAction::In).await.is_err());
        assert_eq!(services.attempts_started_at(), ["17:20", "17:35"]);
        assert!(services.notifications()[1].contains("gave up after 2 attempts"));
    }

    #[tokio::test]
    async fn retries_stop_at_the_two_hour_deadline_not_just_the_count() {
        let mut services = monday_at("18:00").with_network_by_attempt(&[]);
        services.keka.attempt_duration = Duration::from_mins(10);
        assert!(services.punch(PunchAction::Out).await.is_err());
        assert_eq!(
            services.attempts_started_at(),
            ["18:00", "18:25", "18:50", "19:15", "19:40"]
        );
        assert!(services.notifications()[1].contains("gave up after 5 attempts"));
    }

    #[tokio::test]
    async fn midnight_closes_the_clock_out_window_between_retries() {
        let services = monday_at("23:00").with_network_by_attempt(&[]);
        assert!(services.punch(PunchAction::Out).await.is_err());
        assert_eq!(services.attempts_started_at().len(), 4);
        assert!(
            services
                .history_messages()
                .last()
                .unwrap()
                .starts_with("Auto clock-out stopped retrying — it's before 18:00")
        );
    }

    #[tokio::test]
    async fn a_failure_that_needs_sign_in_is_not_retried_and_notifies_once() {
        let services = monday_at("18:00");
        *services.session.stored.lock().unwrap() = Err(AppError::NeedsSignIn);
        let error = services.punch(PunchAction::Out).await.unwrap_err();
        assert_eq!(error.exit_code(), 2);
        assert_eq!(services.attempts_started_at().len(), 1);
        assert_eq!(
            services.notifications(),
            [
                "Auto clock-out failed: Keka refused the refresh token: sign in to Keka again — \
                 can't be retried. Open Auto-Keka, sign in, and clock out from the app."
            ]
        );
    }

    #[tokio::test]
    async fn time_off_or_a_pause_added_between_retries_stops_them_quietly() {
        let time_off_today = PunchGates {
            time_off: vec![TimeOff {
                date: "2026-12-14".to_owned(),
                kind: TimeOffKind::Leave,
                note: String::new(),
            }],
            ..monday_at("18:00").files.gates
        };
        let paused = PunchGates {
            is_paused: true,
            ..time_off_today.clone()
        };
        for (later_gates, expected) in [
            (
                time_off_today,
                "Auto clock-out retries stopped — time off today",
            ),
            (paused, "Auto clock-out retries stopped — automation paused"),
        ] {
            let mut services = monday_at("18:00").with_network_by_attempt(&[]);
            services.files.gates_after_the_first_read = Some(later_gates);
            assert_eq!(services.punch(PunchAction::Out).await, Ok(()));
            assert_eq!(services.attempts_started_at().len(), 1);
            assert_eq!(services.history_messages().last().unwrap(), expected);
            assert_eq!(services.notifications().len(), 1, "only the will-retry one");
        }
    }

    #[tokio::test]
    async fn retries_stop_once_the_user_punched_by_hand_after_the_start() {
        let services = monday_at("18:00").with_network_by_attempt(&[]);
        let start_ms = services.clock.now().timestamp_millis();
        let entry = |timestamp_ms, kind| HistoryEntry {
            timestamp_ms,
            time: String::new(),
            date: String::new(),
            kind,
            message: String::new(),
        };
        services.files.history.lock().unwrap().extend([
            entry(start_ms - 1, HistoryKind::Out),
            entry(start_ms + 1, HistoryKind::In),
        ]);
        assert!(
            services.punch(PunchAction::Out).await.is_err(),
            "a clock-in isn't a clock-out"
        );

        let services = monday_at("18:00").with_network_by_attempt(&[]);
        services
            .files
            .history
            .lock()
            .unwrap()
            .push(entry(start_ms + 60_000, HistoryKind::Out));
        assert_eq!(services.punch(PunchAction::Out).await, Ok(()));
        assert_eq!(services.attempts_started_at().len(), 1);
        assert_eq!(
            services.history_messages().last().unwrap(),
            "Auto clock-out retries stopped — clocked out by hand"
        );
    }

    #[tokio::test]
    async fn a_manual_punch_tries_once_and_notifies_its_failure_at_once() {
        let services = monday_at("18:00").with_keka_state(TodayState::ClockedIn);
        services.with_post_replies(&[PostReply::IsLost]);
        let error = services
            .run_punch(PunchAction::Out, PunchMode::Manual)
            .await
            .unwrap_err();
        assert_eq!(error, AppError::PunchUnconfirmed);
        assert_eq!(services.keka.posts.lock().unwrap().len(), 1);
        assert!(services.attempts_started_at().is_empty(), "no network wait");
        assert_eq!(
            services.notifications(),
            ["Auto clock-out failed: Keka's summary never showed the punch; check Keka"]
        );
    }

    #[tokio::test]
    async fn two_runs_at_once_post_only_once() {
        let services = monday_at("09:00");
        let (first, second) = tokio::join!(
            services.run_punch(PunchAction::In, PunchMode::Manual),
            services.run_punch(PunchAction::In, PunchMode::Manual),
        );
        assert_eq!((first, second), (Ok(()), Ok(())));
        assert_eq!(services.keka.posts.lock().unwrap().len(), 1);
        assert_eq!(
            services.history_messages(),
            ["Clocked in", "Already clocked in — no double-punch"]
        );
    }

    #[tokio::test]
    async fn a_timed_out_post_counts_once_summary_shows_it() {
        let landed = monday_at("09:00");
        landed.with_post_replies(&[PostReply::TimesOutAfterLanding]);
        assert_eq!(landed.punch(PunchAction::In).await, Ok(()));
        let history = landed.history();
        assert_eq!(
            (history[0].kind, history[0].message.as_str()),
            (HistoryKind::In, "Clocked in")
        );

        let lost = monday_at("09:00");
        lost.with_post_replies(&[PostReply::TimesOutUnlanded]);
        let error = lost
            .run_punch(PunchAction::In, PunchMode::Manual)
            .await
            .unwrap_err();
        assert_eq!(error, AppError::Unavailable("timed out".to_owned()));
        assert_eq!(
            lost.clock.now().format("%H:%M:%S").to_string(),
            "09:00:30",
            "summary polled for 30 s first"
        );
    }

    #[tokio::test]
    async fn a_refused_clock_in_request_is_reported_before_any_token_work() {
        for mode in [PunchMode::Manual, PunchMode::Scheduled] {
            let mut services = monday_at("09:00");
            services.keka.is_clock_in_allowed = false;
            let error = services.run_punch(PunchAction::In, mode).await.unwrap_err();
            assert_eq!(
                (&error, error.exit_code()),
                (&AppError::ClockInRequestUnconfirmed, 1)
            );
            assert_eq!(*services.session.reads.lock().unwrap(), 0, "{mode:?}");
            assert_eq!(
                services.history_messages(),
                ["Auto clock-in FAILED — clock-in request not confirmed yet"]
            );
            assert_eq!(
                services.notifications(),
                ["Auto clock-in failed: clock-in request not confirmed yet"]
            );
        }
    }

    #[tokio::test]
    async fn one_rejected_token_is_refreshed_and_the_punch_goes_on() {
        let rejected_state_read = monday_at("09:00");
        *rejected_state_read
            .keka
            .unauthorized_state_reads
            .lock()
            .unwrap() = 1;
        let rejected_post = monday_at("09:00");
        rejected_post.with_post_replies(&[PostReply::Unauthorized]);
        for services in [rejected_state_read, rejected_post] {
            assert_eq!(services.punch(PunchAction::In).await, Ok(()));
            assert_eq!(services.refreshes(), 1);
            assert_eq!(
                services.keka.state.lock().unwrap().clone(),
                TodayState::ClockedIn
            );
            assert_eq!(
                services
                    .session
                    .stored
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap()
                    .access_token,
                AccessToken::new("refreshed-access-token".to_owned())
            );
        }
    }

    #[tokio::test]
    async fn a_token_rejected_after_its_refresh_needs_sign_in() {
        let services = monday_at("18:00").with_keka_state(TodayState::ClockedIn);
        *services.keka.unauthorized_state_reads.lock().unwrap() = 2;
        let error = services.punch(PunchAction::Out).await.unwrap_err();
        assert_eq!((&error, error.exit_code()), (&AppError::NeedsSignIn, 2));
        assert_eq!(services.refreshes(), 1);
        assert_eq!(services.attempts_started_at().len(), 1);
        assert!(services.notifications()[0].contains("Open Auto-Keka, sign in"));
    }

    #[tokio::test]
    async fn a_token_another_process_stored_is_used_without_refreshing() {
        let mut services = monday_at("09:00");
        services.session.stored_by_another_process = Some(token_set("other-process-token"));
        *services.keka.unauthorized_state_reads.lock().unwrap() = 1;
        assert_eq!(services.punch(PunchAction::In).await, Ok(()));
        assert_eq!(services.refreshes(), 0);
        assert_eq!(services.history_messages(), ["Clocked in"]);
    }
}
