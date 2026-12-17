//! The Models and Usage sections (DECISIONS U3).

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use gpui_component::button::Button;
use gpui_component::chart::BarChart;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{ActiveTheme, Selectable, Sizable, h_flex, v_flex};
use pabrica_agents::{CLAUDE_KINDS, ModelTable, resolve_model};
use pabrica_config::{Config, lookup};
use pabrica_core::{
    Agent, AgentId, EntityRef, RowId, TaskKind, UsageGroup, UsageRange, UsageSummary, UsageTotals,
};
use serde_json::Value;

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

/// The roster as agents, for `resolve_model`. "Me" never runs Claude, so it is left out.
fn roster(c: &Config) -> Vec<Agent> {
    c.agents
        .roster
        .iter()
        .map(|r| Agent {
            id: AgentId::from(r.name.to_lowercase()),
            name: r.name.clone(),
            role: r.role,
            model: r.model.clone(),
            enabled: r.enabled,
            skills: r.skills.clone(),
        })
        .collect()
}

/// "Developer runs it on opus", or the table's model when no agent fits.
pub(super) fn resolved_text(c: &Config, kind: TaskKind) -> String {
    let agents = roster(c);
    let table = ModelTable(c.agents.models.clone());
    match resolve_model(&agents, kind, &table) {
        (Some(a), m) => format!("{} runs it on {m}.", a.name),
        (None, m) => format!("No agent takes it now; a dynamic agent would use {m}."),
    }
}

impl SettingsPage {
    pub(super) fn models(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let mut col = v_flex().child(
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(
                    "Pick a model per operation. Role default keeps the agent's own model from the roster.",
                ),
        );
        for kind in CLAUDE_KINDS {
            let help = resolved_text(&self.config, kind);
            col = col.child(self.model_row(Some(kind), kind.label(), &help, window, cx));
        }
        col.child(self.section_title("Ask Claude", cx))
            .child(self.model_row(None, "Ask Claude", "The chat panel's model.", window, cx))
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
        let picker = Button::new(SharedString::from(format!("op-model-{path}")))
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
            .child(self.section_title("By row", cx))
            .child(group_table("row", &s.by_row, true, cx))
    }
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
            Err("Usage is not recorded by this engine yet.".into())
        }
        Err(e) => Err(e.message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pabrica_core::{EngineError, ModelPolicy, Reply};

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
    fn the_models_section_says_who_runs_each_operation() {
        let mut c = Config::default();
        assert_eq!(
            resolved_text(&c, TaskKind::Develop),
            "Developer runs it on opus."
        );
        c.agents.models.insert(TaskKind::Develop, "fable".into());
        assert_eq!(
            resolved_text(&c, TaskKind::Develop),
            "Developer runs it on fable."
        );
        assert!(resolved_text(&c, TaskKind::Manual).starts_with("No agent"));
        c.agents.roster[0].model = ModelPolicy::Dynamic;
        assert_eq!(
            resolved_text(&c, TaskKind::Research),
            "Architect runs it on fable."
        );
    }

    #[test]
    fn an_engine_without_usage_gives_a_note_not_an_error_page() {
        let note = summary_or_note(Err(EngineError::unsupported("usage.summary"))).unwrap_err();
        assert!(note.contains("not recorded"), "{note}");
        assert!(summary_or_note(Ok(Reply::Ok)).is_err());
    }
}
