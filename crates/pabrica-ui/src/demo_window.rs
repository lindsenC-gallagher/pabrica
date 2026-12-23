//! The Demo controls window (U6): only in `pabrica --demo`. Injects integration events, drives
//! simulated agents and the queue, and jumps the clock, all through the engine's `demo` command.

use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext, Bounds, Context, Entity, Global, InteractiveElement, IntoElement,
    KeyBinding, ParentElement, Render, SharedString, Styled, Task, TitlebarOptions, Window,
    WindowBounds, WindowHandle, WindowOptions, div, point, px, size,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputState};
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{ActiveTheme, Root, Sizable, h_flex, v_flex};
use pabrica_core::{
    BoardFilter, BoardSnapshot, Command, DemoAct, DemoCommand, DemoStatus, EngineHandle, EventKind,
    Reply, RowId, TaskId,
};

gpui::actions!(demo, [OpenDemoControls]);

/// The open controls window, so a second open brings it forward.
#[derive(Default)]
struct DemoWindow(Option<WindowHandle<Root>>);

impl Global for DemoWindow {}

/// Demo profile only: binds `Ctrl+Shift+F12` and opens the window beside the board.
pub fn init(engine: EngineHandle, cx: &mut App) {
    if !pabrica_config::profile().is_demo() {
        return;
    }
    cx.set_global(DemoWindow::default());
    cx.bind_keys([KeyBinding::new("ctrl-shift-f12", OpenDemoControls, None)]);
    let e = engine.clone();
    cx.on_action(move |_: &OpenDemoControls, cx| open(e.clone(), cx));
    open(engine, cx);
}

fn open(engine: EngineHandle, cx: &mut App) {
    if let Some(h) = cx.global::<DemoWindow>().0
        && h.update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let sz = size(px(560.0), px(880.0));
    let origin = cx
        .primary_display()
        .map(|d| d.bounds())
        .map(|b| {
            point(
                b.origin.x + b.size.width - sz.width - px(16.0),
                b.origin.y + px(40.0),
            )
        })
        .unwrap_or(point(px(40.0), px(40.0)));
    let opened = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(origin, sz))),
            titlebar: Some(TitlebarOptions {
                title: Some("pabrica (demo) controls".into()),
                ..Default::default()
            }),
            focus: false,
            ..Default::default()
        },
        move |window, cx| {
            let view = cx.new(|cx| DemoControls::new(engine, window, cx));
            cx.new(|cx| Root::new(view, window, cx))
        },
    );
    cx.spawn(async move |cx| match opened.await {
        Ok(h) => {
            cx.update(|cx| cx.global_mut::<DemoWindow>().0 = Some(h));
        }
        Err(e) => eprintln!("pabrica: demo controls window: {e}"),
    })
    .detach();
}

/// Builds the command a fixed button sends, at click time.
type MakeCommand = fn() -> Command;

/// Both Claude windows at `pct`, as a session's rate-limit report would say.
fn demo_limits(pct: u8) -> Command {
    let window = |status, resets_in| {
        Some(pabrica_core::LimitWindow {
            used_pct: Some(pct),
            resets_at: Some(chrono::Utc::now() + resets_in),
            status,
        })
    };
    Command::Demo(DemoCommand::Limits {
        limits: pabrica_core::ClaudeLimits {
            five_hour: window(
                pabrica_core::LimitStatus::Allowed,
                chrono::Duration::hours(2),
            ),
            seven_day: window(
                pabrica_core::LimitStatus::AllowedWarning,
                chrono::Duration::days(3),
            ),
        },
    })
}

/// A new high-urgency PagerDuty incident, as a poll would bring it; a fresh id each click.
fn demo_incident() -> Command {
    let now = chrono::Utc::now();
    let n = (now.timestamp() % 10_000) as u64;
    let id = format!("QDEMO{n}");
    Command::Demo(DemoCommand::Incident {
        incident: Box::new(pabrica_core::Incident {
            url: format!("https://example.pagerduty.com/incidents/{id}"),
            id,
            number: n,
            title: "Checkout API 5xx rate above 5%".into(),
            status: pabrica_core::IncidentStatus::Triggered,
            urgency: pabrica_core::IncidentUrgency::High,
            service: pabrica_core::IncidentService {
                id: "PDEMO1".into(),
                name: "checkout-api".into(),
            },
            created_at: now,
            assignees: vec!["Me (demo)".into()],
        }),
    })
}

