//! Settings → DevOps: the environments the DevOps page reads, one card each. Dashboards stay on
//! the DevOps page, where they are made.

use gpui::{Context, IntoElement, ParentElement, SharedString, Styled, Window, div};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, IconName, Sizable, h_flex, v_flex};
use serde_json::json;

use super::SettingsPage;
use super::form::FieldKind;
use super::sections::card;

const ENVS: &str = "devops.environments";

impl SettingsPage {
    pub(super) fn devops(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let mut col = v_flex()
            .gap_2()
            .child(div().text_xs().text_color(theme.muted_foreground).child(
                "What the DevOps page reads. Sign-in stays with kubectl and the aws CLI, so nothing secret is kept here. Make dashboards on the DevOps page.",
            ))
            .child(self.text_row(
                "devops.refresh_secs",
                "Refresh pods every (seconds)",
                "While the Kubernetes view is open. 0 turns it off.",
                FieldKind::Count { min: 0 },
                window,
                cx,
            ))
            .child(self.section_title("Environments", cx))
            .child(div().text_xs().text_color(theme.muted_foreground).child(
                "Dashboards, Logs, AWS and Kubernetes read the environment picked at the top of the DevOps page.",
            ));
        let envs = self.config.devops.environments.clone();
        if envs.is_empty() {
            col = col.child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("None yet, so Kubernetes uses kubectl's current context."),
            );
        }
        for (i, e) in envs.iter().enumerate() {
            let base = format!("{ENVS}.{i}");
            let what = format!("the environment {}", e.name);
            col = col.child(
                card(cx)
                    .p_2()
                    .gap_1()
                    .child(self.text_row(
                        &format!("{base}.name"),
                        "Name",
                        "Such as integration or staging. Shown on the DevOps page.",
                        FieldKind::Text,
                        window,
                        cx,
                    ))
                    .child(self.text_row(
                        &format!("{base}.kube.context"),
                        "Kubernetes context",
                        "Its name in your kubeconfig. Blank means no cluster.",
                        FieldKind::Plain,
                        window,
                        cx,
                    ))
                    .child(self.text_row(
                        &format!("{base}.kube.namespaces"),
                        "Namespaces",
                        "Comma separated. Blank lists every namespace.",
                        FieldKind::List,
                        window,
                        cx,
                    ))
                    .child(self.text_row(
                        &format!("{base}.aws.profile"),
                        "AWS profile",
                        "From ~/.aws/config. Blank uses the default profile.",
                        FieldKind::Plain,
                        window,
                        cx,
                    ))
                    .child(self.text_row(
                        &format!("{base}.aws.region"),
                        "Region",
                        "Such as ap-southeast-2. Blank uses the profile's region.",
                        FieldKind::Plain,
                        window,
                        cx,
                    ))
                    .child(self.text_row(
                        &format!("{base}.log_groups"),
                        "Log groups",
                        "Comma separated, such as /aws/lambda/doors-api, /ecs/alarms.",
                        FieldKind::List,
                        window,
                        cx,
                    ))
                    .child(
                        h_flex().child(
                            Button::new(SharedString::from(format!("remove-env-{i}")))
                                .label("Remove environment")
                                .danger()
                                .small()
                                .on_click(cx.listener(move |p, _, window, cx| {
                                    p.confirm_remove(ENVS, i, what.clone(), window, cx)
                                })),
                        ),
                    ),
            );
        }
        col.child(
            h_flex().child(
                Button::new("add-environment")
                    .icon(IconName::Plus)
                    .label("Add environment")
                    .outline()
                    .small()
                    .on_click(cx.listener(|p, _, _, cx| {
                        let name = next_env_name(&p.config.devops.environments);
                        p.add(ENVS, json!({ "name": name }), cx)
                    })),
            ),
        )
        .child(self.text_row(
            "devops.cloudwatch.trace_field",
            "Trace id field",
            "The log field that holds the trace id. Blank tries traceId, trace_id, @xrayTraceId and X-Amzn-Trace-Id.",
            FieldKind::Optional,
            window,
            cx,
        ))
    }
}

/// `integration`, then `staging`, then `Environment 3` and on: the names people start with.
fn next_env_name(envs: &[pabrica_config::Environment]) -> String {
    let taken = |n: &str| envs.iter().any(|e| e.name == n);
    ["integration", "staging"]
        .into_iter()
        .map(str::to_owned)
        .chain((envs.len() + 1..).map(|n| format!("Environment {n}")))
        .find(|n| !taken(n))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::super::form::{FieldKind, edit, parse_field};
    use super::next_env_name;
    use pabrica_config::{Config, Environment};
    use serde_json::json;

    fn config() -> Config {
        serde_json::from_value(json!({
            "devops": {
                "environments": [{ "name": "staging", "kube": { "context": "stg" },
                                   "aws": { "profile": "dev", "region": "ap-southeast-2" },
                                   "log_groups": ["/ecs/doors"] }],
                "cloudwatch": { "trace_field": "requestId" },
                "refresh_secs": 30
            }
        }))
        .unwrap()
    }

    #[test]
    fn a_blank_profile_or_context_saves_as_empty_text() {
        let current = serde_json::to_value(config()).unwrap();
        for path in [
            "devops.environments.0.aws.profile",
            "devops.environments.0.kube.context",
        ] {
            let blank = parse_field(FieldKind::Plain, "  ").unwrap();
            assert!(edit(&current, path, blank).is_ok(), "{path}");
        }
        // Optional sends null, which a list item's plain text field cannot hold.
        assert!(edit(&current, "devops.environments.0.aws.profile", json!(null)).is_err());
    }

    #[test]
    fn a_namespace_can_be_set_on_an_environment_with_no_cluster_yet() {
        let mut c = config();
        c.devops.environments.push(Environment {
            name: "integration".into(),
            ..Default::default()
        });
        let current = serde_json::to_value(c).unwrap();
        let list = parse_field(FieldKind::List, "doors, alarms").unwrap();
        assert!(edit(&current, "devops.environments.1.kube.namespaces", list).is_ok());
    }

    #[test]
    fn new_environments_are_named_integration_then_staging() {
        let env = |n: &str| Environment {
            name: n.into(),
            ..Default::default()
        };
        assert_eq!(next_env_name(&[]), "integration");
        assert_eq!(next_env_name(&[env("integration")]), "staging");
        assert_eq!(next_env_name(&[env("staging")]), "integration");
        assert_eq!(
            next_env_name(&[env("integration"), env("staging")]),
            "Environment 3"
        );
    }
}
