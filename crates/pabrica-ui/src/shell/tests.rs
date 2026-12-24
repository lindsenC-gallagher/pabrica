use pabrica_core::{RowId, TodoId};

use super::*;

#[test]
fn a_confirm_is_my_question_or_says_who_asks_and_never_shows_backticks() {
    let t = panels::confirm_text("Merge \"Fix login\"?\nChecks: all pass", "pr.merge", true);
    assert_eq!((t.yes, t.no), ("Merge", "Cancel"));
    assert_eq!(t.head, "Merge \"Fix login\"?");
    assert_eq!(
        t.body, "Checks: all pass",
        "no command name on my own question"
    );
    let ask = "An API client wants to change your settings\nui.x: 1 -> 2";
    let t = panels::confirm_text(ask, "config.patch", false);
    assert_eq!((t.yes, t.no), ("Allow once", "Deny"));
    assert_eq!(t.head, "An API client wants to change your settings");
    assert_eq!(t.body, "ui.x: 1 -> 2");
    assert_eq!(t.command.as_deref(), Some("Command: config.patch"));
}
use crate::detail::DETAIL_MIN_W;

fn row(id: &str) -> Route {
    Route::Entity(EntityRef::Row(RowId::from(id)))
}

#[test]
fn pr_urls_become_pr_refs_and_the_first_entity_is_the_focus() {
    let pr = pr_from_url("https://github.com/o/r/pull/482/files?w=1").unwrap();
    assert_eq!(
        (pr.provider.0.as_str(), pr.repo.as_str(), pr.number),
        ("github:github.com", "o/r", 482)
    );
    assert!(pr_from_url("https://github.com/o/r/issues/3").is_none());
    let mut ctx = ScreenContext::page_only(Page::Board);
    add_focus(
        &mut ctx,
        vec![EntityRef::Pr(pr.clone()), EntityRef::Row(RowId::from("r1"))],
    );
    assert_eq!(ctx.focus, Some(EntityRef::Pr(pr)));
    assert_eq!(ctx.selection.len(), 1);
    assert!(
        ctx.summary.contains("Looking at Pull request"),
        "{}",
        ctx.summary
    );
}

#[test]
fn back_and_forward_walk_the_stack() {
    let mut nav = NavStack::default();
    nav.push(Route::Board);
    nav.push(row("r1"));
    nav.push(Route::Todo);
    assert_eq!(nav.back(), Some(&row("r1")));
    assert_eq!(nav.back(), Some(&Route::Board));
    assert_eq!(nav.back(), None);
    assert_eq!(nav.forward(), Some(&row("r1")));
    // Opening something new from the middle drops the forward entries.
    nav.push(Route::History);
    assert_eq!(nav.forward(), None);
    assert_eq!(nav.back(), Some(&row("r1")));
    assert_eq!(nav.back(), Some(&Route::Board));
}

#[test]
fn repeated_route_is_not_pushed_twice() {
    let mut nav = NavStack::default();
    nav.push(Route::Board);
    nav.push(Route::Board);
    assert_eq!(nav.back(), None);
}

#[test]
fn routes_pick_their_page() {
    for v in [None, Some(pabrica_core::DevopsView::Pagerduty)] {
        assert_eq!(page_of(&Route::Devops(v)), Page::Devops);
    }
    assert_eq!(
        page_of(&Route::Settings(Some("agents".into()))),
        Page::Settings
    );
    assert_eq!(
        page_of(&Route::Entity(EntityRef::Todo(TodoId::from("t1")))),
        Page::Todo
    );
    assert_eq!(page_of(&row("r1")), Page::Board);
}

#[test]
fn opening_a_right_panel_closes_the_other_two() {
    let others: Vec<_> = RightPanel::Chat.others().collect();
    assert_eq!(others, [RightPanel::Detail, RightPanel::Feed]);
    assert!(RightPanel::ALL.iter().all(|p| p.others().count() == 2));
}

