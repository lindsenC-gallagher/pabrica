//! No page cuts a text or a box off on its right, in the smallest window and a normal one.

use gpui::{AppContext as _, ScaledPixels, VisualTestContext, px, size};
use pabrica_core::fixtures::{FakeEngine, FakeState};
use pabrica_core::{DevopsView, EntityRef, Route};

use super::{TestEngine, big_stack, settle};
use crate::detail::cut_tests::Lined;
use crate::keymap;
use crate::shell::Workspace;

/// What is cut off on the right, as "what y: x to x of the edge".
fn cut(cx: &mut VisualTestContext) -> Vec<String> {
    for _ in 0..3 {
        settle(cx);
    }
    let lines = cx.update(|window, _| window.painted_underlines());
    assert!(lines.len() > 5, "the texts are drawn");
    let mut out: Vec<String> = (lines.iter())
        .filter(|l| {
            let mask = l.content_mask.bounds;
            let on = l.bounds.top() < mask.bottom() && l.bounds.bottom() > mask.top();
            on && l.bounds.right() > mask.right() + ScaledPixels::from(2.)
        })
        .map(|l| {
            let (b, m) = (l.bounds, l.content_mask.bounds.right());
            format!(
                "y {:?}: {:?} to {:?} of {m:?}",
                b.top(),
                b.left(),
                b.right()
            )
        })
        .collect();
    out.dedup();
    out
}

#[test]
fn every_page_fits_in_a_small_and_a_normal_window() {
    big_stack(|| {
        let mut app = gpui::TestAppContext::single();
        let engine = FakeEngine::start_with(FakeState::sample());
        app.update(|cx| {
            gpui_component::init(cx);
            keymap::bind(cx);
            cx.set_global(TestEngine(engine.clone()));
        });
        let mut ws = None;
        let (_, cx) = app.add_window_view(|window, cx| {
            let w = cx.new(|cx| Workspace::new(engine, window, cx));
            ws = Some(w.clone());
            let lined = cx.new(|_| Lined(w.into()));
            gpui_component::Root::new(lined, window, cx)
        });
        let ws = ws.unwrap();
        let _rules = super::buttons::own_rules(&ws, cx);
        settle(cx);
        let mut wrong = Vec::new();
        for (w, h) in [(1100., 600.), (1400., 860.)] {
            cx.simulate_resize(size(px(w), px(h)));
            let mut routes = vec![
                Route::Board,
                Route::Todo,
                Route::History,
                Route::Rest,
                Route::Logs,
                Route::Timesheet,
                Route::Prs,
                Route::Entity(EntityRef::Row("row_feature".into())),
            ];
            routes.extend(
                [
                    DevopsView::Dashboards,
                    DevopsView::Logs,
                    DevopsView::Aws,
                    DevopsView::Kubernetes,
                    DevopsView::Pagerduty,
                ]
                .map(|v| Route::Devops(Some(v))),
            );
            let sections = crate::settings::Section::ALL.iter();
            routes.extend(sections.map(|s| Route::Settings(Some(s.slug().into()))));
            for route in routes {
                // These two scroll sideways when there is no room for every column.
                let wide = Route::Devops(Some(DevopsView::Kubernetes));
                if w < 1200. && (route == wide || matches!(route, Route::Entity(_))) {
                    continue;
                }
                ws.update_in(cx, |w, window, cx| w.go(route.clone(), window, cx));
                for l in cut(cx) {
                    wrong.push(format!("{w}x{h} {route:?} {l}"));
                }
            }
        }
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    });
}

