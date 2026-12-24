//! The debug-only `PABRICA_UI_DEMO` start-up script.

use gpui::{Context, Window};
use pabrica_core::{Command, EntityRef, Route};

use crate::panel::{self, Side};

use super::*;

impl Workspace {
    /// Debug builds only: runs `PABRICA_UI_DEMO` steps at start-up, so screenshots can show
    /// overlays without injecting keys. Steps are comma separated action names, e.g.
    /// `pabrica::OpenPalette`, `query:<text>` to type into the palette, `confirm` to press Enter
    /// in it, `notify:<title>` to raise a notification, `settings:<section>` to open Settings, or
    /// `board::SelectDown*40` to send a page action to the focused view, or
    /// `shell:<row id>` to open a shell on a row's Terminal tab, or
    /// `lightbox:<mermaid>` to open the diagram viewer, or `workitem:<id>` to open a sample
    /// work item's detail, or `preview:<id>` to open it as a notification does, or `width:sidebar=320` / `width:detail=700` to size a side panel.
    #[cfg(debug_assertions)]
    pub(super) fn run_demo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(steps) = std::env::var("PABRICA_UI_DEMO") else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            for step in steps.split(',').map(str::trim) {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(600))
                    .await;
                let _ = this.update_in(cx, |ws, window, cx| match step.split_once(':') {
                    Some(("query", q)) => {
                        ws.palette.update(cx, |p, cx| p.type_query(q, window, cx))
                    }
                    Some(("settings", slug)) => {
                        ws.go(Route::Settings(Some(slug.into())), window, cx)
                    }
                    Some(("lightbox", src)) => crate::lightbox::demo(src, window, cx),
                    // `width:detail=700` sets a panel's width as a drag would.
                    Some(("width", spec)) => {
                        let (side, w) = spec.split_once('=').unwrap_or((spec, ""));
                        let side = if side == "sidebar" {
                            Side::Sidebar
                        } else {
                            Side::Detail
                        };
                        let window_w = f32::from(window.viewport_size().width);
                        let w = w.parse().unwrap_or(side.default_width());
                        panel::update(cx, |p| p.resize(side, w, window_w));
                        window.refresh();
                    }
                    // `size:1100x700` sizes the window, `keymap:vim` and `theme:light` its look.
                    Some(("size", wh)) => {
                        let (w, h) = wh.split_once('x').unwrap_or(("1400", "860"));
                        let px = |v: &str| gpui::px(v.parse().unwrap_or(900.0));
                        window.resize(gpui::size(px(w), px(h)));
                    }
                    Some(("keymap", style)) => {
                        let vim = style == "vim";
                        let style = match vim {
                            true => crate::keymap::KeymapStyle::Vim,
                            false => crate::keymap::KeymapStyle::Default,
                        };
                        crate::keymap::apply(&Default::default(), style, cx);
                        ws.rest.update(cx, |r, cx| r.set_vim(vim, cx));
                    }
                    Some(("theme", name)) => {
                        let look = match name {
                            "light" => pabrica_core::Appearance::Light,
                            _ => pabrica_core::Appearance::Dark,
                        };
                        crate::theme::apply_theme(&crate::theme::builtin(look), cx);
                    }
                    Some(("web", url)) => crate::webview::open_here(url, cx),
                    // `keys:i { {` presses keys inside this window only; no real input.
                    Some(("keys", keys)) => {
                        for k in keys.split(' ') {
                            // Leaked: the parse error borrows its text for good. Debug only.
                            if let Ok(k) = gpui::Keystroke::parse(k.to_owned().leak()) {
                                window.defer(cx, move |window, cx| {
                                    window.dispatch_keystroke(k, cx);
                                });
                            }
                        }
                    }
                    // `hover:120;250` puts gpui's pointer there, so a tooltip shows; no real input.
                    Some(("hover", at)) => {
                        let (x, y) = at.split_once(';').unwrap_or(("0", "0"));
                        let at = |v: &str| gpui::px(v.parse().unwrap_or(0.0));
                        let ev = gpui::MouseMoveEvent {
                            position: gpui::point(at(x), at(y)),
                            pressed_button: None,
                            modifiers: Default::default(),
                        };
                        window.dispatch_event(gpui::PlatformInput::MouseMove(ev), cx);
                    }
                    // `click:120;250` presses and lets go there inside this window only; no real input.
                    Some(("click", at)) => {
                        let (x, y) = at.split_once(';').unwrap_or(("0", "0"));
                        let at = |v: &str| gpui::px(v.parse().unwrap_or(0.0));
                        let position = gpui::point(at(x), at(y));
                        let down = gpui::MouseDownEvent {
                            position,
                            click_count: 1,
                            ..Default::default()
                        };
                        let up = gpui::MouseUpEvent {
                            position,
                            click_count: 1,
                            ..Default::default()
                        };
                        window.defer(cx, move |window, cx| {
                            window.dispatch_event(gpui::PlatformInput::MouseDown(down), cx);
                            window.dispatch_event(gpui::PlatformInput::MouseUp(up), cx);
                        });
                    }
                    // `demo:{"action":"tick"}`: a demo command, `;` for `,`.
                    Some(("demo", json)) => {
                        if let Ok(c) = serde_json::from_str(&json.replace(';', ",")) {
                            ws.call(Command::Demo(c), cx);
                        }
                    }
                    // `agents:240` sets the sidebar's Agents height as its divider drag would.
                    Some(("agents", h)) => {
                        panel::update(cx, |p| p.agents_height = h.parse().ok());
                        window.refresh();
                    }
                    // `tab:2`: the open row detail's tab. `file:src/main.rs`: the row's files tab on that file.
                    Some(("tab", n)) => {
                        let n = n.parse().unwrap_or(0);
                        if let Some(d) = ws.panes(cx).last() {
                            d.update(cx, |d, cx| d.set_tab(n, cx));
                        }
                    }
                    Some(("file", rel)) => {
                        let rel = rel.to_owned();
                        if let Some(d) = ws.panes(cx).last() {
                            d.update(cx, |d, cx| d.open_files(cx));
                        }
                        let view = ws.tabs.iter().rev().find_map(|t| match t {
                            Tab::Files { view, .. } => Some(view.clone()),
                            _ => None,
                        });
                        if let Some(v) = view {
                            v.update(cx, |f, cx| {
                                f.open_rel(&rel, window, cx);
                                // The sample engine has no config to say so.
                                if crate::keymap::ActiveKeys::get(cx).vim() {
                                    f.start_vim(cx);
                                }
                            });
                        }
                    }
                    // `shell:row_review`: a shell on the row's Terminal tab. A start-up step, not
                    // an API route: agents must not open shells.
                    Some(("shell", id)) => {
                        ws.go(Route::Entity(EntityRef::Row(id.into())), window, cx);
                        if let Some((d, _)) = &ws.detail {
                            d.update(cx, |d, cx| d.open_shell(window, cx));
                        }
                    }
                    Some(("preview", id)) => {
                        let wi = pabrica_core::fixtures::sample::work_item(id.parse().unwrap_or(0));
                        ws.open_preview(EntityRef::WorkItem(wi), window, cx)
                    }
                    Some(("workitem", id)) => {
                        let wi = pabrica_core::fixtures::sample::work_item(id.parse().unwrap_or(0));
                        ws.go(Route::Entity(EntityRef::WorkItem(wi)), window, cx)
                    }
                    Some(("notify", title)) => ws.call(
                        Command::Notify {
                            title: title.into(),
                            body: "Sent by PABRICA_UI_DEMO".into(),
                            target: None,
                        },
                        cx,
                    ),
                    _ if step == "confirm" => ws.palette.update(cx, |p, cx| p.confirm_selected(cx)),
                    // `board::SelectDown*150` sends a page's own action to the focused view N times.
                    _ if step.contains("::") && !step.starts_with("pabrica::") => {
                        let (name, n) = step.split_once('*').unwrap_or((step, "1"));
                        for _ in 0..n.parse().unwrap_or(1) {
                            if let Ok(a) = cx.build_action(name, None) {
                                window.dispatch_action(a, cx);
                            }
                        }
                    }
                    _ => {
                        if let Ok(a) = cx.build_action(step, None) {
                            ws.run_action(a.as_ref(), window, cx);
                        }
                    }
                });
            }
        })
        .detach();
    }
}
