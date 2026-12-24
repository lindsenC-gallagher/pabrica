//! The Pipeline and Usage sections (DECISIONS U3).

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::chart::BarChart;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::switch::Switch;
use gpui_component::{ActiveTheme, Selectable, Sizable, h_flex, v_flex};
use pabrica_config::{Effort, lookup};
use pabrica_core::CLAUDE_KINDS;
use pabrica_core::{
    EntityRef, RowId, RowKind, TaskKind, UsageGroup, UsageRange, UsageSummary, UsageTotals,
};
use serde_json::{Value, json};

use super::form::{self, FieldKind};
use super::{OpenEntity, SettingsPage};

/// `812`, `51.1k` or `1.23M`.
pub(super) fn tokens_text(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.2}M", n as f64 / 1e6),
    }
}

/// `$0.13`, or `<$0.01` for a cost too small to show.
pub(super) fn cost_text(c: f64) -> String {
    if c > 0.0 && c < 0.005 {
        "<$0.01".into()
    } else {
        format!("${c:.2}")
    }
}

/// A column of the "Each task" table. The pickers have a fixed width, and the task and the skill
/// shrink together, so the columns are in line in a small window too.
fn task_column(width: f32, shrinks: bool) -> gpui::Div {
    let d = div().w(px(width)).min_w_0();
    if shrinks { d } else { d.flex_none() }
}

impl SettingsPage {
    /// The Pipeline page: per task kind, the model, the effort and whether it starts clean.
    pub(super) fn pipeline(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let mut col = v_flex().gap_1().child(div().text_sm().text_color(muted).pb_2().child(
            "The tasks a new row gets, in order. Rows you already have keep theirs. Reset goes back to pabrica's list.",
        ));
        for kind in RowKind::ALL {
            col = col.child(self.row_pipeline(kind, cx));
        }
        col = col
            .child(self.section_title("Tasks from events", cx))
            .child(div().text_sm().text_color(muted).pb_2().child(
                "What GitHub, GitLab and Azure DevOps events add to a row. Switch one off to handle that yourself.",
            ))
            .child(self.event_switches(cx));
        col = col
            .child(self.section_title("Each task", cx))
            .child(div().text_sm().text_color(muted).pb_2().child(
                "For each task, pick the model and effort, a clean session or the row's earlier one, a skill to run (such as pr-summarise), and your own instructions. Yours go after the built-in prompt.",
            ))
            .child(
                h_flex()
                    .gap_2()
                    .text_xs()
                    .text_color(muted)
                    .child(task_column(200.0, true).child("Task"))
                    .child(task_column(136.0, false).child("Model"))
                    .child(task_column(136.0, false).child("Effort"))
                    .child(task_column(56.0, false).child("Clean session"))
                    .child(task_column(140.0, true).child("Skill")),
            );
        for kind in CLAUDE_KINDS {
            col = col.child(self.pipeline_row(kind, window, cx));
        }
        let shown = self.config.agents.chat_effort;
        let shown = shown.map_or("Claude default".to_owned(), |e| e.as_str().to_owned());
        let path = "agents.chat_effort";
        let effort = self.kind_picker(path.into(), shown, efforts(), cx);
        col.child(self.section_title("Ask Claude", cx))
            .child(self.model_row(None, "Ask Claude", "The chat panel's model.", window, cx))
            .child(self.row(path, "Effort", "How hard Ask Claude thinks.", effort, cx))
    }

