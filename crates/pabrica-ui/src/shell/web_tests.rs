//! Web tabs with their side panels, in a window at the smallest size.

use gpui::VisualTestContext;

use super::keyboard_tests::{big_stack, open, settle};
use super::*;

const URL: &str = "https://github.com/acme/app/pull/482";

/// The smallest window with a web tab on `URL`; its native view does not start in tests.
fn with_tab(f: impl FnOnce(Entity<Workspace>, &mut VisualTestContext) + Send + 'static) {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let (ws, cx) = open(&mut app);
        cx.update(|_, cx| cx.set_global(crate::webview::KeepTabs));
        cx.simulate_resize(gpui::size(gpui::px(1100.), gpui::px(700.)));
        ws.update_in(cx, |w, window, cx| w.open_web(URL.into(), window, cx));
        settle(cx);
        f(ws, cx)
    });
}

#[test]
fn ask_claude_opens_beside_a_web_tab_about_its_pr_and_never_covers_the_page() {
    with_tab(|ws, cx| {
        for pinned in [true, false] {
            cx.update(|_, cx| panel::update(cx, |p| p.detail.pinned = pinned));
            let button = cx.debug_bounds("web-ask").expect("the toolbar button");
            cx.simulate_click(button.center(), gpui::Modifiers::none());
            settle(cx);
            let (chat, page) = (
                cx.debug_bounds("side-panel").expect("the chat"),
                cx.debug_bounds("web-page").expect("the page"),
            );
            assert!(page.right() <= chat.left(), "{page:?} under {chat:?}");
            assert!(page.size.width >= px(PAGE_MIN_W), "{page:?}");
            assert!(chat.right() <= px(1100.), "{chat:?}");
            ws.read_with(cx, |w, cx| {
                assert!(w.chat_open);
                let pane = w.shown_web(cx).expect("the tab");
                assert!(pane.read(cx).is_shown(), "the native page is not hidden");
                let focus = w.screen(cx).focus;
                assert_eq!(focus, pr_from_url(URL).map(EntityRef::Pr));
            });
            // The key in the page closes it, opens it and closes it again.
            for open in [false, true, false] {
                cx.update(|_, cx| crate::webview::run_app("pabrica::AskClaude", true, cx));
                settle(cx);
                assert_eq!(ws.read_with(cx, |w, _| w.chat_open), open);
            }
        }
    });
}

const PR: &str = "https://github.com/example/doors/pull/42";

fn at(name: &'static str, cx: &mut VisualTestContext) -> gpui::Bounds<gpui::Pixels> {
    cx.debug_bounds(name).unwrap_or_else(|| panic!("no {name}"))
}

fn click(name: &'static str, cx: &mut VisualTestContext) {
    let place = at(name, cx).center();
    cx.simulate_click(place, gpui::Modifiers::none());
}

fn go_to(ws: &Entity<Workspace>, url: &str, cx: &mut VisualTestContext) {
    let pane = ws.read_with(cx, |w, cx| w.shown_web(cx)).expect("the tab");
    pane.update_in(cx, |p, window, cx| p.move_to(url, window, cx));
    settle(cx);
}

fn shown_target(
    ws: &Entity<Workspace>,
    cx: &mut VisualTestContext,
) -> Option<crate::detail::DetailTarget> {
    ws.read_with(cx, |w, cx| Some(w.pr_beside(cx)?.read(cx).target().clone()))
}

#[test]
fn a_pr_tab_shows_our_pane_and_follows_the_page_until_it_is_closed() {
    with_tab(|ws, cx| {
        let target = |url: &str| pr_from_url(url).map(crate::detail::DetailTarget::Pr);
        go_to(&ws, PR, cx);
        assert_eq!(shown_target(&ws, cx), target(PR), "it opens by itself");
        let (page, pane) = (at("web-page", cx), at("pr-pane", cx));
        assert!(page.right() <= pane.left() && page.size.width >= px(PAGE_MIN_W));
        let kept = ws.read_with(cx, |w, cx| w.pr_beside(cx).unwrap().entity_id());
        go_to(&ws, &format!("{PR}/files?w=1"), cx);
        let now = ws.read_with(cx, |w, cx| w.pr_beside(cx).unwrap().entity_id());
        assert_eq!(now, kept, "another tab of the same PR keeps the pane");
        go_to(&ws, URL, cx);
        assert_eq!(shown_target(&ws, cx), target(URL), "a link to another PR");
        for away in [
            "https://github.com/example/doors/pulls",
            "https://example.org/o/r/pull/42",
        ] {
            go_to(&ws, away, cx);
            assert_eq!(shown_target(&ws, cx), None, "{away}");
            assert!(ws.read_with(cx, |w, _| w.pr_panes.is_empty()));
        }
        // The button closes it for this PR and the next one, and opens it again.
        go_to(&ws, PR, cx);
        for open in [false, true] {
            click("web-pr", cx);
            settle(cx);
            assert_eq!(shown_target(&ws, cx).is_some(), open);
            go_to(&ws, URL, cx);
            assert_eq!(shown_target(&ws, cx).is_some(), open, "the next PR");
            go_to(&ws, PR, cx);
        }
    });
}

