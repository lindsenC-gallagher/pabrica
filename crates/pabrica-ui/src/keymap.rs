//! Actions and the one table of default shortcuts. Owned by stream S10.
//!
//! Every binding lives in [`SHORTCUTS`], so the key-hint overlay, the sidebar hints and the
//! palette's command list all read the same table. [`apply`] puts `config.keymap` overrides,
//! keyed by action name such as `pabrica::ShowBoard`, on top.

use std::collections::BTreeMap;
use std::rc::Rc;

pub use pabrica_config::KeymapStyle;

use gpui::{
    Action, App, Global, KeyBinding, KeyBindingContextPredicate, KeyBindingMetaIndex, Keystroke,
    OperatingSystem, Unbind,
};

gpui::actions!(
    pabrica,
    [
        ShowBoard,
        ShowTodo,
        ShowHistory,
        ShowDevops,
        ShowRest,
        ShowLogs,
        ShowTimesheet,
        ShowPrs,
        ShowSettings,
        OpenPalette,
        SearchKeys,
        CloseSidePanel,
        ToggleKeyHints,
        ToggleSidebar,
        TogglePinDetail,
        TogglePinFeed,
        ToggleModalDetail,
        FocusSidebar,
        AskClaude,
        TogglePrPane,
        ToggleWebKeys,
        NewChat,
        GoBack,
        GoForward,
        OpenFeed,
        OpenMentions,
        OpenWaiting,
        OpenPrFeed,
        OpenOtherFeed,
        ToggleQueue,
        Dismiss,
        Quit,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        EditorZoomIn,
        EditorZoomOut,
        EditorZoomReset,
        OpenRecent1,
        OpenRecent2,
        OpenRecent3,
        OpenRecent4,
        OpenRecent5,
        OpenRecent6,
        OpenRecent7,
        OpenRecent8,
        OpenRecent9,
        FocusPaneLeft,
        FocusPaneRight,
        FocusPaneNext,
        FocusPanePrev,
        Leader,
        NextAppTab,
        PrevAppTab,
        MoveAppTabLeft,
        MoveAppTabRight,
        CloseAppTab,
        WebPageDown,
        WebPageUp,
        WebHalfDown,
        WebHalfUp,
        ReloadPage,
        OpenPageInBrowser,
        FocusWebPage,
        ReleaseKeys,
        WidenPanel,
        NarrowPanel,
        FoldPinned,
        FoldRecent,
        FoldAgents,
        TallerAgents,
        ShorterAgents,
        FitAgents,
        UndoDelete,
        ShowUnsaved,
        HideNotice,
        PressNotice,
        SnoozeNotice,
        RestoreBackup,
        ToggleTokenMenu,
        PageHome,
    ]
);

/// The action that opens recent item `j` (0-based); the first nine have one.
pub fn open_recent(j: usize) -> Option<Box<dyn Action>> {
    let all: [fn() -> Box<dyn Action>; 9] = [
        || Box::new(OpenRecent1),
        || Box::new(OpenRecent2),
        || Box::new(OpenRecent3),
        || Box::new(OpenRecent4),
        || Box::new(OpenRecent5),
        || Box::new(OpenRecent6),
        || Box::new(OpenRecent7),
        || Box::new(OpenRecent8),
        || Box::new(OpenRecent9),
    ];
    all.get(j).map(|f| f())
}

/// Which recent item `a` opens, if it is an `OpenRecentN`.
pub fn recent_index(a: &dyn Action) -> Option<usize> {
    (0..9).find(|j| open_recent(*j).is_some_and(|r| a.partial_eq(r.as_ref())))
}

gpui::actions!(
    list,
    [
        SelectPrev,
        SelectNext,
        OpenSelected,
        TogglePin,
        DismissSelected,
        SnoozeSelected,
        NextTab,
        PrevTab,
        MarkAllRead,
        MarkRead,
        FocusFilter,
        SelectFirst,
        SelectLast,
        HalfPageDown,
        HalfPageUp,
        NextKind,
        PrevKind,
        LeaveFilter,
        MoveUp,
        MoveDown
    ]
);

/// A list jump: `g g`, `G`, Ctrl+D and Ctrl+U.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Jump {
    First,
    Last,
    HalfDown,
    HalfUp,
}

/// Items a half-page jump moves in a list, whose rows are not measured.
pub const HALF_PAGE: usize = 10;

impl Jump {
    /// The cursor after the jump, in a list of `len` items.
    pub fn from(self, cursor: usize, len: usize) -> usize {
        let last = len.saturating_sub(1);
        match self {
            Jump::First => 0,
            Jump::Last => last,
            Jump::HalfDown => (cursor + HALF_PAGE).min(last),
            Jump::HalfUp => cursor.saturating_sub(HALF_PAGE),
        }
    }

    /// The same jump as a signed step, for lists that only step (the palette).
    pub fn delta(self) -> isize {
        match self {
            Jump::First => isize::MIN / 2,
            Jump::Last => isize::MAX / 2,
            Jump::HalfDown => HALF_PAGE as isize,
            Jump::HalfUp => -(HALF_PAGE as isize),
        }
    }
}

/// The list-jump keys for key context `context`.
pub fn jump_bindings(context: &'static str) -> Vec<KeyBinding> {
    let c = Some(context);
    vec![
        KeyBinding::new("g g", SelectFirst, c),
        KeyBinding::new("shift-g", SelectLast, c),
        KeyBinding::new("ctrl-d", HalfPageDown, c),
        KeyBinding::new("ctrl-u", HalfPageUp, c),
    ]
}

/// `d` and `u`, as Ctrl+D and Ctrl+U, for a list that has no other use for them.
pub fn half_bindings(context: &'static str) -> Vec<KeyBinding> {
    let c = Some(context);
    vec![
        KeyBinding::new("d", HalfPageDown, c),
        KeyBinding::new("u", HalfPageUp, c),
    ]
}

/// Runs `go` for each list jump action on `el`.
pub fn on_jumps<V: 'static, E: gpui::InteractiveElement>(
    el: E,
    cx: &mut gpui::Context<V>,
    go: fn(&mut V, Jump, &mut gpui::Window, &mut gpui::Context<V>),
) -> E {
    crate::item_menu::on_key(el, cx)
        .on_action(cx.listener(move |v, _: &SelectFirst, w, cx| go(v, Jump::First, w, cx)))
        .on_action(cx.listener(move |v, _: &SelectLast, w, cx| go(v, Jump::Last, w, cx)))
        .on_action(cx.listener(move |v, _: &HalfPageDown, w, cx| go(v, Jump::HalfDown, w, cx)))
        .on_action(cx.listener(move |v, _: &HalfPageUp, w, cx| go(v, Jump::HalfUp, w, cx)))
}

/// The detail pane's own keys, named apart from the board's so each can be remapped.
pub mod detail {
    gpui::actions!(
        detail,
        [
            OpenInBrowser,
            OpenInSystemBrowser,
            OpenHere,
            Refresh,
            NextTab,
            PrevTab,
            OpenShell,
            Allow,
            Deny,
            FocusReply,
            CloseTask,
            StartTask,
            TryAgain,
            StartOver,
            Close,
            LeaveInput,
            Edit,
            Files,
            Links,
            OpenFolds,
            CloseFolds,
            Approve,
            SendBack,
            Merge,
            Reopen,
            NextThread,
            PrevThread,
            ReplyThread,
            HandBack,
            CloseRow,
            Assign,
            TakeOver,
            NotYet,
            WaitsOn,
            DropText,
            AcceptDecision,
            CheckDescription,
            CheckWorkItem,
            Summarise,
            Review,
            SummaryPage,
            ResolvedThreads,
            Translations,
            DraftComment,
            PickFinding,
            DraftReply,
            DropNote,
            ToggleYolo
        ]
    );
}

/// Key context of the app shell.
pub const WORKSPACE: &str = "Workspace";
/// Key context of the sidebar when it has focus.
pub const SIDEBAR: &str = "Sidebar";
/// Key context of the notification feed.
pub const FEED: &str = "Feed";
/// The notifications while their filter box does not have the keys.
pub const FEED_LIST: &str = "Feed && !Input";
/// The detail pane with focus on the pane itself, not a text box, terminal or the Files viewer.
pub const DETAIL: &str = "Detail && !Input && !Terminal && !FilesView";
/// The detail pane while `v` or `V` selects.
const DETAIL_VISUAL: &str = "Detail && Visual && !Input";

