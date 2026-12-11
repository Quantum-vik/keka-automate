use keka_domain::attendance::TodayState;
use keka_domain::punch::PunchAction;
use keka_domain::time_off::TimeOff;
use tokio::sync::mpsc::UnboundedSender;

pub type CommandSender = UnboundedSender<Command>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Reload,
    Refresh,
    InstallBrowser,
    ActivateLicense(String),
    SaveTenantUrl(String),
    SignIn,
    ApplySchedule { in_time: String, out_time: String },
    AddTimeOff(TimeOff),
    RemoveTimeOff(String),
    Pause,
    Resume,
    Punch(PunchAction),
    ExportCsv,
    DismissFailure(i64),
}

impl Command {
    // These wait on a browser download, a person signing in, or Keka: other commands don't queue
    // behind them.
    #[must_use]
    pub fn runs_long(&self) -> bool {
        matches!(self, Self::Refresh | Self::InstallBrowser | Self::SignIn)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Done,
    Notice(String),
    Failed(String),
    ReadToday(TodayState),
    NeedsSignIn,
    SignedIn,
}
