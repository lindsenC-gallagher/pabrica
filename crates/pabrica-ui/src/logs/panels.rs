//! The Logs page's right-hand panels: Filters (rules and saved sets), Bookmarks, Summary ("what
//! this log says") and Trace (a request followed across the open logs, as a waterfall).

use gpui::{
    AnyElement, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use pabrica_logs::cluster;
use pabrica_logs::filter::{Op, Rule, RuleAction, Target};
use pabrica_logs::view::{clusters, tracer};

use super::rows::{self, Draw};
use super::viewer::LogTab;
use super::{LogsPage, Side, logic};
use crate::form_frame::named_box;
use crate::tab_scroll::{TabRow, tab_row};

pub struct Panels {
    value: Entity<InputState>,
    preset: Entity<InputState>,
    tag: Entity<InputState>,
    marks: Entity<InputState>,
    trace_id: Entity<InputState>,
    action: RuleAction,
    target: Target,
    op: Op,
    summary: Option<clusters::Run>,
    trace: Option<tracer::Run>,
}

pub fn subscriptions(p: &Panels, _: &mut Window, cx: &mut Context<LogsPage>) -> Vec<Subscription> {
    vec![
        cx.subscribe(&p.value, |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.add_typed_rule(cx);
            }
        }),
        cx.subscribe(&p.preset, |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.save_preset(cx);
            }
        }),
        cx.subscribe(&p.marks, |_, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        }),
        cx.subscribe(&p.trace_id, |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                let id = this.panels.trace_id.read(cx).value().trim().to_owned();
                this.trace(id, cx);
            }
        }),
    ]
}

impl Panels {
    pub fn new(window: &mut Window, cx: &mut Context<LogsPage>) -> Self {
        let input = |p: &'static str, window: &mut Window, cx: &mut Context<LogsPage>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(p))
        };
        Self {
            value: input("Value, Enter adds the rule", window, cx),
            preset: input("Save these rules as…", window, cx),
            tag: input("for the next bookmark", window, cx),
            marks: input("the bookmarks", window, cx),
            trace_id: input("Request or trace id", window, cx),
            action: RuleAction::Include,
            target: Target::Line,
            op: Op::Contains,
            summary: None,
            trace: None,
        }
    }

    pub fn tag(&self, cx: &gpui::App) -> String {
        self.tag.read(cx).value().trim().to_owned()
    }

    pub fn poll(&mut self, _: &[Entity<LogTab>], _: usize, _: &mut Context<LogsPage>) -> bool {
        let mut changed = false;
        if let Some(s) = &mut self.summary {
            changed |= s.poll() || s.running();
        }
        if let Some(t) = &mut self.trace {
            changed |= t.poll() || t.running();
        }
        changed
    }

    pub fn start_summary(&mut self, tabs: &[Entity<LogTab>], active: usize, cx: &gpui::App) {
        self.summary = tabs.get(active).map(|t| {
            let d = &t.read(cx).doc;
            clusters::Run::start(d.log.clone(), d.filter.visible.clone())
        });
    }

    pub fn start_trace(&mut self, id: String, tabs: &[Entity<LogTab>], cx: &mut Context<LogsPage>) {
        let sources = tabs
            .iter()
            .map(|t| {
                let t = t.read(cx);
                tracer::Source {
                    title: t.title.clone(),
                    path: t.doc.path.clone(),
                    log: t.doc.log.clone(),
                    format: t.doc.format,
                }
            })
            .collect();
        self.trace = Some(tracer::Run::start(id, sources));
    }
}

fn target_label(t: &Target) -> String {
    match t {
        Target::Line => "Anywhere".into(),
        Target::Level => "Level".into(),
        Target::Logger => "Logger".into(),
        Target::Thread => "Thread".into(),
        Target::Message => "Message".into(),
        Target::Field(f) => f.clone(),
    }
}

impl LogsPage {
    fn add_typed_rule(&mut self, cx: &mut Context<Self>) {
        let value = self.panels.value.read(cx).value().trim().to_owned();
        if value.is_empty() {
            return;
        }
        let p = &self.panels;
        let rule = Rule::simple(p.action, p.target.clone(), p.op, &value);
        self.add_rule(rule, cx);
    }

