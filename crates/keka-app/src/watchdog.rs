use keka_domain::history::{HistoryEntry, HistoryKind, find_unclosed_workday};

use crate::auth::{RefreshPolicy, obtain_access_token};
use crate::ports::{Clock, Notifier, PunchFiles, SessionRepo, TokenEndpoint};

// 1.0.24's `read_history` default.
const RECENT_HISTORY_ENTRIES: usize = 200;
// A fix made in Keka never reaches the history, so the reminder stops after Friday → Monday.
const CLOCK_OUT_REMINDER_DAYS: i64 = 3;
const SIGN_IN_HISTORY_NOTE: &str = "Reminded to sign in to Keka";
const SIGN_IN_NOTIFICATION: &str = "Sign in to Keka — open Auto-Keka and sign in again, or the \
                              scheduled clock-in and clock-out will fail.";

// No `KekaApi`: the watchdog never punches, it only refreshes the token.
#[derive(Debug)]
pub struct WatchdogServices<Session, Endpoint, Files, Timer, Alerter> {
    pub session: Session,
    pub token_endpoint: Endpoint,
    pub files: Files,
    pub clock: Timer,
    pub notifier: Alerter,
}

impl<Session, Endpoint, Files, Timer, Alerter>
    WatchdogServices<Session, Endpoint, Files, Timer, Alerter>
