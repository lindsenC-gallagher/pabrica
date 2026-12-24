//! The PagerDuty section: on/off, which incidents to follow, and the token.

use gpui::{Context, IntoElement, ParentElement, Styled, Window, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::Input;
use gpui_component::switch::Switch;
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use pabrica_config::PAGERDUTY_SECRET;
use pabrica_core::{Command, Reply, SecretKey};
use serde_json::Value;

use super::form::FieldKind;
use super::{SettingsPage, TestResult, describe};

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
                "Open incidents show on the DevOps page, and a new one raises a notification.",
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
            (
                "pagerduty.user_id",
                "On-call user id",
                "Whose on-call shifts to watch. Blank: the token's user, or the user with the email above for an account key.",
                FieldKind::Optional,
            ),
            (
                "pagerduty.shift_lead_mins",
                "Warn before a shift (minutes)",
                "A notification this long before each on-call shift, and one when it starts. 0 warns only at the start.",
                FieldKind::Count { min: 0 },
            ),
            (
                "pagerduty.shift_runbook",
                "Runbook at shift start",
                "The runbook to open when a shift starts. Nothing opens it by itself yet, so this is only kept for now.",
                FieldKind::Optional,
            ),
            (
                "pagerduty.canary_green_runs",
                "Passed runs of a canary that mean recovered",
                "While an incident is open, pabrica reads the canary of its runbook every minute. It tells you after this many passed runs in a row, and when it fails again. A canary cell can have its own green_runs.",
                FieldKind::Count { min: 1 },
            ),
            (
                "pagerduty.web_url",
                "PagerDuty web page",
                "Such as https://acme.pagerduty.com/incidents. DevOps → PagerDuty opens it in a web tab.",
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
            "pagerduty.open_runbook",
            "Open the runbook of a new incident",
            "Off: the incident has an Open runbook button. On: its runbook opens by itself, unless you are typing, a question is open or another runbook is. Needs Runbooks on, in General.",
            cx,
        ))
        .child(self.pd_switch(
            "pagerduty.assigned_to_me",
            "Only incidents assigned to me",
            "Needs a user token.",
            cx,
        ))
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
    use super::super::form::{CONTROLLED, covered, leaf_paths};
    use pabrica_config::Config;
    use serde_json::json;

    #[test]
    fn every_pagerduty_key_has_a_control() {
        let c: Config = serde_json::from_value(json!({ "pagerduty": {
            "services": ["PABC"], "teams": ["PTEAM"], "from_email": "me@acme.test",
            "user_id": "PUSR1", "shift_runbook": "checkout", "web_url": "https://acme.pagerduty.com/incidents"
        }}))
        .unwrap();
        let missing: Vec<String> = leaf_paths(&serde_json::to_value(&c).unwrap())
            .into_iter()
            .filter(|p| p.starts_with("pagerduty") && !covered(p, CONTROLLED))
            .collect();
        assert!(missing.is_empty(), "no control for {missing:?}");
    }
}