/// One default shortcut.
pub struct Shortcut {
    /// GPUI keystroke syntax, e.g. `ctrl-shift-n`.
    pub keys: &'static str,
    /// GPUI key context predicate; `None` means anywhere.
    pub context: Option<&'static str>,
    pub action: fn() -> Box<dyn Action>,
    pub group: &'static str,
    pub help: &'static str,
    /// Listed in the palette as a command.
    pub command: bool,
}

const fn s(
    keys: &'static str,
    context: Option<&'static str>,
    action: fn() -> Box<dyn Action>,
    group: &'static str,
    help: &'static str,
    command: bool,
) -> Shortcut {
    Shortcut {
        keys,
        context,
        action,
        group,
        help,
        command,
    }
}

pub const PAGES: &str = "Pages";
pub const NAV: &str = "Navigation";
pub const TOOLS: &str = "Tools";
pub const SIDEBAR_GROUP: &str = "Sidebar";
pub const FEED_GROUP: &str = "Notifications";
pub const DETAIL_GROUP: &str = "Detail pane";

/// The default shortcuts, in the order the key-hint overlay lists them.
pub static SHORTCUTS: &[Shortcut] = &[
    s(
        "alt-b",
        // The terminal keeps Alt+letter for the shell (Alt+B is word back).
        Some("!Terminal"),
        || Box::new(ShowBoard),
        PAGES,
        "Go to Board",
        true,
    ),
    s(
        "alt-t",
        // The terminal keeps Alt+letter for the shell (Alt+B is word back).
        Some("!Terminal"),
        || Box::new(ShowTodo),
        PAGES,
        "Go to Todo",
        true,
    ),
    s(
        "alt-h",
        // The terminal keeps Alt+letter for the shell (Alt+B is word back).
        Some("!Terminal"),
        || Box::new(ShowHistory),
        PAGES,
        "Go to History",
        true,
    ),
    s(
        "alt-d",
        // The terminal keeps Alt+letter for the shell.
        Some("!Terminal"),
        || Box::new(ShowDevops),
        PAGES,
        "Go to DevOps",
        true,
    ),
    s(
        "alt-p",
        // P for Postman: Alt+R is the DevOps page's region key.
        Some("!Terminal"),
        || Box::new(ShowRest),
        PAGES,
        "Go to REST",
        true,
    ),
    s(
        "alt-l",
        Some("!Terminal"),
        || Box::new(ShowLogs),
        PAGES,
        "Go to Logs",
        true,
    ),
    s(
        "alt-w",
        // W for week.
        Some("!Terminal"),
        || Box::new(ShowTimesheet),
        PAGES,
        "Go to Timesheet",
        true,
    ),
    s(
        "alt-g",
        // G for GitHub: Alt+P is the REST page.
        Some("!Terminal"),
        || Box::new(ShowPrs),
        PAGES,
        "Go to PRs",
        true,
    ),
    s(
        "alt-s",
        // The terminal keeps Alt+letter for the shell (Alt+B is word back).
        Some("!Terminal"),
        || Box::new(ShowSettings),
        PAGES,
        "Go to Settings",
        true,
    ),
    s("alt-left", None, || Box::new(GoBack), NAV, "Back", true),
    s(
        "alt-right",
        None,
        || Box::new(GoForward),
        NAV,
        "Forward (in a web tab, the page's forward)",
        true,
    ),
    s(
        "ctrl-0",
        None,
        || Box::new(FocusSidebar),
        NAV,
        "Focus the sidebar",
        true,
    ),
    s(
        "alt-1",
        None,
        || Box::new(OpenRecent1),
        NAV,
        "Open recent item 1",
        false,
    ),
    s(
        "alt-2",
        None,
        || Box::new(OpenRecent2),
        NAV,
        "Open recent item 2",
        false,
    ),
    s(
        "alt-3",
        None,
        || Box::new(OpenRecent3),
        NAV,
        "Open recent item 3",
        false,
    ),
    s(
        "alt-4",
        None,
        || Box::new(OpenRecent4),
        NAV,
        "Open recent item 4",
        false,
    ),
    s(
        "alt-5",
        None,
        || Box::new(OpenRecent5),
        NAV,
        "Open recent item 5",
        false,
    ),
    s(
        "alt-6",
        None,
        || Box::new(OpenRecent6),
        NAV,
        "Open recent item 6",
        false,
    ),
    s(
        "alt-7",
        None,
        || Box::new(OpenRecent7),
        NAV,
        "Open recent item 7",
        false,
    ),
    s(
        "alt-8",
        None,
        || Box::new(OpenRecent8),
        NAV,
        "Open recent item 8",
        false,
    ),
    s(
        "alt-9",
        None,
        || Box::new(OpenRecent9),
        NAV,
        "Open recent item 9",
        false,
    ),
    s(
        "ctrl-b",
        None,
        || Box::new(ToggleSidebar),
        NAV,
        "Collapse or expand the sidebar",
        true,
    ),
    s(
        "ctrl-shift-d",
        None,
        || Box::new(TogglePinDetail),
        NAV,
        "Pin or float the side panel",
        true,
    ),
    s(
        "ctrl-shift-w",
        Some("!Terminal"),
        || Box::new(CloseSidePanel),
        NAV,
        "Close the side panel",
        true,
    ),
    s(
        "ctrl-shift-m",
        None,
        || Box::new(ToggleModalDetail),
        NAV,
        "Big view for the detail pane, chat and notifications, or back",
        true,
    ),
    s(
        "shift-p",
        Some(NOT_TYPING),
        || Box::new(ToggleModalDetail),
        NAV,
        "Big view or back, without the leader",
        false,
    ),
    s(
        "ctrl-k",
        None,
        || Box::new(OpenPalette),
        TOOLS,
        "Search and commands",
        false,
    ),
    s(
        "ctrl-/",
        Some("!Terminal"),
        || Box::new(SearchKeys),
        TOOLS,
        "Find a key by what it does",
        true,
    ),
    s(
        "ctrl-j",
        None,
        || Box::new(AskClaude),
        TOOLS,
        "Ask Claude",
        true,
    ),
    s(
        "ctrl-alt-r",
        None,
        || Box::new(TogglePrPane),
        TOOLS,
        "On a PR's web tab: the PR pane beside it, or into it, or close it",
        true,
    ),
    s(
        "ctrl-alt-k",
        None,
        || Box::new(ToggleWebKeys),
        TOOLS,
        "On a web tab: the menu with the vim keys of this site",
        true,
    ),
    s(
        "ctrl-tab",
        None,
        || Box::new(NextAppTab),
        NAV,
        "Next tab",
        true,
    ),
    s(
        "ctrl-shift-tab",
        None,
        || Box::new(PrevAppTab),
        NAV,
        "Previous tab",
        true,
    ),
    s(
        "ctrl-alt-pageup",
        None,
        || Box::new(MoveAppTabLeft),
        NAV,
        "Move the tab left",
        false,
    ),
    s(
        "ctrl-alt-pagedown",
        None,
        || Box::new(MoveAppTabRight),
        NAV,
        "Move the tab right",
        false,
    ),
    s(
        "f5",
        None,
        || Box::new(ReloadPage),
        NAV,
        "Reload the web tab",
        true,
    ),
    s(
        "ctrl-o",
        Some("!Terminal"),
        || Box::new(OpenPageInBrowser),
        NAV,
        "Open the web tab in your browser",
        true,
    ),
    s(
        "alt-i",
        Some("!Terminal"),
        || Box::new(FocusWebPage),
        NAV,
        "Web tab: put the keys in the page",
        true,
    ),
    s(
        "ctrl-\\ ctrl-n",
        // Only shown: the terminal and the web page read it themselves, before any binding.
        Some("Terminal"),
        || Box::new(ReleaseKeys),
        NAV,
        "Terminal or web page: give the keys back to the app (Windows keeps Ctrl+Shift+Esc)",
        false,
    ),
    s(
        "ctrl-w",
        // The terminal keeps Ctrl+W: delete the word before the cursor.
        Some("!Terminal"),
        || Box::new(CloseAppTab),
        NAV,
        "Close the tab",
        true,
    ),
    s(
        "alt-shift-right",
        Some(NOT_TYPING),
        || Box::new(WidenPanel),
        NAV,
        "Widen the focused panel: the sidebar, else the right-hand one",
        true,
    ),
    s(
        "alt-shift-left",
        Some(NOT_TYPING),
        || Box::new(NarrowPanel),
        NAV,
        "Narrow the focused panel",
        true,
    ),
    s(
        "alt-k",
        Some(SIDEBAR),
        || Box::new(MoveUp),
        SIDEBAR_GROUP,
        "Move the pinned page up",
        false,
    ),
    s(
        "alt-j",
        Some(SIDEBAR),
        || Box::new(MoveDown),
        SIDEBAR_GROUP,
        "Move the pinned page down",
        false,
    ),
    s(
        "ctrl-shift-j",
        None,
        || Box::new(NewChat),
        TOOLS,
        "New chat with Claude",
        true,
    ),
    s(
        "ctrl-shift-n",
        None,
        || Box::new(OpenFeed),
        TOOLS,
        "Notifications",
        true,
    ),
    s(
        "ctrl-alt-h",
        None,
        || Box::new(HideNotice),
        TOOLS,
        "Hide the newest toast, undo or warning bar",
        true,
    ),
    s(
        "ctrl-alt-enter",
        None,
        || Box::new(PressNotice),
        TOOLS,
        "Open what the newest toast is about",
        true,
    ),
    s(
        "ctrl-alt-s",
        None,
        || Box::new(SnoozeNotice),
        TOOLS,
        "Snooze the newest toast",
        true,
    ),
    s(
        "ctrl-alt-b",
        None,
        || Box::new(RestoreBackup),
        TOOLS,
        "Damaged data: restore the backup the bar offers (asks first), then restart",
        true,
    ),
    s(
        "ctrl-alt-t",
        None,
        || Box::new(ToggleTokenMenu),
        TOOLS,
        "What agents do on their own, which spends tokens",
        true,
    ),
    s(
        "alt-home",
        None,
        || Box::new(PageHome),
        TOOLS,
        "Web tab or PRs page: back to the first page",
        true,
    ),
    s(
        "ctrl-alt-f",
        None,
        || Box::new(TogglePinFeed),
        TOOLS,
        "Pin or float notifications",
        true,
    ),
    s(
        "ctrl-alt-m",
        None,
        || Box::new(OpenMentions),
        TOOLS,
        "Notifications: mentions",
        true,
    ),
    s(
        "ctrl-alt-w",
        None,
        || Box::new(OpenWaiting),
        TOOLS,
        "Notifications: waiting on you",
        true,
    ),
    s(
        "ctrl-alt-p",
        None,
        || Box::new(OpenPrFeed),
        TOOLS,
        "Notifications: pull requests",
        true,
    ),
    s(
        "ctrl-alt-o",
        None,
        || Box::new(OpenOtherFeed),
        TOOLS,
        "Notifications: other",
        true,
    ),
    s(
        "ctrl-shift-p",
        None,
        || Box::new(ToggleQueue),
        TOOLS,
        "Pause or resume the agent queue",
        true,
    ),
    s(
        "shift-f10",
        None,
        || Box::new(gpui_component::menu::ShowContextMenu),
        TOOLS,
        "The right-click menu of the selected item",
        false,
    ),
    s(
        "?",
        Some("!Input"),
        || Box::new(ToggleKeyHints),
        TOOLS,
        "Keyboard shortcuts",
        true,
    ),
    s(
        "escape",
        Some(WORKSPACE),
        || Box::new(Dismiss),
        TOOLS,
        "Close the open panel",
        false,
    ),
    s(
        "ctrl-=",
        None,
        || Box::new(ZoomIn),
        TOOLS,
        "Bigger text",
        true,
    ),
    s(
        "ctrl--",
        None,
        || Box::new(ZoomOut),
        TOOLS,
        "Smaller text",
        true,
    ),
    s(
        "ctrl-shift-0",
        None,
        || Box::new(ZoomReset),
        TOOLS,
        "Reset text size",
        true,
    ),
    s(
        "ctrl-alt-=",
        None,
        || Box::new(EditorZoomIn),
        TOOLS,
        "Bigger text in the editors",
        true,
    ),
    s(
        "ctrl-alt--",
        None,
        || Box::new(EditorZoomOut),
        TOOLS,
        "Smaller text in the editors",
        true,
    ),
    s(
        "ctrl-alt-0",
        None,
        || Box::new(EditorZoomReset),
        TOOLS,
        "Reset the editors' text size",
        true,
    ),
    s(
        "ctrl-z",
        // A text box, the code editor and the terminal keep Ctrl+Z for their own undo.
        Some(NOT_TYPING),
        || Box::new(UndoDelete),
        TOOLS,
        "Undo last delete",
        true,
    ),
    s(
        "ctrl-alt-u",
        None,
        || Box::new(ShowUnsaved),
        TOOLS,
        "Unsaved text with no place to save it",
        true,
    ),
    s(
        "ctrl-q",
        None,
        || Box::new(Quit),
        TOOLS,
        "Quit pabrica",
        true,
    ),
    s(
        "up",
        Some(SIDEBAR),
        || Box::new(SelectPrev),
        SIDEBAR_GROUP,
        "Previous item",
        false,
    ),
    s(
        "down",
        Some(SIDEBAR),
        || Box::new(SelectNext),
        SIDEBAR_GROUP,
        "Next item",
        false,
    ),
    s(
        "k",
        Some(SIDEBAR),
        || Box::new(SelectPrev),
        SIDEBAR_GROUP,
        "Previous item",
        false,
    ),
    s(
        "j",
        Some(SIDEBAR),
        || Box::new(SelectNext),
        SIDEBAR_GROUP,
        "Next item",
        false,
    ),
    s(
        "enter",
        Some(SIDEBAR),
        || Box::new(OpenSelected),
        SIDEBAR_GROUP,
        "Open item",
        false,
    ),
    s(
        "p",
        Some(SIDEBAR),
        || Box::new(TogglePin),
        SIDEBAR_GROUP,
        "Pin or unpin a recent item",
        false,
    ),
    s(
        "z p",
        Some(SIDEBAR),
        || Box::new(FoldPinned),
        SIDEBAR_GROUP,
        "Fold or unfold Pinned",
        false,
    ),
    s(
        "z r",
        Some(SIDEBAR),
        || Box::new(FoldRecent),
        SIDEBAR_GROUP,
        "Fold or unfold Recent",
        false,
    ),
    s(
        "z a",
        Some(SIDEBAR),
        || Box::new(FoldAgents),
        SIDEBAR_GROUP,
        "Fold or unfold Agents",
        false,
    ),
    s(
        "alt-shift-up",
        Some(SIDEBAR),
        || Box::new(TallerAgents),
        SIDEBAR_GROUP,
        "Make Agents taller",
        false,
    ),
    s(
        "alt-shift-down",
        Some(SIDEBAR),
        || Box::new(ShorterAgents),
        SIDEBAR_GROUP,
        "Make Agents shorter",
        false,
    ),
    s(
        "=",
        Some(SIDEBAR),
        || Box::new(FitAgents),
        SIDEBAR_GROUP,
        "Make Agents as tall as its content",
        false,
    ),
    s(
        "up",
        Some(FEED),
        || Box::new(SelectPrev),
        FEED_GROUP,
        "Previous notification",
        false,
    ),
    s(
        "down",
        Some(FEED),
        || Box::new(SelectNext),
        FEED_GROUP,
        "Next notification",
        false,
    ),
    s(
        "k",
        Some(FEED_LIST),
        || Box::new(SelectPrev),
        FEED_GROUP,
        "Previous notification",
        false,
    ),
    s(
        "j",
        Some(FEED_LIST),
        || Box::new(SelectNext),
        FEED_GROUP,
        "Next notification",
        false,
    ),
    s(
        "l",
        Some(FEED_LIST),
        || Box::new(NextTab),
        FEED_GROUP,
        "Next tab",
        false,
    ),
    s(
        "h",
        Some(FEED_LIST),
        || Box::new(PrevTab),
        FEED_GROUP,
        "Previous tab",
        false,
    ),
    s(
        "]",
        Some(FEED_LIST),
        || Box::new(NextTab),
        FEED_GROUP,
        "Next tab",
        false,
    ),
    s(
        "[",
        Some(FEED_LIST),
        || Box::new(PrevTab),
        FEED_GROUP,
        "Previous tab",
        false,
    ),
    s(
        "right",
        Some(FEED_LIST),
        || Box::new(NextTab),
        FEED_GROUP,
        "Next tab",
        false,
    ),
    s(
        "left",
        Some(FEED_LIST),
        || Box::new(PrevTab),
        FEED_GROUP,
        "Previous tab",
        false,
    ),
    s(
        "enter",
        Some(FEED),
        || Box::new(OpenSelected),
        FEED_GROUP,
        "Open and mark read",
        false,
    ),
    s(
        "x",
        Some(FEED_LIST),
        || Box::new(DismissSelected),
        FEED_GROUP,
        "Dismiss",
        false,
    ),
    s(
        "s",
        Some(FEED_LIST),
        || Box::new(SnoozeSelected),
        FEED_GROUP,
        "Snooze for an hour",
        false,
    ),
    s(
        "shift-a",
        Some(FEED_LIST),
        || Box::new(MarkAllRead),
        FEED_GROUP,
        "Mark all read",
        false,
    ),
    s(
        "escape",
        Some("FeedFilter"),
        || Box::new(LeaveFilter),
        FEED_GROUP,
        "Leave the filter box, keeping the text (Esc again closes)",
        false,
    ),
    s(
        "g g",
        Some(FEED_LIST),
        || Box::new(SelectFirst),
        FEED_GROUP,
        "First notification",
        false,
    ),
    s(
        "shift-g",
        Some(FEED_LIST),
        || Box::new(SelectLast),
        FEED_GROUP,
        "Last notification",
        false,
    ),
    s(
        "ctrl-d",
        Some(FEED),
        || Box::new(HalfPageDown),
        FEED_GROUP,
        "Ten down",
        false,
    ),
    s(
        "ctrl-u",
        Some(FEED),
        || Box::new(HalfPageUp),
        FEED_GROUP,
        "Ten up",
        false,
    ),
    s(
        "d",
        Some(FEED_LIST),
        || Box::new(HalfPageDown),
        FEED_GROUP,
        "Ten down",
        false,
    ),
    s(
        "u",
        Some(FEED_LIST),
        || Box::new(HalfPageUp),
        FEED_GROUP,
        "Ten up",
        false,
    ),
    s(
        "g g",
        Some(SIDEBAR),
        || Box::new(SelectFirst),
        SIDEBAR_GROUP,
        "First item",
        false,
    ),
    s(
        "shift-g",
        Some(SIDEBAR),
        || Box::new(SelectLast),
        SIDEBAR_GROUP,
        "Last item (the agents come last)",
        false,
    ),
    s(
        "ctrl-d",
        Some(SIDEBAR),
        || Box::new(HalfPageDown),
        SIDEBAR_GROUP,
        "Ten down",
        false,
    ),
    s(
        "ctrl-u",
        Some(SIDEBAR),
        || Box::new(HalfPageUp),
        SIDEBAR_GROUP,
        "Ten up",
        false,
    ),
    s(
        "d",
        Some(SIDEBAR),
        || Box::new(HalfPageDown),
        SIDEBAR_GROUP,
        "Ten down",
        false,
    ),
    s(
        "u",
        Some(SIDEBAR),
        || Box::new(HalfPageUp),
        SIDEBAR_GROUP,
        "Ten up",
        false,
    ),
    s(
        "l",
        Some(SIDEBAR),
        || Box::new(NextKind),
        SIDEBAR_GROUP,
        "On Board: show the next row kind",
        false,
    ),
    s(
        "h",
        Some(SIDEBAR),
        || Box::new(PrevKind),
        SIDEBAR_GROUP,
        "On Board: show the previous row kind",
        false,
    ),
    s(
        "o",
        Some(DETAIL),
        || Box::new(detail::OpenInBrowser),
        DETAIL_GROUP,
        "Open the PR or work item",
        false,
    ),
    s(
        "ctrl-o",
        Some(DETAIL),
        || Box::new(detail::OpenInSystemBrowser),
        DETAIL_GROUP,
        "Open the PR or work item in your browser",
        false,
    ),
    s(
        "shift-o",
        Some(DETAIL),
        || Box::new(detail::OpenHere),
        DETAIL_GROUP,
        "Open it in a pabrica tab",
        false,
    ),
    s(
        "r",
        Some(DETAIL),
        || Box::new(detail::Refresh),
        DETAIL_GROUP,
        "Refresh the PR, or load the decisions again",
        false,
    ),
    s(
        "]",
        Some(DETAIL),
        || Box::new(detail::NextTab),
        DETAIL_GROUP,
        "Next tab",
        false,
    ),
    s(
        "[",
        Some(DETAIL),
        || Box::new(detail::PrevTab),
        DETAIL_GROUP,
        "Previous tab",
        false,
    ),
    s(
        "ctrl-t",
        Some(DETAIL),
        || Box::new(detail::OpenShell),
        DETAIL_GROUP,
        "Shell in the row's folder",
        false,
    ),
    s(
        "y",
        Some(DETAIL),
        || Box::new(detail::Allow),
        DETAIL_GROUP,
        "Allow the permission request",
        false,
    ),
    s(
        "shift-n",
        Some(DETAIL),
        || Box::new(detail::Deny),
        DETAIL_GROUP,
        "Deny the permission request",
        false,
    ),
    s(
        "shift-r",
        Some(DETAIL),
        || Box::new(detail::FocusReply),
        DETAIL_GROUP,
        "Reply to the agent",
        false,
    ),
    s(
        "c",
        Some(DETAIL),
        || Box::new(detail::CloseTask),
        DETAIL_GROUP,
        "Close the task",
        false,
    ),
    s(
        "s",
        Some(DETAIL),
        || Box::new(detail::StartTask),
        DETAIL_GROUP,
        "Start my task",
        false,
    ),
    s(
        "t",
        Some(DETAIL),
        || Box::new(detail::TryAgain),
        DETAIL_GROUP,
        "Try a failed task again",
        false,
    ),
    s(
        "shift-t",
        Some(DETAIL),
        || Box::new(detail::StartOver),
        DETAIL_GROUP,
        "Start a failed task over on a fresh session, or run a finished one again",
        false,
    ),
    s(
        "escape",
        Some(DETAIL),
        || Box::new(detail::Close),
        DETAIL_GROUP,
        "Close the pane",
        false,
    ),
    s(
        "f",
        Some(DETAIL),
        || Box::new(detail::Files),
        DETAIL_GROUP,
        "The row's files in an app tab: j k move, l or Enter opens, h shuts",
        false,
    ),
    s(
        "e",
        Some(DETAIL),
        || Box::new(detail::Edit),
        DETAIL_GROUP,
        "Edit the row title or the task description",
        false,
    ),
    s(
        "g x",
        Some(DETAIL),
        || Box::new(detail::Links),
        DETAIL_GROUP,
        "Links, checks, specs, screenshots, tasks and events in the pane: pick one by key",
        false,
    ),
    s(
        "z o",
        Some(DETAIL),
        || Box::new(detail::OpenFolds),
        DETAIL_GROUP,
        "Unfold every bot comment",
        false,
    ),
    s(
        "z c",
        Some(DETAIL),
        || Box::new(detail::CloseFolds),
        DETAIL_GROUP,
        "Fold the bot comments again",
        false,
    ),
    s(
        "enter",
        Some(DETAIL),
        || Box::new(detail::ReplyThread),
        DETAIL_GROUP,
        "Tasks tab: open the task at the cursor. PR tab: reply in the review thread",
        false,
    ),
    s(
        "n",
        Some(DETAIL),
        || Box::new(detail::NextThread),
        DETAIL_GROUP,
        "PR tab: to the next open review thread",
        false,
    ),
    s(
        "p",
        Some(DETAIL),
        || Box::new(detail::PrevThread),
        DETAIL_GROUP,
        "PR tab: back to this open review thread, or the one before",
        false,
    ),
    // No plain letter: it lets agents act without asking.
    s(
        "ctrl-alt-y",
        Some(DETAIL),
        || Box::new(detail::ToggleYolo),
        DETAIL_GROUP,
        "Row: YOLO on or off",
        false,
    ),
    s(
        "ctrl-shift-h",
        Some("Detail && !Input && !FilesView"),
        || Box::new(detail::HandBack),
        DETAIL_GROUP,
        "Hand back a session that is not open in a terminal",
        false,
    ),
    s(
        "a",
        Some(DETAIL),
        || Box::new(detail::Approve),
        DETAIL_GROUP,
        "Approve: review, plan, triage fix or sign-off (every decision)",
        false,
    ),
    s(
        "b",
        Some(DETAIL),
        || Box::new(detail::SendBack),
        DETAIL_GROUP,
        "Send back or dismiss; on a Signoff, reject the first waiting decision with a note",
        false,
    ),
    s(
        "shift-m",
        Some(DETAIL),
        || Box::new(detail::Merge),
        DETAIL_GROUP,
        "Merge the PR, after you confirm",
        false,
    ),
    s(
        "shift-c",
        Some(DETAIL),
        || Box::new(detail::Reopen),
        DETAIL_GROUP,
        "Reopen a closed task",
        false,
    ),
    s(
        "shift-x",
        Some(DETAIL),
        || Box::new(detail::CloseRow),
        DETAIL_GROUP,
        "Close the row",
        false,
    ),
    s(
        "shift-a",
        Some(DETAIL),
        || Box::new(detail::Assign),
        DETAIL_GROUP,
        "Pick the agent for the task or the row",
        false,
    ),
    s(
        "m z",
        Some(DETAIL),
        || Box::new(detail::NotYet),
        DETAIL_GROUP,
        "Merge task: snooze it",
        false,
    ),
    s(
        "m o",
        Some(DETAIL),
        || Box::new(detail::WaitsOn),
        DETAIL_GROUP,
        "Open a task this one waits on",
        false,
    ),
    s(
        "m a",
        Some(DETAIL),
        || Box::new(detail::AcceptDecision),
        DETAIL_GROUP,
        "Signoff: accept the first waiting decision",
        false,
    ),
    s(
        "m d",
        Some(DETAIL),
        || Box::new(detail::CheckDescription),
        DETAIL_GROUP,
        "PR: Claude checks the description",
        false,
    ),
    s(
        "m w",
        Some(DETAIL),
        || Box::new(detail::CheckWorkItem),
        DETAIL_GROUP,
        "PR: Claude checks it against the work item",
        false,
    ),
    s(
        "m s",
        Some(DETAIL),
        || Box::new(detail::Summarise),
        DETAIL_GROUP,
        "PR: summarise it",
        false,
    ),
    s(
        "m r",
        Some(DETAIL),
        || Box::new(detail::Review),
        DETAIL_GROUP,
        "PR: review the code",
        false,
    ),
    s(
        "m p",
        Some(DETAIL),
        || Box::new(detail::SummaryPage),
        DETAIL_GROUP,
        "PR: open the summary page",
        false,
    ),
    s(
        "m t",
        Some(DETAIL),
        || Box::new(detail::ResolvedThreads),
        DETAIL_GROUP,
        "PR: show or hide the resolved threads",
        false,
    ),
    s(
        "m l",
        Some(DETAIL),
        || Box::new(detail::Translations),
        DETAIL_GROUP,
        "PR: show or hide the files in other languages",
        false,
    ),
    s(
        "m c",
        Some(DETAIL),
        || Box::new(detail::DraftComment),
        DETAIL_GROUP,
        "PR: draft a comment for each ticked review finding, or for one you pick",
        false,
    ),
    s(
        "m x",
        Some(DETAIL),
        || Box::new(detail::PickFinding),
        DETAIL_GROUP,
        "PR: tick the review finding at the cursor",
        false,
    ),
    s(
        "m y",
        Some(DETAIL),
        || Box::new(detail::DraftReply),
        DETAIL_GROUP,
        "PR: draft a reply to the thread at the cursor",
        false,
    ),
    s(
        "m n",
        Some(DETAIL),
        || Box::new(detail::DropNote),
        DETAIL_GROUP,
        "Drop the note that waits for the agent",
        false,
    ),
    // From inside the terminal too, so its keys do not trap you there.
    s(
        "ctrl-shift-t",
        Some("Detail && !Input && !FilesView"),
        || Box::new(detail::TakeOver),
        DETAIL_GROUP,
        "Take over the session in a terminal, or hand it back (asks before it closes a shell)",
        false,
    ),
    s(
        "shift-escape",
        Some("Detail > Input"),
        || Box::new(detail::DropText),
        DETAIL_GROUP,
        "Cancel the text box and throw away its text",
        false,
    ),
    s(
        "escape",
        Some("Detail > Input"),
        || Box::new(detail::LeaveInput),
        DETAIL_GROUP,
        "Leave the text box: a reply or answer keeps its draft, a description saves",
        false,
    ),
    s(
        "j",
        Some(DETAIL),
        || Box::new(crate::reading_cursor::Down),
        DETAIL_GROUP,
        "Cursor down a line",
        false,
    ),
    s(
        "down",
        Some(DETAIL),
        || Box::new(crate::reading_cursor::Down),
        DETAIL_GROUP,
        "Cursor down a line",
        false,
    ),
    s(
        "k",
        Some(DETAIL),
        || Box::new(crate::reading_cursor::Up),
        DETAIL_GROUP,
        "Cursor up a line",
        false,
    ),
    s(
        "up",
        Some(DETAIL),
        || Box::new(crate::reading_cursor::Up),
        DETAIL_GROUP,
        "Cursor up a line",
        false,
    ),
    s(
        "ctrl-d",
        Some(DETAIL),
        || Box::new(crate::reading_cursor::HalfPageDown),
        DETAIL_GROUP,
        "Half a page down",
        false,
    ),
    s(
        "ctrl-u",
        Some(DETAIL),
        || Box::new(crate::reading_cursor::HalfPageUp),
        DETAIL_GROUP,
        "Half a page up",
        false,
    ),
    s(
        "d",
        Some(DETAIL),
        || Box::new(crate::reading_cursor::HalfPageDown),
        DETAIL_GROUP,
        "Half a page down",
        false,
    ),
    s(
        "u",
        Some(DETAIL),
        || Box::new(crate::reading_cursor::HalfPageUp),
        DETAIL_GROUP,
        "Half a page up",
        false,
    ),
    s(
        "ctrl-f",
        Some(DETAIL),
        || Box::new(crate::reading_cursor::PageDown),
        DETAIL_GROUP,
        "A page down",
        false,
    ),
    s(
        "ctrl-b",
        Some(DETAIL),
        || Box::new(crate::reading_cursor::PageUp),
        DETAIL_GROUP,
        "A page up",
        false,
    ),
    s(
        "pagedown",
        Some(DETAIL),
        || Box::new(crate::reading_cursor::PageDown),
        DETAIL_GROUP,
        "A page down",
        false,
    ),
    s(
        "pageup",
        Some(DETAIL),
        || Box::new(crate::reading_cursor::PageUp),
        DETAIL_GROUP,
        "A page up",
        false,
    ),
    s(
        "g g",
        Some(DETAIL),
        || Box::new(crate::reading_cursor::Top),
        DETAIL_GROUP,
        "To the top",
        false,
    ),
    s(
        "shift-g",
        Some(DETAIL),
        || Box::new(crate::reading_cursor::Bottom),
        DETAIL_GROUP,
        "To the bottom",
        false,
    ),
    s(
        "h",
        Some(DETAIL),
        || Box::new(crate::detail::caret::Left),
        DETAIL_GROUP,
        "Cursor left a character",
        false,
    ),
    s(
        "left",
        Some(DETAIL),
        || Box::new(crate::detail::caret::Left),
        DETAIL_GROUP,
        "Cursor left a character",
        false,
    ),
    s(
        "l",
        Some(DETAIL),
        || Box::new(crate::detail::caret::Right),
        DETAIL_GROUP,
        "Cursor right a character",
        false,
    ),
    s(
        "right",
        Some(DETAIL),
        || Box::new(crate::detail::caret::Right),
        DETAIL_GROUP,
        "Cursor right a character",
        false,
    ),
    s(
        "w",
        Some(DETAIL),
        || Box::new(crate::detail::caret::WordNext),
        DETAIL_GROUP,
        "Cursor to the next word",
        false,
    ),
    s(
        "0",
        Some(DETAIL),
        || Box::new(crate::detail::caret::LineStart),
        DETAIL_GROUP,
        "Cursor to the start of the line",
        false,
    ),
    s(
        "$",
        Some(DETAIL),
        || Box::new(crate::detail::caret::LineEnd),
        DETAIL_GROUP,
        "Cursor to the end of the line",
        false,
    ),
    s(
        "v",
        Some(DETAIL),
        || Box::new(crate::detail::caret::VisualChar),
        DETAIL_GROUP,
        "Select by character from the cursor; v again stops",
        false,
    ),
    s(
        "shift-v",
        Some(DETAIL),
        || Box::new(crate::detail::caret::VisualLine),
        DETAIL_GROUP,
        "Select whole lines from the cursor; V again stops",
        false,
    ),
    // After Detail's own y and Esc, so while selecting they copy and stop selecting.
    s(
        "y",
        Some(DETAIL_VISUAL),
        || Box::new(crate::detail::caret::Yank),
        DETAIL_GROUP,
        "Copy the selection",
        false,
    ),
    s(
        "escape",
        Some(DETAIL_VISUAL),
        || Box::new(crate::detail::caret::LeaveVisual),
        DETAIL_GROUP,
        "Stop selecting",
        false,
    ),
    s(
        "ctrl-p",
        Some("FilesView"),
        || Box::new(crate::detail::files::QuickOpen),
        FILES_GROUP,
        "Open a file by name (Ctrl+F in the file finds text)",
        false,
    ),
    s(
        "ctrl-shift-f",
        Some("FilesView"),
        || Box::new(crate::detail::files::FindInFiles),
        FILES_GROUP,
        "Find text in every file",
        false,
    ),
];

