//! The status bar's service lights.

use gpui::{
    AnyElement, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};
use std::collections::BTreeSet;

use gpui_component::{ActiveTheme, Icon, IconName, Sizable, h_flex, v_flex};
use pabrica_core::{Page, Route};

use super::*;

/// A service light in the status bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Light {
    /// Not set up, or not reachable: grey.
    Down,
    /// Signed out, rate limited or refused: red.
    Error,
    /// Working: green.
    Up,
}

/// The worst light among the accounts whose provider id starts with `prefix`, and why.
pub fn provider_light(health: &[pabrica_core::IntegrationHealth], prefix: &str) -> (Light, String) {
    use pabrica_core::HealthState as H;
    let mine: Vec<_> = health
        .iter()
        .filter(|h| h.id.as_str().starts_with(prefix))
        .collect();
    if mine.is_empty() {
        return (Light::Down, "not set up".into());
    }
    let light = |h: &pabrica_core::IntegrationHealth| match h.state {
        H::Connected => Light::Up,
        H::AuthFailed | H::RateLimited => Light::Error,
        H::Unreachable => Light::Down,
    };
    let worst = mine
        .iter()
        .map(|h| light(h))
        .min_by_key(|l| match l {
            Light::Error => 0,
            Light::Down => 1,
            Light::Up => 2,
        })
        .unwrap_or(Light::Down);
    let why = mine
        .iter()
        .map(|h| {
            let state = match h.state {
                H::Connected => "connected",
                H::AuthFailed => "sign-in failed",
                H::RateLimited => "rate limited",
                H::Unreachable => "unreachable",
            };
            let who = h
                .identity
                .as_deref()
                .map(|i| format!(" as {i}"))
                .unwrap_or_default();
            let msg = h
                .message
                .as_deref()
                .map(|m| format!(": {m}"))
                .unwrap_or_default();
            format!("{}: {state}{who}{msg}", h.id.as_str())
        })
        .collect::<Vec<_>>()
        .join("\n");
    (worst, why)
}

/// Pages whose feature is switched off in a `config.get` reply (`features.devops: false`).
pub fn pages_off(config: &serde_json::Value) -> Vec<Page> {
    let off = |k: &str| {
        config.pointer(&format!("/features/{k}")) == Some(&serde_json::Value::Bool(false))
    };
    [
        ("devops", Page::Devops),
        ("rest", Page::Rest),
        ("logs", Page::Logs),
        ("timesheet", Page::Timesheet),
        ("prs", Page::Prs),
    ]
    .into_iter()
    .filter_map(|(k, p)| off(k).then_some(p))
    .collect()
}

/// The connectors with something set up in a `config.get` reply: an Azure DevOps or GitHub
/// account, or a DevOps environment with a cluster (`k8s`) or with AWS details or log groups (`aws`).
pub fn connectors_on(config: &serde_json::Value) -> BTreeSet<&'static str> {
    let filled = |v: Option<&serde_json::Value>| match v {
        Some(serde_json::Value::String(s)) => !s.is_empty(),
        Some(serde_json::Value::Array(a)) => !a.is_empty(),
        _ => false,
    };
    let envs = if pages_off(config).contains(&Page::Devops) {
        &[]
    } else {
        config
            .pointer("/devops/environments")
            .and_then(|v| v.as_array())
            .map(Vec::as_slice)
            .unwrap_or_default()
    };
    let in_region = |e: &serde_json::Value, k: &str| {
        e.get("regions")
            .and_then(|r| r.as_array())
            .is_some_and(|r| r.iter().any(|r| filled(r.get(k))))
    };
    let k8s = |e: &serde_json::Value| filled(e.pointer("/kube/context")) || in_region(e, "context");
    let aws = |e: &serde_json::Value| {
        ["/aws/profile", "/aws/region", "/log_groups"]
            .iter()
            .any(|p| filled(e.pointer(p)))
            || in_region(e, "region")
    };
    [
        ("ado", filled(config.pointer("/integrations/ado"))),
        ("github", filled(config.pointer("/integrations/github"))),
        ("k8s", envs.iter().any(k8s)),
        ("aws", envs.iter().any(aws)),
    ]
    .into_iter()
    .filter_map(|(slug, on)| on.then_some(slug))
    .collect()
}

