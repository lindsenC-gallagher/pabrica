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