/// The Files tab; the editor's own Ctrl+F search panel is not in this table.
pub const FILES_GROUP: &str = "Files";
pub const VIM_GROUP: &str = "Vim";
/// Vim keys stay out of text boxes and the terminal, which need the plain letters and Space.
const NOT_TYPING: &str = "!Input && !Terminal";
/// Moving between panes also works from the REST page's editors, which hold the keys all the time,
/// and from a code editor in vim's normal mode.
/// Matched on the editor itself, so Ctrl+H beats its Replace.
const PANES: &str = "(!Input && !Terminal) || (RestEditor > Input) || (VimNormal > Input)";
/// App keys that mean nothing to the editor's own vim, so they work from its normal mode too.
const NOT_INSERTING: &str = "(!Input && !Terminal) || (VimNormal > Input)";
/// Back, except in the text panes, where Ctrl+B pages the text, and on Logs, where it bookmarks.
const NOT_PAGING: &str = "!Input && !Terminal && !Detail && !ChatPanel && !KeySheet && !LogsPage";
/// Forward: as [`NOT_PAGING`], and not on DevOps, where Ctrl+F goes to the filter.
const NOT_FINDING: &str =
    "!Input && !Terminal && !Detail && !ChatPanel && !KeySheet && !LogsPage && !DevopsPage";
