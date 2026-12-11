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
    match &installed {
        Ok(_) => settings.save_work_times(in_text, out_text)?,
        // The writers replace the job files before enabling them can fail, so jobs already
        // enabled would run at times `.env` doesn't hold. One best-effort try puts them back.
        Err(_) => {
            if let Some((saved_in, saved_out)) = settings.read_saved_work_times() {
                let _ = scheduler.install_schedule(saved_in, saved_out);
            }
        }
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
    struct FakeSettings {
        previous: Option<(NaiveTime, NaiveTime)>,
        saved: Mutex<Vec<(String, String)>>,
    }

    impl SettingsRepo for FakeSettings {
        fn save_work_times(&self, in_time: &str, out_time: &str) -> Result<(), AppError> {
            let mut saved = self.saved.lock().unwrap();
            saved.push((in_time.to_owned(), out_time.to_owned()));
            Ok(())
        }

        fn read_saved_work_times(&self) -> Option<(NaiveTime, NaiveTime)> {
            self.previous
        }
    }

    struct FakeScheduler {
        result: Result<InstalledSchedule, AppError>,
        installs: Mutex<Vec<String>>,
    }

    impl Scheduler for FakeScheduler {
        fn install_schedule(
            &self,
            in_time: NaiveTime,
            out_time: NaiveTime,
        ) -> Result<InstalledSchedule, AppError> {
            let times = format!("{}-{}", in_time.format("%H:%M"), out_time.format("%H:%M"));
            self.installs.lock().unwrap().push(times);
            self.result.clone()
        }
        fn install_autostart(&self) -> Result<(), AppError> {
            Ok(())
        }
    }

    #[test]
    fn installs_valid_times_then_saves_them_and_records_the_schedule() {
        let install_failure = AppError::InstallSchedule("crontab refused the jobs".to_owned());
        let previous_times =
            NaiveTime::from_hms_opt(9, 0, 0).zip(NaiveTime::from_hms_opt(18, 0, 0));
        let invalid = |name, in_text| {
            let no_install: &[&str] = &[];
            (
                name,
                in_text,
                None,
                Ok(InstalledSchedule::Cron),
                Err(AppError::InvalidWorkTime),
                None,
                no_install,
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
                None,
                Ok(InstalledSchedule::Cron),
                Ok(InstalledSchedule::Cron),
                Some("Schedule set · in 09:00, out 18:00"),
                &["09:00-18:00"][..],
            ),
            (
                "install fails, times not saved",
                " 9:30 ",
                None,
                Err(install_failure.clone()),
                Err(install_failure.clone()),
                Some("Schedule set · in 9:30, out 18:00"),
                &["09:30-18:00"][..],
            ),
            (
                "install fails, the saved times go back",
                "10:00",
                previous_times,
                Err(install_failure.clone()),
                Err(install_failure),
                Some("Schedule set · in 10:00, out 18:00"),
                &["10:00-18:00", "09:00-18:00"][..],
            ),
        ];
        for (name, in_text, previous, install_result, expected, history_message, installs) in cases
        {
            let settings = FakeSettings {
                previous,
                ..FakeSettings::default()
            };
            let scheduler = FakeScheduler {
                result: install_result,
                installs: Mutex::default(),
            };
            let files = FakeFiles::default();
            let applied = apply_schedule(
                &settings,
                &scheduler,
                &files,
                &FakeClock::monday_at(10, 0),
                in_text,
                "18:00",
            );
            let expected_saved: Vec<(String, String)> = expected
                .is_ok()
                .then(|| (in_text.trim().to_owned(), "18:00".to_owned()))
                .into_iter()
                .collect();
            assert_eq!(applied, expected, "{name}");
            assert_eq!(*settings.saved.lock().unwrap(), expected_saved, "{name}");
            assert_eq!(*scheduler.installs.lock().unwrap(), installs, "{name}");
            assert_eq!(files.messages(), Vec::from_iter(history_message), "{name}");
        }
    }
}
