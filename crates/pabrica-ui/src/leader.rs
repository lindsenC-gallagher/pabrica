//! Vim style's Space leader: a which-key menu in the bottom-right corner. The next key runs a
//! command or opens a group; Esc or any other key closes it.

use gpui::Keystroke;

use crate::keymap::SHORTCUTS;
use pabrica_core::Page;

/// What a leader key does.
#[derive(PartialEq)]
pub enum Do {
    /// Runs the action with this name, e.g. `pabrica::ShowBoard`.
    Run(&'static str),
    /// Opens a nested menu.
    Group(&'static [Entry]),
}

#[derive(PartialEq)]
pub struct Entry {
    pub key: &'static str,
    /// Shown in the menu; `None` takes the help text from `SHORTCUTS`.
    label: Option<&'static str>,
    pub does: Do,
    /// The one page this entry belongs to; `None` shows it everywhere.
    only: Option<Page>,
    /// It works, but the menu does not list it, as another entry shows the same.
    pub quiet: bool,
}

impl Entry {
    /// A group's name, a set label, or the shortcut table's help for the action.
    pub fn label(&self) -> &'static str {
        match (&self.does, self.label) {
            (_, Some(l)) => l,
            (Do::Run(name), None) => SHORTCUTS
                .iter()
                .find(|s| (s.action)().name() == *name)
                .map_or(name, |s| s.help),
            (Do::Group(_), None) => "",
        }
    }

    /// Whether the menu takes this entry on `page`. `m` stands for the page's own menu, so a
    /// page without one hides it, as is any group with nothing for this page.
    pub fn shows_on(&self, page: Page) -> bool {
        match self.does {
            Do::Group(_) if self.key == SCREEN => page_menu(page).is_some(),
            Do::Group(g) if !g.iter().any(|e| e.shows_on(page)) => false,
            _ => self.only.is_none_or(|p| p == page),
        }
    }

    /// The label inside the group `title`, without the group's name repeated.
    pub fn label_in(&self, title: &str) -> &'static str {
        let l = self.label();
        match l.strip_prefix(title) {
            Some("") => "All",
            Some(rest) => rest.strip_prefix(": ").unwrap_or(l),
            None => l,
        }
    }

    pub fn is_group(&self) -> bool {
        matches!(self.does, Do::Group(_))
    }
}

/// The key of the menu for the page or panel that has the keys.
pub const SCREEN: &str = "m";

const fn run(key: &'static str, action: &'static str) -> Entry {
    Entry {
        key,
        label: None,
        does: Do::Run(action),
        only: None,
        quiet: false,
    }
}

/// `e`, which works but is not listed.
const fn quiet(e: Entry) -> Entry {
    Entry { quiet: true, ..e }
}

const fn named(key: &'static str, label: &'static str, action: &'static str) -> Entry {
    Entry {
        key,
        label: Some(label),
        does: Do::Run(action),
        only: None,
        quiet: false,
    }
}

/// `e`, shown only on `page`.
const fn on(page: Page, e: Entry) -> Entry {
    Entry {
        only: Some(page),
        ..e
    }
}

const fn group(key: &'static str, label: &'static str, entries: &'static [Entry]) -> Entry {
    Entry {
        key,
        label: Some(label),
        does: Do::Group(entries),
        only: None,
        quiet: false,
    }
}

/// A menu row's height, and how wide a column is at least and at most, at the normal text size.
pub const ROW_H: f32 = 26.0;
const COL_W: (f32, f32) = (216.0, 320.0);

/// How many columns `count` entries need to fit in `w` x `h`, one if they can, and how wide each is.
pub fn columns(count: usize, w: f32, h: f32) -> (usize, f32) {
    let most = ((w / (COL_W.0 + 8.0)) as usize).max(1);
    let tall = |cols: usize| count.div_ceil(cols) as f32 * (ROW_H + 2.0);
    let cols = (1..most).find(|c| tall(*c) <= h).unwrap_or(most);
    let widest = if cols == 1 { COL_W.1 } else { 248.0 };
    (cols, (w / cols as f32 - 8.0).clamp(COL_W.0, widest))
}