#[test]
fn the_button_on_a_thread_shows_it_in_the_pane_and_the_page_keeps_the_keys() {
    with_tab(|ws, cx| {
        go_to(&ws, PR, cx);
        click("web-pr", cx);
        settle(cx);
        assert_eq!(shown_target(&ws, cx), None, "closed by me");
        let page = ws.read_with(cx, |w, cx| w.shown_web(cx)).unwrap();
        let sent = crate::webview::PageMessage::Thread(29);
        page.update(cx, |p, cx| p.on_page(sent, cx));
        settle(cx);
        let pane = ws.read_with(cx, |w, cx| w.pr_beside(cx)).expect("the pane");
        // The PR loads after the click.
        let threads: Vec<_> = (0..30)
            .map(|n| {
                serde_json::json!({ "id": format!("T{n}"), "path": "a.rs", "line": n,
                    "resolved": false, "comments": [{ "id": "c", "author": "sam",
                    "body_md": "please fix", "created_at": "2026-12-24T00:00:00Z",
                    "url": format!("{PR}#discussion_r{n}") }] })
            })
            .collect();
        let snapshot = pabrica_core::fixtures::FakeState::sample().prs[0].clone();
        let pr = serde_json::json!({ "snapshot": snapshot, "author": "lee", "body_md": "",
            "checks": [], "comments": [], "threads": threads });
        pane.update(cx, |p, cx| {
            p.show_threads(serde_json::from_value(pr).unwrap(), cx)
        });
        settle(cx);
        settle(cx);
        let here = pane.read_with(cx, |p, _| p.thread_here());
        assert_eq!(here, Some(29));
        let keys = cx.update(|w, cx| pane.focus_handle(cx).contains_focused(w, cx));
        assert!(!keys, "typing in the page never runs a key of the pane");
    });
}

#[test]
fn the_pr_pane_key_opens_it_then_enters_it_then_closes_it() {
    with_tab(|ws, cx| {
        go_to(&ws, PR, cx);
        let has_keys = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                let pane = ws.read(cx).pr_beside(cx)?;
                Some(pane.focus_handle(cx).contains_focused(window, cx))
            })
        };
        assert_eq!(has_keys(cx), Some(false), "the page keeps the keys");
        let press = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| crate::webview::run_app("pabrica::TogglePrPane", true, cx));
            settle(cx);
        };
        press(cx);
        assert_eq!(has_keys(cx), Some(true), "into the open pane");
        press(cx);
        assert_eq!(has_keys(cx), None, "closed");
        cx.simulate_keystrokes("space v");
        settle(cx);
        assert_eq!(has_keys(cx), Some(true), "the leader opens it again");
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert_eq!(has_keys(cx), None, "Esc closes it");
    });
}