/// The placeholder goes once a box is filled, so its name is inside the box.
#[test]
fn a_filled_filter_box_on_devops_still_shows_its_name() {
    big_stack(|| {
        for style in super::answers::STYLES {
            for (view, name, w) in [
                (DevopsView::Kubernetes, "name-Filter", 1100.),
                (DevopsView::Logs, "name-Find", 1400.),
            ] {
                let mut app = gpui::TestAppContext::single();
                let (ws, cx) = super::open(&mut app);
                cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
                cx.simulate_resize(size(px(w), px(700.)));
                ws.update_in(cx, |s, window, cx| {
                    s.go(Route::Devops(Some(view)), window, cx)
                });
                settle(cx);
                cx.simulate_keystrokes("ctrl-f");
                cx.simulate_input("doors");
                settle(cx);
                let name = cx.debug_bounds(name).expect("the name");
                assert!(
                    name.size.width > px(10.) && name.right() < px(w),
                    "{style:?}"
                );
            }
        }
    });
}

/// The whole command is in the task's panel.
#[test]
fn a_long_command_an_agent_asks_for_keeps_its_card_short() {
    big_stack(|| {
        let mut state = FakeState::sample();
        let t = (state.tasks.iter_mut())
            .find(|t| t.block.is_some())
            .unwrap();
        t.block = Some(pabrica_core::BlockReason::PermissionRequest {
            tool: "Bash".into(),
            detail: "cargo test --workspace --all-features && ".repeat(30),
        });
        let name: &'static str = format!("why-{}", t.id).leak();
        let mut app = gpui::TestAppContext::single();
        let (_, cx) = super::open_with(&mut app, state);
        cx.simulate_resize(size(px(1400.), px(860.)));
        settle(cx);
        let b = cx.debug_bounds(name).expect("on its card");
        assert!(b.size.height < px(140.), "{b:?}");
    });
}

/// The key of the Resume button stuck out of the card beside an open side panel.
#[test]
fn the_resume_button_is_inside_its_card_with_the_keys_on_it() {
    big_stack(|| {
        for style in super::answers::STYLES {
            let mut state = FakeState::sample();
            state.paused = true;
            let dev = (state.tasks.iter_mut())
                .find(|t| t.kind == pabrica_core::TaskKind::Develop)
                .unwrap();
            (dev.status, dev.session) = (pabrica_core::TaskStatus::Waiting, None);
            let id = &dev.id.clone();
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = super::open_with(&mut app, state);
            cx.update(|_, cx| keymap::apply(&Default::default(), style, cx));
            cx.simulate_resize(size(px(1100.), px(700.)));
            settle(cx);
            let name = |what: &str, id: &pabrica_core::TaskId| -> &'static str {
                format!("{what}-{id}").leak()
            };
            super::open_detail(&ws, EntityRef::Task(id.clone()), cx);
            let board = ws.read_with(cx, |w, _| w.board.clone());
            board.update_in(cx, |b, window, cx| {
                b.select_entity(&EntityRef::Task(id.clone()), cx);
                window.focus(&gpui::Focusable::focus_handle(b, cx), cx);
            });
            settle(cx);
            assert!(
                cx.debug_bounds("card-key").is_some(),
                "the card has the keys"
            );
            let card = cx.debug_bounds(name("card", id)).unwrap();
            let resume = cx.debug_bounds(name("resume", id)).unwrap();
            assert!(resume.right() <= card.right(), "{resume:?} in {card:?}");
        }
    });
}

/// "opus (default)" is wider than "opus", which moved the columns after it in a small window.
#[test]
fn the_columns_of_each_task_are_in_line_at_both_sizes() {
    big_stack(|| {
        for w in [1100., 1500.] {
            let mut app = gpui::TestAppContext::single();
            let (ws, cx) = super::open_with(&mut app, FakeState::sample());
            cx.simulate_resize(size(px(w), px(700.)));
            let to = Route::Settings(Some("pipeline".into()));
            ws.update_in(cx, |w, window, cx| w.go(to, window, cx));
            settle(cx);
            for what in ["models", "effort"] {
                let mut left = |kind: &str| {
                    let id: &'static str = format!("pick-agents.{what}.{kind}").leak();
                    cx.debug_bounds(id).unwrap_or_else(|| panic!("{id}")).left()
                };
                let first = left("research");
                for kind in ["plan", "develop", "review", "address_comment", "fix_ci"] {
                    assert_eq!(left(kind), first, "{what} of {kind} at {w}");
                }
            }
        }
    });
}