/// The menu Space opens.
pub static ROOT: &[Entry] = &[
    run("/", "pabrica::OpenPalette"),
    run("a", "pabrica::AskClaude"),
    run("c", "pabrica::NewChat"),
    named("k", "Find a key", "pabrica::SearchKeys"),
    run("b", "pabrica::ShowBoard"),
    run("t", "pabrica::ShowTodo"),
    run("h", "pabrica::ShowHistory"),
    run("d", "pabrica::ShowDevops"),
    run("r", "pabrica::ShowRest"),
    run("l", "pabrica::ShowLogs"),
    run("T", "pabrica::ShowTimesheet"),
    run("p", "pabrica::ShowPrs"),
    run("s", "pabrica::ShowSettings"),
    group("n", "Notifications", FEED),
    named("q", "Pause or resume agents", "pabrica::ToggleQueue"),
    named("e", "Show or hide the sidebar", "pabrica::ToggleSidebar"),
    run("?", "pabrica::ToggleKeyHints"),
    run("[", "pabrica::GoBack"),
    named("]", "Forward", "pabrica::GoForward"),
    run("Q", "pabrica::Quit"),
    named("i", "Go to the web page", "pabrica::FocusWebPage"),
    run("u", "pabrica::UndoDelete"),
    named("U", "Unsaved text", "pabrica::ShowUnsaved"),
    // These are in `+windows`, and keep the short way too.
    quiet(run("P", "pabrica::ToggleModalDetail")),
    quiet(run("v", "pabrica::TogglePrPane")),
    quiet(run("x", "pabrica::CloseAppTab")),
    quiet(run("0", "pabrica::FocusSidebar")),
    on(Page::Board, named("N", "New row", "board::NewRow")),
    group("R", "Recent", RECENT),
    group("f", "Filter by", FILTER),
    group("w", "Windows", WINDOWS),
    group(SCREEN, "This screen", BOARD),
    group("z", "Zoom", ZOOM),
];

/// Panes, side panels and tabs: the same on every page. The keys are those of LazyVim's windows.
pub static WINDOWS: &[Entry] = &[
    named("h", "Go to the left pane", "pabrica::FocusPaneLeft"),
    named("l", "Go to the right pane", "pabrica::FocusPaneRight"),
    named("w", "Go to the next pane", "pabrica::FocusPaneNext"),
    named("q", "Close the side panel", "pabrica::CloseSidePanel"),
    quiet(run("d", "pabrica::CloseSidePanel")),
    named(
        "p",
        "Pin or float the side panel",
        "pabrica::TogglePinDetail",
    ),
    named("m", "Big view, or back", "pabrica::ToggleModalDetail"),
    named(">", "Wider", "pabrica::WidenPanel"),
    named("<", "Narrower", "pabrica::NarrowPanel"),
    named("e", "Show or hide the sidebar", "pabrica::ToggleSidebar"),
    named("v", "PR pane beside a web tab", "pabrica::TogglePrPane"),
    named("]", "Next tab", "pabrica::NextAppTab"),
    named("[", "Previous tab", "pabrica::PrevAppTab"),
    named("L", "Move the tab right", "pabrica::MoveAppTabRight"),
    named("H", "Move the tab left", "pabrica::MoveAppTabLeft"),
    named("x", "Close the tab", "pabrica::CloseAppTab"),
];

/// One key per sidebar notification button.
static FEED: &[Entry] = &[
    run("n", "pabrica::OpenFeed"),
    run("m", "pabrica::OpenMentions"),
    run("w", "pabrica::OpenWaiting"),
    run("p", "pabrica::OpenPrFeed"),
    run("o", "pabrica::OpenOtherFeed"),
    run("P", "pabrica::TogglePinFeed"),
];

static RECENT: &[Entry] = &[
    run("1", "pabrica::OpenRecent1"),
    run("2", "pabrica::OpenRecent2"),
    run("3", "pabrica::OpenRecent3"),
    run("4", "pabrica::OpenRecent4"),
    run("5", "pabrica::OpenRecent5"),
    run("6", "pabrica::OpenRecent6"),
    run("7", "pabrica::OpenRecent7"),
    run("8", "pabrica::OpenRecent8"),
    run("9", "pabrica::OpenRecent9"),
];

