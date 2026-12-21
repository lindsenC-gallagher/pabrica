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
        SplitRow,
        MoveRowUp,
        MoveRowDown,
        MoveTaskUp,
        MoveTaskDown,
        ToggleClosed,
        ToggleGraveyard,
        CloseRow,
        ShowRowInfo,
        OpenInBrowser,
        OpenHere,
        RefreshPr,
        RefreshAll,
        UpdateBranch,
        NextTab,
        PrevTab,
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
        CancelForm,
        FocusFilter,
        LeaveFilter,
    ]
);

pub const CONTEXT: &str = "Board";
pub const FORM_CONTEXT: &str = "BoardForm";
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
        KeyBinding::new("n", NewRow, b),
        KeyBinding::new("t", NewTask, b),
        KeyBinding::new("c", CloseTask, b),
        KeyBinding::new("shift-c", ReopenTask, b),
        KeyBinding::new("s", StartTask, b),
        KeyBinding::new("a", Reassign, b),
        KeyBinding::new("shift-h", ToggleHold, b),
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
        // Vim style keeps Shift+K for pane movement, so row info has a key of its own too.
        KeyBinding::new("shift-i", ShowRowInfo, b),
        KeyBinding::new("/", FocusFilter, b),
        KeyBinding::new("o", OpenInBrowser, b),
        KeyBinding::new("shift-o", OpenHere, b),
        KeyBinding::new("r", RefreshPr, b),
        KeyBinding::new("f5", RefreshAll, b),
        KeyBinding::new("u", UpdateBranch, b),
        KeyBinding::new("]", NextTab, b),
        KeyBinding::new("[", PrevTab, b),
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
        KeyBinding::new("escape", CancelForm, Some(FORM_CONTEXT)),
        KeyBinding::new("escape", LeaveFilter, Some(FILTER_CONTEXT)),
    ]);
}
