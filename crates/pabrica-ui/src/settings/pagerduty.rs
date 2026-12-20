//! The PagerDuty section: on/off, which incidents to follow, what a new one starts, and the token.

use gpui::{Context, IntoElement, ParentElement, SharedString, Styled, Window, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::Input;
use gpui_component::switch::Switch;
use gpui_component::{ActiveTheme, IconName, Selectable as _, Sizable, h_flex, v_flex};
use pabrica_config::PAGERDUTY_SECRET;
use pabrica_core::{Command, IncidentAction, IncidentUrgency, Reply, SecretKey};
use serde_json::{Value, json};

use super::form::FieldKind;
use super::sections::card;
use super::{SettingsPage, TestResult, describe};

const RULES: &str = "pagerduty.rules";

const ACTIONS: [(&str, IncidentAction); 3] = [
    ("Notify", IncidentAction::Notify),
    ("Investigate", IncidentAction::Investigate),
    ("Add a todo", IncidentAction::Todo),
];

/// `cur` with `action` added or taken out, in the order of [`ACTIONS`].
fn toggled(cur: &[IncidentAction], action: IncidentAction, on: bool) -> Vec<IncidentAction> {
    ACTIONS
        .iter()
        .map(|(_, a)| *a)
        .filter(|a| if *a == action { on } else { cur.contains(a) })
        .collect()
}

impl SettingsPage {
    pub(super) fn pagerduty(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        if !self.secrets.contains_key(PAGERDUTY_SECRET) {
            self.load_pagerduty_secret(cx);
        }
        let mut col = v_flex()
            .child(self.pd_switch(
                "pagerduty.enabled",
                "Follow PagerDuty incidents",
                "Each open incident becomes an Incident row on the board.",
                cx,
            ))
            .child(self.pd_token(window, cx));
        for (path, title, help, kind) in [
            (
                "pagerduty.services",
                "Services",
                "Service ids to follow, comma separated. Blank follows every service the token sees.",
                FieldKind::List,
            ),
            (
                "pagerduty.teams",
                "Teams",
                "Team ids to follow, comma separated. Blank follows every team.",
                FieldKind::List,
            ),
            (
                "pagerduty.poll_secs",
                "Check every (seconds)",
                "At least 30.",
                FieldKind::Count { min: 30 },
            ),
            (
                "pagerduty.api_url",
                "API address",
                "https://api.eu.pagerduty.com for an EU account.",
                FieldKind::Url,
            ),
            (
                "pagerduty.from_email",
                "Act as (email)",
                "Acknowledge and resolve need a PagerDuty user's email when the token is an account key.",
                FieldKind::Optional,
            ),
        ] {
            let width = if matches!(kind, FieldKind::Count { .. }) {
                90.0
            } else {
                360.0
            };
            let input = self.text(path, kind, width, window, cx);
            col = col.child(self.row(path, title, help, input, cx));
        }
        col.child(self.pd_switch(
            "pagerduty.assigned_to_me",
            "Only incidents assigned to me",
            "Needs a user token.",
            cx,
        ))
        .child(self.pd_switch(
            "pagerduty.auto_investigate",
            "Start the investigation by itself",
            "An agent reads pods, logs and recent deploys, then writes the likely cause on the row. \
             Off: the row waits on hold until you release it.",
            cx,
        ))
        .child(self.pd_rules(window, cx))
    }

    /// One card per rule; the first rule that matches a new incident decides what happens.
    fn pd_rules(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        let theme = cx.theme().clone();
        let mut col = v_flex()
            .gap_2()
            .child(self.section_title("Rules", cx))
            .child(div().text_xs().text_color(theme.muted_foreground).child(
                "The first rule that matches a new incident picks what happens. With no match it notifies and investigates.",
            ));
        let rules = self.config.pagerduty.rules.clone();
        for (i, rule) in rules.iter().enumerate() {
            let base = format!("{RULES}.{i}");
            let mut urgency = h_flex().gap_1();
            for (label, value) in [
                ("Any", None),
                ("High", Some(IncidentUrgency::High)),
                ("Low", Some(IncidentUrgency::Low)),
            ] {
                let path = format!("{base}.urgency");
                urgency = urgency.child(
                    Button::new(SharedString::from(format!("pd-urgency-{i}-{label}")))
                        .label(label)
                        .outline()
                        .small()
                        .selected(rule.urgency == value)
                        .on_click(cx.listener(move |p, _, _, cx| p.set(&path, json!(value), cx))),
                );
            }
            let mut actions = h_flex().gap_3();
            for (label, action) in ACTIONS {
                let path = format!("{base}.actions");
                actions = actions.child(
                    Checkbox::new(SharedString::from(format!("pd-action-{i}-{label}")))
                        .label(label)
                        .checked(rule.actions.contains(&action))
                        .on_click(cx.listener(move |p, on: &bool, _, cx| {
                            let cur = p
                                .config
                                .pagerduty
                                .rules
                                .get(i)
                                .map(|r| r.actions.clone())
                                .unwrap_or_default();
                            p.set(&path, json!(toggled(&cur, action, *on)), cx)
                        })),
                );
            }
            let what = if rule.service.trim().is_empty() {
                "this rule".to_owned()
            } else {
                format!("the rule for {}", rule.service)
            };
            col = col.child(
                card(cx)
                    .p_2()
                    .gap_1()
                    .child(self.text_row(
                        &format!("{base}.service"),
                        "Service",
                        "A service id or name. Blank or * matches every service.",
                        FieldKind::Plain,
                        window,
                        cx,
                    ))
                    .child(self.row(&format!("{base}.urgency"), "Urgency", "", urgency, cx))
                    .child(self.row(
                        &format!("{base}.actions"),
                        "Then",
                        "Investigate also needs Start the investigation by itself.",
                        actions,
                        cx,
                    ))
                    .child(
                        h_flex().child(
                            Button::new(SharedString::from(format!("pd-remove-rule-{i}")))
                                .label("Remove rule")
                                .danger()
                                .small()
                                .on_click(cx.listener(move |p, _, window, cx| {
                                    p.confirm_remove(RULES, i, what.clone(), window, cx)
                                })),
                        ),
                    ),
            );
        }
        col.child(
            h_flex().child(
                Button::new("pd-add-rule")
                    .icon(IconName::Plus)
                    .label("Add rule")
                    .outline()
                    .small()
                    .on_click(cx.listener(|p, _, _, cx| {
                        p.add(RULES, json!({ "service": "", "actions": ["notify"] }), cx)
                    })),
            ),
        )
    }

    fn pd_switch(&self, path: &str, title: &str, help: &str, cx: &mut Context<Self>) -> gpui::Div {
        let on = pabrica_config::lookup(&self.value, path)
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let key = path.to_owned();
        let s = Switch::new(gpui::SharedString::from(format!("pd-switch-{path}")))
            .checked(on)
            .on_click(cx.listener(move |p, on: &bool, _, cx| p.set(&key, Value::Bool(*on), cx)));
        self.row(path, title, help, s, cx)
    }

    fn pd_token(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        let theme = cx.theme().clone();
        let id = PAGERDUTY_SECRET.to_owned();
        let key = format!("token:{id}");
        let set = self.secrets.get(&id).copied().unwrap_or(false);
        let state = self.field(&key, FieldKind::Optional, window, cx);
        let (save, remove) = (id.clone(), id.clone());
        let mut controls = h_flex()
            .gap_2()
            .items_center()
            .child(
                div()
                    .px_2()
                    .rounded_sm()
                    .border_1()
                    .border_color(if set {
                        theme.success
                    } else {
                        theme.muted_foreground
                    })
                    .text_xs()
                    .child(if set { "Set" } else { "Not set" }),
            )
            .child(
                div()
                    .w(px(220.0))
                    .child(Input::new(&state).small().mask_toggle()),
            )
            .child(
                Button::new("pd-save-token")
                    .label(if set { "Replace" } else { "Save" })
                    .primary()
                    .small()
                    .on_click(cx.listener(move |p, _, _, cx| p.save_token(save.clone(), cx))),
            );
        if set {
            controls = controls.child(
                Button::new("pd-remove-token")
                    .label("Remove")
                    .outline()
                    .small()
                    .on_click(cx.listener(move |p, _, _, cx| p.remove_token(remove.clone(), cx))),
            );
        }
        controls = controls.child(
            Button::new("pd-test")
                .label("Test")
                .child(crate::keymap::key_hint("T"))
                .outline()
                .small()
                .on_click(cx.listener(|p, _, _, cx| p.test_pagerduty(cx))),
        );
        let mut col = v_flex()
            .gap_1()
            .py_2()
            .child(div().text_sm().child("REST API token"))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("A read-write user token works best. Kept in the OS keystore."),
            )
            .child(controls);
        if let Some(e) = self.errors.get(&key) {
            col = col.child(div().text_xs().text_color(theme.danger).child(e.clone()));
        }
        match self.tests.get(&id) {
            Some(TestResult::Running) => col = col.child(div().text_xs().child("Testing...")),
            Some(TestResult::Ok(who)) => {
                col = col.child(div().text_xs().text_color(theme.success).child(who.clone()))
            }
            Some(TestResult::Failed(e)) => {
                col = col.child(div().text_xs().text_color(theme.danger).child(e.clone()))
            }
            None => {}
        }
        col
    }

    fn load_pagerduty_secret(&mut self, cx: &mut Context<Self>) {
        // Marked first so a slow answer is asked for once.
        self.secrets.insert(PAGERDUTY_SECRET.into(), false);
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let keys = vec![SecretKey(PAGERDUTY_SECRET.into())];
            if let Ok(Reply::Secrets(s)) = engine.call(Command::SecretStatus { keys }).await {
                let _ = this.update(cx, |this, cx| {
                    this.secrets.extend(s.into_iter().map(|s| (s.key.0, s.set)));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Tests the typed token, else the saved one.
    pub(super) fn test_pagerduty(&mut self, cx: &mut Context<Self>) {
        let id = PAGERDUTY_SECRET.to_owned();
        let typed = self
            .fields
            .get(&format!("token:{id}"))
            .map(|f| f.state.text(cx).trim().to_owned())
            .filter(|t| !t.is_empty());
        self.tests.insert(id.clone(), TestResult::Running);
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let reply = engine.call(Command::PagerdutyTest { token: typed }).await;
            let _ = this.update(cx, |this, cx| {
                let result = match reply {
                    Ok(Reply::Identity(who)) => TestResult::Ok(match who.display_name {
                        Some(d) => format!("Works: {d} ({})", who.login),
                        None => format!("Works: {}", who.login),
                    }),
                    other => TestResult::Failed(describe(other)),
                };
                this.tests.insert(id, result);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::super::form::{CONTROLLED, covered, edit, leaf_paths};
    use super::*;
    use pabrica_config::Config;

    #[test]
    fn every_rule_key_has_a_control() {
        let c: Config = serde_json::from_value(json!({ "pagerduty": { "rules": [
            { "service": "PABC", "urgency": "high", "actions": ["notify", "todo"] }
        ]}}))
        .unwrap();
        let missing: Vec<String> = leaf_paths(&serde_json::to_value(&c).unwrap())
            .into_iter()
            .filter(|p| p.starts_with("pagerduty") && !covered(p, CONTROLLED))
            .collect();
        assert!(missing.is_empty(), "no control for {missing:?}");
    }

    #[test]
    fn rule_edits_are_valid_config() {
        use IncidentAction::*;
        assert_eq!(toggled(&[Todo], Notify, true), [Notify, Todo]);
        assert_eq!(toggled(&[Notify, Todo], Todo, false), [Notify]);
        let current = serde_json::to_value(
            serde_json::from_value::<Config>(json!({ "pagerduty": { "rules": [
                { "service": "PABC", "urgency": "low", "actions": ["notify"] }
            ]}}))
            .unwrap(),
        )
        .unwrap();
        for (path, value) in [
            ("pagerduty.rules.0.urgency", json!(None::<IncidentUrgency>)),
            (
                "pagerduty.rules.0.urgency",
                json!(Some(IncidentUrgency::High)),
            ),
            (
                "pagerduty.rules.0.actions",
                json!(toggled(&[], Investigate, true)),
            ),
            ("pagerduty.rules.0.service", json!("")),
        ] {
            assert!(edit(&current, path, value).is_ok(), "{path}");
        }
    }
}