/// Board actions go to the focused board, so they work while the board grid has focus.
static BOARD: &[Entry] = &[
    // Shift+H switches tabs in vim style, so hold lives here.
    named("h", "Hold or release the row", "board::ToggleHold"),
    named("i", "Row info: every header line", "board::ShowRowInfo"),
    named(
        "w",
        "Open the task this card waits for",
        "board::OpenWaitingFor",
    ),
    named("/", "Filter by text", "board::FocusFilter"),
    named("n", "New row", "board::NewRow"),
    named("s", "Split the row", "board::SplitRow"),
    named("x", "Show or hide closed tasks", "board::ToggleClosed"),
    named("g", "Show or hide the graveyard", "board::ToggleGraveyard"),
    named("d", "Close the row", "board::CloseRow"),
    named("k", "Move the row up", "board::MoveRowUp"),
    named("j", "Move the row down", "board::MoveRowDown"),
    named("t", "Open a shell in the row's folder", "board::OpenShell"),
    named("r", "Refresh every row now", "board::RefreshAll"),
    named("u", "Update branch", "board::UpdateBranch"),
    named(
        "o",
        "Open the PR or work item in pabrica",
        "board::OpenHere",
    ),
];

static TODO: &[Entry] = &[
    named("n", "New todo", "todo::AddTodo"),
    named("e", "Edit", "todo::Edit"),
    named("x", "Done or not done", "todo::ToggleDone"),
    named("d", "Set a due date", "todo::SetDue"),
    named("r", "Add a reminder", "todo::AddReminder"),
    named("s", "Snooze", "todo::Snooze"),
    named("l", "Add a link", "todo::AddLink"),
    named("o", "Open the link", "todo::OpenLink"),
    named("g", "Links and diagrams in the todo", "todo::PickLink"),
    named("c", "Due date, reminders and links by key", "todo::Chips"),
    named("p", "Promote to a row", "todo::Promote"),
    named("u", "Undo", "todo::Undo"),
    named("/", "Filter", "todo::Filter"),
    named("D", "Show or hide done", "todo::ToggleDoneSection"),
];

static HISTORY: &[Entry] = &[
    named("o", "Open", "history::OpenInBrowser"),
    named("/", "Filter", "history::FocusFilter"),
    named("c", "Clear the filters", "history::ClearFilters"),
];

static PRS: &[Entry] = &[
    named("r", "Review the selected PR with Claude", "prs::ReviewPr"),
    named(
        "a",
        "Review every unreviewed PR with Claude",
        "prs::ReviewAllPrs",
    ),
];

static TIMESHEET: &[Entry] = &[
    named("o", "Read this week from Outlook", "timesheet::ReadOutlook"),
    named("s", "Sync tasks from OnePlan", "timesheet::SyncTasks"),
    named(
        "f",
        "Fill OnePlan, after you confirm",
        "timesheet::FillOneplan",
    ),
    named("t", "Give the event to a task", "timesheet::PickTask"),
    named(
        "a",
        "Always give events like this to the task",
        "timesheet::AlwaysThisTask",
    ),
    named(
        "u",
        "Undo my changes to the event",
        "timesheet::UndoMyChanges",
    ),
    named(
        "x",
        "Leave the event out, or ignore the task",
        "timesheet::LeaveOut",
    ),
    named(
        "d",
        "Day: normal, holiday or leave",
        "timesheet::NextDayType",
    ),
    named("k", "Move the task up", "timesheet::MoveTaskUp"),
    named("j", "Move the task down", "timesheet::MoveTaskDown"),
    named("[", "Week before", "timesheet::WeekBefore"),
    named("]", "Week after", "timesheet::WeekAfter"),
    named("0", "This week", "timesheet::ThisWeek"),
];