/// One integration event button: label and the event it sends.
type Make = fn(&mut Ids, &str) -> EventKind;

/// Unique ids per click, so every injected event is new to the engine's dedupe.
#[derive(Default)]
struct Ids {
    n: u32,
    /// The last `@claude` comment, which "Claude answers" replies to.
    mention: Option<String>,
    /// The last thread I commented on, which "Author replies" answers.
    thread: Option<String>,
}

impl Ids {
    fn next(&mut self) -> String {
        self.n += 1;
        format!(
            "demo{}{:04}",
            chrono::Utc::now().timestamp() % 100_000,
            self.n
        )
    }
}

fn url(id: &str) -> String {
    format!("https://github.com/example/demo/pull/1#issuecomment-{id}")
}

const EVENTS: [(&str, Make); 20] = [
    ("@claude mention (me)", |ids, text| {
        let id = ids.next();
        ids.mention = Some(id.clone());
        EventKind::ClaudeMention {
            comment_id: id.clone(),
            author: "octo-me".into(),
            excerpt: text.into(),
            url: url(&id),
        }
    }),
    ("Claude answers", |ids, _| {
        let id = ids.mention.clone().unwrap_or_else(|| ids.next());
        EventKind::ClaudeAnswered {
            comment_id: id.clone(),
            author: "claude[bot]".into(),
            excerpt: "(demo) Here is what I found: the list re-sorts on every poll.".into(),
            url: url(&format!("{id}-answer")),
            body: String::new(),
        }
    }),
    ("Mentions me", |ids, text| {
        let id = ids.next();
        EventKind::Mention {
            author: "sam".into(),
            excerpt: format!("@octo-me {text}"),
            url: url(&id),
        }
    }),
    ("Review comment", |ids, text| {
        let id = ids.next();
        EventKind::ReviewThread {
            thread_id: format!("PRRT_{id}"),
            author: "sam".into(),
            is_bot: false,
            excerpt: text.into(),
            url: url(&id),
        }
    }),
    ("Copilot comment", |ids, text| {
        let id = ids.next();
        EventKind::ReviewThread {
            thread_id: format!("PRRT_{id}"),
            author: "copilot-pull-request-reviewer".into(),
            is_bot: true,
            excerpt: text.into(),
            url: url(&id),
        }
    }),
    ("Review requested", |_, _| EventKind::ReviewRequested),
    ("Approval reset", |ids, _| EventKind::MyApprovalReset {
        head_sha: ids.next(),
    }),
    ("My review comment", |ids, text| {
        let id = ids.next();
        ids.thread = Some(id.clone());
        EventKind::MyReviewComment {
            thread_id: format!("PRRT_{id}"),
            excerpt: text.into(),
            url: url(&id),
            wants_change: pabrica_core::comment_wants_change(text),
        }
    }),
    ("Author replies", |ids, _| {
        let thread = ids.thread.clone().unwrap_or_else(|| ids.next());
        let id = ids.next();
        EventKind::MyCommentAnswered {
            thread_id: format!("PRRT_{thread}"),
            reply_id: id.clone(),
            author: "sam".into(),
            excerpt: "(demo) Done, changed it.".into(),
            url: url(&id),
        }
    }),
    ("CI failed", |ids, _| EventKind::CiFailed {
        head_sha: ids.next(),
        checks: vec!["build".into()],
    }),
    ("Tests failed", |ids, _| EventKind::TestsFailed {
        head_sha: ids.next(),
        checks: vec!["unit tests".into()],
    }),
    ("CI passed", |ids, _| EventKind::CiPassed {
        head_sha: ids.next(),
    }),
    ("Merge conflict", |ids, _| EventKind::MergeConflict {
        head_sha: ids.next(),
    }),
    ("Branch behind", |ids, _| EventKind::BranchBehind {
        head_sha: ids.next(),
    }),
    ("Changes requested", |_, _| EventKind::PrChangesRequested {
        approvers: vec![],
    }),
    ("Approved", |_, _| EventKind::PrApproved {
        approvers: vec![],
    }),
    ("Merge ready", |ids, _| EventKind::PrMergeReady {
        head_sha: ids.next(),
    }),
    ("Draft / Ready", |ids, _| {
        if ids.next().ends_with(['1', '3', '5', '7', '9']) {
            EventKind::PrDraft
        } else {
            EventKind::PrReady
        }
    }),
    ("Merged", |_, _| EventKind::PrMerged),
    ("Closed unmerged", |_, _| EventKind::PrClosed),
];

