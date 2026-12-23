//! Nothing in the pane runs past its edge, however long a title, branch or name is.

use gpui::{AnyView, ScaledPixels, VisualTestContext, px, size};
use pabrica_core::fixtures::{FakeEngine, FakeState};

use super::*;

/// Draws a line under every text, so the test can see how wide each one is.
pub(crate) struct Lined(pub AnyView);

impl Render for Lined {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().underline().child(self.0.clone())
    }
}

/// The boxes and texts in a window `w` wide that are cut off on the right, as "what y: x to x".
pub(crate) fn cut_off(w: f32, cx: &mut VisualTestContext) -> Vec<String> {
    cx.simulate_resize(size(px(w), px(4000.)));
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    let (quads, lines, edge) = cx.update(|window, _| {
        let edge = px(w).scale(window.scale_factor());
        (window.painted_quads(), window.painted_underlines(), edge)
    });
    assert!(lines.len() > 5, "the texts are drawn");
    let quads = (quads.iter()).map(|q| ("box", q.bounds, edge));
    let lines = (lines.iter()).map(|l| ("text", l.bounds, l.content_mask.bounds.right().min(edge)));
    let mut out: Vec<String> = quads
        .chain(lines)
        .filter(|(_, b, mask)| b.right() > *mask + ScaledPixels::from(2.))
        .map(|(what, b, mask)| {
            let (y, l, r) = (b.top(), b.left(), b.right());
            format!("{what} at y {y:?}: {l:?} to {r:?} of {mask:?}")
        })
        .collect();
    out.dedup();
    out
}

/// 1100 px of window leaves the pane about 365; 320 is the least it can have.
pub(crate) const WIDTHS: [f32; 2] = [320., 365.];

pub(crate) const TITLE: &str =
    "Add a copy button to each code block in the chat, the notes and the review page";
pub(crate) const WORD: &str =
    "feature/1234567-add-a-copy-button-to-each-code-block-in-the-chat-and-the-notes";

fn long_state() -> FakeState {
    let mut s = FakeState::sample();
    for r in &mut s.rows {
        r.title = TITLE.into();
        r.agent = Some(pabrica_core::AgentId::from(WORD));
        r.branch = Some(WORD.into());
        r.repo = Some(WORD.into());
    }
    for t in &mut s.tasks {
        t.title = WORD.into();
    }
    for a in &mut s.agents {
        a.name = TITLE.into();
    }
    for x in &mut s.sessions {
        x.model = WORD.into();
        x.last_action = Some(WORD.into());
    }
    for a in &mut s.artifacts {
        a.title = WORD.into();
    }
    for d in &mut s.decisions {
        (d.question, d.choice) = (WORD.into(), WORD.into());
    }
    for p in &mut s.prs {
        (p.title, p.head_branch, p.base_branch) = (WORD.into(), WORD.into(), WORD.into());
        p.approvers = vec![WORD.into()];
    }
    for w in &mut s.work_items {
        (w.title, w.kind, w.state) = (WORD.into(), TITLE.into(), TITLE.into());
        w.assigned_to = Some(WORD.into());
        w.iteration = Some(WORD.into());
    }
    s
}

fn long_pr(snap: &PrSnapshot) -> PrDetail {
    let comment = |bot: bool| {
        serde_json::json!({ "id": format!("c{bot}"), "author": WORD, "is_bot": bot,
            "body_md": TITLE, "created_at": "2026-12-23T00:00:00Z" })
    };
    let thread = |id: &str, resolved: bool| {
        serde_json::json!({ "id": id, "path": WORD, "line": 7, "resolved": resolved,
            "comments": [comment(true), comment(false)] })
    };
    serde_json::from_value(
        serde_json::json!({ "snapshot": snap, "author": WORD, "body_md": TITLE,
        "checks": [{ "name": WORD, "state": "failure", "summary": TITLE }],
        "threads": [thread("T1", false), thread("T2", true)],
        "comments": [comment(true), comment(false)],
        "labels": ["bug", WORD], "team_reviewers": [WORD] }),
    )
    .unwrap()
}