/// DevOps views, so the palette lists each as "DevOps: Logs" and `space m l` opens it.
static DEVOPS: &[Entry] = &[
    named("d", "Dashboards", "devops::ShowDashboards"),
    named("l", "Logs", "devops::ShowLogs"),
    named("a", "AWS", "devops::ShowAws"),
    named("k", "Kubernetes", "devops::ShowKubernetes"),
    named("p", "PagerDuty", "devops::ShowPagerduty"),
    named("s", "AWS sign-in", "devops::SignIn"),
    named("f", "Live logs, or follow the pod log", "devops::Follow"),
    named("y", "Copy CloudWatch link", "devops::CopyLink"),
    named(
        "t",
        "Pod table: j k move, Enter opens, l h expand",
        "devops::FocusTable",
    ),
];

/// `Space f`: what this page filters on. Every page leads with `/` for its text box and,
/// where it has more than one filter, `0` to clear them all.
static FILTER: &[Entry] = &[
    by(Page::Board, "/", "Text", "board::FocusFilter"),
    by(
        Page::Board,
        "m",
        "Assigned to me",
        "board::FilterAssignedToMe",
    ),
    by(Page::Board, "b", "Blocked on me", "board::FilterBlocked"),
    by(Page::Board, "p", "Has PR", "board::FilterHasPr"),
    by(Page::Board, "d", "Draft PR", "board::FilterDraftPr"),
    by(Page::Board, "s", "Has session", "board::FilterHasSession"),
    by(Page::Board, "r", "Reviewing", "board::FilterReviewing"),
    by(
        Page::Board,
        "a",
        "Claude answered",
        "board::FilterClaudeAnswered",
    ),
    by(Page::Board, "x", "Closed tasks", "board::ToggleClosed"),
    by(Page::Board, "g", "Graveyard", "board::ToggleGraveyard"),
    by(Page::Board, "0", "Clear", "board::ClearFilters"),
    by(Page::Todo, "/", "Text", "todo::Filter"),
    by(Page::Todo, "x", "Done todos", "todo::ToggleDoneSection"),
    by(Page::Todo, "0", "Clear", "todo::ClearFilter"),
    by(Page::History, "/", "Text", "history::FocusFilter"),
    by(Page::History, "r", "Rows", "history::Kind1"),
    by(Page::History, "t", "Tasks", "history::Kind2"),
    by(Page::History, "p", "PRs", "history::Kind3"),
    by(Page::History, "w", "Work items", "history::Kind4"),
    by(Page::History, "d", "Todos", "history::Kind5"),
    by(Page::History, "0", "Clear", "history::ClearFilters"),
    by(Page::Devops, "/", "Text", "devops::FocusFilter"),
    by(
        Page::Devops,
        "f",
        "Favourite pods or all",
        "devops::ToggleFavourites",
    ),
    by(Page::Settings, "/", "Text", "settings::FocusFilter"),
];

/// A `Space f` entry for `page`.
const fn by(page: Page, key: &'static str, label: &'static str, action: &'static str) -> Entry {
    on(page, named(key, label, action))
}

/// The page whose action `name` is, from its `m` menu or its `Space f` entries.
pub fn home(name: &str) -> Option<Page> {
    page_menus()
        .find(|(_, _, entries)| entries.iter().any(|e| e.action() == Some(name)))
        .map(|(p, _, _)| p)
        .or_else(|| {
            FILTER
                .iter()
                .find(|e| e.action() == Some(name))
                .and_then(|e| e.only)
        })
}

/// `Space f`'s entries on `page`, for the palette.
pub fn filter_menu(page: Page) -> impl Iterator<Item = &'static Entry> {
    FILTER.iter().filter(move |e| e.shows_on(page))
}

/// Every page menu, for the palette: page, name and entries.
pub fn page_menus() -> impl Iterator<Item = (pabrica_core::Page, &'static str, &'static [Entry])> {
    pabrica_core::Page::ALL
        .into_iter()
        .filter_map(|p| page_menu(p).map(|(name, e)| (p, name, e)))
}

impl Entry {
    /// The action this entry runs, if it is not a group.
    pub fn action(&self) -> Option<&'static str> {
        match self.does {
            Do::Run(n) => Some(n),
            Do::Group(_) => None,
        }
    }
}