    fn pipeline_row(
        &mut self,
        kind: TaskKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let a = &self.config.agents;
        let default_model = pabrica_core::default_model(kind);
        let models: Vec<(String, Value)> = form::TASK_MODELS
            .iter()
            .map(|m| match *m == default_model {
                true => (format!("{m} (default)"), Value::Null),
                false => ((*m).to_owned(), json!(m)),
            })
            .collect();
        let model = a.model_for(kind);
        let model_shown = models
            .iter()
            .find(|(l, _)| l.split(' ').next() == Some(model.as_str()))
            .map_or(model.clone(), |(l, _)| l.clone());
        let effort_shown = a
            .effort
            .get(&kind)
            .map_or("Claude default".to_owned(), |e| e.as_str().to_owned());
        let clean = a.clean_session(kind);
        let clean_path = form::kind_path("clean_session", kind);
        let default_clean = pabrica_core::default_clean_session(kind);
        let switch = Switch::new(SharedString::from(format!("clean-{clean_path}")))
            .checked(clean)
            .tooltip(if default_clean {
                "On by default: it judges the work without the author's context"
            } else {
                "Off by default: it carries on the row's earlier session (Plan: Research's; fixes: Develop's)"
            })
            .on_click(cx.listener(move |p, on: &bool, _, cx| {
                let patch = form::override_patch(&p.value, &clean_path, json!(on), json!(default_clean));
                p.apply(clean_path.clone(), patch, cx);
            }));
        let model_pick = self.kind_picker(form::kind_path("models", kind), model_shown, models, cx);
        // A skill name, e.g. pr-summarise: the task's prompt then says "Run /<skill>".
        let skill = self.text(
            &form::kind_path("skills", kind),
            FieldKind::Optional,
            140.0,
            window,
            cx,
        );
        let effort_pick =
            self.kind_picker(form::kind_path("effort", kind), effort_shown, efforts(), cx);
        let instructions_path = form::kind_path("instructions", kind);
        let instructions = self.area(
            &instructions_path,
            FieldKind::Optional,
            1,
            "Extra instructions. Ctrl+Enter saves.",
            window,
            cx,
        );
        let error = self.errors.get(&instructions_path).cloned();
        let danger = cx.theme().danger;
        v_flex()
            .py_1()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(task_column(200.0, true).text_sm().child(kind.label()))
                    .child(task_column(136.0, false).child(model_pick))
                    .child(task_column(136.0, false).child(effort_pick))
                    .child(task_column(56.0, false).child(switch))
                    .child(task_column(140.0, true).child(skill.w_full())),
            )
            .child(div().pl_4().child(instructions))
            .when_some(error, |c, e| {
                c.child(div().pl_4().text_xs().text_color(danger).child(e))
            })
    }

    /// A switch per task kind that events make; off stops events making it.
    fn event_switches(&mut self, cx: &mut Context<Self>) -> gpui::Div {
        let off = self.config.orchestrator.event_tasks_off.clone();
        let mut grid = h_flex().flex_wrap().gap_x_6().gap_y_2();
        for kind in pabrica_core::EVENT_TASK_KINDS {
            let off = off.clone();
            let switch = Switch::new(SharedString::from(format!("event-task-{kind:?}")))
                .checked(!off.contains(&kind))
                .label(kind.label())
                .on_click(cx.listener(move |p, on: &bool, _, cx| {
                    let next = form::toggle_kind(&off, kind, !*on);
                    let value = if next.is_empty() {
                        Value::Null
                    } else {
                        json!(next)
                    };
                    let path = "orchestrator.event_tasks_off".to_owned();
                    let patch = form::edit(&p.value, &path, value);
                    p.apply(path, patch, cx);
                }));
            grid = grid.child(div().w(px(220.0)).child(switch));
        }
        grid
    }

    /// One row kind's tasks as chips you can move or drop, an Add menu, and Reset when changed.
    fn row_pipeline(&mut self, kind: RowKind, cx: &mut Context<Self>) -> gpui::Div {
        let steps = pabrica_core::effective_pipelines(&self.config.pipelines)
            .0
            .remove(&kind)
            .unwrap_or_default();
        let changed = self.config.pipelines.0.contains_key(&kind);
        let path = form::pipeline_path(kind);
        let theme = cx.theme().clone();
        let this = cx.entity().downgrade();
        let set = {
            let (this, path) = (this.clone(), path.clone());
            move |value: Value, cx: &mut App| {
                let path = path.clone();
                let _ = this.update(cx, |p, cx| {
                    let patch = form::edit(&p.value, &path, value);
                    p.apply(path.clone(), patch, cx);
                });
            }
        };
        let edit = |edit: form::StepEdit| {
            let (set, steps) = (set.clone(), steps.clone());
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                let next = form::edit_steps(&steps, edit);
                set(serde_json::to_value(next).unwrap_or(Value::Null), cx);
            }
        };
        let mut chips = h_flex().gap_1().flex_wrap().flex_1();
        if steps.is_empty() {
            chips = chips.child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("No tasks"),
            );
        }
        let last = steps.len().saturating_sub(1);
        for (i, s) in steps.iter().enumerate() {
            let id = |what: &str| SharedString::from(format!("{path}-{i}-{what}"));
            let label = s.title.clone().unwrap_or_else(|| s.kind.label().to_owned());
            let label = if s.parallel {
                format!("{label} (parallel)")
            } else {
                label
            };
            let mut chip = h_flex()
                .gap_0p5()
                .pl_2()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .text_sm()
                .child(label);
            if i > 0 {
                chip = chip.child(
                    Button::new(id("l"))
                        .label("‹")
                        .ghost()
                        .xsmall()
                        .tooltip("Earlier")
                        .on_click(edit(form::StepEdit::Earlier(i))),
                );
            }
            if i < last {
                chip = chip.child(
                    Button::new(id("r"))
                        .label("›")
                        .ghost()
                        .xsmall()
                        .tooltip("Later")
                        .on_click(edit(form::StepEdit::Later(i))),
                );
            }
            chip = chip.child(
                Button::new(id("x"))
                    .label("×")
                    .ghost()
                    .xsmall()
                    .tooltip("Remove")
                    .on_click(edit(form::StepEdit::Remove(i))),
            );
            chips = chips.child(chip);
        }
        let add = {
            let (set, steps) = (set.clone(), steps.clone());
            Button::new(SharedString::from(format!("{path}-add")))
                .label("Add")
                .outline()
                .xsmall()
                .dropdown_menu(move |mut menu, _, _| {
                    for k in form::step_kinds() {
                        let (set, steps) = (set.clone(), steps.clone());
                        menu =
                            menu.item(PopupMenuItem::new(k.label()).on_click(move |_, _, cx| {
                                let next = form::edit_steps(&steps, form::StepEdit::Add(k));
                                set(serde_json::to_value(next).unwrap_or(Value::Null), cx);
                            }));
                    }
                    menu
                })
        };
        chips = chips.child(add);
        let mut row = h_flex()
            .gap_2()
            .py_1()
            .items_start()
            .child(div().w(px(200.0)).text_sm().pt_0p5().child(kind.label()))
            .child(chips);
        if changed {
            let set = set.clone();
            row = row.child(
                Button::new(SharedString::from(format!("{path}-reset")))
                    .label("Reset")
                    .ghost()
                    .xsmall()
                    .on_click(move |_, _, cx| set(Value::Null, cx)),
            );
        }
        row
    }

    /// A dropdown over `choices`; a `Null` value removes the override.
    pub(super) fn kind_picker(
        &self,
        path: String,
        shown: String,
        choices: Vec<(String, Value)>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let this = cx.entity().downgrade();
        let id = format!("pick-{path}");
        Button::new(SharedString::from(id.clone()))
            .debug_selector(move || id.clone())
            .label(shown.clone())
            .outline()
            .small()
            .dropdown_menu(move |mut menu, _, _| {
                for (label, value) in choices.clone() {
                    let (this, key) = (this.clone(), path.clone());
                    menu = menu.item(
                        PopupMenuItem::new(label.clone())
                            .checked(shown == label)
                            .on_click(move |_, _, cx| {
                                let _ = this.update(cx, |p, cx| {
                                    let patch = form::edit(&p.value, &key, value.clone());
                                    p.apply(key.clone(), patch, cx);
                                });
                            }),
                    );
                }
                menu
            })
    }

    /// Writes `patch`, or shows its error under `path`.
    fn apply(&mut self, path: String, patch: Result<Value, String>, cx: &mut Context<Self>) {
        self.fields.remove(&path);
        match patch {
            Ok(patch) => self.patch(path, patch, cx),
            Err(e) => {
                self.errors.insert(path, e);
                cx.notify();
            }
        }
    }

    /// A picker plus a text field for any other alias.
    fn model_row(
        &mut self,
        kind: Option<TaskKind>,
        title: &str,
        help: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let path = form::operation_path(kind);
        let current = lookup(&self.value, &path)
            .and_then(Value::as_str)
            .map(str::to_owned);
        let field_kind = if kind.is_some() {
            FieldKind::Optional
        } else {
            FieldKind::Model
        };
        let input = self.text(&path, field_kind, 160.0, window, cx);
        let this = cx.entity().downgrade();
        let shown = current.clone().unwrap_or_else(|| "Role default".into());
        let key = path.clone();
        let id = format!("op-model-{path}");
        let picker = Button::new(SharedString::from(id.clone()))
            .debug_selector(move || id.clone())
            .label(shown.clone())
            .outline()
            .small()
            .dropdown_menu(move |mut menu, _, _| {
                let mut choices: Vec<Option<&'static str>> = Vec::new();
                if kind.is_some() {
                    choices.push(None);
                }
                choices.extend(form::OPERATION_MODELS.map(Some));
                for c in choices {
                    let (this, key) = (this.clone(), key.clone());
                    let label = c.unwrap_or("Role default");
                    menu = menu.item(PopupMenuItem::new(label).checked(shown == label).on_click(
                        move |_, _, cx| {
                            let _ = this.update(cx, |p, cx| {
                                p.fields.remove(&key);
                                match form::model_patch(&p.value, kind, c) {
                                    Ok(patch) => p.patch(key.clone(), patch, cx),
                                    Err(e) => {
                                        p.errors.insert(key.clone(), e);
                                        cx.notify();
                                    }
                                }
                            });
                        },
                    ));
                }
                menu
            });
        self.row(
            &path,
            title,
            help,
            h_flex().gap_2().child(picker).child(input),
            cx,
        )
    }

    pub(super) fn usage_section(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let mut ranges = h_flex().gap_1();
        for r in UsageRange::ALL {
            ranges = ranges.child(
                Button::new(SharedString::from(format!("usage-range-{}", r.label())))
                    .label(r.label())
                    .small()
                    .outline()
                    .selected(self.usage_range == r)
                    .on_click(cx.listener(move |p, _, _, cx| {
                        p.usage_range = r;
                        p.load_usage(cx);
                    })),
            );
        }
        let mut col = v_flex().gap_3().child(
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("Claude sessions pabrica ran: agents and Ask Claude. Cost is what the claude CLI reports."),
        );
        col = col.child(ranges);
        let Some(s) = self.usage.clone() else {
            let note = self
                .usage_note
                .clone()
                .unwrap_or_else(|| "Loading usage...".into());
            return col.child(empty(note, cx));
        };
        if s.totals.turns == 0 {
            return col.child(empty(
                format!("No Claude usage in {}.", s.range.label().to_lowercase()),
                cx,
            ));
        }
        col = col.child(totals_tiles(&s.totals, cx));
        let days = s.by_day.clone();
        let step = (days.len() / 8).max(1);
        col = col.child(self.section_title("Cost per day", cx)).child(
            div().h(px(180.0)).w_full().child(
                BarChart::new(days)
                    .id("usage-by-day")
                    .band(|d| d.day.format("%b %-d").to_string())
                    .value(|d| d.totals.cost_usd)
                    .tick_margin(step)
                    .value_axis(true)
                    .value_tick_format(|v| format!("${v:.2}"))
                    .tooltip_value(|_, v| cost_text(v).into())
                    .accessibility_label("Claude cost per day"),
            ),
        );
        col.child(self.section_title("By model", cx))
            .child(group_table("model", &s.by_model, false, cx))
            .child(self.section_title("By operation", cx))
            .child(group_table("op", &s.by_operation, false, cx))
            .child(
                h_flex()
                    .gap_2()
                    .child(self.section_title("By row", cx))
                    .child(crate::keymap::key_hint("O")),
            )
            .child(group_table("row", &s.by_row, true, cx))
    }

    /// `o`: opens a row of the table.
    pub(super) fn pick_usage_row(&self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.usage.iter().flat_map(|s| &s.by_row);
        let item = |g: &UsageGroup| {
            let (id, me) = (RowId::from(g.key.as_str()), cx.entity().downgrade());
            crate::link_picker::Item {
                label: g.label.clone(),
                does: std::rc::Rc::new(move |_, cx| {
                    let to = OpenEntity(EntityRef::Row(id.clone()));
                    let _ = me.update(cx, |_, cx| cx.emit(to));
                }),
            }
        };
        let items: Vec<_> = rows.map(item).collect();
        if !items.is_empty() {
            crate::link_picker::open_titled("Rows", items, true, window, cx);
        }
    }
}