/// A web tab or the PRs page: not the board, whose `d d` and `u` win, nor a pane with its own `d` and `u`.
const WEB_TAB: &str =
    "!Input && !Terminal && !Board && !Detail && !ChatPanel && !KeySheet && !Sidebar && !Feed";
/// The search palette's own text box, the one text box a vim key may reach.
const SEARCH_BOX: &str = "Palette > Input";

/// The keys vim style adds on top of [`SHORTCUTS`].
pub static VIM_SHORTCUTS: &[Shortcut] = &[
    s(
        "ctrl-h",
        Some(PANES),
        || Box::new(FocusPaneLeft),
        VIM_GROUP,
        "Focus the pane to the left",
        false,
    ),
    s(
        "ctrl-l",
        Some(PANES),
        || Box::new(FocusPaneRight),
        VIM_GROUP,
        "Focus the pane to the right",
        false,
    ),
    s(
        "ctrl-j",
        Some(PANES),
        || Box::new(FocusPaneNext),
        VIM_GROUP,
        "Focus the next pane",
        false,
    ),
    s(
        "ctrl-k",
        Some(PANES),
        || Box::new(FocusPanePrev),
        VIM_GROUP,
        "Focus the previous pane",
        false,
    ),
    s(
        "shift-h",
        Some(NOT_INSERTING),
        || Box::new(PrevAppTab),
        VIM_GROUP,
        "Previous tab",
        false,
    ),
    s(
        "shift-l",
        Some(NOT_INSERTING),
        || Box::new(NextAppTab),
        VIM_GROUP,
        "Next tab",
        false,
    ),
    s(
        "g g",
        Some("Board"),
        || Box::new(SelectFirst),
        VIM_GROUP,
        "Board: the first row",
        false,
    ),
    s(
        "shift-g",
        Some("Board"),
        || Box::new(SelectLast),
        VIM_GROUP,
        "Board: the last row",
        false,
    ),
    // Decision K8: `]` and `[` already step a pane's tabs, so sections take vim's paragraph keys.
    s(
        "}",
        Some(NOT_TYPING),
        || Box::new(crate::reading_cursor::NextSection),
        VIM_GROUP,
        "Next section in the pane (detail, Settings, Todo, History, this sheet)",
        false,
    ),
    s(
        "{",
        Some(NOT_TYPING),
        || Box::new(crate::reading_cursor::PrevSection),
        VIM_GROUP,
        "Back to the start of the section, or the one before",
        false,
    ),
    s(
        "i",
        Some(NOT_TYPING),
        || Box::new(FocusWebPage),
        VIM_GROUP,
        "Web tab: put the keys in the page (Ctrl+\\ Ctrl+N gives them back)",
        false,
    ),
    s(
        "ctrl-b",
        Some(NOT_PAGING),
        || Box::new(WebPageUp),
        VIM_GROUP,
        "In a web tab, a page up; else Back",
        false,
    ),
    s(
        "ctrl-f",
        Some(NOT_FINDING),
        || Box::new(WebPageDown),
        VIM_GROUP,
        "In a web tab, a page down; else Forward",
        false,
    ),
    s(
        "d",
        Some(WEB_TAB),
        || Box::new(WebHalfDown),
        VIM_GROUP,
        "Web tab: half a page down",
        false,
    ),
    s(
        "u",
        Some(WEB_TAB),
        || Box::new(WebHalfUp),
        VIM_GROUP,
        "Web tab: half a page up",
        false,
    ),
    s(
        "ctrl-d",
        Some(WEB_TAB),
        || Box::new(WebHalfDown),
        VIM_GROUP,
        "Web tab: half a page down",
        false,
    ),
    s(
        "ctrl-u",
        Some(WEB_TAB),
        || Box::new(WebHalfUp),
        VIM_GROUP,
        "Web tab: half a page up",
        false,
    ),
    s(
        "space",
        // In a popover or a menu it works what has the keys.
        Some("(!Input && !Terminal && !PopoverContent && !PopupMenu) || (VimNormal > Input)"),
        || Box::new(Leader),
        VIM_GROUP,
        "Leader menu",
        false,
    ),
    s(
        "g m",
        Some(NOT_TYPING),
        || Box::new(gpui_component::menu::ShowContextMenu),
        VIM_GROUP,
        "The right-click menu of the selected item",
        false,
    ),
    // Esc in the search box leaves it rather than closing search: j and k then move, Esc closes.
    s(
        "escape",
        Some(SEARCH_BOX),
        || Box::new(crate::palette::Normal),
        VIM_GROUP,
        "Search: leave the text box (j/k move, Esc closes)",
        false,
    ),
    // `b` and `e` are vim's word keys in the detail pane, so what they did there moves.
    s(
        "b",
        Some(DETAIL),
        || Box::new(crate::detail::caret::WordPrev),
        VIM_GROUP,
        "Detail pane: back to the start of the word",
        false,
    ),
    s(
        "e",
        Some(DETAIL),
        || Box::new(crate::detail::caret::WordEnd),
        VIM_GROUP,
        "Detail pane: to the end of the word",
        false,
    ),
    s(
        "i",
        Some(DETAIL),
        || Box::new(detail::Edit),
        VIM_GROUP,
        "Detail pane: edit the title or the description",
        false,
    ),
    s(
        "shift-b",
        Some(DETAIL),
        || Box::new(detail::SendBack),
        VIM_GROUP,
        "Detail pane: send back, reject or dismiss",
        false,
    ),
];