/// The page's own menu, which `m` opens.
pub fn page_menu(page: pabrica_core::Page) -> Option<(&'static str, &'static [Entry])> {
    use pabrica_core::Page;
    match page {
        Page::Board => Some(("Board", BOARD)),
        Page::Todo => Some(("Todo", TODO)),
        Page::History => Some(("History", HISTORY)),
        Page::Devops => Some(("DevOps", DEVOPS)),
        Page::Timesheet => Some(("Timesheet", TIMESHEET)),
        Page::Prs => Some(("PRs", PRS)),
        _ => None,
    }
}

/// A side panel with the keys: its own menu takes `m` before the page's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Panel {
    Feed,
    Detail,
    Chat,
}

/// The `m` menu of a focused side panel.
pub fn panel_menu(panel: Panel) -> (&'static str, &'static [Entry]) {
    match panel {
        Panel::Feed => ("Notifications", FEED_KEYS),
        Panel::Detail => ("Detail", DETAIL),
        Panel::Chat => ("Ask Claude", CHAT),
    }
}

/// The `m` menu: the focused panel's, else the page's.
pub fn screen_menu(panel: Option<Panel>, page: Page) -> Option<(&'static str, &'static [Entry])> {
    panel.map(panel_menu).or_else(|| page_menu(page))
}

/// Feed actions go to the focused feed.
static FEED_KEYS: &[Entry] = &[
    named("o", "Open and mark read", "list::OpenSelected"),
    named("r", "Mark read", "list::MarkRead"),
    named("s", "Snooze", "list::SnoozeSelected"),
    named("x", "Dismiss", "list::DismissSelected"),
    named("A", "Mark all read", "list::MarkAllRead"),
    named("]", "Next tab", "list::NextTab"),
    named("[", "Previous tab", "list::PrevTab"),
    named("/", "Filter", "list::FocusFilter"),
];

static DETAIL: &[Entry] = &[
    run("o", "detail::OpenInBrowser"),
    run("O", "detail::OpenHere"),
    run("r", "detail::Refresh"),
    run("]", "detail::NextTab"),
    run("[", "detail::PrevTab"),
    run("y", "detail::Allow"),
    run("N", "detail::Deny"),
    run("R", "detail::FocusReply"),
    run("a", "detail::Approve"),
    run("b", "detail::SendBack"),
    run("M", "detail::Merge"),
    run("c", "detail::CloseTask"),
    run("C", "detail::Reopen"),
    run("s", "detail::StartTask"),
    run("t", "detail::TryAgain"),
    run("e", "detail::Edit"),
    run("f", "detail::Files"),
    run("g", "detail::Links"),
];

static CHAT: &[Entry] = &[
    named("i", "Type in the box", "chat::StartTyping"),
    run("c", "pabrica::NewChat"),
    named("m", "Next model", "chat::NextModel"),
    named("e", "Next effort", "chat::NextEffort"),
    named("g", "Links in the chat", "chat::PickLink"),
    named("/", "Search your chats", "chat::SearchChats"),
    named("s", "Stop the answer", "chat::StopAnswer"),
];

static ZOOM: &[Entry] = &[
    run("=", "pabrica::ZoomIn"),
    run("-", "pabrica::ZoomOut"),
    run("0", "pabrica::ZoomReset"),
];

/// The leader keys that run `action`, e.g. `space R 1`; `None` when the menu lacks it.
/// `+windows` does not count: it repeats keys that also work directly, such as Ctrl+Tab.
pub fn path(action: &str) -> Option<String> {
    fn find(menu: &'static [Entry], action: &str) -> Option<String> {
        menu.iter().find_map(|e| match e.does {
            Do::Run(n) if n == action => Some(e.key.to_owned()),
            Do::Group(g) if std::ptr::eq(g, WINDOWS) => None,
            Do::Group(g) => find(g, action).map(|rest| format!("{} {rest}", e.key)),
            Do::Run(_) => None,
        })
    }
    find(ROOT, action).map(|p| format!("space {p}"))
}

/// What a key in an open menu does.
#[derive(Debug, PartialEq)]
pub enum Step {
    Run(&'static str),
    Open(&'static str, &'static [Entry]),
    Close,
}

impl std::fmt::Debug for Entry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.key)
    }
}

