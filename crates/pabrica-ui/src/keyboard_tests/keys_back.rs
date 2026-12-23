//! The page on show gets the keys back when what had them goes away.

use gpui::{Entity, VisualTestContext};
use pabrica_core::{DevopsView, EntityRef, Route};

use super::answers::STYLES;
use super::{big_stack, open, settle};
use crate::keymap;
use crate::shell::Workspace;

const URL: &str = "https://example.org/a";

fn on_every_page(
    f: impl Fn(&Entity<Workspace>, &mut VisualTestContext, &dyn Fn(&str, &mut VisualTestContext))
    + Send
    + 'static,
) {
    big_stack(move || {
        for style in STYLES {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = open(&mut app);
            cx.update(|_, cx| {
                keymap::apply(&Default::default(), style, cx);
                cx.set_global(crate::webview::KeepTabs);
            });
            let _rules = super::buttons::own_rules(&ws, cx);
            for route in [
                Route::Board,
                Route::Todo,
                Route::History,
                Route::Devops(Some(DevopsView::Kubernetes)),
                Route::Rest,
                Route::Logs,
                Route::Timesheet,
                Route::Prs,
                Route::Settings(None),
            ] {
                ws.update_in(cx, |w, window, cx| w.go(route.clone(), window, cx));
                settle(cx);
                let has = |what: &str, cx: &mut VisualTestContext| {
                    settle(cx);
                    settle(cx);
                    let (page, shell) = ws.update_in(cx, |w, window, cx| {
                        let page = w.page_focus(cx).contains_focused(window, cx);
                        (page, w.focus.is_focused(window))
                    });
                    assert!(page && !shell, "{style:?} {route:?}: {what}");
                };
                has("shown", cx);
                f(&ws, cx, &has);
            }
        }
    });
}

#[test]
fn a_web_tab_opened_by_key_gives_the_keys_back_however_it_closes() {
    on_every_page(|ws, cx, has| {
        for how in ["button", "strip", "key"] {
            ws.update_in(cx, |w, window, cx| w.open_web(URL.into(), window, cx));
            settle(cx);
            ws.update_in(cx, |w, window, cx| match how {
                "button" => w.close_tab(0, cx),
                "strip" => w.switch_tab(None, cx),
                _ => w.run_action(&keymap::CloseAppTab, window, cx),
            });
            has(how, cx);
            ws.update(cx, |w, cx| {
                while !w.tabs.is_empty() {
                    w.close_tab(0, cx)
                }
            });
            settle(cx);
        }
    });
}

#[test]
fn a_panel_or_a_preview_gives_the_keys_back_when_it_closes() {
    on_every_page(|ws, cx, has| {
        for a in [&keymap::OpenFeed as &dyn gpui::Action, &keymap::AskClaude] {
            for _ in 0..2 {
                ws.update_in(cx, |w, window, cx| w.run_action(a, window, cx));
                settle(cx);
            }
            has(a.name(), cx);
        }
        let row = EntityRef::Row("row_feature".into());
        ws.update_in(cx, |w, window, cx| w.open_preview(row, window, cx));
        settle(cx);
        ws.update(cx, |w, cx| w.switch_tab(None, cx));
        has("a preview", cx);
    });
}