/// Kubernetes (`k8s`) or AWS (`aws`) light from on-demand `devops.*` calls: grey until the
/// DevOps page has fetched, red if any cluster or source failed last time, else green.
pub fn devops_light(health: &[pabrica_core::IntegrationHealth], prefix: &str) -> (Light, String) {
    use pabrica_core::HealthState as H;
    let mine: Vec<_> = health
        .iter()
        .filter(|h| h.id.as_str().split(':').next() == Some(prefix))
        .collect();
    if mine.is_empty() {
        return (
            Light::Down,
            "Not checked yet. Opening the DevOps page checks it.".into(),
        );
    }
    let failed = mine.iter().any(|h| h.state != H::Connected);
    let why = mine
        .iter()
        .map(|h| {
            let name = h.id.as_str().split_once(':').map_or("", |(_, n)| n);
            let when = h
                .last_poll
                .map(|t| {
                    format!(
                        " at {}",
                        t.with_timezone(&chrono::Local).format("%-I:%M %p")
                    )
                })
                .unwrap_or_default();
            match &h.message {
                Some(m) => format!("{name}: failed{when}: {m}"),
                None => format!("{name}: connected{when}"),
            }
        })
        .collect::<Vec<_>>()
        .join(
            "
",
        );
    (if failed { Light::Error } else { Light::Up }, why)
}

/// Claude's light: red when a usage window refuses, green once limits are known, else grey.
pub fn claude_light(limits: Option<&pabrica_core::limits::ClaudeLimits>) -> (Light, String) {
    use pabrica_core::limits::LimitStatus as S;
    let Some(l) = limits.filter(|l| !l.is_empty()) else {
        return (Light::Down, "no usage reported yet".into());
    };
    let windows = [("5 hour", &l.five_hour), ("7 day", &l.seven_day)];
    let refused = windows
        .iter()
        .any(|(_, w)| w.as_ref().is_some_and(|w| w.status == S::Rejected));
    let why = windows
        .iter()
        .filter_map(|(name, w)| {
            w.as_ref()
                .map(|w| format!("{name}: {}% used", w.used_pct.unwrap_or(0)))
        })
        .collect::<Vec<_>>()
        .join(", ");
    (if refused { Light::Error } else { Light::Up }, why)
}

impl Sidebar {
    /// TFS, GitHub and Claude icons for the status bar, coloured by their light. A click opens
    /// that service's Settings section; hover shows the full detail, wrapped.
    pub fn service_lights(sidebar: &gpui::Entity<Self>, cx: &gpui::App) -> AnyElement {
        let this = sidebar.read(cx);
        let theme = cx.theme();
        let color = |l: Light| match l {
            Light::Up => theme.success,
            Light::Error => theme.danger,
            Light::Down => theme.muted_foreground,
        };
        let lights = [
            (
                "svc-ado",
                Icon::new(gpui_kit_assets::IconName::SquareKanban),
                "Azure DevOps",
                "ado",
                provider_light(&this.health, "ado"),
            ),
            (
                "svc-github",
                Icon::new(IconName::Github),
                "GitHub",
                "github",
                provider_light(&this.health, "github"),
            ),
            (
                "svc-claude",
                Icon::new(IconName::Bot),
                "Claude",
                "usage",
                claude_light(this.queue.as_ref().map(|q| &q.claude_limits)),
            ),
            (
                "svc-k8s",
                Icon::new(gpui_kit_assets::IconName::ShipWheel),
                "Kubernetes",
                "devops",
                devops_light(&this.health, "k8s"),
            ),
            (
                "svc-aws",
                Icon::new(gpui_kit_assets::IconName::Cloud),
                "AWS",
                "devops",
                devops_light(&this.health, "aws"),
            ),
        ];
        let mut row = h_flex().gap_2().items_center();
        for (id, icon, name, slug, (light, why)) in lights {
            let key = id.trim_start_matches("svc-");
            if key != "claude" && !this.connectors.contains(key) {
                continue;
            }
            let sidebar = sidebar.clone();
            row = row.child(
                div()
                    .id(id)
                    .cursor_pointer()
                    .child(icon.xsmall().text_color(color(light)))
                    .on_click(move |_, _, cx| {
                        sidebar.update(cx, |_, cx| {
                            cx.emit(SidebarEvent::Go(Route::Settings(Some(slug.into()))))
                        })
                    })
                    .tooltip(move |window, cx| {
                        let why = why.clone();
                        gpui_component::tooltip::Tooltip::element(move |_, _| {
                            // Errors carry long URLs: wrap them rather than run off the screen.
                            v_flex()
                                .max_w(px(560.0))
                                .gap_1()
                                .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                                .children(
                                    why.lines()
                                        .map(|l| div().whitespace_normal().child(l.to_owned())),
                                )
                        })
                        .build(window, cx)
                    }),
            );
        }
        row.into_any_element()
    }
}