/// A default key vim style takes for itself; the action moves to the leader menu.
pub struct Moved {
    pub keys: &'static str,
    pub context: Option<&'static str>,
    pub action: &'static str,
    /// Where the action lives now, e.g. `space e`.
    pub leader: &'static str,
}

/// Shift+H steps tabs in vim style, and `g g` goes to the first row. Ctrl and Alt keys move by
/// rule: see [`vim_leader`].
pub static VIM_MOVED: &[Moved] = &[
    Moved {
        keys: "shift-h",
        context: Some("Board"),
        action: "board::ToggleHold",
        leader: "space m h",
    },
    Moved {
        keys: "g",
        context: Some("Board"),
        action: "board::ToggleGraveyard",
        leader: "space m g",
    },
];

/// Registers every shortcut in [`SHORTCUTS`] and the app-level actions.
pub fn bind(cx: &mut App) {
    let bindings: Vec<KeyBinding> = SHORTCUTS
        .iter()
        .filter_map(|s| {
            let predicate = match s.context {
                Some(c) => Some(Rc::new(KeyBindingContextPredicate::parse(c).ok()?)),
                None => None,
            };
            KeyBinding::load(s.keys, (s.action)(), predicate, false, None, cx).ok()
        })
        .collect();
    cx.bind_keys(bindings.into_iter().chain(crate::ask::quiet_keys()));
    cx.bind_keys(crate::ask::text_keys());
    // As in any menu: Space picks too, where the library has only Enter.
    let pick = gpui_component::dialog::Confirm { secondary: false };
    let menu = Some("PopupMenu");
    cx.bind_keys([KeyBinding::new("space", pick, menu)]);
    // `j` and `k` would else move the list behind the menu. The library exports no type for these.
    let inside = KeyBindingContextPredicate::parse("PopupMenu")
        .ok()
        .map(Rc::new);
    for (keys, name) in [("j", "ui::SelectDown"), ("k", "ui::SelectUp")] {
        if let Ok(step) = cx.build_action(name, None) {
            cx.bind_keys(KeyBinding::load(keys, step, inside.clone(), false, None, cx).ok());
        }
    }
    crate::item_menu::init(cx);
    let tabs = crate::form_frame::tab_keys(cx);
    cx.bind_keys(tabs);
    cx.on_action(|_: &Quit, cx| crate::unsaved::quit(cx));
    cx.on_action(|_: &UndoDelete, cx| {
        crate::undo::undo_last(cx);
    });
}