pub struct DemoControls {
    engine: EngineHandle,
    board: Option<BoardSnapshot>,
    status: DemoStatus,
    row: Option<RowId>,
    text: Entity<InputState>,
    ids: Ids,
    log: Vec<String>,
    _watch: Task<()>,
    scenario: Option<Task<()>>,
}

impl DemoControls {
    fn new(engine: EngineHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let text = cx.new(|cx| {
            InputState::new(window, cx).default_value("@claude why does the schedule list flicker?")
        });
        // Polls, so agents moving show without a board event; the engine is in process and cheap.
        let watch = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(700))
                    .await;
                if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                    break;
                }
            }
        });
        let mut v = Self {
            engine,
            board: None,
            status: DemoStatus::default(),
            row: None,
            text,
            ids: Ids::default(),
            log: Vec::new(),
            _watch: watch,
            scenario: None,
        };
        v.refresh(cx);
        v
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let board = engine
                .call(Command::BoardGet {
                    filter: BoardFilter::default(),
                })
                .await;
            let status = engine.call(Command::Demo(DemoCommand::Status)).await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(Reply::Board(b)) = board {
                    let targets = || {
                        b.rows
                            .iter()
                            .filter(|r| r.row.pr.is_some() || r.row.work_item.is_some())
                    };
                    if !this
                        .row
                        .as_ref()
                        .is_some_and(|id| targets().any(|r| &r.row.id == id))
                    {
                        this.row = targets().next().map(|r| r.row.id.clone());
                    }
                    this.board = Some(b);
                }
                if let Ok(Reply::Demo(s)) = status {
                    this.status = *s;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn note(&mut self, line: impl Into<String>) {
        self.log.push(format!(
            "{}  {}",
            chrono::Local::now().format("%H:%M:%S"),
            line.into()
        ));
        let extra = self.log.len().saturating_sub(12);
        self.log.drain(..extra);
    }

    /// Sends `cmd` and logs `what` with the outcome.
    fn send(&mut self, what: String, cmd: Command, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let r = engine.call(cmd).await;
            let _ = this.update(cx, |this, cx| {
                match r {
                    Ok(_) => this.note(what),
                    Err(e) => this.note(format!("{what}: {}", e.message)),
                }
                this.refresh(cx);
            });
        })
        .detach();
    }

    fn inject(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(row) = self.row.clone() else {
            self.note("Pick a row with a PR or work item first");
            cx.notify();
            return;
        };
        let text = self.text.read(cx).value().to_string();
        let (label, make) = EVENTS[i];
        let kind = make(&mut self.ids, &text);
        self.send(
            format!("{label} on {}", self.row_title(&row)),
            Command::Demo(DemoCommand::Event { row, kind }),
            cx,
        );
    }

    fn act(&mut self, task: pabrica_core::TaskId, act: DemoAct, cx: &mut Context<Self>) {
        let what = format!("{act:?}")
            .split([' ', '{'])
            .next()
            .unwrap_or("")
            .to_owned();
        let title = self
            .status
            .running
            .iter()
            .find(|r| r.task == task)
            .map_or_else(String::new, |r| r.task_title.clone());
        self.send(
            format!("{what}: {title}"),
            Command::Demo(DemoCommand::Agent { task, act }),
            cx,
        );
    }

    fn row_title(&self, id: &RowId) -> String {
        self.board
            .iter()
            .flat_map(|b| &b.rows)
            .find(|r| &r.row.id == id)
            .map_or_else(|| id.0.clone(), |r| r.row.title.clone())
    }

    /// Scenario: my `@claude` comment, then the bot's answer two seconds later.
    fn claude_round_trip(&mut self, cx: &mut Context<Self>) {
        self.note("Scenario: @claude round trip");
        self.inject(0, cx);
        self.scenario = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let _ = this.update(cx, |this, cx| this.inject(1, cx));
        }));
    }
}