#[test]
fn side_panels_overlay_rather_than_squeeze_the_board() {
    // 1400 px window, sidebar open: 1148 px for the page and panels.
    let avail = 1148.0;
    assert_eq!(docked(avail, 0.0, &[420.0]), [true], "chat alone docks");
    assert_eq!(
        docked(avail, DETAIL_MIN_W, &[420.0]),
        [false],
        "chat overlays the detail pane"
    );
    assert_eq!(docked(avail, 0.0, &[380.0, 420.0]), [true, false]);
    // On a wide screen both fit beside a detail pane and the board keeps its minimum.
    assert_eq!(docked(2400.0, DETAIL_MIN_W, &[380.0, 420.0]), [true, true]);
}

#[test]
fn closing_a_web_tab_picks_the_next_like_a_browser() {
    // Closing the shown tab shows its right neighbour, or the left one at the end.
    assert_eq!(after_close(Some(1), 1, 2), Some(1));
    assert_eq!(after_close(Some(2), 2, 2), Some(1));
    // Closing the last tab shows the app.
    assert_eq!(after_close(Some(0), 0, 0), None);
    // Closing another tab keeps the shown one.
    assert_eq!(after_close(Some(2), 0, 2), Some(1));
    assert_eq!(after_close(Some(0), 1, 1), Some(0));
    assert_eq!(after_close(None, 0, 1), None);
}

#[test]
fn ctrl_tab_steps_through_the_app_and_its_tabs_and_wraps() {
    // Slots: the app (None), then tabs 0 and 1.
    assert_eq!(step_slot(0, 3, true), Some(0));
    assert_eq!(step_slot(2, 3, true), None);
    assert_eq!(step_slot(0, 3, false), Some(1));
    assert_eq!(step_slot(0, 1, true), None);
}

#[test]
fn pane_moves_stop_at_the_ends_and_cycle_wraps() {
    use Pane::*;
    assert_eq!(pane_move(Page, PaneStep::Left, true), Sidebar);
    assert_eq!(pane_move(Sidebar, PaneStep::Left, true), Sidebar);
    assert_eq!(pane_move(Page, PaneStep::Right, true), Right);
    assert_eq!(pane_move(Page, PaneStep::Right, false), Page);
    assert_eq!(pane_move(Right, PaneStep::Next, true), Sidebar);
    assert_eq!(pane_move(Sidebar, PaneStep::Prev, false), Page);
    assert_eq!(pane_move(Sidebar, PaneStep::Next, false), Page);
}

#[test]
fn starts_minimised_only_from_the_login_entry_with_the_switch_on() {
    let on = serde_json::json!({ "app": { "start_minimised": true } });
    let args = |a: &[&str]| {
        a.iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .into_iter()
    };
    assert!(start_minimised(&on, args(&["pabrica", AT_LOGIN])));
    assert!(!start_minimised(&on, args(&["pabrica"])));
    let off = serde_json::json!({ "app": { "start_minimised": false } });
    assert!(!start_minimised(&off, args(&["pabrica", AT_LOGIN])));
}

#[test]
fn start_page_reads_app_default_page() {
    let cfg = |v: &str| serde_json::json!({ "app": { "default_page": v } });
    assert_eq!(start_page(&cfg("todo")), Page::Todo);
    assert_eq!(start_page(&cfg("board")), Page::Board);
    assert_eq!(start_page(&cfg("nonsense")), Page::Board);
    assert_eq!(start_page(&serde_json::json!({})), Page::Board);
}

#[test]
fn screen_context_names_the_open_item() {
    let e = EntityRef::Row(RowId::from("r1"));
    let ctx = screen_context(Page::Board, Some(&e));
    assert_eq!(ctx.focus, Some(e));
    assert_eq!(ctx.summary, "Board, Row r1");
    assert_eq!(screen_context(Page::Todo, None).summary, "Todo");
}

/// A rename must not leave a dead name in the list that says what the API may run.
#[test]
fn every_socket_action_is_registered() {
    let app = gpui::TestAppContext::single();
    app.update(|cx| {
        let names = cx.all_action_names();
        for name in pabrica_core::SOCKET_ACTIONS {
            assert!(names.contains(name), "{name} is not an action");
        }
    });
}