/// Tags the bindings [`apply`] adds, so a later call can take them out again.
const OVERRIDE: KeyBindingMetaIndex = KeyBindingMetaIndex(0x5ab1);

/// The keys in force: the defaults in [`SHORTCUTS`] with `config.keymap` overrides on top.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ActiveKeys {
    /// Action name to keystroke, only for overrides that name a known action and parse.
    overrides: BTreeMap<String, String>,
    pub style: KeymapStyle,
}

impl Global for ActiveKeys {}

/// `app.keymap_style` in a `config.get` reply; `default` if unset or unknown.
pub fn style_from_config(config: &serde_json::Value) -> KeymapStyle {
    config
        .pointer("/app/keymap_style")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default()
}

/// Whether the code editors use vim keys, from a `config.get` reply: `ui.editor.vim`, and when
/// that is unset the keyboard style (as `Config::editor_vim`).
pub fn editor_vim_from_config(config: &serde_json::Value) -> bool {
    config
        .pointer("/ui/editor/vim")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or_else(|| style_from_config(config) == KeymapStyle::Vim)
}

impl ActiveKeys {
    pub fn vim(&self) -> bool {
        self.style == KeymapStyle::Vim
    }

    /// Keeps the overrides that name a known action and parse; the rest come back as problems.
    /// A blank value resets that action to its default.
    pub fn resolve(raw: &BTreeMap<String, String>, style: KeymapStyle) -> (Self, Vec<String>) {
        let mut overrides = BTreeMap::new();
        let mut problems = Vec::new();
        for (name, keys) in raw {
            let keys = normalize(keys);
            if keys.is_empty() {
                continue;
            }
            if !SHORTCUTS.iter().any(|s| (s.action)().name() == name) {
                problems.push(format!("keymap: no action named {name}"));
            } else if keys
                .split(' ')
                .any(|k| Keystroke::parse_with_os(k, OperatingSystem::Windows).is_err())
            {
                problems.push(format!("keymap: {name}: cannot read the keys \"{keys}\""));
            } else {
                overrides.insert(name.clone(), keys);
            }
        }
        (Self { overrides, style }, problems)
    }