impl DemoControls {
    /// Scenario: a new YOLO feature row runs to its Signoff with simulated agents on auto-play.
    fn yolo_to_signoff(&mut self, cx: &mut Context<Self>) {
        self.note("Scenario: YOLO feature to signoff");
        let engine = self.engine.clone();
        self.scenario = Some(cx.spawn(async move |this, cx| {
            for (what, cmd) in yolo_scenario() {
                let r = engine.call(cmd).await;
                let failed = r.as_ref().err().map(|e| e.message.clone());
                let _ = this.update(cx, |this, cx| {
                    match failed {
                        Some(e) => this.note(format!("{what}: {e}")),
                        None => this.note(what),
                    }
                    this.refresh(cx);
                });
            }
            let _ = this.update(cx, |this, cx| {
                this.note("Open the row's Signoff when its phases finish");
                cx.notify();
            });
        }));
    }
}

/// What "YOLO feature to signoff" sends, in order.
fn yolo_scenario() -> Vec<(&'static str, Command)> {
    let mut row = pabrica_core::NewRow::new(
        pabrica_core::RowKind::Feature,
        "(demo) YOLO: recurring door schedules",
    );
    row.body_md = "Simulated agents decide for you and record each call for the Signoff.".into();
    row.yolo = true;
    vec![
        (
            "Agents simulated",
            Command::Demo(DemoCommand::Agents { simulated: true }),
        ),
        (
            "Auto-play 2 s",
            Command::Demo(DemoCommand::AutoPlay { secs: Some(2) }),
        ),
        ("Queue resumed", Command::OrchestratorResume),
        ("YOLO feature row created", Command::RowCreate(row)),
    ]
}

fn section(title: &'static str, cx: &App) -> gpui::Div {
    v_flex().gap_1p5().pt_3().child(
        div()
            .text_xs()
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(cx.theme().muted_foreground)
            .child(title),
    )
}