#[test]
fn the_keys_menu_opens_and_closes_by_key_from_the_page_and_the_toolbar() {
    use crate::webview::PAGE_HAS_KEYS;
    with_tab(|ws, cx| {
        use crate::keymap::KeymapStyle;
        for style in [KeymapStyle::Vim, KeymapStyle::Default] {
            cx.update(|_, cx| crate::keymap::apply(&Default::default(), style, cx));
            settle(cx);
            // `debug_bounds` keeps the place of a menu that is gone, so ask the pane.
            let open = |cx: &mut VisualTestContext| {
                ws.read_with(cx, |w, cx| {
                    w.shown_web(cx).unwrap().read(cx).keys_menu_open()
                })
            };
            let focused = |cx: &mut VisualTestContext| cx.update(|w, cx| w.focused(cx));
            PAGE_HAS_KEYS.set(false);
            let before = focused(cx);
            cx.update(|_, cx| crate::webview::run_app("pabrica::ToggleWebKeys", true, cx));
            settle(cx);
            assert!(open(cx) && !PAGE_HAS_KEYS.get(), "{style:?}");
            assert_ne!(focused(cx), before, "the menu has the keys");
            assert!(cx.debug_bounds("web-keys-menu").is_some());
            cx.simulate_keystrokes("escape");
            settle(cx);
            assert!(!open(cx) && PAGE_HAS_KEYS.get(), "Esc, {style:?}");

            // The app has the keys: the same key opens it, and closes it from inside.
            PAGE_HAS_KEYS.set(false);
            cx.simulate_keystrokes("ctrl-alt-k");
            settle(cx);
            assert!(open(cx) && !PAGE_HAS_KEYS.get(), "{style:?}");
            cx.simulate_keystrokes("ctrl-alt-k");
            settle(cx);
            assert!(!open(cx) && PAGE_HAS_KEYS.get(), "{style:?}");

            // From the address box too, and a click on the button still works.
            click("web-address", cx);
            settle(cx);
            cx.simulate_keystrokes("ctrl-alt-k");
            settle(cx);
            assert!(open(cx), "from the address box, {style:?}");
            cx.simulate_keystrokes("escape");
            settle(cx);
            assert!(!open(cx));
            click("web-keys", cx);
            settle(cx);
            assert!(open(cx));
            PAGE_HAS_KEYS.set(false);
            let page = at("web-page", cx);
            cx.simulate_click(page.center(), gpui::Modifiers::none());
            settle(cx);
            assert!(!open(cx) && !PAGE_HAS_KEYS.get(), "a click, {style:?}");
        }
    });
}

#[test]
fn page_pr_pane_and_chat_all_fit_at_1100_and_stand_side_by_side_when_wide() {
    with_tab(|ws, cx| {
        go_to(&ws, PR, cx);
        click("web-ask", cx);
        settle(cx);
        let (page, pane, chat) = (
            at("web-page", cx),
            at("pr-pane", cx),
            at("under-pr-pane", cx),
        );
        assert!(page.size.width >= px(PAGE_MIN_W), "{page:?}");
        assert!(page.right() <= pane.left() && pane.right() <= px(1100.));
        let own = ws.read_with(cx, |w, cx| w.pr_beside(cx).unwrap());
        let mut snap = pabrica_core::fixtures::FakeState::sample().prs[0].clone();
        snap.head_branch = "lindsen/a-long-branch-name-that-does-not-fit-on-one-line".into();
        let detail = serde_json::json!({ "snapshot": snap, "author": "ada", "body_md": "",
            "checks": [{ "name": "build", "state": "pending" }], "threads": [], "comments": [] });
        let detail = serde_json::from_value(detail).unwrap();
        own.update(cx, |p, cx| p.show_pr(detail, cx));
        settle(cx);
        for line in ["pr-branch", "pr-checks-count"] {
            let b = at(line, cx);
            assert!(b.right() <= pane.right(), "{line} is cut off: {b:?}");
        }
        assert!(pane.bottom() <= chat.top() && chat.bottom() <= px(700.));
        assert!(pane.size.height >= px(200.) && chat.size.height >= px(200.));
        assert!(ws.read_with(cx, |w, cx| w.shown_web(cx).unwrap().read(cx).is_shown()));
        use super::pr_beside::{Share, share};
        assert_eq!(share(850., 480.), Share::Stacked(370.));
        assert_eq!(share(1200., 480.), Share::Columns(360.));
        assert_eq!(share(1700., 480.), Share::Columns(480.));
    });
}

#[test]
fn opening_a_pr_page_starts_no_work() {
    with_tab(|ws, cx| {
        let engine = ws.read_with(cx, |w, _| w.engine.clone());
        let work = || {
            let sessions = Command::SessionList { task: None };
            let board = Command::BoardGet {
                filter: Default::default(),
            };
            let Ok(pabrica_core::Reply::Board(b)) = engine.call_blocking(board) else {
                panic!("no board");
            };
            let tasks: Vec<_> = b.rows.iter().map(|r| r.tasks.len()).collect();
            (tasks, format!("{:?}", engine.call_blocking(sessions)))
        };
        let before = work();
        go_to(&ws, PR, cx);
        assert!(shown_target(&ws, cx).is_some());
        assert_eq!(work(), before, "no new task and no new session");
    });
}

