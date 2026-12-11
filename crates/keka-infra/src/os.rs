pub mod machine_id;
pub mod scheduler;

use std::time::Duration;

use chrono::{DateTime, Local};
use keka_app::ports::{Clock, Notifier};

const NOTIFICATION_TITLE: &str = "Keka Attendance";

#[derive(Debug, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Local> {
        Local::now()
    }

    async fn sleep(&self, duration: Duration) {
        tokio::time::sleep(duration).await;
    }
}

#[derive(Debug, Clone, Copy)]
pub struct DesktopNotifier;

impl Notifier for DesktopNotifier {
    // Best effort, as in 1.0.24: a machine with no notification service still punches.
    fn notify(&self, message: &str) {
        let _ = notify_rust::Notification::new()
            .summary(NOTIFICATION_TITLE)
            .body(message)
            .show();
    }
}