// Each section is its own function: one big debug-build render frame overflowed the main thread's stack.
impl DemoControls {
    fn rows_el(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut rows = h_flex().gap_1().flex_wrap();
        for (i, r) in self
            .board
            .iter()
            .flat_map(|b| &b.rows)
            .filter(|r| r.row.pr.is_some() || r.row.work_item.is_some())
            .enumerate()
        {
            let id = r.row.id.clone();
            let b = Button::new(("row", i))
                .label(SharedString::from(r.row.title.clone()))
                .small()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.row = Some(id.clone());
                    cx.notify();
                }));
            rows = rows.child(if self.row.as_ref() == Some(&r.row.id) {
                b.primary()
            } else {
                b.outline()
            });
        }
        rows.into_any_element()
    }

    fn events_el(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut events = h_flex().gap_1().flex_wrap();
        for (i, (label, _)) in EVENTS.iter().enumerate() {
            events = events.child(
                Button::new(("event", i))
                    .label(*label)
                    .small()
                    .outline()
                    .on_click(cx.listener(move |this, _, _, cx| this.inject(i, cx))),
            );
        }
        v_flex()
            .gap_1()
            .child(Input::new(&self.text).small())
            .child(events)
            .into_any_element()
    }

    fn agents_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let sim = self.status.simulated;
        let autoplay = self.status.autoplay_secs;
        let n = autoplay.unwrap_or(5);
        let sim_button = Button::new("sim")
            .label(if sim {
                "Agents: simulated"
            } else {
                "Agents: real (opus claude)"
            })
            .small()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.send(
                    format!("Agents: {}", if sim { "real" } else { "simulated" }),
                    Command::Demo(DemoCommand::Agents { simulated: !sim }),
                    cx,
                )
            }));
        let play = Button::new("autoplay")
            .label(match autoplay {
                Some(n) => format!("Auto-play: every {n} s"),
                None => "Auto-play: off".into(),
            })
            .small()
            .on_click(cx.listener(move |this, _, _, cx| {
                let secs = autoplay.is_none().then_some(n);
                let what = secs.map_or("off".into(), |s| format!("{s} s"));
                this.send(
                    format!("Auto-play {what}"),
                    Command::Demo(DemoCommand::AutoPlay { secs }),
                    cx,
                )
            }));
        let mut bar = h_flex()
            .gap_1()
            .flex_wrap()
            .child(if sim {
                sim_button.primary()
            } else {
                sim_button.warning()
            })
            .child(if autoplay.is_some() {
                play.primary()
            } else {
                play.outline()
            });
        for (id, label, secs) in [
            ("autoplay-less", "−", n.saturating_sub(1).max(1)),
            ("autoplay-more", "+", (n + 1).min(30)),
        ] {
            bar = bar.child(
                Button::new(id)
                    .label(label)
                    .small()
                    .ghost()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send(
                            format!("Auto-play {secs} s"),
                            Command::Demo(DemoCommand::AutoPlay { secs: Some(secs) }),
                            cx,
                        )
                    })),
            );
        }
        bar.into_any_element()
    }

    fn running_el(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let s = &self.status;
        let mut running = v_flex().gap_1();
        if s.running.is_empty() {
            running = running.child(div().text_xs().text_color(theme.muted_foreground).child(
                if s.paused {
                    "No agents at work: the queue is paused."
                } else {
                    "No agents at work."
                },
            ));
        }
        for (i, r) in s.running.iter().enumerate() {
            let line = format!("{} → {} · {}", r.agent, r.task_title, r.row_title);
            let acts = if r.simulated {
                self.acts_el(i, &r.task, cx)
            } else {
                div()
                    .text_xs()
                    .text_color(theme.warning)
                    .child("real claude")
                    .into_any_element()
            };
            running = running.child(
                v_flex()
                    .gap_0p5()
                    .p_1p5()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .child(div().text_sm().child(line))
                    .child(acts),
            );
        }
        running.into_any_element()
    }

    fn acts_el(&self, i: usize, task: &TaskId, cx: &mut Context<Self>) -> AnyElement {
        let acts: [(&str, DemoAct); 5] = [
            (
                "Complete",
                DemoAct::Complete {
                    summary: "(demo) Done.".into(),
                },
            ),
            (
                "Block",
                DemoAct::Ask {
                    question: "(demo) Should this return 404 or an empty list?".into(),
                },
            ),
            (
                "Permission",
                DemoAct::Permission {
                    tool: "Bash".into(),
                },
            ),
            ("Context full", DemoAct::ContextFull),
            ("Fail", DemoAct::Crash),
        ];
        let mut row = h_flex().gap_1();
        for (j, (label, act)) in acts.into_iter().enumerate() {
            let task = task.clone();
            let b = Button::new(("act", i * 10 + j))
                .label(label)
                .xsmall()
                .on_click(
                    cx.listener(move |this, _, _, cx| this.act(task.clone(), act.clone(), cx)),
                );
            row = row.child(match j {
                0 => b.primary(),
                4 => b.danger(),
                _ => b.outline(),
            });
        }
        row.into_any_element()
    }

    fn queue_el(&self, cx: &mut Context<Self>) -> AnyElement {
        let paused = self.status.paused;
        let max = self.status.max_parallel_agents;
        let pause = Button::new("pause")
            .label(if paused {
                "Resume queue"
            } else {
                "Pause queue"
            })
            .small()
            .on_click(cx.listener(move |this, _, _, cx| {
                let (what, cmd) = if paused {
                    ("Resumed", Command::OrchestratorResume)
                } else {
                    ("Paused", Command::OrchestratorPause)
                };
                this.send(what.into(), cmd, cx)
            }));
        let mut bar = h_flex()
            .gap_1()
            .flex_wrap()
            .child(
                Button::new("tick")
                    .label("Tick")
                    .small()
                    .outline()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.send("Tick".into(), Command::Demo(DemoCommand::Tick), cx)
                    })),
            )
            .child(if paused {
                pause.primary()
            } else {
                pause.outline()
            })
            .child(div().text_sm().child(format!("Max parallel agents: {max}")));
        for (id, label, to) in [
            ("max-less", "−", max.saturating_sub(1).max(1)),
            ("max-more", "+", (max + 1).min(10)),
        ] {
            bar = bar.child(
                Button::new(id)
                    .label(label)
                    .small()
                    .ghost()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let patch =
                            serde_json::json!({ "orchestrator": { "max_parallel_agents": to } });
                        this.send(
                            format!("Max parallel agents {to}"),
                            Command::ConfigPatch { patch },
                            cx,
                        )
                    })),
            );
        }
        bar.into_any_element()
    }

    fn time_el(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let ahead = self.status.clock_offset_secs / 60;
        let mut bar = h_flex().gap_1().flex_wrap();
        let buttons: [(&str, &str, MakeCommand); 6] = [
            ("fire", "Fire due reminders and snoozes now", || {
                Command::Demo(DemoCommand::FireDue)
            }),
            ("dnd-on", "Do not disturb 1 h", || Command::DndSet {
                until: Some(chrono::Utc::now() + chrono::Duration::hours(1)),
            }),
            ("dnd-off", "Do not disturb off", || Command::DndSet {
                until: None,
            }),
            ("limit-high", "Claude weekly usage 86%", || demo_limits(86)),
            ("limit-low", "Claude usage back to 10%", || demo_limits(10)),
            ("pd-incident", "PagerDuty incident", demo_incident),
        ];
        for (id, label, make) in buttons {
            bar =
                bar.child(Button::new(id).label(label).small().outline().on_click(
                    cx.listener(move |this, _, _, cx| this.send(label.into(), make(), cx)),
                ));
        }
        if ahead > 0 {
            bar = bar.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("Clock is {ahead} min ahead")),
            );
        }
        bar.into_any_element()
    }

    fn log_el(&self, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let mut log = v_flex().gap_0p5();
        for line in self.log.iter().rev() {
            log = log.child(div().text_xs().text_color(muted).child(line.clone()));
        }
        log.into_any_element()
    }

    fn header_el(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child("Demo controls"))
                    .child(
                        div()
                            .px_1p5()
                            .rounded_sm()
                            .border_1()
                            .border_color(theme.warning)
                            .text_xs()
                            .text_color(theme.warning)
                            .child("Demo"),
                    ),
            )
            .child(div().text_xs().text_color(theme.muted_foreground).child(
                "Everything here goes to the demo profile only. Ctrl+Shift+F12 reopens this window.",
            ))
            .into_any_element()
    }
}