#[test]
fn a_half_typed_reply_is_back_with_its_pr_and_the_pane_goes_big_only_when_it_has_the_keys() {
    with_tab(|ws, cx| {
        go_to(&ws, PR, cx);
        let shown = |cx: &mut VisualTestContext| ws.read_with(cx, |w, cx| w.pr_beside(cx));
        let page_shows = |cx: &mut VisualTestContext| {
            ws.read_with(cx, |w, cx| w.shown_web(cx).unwrap().read(cx).is_shown())
        };
        let pane = shown(cx).unwrap();
        pane.update_in(cx, |p, window, cx| {
            p.type_thread_reply("half a reply", window, cx);
            window.focus(&p.focus_handle(cx), cx);
        });
        for away in [URL, "https://github.com/example/doors/pulls"] {
            go_to(&ws, away, cx);
            assert_ne!(shown(cx).as_ref(), Some(&pane));
            let unsaved = cx.update(|_, cx| crate::unsaved::names(cx));
            assert_eq!(
                unsaved,
                ["a reply to a review comment on \"#42\""],
                "a quit asks"
            );
            let lost = cx.update(|window, cx| pane.focus_handle(cx).contains_focused(window, cx));
            assert!(!lost, "a pane that is not on screen has the keys");
            go_to(&ws, PR, cx);
            let text = shown(cx)
                .unwrap()
                .read_with(cx, |p, cx| p.typed_thread_reply(cx));
            assert_eq!(text.as_deref(), Some("half a reply"), "it is back");
        }
        let pane = shown(cx).unwrap();
        // The big view was left on: a pane that opens by itself does not cover the page.
        cx.update(panel::toggle_modal);
        settle(cx);
        assert!(page_shows(cx));
        let beside = at("pr-pane", cx).size.width;
        pane.update_in(cx, |p, window, cx| window.focus(&p.focus_handle(cx), cx));
        settle(cx);
        assert!(!page_shows(cx), "the native page hides under the big view");
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert!(page_shows(cx), "Esc puts it back beside the page");
        assert_eq!(at("pr-pane", cx).size.width, beside);
    });
}

#[test]
fn an_action_that_fails_on_a_pane_not_on_screen_is_said_in_the_window() {
    with_tab(|ws, cx| {
        go_to(&ws, PR, cx);
        let pane = ws.read_with(cx, |w, cx| w.pr_beside(cx)).unwrap();
        // Another tab in front: the pane is kept for the first one, with nothing to show it.
        ws.update_in(cx, |w, window, cx| w.open_web(URL.into(), window, cx));
        settle(cx);
        assert_ne!(
            ws.read_with(cx, |w, cx| w.pr_beside(cx)),
            Some(pane.clone())
        );
        for shown in [false, true] {
            if shown {
                ws.update(cx, |w, cx| {
                    w.active_tab = Some(0);
                    cx.notify();
                });
                settle(cx);
                assert_eq!(
                    ws.read_with(cx, |w, cx| w.pr_beside(cx)),
                    Some(pane.clone())
                );
            }
            let before = cx.update(|window, cx| window.notifications(cx).len());
            pane.update(cx, |p, cx| p.refresh_remote(cx));
            settle(cx);
            let said = cx.update(|window, cx| window.notifications(cx).len()) - before;
            assert_eq!(said, usize::from(!shown));
        }
    });
}

#[test]
fn ask_claude_on_a_pr_tab_opens_that_prs_own_chat() {
    with_tab(|ws, cx| {
        for url in [URL, "https://github.com/acme/app/pull/490"] {
            let pr = EntityRef::Pr(pr_from_url(url).unwrap());
            go_to(&ws, url, cx);
            let before = ws.read_with(cx, |w, cx| w.chat_panel.read(cx).about().cloned());
            assert_ne!(before.as_ref(), Some(&pr), "the last chat is about another");
            let about = |cx: &mut VisualTestContext| {
                ws.read_with(cx, |w, cx| {
                    let chat = w.chat_panel.read(cx);
                    let shown = chat.convo.chat.as_ref().and_then(|c| c.subject.clone());
                    (chat.about().cloned(), shown)
                })
            };
            click("web-ask", cx);
            assert_eq!(about(cx).0, Some(pr.clone()), "at once");
            settle(cx);
            assert_eq!(about(cx).1, Some(pr), "and once loaded");
            ws.update_in(cx, |w, window, cx| w.close_chat(window, cx));
            settle(cx);
        }
    });
}

