//! Settings → DevOps: the Kubernetes contexts and CloudWatch log groups the DevOps page reads.
//! Dashboards stay on the DevOps page, where they are made.

use gpui::{Context, IntoElement, ParentElement, SharedString, Styled, Window, div};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, IconName, Sizable, h_flex, v_flex};
use serde_json::json;

use super::SettingsPage;
use super::form::FieldKind;
use super::sections::card;

const CONTEXTS: &str = "devops.kube_contexts";
const SOURCES: &str = "devops.cloudwatch.sources";

impl SettingsPage {
    pub(super) fn devops(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let muted = |text: &'static str| {
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let mut col = v_flex()
            .gap_2()
            .child(div().text_lg().child("DevOps"))
            .child(div().text_xs().text_color(theme.muted_foreground).child(
                "What the DevOps page reads. Sign-in stays with kubectl and the aws CLI, so nothing secret is kept here. Make dashboards on the DevOps page.",
            ))
            .child(self.text_row(
                "devops.refresh_secs",
                "Refresh pods every (seconds)",
                "While the page is open. 0 turns it off.",
                FieldKind::Count { min: 0 },
                window,
                cx,
            ))
            .child(self.section_title("Kubernetes contexts", cx));
        let contexts = self.config.devops.kube_contexts.clone();
        if contexts.is_empty() {
            col = col.child(muted("None, so it uses kubectl's current context."));
        }
        for (i, c) in contexts.iter().enumerate() {
            let base = format!("{CONTEXTS}.{i}");
            let what = format!("the context {}", c.name);
            col = col.child(
                card(cx)
                    .p_2()
                    .gap_1()
                    .child(self.text_row(
                        &format!("{base}.name"),
                        "Context",
                        "Its name in your kubeconfig.",
                        FieldKind::Plain,
                        window,
                        cx,
                    ))
                    .child(self.text_row(
                        &format!("{base}.namespaces"),
                        "Namespaces",
                        "Comma separated. Blank lists every namespace.",
                        FieldKind::List,
                        window,
                        cx,
                    ))
                    .child(
                        h_flex().child(
                            Button::new(SharedString::from(format!("remove-kube-{i}")))
                                .label("Remove context")
                                .danger()
                                .small()
                                .on_click(cx.listener(move |p, _, window, cx| {
                                    p.confirm_remove(CONTEXTS, i, what.clone(), window, cx)
                                })),
                        ),
                    ),
            );
        }
        col = col
            .child(
                h_flex().child(
                    Button::new("add-kube-context")
                        .icon(IconName::Plus)
                        .label("Add context")
                        .outline()
                        .small()
                        .on_click(
                            cx.listener(|p, _, _, cx| p.add(CONTEXTS, json!({ "name": "" }), cx)),
                        ),
                ),
            )
            .child(self.section_title("CloudWatch logs", cx));
        let sources = self.config.devops.cloudwatch.sources.clone();
        if sources.is_empty() {
            col = col.child(muted("No log sources yet. The Logs tab needs one."));
        }
        for (i, s) in sources.iter().enumerate() {
            let base = format!("{SOURCES}.{i}");
            let what = format!("the source {}", s.name);
            col = col.child(
                card(cx)
                    .p_2()
                    .gap_1()
                    .child(self.text_row(
                        &format!("{base}.name"),
                        "Name",
                        "Shown on the Logs tab and in dashboard panels.",
                        FieldKind::Text,
                        window,
                        cx,
                    ))
                    .child(self.text_row(
                        &format!("{base}.profile"),
                        "AWS profile",
                        "From ~/.aws/config. Blank uses the default profile.",
                        FieldKind::Plain,
                        window,
                        cx,
                    ))
                    .child(self.text_row(
                        &format!("{base}.region"),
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
                            Button::new(SharedString::from(format!("remove-source-{i}")))
                                .label("Remove source")
                                .danger()
                                .small()
                                .on_click(cx.listener(move |p, _, window, cx| {
                                    p.confirm_remove(SOURCES, i, what.clone(), window, cx)
                                })),
                        ),
                    ),
            );
        }
        col.child(
            h_flex().child(
                Button::new("add-log-source")
                    .icon(IconName::Plus)
                    .label("Add source")
                    .outline()
                    .small()
                    .on_click(cx.listener(|p, _, _, cx| {
                        let n = p.config.devops.cloudwatch.sources.len() + 1;
                        p.add(
                            SOURCES,
                            json!({ "name": format!("Source {n}"), "log_groups": [] }),
                            cx,
                        )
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

#[cfg(test)]
mod tests {
    use super::super::form::{FieldKind, edit, parse_field};
    use pabrica_config::Config;
    use serde_json::json;

    fn config() -> Config {
        serde_json::from_value(json!({
            "devops": {
                "kube_contexts": [{ "name": "dev", "namespaces": ["doors"] }],
                "cloudwatch": {
                    "sources": [{ "name": "api", "profile": "dev", "region": "ap-southeast-2",
                                  "log_groups": ["/ecs/doors"] }],
                    "trace_field": "requestId"
                },
                "refresh_secs": 30
            }
        }))
        .unwrap()
    }

    #[test]
    fn a_blank_profile_or_context_saves_as_empty_text() {
        let current = serde_json::to_value(config()).unwrap();
        for path in [
            "devops.cloudwatch.sources.0.profile",
            "devops.kube_contexts.0.name",
        ] {
            let blank = parse_field(FieldKind::Plain, "  ").unwrap();
            assert!(edit(&current, path, blank).is_ok(), "{path}");
        }
        // Optional sends null, which a list item's plain text field cannot hold.
        assert!(edit(&current, "devops.cloudwatch.sources.0.profile", json!(null)).is_err());
    }
}
