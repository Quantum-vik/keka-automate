use chrono::NaiveTime;
use keka_domain::history::{HistoryEntry, HistoryKind};

use crate::AppError;
use crate::ports::{Clock, InstalledSchedule, PunchFiles, Scheduler, SettingsRepo};

// `.env` keeps the times the jobs really run at; the history line is written even when the install
// fails, as 1.0.24 does.
pub fn apply_schedule(
    settings: &impl SettingsRepo,
    scheduler: &impl Scheduler,
    files: &impl PunchFiles,
    clock: &impl Clock,
    in_text: &str,
    out_text: &str,
) -> Result<InstalledSchedule, AppError> {
    let (in_text, out_text) = (in_text.trim(), out_text.trim());
    let (Some(in_time), Some(out_time)) = (parse_work_time(in_text), parse_work_time(out_text))
    else {
        return Err(AppError::InvalidWorkTime);
    };
    let installed = scheduler.install_schedule(in_time, out_time);
    if installed.is_ok() {
        settings.save_work_times(in_text, out_text)?;
    }
    files.append_history(&HistoryEntry::at(
        clock.now(),
        HistoryKind::Info,
        format!("Schedule set · in {in_text}, out {out_text}"),
    ));
    installed
}

// 1.0.24 accepts `([01]?[0-9]|2[0-3]):[0-5][0-9]` in ASCII digits only.
fn parse_work_time(text: &str) -> Option<NaiveTime> {
    let (hours, minutes) = text.split_once(':')?;
    let is_ascii_number =
        |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    if hours.len() > 2 || minutes.len() != 2 || !is_ascii_number(hours) || !is_ascii_number(minutes)
    {
        return None;
    }
    NaiveTime::from_hms_opt(hours.parse().ok()?, minutes.parse().ok()?, 0)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::test_fakes::{FakeClock, FakeFiles};

    #[derive(Default)]
    struct FakeSettings(Mutex<Vec<(String, String)>>);

    impl SettingsRepo for FakeSettings {
        fn save_work_times(&self, in_time: &str, out_time: &str) -> Result<(), AppError> {
            let mut saved = self.0.lock().unwrap();
            saved.push((in_time.to_owned(), out_time.to_owned()));
            Ok(())
        }
    }

    struct FakeScheduler(Result<InstalledSchedule, AppError>);

    impl Scheduler for FakeScheduler {
        fn install_schedule(
            &self,
            _: NaiveTime,
            _: NaiveTime,
        ) -> Result<InstalledSchedule, AppError> {
            self.0.clone()
        }
        fn install_autostart(&self) -> Result<(), AppError> {
            Ok(())
        }
    }

    #[test]
    fn installs_valid_times_then_saves_them_and_records_the_schedule() {
        let install_failure = AppError::InstallSchedule("crontab refused the jobs".to_owned());
        let invalid = |name, in_text| {
            (
                name,
                in_text,
                "18:00",
                Ok(InstalledSchedule::Cron),
                Err(AppError::InvalidWorkTime),
                None,
            )
        };
        let cases = [
            invalid("hour past 23", "24:00"),
            invalid("one-digit minutes", "9:5"),
            invalid("three-digit hour", "009:00"),
            invalid("non-ASCII digits", "٠٩:٠٠"),
            (
                "installed",
                "09:00",
                "18:00",
                Ok(InstalledSchedule::Cron),
                Ok(InstalledSchedule::Cron),
                Some("Schedule set · in 09:00, out 18:00"),
            ),
            (
                "install fails, times not saved",
                " 9:30 ",
                "18:00",
                Err(install_failure.clone()),
                Err(install_failure),
                Some("Schedule set · in 9:30, out 18:00"),
            ),
        ];
        for (name, in_text, out_text, install_result, expected, history_message) in cases {
            let settings = FakeSettings::default();
            let files = FakeFiles::default();
            let applied = apply_schedule(
                &settings,
                &FakeScheduler(install_result),
                &files,
                &FakeClock::monday_at(10, 0),
                in_text,
                out_text,
            );
            let expected_saved: Vec<(String, String)> = expected
                .is_ok()
                .then(|| (in_text.trim().to_owned(), out_text.to_owned()))
                .into_iter()
                .collect();
            assert_eq!(applied, expected, "{name}");
            let saved = settings.0.lock().unwrap().clone();
            assert_eq!(saved, expected_saved, "{name}");
            assert_eq!(files.messages(), Vec::from_iter(history_message), "{name}");
        }
    }
}