#[cfg(test)]
mod light_tests {
    use super::*;
    use pabrica_core::{HealthState, IntegrationHealth};

    pub(super) fn h(id: &str, state: HealthState) -> IntegrationHealth {
        IntegrationHealth {
            id: id.into(),
            state,
            identity: None,
            last_poll: None,
            rate: None,
            message: None,
        }
    }

    #[test]
    pub(super) fn a_provider_shows_its_worst_account() {
        assert_eq!(provider_light(&[], "github").0, Light::Down);
        let up = [h("github:github.com", HealthState::Connected)];
        assert_eq!(provider_light(&up, "github").0, Light::Up);
        assert_eq!(provider_light(&up, "ado").0, Light::Down);
        let mixed = [
            h("ado:tfs", HealthState::Connected),
            h("ado:tfs2", HealthState::AuthFailed),
        ];
        assert_eq!(provider_light(&mixed, "ado").0, Light::Error);
        assert_eq!(
            provider_light(&[h("ado:tfs", HealthState::Unreachable)], "ado").0,
            Light::Down
        );
    }

    #[test]
    pub(super) fn a_light_shows_only_for_a_connector_that_is_set_up() {
        let on = |c: serde_json::Value| connectors_on(&c).into_iter().collect::<Vec<_>>();
        assert!(on(serde_json::json!({})).is_empty());
        assert_eq!(
            on(serde_json::json!({
                "integrations": { "github": [{ "id": "github:github.com" }], "ado": [] },
                "devops": { "environments": [{ "name": "int", "kube": { "context": "int" } }] },
            })),
            ["github", "k8s"]
        );
        assert_eq!(
            on(serde_json::json!({ "devops": { "environments": [
                { "name": "x", "regions": [{ "name": "AU", "region": "ap-southeast-2" }] },
                { "name": "y", "kube": { "context": "" } },
            ] } })),
            ["aws"]
        );
    }

    #[test]
    pub(super) fn a_switched_off_feature_hides_its_page_and_lights() {
        let cfg = |on: bool| {
            serde_json::json!({
                "features": { "devops": on },
                "devops": { "environments": [{ "name": "int", "kube": { "context": "int" } }] },
            })
        };
        assert!(pages_off(&cfg(true)).is_empty());
        assert!(
            pages_off(&serde_json::json!({})).is_empty(),
            "on unless said"
        );
        assert_eq!(pages_off(&cfg(false)), [Page::Devops]);
        assert!(connectors_on(&cfg(false)).is_empty());
        assert!(connectors_on(&cfg(true)).contains("k8s"));
    }

    #[test]
    pub(super) fn devops_lights_are_grey_until_checked_then_red_on_any_failure() {
        assert_eq!(devops_light(&[], "k8s").0, Light::Down);
        let ok = h("k8s:integration", HealthState::Connected);
        let mut bad = h("k8s:staging", HealthState::Unreachable);
        bad.message = Some("sign in with aws sso login".into());
        assert_eq!(devops_light(std::slice::from_ref(&ok), "k8s").0, Light::Up);
        assert_eq!(
            devops_light(std::slice::from_ref(&ok), "aws").0,
            Light::Down,
            "other prefix"
        );
        let (light, why) = devops_light(&[ok, bad], "k8s");
        assert_eq!(light, Light::Error);
        assert!(
            why.contains("staging: failed: sign in with aws sso login"),
            "{why}"
        );
        assert!(why.contains("integration: connected"), "{why}");
    }

    #[test]
    pub(super) fn claude_is_red_only_when_a_window_refuses() {
        use pabrica_core::limits::{ClaudeLimits, LimitStatus, LimitWindow};
        assert_eq!(claude_light(None).0, Light::Down);
        let mut l = ClaudeLimits {
            five_hour: Some(LimitWindow::default()),
            seven_day: None,
        };
        assert_eq!(claude_light(Some(&l)).0, Light::Up);
        l.five_hour.as_mut().unwrap().status = LimitStatus::Rejected;
        assert_eq!(claude_light(Some(&l)).0, Light::Error);
    }
}
