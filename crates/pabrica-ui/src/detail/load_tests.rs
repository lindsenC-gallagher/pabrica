//! When a pane reads: only on screen, and never because of its own last read.

use std::sync::{Arc, Mutex};

use pabrica_core::fixtures::FakeState;

use pabrica_core::{EngineError, ErrorCode, Event, PrDiffText};

use super::*;

/// An engine that knows every PR and writes down the reads.
#[derive(Clone, Default)]
struct Host {
    reads: Arc<Mutex<Vec<String>>>,
    sha: Arc<Mutex<String>>,
    base: Arc<Mutex<String>>,
    no_diff: Arc<Mutex<bool>>,
}

impl Host {
    fn start(&self) -> (EngineHandle, pabrica_core::EventBus) {
        let (handle, inbox) = EngineHandle::channel();
        let (host, bus) = (self.clone(), inbox.bus.clone());
        std::thread::spawn(move || {
            let mut state = FakeState::sample();
            let mut snap = state.prs[0].clone();
            while let Ok(env) = inbox.requests.recv() {
                let note = |what: String| host.reads.lock().unwrap().push(what);
                let _ = env.reply.send(match env.command {
                    Command::PrGet { pr, .. } => {
                        note(format!("pr {}", pr.number));
                        snap.pr = pr;
                        snap.head_sha = host.sha.lock().unwrap().clone();
                        snap.base_branch = host.base.lock().unwrap().clone();
                        let d = serde_json::json!({ "snapshot": snap, "author": "ada",
                            "body_md": "", "checks": [], "threads": [], "comments": [] });
                        Ok(Reply::Pr(Box::new(serde_json::from_value(d).unwrap())))
                    }
                    Command::PrDiff { pr } => {
                        note(format!("diff {}", pr.number));
                        match *host.no_diff.lock().unwrap() {
                            true => Err(EngineError::new(ErrorCode::Internal, "too large")),
                            false => Ok(Reply::Diff(Box::new(PrDiffText::capped(String::new())))),
                        }
                    }
                    other => state.handle(other).map(|(reply, _)| reply),
                });
            }
        });
        (handle, bus)
    }

    fn reads(&self) -> Vec<String> {
        std::mem::take(&mut *self.reads.lock().unwrap())
    }
}

/// Shows the pane, or not.
struct Page {
    pane: Entity<DetailPane>,
    shown: bool,
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .children(self.shown.then(|| self.pane.clone()))
    }
}

type Cx = gpui::VisualTestContext;

/// `secs` later, with every answer in.
fn wait(engine: &EngineHandle, secs: f32, cx: &mut Cx) {
    cx.executor().advance_clock(Duration::from_secs_f32(secs));
    for _ in 0..12 {
        cx.run_until_parked();
        engine.call_blocking(Command::AgentList).unwrap();
    }
    cx.run_until_parked();
}

fn pr(number: u64) -> DetailTarget {
    DetailTarget::Pr(pabrica_core::fixtures::sample::pr(number))
}

fn on_page(
    test: impl FnOnce(Host, &EngineHandle, &dyn Fn(), Entity<Page>, &mut Cx) + Send + 'static,
) {
    let run = std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            let host = Host::default();
            let (engine, bus) = host.start();
            let mut app = gpui::TestAppContext::single();
            app.update(gpui_component::init);
            let mut page = None;
            let (_, cx) = app.add_window_view(|window, cx| {
                let pane = cx.new(|cx| DetailPane::new(engine.clone(), pr(1), cx));
                let p = cx.new(|_| Page { pane, shown: true });
                page = Some(p.clone());
                gpui_component::Root::new(p, window, cx)
            });
            let board = move || bus.publish(Event::changed(Topic::Board, vec![]));
            test(host, &engine, &board, page.unwrap(), cx);
        })
        .unwrap();
    run.join().unwrap();
}

#[test]
fn a_pane_reads_after_a_board_change_only_while_it_is_on_screen() {
    on_page(|host, engine, board, page, cx| {
        wait(engine, 1.0, cx);
        assert_eq!(host.reads(), ["pr 1", "diff 1"]);
        board();
        wait(engine, 1.0, cx);
        assert_eq!(host.reads(), ["pr 1"], "one read for one change");
        wait(engine, 60.0, cx);
        assert_eq!(host.reads(), [""; 0], "and none in an idle minute");

        let show = |on: bool, cx: &mut Cx| {
            page.update(cx, |p, cx| {
                p.shown = on;
                cx.notify();
            });
            wait(engine, 1.0, cx);
        };
        show(false, cx);
        for _ in 0..3 {
            board();
            wait(engine, 1.0, cx);
        }
        assert_eq!(host.reads(), [""; 0], "not on screen");
        show(true, cx);
        assert_eq!(host.reads(), ["pr 1"], "once it is back");
        show(false, cx);
        show(true, cx);
        assert_eq!(host.reads(), [""; 0], "nothing changed meanwhile");
    });
}

#[test]
fn a_diff_is_read_again_only_for_new_commits_or_a_minute_after_it_failed() {
    on_page(|host, engine, board, _page, cx| {
        wait(engine, 1.0, cx);
        host.reads();
        *host.no_diff.lock().unwrap() = true;
        *host.sha.lock().unwrap() = "new".into();
        board();
        wait(engine, 1.0, cx);
        assert_eq!(host.reads(), ["pr 1", "diff 1"]);
        board();
        wait(engine, 1.0, cx);
        assert_eq!(host.reads(), ["pr 1"], "it failed a second ago");
        wait(engine, 60.0, cx);
        *host.no_diff.lock().unwrap() = false;
        for again in [vec!["pr 1", "diff 1"], vec!["pr 1"]] {
            board();
            wait(engine, 1.0, cx);
            assert_eq!(host.reads(), again);
        }
    });
}

#[test]
fn a_diff_is_read_again_for_another_base_and_on_refresh() {
    on_page(|host, engine, board, page, cx| {
        wait(engine, 1.0, cx);
        host.reads();
        *host.base.lock().unwrap() = "release".into();
        board();
        wait(engine, 1.0, cx);
        assert_eq!(host.reads(), ["pr 1", "diff 1"]);
        let pane = page.read_with(cx, |p, _| p.pane.clone());
        pane.update(cx, |p, cx| p.refresh_remote(cx));
        wait(engine, 1.0, cx);
        let diffs = host.reads().iter().filter(|r| *r == "diff 1").count();
        assert_eq!(diffs, 1);
    });
}

#[test]
fn moving_quickly_through_prs_reads_only_the_last() {
    on_page(|host, engine, board, page, cx| {
        wait(engine, 1.0, cx);
        host.reads();
        for n in [2, 3, 4] {
            let pane = page.read_with(cx, |p, _| p.pane.clone());
            pane.update(cx, |p, cx| p.open(pr(n), cx));
            board();
            wait(engine, 0.15, cx);
        }
        assert_eq!(host.reads(), [""; 0]);
        wait(engine, 0.3, cx);
        assert_eq!(host.reads(), ["pr 4", "diff 4"]);
    });
}
