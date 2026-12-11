use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, Local, TimeZone as _};
use keka_domain::history::HistoryEntry;
use keka_domain::punch::{PunchGates, WorkSchedule};

use crate::ports::{Clock, Notifier, PunchFiles};

pub struct FakeClock(DateTime<Local>);

impl FakeClock {
    pub fn monday_at(hour: u32, minute: u32) -> Self {
        Self::on(14, hour, minute)
    }

    // A day of December 2026; the 14th is a Monday.
    pub fn on(day: u32, hour: u32, minute: u32) -> Self {
        Self(
            Local
                .with_ymd_and_hms(2026, 12, day, hour, minute, 0)
                .unwrap(),
        )
    }
}

#[allow(clippy::unused_async_trait_impl, reason = "the fake answers at once")]
impl Clock for FakeClock {
    fn now(&self) -> DateTime<Local> {
        self.0
    }
    async fn sleep(&self, _: Duration) {}
}

#[derive(Default)]
pub struct FakeFiles(pub Mutex<Vec<HistoryEntry>>);

impl FakeFiles {
    pub fn messages(&self) -> Vec<String> {
        let history = self.0.lock().unwrap();
        history.iter().map(|entry| entry.message.clone()).collect()
    }
}

impl PunchFiles for FakeFiles {
    fn read_punch_gates(&self) -> PunchGates {
        PunchGates {
            schedule: WorkSchedule::from_settings(None, None),
            is_paused: false,
            time_off: Vec::new(),
        }
    }
    fn append_history(&self, entry: &HistoryEntry) {
        self.0.lock().unwrap().push(entry.clone());
    }
    fn read_history(&self, max_entries: usize) -> Vec<HistoryEntry> {
        let history = self.0.lock().unwrap();
        history[history.len().saturating_sub(max_entries)..].to_vec()
    }
}

#[derive(Default)]
pub struct FakeNotifier(pub Mutex<Vec<String>>);

impl Notifier for FakeNotifier {
    fn notify(&self, message: &str) {
        self.0.lock().unwrap().push(message.to_owned());
    }
}
