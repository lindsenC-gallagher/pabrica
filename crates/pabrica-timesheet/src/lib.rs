//! pabrica-timesheet: the rules behind the Timesheet page, ported from the user's
//! timesheet-generator app. Calendar events are matched to OnePlan tasks by rules, then each
//! weekday is filled to 8 hours. No UI and no I/O here; see `docs/specs/timesheet.md`.

mod calc;
mod config;
mod input;
mod matching;
pub mod oneplan;
pub mod outlook;
mod patch;
pub mod script;
mod week;

pub use calc::*;
pub use config::*;
pub use input::*;
pub use matching::*;
pub use patch::patch_config;
pub use week::*;

/// Dates and times, for the page.
pub use jiff;

/// What can go wrong reading a config or a week of events. The text is shown to the user as is.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TimesheetError {
    #[error("{0}")]
    Config(String),
    #[error("{0}")]
    Input(String),
}
