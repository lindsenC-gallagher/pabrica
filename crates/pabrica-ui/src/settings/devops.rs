//! Settings → DevOps: the environments the DevOps page reads, one card each, and the dashboards,
//! to delete. Dashboards are made on the DevOps page or as files.

use gpui::{Context, IntoElement, ParentElement, SharedString, Styled, Window, div};
use gpui_component::WindowExt;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, IconName, Sizable, h_flex, v_flex};
use serde_json::json;

use super::SettingsPage;
use super::form::FieldKind;
use super::sections::card;

const ENVS: &str = "devops.environments";
const DASHBOARDS: &str = "devops.dashboards";

/// A dashboard to delete: a log one by its index in the config, or a Prometheus file.
#[derive(Clone)]
pub(super) enum Doomed {
    Log(usize),
    File(std::path::PathBuf),
}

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
                "What the DevOps page reads. Sign-in stays with kubectl and the aws CLI, so nothing secret is kept here.",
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
                        "From ~/.aws/config. Blank uses the default profile, unless log groups are blank too: then no AWS calls are made.",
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
                    .child(self.text_row(
                        &format!("{base}.prometheus_url"),
                        "Prometheus",
                        "The server Prometheus dashboards read for this environment, such as https://prometheus.example.com. Blank means none.",
                        FieldKind::Optional,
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
        .child(self.dashboards(cx))
    }

    /// Every dashboard file, to open or delete, and any log dashboard still in the old config list.
    fn dashboards(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let note = |t: String| div().text_xs().text_color(theme.muted_foreground).child(t);
        let mut col = v_flex()
            .gap_2()
            .child(self.section_title("Dashboards", cx))
            .child(note(
                "Every dashboard is a YAML file in the dashboards folder. Manage them on DevOps → Dashboards (the gear there). Prometheus ones are the same for every environment.".into(),
            ));
        for (i, d) in self.config.devops.dashboards.iter().enumerate() {
            let what = format!("the log dashboard {}", d.name);
            col = col.child(
                card(cx).p_2().child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().text_sm().child(format!(
                            "{} (logs, {} panels)",
                            d.name,
                            d.panels.len()
                        )))
                        .child(
                            Button::new(SharedString::from(format!("remove-log-dash-{i}")))
                                .label("Delete")
                                .danger()
                                .small()
                                .on_click(cx.listener(move |p, _, window, cx| {
                                    p.confirm_delete_dashboard(
                                        Doomed::Log(i),
                                        what.clone(),
                                        window,
                                        cx,
                                    )
                                })),
                        ),
                ),
            );
        }
        let dir = self.paths.dashboards_dir();
        let logs = pabrica_config::load_log_dashboards(&dir)
            .into_iter()
            .map(|(p, d)| (p, d.map(|d| ("logs", d.name, d.panels.len()))));
        let proms = pabrica_config::load_dashboards(&dir)
            .into_iter()
            .map(|(p, d)| (p, d.map(|d| ("Prometheus", d.title, d.panels.len()))));
        for (i, (path, d)) in logs.chain(proms).enumerate() {
            let file = path
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let label = match &d {
                Ok((kind, title, n)) => format!("{title} ({kind}, {n} panels, {file})"),
                Err(e) => e.clone(),
            };
            let what = format!("the dashboard file {file}");
            let open = path.clone();
            col = col.child(
                card(cx).p_2().child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().text_sm().child(label))
                        .child(
                            Button::new(SharedString::from(format!("open-prom-dash-{i}")))
                                .label("Open file")
                                .outline()
                                .small()
                                .on_click(move |_, _, cx| cx.open_with_system(&open)),
                        )
                        .child(
                            Button::new(SharedString::from(format!("remove-prom-dash-{i}")))
                                .label("Delete")
                                .danger()
                                .small()
                                .on_click(cx.listener(move |p, _, window, cx| {
                                    p.confirm_delete_dashboard(
                                        Doomed::File(path.clone()),
                                        what.clone(),
                                        window,
                                        cx,
                                    )
                                })),
                        ),
                ),
            );
        }
        if let Some(note_text) = self.dashboard_note.clone() {
            col = col.child(note(note_text));
        }
        col.child(
            h_flex().child(
                Button::new("open-dashboards-folder")
                    .label("Open dashboards folder")
                    .outline()
                    .small()
                    .on_click(move |_, _, cx| {
                        let _ = std::fs::create_dir_all(&dir);
                        cx.open_with_system(&dir);
                    }),
            ),
        )
    }

    fn confirm_delete_dashboard(
        &mut self,
        doomed: Doomed,
        what: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.entity().downgrade();
        let description = match &doomed {
            Doomed::Log(_) => "It goes from config.yaml; the daily config backup keeps a copy.",
            Doomed::File(_) => "The file moves to the backups folder, so it can be put back.",
        };
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, doomed) = (this.clone(), doomed.clone());
            alert
                .title(format!("Delete {what}?"))
                .description(description)
                .ok_text("Delete")
                .cancel_text("Keep")
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let doomed = doomed.clone();
                    let _ = this.update(cx, |p, cx| p.delete_dashboard(doomed, cx));
                    true
                })
        });
    }

    fn delete_dashboard(&mut self, doomed: Doomed, cx: &mut Context<Self>) {
        match doomed {
            Doomed::Log(i) => {
                let items = super::form::without(&self.value, DASHBOARDS, i);
                self.set_list(DASHBOARDS, items, cx);
            }
            Doomed::File(path) => {
                let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
                self.dashboard_note = Some(
                    match pabrica_config::delete_dashboard(&path, &self.paths.data_dir, &stamp) {
                        Ok(to) => {
                            let label = format!(
                                "Deleted dashboard {}",
                                crate::undo::quoted(&path.display().to_string())
                            );
                            crate::undo::push_file(label, to.clone(), path.clone(), |_| {}, cx);
                            format!("Deleted. To undo, move {} back.", to.display())
                        }
                        Err(e) => format!("Could not delete {}: {e}", path.display()),
                    },
                );
                cx.notify();
            }
        }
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