fn long_wi(snap: &WorkItemSnapshot) -> WorkItemDetail {
    let link = |name: &str| serde_json::json!({ "name": name, "url": WORD });
    serde_json::from_value(
        serde_json::json!({ "snapshot": snap, "description_md": TITLE,
        "acceptance_md": TITLE, "comments": [], "area": WORD, "reason": WORD,
        "links": [link(TITLE), link("Commit")],
        "details": [{ "label": "Tags", "value": format!("ui; {WORD}") },
            { "label": "Found in", "value": WORD }] }),
    )
    .unwrap()
}

/// Shows each target with long texts, and gives what is cut off as "tab, width: what".
fn check(targets: impl FnOnce(&FakeState) -> Vec<DetailTarget> + Send + 'static) {
    let run = move || {
        let state = long_state();
        let (pr, wi) = (long_pr(&state.prs[0]), long_wi(&state.work_items[0]));
        let mut wrong = Vec::new();
        for target in targets(&state) {
            let engine = FakeEngine::start_with(state.clone());
            let mut app = gpui::TestAppContext::single();
            app.update(gpui_component::init);
            let (shown, tabs) = (target.clone(), target.tabs());
            let mut pane = None;
            let (_, cx) = app.add_window_view(|window, cx| {
                let p = cx.new(|cx| DetailPane::new(engine.clone(), shown, cx));
                pane = Some(p.clone());
                let lined = cx.new(|_| Lined(p.into()));
                gpui_component::Root::new(lined, window, cx)
            });
            let pane = pane.unwrap();
            for (i, tab) in tabs.iter().enumerate() {
                pane.update(cx, |p, cx| p.set_tab(i, cx));
                for _ in 0..10 {
                    cx.run_until_parked();
                    engine.call_blocking(Command::AgentList).unwrap();
                }
                cx.executor().advance_clock(OPEN_WAIT);
                pane.update(cx, |p, cx| {
                    p.pr = Some(pr.clone());
                    p.pr_snap = Some(pr.snapshot.clone());
                    p.wi = Some(wi.clone());
                    p.wi_snap = Some(wi.snapshot.clone());
                    p.show_resolved_threads = true;
                    p.ghplus.fill_for_test(WORD);
                    cx.notify();
                });
                for w in WIDTHS {
                    let cut = cut_off(w, cx);
                    wrong.extend(cut.iter().map(|c| format!("{target:?} {tab}, {w} px: {c}")));
                }
            }
        }
        assert!(wrong.is_empty(), "cut off:\n{}", wrong.join("\n"));
    };
    let run = std::thread::Builder::new().stack_size(16 << 20).spawn(run);
    run.unwrap().join().unwrap();
}

#[test]
fn a_task_with_long_names_stays_in_the_pane() {
    check(|s| {
        s.tasks
            .iter()
            .map(|t| DetailTarget::Task(t.id.clone()))
            .collect()
    });
}

#[test]
fn a_row_with_long_names_stays_in_the_pane() {
    check(|s| {
        s.rows
            .iter()
            .map(|r| DetailTarget::Row(r.id.clone()))
            .collect()
    });
}

#[test]
fn a_pr_and_a_work_item_with_long_names_stay_in_the_pane() {
    check(|s| {
        vec![
            DetailTarget::Pr(s.prs[0].pr.clone()),
            DetailTarget::WorkItem(s.work_items[0].wi.clone()),
        ]
    });
}

#[test]
fn a_long_chip_gives_way_but_is_not_gone() {
    let mut app = gpui::TestAppContext::single();
    app.update(gpui_component::init);
    let (_, cx) = app.add_window_view(|window, cx| {
        let chips = cx.new(|_| Chips);
        gpui_component::Root::new(chips, window, cx)
    });
    for w in WIDTHS {
        cut_off_ok(w, cx);
        let chip =
            cx.debug_bounds("chip-Row: a long name that goes on and on and on and on and on");
        let chip = chip.expect("the chip is drawn");
        assert!(chip.size.width > px(200.), "{chip:?}");
        assert!(chip.right() <= px(w), "{chip:?}");
    }
}

fn cut_off_ok(w: f32, cx: &mut VisualTestContext) {
    cx.simulate_resize(size(px(w), px(600.)));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

struct Chips;

impl Render for Chips {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let name = "Row: a long name that goes on and on and on and on and on";
        let color = cx.theme().info;
        gpui_component::h_flex()
            .flex_wrap()
            .gap_2()
            .child(views::chip("Blocked", color))
            .child(views::long_chip(name, color))
    }
}