/// What an effort picker offers: Claude's own default, then every level.
fn efforts() -> Vec<(String, Value)> {
    std::iter::once(("Claude default".to_owned(), Value::Null))
        .chain(Effort::ALL.map(|e| (e.as_str().to_owned(), json!(e.as_str()))))
        .collect()
}

fn empty(text: String, cx: &Context<SettingsPage>) -> impl IntoElement + use<> {
    div()
        .py_6()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

fn totals_tiles(t: &UsageTotals, cx: &Context<SettingsPage>) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let tile = |label: &str, value: String| {
        v_flex()
            .flex_1()
            .p_3()
            .gap_1()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(label.to_owned()),
            )
            .child(
                div()
                    .text_lg()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(value),
            )
    };
    h_flex()
        .gap_2()
        .child(tile("Cost", cost_text(t.cost_usd)))
        .child(tile("Input", tokens_text(t.tokens.input)))
        .child(tile("Output", tokens_text(t.tokens.output)))
        .child(tile("Cache read", tokens_text(t.tokens.cache_read)))
        .child(tile("Cache write", tokens_text(t.tokens.cache_creation)))
        .child(tile("Turns", t.turns.to_string()))
}

/// One table of groups. Row tables link each line to its row.
fn group_table(
    prefix: &str,
    groups: &[UsageGroup],
    rows: bool,
    cx: &mut Context<SettingsPage>,
) -> impl IntoElement + use<> {
    let theme = cx.theme().clone();
    let cell = |w: f32| div().w(px(w)).flex_none();
    let num = |w: f32| cell(w).flex().justify_end();
    let mut t = v_flex().gap_0p5().child(
        h_flex()
            .gap_2()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(div().flex_1().child(if rows { "Row" } else { "Name" }))
            .child(num(80.0).child("Input"))
            .child(num(80.0).child("Output"))
            .child(num(90.0).child("Cache read"))
            .child(num(90.0).child("Cache write"))
            .child(num(80.0).child("Cost")),
    );
    if groups.is_empty() {
        return t.child(
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("Nothing yet."),
        );
    }
    for (i, g) in groups.iter().enumerate() {
        let id = RowId::from(g.key.as_str());
        let name = div()
            .flex_1()
            .min_w(px(0.0))
            .truncate()
            .child(g.label.clone())
            .when(rows, |d| d.text_color(theme.link));
        t = t.child(
            h_flex()
                .id(SharedString::from(format!("usage-{prefix}-{i}")))
                .gap_2()
                .py_1()
                .text_sm()
                .rounded_sm()
                .child(name)
                .child(num(80.0).child(tokens_text(g.totals.tokens.input)))
                .child(num(80.0).child(tokens_text(g.totals.tokens.output)))
                .child(num(90.0).child(tokens_text(g.totals.tokens.cache_read)))
                .child(num(90.0).child(tokens_text(g.totals.tokens.cache_creation)))
                .child(num(80.0).child(cost_text(g.totals.cost_usd)))
                .when(rows, |r| {
                    r.cursor_pointer()
                        .hover(|d| d.bg(theme.secondary_hover))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(OpenEntity(EntityRef::Row(id.clone())))
                        }))
                }),
        );
    }
    t
}

