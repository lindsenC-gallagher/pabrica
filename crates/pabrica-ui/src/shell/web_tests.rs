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