    fn save_preset(&mut self, cx: &mut Context<Self>) {
        let name = self.panels.preset.read(cx).value().trim().to_owned();
        let Some(rules) = self.active_tab().map(|t| t.read(cx).doc.rules.clone()) else {
            return;
        };
        if name.is_empty() {
            return;
        }
        self.settings.save_preset(&name, rules);
        let _ = self.settings.save(&self.dir);
        self.status = Some(format!("Saved the rules as \"{name}\"."));
        cx.notify();
    }

    /// Asks Claude what the shown lines say, in a new chat; the local count stays as it is.
    pub(super) fn ask_claude(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else {
            self.status = Some("Open a log first.".into());
            return cx.notify();
        };
        let t = tab.read(cx);
        let d = &t.doc;
        let visible = d.filter.visible.clone();
        let total = visible.as_ref().map_or(d.log.line_count(), |v| v.len());
        let lines: Vec<(usize, &str)> = logic::ask_sample(total, logic::ASK_LINES)
            .into_iter()
            .filter_map(|i| {
                let n = visible
                    .as_ref()
                    .map_or(Some(i), |v| v.get(i).map(|n| *n as usize))?;
                Some((i, d.log.line(n)?))
            })
            .collect();
        let top: Vec<(u64, String)> = self
            .panels
            .summary
            .as_ref()
            .and_then(|r| r.result.as_ref())
            .map(|o| {
                o.top
                    .iter()
                    .map(|c| (c.count as u64, c.template.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let prompt = logic::claude_prompt(&t.title, total, &lines, &top);
        self.status = Some(format!("Asked Claude about {} lines.", lines.len()));
        window.dispatch_action(Box::new(crate::chat::AskText { prompt }), cx);
        cx.notify();
    }

    fn edit_rules(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Vec<Rule>)) {
        self.with_active(cx, |t| f(&mut t.doc.rules.rules));
        self.rules_changed(cx);
    }

    /// Clear all, with an undo toast that puts the rules back.
    fn clear_rules(&mut self, cx: &mut Context<Self>) {
        let Some(old) = self
            .active_tab()
            .map(|t| t.read(cx).doc.rules.rules.clone())
        else {
            return;
        };
        if old.is_empty() {
            return;
        }
        let this = cx.entity().downgrade();
        crate::undo::push(
            format!("Cleared {} filter rules", old.len()),
            move |cx| {
                let _ = this.update(cx, |p, cx| p.edit_rules(cx, |r| *r = old));
            },
            cx,
        );
        self.edit_rules(cx, |r| r.clear());
    }

    pub(super) fn render_side(
        &mut self,
        side: Side,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let mut rows = self.side_rows.draw(window);
        let body = match side {
            Side::Filters => self.render_filters(&mut rows, cx),
            Side::Bookmarks => self.render_bookmarks(&mut rows, cx),
            Side::Summary => self.render_summary(&mut rows, cx),
            Side::Trace => self.render_trace(&mut rows, cx),
        };
        let keys = match side {
            _ if rows.is_empty() => "",
            Side::Filters => "j k move · Enter turns the rule on or off · Esc goes back to the log",
            _ => "j k move · Enter goes to the line · Space shows it and stays here",
        };
        self.side_rows.drawn(rows);
        rows::keys(
            div().id("logs-side"),
            |p| &mut p.side_rows,
            &self.side_rows,
            cx,
        )
        .debug_selector(|| "logs-side".into())
        .w(px(380.0))
        .flex_none()
        .h_full()
        .p_2()
        .border_l_1()
        .border_color(theme.border)
        .overflow_y_scroll()
        .when(!keys.is_empty(), |d| d.child(muted(keys, &theme).pb_2()))
        .child(body)
        .into_any_element()
    }

    /// A part of the side panel, which scrolls when Tab gets to it.
    fn side_row(&self, id: impl Into<gpui::ElementId>, el: gpui::Div) -> TabRow {
        tab_row(id, el, &self.side_rows.scroll, &self.side_rows.focus)
    }

    fn render_filters(&mut self, rows: &mut Draw, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let rules = self
            .active_tab()
            .map(|t| t.read(cx).doc.rules.rules.clone())
            .unwrap_or_default();
        let fields = self
            .active_tab()
            .map(|t| t.read(cx).doc.sample_field_names(40))
            .unwrap_or_default();
        let me = cx.entity().downgrade();
        let mut list = v_flex().gap_1();
        if rules.is_empty() {
            list = list.child(muted(
                "No rules. Press F on a line of the log, right-click a value, or add one below. The first Show or Hide that matches decides; Highlights always paint.",
                &theme,
            ));
        }
        for (i, r) in rules.iter().enumerate() {
            let on = r.enabled;
            let toggle = move |this: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
                this.edit_rules(cx, |r| {
                    if let Some(r) = r.get_mut(i) {
                        r.enabled = !r.enabled
                    }
                })
            };
            let row = h_flex().id(("logs-rule", i));
            let row = rows
                .row(row, false, std::rc::Rc::new(toggle), cx)
                .gap_1()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .whitespace_normal()
                        .when(!on, |d| d.text_color(theme.muted_foreground).line_through())
                        .child(logic::describe_rule(r)),
                )
                .child(
                    Button::new(("logs-rule-on", i))
                        .label(if on { "On" } else { "Off" })
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.edit_rules(cx, |r| r[i].enabled = !r[i].enabled)
                        })),
                )
                .child(
                    Button::new(("logs-rule-up", i))
                        .label("↑")
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if i > 0 {
                                this.edit_rules(cx, |r| r.swap(i, i - 1))
                            }
                        })),
                )
                .child(
                    Button::new(("logs-rule-x", i))
                        .label("✕")
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.edit_rules(cx, |r| {
                                r.remove(i);
                            })
                        })),
                );
            list = list.child(self.side_row(("rule-row", i), div().child(row)));
        }
        let p = &self.panels;
        let action = Button::new("logs-rule-action")
            .label(match p.action {
                RuleAction::Include => "Show",
                RuleAction::Exclude => "Hide",
                RuleAction::Highlight => "Highlight",
            })
            .xsmall()
            .outline()
            .dropdown_menu({
                let me = me.clone();
                move |mut menu, _, _| {
                    for (l, a) in [
                        ("Show", RuleAction::Include),
                        ("Hide", RuleAction::Exclude),
                        ("Highlight", RuleAction::Highlight),
                    ] {
                        let me = me.clone();
                        menu = menu.item(PopupMenuItem::new(l).on_click(move |_, _, cx| {
                            let _ = me.update(cx, |t, cx| {
                                t.panels.action = a;
                                cx.notify();
                            });
                        }));
                    }
                    menu
                }
            });
        let targets: Vec<Target> = [
            Target::Line,
            Target::Level,
            Target::Logger,
            Target::Thread,
            Target::Message,
        ]
        .into_iter()
        .chain(fields.into_iter().map(Target::Field))
        .collect();
        let target = Button::new("logs-rule-target")
            .label(target_label(&p.target))
            .xsmall()
            .outline()
            .dropdown_menu({
                let me = me.clone();
                move |mut menu, _, _| {
                    for t in targets.clone() {
                        let me = me.clone();
                        menu = menu.item(PopupMenuItem::new(target_label(&t)).on_click(
                            move |_, _, cx| {
                                let _ = me.update(cx, |p, cx| {
                                    p.panels.target = t.clone();
                                    cx.notify();
                                });
                            },
                        ));
                    }
                    menu
                }
            });
        let op = Button::new("logs-rule-op")
            .label(match p.op {
                Op::Contains => "contains",
                Op::Is => "is",
                Op::IsNot => "is not",
                Op::Matches => "matches",
            })
            .xsmall()
            .outline()
            .dropdown_menu({
                let me = me.clone();
                move |mut menu, _, _| {
                    for (l, o) in [
                        ("contains", Op::Contains),
                        ("is", Op::Is),
                        ("is not", Op::IsNot),
                        ("matches", Op::Matches),
                    ] {
                        let me = me.clone();
                        menu = menu.item(PopupMenuItem::new(l).on_click(move |_, _, cx| {
                            let _ = me.update(cx, |p, cx| {
                                p.panels.op = o;
                                cx.notify();
                            });
                        }));
                    }
                    menu
                }
            });
        let presets = self.settings.filter_presets.clone();
        let load = Button::new("logs-presets")
            .label("Saved sets")
            .xsmall()
            .outline()
            .dropdown_menu(move |mut menu, _, _| {
                if presets.is_empty() {
                    return menu.item(PopupMenuItem::new("None saved yet").disabled(true));
                }
                for pr in presets.clone() {
                    let me = me.clone();
                    let me2 = me.clone();
                    let name = pr.name.clone();
                    let kept = pr.rules.clone();
                    menu = menu
                        .item(
                            PopupMenuItem::new(format!("Load \"{}\"", pr.name)).on_click(
                                move |_, _, cx| {
                                    let rules = pr.rules.clone();
                                    let _ = me.update(cx, |p, cx| {
                                        p.edit_rules(cx, |r| *r = rules.rules.clone())
                                    });
                                },
                            ),
                        )
                        .item(PopupMenuItem::new(format!("Forget \"{name}\"")).on_click(
                            move |_, _, cx| {
                                let _ = me2.update(cx, |p, cx| {
                                    let (this, n, rules) =
                                        (cx.entity().downgrade(), name.clone(), kept.clone());
                                    crate::undo::push(
                                        format!("Forgot the saved set {}", crate::undo::quoted(&n)),
                                        move |cx| {
                                            let _ = this.update(cx, |p, cx| {
                                                p.settings.save_preset(&n, rules);
                                                let _ = p.settings.save(&p.dir);
                                                cx.notify();
                                            });
                                        },
                                        cx,
                                    );
                                    p.settings.forget_preset(&name);
                                    let _ = p.settings.save(&p.dir);
                                    cx.notify();
                                });
                            },
                        ));
                }
                menu
            });
        v_flex()
            .gap_2()
            .child(title("Filters"))
            .child(list)
            .child(self.side_row(
                "rule-kind",
                h_flex().gap_1().child(action).child(target).child(op),
            ))
            .child(self.side_row("rule-value", div().child(Input::new(&p.value).small())))
            .child(
                self.side_row(
                    "rule-add",
                    h_flex()
                        .gap_1()
                        .child(
                            Button::new("logs-rule-add")
                                .label("Add rule")
                                .child(crate::keymap::key_hint("Enter"))
                                .xsmall()
                                .primary()
                                .on_click(cx.listener(|this, _, _, cx| this.add_typed_rule(cx))),
                        )
                        .child(
                            Button::new("logs-rule-clear")
                                .label("Clear all")
                                .xsmall()
                                .ghost()
                                .on_click(cx.listener(|this, _, _, cx| this.clear_rules(cx))),
                        ),
                ),
            )
            .child(title("Saved sets"))
            .child(self.side_row("rule-sets", h_flex().gap_1().child(load)))
            .child(self.side_row("rule-save", div().child(Input::new(&p.preset).small())))
            .into_any_element()
    }

    fn render_bookmarks(&mut self, rows: &mut Draw, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let needle = self.panels.marks.read(cx).value().trim().to_owned();
        let found = self.bookmarks.search_tags(&needle);
        let mut list = v_flex().gap_1();
        if found.is_empty() {
            list = list.child(muted(
                "No bookmarks. Ctrl+B or right-click marks a line; F2 and Shift+F2 step through them.",
                &theme,
            ));
        }
        for (i, (path, b)) in found.into_iter().take(500).enumerate() {
            let label = if b.tag.is_empty() {
                format!("{}:{}", super::file_name(&path), b.line + 1)
            } else {
                format!("{}  ({}:{})", b.tag, super::file_name(&path), b.line + 1)
            };
            let line = b.line;
            let jump = move |this: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
                let key = pabrica_logs::view::bookmarks::path_key(&path);
                let at = this.tabs.iter().position(|t| {
                    pabrica_logs::view::bookmarks::path_key(&t.read(cx).doc.path) == key
                });
                match at {
                    Some(i) => this.show_tab(i, cx),
                    None => {
                        this.open_path(&path, cx);
                    }
                }
                this.with_active(cx, |t| t.go_to_line(line));
            };
            let row = v_flex().id(("logs-mark", i));
            list = list.child(
                rows.row(row, true, std::rc::Rc::new(jump), cx)
                    .px_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|d| d.bg(theme.accent))
                    .child(div().text_sm().child(label))
                    .child(muted(&b.preview, &theme)),
            );
        }
        v_flex()
            .gap_2()
            .child(title("Bookmarks"))
            .child(self.side_row(
                "mark-tag",
                div().child(named_box("Tag", &self.panels.tag, cx)),
            ))
            .child(self.side_row(
                "mark-find",
                div().child(named_box("Search", &self.panels.marks, cx)),
            ))
            .child(list)
            .into_any_element()
    }

    fn render_summary(&mut self, rows: &mut Draw, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let head = self.side_row("summary-head", h_flex()
            .gap_1()
            .child(title("What this log says"))
            .child(div().flex_1())
            .child(
                Button::new("logs-ask-claude")
                    .label("Ask Claude")
                    .child(crate::keymap::key_hint("A"))
                    .xsmall()
                    .ghost()
                    .tooltip("Claude reads the lines shown (capped, secrets hidden) and says what they mean. It only reads.")
                    .on_click(cx.listener(|this, _, window, cx| this.ask_claude(window, cx))),
            )
            .child(
                Button::new("logs-recount")
                    .label("Recount")
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.panels.start_summary(&this.tabs, this.active, cx);
                        cx.notify();
                    })),
            ));
        let Some(run) = &self.panels.summary else {
            return v_flex()
                .gap_2()
                .child(head)
                .child(muted("Open a log first.", &theme))
                .into_any_element();
        };
        let Some(out) = &run.result else {
            return v_flex()
                .gap_2()
                .child(head)
                .child(muted(
                    &format!("Counting… {:.0}%", run.fraction() * 100.0),
                    &theme,
                ))
                .into_any_element();
        };
        let mut list = v_flex().gap_1().child(muted(
            &format!(
                "{} sentences over {} lines. Numbers read as <n>, ids as <id>, quoted text as <str>.",
                pabrica_logs::fmt_count(out.distinct),
                pabrica_logs::fmt_count(out.lines)
            ),
            &theme,
        ));
        for (i, c) in out.top.iter().take(200).enumerate() {
            let (line, re1, re2) = (
                c.first_line as usize,
                cluster::template_regex(&c.template),
                cluster::template_regex(&c.template),
            );
            let jump = move |this: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
                this.with_active(cx, |t| t.go_to_line(line));
            };
            let row = h_flex().id(("logs-cluster", i));
            let row = rows
                .row(row, true, std::rc::Rc::new(jump), cx)
                .gap_2()
                .items_start()
                .cursor_pointer()
                .hover(|d| d.bg(theme.accent))
                .child(
                    div()
                        .w(px(64.0))
                        .flex_none()
                        .text_xs()
                        .text_color(theme.primary)
                        .child(pabrica_logs::fmt_count(c.count)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .whitespace_normal()
                        .child(c.template.clone()),
                )
                .child(
                    Button::new(("logs-cluster-only", i))
                        .label("only")
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.add_rule(
                                Rule::simple(RuleAction::Include, Target::Line, Op::Matches, &re1),
                                cx,
                            )
                        })),
                )
                .child(
                    Button::new(("logs-cluster-hide", i))
                        .label("hide")
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.add_rule(
                                Rule::simple(RuleAction::Exclude, Target::Line, Op::Matches, &re2),
                                cx,
                            )
                        })),
                );
            list = list.child(self.side_row(("cluster-row", i), div().child(row)));
        }
        v_flex().gap_2().child(head).child(list).into_any_element()
    }

    fn render_trace(&mut self, rows: &mut Draw, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let head = v_flex()
            .gap_1()
            .child(title("Trace a request"))
            .child(muted(
                "Every open log is searched for the id, then for the ids found beside it, up to five rounds.",
                &theme,
            ))
            .child(self.side_row("trace-id", div().child(Input::new(&self.panels.trace_id).small())));
        let Some(run) = &self.panels.trace else {
            return head.into_any_element();
        };
        let found = match &run.result {
            None => {
                return head
                    .child(muted(&format!("Round {}…", run.round()), &theme))
                    .into_any_element();
            }
            Some(Err(e)) => return head.child(muted(e, &theme)).into_any_element(),
            Some(Ok(f)) => f,
        };
        let mut body = v_flex().gap_1();
        let failed = found.failed_at().map(|h| h.source);
        body = body.child(muted(
            &format!(
                "{} hops, {} ids, {} lines over {}{}{}",
                found.hops.len(),
                found.ids.len(),
                found.entries.len(),
                pabrica_logs::fmt_gap(found.nanos()).trim(),
                if found.capped {
                    ", stopped at a cap"
                } else {
                    ""
                },
                failed
                    .and_then(|s| found.titles.get(s as usize))
                    .map(|t| format!(", failed at {t}"))
                    .unwrap_or_default()
            ),
            &theme,
        ));
        for w in &found.zone_warnings {
            body = body.child(div().text_xs().text_color(theme.warning).child(w.clone()));
        }
        // The waterfall: one bar per hop, placed and sized by time.
        let first = found.hops.iter().map(|h| h.first).min().unwrap_or(0);
        let span = found.nanos().max(1) as f32;
        for (i, h) in found.hops.iter().enumerate() {
            let left = (h.first - first) as f32 / span;
            let width = (h.nanos() as f32 / span).max(0.01);
            let name = found
                .titles
                .get(h.source as usize)
                .cloned()
                .unwrap_or_default();
            let link = found
                .link_of(h.source)
                .map(|l| l.describe())
                .unwrap_or_default();
            let bad = h.outcome == pabrica_logs::trace::Outcome::Failed;
            let (src, line) = (
                h.source as usize,
                h.lines.first().copied().unwrap_or(0) as usize,
            );
            let path = found.paths.get(src).cloned();
            let jump = move |this: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
                if let Some(p) = &path {
                    this.jump_to(p, line, cx);
                }
            };
            let row = v_flex().id(("logs-hop", i));
            body = body.child(
                rows.row(row, true, std::rc::Rc::new(jump), cx)
                    .cursor_pointer()
                    .child(div().text_xs().child(format!(
                        "{name}  {}",
                        pabrica_logs::fmt_gap(h.nanos()).trim()
                    )))
                    .child(
                        div().h(px(8.0)).w_full().relative().child(
                            div()
                                .absolute()
                                .h_full()
                                .left(gpui::relative(left.min(0.99)))
                                .w(gpui::relative(width.min(1.0 - left.min(0.99))))
                                .rounded_sm()
                                .bg(if bad { theme.danger } else { theme.primary }),
                        ),
                    )
                    .when(!link.is_empty(), |d| d.child(muted(&link, &theme))),
            );
        }
        body = body.child(title("Lines"));
        for (i, e) in found.entries.iter().take(300).enumerate() {
            let (src, line) = (e.source as usize, e.line as usize);
            let path = found.paths.get(src).cloned();
            let text = self
                .tabs
                .iter()
                .find(|t| Some(&t.read(cx).doc.path) == path.as_ref())
                .and_then(|t| t.read(cx).doc.line_text(line).map(str::to_owned))
                .unwrap_or_default();
            let name = found.titles.get(src).cloned().unwrap_or_default();
            let jump = move |this: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
                if let Some(p) = &path {
                    this.jump_to(p, line, cx);
                }
            };
            let row = div().id(("logs-trace-line", i));
            body = body.child(
                rows.row(row, true, std::rc::Rc::new(jump), cx)
                    .text_xs()
                    .cursor_pointer()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .hover(|d| d.bg(theme.accent))
                    .child(format!("{name}: {text}")),
            );
        }
        head.child(body).into_any_element()
    }

    /// Shows `line` of the tab holding `path`.
    fn jump_to(&mut self, path: &std::path::Path, line: usize, cx: &mut Context<Self>) {
        if let Some(i) = self.tabs.iter().position(|t| t.read(cx).doc.path == path) {
            self.show_tab(i, cx);
            self.with_active(cx, |t| t.go_to_line(line));
        }
    }
}

fn title(text: &str) -> gpui::Div {
    div()
        .text_sm()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(text.to_owned())
}

fn muted(text: &str, theme: &gpui_component::Theme) -> gpui::Div {
    div()
        .text_xs()
        .text_color(theme.muted_foreground)
        .whitespace_normal()
        .child(text.to_owned())
}