#[test]
fn a_page_cannot_fake_the_key() {
    with_tab(|ws, cx| {
        let pane = ws.read_with(cx, |w, cx| w.shown_web(cx)).unwrap();
        let (ctrl, j) = (0x11, 0x4A);
        let says = |held: &[u16], active, cx: &mut VisualTestContext| {
            pane.update(cx, |p, cx| p.page_key(held, active, cx))
        };
        // The key check needs Windows; elsewhere the message is never believed.
        let windows = cfg!(windows);
        assert!(!says(&[], true, cx), "no key is down");
        assert!(!says(&[ctrl], true, cx) && !says(&[j], true, cx));
        assert!(!says(&[ctrl, j], false, cx), "the window is behind");
        pane.update(cx, |p, _| p.set_shown(false));
        assert!(!says(&[ctrl, j], true, cx), "a hidden tab");
        pane.update(cx, |p, _| p.set_shown(true));
        assert_eq!(says(&[ctrl, j], true, cx), windows, "pressed");
        assert!(!says(&[ctrl, j], true, cx), "again within a second");
    });
}

#[test]
fn a_page_cannot_fake_leaving_closing_or_copying() {
    use crate::webview::PageMessage as M;
    with_tab(|ws, cx| {
        let pane = ws.read_with(cx, |w, cx| w.shown_web(cx)).unwrap();
        let says = |m: &M, held: &[u16], active, cx: &mut VisualTestContext| {
            pane.read_with(cx, |p, _| p.pressed(m, held, active))
        };
        let ctrl = 0x11;
        for (m, keys) in [
            (M::Release, vec![ctrl, 0x4E]),
            (M::Close, vec![0x58]),
            (M::Copy("x".into()), vec![0x59]),
        ] {
            assert_eq!(says(&m, &[], true, cx), !cfg!(windows), "{m:?}: no key");
            assert_eq!(
                says(&m, &[ctrl], true, cx),
                !cfg!(windows),
                "{m:?}: another"
            );
            assert!(says(&m, &keys, true, cx), "{m:?}: pressed");
            assert!(!says(&m, &keys, false, cx), "{m:?}: the window is behind");
            pane.update(cx, |p, _| p.set_shown(false));
            assert!(!says(&m, &keys, true, cx), "{m:?}: a hidden tab");
            pane.update(cx, |p, _| p.set_shown(true));
        }
    });
}

#[test]
fn half_typed_text_in_the_pane_is_back_when_the_chat_closes() {
    with_tab(|ws, cx| {
        ws.update_in(cx, |w, window, cx| w.go(Route::Board, window, cx));
        settle(cx);
        let pane =
            |cx: &mut VisualTestContext| ws.read_with(cx, |w, cx| w.board.read(cx).detail_pane());
        for text in ["", "half a reply"] {
            ws.update(cx, |w, cx| {
                let pr = DetailTarget::Pr(pr_from_url(URL).unwrap());
                w.board.update(cx, |b, cx| b.open_detail(pr, None, cx));
            });
            settle(cx);
            let typed = pane(cx).expect("the pane");
            typed.update_in(cx, |p, window, cx| p.type_reply(text, window, cx));
            ws.update_in(cx, |w, window, cx| w.open_chat(window, cx));
            settle(cx);
            assert!(pane(cx).is_none(), "one panel at a time");
            ws.update_in(cx, |w, window, cx| w.close_chat(window, cx));
            settle(cx);
            let back = pane(cx).map(|p| p.entity_id());
            let want = (!text.is_empty()).then(|| typed.entity_id());
            assert_eq!(back, want, "{text:?}");
        }
    });
}

#[test]
fn a_message_goes_out_with_the_page_shown_now() {
    with_tab(|ws, cx| {
        click("web-ask", cx);
        settle(cx);
        let pane = ws.read_with(cx, |w, cx| w.shown_web(cx)).unwrap();
        // The page moved on and nothing told the panel.
        pane.update(cx, |p, _| {
            p.jump("https://github.com/acme/app/pull/490?token=s3cret")
        });
        cx.simulate_input("Hi");
        cx.simulate_keystrokes("enter");
        ws.read_with(cx, |w, cx| {
            let sent = &w.chat_panel.read(cx).convo.messages[0];
            assert_eq!(sent.text_md, "Hi");
            assert_eq!(sent.context_label.as_deref(), Some("PR #490 acme/app"));
            assert!(!w.screen(cx).summary.contains("s3cret"));
        });
    });
}