/// Every action of ours is marked: open to the API (`SOCKET_ACTIONS`) or for the window only.
/// Added an action? Put it in one list. Unmarked, the API refuses it, and this test fails.
#[test]
fn every_action_is_marked_for_the_api_or_the_window() {
    const WINDOW_ONLY: &[&str] = &[
        "board::Allow",
        "board::CloseRow",
        "board::CloseTask",
        "board::HandBack",
        "board::Deny",
        "board::MoveRowDown",
        "board::MoveRowUp",
        "board::MoveTaskDown",
        "board::MoveTaskUp",
        "board::OpenHere",
        "board::OpenInBrowser",
        "board::OpenInSystemBrowser",
        "board::OpenShell",
        "board::Reassign",
        "board::ReopenTask",
        "board::SplitRow",
        "board::StartTask",
        "board::ToggleHold",
        "board::ToggleYolo",
        "detail::ToggleYolo",
        "board::UpdateBranch",
        "caret::Yank",
        "caret::WordEnd",
        "caret::WordPrev",
        "chat::NextEffort",
        "chat::NextModel",
        "chat::AllowCall",
        "chat::DenyCall",
        "chat::PostDraft",
        "chat::PlainWords",
        "chat::RejectDraft",
        "chat::CopyMessage",
        // It starts an agent.
        "board::TryAgain",
        "board::ResumeQueue",
        "chat::OpenLinkOutside",
        "chat::ToggleContext",
        // Enter on the chat's cursor: it opens a link there.
        "chat::StartTyping",
        "demo::OpenDemoControls",
        "detail::Allow",
        "detail::HandBack",
        "detail::CloseRow",
        "detail::Assign",
        "detail::TakeOver",
        "detail::NotYet",
        "detail::WaitsOn",
        "detail::DropText",
        "detail::AcceptDecision",
        "detail::CheckDescription",
        "detail::CheckWorkItem",
        "detail::Summarise",
        "detail::Review",
        "detail::SummaryPage",
        "detail::DraftComment",
        "detail::PickFinding",
        "detail::DraftReply",
        "detail::DropNote",
        "devops::NewPrometheus",
        "devops::OpenFolder",
        "devops::OpenPagerduty",
        "devops::PickRange",
        "devops::PickRefresh",
        "logs::OpenLine",
        "logs::TickRow",
        "logs::PickValue",
        "logs::StarRow",
        "logs::ToList",
        "devops::OpenTrace",
        "devops::PodDetails",
        "devops::PickTrace",
        "devops::CopyLink",
        "devops::RunNext",
        "devops::OpenAsk",
        "devops::SortBy",
        "devops::StarRow",
        "devops::PickChartLine",
        "devops::ToggleChartLine",
        "detail::Approve",
        "detail::Close",
        "detail::CloseTask",
        "detail::Deny",
        "detail::Edit",
        "detail::Files",
        "detail::LeaveInput",
        "detail::Merge",
        "detail::OpenHere",
        "detail::OpenInBrowser",
        "detail::OpenInSystemBrowser",
        "detail::OpenShell",
        "detail::Reopen",
        "detail::SendBack",
        "detail::StartOver",
        "detail::StartTask",
        "detail::TryAgain",
        "devops::AckIncident",
        "devops::DeleteDashboard",
        "devops::NewDashboard",
        "devops::NextEnv",
        "devops::NextRegion",
        "devops::NextTab",
        "devops::OpenColumns",
        "devops::PrevEnv",
        "devops::PrevRegion",
        "devops::PrevTab",
        "devops::ResolveIncident",
        "devops::SaveToDashboard",
        "devops::SignIn",
        "devops::ToggleFavourites",
        "devops::TogglePodDock",
        "files::CloseFile",
        "files::DeleteUnsaved",
        "files::FindHere",
        "files::FindInFiles",
        "files::FindReferences",
        "files::LeaveUnsaved",
        "files::NextProblem",
        "files::NextTab",
        "files::MoveTabLeft",
        "files::MoveTabRight",
        "files::PeekDefinition",
        "files::CloseReferences",
        "files::PrevProblem",
        "files::PrevTab",
        "files::QuickOpen",
        "files::QuickPick",
        "files::SaveFile",
        "files::SymbolInFile",
        "files::SymbolInRepo",
        "files::ToggleChanges",
        "files::PickChanged",
        "files::PickReference",
        "files::ToggleMinimap",
        "files::ToggleOutline",
        "files::ToggleWrap",
        "files::TreeOpen",
        "files::UseUnsaved",
        "history::ClearAll",
        "history::ClearOld",
        "history::Open",
        "history::OpenInBrowser",
        "history::OpenInSystemBrowser",
        "history::CopyLink",
        "links::Open",
        "list::MoveDown",
        "list::MoveUp",
        "list::TogglePin",
        "logs::AskAboutLog",
        "logs::CopyLines",
        "logs::MoveTabLeft",
        "logs::MoveTabRight",
        "logs::OpenConsole",
        "logs::OpenFile",
        "logs::PickRecent",
        "logs::Read",
        // It writes a file.
        "logs::SaveShownToFile",
        "logs::SelectDown",
        "logs::SelectUp",
        "pabrica::AskAbout",
        "pabrica::AskText",
        "pabrica::CloseAppTab",
        "pabrica::CloseSidePanel",
        "pabrica::SearchKeys",
        "pabrica::Leader",
        "pabrica::MoveAppTabLeft",
        "pabrica::MoveAppTabRight",
        "pabrica::NarrowPanel",
        "pabrica::OpenPageInBrowser",
        "pabrica::HideNotice",
        "pabrica::PressNotice",
        "pabrica::RestoreBackup",
        "pabrica::ToggleModalDetail",
        "pabrica::TogglePinDetail",
        "pabrica::TogglePinFeed",
        "pabrica::TogglePrPane",
        "pabrica::ToggleWebKeys",
        "pabrica::ToggleSidebar",
        // It shows text that can hold a secret.
        "pabrica::ShowUnsaved",
        "pabrica::UndoDelete",
        "pabrica::WidenPanel",
        "pabrica::FoldPinned",
        "pabrica::FoldRecent",
        "pabrica::FoldAgents",
        "pabrica::TallerAgents",
        "pabrica::ShorterAgents",
        "pabrica::FitAgents",
        "pabrica::ZoomIn",
        "pabrica::ZoomOut",
        "pabrica::ZoomReset",
        "pabrica::EditorZoomIn",
        "pabrica::EditorZoomOut",
        "pabrica::EditorZoomReset",
        "palette::Open",
        "prs::ReviewAllPrs",
        "prs::ReviewPr",
        "rest::CopyBody",
        "rest::Discard",
        "rest::MakeSecret",
        "rest::Save",
        "rest::Send",
        "snooze_picker::Pick",
        "timesheet::AlwaysThisTask",
        "timesheet::ConfirmFill",
        // Enter: it picks the task under the cursor.
        "timesheet::EditHours",
        "timesheet::FillOneplan",
        "timesheet::LeaveOut",
        "timesheet::MoveTaskDown",
        "timesheet::MoveTaskUp",
        "timesheet::NextDayType",
        "timesheet::OpenOneplan",
        "timesheet::OpenOutlook",
        // It writes a file.
        "timesheet::NewRules",
        "timesheet::ReadOutlook",
        "timesheet::SyncTasks",
        "timesheet::UndoMyChanges",
        "stray::Close",
        "stray::Copy",
        "stray::Delete",
        "stray::Next",
        "stray::Prev",
        "todo::DropDate",
        "todo::ChipOpen",
        "todo::ChipRemove",
        "todo::Delete",
        "todo::OpenLink",
        "todo::CopyTitle",
        "todo::Undo",
    ];
    let space = |name: &str| name.split("::").next().unwrap_or_default().to_owned();
    let marked = || pabrica_core::SOCKET_ACTIONS.iter().chain(WINDOW_ONLY);
    let ours: std::collections::HashSet<_> = marked().map(|n| space(n)).collect();
    let app = gpui::TestAppContext::single();
    app.update(|cx| {
        let names = cx.all_action_names();
        for name in names.iter().filter(|n| ours.contains(&space(n))) {
            let times = marked().filter(|m| *m == name).count();
            assert_eq!(
                times, 1,
                "{name} must be in one list, SOCKET_ACTIONS or WINDOW_ONLY"
            );
        }
        for name in WINDOW_ONLY {
            assert!(names.contains(name), "{name} is not an action");
        }
    });
}