    /// The keys that run `s` now.
    pub fn keys(&self, s: &Shortcut) -> String {
        let name = (s.action)().name();
        if let Some(k) = self.overrides.get(name) {
            return k.clone();
        }
        if self.vim()
            && let Some(p) = vim_leader(s)
        {
            return p;
        }
        VIM_MOVED
            .iter()
            .find(|m| self.vim() && m.action == name && m.keys == s.keys)
            .map_or(s.keys, |m| m.leader)
            .to_owned()
    }

    /// The keys of the first shortcut bound to `action`, as people write them.
    pub fn label(&self, action: &dyn Action) -> Option<String> {
        let s = shortcut_for(action)?;
        // In vim style a direct vim key (Ctrl+B for back) beats the leader path.
        let vim = VIM_SHORTCUTS
            .iter()
            .find(|v| (v.action)().partial_eq(action));
        if let Some(v) = vim.filter(|_| self.vim() && !self.overrides.contains_key(action.name())) {
            return Some(display_keys(v.keys));
        }
        Some(display_keys(&self.keys(s)))
    }

    /// The keys in force in this app; the defaults before [`apply`] runs.
    pub fn get(cx: &App) -> Self {
        cx.try_global::<Self>().cloned().unwrap_or_default()
    }
}

/// `Ctrl+Shift+K` and ` ctrl-shift-k ` both become `ctrl-shift-k`.
fn normalize(keys: &str) -> String {
    let k = keys.trim().to_lowercase();
    if k.len() > 1 { k.replace('+', "-") } else { k }
}

/// Puts `config.keymap` and the vim keys (for that style) over the defaults, replacing what an
/// earlier call applied. Returns the overrides it skipped, with why.
pub fn apply(raw: &BTreeMap<String, String>, style: KeymapStyle, cx: &mut App) -> Vec<String> {
    let (active, problems) = ActiveKeys::resolve(raw, style);
    let kept: Vec<KeyBinding> = cx
        .key_bindings()
        .borrow()
        .bindings()
        .filter(|b| b.meta() != Some(OVERRIDE) && !crate::ask::is_quiet_key(b))
        .cloned()
        .collect();
    let mut added = Vec::new();
    for s in SHORTCUTS {
        let name = (s.action)().name();
        let Some(keys) = active.overrides.get(name) else {
            continue;
        };
        let predicate = predicate(s);
        // Unbind drops the default keys for this action only, in the same context.
        let unbind = Box::new(Unbind(name.into()));
        let bindings = [
            KeyBinding::load(s.keys, unbind, predicate.clone(), false, None, cx),
            KeyBinding::load(keys, (s.action)(), predicate, false, None, cx),
        ];
        added.extend(
            bindings
                .into_iter()
                .flatten()
                .map(|b| b.with_meta(OVERRIDE)),
        );
    }
    if active.vim() {
        // Added after the defaults, so they win ties at the same context depth.
        let parse = |c: Option<&str>| {
            c.and_then(|c| KeyBindingContextPredicate::parse(c).ok())
                .map(Rc::new)
        };
        let moved = VIM_MOVED.iter().map(|m| {
            let unbind = Box::new(Unbind(m.action.into()));
            KeyBinding::load(m.keys, unbind, parse(m.context), false, None, cx)
        });
        // Ctrl and Alt keys the leader menu covers go, unless overridden.
        let modifiers = SHORTCUTS
            .iter()
            .filter(|s| {
                vim_leader(s).is_some() && !active.overrides.contains_key((s.action)().name())
            })
            .map(|s| {
                let unbind = Box::new(Unbind((s.action)().name().into()));
                KeyBinding::load(s.keys, unbind, predicate(s), false, None, cx)
            })
            .collect::<Vec<_>>();
        let vim = VIM_SHORTCUTS
            .iter()
            .map(|s| KeyBinding::load(s.keys, (s.action)(), predicate(s), false, None, cx));
        let vim: Vec<_> = moved.chain(modifiers).chain(vim).flatten().collect();
        let vim = vim.into_iter().chain(crate::detail::caret::vim_bindings());
        added.extend(vim.map(|b| b.with_meta(OVERRIDE)));
    }
    cx.clear_key_bindings();
    let quiet = crate::ask::quiet_keys();
    cx.bind_keys(kept.into_iter().chain(added).chain(quiet));
    cx.set_global(active);
    problems
}

/// In vim style a Ctrl or Alt shortcut moves to the leader menu, when the menu has its action.
fn vim_leader(s: &Shortcut) -> Option<String> {
    // Ctrl+Q stays in vim style: quitting should not depend on the leader. Ctrl+Z is undo everywhere.
    let modifier = (s.keys.starts_with("ctrl-") || s.keys.starts_with("alt-"))
        && !matches!(s.keys, "ctrl-q" | "ctrl-z");
    modifier
        .then(|| crate::leader::path((s.action)().name()))
        .flatten()
}

fn predicate(s: &Shortcut) -> Option<Rc<KeyBindingContextPredicate>> {
    s.context
        .and_then(|c| KeyBindingContextPredicate::parse(c).ok())
        .map(Rc::new)
}

/// The first shortcut bound to `action`.
pub fn shortcut_for(action: &dyn Action) -> Option<&'static Shortcut> {
    SHORTCUTS.iter().find(|s| (s.action)().partial_eq(action))
}