impl Render for DemoControls {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (bg, fg) = (cx.theme().background, cx.theme().foreground);
        let scenarios = Button::new("round-trip")
            .label("@claude round trip")
            .small()
            .outline()
            .on_click(cx.listener(|this, _, _, cx| this.claude_round_trip(cx)));
        let scenarios = h_flex().gap_1().flex_wrap().child(scenarios).child(
            Button::new("yolo-signoff")
                .label("YOLO feature to signoff")
                .small()
                .outline()
                .on_click(cx.listener(|this, _, _, cx| this.yolo_to_signoff(cx))),
        );
        v_flex()
            .id("demo-controls")
            .size_full()
            .overflow_y_scrollbar()
            .p_3()
            .bg(bg)
            .text_color(fg)
            .child(self.header_el(cx))
            .child(section("TARGET ROW (needs a PR or work item)", cx).child(self.rows_el(cx)))
            .child(section("INTEGRATION EVENTS", cx).child(self.events_el(cx)))
            .child(
                section("AGENTS", cx)
                    .child(self.agents_bar(cx))
                    .child(self.running_el(cx)),
            )
            .child(section("ORCHESTRATOR", cx).child(self.queue_el(cx)))
            .child(section("TIME AND NOTIFICATIONS", cx).child(self.time_el(cx)))
            .child(section("SCENARIOS", cx).child(scenarios))
            .child(section("LOG", cx).child(self.log_el(cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_yolo_scenario_makes_a_yolo_feature_with_simulated_agents_running() {
        let cmds: Vec<Command> = yolo_scenario().into_iter().map(|(_, c)| c).collect();
        assert!(cmds.contains(&Command::Demo(DemoCommand::Agents { simulated: true })));
        assert!(cmds.contains(&Command::OrchestratorResume));
        assert!(
            cmds.iter()
                .any(|c| matches!(c, Command::Demo(DemoCommand::AutoPlay { secs: Some(_) })))
        );
        // The row comes last, so its first task already runs simulated.
        assert!(matches!(
            cmds.last(),
            Some(Command::RowCreate(r)) if r.yolo && r.kind == pabrica_core::RowKind::Feature
        ));
    }
}