where
    Session: SessionRepo + Clone + Send + Sync + 'static,
    Endpoint: TokenEndpoint + Clone + Send + Sync + 'static,
    Files: PunchFiles,
    Timer: Clock,
    Alerter: Notifier,
{
    pub async fn run_check(&self) {
        self.remind_missing_clock_out();
        self.check_sign_in().await;
    }

    // A clock-out missed past midnight is never punched late (Keka would record a false time).
    fn remind_missing_clock_out(&self) {
        let today = self.clock.now().date_naive();
        let history = self.files.read_history(RECENT_HISTORY_ENTRIES);
        let Some(day) = find_unclosed_workday(&history, today) else {
            return;
        };
        if (today - day).num_days() > CLOCK_OUT_REMINDER_DAYS {
            return;
        }
        let day = day.format("%Y-%m-%d");
        // Both texts are 1.0.24's, so the once-a-day note holds across a rollback.
        self.notify_once_today(
            &history,
            format!("Reminded about the missing clock-out for {day}"),
            &format!(
                "No clock-out was recorded for {day} — open Keka and fix that day's attendance \
                 by hand if you haven't already."
            ),
        );
    }

    async fn check_sign_in(&self) {
        match obtain_access_token(&self.session, &self.token_endpoint, RefreshPolicy::WhenDue).await
        {
            Ok(_) => tracing::info!("sign-in is healthy"),
            Err(error) if error.needs_user() => {
                tracing::warn!("sign-in needed: {error}");
                let history = self.files.read_history(RECENT_HISTORY_ENTRIES);
                self.notify_once_today(
                    &history,
                    SIGN_IN_HISTORY_NOTE.to_owned(),
                    SIGN_IN_NOTIFICATION,
                );
            }
            Err(error) => tracing::warn!("sign-in not checked: {error}"),
        }
    }

    fn notify_once_today(
        &self,
        history: &[HistoryEntry],
        history_note: String,
        notification: &str,
    ) {
        let now = self.clock.now();
        let today = now.format("%Y-%m-%d").to_string();
        if history
            .iter()
            .any(|entry| entry.date == today && entry.message == history_note)
        {
            return;
        }
        tracing::warn!("{notification}");
        self.notifier.notify(notification);
        self.files
            .append_history(&HistoryEntry::at(now, HistoryKind::Info, history_note));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use keka_domain::session::{AccessToken, RefreshToken, TokenSet};

    use super::*;
    use crate::AppError;
    use crate::test_fakes::{FakeClock, FakeFiles, FakeNotifier};

    #[derive(Debug, Clone)]
    struct FakeSession {
        expires_at_ms: i64,
    }

    #[allow(clippy::unused_async_trait_impl, reason = "the fake answers at once")]
    impl SessionRepo for FakeSession {
        type Lock = ();
        async fn acquire_session_lock(&self) -> Option<()> {
            Some(())
        }
        fn read_tokens(&self) -> Result<TokenSet, AppError> {
            Ok(TokenSet {
                access_token: AccessToken::new("fake-access-token".to_owned()),
                refresh_token: Some(RefreshToken::new("fake-refresh-token".to_owned())),
                id_token: None,
                expires_at_ms: self.expires_at_ms,
            })
        }
        fn write_tokens(&self, (): &(), _: &TokenSet, _: i64) -> Result<(), AppError> {
            Ok(())
        }
    }

    #[derive(Debug, Clone)]
    struct FakeTokenEndpoint {
        reply: Result<(), AppError>,
        refreshes: Arc<Mutex<u32>>,
    }

    #[allow(clippy::unused_async_trait_impl, reason = "the fake answers at once")]
    impl TokenEndpoint for FakeTokenEndpoint {
        async fn refresh(&self, _: &RefreshToken, _: i64) -> Result<TokenSet, AppError> {
            *self.refreshes.lock().unwrap() += 1;
            self.reply.clone()?;
            FakeSession {
                expires_at_ms: i64::MAX,
            }
            .read_tokens()
        }
    }

    type FakeWatchdog =
        WatchdogServices<FakeSession, FakeTokenEndpoint, FakeFiles, FakeClock, FakeNotifier>;

    fn watchdog_at(
        clock: FakeClock,
        expires_at_ms: i64,
        reply: Result<(), AppError>,
    ) -> FakeWatchdog {
        WatchdogServices {
            session: FakeSession { expires_at_ms },
            token_endpoint: FakeTokenEndpoint {
                reply,
                refreshes: Arc::new(Mutex::new(0)),
            },
            files: FakeFiles::default(),
            clock,
            notifier: FakeNotifier::default(),
        }
    }

    fn notifications(watchdog: &FakeWatchdog) -> Vec<String> {
        watchdog.notifier.0.lock().unwrap().clone()
    }

    #[tokio::test]
    async fn reminds_of_a_missing_weekday_clock_out_once_a_day_for_three_days() {
        let reminder = "No clock-out was recorded for 2026-12-11 — open Keka and fix that \
                        day's attendance by hand if you haven't already.";
        let note = "Reminded about the missing clock-out for 2026-12-11";
        let punches_on = |day: u32, kinds: &[HistoryKind]| -> Vec<(u32, HistoryKind, &str)> {
            kinds.iter().map(|kind| (day, *kind, "")).collect()
        };
        let friday_left_open = || punches_on(11, &[HistoryKind::In]);
        let noted_on =
            |day: u32| [friday_left_open(), vec![(day, HistoryKind::Info, note)]].concat();
        let cases = [
            (
                "Friday left open, Monday",
                friday_left_open(),
                14,
                Some(reminder),
            ),
            (
                "Friday left open, Tuesday is too late",
                friday_left_open(),
                15,
                None,
            ),
            (
                "Friday clocked out",
                punches_on(11, &[HistoryKind::In, HistoryKind::Out]),
                14,
                None,
            ),
            (
                "Saturday left open",
                punches_on(12, &[HistoryKind::In]),
                14,
                None,
            ),
            (
                "today still open",
                punches_on(14, &[HistoryKind::In]),
                14,
                None,
            ),
            (
                "reminded yesterday, reminds again",
                noted_on(13),
                14,
                Some(reminder),
            ),
            ("1.0.24 already reminded today", noted_on(14), 14, None),
        ];
        for (name, entries, today, expected) in cases {
            let watchdog = watchdog_at(FakeClock::on(today, 6, 0), i64::MAX, Ok(()));
            let planted_notes = entries
                .iter()
                .filter(|(_, _, message)| *message == note)
                .count();
            for (day, kind, message) in entries {
                let at = FakeClock::on(day, 11, 0).now();
                watchdog
                    .files
                    .append_history(&HistoryEntry::at(at, kind, message.to_owned()));
            }
            watchdog.run_check().await;
            watchdog.run_check().await;
            assert_eq!(notifications(&watchdog), Vec::from_iter(expected), "{name}");
            let notes = watchdog
                .files
                .messages()
                .iter()
                .filter(|message| *message == note)
                .count();
            assert_eq!(
                notes,
                planted_notes + usize::from(expected.is_some()),
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn refreshes_ahead_of_expiry_and_asks_to_sign_in_once_a_day_only_when_needed() {
        let cases = [
            ("token still fresh", i64::MAX, Ok(()), 0, None),
            ("token close to expiry is refreshed", 0, Ok(()), 2, None),
            (
                "Keka refuses the refresh",
                0,
                Err(AppError::NeedsSignIn),
                2,
                Some(SIGN_IN_NOTIFICATION),
            ),
            (
                "Keka unreachable",
                0,
                Err(AppError::Unavailable("timed out".to_owned())),
                2,
                None,
            ),
        ];
        for (name, expires_at_ms, reply, expected_refreshes, expected) in cases {
            let watchdog = watchdog_at(FakeClock::monday_at(6, 0), expires_at_ms, reply);
            watchdog.run_check().await;
            watchdog.run_check().await;
            assert_eq!(
                *watchdog.token_endpoint.refreshes.lock().unwrap(),
                expected_refreshes,
                "{name}"
            );
            assert_eq!(notifications(&watchdog), Vec::from_iter(expected), "{name}");
        }
    }
}
