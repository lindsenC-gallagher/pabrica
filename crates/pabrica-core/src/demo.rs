//! Demo controls (U6): commands that only the `--demo` profile's window may send.

use serde::{Deserialize, Serialize};

use crate::ids::*;
use crate::integration::EventKind;

/// Params of `demo`. The engine refuses every one outside the demo profile.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum DemoCommand {
    /// An integration event on the row's PR (or work item), placed exactly like a poll result.
    Event {
        row: RowId,
        kind: EventKind,
    },
    /// New task sessions run a scripted agent (`true`) or the real `claude` (`false`).
    Agents {
        simulated: bool,
    },
    /// Makes the simulated agent working on `task` do something now.
    Agent {
        task: TaskId,
        act: DemoAct,
    },
    /// Each simulated session completes `secs` after it starts; `None` turns auto-play off.
    AutoPlay {
        #[serde(default)]
        secs: Option<u32>,
    },
    /// Runs one scheduling step now.
    Tick,
    /// Moves the engine clock to the next reminder or snooze, so it fires now.
    FireDue,
    Status,
    /// A Claude rate-limit report, as if a session had sent it.
    Limits {
        limits: crate::limits::ClaudeLimits,
    },
    /// A PagerDuty incident, placed exactly like a poll result.
    Incident {
        incident: Box<crate::incident::Incident>,
    },
}

/// What a simulated agent does when told to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DemoAct {
    /// Reports done through the API, like a real agent's `task.complete`.
    Complete { summary: String },
    /// Uses the ask-the-user tool: the task turns red.
    Ask { question: String },
    /// Asks permission to run a tool.
    Permission { tool: String },
    /// Context use jumps near the limit and the turn ends.
    ContextFull,
    /// The process exits with code 1.
    Crash,
}

/// The `demo` `status` answer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DemoStatus {
    pub simulated: bool,
    pub autoplay_secs: Option<u32>,
    /// How far the demo clock runs ahead of real time.
    pub clock_offset_secs: i64,
    pub paused: bool,
    pub max_parallel_agents: u32,
    /// Agents at work now, to watch them move from task to task.
    pub running: Vec<DemoRunning>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DemoRunning {
    pub agent: String,
    pub task: TaskId,
    pub task_title: String,
    pub row_title: String,
    pub simulated: bool,
}