/// A key chip for a button, e.g. `Button::new(..).label("Close").child(key_hint("Esc"))`.
/// Buttons show their shortcut on the button itself, not only on hover (U24).
pub fn key_hint(keys: &str) -> impl gpui::IntoElement + use<> {
    use gpui::{
        InteractiveElement as _, ParentElement as _, StatefulInteractiveElement as _, Styled as _,
    };
    let keys = gpui::SharedString::from(keys.to_owned());
    // Its own node for screen readers, which also lets a test see that a button shows a key.
    gpui::div()
        .id(gpui::SharedString::from(format!("key-{keys}")))
        .role(gpui::accesskit::Role::Label)
        .aria_label(keys.clone())
        .flex_none()
        .child(gpui_component::kbd::Kbd::label(keys))
}

/// Keys as people write them: `ctrl-shift-n` becomes `Ctrl+Shift+N`, `space e` `Space E`.
pub fn display_keys(keys: &str) -> String {
    keys.split(' ')
        .map(display_key)
        .collect::<Vec<_>>()
        .join(" ")
}

fn display_key(keys: &str) -> String {
    // Case matters: `n` is n, and `N` or `shift-n` is Shift+N.
    if keys.chars().count() == 1 {
        return keys.to_owned();
    }
    if let Some(c) = keys
        .strip_prefix("shift-")
        .filter(|c| c.len() == 1 && c.chars().all(char::is_alphabetic))
    {
        return c.to_uppercase();
    }
    keys.split('-')
        .map(|part| match part {
            "ctrl" => "Ctrl".to_owned(),
            "alt" => "Alt".to_owned(),
            "shift" => "Shift".to_owned(),
            "cmd" | "platform" => "Cmd".to_owned(),
            "escape" => "Esc".to_owned(),
            p if p.len() == 1 => p.to_uppercase(),
            p => {
                let mut c = p.chars();
                c.next()
                    .map(|f| f.to_uppercase().chain(c).collect())
                    .unwrap_or_default()
            }
        })
        .collect::<Vec<_>>()
        .join("+")
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use gpui::Keystroke;

    use super::*;

    #[test]
    fn every_shortcut_parses() {
        for s in SHORTCUTS {
            for k in s.keys.split(' ') {
                Keystroke::parse(k).unwrap_or_else(|_| panic!("bad keys {}", s.keys));
            }
            if let Some(c) = s.context {
                KeyBindingContextPredicate::parse(c).unwrap_or_else(|_| panic!("bad context {c}"));
            }
        }
    }

    #[test]
    fn no_key_is_bound_twice_in_one_context() {
        let mut seen = HashSet::new();
        for s in SHORTCUTS {
            assert!(seen.insert((s.keys, s.context)), "{} bound twice", s.keys);
        }
    }

    #[test]
    fn each_command_has_one_default() {
        let mut seen = HashSet::new();
        for s in SHORTCUTS.iter().filter(|s| s.command) {
            assert!(seen.insert((s.action)().name()), "{} twice", s.help);
        }
    }

    #[test]
    fn every_page_has_a_shortcut() {
        for a in [
            Box::new(ShowBoard) as Box<dyn Action>,
            Box::new(ShowTodo),
            Box::new(ShowHistory),
            Box::new(ShowDevops),
            Box::new(ShowRest),
            Box::new(ShowLogs),
            Box::new(ShowTimesheet),
            Box::new(ShowPrs),
            Box::new(ShowSettings),
            Box::new(OpenPalette),
            Box::new(AskClaude),
        ] {
            assert!(shortcut_for(a.as_ref()).is_some(), "{}", a.name());
        }
        assert_eq!(shortcut_for(&ShowTodo).map(|s| s.keys), Some("alt-t"));
    }

    #[test]
    fn overrides_replace_defaults_by_action_name() {
        let raw: BTreeMap<String, String> = [
            ("pabrica::ShowBoard", "Ctrl+Shift+B"),
            ("pabrica::ShowTodo", "  "),
            ("pabrica::Nope", "ctrl-n"),
            ("pabrica::ShowHistory", "ctrl-a-b"),
        ]
        .into_iter()
        .map(|(a, k)| (a.to_owned(), k.to_owned()))
        .collect();
        let (active, problems) = ActiveKeys::resolve(&raw, KeymapStyle::Default);
        assert_eq!(active.label(&ShowBoard).as_deref(), Some("Ctrl+Shift+B"));
        // Blank resets; unknown actions and bad keys are reported and leave the default.
        assert_eq!(active.label(&ShowTodo).as_deref(), Some("Alt+T"));
        assert_eq!(active.label(&ShowHistory).as_deref(), Some("Alt+H"));
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems[0].contains("pabrica::Nope"), "{problems:?}");
        assert_eq!(
            ActiveKeys::default().label(&ShowBoard).as_deref(),
            Some("Alt+B")
        );
    }

    #[test]
    fn vim_keys_parse_and_skip_text_boxes_and_the_terminal() {
        let mut seen = HashSet::new();
        for s in VIM_SHORTCUTS {
            Keystroke::parse(s.keys).unwrap_or_else(|_| panic!("bad keys {}", s.keys));
            let c = s.context.unwrap_or_default();
            KeyBindingContextPredicate::parse(c).unwrap_or_else(|_| panic!("bad context {c}"));
            // The board's own context ends at its boxes.
            if c == "Board" {
                assert!(seen.insert((c, s.keys)), "{} twice", s.keys);
                continue;
            }
            assert!(
                c.contains("!Terminal") || c == SEARCH_BOX,
                "{} reaches the terminal",
                s.keys
            );
            if !s.keys.starts_with("ctrl-") && c != SEARCH_BOX {
                assert!(c.contains("!Input"), "{} reaches text boxes", s.keys);
            }
            assert!(seen.insert((c, s.keys)), "{} twice in {c}", s.keys);
        }
    }

    #[test]
    fn style_reads_app_keymap_style() {
        let cfg = |v: &str| serde_json::json!({ "app": { "keymap_style": v } });
        assert_eq!(style_from_config(&cfg("vim")), KeymapStyle::Vim);
        assert_eq!(style_from_config(&cfg("emacs")), KeymapStyle::Default);
        assert_eq!(
            style_from_config(&serde_json::json!({})),
            KeymapStyle::Default
        );
    }

    #[test]
    fn editor_vim_follows_the_style_unless_set() {
        let cfg = |style: &str, vim: serde_json::Value| {
            let c = serde_json::json!({ "app": { "keymap_style": style }, "ui": { "editor": { "vim": vim } } });
            editor_vim_from_config(&c)
        };
        assert!(cfg("vim", serde_json::Value::Null));
        assert!(!cfg("default", serde_json::Value::Null));
        assert!(!cfg("vim", false.into()) && cfg("default", true.into()));
        assert!(!editor_vim_from_config(&serde_json::json!({})));
    }

    #[test]
    fn vim_moves_ctrl_and_alt_keys_to_the_leader() {
        let none = BTreeMap::new();
        let (vim, _) = ActiveKeys::resolve(&none, KeymapStyle::Vim);
        assert_eq!(vim.label(&ToggleSidebar).as_deref(), Some("Space e"));
        assert_eq!(vim.label(&ShowBoard).as_deref(), Some("Space b"));
        assert_eq!(vim.label(&GoBack).as_deref(), Some("Space ["));
        assert_eq!(vim.label(&GoForward).as_deref(), Some("Space ]"));
        assert_eq!(vim.label(&Quit).as_deref(), Some("Ctrl+Q"));
        let (plain, _) = ActiveKeys::resolve(&none, KeymapStyle::Default);
        assert_eq!(plain.label(&ToggleSidebar).as_deref(), Some("Ctrl+B"));
        // An override still wins over the move.
        let raw = [("pabrica::ToggleSidebar".into(), "ctrl-shift-b".into())].into();
        let (vim, _) = ActiveKeys::resolve(&raw, KeymapStyle::Vim);
        assert_eq!(vim.label(&ToggleSidebar).as_deref(), Some("Ctrl+Shift+B"));
    }

    #[test]
    fn new_chat_is_ctrl_shift_j() {
        assert_eq!(shortcut_for(&NewChat).map(|s| s.keys), Some("ctrl-shift-j"));
    }

    #[test]
    fn keys_display_like_people_write_them() {
        assert_eq!(display_keys("ctrl-shift-n"), "Ctrl+Shift+N");
        assert_eq!(display_keys("alt-left"), "Alt+Left");
        assert_eq!(display_keys("?"), "?");
        assert_eq!(display_keys("escape"), "Esc");
        assert_eq!(display_keys("ctrl-1"), "Ctrl+1");
        assert_eq!(display_keys("space w h"), "Space w h");
        assert_eq!(display_keys("shift-n"), "N");
        assert_eq!(display_keys("space Q"), "Space Q");
    }
}