/// The range shown when the page opens, and the summary it asks for.
pub(super) fn summary_or_note(
    reply: Result<pabrica_core::Reply, pabrica_core::EngineError>,
) -> Result<UsageSummary, String> {
    match reply {
        Ok(pabrica_core::Reply::Usage(s)) => Ok(*s),
        Ok(other) => Err(format!("Unexpected answer: {other:?}")),
        Err(e) if e.code == pabrica_core::ErrorCode::Unsupported => {
            Err("This engine does not record usage yet.".into())
        }
        Err(e) => Err(e.message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pabrica_core::{EngineError, Reply};

    #[test]
    fn numbers_read_short() {
        assert_eq!(tokens_text(812), "812");
        assert_eq!(tokens_text(51_063), "51.1k");
        assert_eq!(tokens_text(1_234_567), "1.23M");
        assert_eq!(cost_text(0.1295206), "$0.13");
        assert_eq!(cost_text(0.001), "<$0.01");
        assert_eq!(cost_text(0.0), "$0.00");
    }

    #[test]
    fn an_engine_without_usage_gives_a_note_not_an_error_page() {
        let note = summary_or_note(Err(EngineError::unsupported("usage.summary"))).unwrap_err();
        assert!(note.contains("does not record usage"), "{note}");
        assert!(summary_or_note(Ok(Reply::Ok)).is_err());
    }
}