#[test]
fn ask_claude_with_another_prs_chat_open_opens_this_prs_chat() {
    with_tab(|ws, cx| {
        let press = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| crate::webview::run_app("pabrica::AskClaude", true, cx));
            settle(cx);
        };
        let open_about = |cx: &mut VisualTestContext| {
            ws.read_with(cx, |w, cx| {
                w.chat_open
                    .then(|| w.chat_panel.read(cx).about().cloned())
                    .flatten()
            })
        };
        press(cx);
        go_to(&ws, "https://github.com/acme/app/pull/490", cx);
        assert_eq!(
            open_about(cx),
            pr_from_url(URL).map(EntityRef::Pr),
            "still the first"
        );
        press(cx);
        let second = pr_from_url("https://github.com/acme/app/pull/490").map(EntityRef::Pr);
        assert_eq!(open_about(cx), second);
        press(cx);
        assert!(!ws.read_with(cx, |w, _| w.chat_open), "its own chat closes");
    });
}

#[test]
fn a_prs_chat_on_the_board_is_about_that_pr_whatever_row_is_selected() {
    with_tab(|ws, cx| {
        let pr = pr_from_url(URL).map(EntityRef::Pr).unwrap();
        ws.update_in(cx, |w, window, cx| {
            w.go(Route::Board, window, cx);
            let a = crate::chat::AskAbout {
                target: pr.clone(),
                prompt: None,
            };
            w.ask_about(&a, window, cx);
        });
        settle(cx);
        ws.update(cx, |w, cx| {
            w.board.update(cx, |b, cx| {
                b.select_entity(&EntityRef::Row("row_review".into()), cx)
            })
        });
        cx.simulate_input("Hi");
        cx.simulate_keystrokes("enter");
        ws.read_with(cx, |w, cx| {
            assert_ne!(
                w.screen(cx).focus.as_ref(),
                Some(&pr),
                "the row is selected"
            );
            let sent = &w.chat_panel.read(cx).convo.messages[0];
            assert_eq!(sent.context_label.as_deref(), Some("PR #482 acme/app"));
        });
    });
}

#[test]
fn another_chat_picked_while_one_loads_is_not_busy() {
    with_tab(|ws, cx| {
        let chat = ws.read_with(cx, |w, _| w.chat_panel.clone());
        chat.update(cx, |c, cx| {
            c.open_subject(pr_from_url(URL).map(EntityRef::Pr).unwrap(), None, cx);
            assert!(c.busy(), "loading");
            c.open_chat("another".into(), cx);
        });
        settle(cx);
        assert!(!chat.read_with(cx, |c, _| c.busy()));
    });
}

#[cfg(windows)]
#[test]
fn a_quick_tap_of_a_page_key_counts_once_however_late_the_app_is() {
    use crate::webview::PageMessage as M;
    with_tab(|ws, cx| {
        let pane = ws.read_with(cx, |w, cx| w.shown_web(cx)).unwrap();
        // The keys are up again when the app hears of them.
        pane.update(cx, |p, cx| {
            assert!(!p.page_key(&[], true, cx), "not pressed");
            p.press("ctrl-j");
            p.press("ctrl-n");
            p.press("ctrl-j");
            assert!(p.pressed(&M::Release, &[], true), "Ctrl+N");
            assert!(p.page_key(&[], true, cx) && p.page_key(&[], true, cx));
            assert!(!p.page_key(&[], true, cx), "each press runs one action");
            assert!(!p.pressed(&M::Release, &[], true));
        });
    });
}

#[test]
fn a_notifications_pr_in_front_is_what_the_chat_sees_and_where_cards_may_post() {
    with_tab(|ws, cx| {
        let pr = |url: &str| pr_from_url(url).map(EntityRef::Pr).unwrap();
        let other = pr("https://github.com/example/doors/pull/42");
        click("web-ask", cx);
        settle(cx);
        ws.update_in(cx, |w, window, cx| {
            w.open_preview(other.clone(), window, cx);
            let screen = w.screen(cx);
            assert_eq!(screen.focus.as_ref(), Some(&other));
            assert!(screen.tab.is_some_and(|t| t.starts_with("Temporary tab: ")));
        });
        settle(cx);
        ws.read_with(cx, |w, cx| {
            let chat = w.chat_panel.read(cx);
            assert_eq!(chat.about(), Some(&pr(URL)), "the chat that was open");
            assert_eq!(chat.context().unwrap().focus.as_ref(), Some(&other));
        });
        cx.update(|_, cx| crate::webview::run_app("pabrica::AskClaude", false, cx));
        settle(cx);
        ws.read_with(cx, |w, cx| {
            assert_eq!(w.chat_panel.read(cx).about(), Some(&other), "its own chat");
        });
    });
}
