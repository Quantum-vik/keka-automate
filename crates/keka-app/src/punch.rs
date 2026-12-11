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

// A skip is not a failure: 1.0.24 exits 0 for both, but the window must not call it a punch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PunchRunOutcome {
    Punched,
    Skipped(SkipReason),
}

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
    pub async fn run_punch(
        &self,
        action: PunchAction,
        mode: PunchMode,
    ) -> Result<PunchRunOutcome, AppError> {
        let started_at = self.clock.now();
        let gates = self.files.read_punch_gates();
        if let Some(reason) = find_local_skip(action, mode, started_at.naive_local(), &gates) {
            self.record_local_skip(action, reason);
            return Ok(PunchRunOutcome::Skipped(reason));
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
    ) -> Result<PunchRunOutcome, AppError> {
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
                Ok(outcome) => {
                    if attempt > 0 && outcome == PunchRunOutcome::Punched {
                        self.notifier.notify(&format!(
                            "Auto clock-{action} succeeded on retry at {}",
                            self.clock.now().format("%H:%M")
                        ));
                    }
                    return Ok(outcome);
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
            if let Some((skip, reason)) =
                self.find_reason_to_stop_quietly(action, now, started_at.timestamp_millis())
            {
                self.log_history(
                    HistoryKind::Info,
                    format!("Auto clock-{action} retries stopped — {reason}"),
                );
                return Ok(PunchRunOutcome::Skipped(skip));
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

    // 1.0.24's wording for the history line, beside the skip it amounts to.
    fn find_reason_to_stop_quietly(
        &self,
        action: PunchAction,
        now: NaiveDateTime,
        started_at_ms: i64,
    ) -> Option<(SkipReason, String)> {
        let gates = self.files.read_punch_gates();
        if gates.is_paused {
            return Some((SkipReason::Paused, "automation paused".to_owned()));
        }
        if let Some(time_off) = gates.find_time_off_on(now.date()) {
            return Some((
                SkipReason::TimeOff(time_off.kind),
                "time off today".to_owned(),
            ));
        }
        let punch_kind = HistoryKind::from(action);
        let by_hand = match action {
            PunchAction::In => SkipReason::AlreadyClockedIn,
            PunchAction::Out => SkipReason::NotClockedIn,
        };
        self.files
            .read_history(RECENT_HISTORY_ENTRIES)
            .iter()
            .any(|entry| entry.kind == punch_kind && entry.timestamp_ms >= started_at_ms)
            .then(|| (by_hand, format!("clocked {action} by hand")))
    }

    async fn punch_once(
        &self,
        action: PunchAction,
        mode: PunchMode,
        has_forced_refresh: &mut bool,
    ) -> Result<PunchRunOutcome, AppError> {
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
        if let Some(skip) = find_keka_skip(action, keka_state) {
            self.log_history(
                HistoryKind::Info,
                format!("Already clocked {action} — no double-punch"),
            );
            return Ok(PunchRunOutcome::Skipped(skip));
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
            return sent.map(|()| PunchRunOutcome::Punched);
        }
        if !self.wait_for_keka_to_show(action).await {
            return Err(sent.err().unwrap_or(AppError::PunchUnconfirmed));
        }
        self.log_history(HistoryKind::from(action), format!("Clocked {action}"));
        drop(lock);
        Ok(PunchRunOutcome::Punched)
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
        tracing::info!("{message}");
        self.files
            .append_history(&HistoryEntry::at(self.clock.now(), kind, message));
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

    use super::PunchRunOutcome::{Punched, Skipped};
    use super::*;
    use crate::test_fakes::FakeNotifier;

    fn at_time(text: &str) -> chrono::NaiveTime {
        text.parse().unwrap()
    }

    // The overrun is added to the next sleep only, as when a laptop suspends mid-sleep.
    #[derive(Debug, Clone)]
    struct FakeClock(Arc<Mutex<DateTime<Local>>>, Arc<Mutex<Duration>>);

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
            let overrun = std::mem::take(&mut *self.1.lock().unwrap());
            self.advance(duration + overrun);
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
        let clock = FakeClock(Arc::new(Mutex::new(start)), Arc::default());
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

        async fn punch(&self, action: PunchAction) -> Result<PunchRunOutcome, AppError> {
            self.run_punch(action, PunchMode::Scheduled).await
        }
    }

    fn count_failures(messages: &[String]) -> usize {
        messages
            .iter()
            .filter(|message| message.contains("FAILED"))
            .count()
    }

    fn leave_today() -> Vec<TimeOff> {
        vec![TimeOff {
            date: "2026-12-14".to_owned(),
            kind: TimeOffKind::Leave,
            note: String::new(),
        }]
    }

    #[tokio::test]
    async fn pause_and_time_off_skip_every_run_and_the_window_skips_only_scheduled_ones() {
        let mut paused = monday_at("09:00");
        paused.files.gates.is_paused = true;
        assert_eq!(
            paused.run_punch(PunchAction::In, PunchMode::Manual).await,
            Ok(Skipped(SkipReason::Paused))
        );
        assert_eq!(
            paused.history_messages(),
            ["Auto clock-in skipped — automation paused"]
        );

        let mut on_leave = monday_at("18:00");
        on_leave.files.gates.time_off = leave_today();
        assert_eq!(
            on_leave.punch(PunchAction::Out).await,
            Ok(Skipped(SkipReason::TimeOff(TimeOffKind::Leave)))
        );
        assert_eq!(
            on_leave.history_messages(),
            ["Auto clock-out skipped — leave day"]
        );

        let after_the_workday = monday_at("19:30");
        assert_eq!(
            after_the_workday.punch(PunchAction::In).await,
            Ok(Skipped(SkipReason::WorkdayEnded(at_time("18:00"))))
        );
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
        assert_eq!(
            next_morning.punch(PunchAction::Out).await,
            Ok(Skipped(SkipReason::BeforeOutTime(at_time("18:00"))))
        );
        assert!(next_morning.history_messages()[0].ends_with("check that day in Keka"));
        assert!(next_morning.notifications()[0].contains("missed a clock-out"));

        let saturday_evening = monday_at("19:00");
        saturday_evening.clock.advance(Duration::from_hours(5 * 24));
        assert_eq!(
            saturday_evening.punch(PunchAction::Out).await,
            Ok(Skipped(SkipReason::Weekend))
        );
        assert_eq!(
            saturday_evening.history_messages(),
            ["Missed auto clock-out not caught up — it's the weekend"]
        );
        assert!(saturday_evening.notifications()[0].contains("missed a clock-out"));

        let manual = monday_at("19:30");
        assert_eq!(
            manual.run_punch(PunchAction::In, PunchMode::Manual).await,
            Ok(Punched)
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
        assert_eq!(services.punch(PunchAction::In).await, Ok(Punched));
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
                SkipReason::AlreadyClockedIn,
                "Already clocked in — no double-punch",
            ),
            (
                "18:00",
                PunchAction::Out,
                TodayState::ClockedOut,
                SkipReason::NotClockedIn,
                "Already clocked out — no double-punch",
            ),
            (
                "18:00",
                PunchAction::Out,
                TodayState::NotStarted,
                SkipReason::NotClockedIn,
                "Already clocked out — no double-punch",
            ),
        ];
        for (time, action, state, skip, expected) in cases {
            let services = monday_at(time).with_keka_state(state);
            assert_eq!(services.punch(action).await, Ok(Skipped(skip)));
            assert!(services.keka.posts.lock().unwrap().is_empty());
            assert_eq!(services.history_messages(), [expected]);
            assert_eq!(services.history()[0].kind, HistoryKind::Info);
        }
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
        let cases = [
            ("network down twice", &[false, false, true][..], None, 3, 1),
            ("post lost", &[true, true], Some(PostReply::IsLost), 2, 2),
        ];
        for (name, is_network_up, first_reply, attempts, posts) in cases {
            let services = monday_at("18:00")
                .with_keka_state(TodayState::ClockedIn)
                .with_network_by_attempt(is_network_up);
            services.with_post_replies(Vec::from_iter(first_reply).as_slice());
            assert_eq!(
                services.punch(PunchAction::Out).await,
                Ok(Punched),
                "{name}"
            );
            let last_attempt = ["18:00", "18:15", "18:30"][attempts - 1];
            let failures = count_failures(&services.history_messages());
            let notifications = services.notifications();
            assert_eq!(services.attempts_started_at().len(), attempts, "{name}");
            assert_eq!(services.keka.posts.lock().unwrap().len(), posts, "{name}");
            assert_eq!(failures, attempts - 1, "{name}");
            assert!(notifications[0].contains("will retry every 15 min until 20:00"));
            assert_eq!(
                notifications[1..],
                [format!(
                    "Auto clock-out succeeded on retry at {last_attempt}"
                )]
            );
        }
    }

    #[tokio::test]
    async fn retries_stop_at_nine_attempts_the_deadline_a_gap_before_clock_out_or_midnight() {
        use PunchAction::{In, Out};
        let cases = [
            ("18:00", Out, 0, 0, 9, "gave up after 9 attempts"),
            ("18:00", Out, 10, 0, 5, "gave up after 5 attempts"),
            ("18:00", Out, 0, 120, 1, "gave up after 1 attempts"),
            ("17:20", In, 0, 0, 2, "gave up after 2 attempts"),
            (
                "23:00",
                Out,
                0,
                0,
                4,
                "stopped retrying — it's before 18:00, so it was an earlier day's clock-out — \
                 check that day in Keka",
            ),
        ];
        for (start, action, attempt_minutes, suspended_minutes, attempts, stop) in cases {
            let mut services = monday_at(start).with_network_by_attempt(&[]);
            services.keka.attempt_duration = Duration::from_mins(attempt_minutes);
            *services.clock.1.lock().unwrap() = Duration::from_mins(suspended_minutes);
            let error = services.punch(action).await.unwrap_err();
            assert_eq!(
                (error.exit_code(), services.attempts_started_at().len()),
                (1, attempts),
                "{stop}"
            );
            assert_eq!(
                services.notifications()[1..],
                [format!(
                    "Auto clock-{action} failed: no network connection after 2 minutes — {stop}. \
                     Fix it in Keka by hand."
                )]
            );
        }
    }

    #[tokio::test]
    async fn retries_stop_quietly_on_time_off_a_pause_or_a_clock_out_by_hand() {
        use HistoryKind::{In, Out};
        let time_off_today = PunchGates {
            time_off: leave_today(),
            ..monday_at("18:00").files.gates
        };
        let paused = PunchGates {
            is_paused: true,
            ..time_off_today.clone()
        };
        let cases = [
            (Some(time_off_today), &[][..], Some("time off today")),
            (Some(paused), &[], Some("automation paused")),
            (None, &[(60_000, Out)], Some("clocked out by hand")),
            // A clock-in, or a clock-out from before the run, isn't a hand clock-out.
            (None, &[(-1, Out), (1, In)], None),
        ];
        for (later_gates, hand_punches, expected_reason) in cases {
            let name = expected_reason.unwrap_or("no hand clock-out");
            let mut services = monday_at("18:00").with_network_by_attempt(&[]);
            services.files.gates_after_the_first_read = later_gates;
            let start_ms = services.clock.now().timestamp_millis();
            let hand_entries = hand_punches.iter().map(|&(offset_ms, kind)| HistoryEntry {
                timestamp_ms: start_ms + offset_ms,
                time: String::new(),
                date: String::new(),
                kind,
                message: String::new(),
            });
            services.files.history.lock().unwrap().extend(hand_entries);
            let result = services.punch(PunchAction::Out).await;
            let Some(reason) = expected_reason else {
                assert_eq!(result, Err(AppError::NoNetwork), "{name}");
                continue;
            };
            assert!(matches!(result, Ok(Skipped(_))), "{name}: {result:?}");
            assert_eq!(services.attempts_started_at().len(), 1, "{name}");
            assert_eq!(
                services.notifications().len(),
                1,
                "{name}: only the will-retry one"
            );
            assert_eq!(
                services.history_messages().pop().unwrap(),
                format!("Auto clock-out retries stopped — {reason}")
            );
        }
    }

    #[tokio::test]
    async fn a_manual_punch_posts_once_and_counts_only_what_summary_shows() {
        use PostReply::{IsLost, TimesOutAfterLanding, TimesOutUnlanded};
        let unavailable = AppError::Unavailable("timed out".to_owned());
        let cases = [
            (TimesOutAfterLanding, Ok(Punched), "09:00:00"),
            (TimesOutUnlanded, Err(unavailable), "09:00:30"),
            (IsLost, Err(AppError::PunchUnconfirmed), "09:00:30"),
        ];
        assert_eq!(
            AppError::PunchUnconfirmed.to_string(),
            "Keka's summary never showed the punch; check Keka"
        );
        for (reply, expected, polled_until) in cases {
            let name = format!("{reply:?}");
            let services = monday_at("09:00");
            services.with_post_replies(&[reply]);
            let result = services.run_punch(PunchAction::In, PunchMode::Manual).await;
            let recorded_kinds: Vec<_> =
                services.history().iter().map(|entry| entry.kind).collect();
            let expected_kind = if expected.is_ok() {
                HistoryKind::In
            } else {
                HistoryKind::Info
            };
            let expected_notice = expected
                .as_ref()
                .err()
                .map(|error| format!("Auto clock-in failed: {error}"));
            assert_eq!(result, expected, "{name}");
            assert_eq!(services.keka.posts.lock().unwrap().len(), 1, "{name}");
            assert!(
                services.attempts_started_at().is_empty(),
                "{name}: no network wait"
            );
            assert_eq!(
                services.clock.now().format("%H:%M:%S").to_string(),
                polled_until,
                "{name}"
            );
            assert_eq!(recorded_kinds, [expected_kind], "{name}");
            assert_eq!(
                services.notifications(),
                Vec::from_iter(expected_notice),
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn two_runs_at_once_post_only_once() {
        let services = monday_at("09:00");
        let (first, second) = tokio::join!(
            services.run_punch(PunchAction::In, PunchMode::Manual),
            services.run_punch(PunchAction::In, PunchMode::Manual),
        );
        assert_eq!(
            (first, second),
            (Ok(Punched), Ok(Skipped(SkipReason::AlreadyClockedIn)))
        );
        assert_eq!(services.keka.posts.lock().unwrap().len(), 1);
        assert_eq!(
            services.history_messages(),
            ["Clocked in", "Already clocked in — no double-punch"]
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
    async fn a_rejected_token_is_refreshed_once_then_needs_sign_in_without_retries() {
        type Setup = fn(&mut FakeServices);
        fn reject_state_reads(services: &FakeServices, count: u32) {
            *services.keka.unauthorized_state_reads.lock().unwrap() = count;
        }
        let sign_in = "Auto clock-out failed: Keka refused the refresh token: sign in to Keka again \
                       — can't be retried. Open Auto-Keka, sign in, and clock out from the app.";
        let cases: [(&str, Setup, _, _); 5] = [
            (
                "state read rejected",
                |services| reject_state_reads(services, 1),
                Ok(Punched),
                1,
            ),
            (
                "post rejected",
                |services| services.with_post_replies(&[PostReply::Unauthorized]),
                Ok(Punched),
                1,
            ),
            (
                "another process stored a token",
                |services| {
                    services.session.stored_by_another_process =
                        Some(token_set("other-process-token"));
                    reject_state_reads(services, 1);
                },
                Ok(Punched),
                0,
            ),
            (
                "rejected again after its refresh",
                |services| reject_state_reads(services, 2),
                Err(AppError::NeedsSignIn),
                1,
            ),
            (
                "no usable session",
                |services| *services.session.stored.lock().unwrap() = Err(AppError::NeedsSignIn),
                Err(AppError::NeedsSignIn),
                0,
            ),
        ];
        for (name, setup, expected, refreshes) in cases {
            let mut services = monday_at("18:00").with_keka_state(TodayState::ClockedIn);
            setup(&mut services);
            let result = services.punch(PunchAction::Out).await;
            let expected_notice = expected.is_err().then_some(sign_in);
            assert_eq!(result, expected, "{name}");
            assert_eq!(services.refreshes(), refreshes, "{name}");
            assert_eq!(
                services.attempts_started_at().len(),
                1,
                "{name}: not retried"
            );
            assert_eq!(
                services.notifications(),
                Vec::from_iter(expected_notice),
                "{name}"
            );
            if refreshes > 0 {
                let stored = services.session.stored.lock().unwrap().clone().unwrap();
                assert_eq!(
                    stored.access_token,
                    AccessToken::new("refreshed-access-token".to_owned()),
                    "{name}"
                );
            }
        }
    }
}
