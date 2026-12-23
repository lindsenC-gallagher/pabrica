//! Pages, navigation targets and the screen context the chat sends to Claude.

use serde::{Deserialize, Serialize};

use crate::board::BoardFilter;
use crate::ids::*;
use crate::proposal::Proposal;
use crate::refs::EntityRef;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Page {
    Board,
    Todo,
    History,
    Devops,
    Settings,
    /// The REST page: send requests from `.http` collections.
    Rest,
    /// The Logs page: local log files and CloudWatch log groups.
    Logs,
    /// The Timesheet page: the week's calendar matched to OnePlan tasks.
    Timesheet,
    /// The PRs page: GitHub's own PR inbox in a web view, with the extension's colours.
    Prs,
}

impl Page {
    pub const ALL: [Page; 9] = [
        Page::Board,
        Page::Prs,
        Page::Todo,
        Page::Devops,
        Page::Logs,
        Page::Rest,
        Page::Timesheet,
        Page::History,
        Page::Settings,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Page::Board => "Board",
            Page::Todo => "Todo",
            Page::History => "History",
            Page::Devops => "DevOps",
            Page::Settings => "Settings",
            Page::Rest => "REST",
            Page::Logs => "Logs",
            Page::Timesheet => "Timesheet",
            Page::Prs => "PRs",
        }
    }
}

/// Where the GUI can go: a page, a settings section, or an entity's detail.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", content = "target", rename_all = "snake_case")]
pub enum Route {
    Board,
    Todo,
    History,
    /// The DevOps page, at one view; `None` reopens the last one.
    Devops(#[serde(default)] Option<crate::devops::DevopsView>),
    Rest,
    Logs,
    Timesheet,
    Prs,
    Settings(Option<String>),
    Entity(EntityRef),
}

/// What is on screen, so "Ask Claude" knows what you mean. Never holds secrets.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScreenContext {
    pub page: Page,
    /// The open detail pane, if any.
    #[serde(default)]
    pub focus: Option<EntityRef>,
    #[serde(default)]
    pub selection: Vec<EntityRef>,
    #[serde(default)]
    pub board_filter: Option<BoardFilter>,
    /// Short text of what is visible, capped at [`ScreenContext::SUMMARY_CAP`] characters.
    #[serde(default)]
    pub summary: String,
    /// The focused item's snapshot: row and tasks, PR detail, todo...
    #[serde(default)]
    pub detail: Option<serde_json::Value>,
    /// The focused item as people say it, e.g. "R28 · Fix login"; the chip shows it.
    #[serde(default)]
    pub focus_label: Option<String>,
    /// The tab in front of `page`, e.g. "Web tab: https://example.com" or "Files tab: R3 Fix login".
    /// `None` when the page itself shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<String>,
    /// I took the chip off: Claude does not see any of this. It only decides where a card may post.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// Files and boxes with text that closing the window would lose; names only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unsaved: Vec<String>,
    /// Full paths of the files among them, so that their folder is not removed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unsaved_files: Vec<std::path::PathBuf>,
}

impl ScreenContext {
    pub const SUMMARY_CAP: usize = 4000;

    pub fn page_only(page: Page) -> Self {
        Self {
            page,
            focus: None,
            selection: Vec::new(),
            board_filter: None,
            summary: page.label().into(),
            detail: None,
            focus_label: None,
            tab: None,
            hidden: false,
            unsaved: Vec::new(),
            unsaved_files: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Chat {
    pub id: ChatId,
    pub title: String,
    pub session: SessionId,
    #[serde(default)]
    pub allow_writes: bool,
    pub updated_at: Timestamp,
    /// The PR or work item this chat is about; `None` for a board-wide chat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<EntityRef>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRole {
    User,
    Assistant,
    /// A note from pabrica itself, such as a switch to a fresh session.
    Notice,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolCallView {
    pub call_id: String,
    /// The API method, e.g. `board.get`.
    pub method: String,
    pub params: serde_json::Value,
    pub state: ToolCallState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallState {
    Running,
    AwaitingConfirm,
    Done,
    Denied,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: MessageId,
    pub chat: ChatId,
    pub role: ChatRole,
    pub text_md: String,
    #[serde(default)]
    pub tool_calls: Vec<ToolCallView>,
    #[serde(default)]
    pub context_label: Option<String>,
    pub at: Timestamp,
    /// What the answer proposes to post, as approve cards.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proposals: Vec<Proposal>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatDetail {
    pub chat: Chat,
    pub messages: Vec<ChatMessage>,
}

/// A streamed piece of a chat answer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatDeltaKind {
    Text {
        message: MessageId,
        text: String,
    },
    ToolCall(ToolCallView),
    Done {
        message: MessageId,
    },
    Error {
        message: String,
    },
    /// pabrica added a notice to the chat.
    Notice(ChatMessage),
    /// A card changed: I approved, rejected, or posting failed.
    Proposal {
        message: MessageId,
        proposal: Proposal,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devops::DevopsView;

    #[test]
    fn a_devops_route_takes_a_view_and_reads_without_one() {
        let r: Route = serde_json::from_str(r#"{"type":"devops"}"#).unwrap();
        assert_eq!(r, Route::Devops(None));
        let r: Route = serde_json::from_str(r#"{"type":"devops","target":"aws"}"#).unwrap();
        assert_eq!(r, Route::Devops(Some(DevopsView::Aws)));
        let back = serde_json::to_value(Route::Devops(Some(DevopsView::Pagerduty))).unwrap();
        assert_eq!(back["target"], "pagerduty");
    }
}
