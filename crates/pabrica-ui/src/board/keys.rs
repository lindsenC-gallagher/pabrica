//! Board actions and their default keys. Bound in the `Board` key context only, so typing in
//! the detail pane's inputs never triggers them.

use gpui::{App, Global, KeyBinding};

gpui::actions!(
    board,
    [
        SelectUp,
        SelectDown,
        SelectLeft,
        SelectRight,
        OpenSelected,
        CloseDetail,
        NewRow,
        NewTask,
        CloseTask,
        ReopenTask,
        StartTask,
        Reassign,
        ToggleHold,
        ToggleYolo,
        SplitRow,
        MoveRowUp,
        MoveRowDown,
        MoveTaskUp,
        MoveTaskDown,
        ToggleClosed,
        ToggleGraveyard,
        CloseRow,
        ShowRowInfo,
        OpenWaitingFor,
        OpenInBrowser,
        OpenInSystemBrowser,
        OpenHere,
        RefreshPr,
        RefreshAll,
        UpdateBranch,
        TryAgain,
        ResumeQueue,
        NextTab,
        PrevTab,
        HandBack,
        FocusReply,
        Allow,
        Deny,
        FilterAssignedToMe,
        FilterBlocked,
        FilterHasPr,
        FilterDraftPr,
        FilterHasSession,
        FilterReviewing,
        FilterClaudeAnswered,
        ClearFilters,
        OpenShell,
        FocusFilter,
        LeaveFilter,
    ]
);

pub const CONTEXT: &str = "Board";
/// The board's text filter box.
pub const FILTER_CONTEXT: &str = "BoardFilter";

struct Bound;
impl Global for Bound {}

/// Binds the board keys once per app. Safe to call more than once.
pub fn bind(cx: &mut App) {
    if cx.has_global::<Bound>() {
        return;
    }
    cx.set_global(Bound);
    let b = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("up", SelectUp, b),
        KeyBinding::new("k", SelectUp, b),
        KeyBinding::new("down", SelectDown, b),
        KeyBinding::new("j", SelectDown, b),
        KeyBinding::new("left", SelectLeft, b),
        KeyBinding::new("h", SelectLeft, b),
        KeyBinding::new("right", SelectRight, b),
        KeyBinding::new("l", SelectRight, b),
        KeyBinding::new("enter", OpenSelected, b),
        KeyBinding::new("escape", CloseDetail, b),
        KeyBinding::new("ctrl-d", crate::keymap::HalfPageDown, b),
        KeyBinding::new("ctrl-u", crate::keymap::HalfPageUp, b),
        KeyBinding::new("n", NewRow, b),
        KeyBinding::new("t", NewTask, b),
        KeyBinding::new("c", CloseTask, b),
        KeyBinding::new("shift-c", ReopenTask, b),
        KeyBinding::new("s", StartTask, b),
        KeyBinding::new("a", Reassign, b),
        KeyBinding::new("shift-h", ToggleHold, b),
        // No plain letter: it lets agents act without asking.
        KeyBinding::new("ctrl-alt-y", ToggleYolo, b),
        KeyBinding::new("shift-s", SplitRow, b),
        KeyBinding::new("alt-up", MoveRowUp, b),
        KeyBinding::new("alt-k", MoveRowUp, b),
        KeyBinding::new("alt-down", MoveRowDown, b),
        KeyBinding::new("alt-j", MoveRowDown, b),
        KeyBinding::new("alt-shift-up", MoveTaskUp, b),
        KeyBinding::new("alt-shift-down", MoveTaskDown, b),
        KeyBinding::new("alt-shift-k", MoveTaskUp, b),
        KeyBinding::new("alt-shift-j", MoveTaskDown, b),
        KeyBinding::new("x", ToggleClosed, b),
        KeyBinding::new("g", ToggleGraveyard, b),
        KeyBinding::new("d d", CloseRow, b),
        KeyBinding::new("shift-k", ShowRowInfo, b),
        KeyBinding::new("shift-i", ShowRowInfo, b),
        KeyBinding::new("w", OpenWaitingFor, b),
        KeyBinding::new("/", FocusFilter, b),
        KeyBinding::new("o", OpenInBrowser, b),
        KeyBinding::new("ctrl-o", OpenInSystemBrowser, b),
        KeyBinding::new("shift-o", OpenHere, b),
        KeyBinding::new("r", RefreshPr, b),
        KeyBinding::new("f5", RefreshAll, b),
        KeyBinding::new("u", UpdateBranch, b),
        KeyBinding::new("e", TryAgain, b),
        KeyBinding::new("alt-e", ResumeQueue, b),
        KeyBinding::new("]", NextTab, b),
        KeyBinding::new("[", PrevTab, b),
        KeyBinding::new("ctrl-shift-h", HandBack, b),
        KeyBinding::new("shift-r", FocusReply, b),
        KeyBinding::new("y", Allow, b),
        KeyBinding::new("shift-n", Deny, b),
        KeyBinding::new("1", FilterAssignedToMe, b),
        KeyBinding::new("2", FilterBlocked, b),
        KeyBinding::new("3", FilterHasPr, b),
        KeyBinding::new("4", FilterDraftPr, b),
        KeyBinding::new("5", FilterHasSession, b),
        KeyBinding::new("6", FilterReviewing, b),
        KeyBinding::new("7", FilterClaudeAnswered, b),
        KeyBinding::new("0", ClearFilters, b),
        KeyBinding::new("ctrl-t", OpenShell, b),
        KeyBinding::new("escape", LeaveFilter, Some(FILTER_CONTEXT)),
    ]);
}