/// The step `key` takes in `menu` on `page`; a key not listed there closes it.
pub fn step(menu: &'static [Entry], key: &str, page: Page) -> Step {
    match menu.iter().find(|e| e.key == key && e.shows_on(page)) {
        Some(
            e @ Entry {
                does: Do::Group(g), ..
            },
        ) => Step::Open(e.label(), g),
        Some(Entry {
            does: Do::Run(name),
            ..
        }) => Step::Run(name),
        None => Step::Close,
    }
}

/// The key as the menu lists it: the typed character, so Shift+/ is `?`. `None` for a lone
/// modifier, which leaves the menu open.
pub fn typed(ks: &Keystroke) -> Option<String> {
    if matches!(
        ks.key.as_str(),
        "shift" | "control" | "alt" | "platform" | "function"
    ) {
        return None;
    }
    let m = &ks.modifiers;
    if m.control || m.alt || m.platform || ks.key == "escape" {
        return Some(String::new());
    }
    Some(ks.key_char.clone().unwrap_or_else(|| ks.key.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(menu: &'static [Entry]) -> Vec<&'static str> {
        menu.iter()
            .flat_map(|e| match e.does {
                Do::Run(n) => vec![n],
                Do::Group(g) => names(g),
            })
            .collect()
    }

    #[test]
    fn every_devops_view_is_in_the_page_menu_and_so_the_palette() {
        let (name, entries) = page_menu(pabrica_core::Page::Devops).unwrap();
        assert_eq!(name, "DevOps");
        let labels: Vec<_> = entries.iter().map(|e| e.label()).collect();
        let views: Vec<_> = pabrica_core::DevopsView::ALL
            .iter()
            .map(|v| v.label())
            .collect();
        assert_eq!(labels[..views.len()], views[..], "the views first");
        assert_eq!(
            labels[views.len()..],
            [
                "AWS sign-in",
                "Live logs, or follow the pod log",
                "Copy CloudWatch link",
                "Pod table: j k move, Enter opens, l h expand"
            ]
        );
    }

    #[test]
    fn keys_are_unique_in_each_menu_on_each_page() {
        fn check(menu: &'static [Entry], page: Page) {
            let mut seen = std::collections::HashSet::new();
            for e in menu.iter().filter(|e| e.shows_on(page)) {
                assert!(seen.insert(e.key), "{} twice on {page:?}", e.key);
                if let Do::Group(g) = e.does {
                    check(g, page);
                }
            }
        }
        for page in Page::ALL {
            check(ROOT, page);
        }
    }

    #[test]
    fn space_f_opens_filter_by_and_every_page_answers_slash_and_0() {
        for page in Page::ALL {
            let Step::Open(title, menu) = step(ROOT, "f", page) else {
                assert!(filter_menu(page).next().is_none(), "{page:?} hides f");
                continue;
            };
            assert_eq!(title, "Filter by");
            let Step::Run(text) = step(menu, "/", page) else {
                panic!("{page:?} has no f /");
            };
            assert!(text.contains("Filter"), "{page:?}: {text}");
            let many = filter_menu(page).count() > 2;
            assert_eq!(
                matches!(step(menu, "0", page), Step::Run(_)),
                many,
                "{page:?}: 0 clears where there is more than one filter"
            );
            for e in filter_menu(page) {
                assert_eq!(home(e.action().unwrap()), Some(page), "{}", e.key);
            }
        }
        let Step::Open(_, f) = step(ROOT, "f", Page::Board) else {
            panic!("the board filters");
        };
        assert_eq!(step(f, "p", Page::Board), Step::Run("board::FilterHasPr"));
        assert_eq!(
            step(f, "p", Page::Todo),
            Step::Close,
            "a board key elsewhere"
        );
        assert_eq!(home("board::NewRow"), Some(Page::Board));
        assert_eq!(home("pabrica::ShowBoard"), None);
    }

    #[test]
    fn every_app_command_comes_from_the_shortcut_table() {
        for n in names(ROOT)
            .into_iter()
            .filter(|n| n.starts_with("pabrica::"))
        {
            assert!(
                (SHORTCUTS.iter().chain(crate::keymap::VIM_SHORTCUTS))
                    .any(|s| (s.action)().name() == n),
                "{n} has no shortcut"
            );
        }
        assert_eq!(ROOT[1].label(), "Ask Claude");
    }

    #[test]
    fn m_takes_the_focused_panel_s_menu_before_the_page_s() {
        assert_eq!(screen_menu(None, Page::Board).map(|m| m.0), Some("Board"));
        assert_eq!(
            screen_menu(Some(Panel::Feed), Page::Board).map(|m| m.0),
            Some("Notifications")
        );
        assert_eq!(
            screen_menu(Some(Panel::Chat), Page::Settings).map(|m| m.0),
            Some("Ask Claude")
        );
        assert_eq!(screen_menu(None, Page::Settings), None);
        for p in [Panel::Feed, Panel::Detail, Panel::Chat] {
            for e in panel_menu(p).1 {
                let name = e.action().unwrap_or_default();
                assert_ne!(e.label(), name, "{name} needs a label or a shortcut");
            }
        }
    }

    #[test]
    fn a_key_runs_opens_or_closes() {
        assert_eq!(
            step(ROOT, "b", Page::Board),
            Step::Run("pabrica::ShowBoard")
        );
        let Step::Open(title, zoom) = step(ROOT, "z", Page::Board) else {
            panic!("z is a group");
        };
        assert_eq!(title, "Zoom");
        assert_eq!(
            step(zoom, "0", Page::Board),
            Step::Run("pabrica::ZoomReset")
        );
        assert_eq!(step(ROOT, "p", Page::Board), Step::Run("pabrica::ShowPrs"));
        assert_eq!(step(ROOT, "r", Page::Board), Step::Run("pabrica::ShowRest"));
        assert_eq!(step(ROOT, "%", Page::Board), Step::Close);
        assert_eq!(step(ROOT, "", Page::Board), Step::Close);
    }

    #[test]
    fn board_keys_show_and_work_only_on_the_board() {
        assert_eq!(step(ROOT, "N", Page::Board), Step::Run("board::NewRow"));
        assert_eq!(step(ROOT, "N", Page::Todo), Step::Close);
        let of = |k: &str| ROOT.iter().find(|e| e.key == k).unwrap();
        assert!(of("m").shows_on(Page::Todo) && !of("m").shows_on(Page::Settings));
        assert!(Page::ALL.into_iter().all(|p| of("w").shows_on(p)));
    }

    #[test]
    fn a_group_s_entries_do_not_repeat_its_name() {
        let label = |k: &str| {
            FEED.iter()
                .find(|e| e.key == k)
                .unwrap()
                .label_in("Notifications")
        };
        assert_eq!(label("n"), "All");
        assert_eq!(label("m"), "mentions");
        assert_eq!(
            ZOOM[0].label_in("Zoom"),
            ZOOM[0].label(),
            "nothing to strip"
        );
    }

    #[test]
    fn moved_keys_point_at_their_leader_entry() {
        for m in crate::keymap::VIM_MOVED {
            let mut menu = ROOT;
            let mut last = Step::Close;
            for k in m.leader.split(' ').skip(1) {
                last = step(menu, k, Page::Board);
                if let Step::Open(_, g) = last {
                    menu = g;
                }
            }
            assert_eq!(last, Step::Run(m.action), "{}", m.leader);
        }
    }

    #[test]
    fn a_short_menu_is_one_column_and_a_long_one_takes_more() {
        assert_eq!(columns(16, 1800., 900.).0, 1);
        assert_eq!(columns(30, 1000., 460.).0, 2);
        assert!(columns(30, 1000., 460.).1 <= COL_W.1);
    }

    #[test]
    fn typed_keys_use_the_character() {
        let ks = |s: &'static str| Keystroke::parse(s).unwrap();
        assert_eq!(typed(&ks("b")).as_deref(), Some("b"));
        assert_eq!(typed(&ks("shift")), None);
        assert_eq!(typed(&ks("escape")).as_deref(), Some(""));
        assert_eq!(typed(&ks("ctrl-b")).as_deref(), Some(""));
        let question = Keystroke {
            key_char: Some("?".into()),
            ..ks("shift-/")
        };
        assert_eq!(typed(&question).as_deref(), Some("?"));
    }
}
