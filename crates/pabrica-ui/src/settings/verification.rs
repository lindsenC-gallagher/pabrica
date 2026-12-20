//! Settings → Verification: the test environments and screen sizes a Verify matrix task checks.

use gpui::{Context, IntoElement, ParentElement, SharedString, Styled, Window, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::Input;
use gpui_component::{ActiveTheme, IconName, Sizable, h_flex, v_flex};
use pabrica_core::{SecretKey, VerifyEnvironment, verify_secret_key};
use serde_json::json;

use super::SettingsPage;
use super::form::{self, FieldKind};
use super::sections::card;

const ENVS: &str = "verification.environments";

/// The keystore names of every environment's password, for `secret.status`.
pub(super) fn secret_keys(envs: &[VerifyEnvironment]) -> Vec<SecretKey> {
    envs.iter().map(|e| verify_secret_key(&e.name)).collect()
}

impl SettingsPage {
    pub(super) fn verification(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let envs = self.config.verification.environments.clone();
        let mut col = v_flex()
            .gap_2()
            .child(div().text_lg().child("Verification"))
            .child(div().text_xs().text_color(theme.muted_foreground).child(
                "Where a Verify matrix task checks a change: each environment at each screen size. Add the task to a pipeline in Settings → Pipeline.",
            ));
        if envs.is_empty() {
            col = col.child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("No environments yet. A Verify matrix task waits until you add one."),
            );
        }
        for (i, env) in envs.iter().enumerate() {
            col = col.child(self.environment(i, env, window, cx));
        }
        col.child(
            h_flex().child(
                Button::new("add-verify-env")
                    .icon(IconName::Plus)
                    .label("Add environment")
                    .outline()
                    .small()
                    .on_click(cx.listener(|p, _, _, cx| {
                        let n = p.config.verification.environments.len() + 1;
                        p.add(
                            ENVS,
                            json!({"name": format!("Environment {n}"), "deployment": "onprem"}),
                            cx,
                        )
                    })),
            ),
        )
    }

    fn environment(
        &mut self,
        i: usize,
        env: &VerifyEnvironment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let base = format!("{ENVS}.{i}");
        let deployment = serde_json::to_value(env.deployment)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default();
        let deployment = self.choice(
            &format!("{base}.deployment"),
            deployment,
            &["onprem", "cloud"],
            cx,
        );
        let mut c = card(cx)
            .p_2()
            .gap_1()
            .child(self.text_row(
                &format!("{base}.name"),
                "Name",
                "Shown in the matrix, e.g. CC 9.30 on-prem.",
                FieldKind::Text,
                window,
                cx,
            ))
            .child(self.text_row(
                &format!("{base}.product_version"),
                "Version",
                "The Command Centre version it runs.",
                FieldKind::Optional,
                window,
                cx,
            ))
            .child(self.row(
                &format!("{base}.deployment"),
                "Deployment",
                "Cloud or on-prem.",
                deployment,
                cx,
            ))
            .child(self.text_row(
                &format!("{base}.url"),
                "Address",
                "The web client or server address.",
                FieldKind::Optional,
                window,
                cx,
            ))
            .child(self.text_row(
                &format!("{base}.username"),
                "Log on as",
                "Blank when it needs no login.",
                FieldKind::Optional,
                window,
                cx,
            ))
            .child(self.password_row(&env.name, window, cx))
            .child(self.text_row(
                &format!("{base}.notes"),
                "Notes",
                "Anything the agent should know, such as which site to use.",
                FieldKind::Optional,
                window,
                cx,
            ))
            .child(div().pt_2().text_sm().child("Screen sizes"));
        if env.viewports.is_empty() {
            c = c.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(
                        "None set, so it checks Phone 390×844, Laptop 1366×768 and 4K 3840×2160.",
                    ),
            );
        }
        for (v, _) in env.viewports.iter().enumerate() {
            let vp = format!("{base}.viewports.{v}");
            let list = format!("{base}.viewports");
            c = c.child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(self.text(&format!("{vp}.name"), FieldKind::Text, 160.0, window, cx))
                    .child(self.text(
                        &format!("{vp}.width"),
                        FieldKind::Count { min: 1 },
                        80.0,
                        window,
                        cx,
                    ))
                    .child("×")
                    .child(self.text(
                        &format!("{vp}.height"),
                        FieldKind::Count { min: 1 },
                        80.0,
                        window,
                        cx,
                    ))
                    .child(
                        Button::new(SharedString::from(format!("remove-vp-{i}-{v}")))
                            .icon(IconName::Close)
                            .ghost()
                            .small()
                            .on_click(cx.listener(move |p, _, _, cx| {
                                let items = form::without(&p.value, &list, v);
                                p.set_list(&list, items, cx);
                            })),
                    ),
            );
        }
        let (list, what) = (
            format!("{base}.viewports"),
            format!("the environment {}", env.name),
        );
        c.child(
            h_flex()
                .gap_2()
                .pt_2()
                .child(
                    Button::new(SharedString::from(format!("add-vp-{i}")))
                        .icon(IconName::Plus)
                        .label("Add screen size")
                        .outline()
                        .small()
                        .on_click(cx.listener(move |p, _, _, cx| {
                            p.add(
                                &list,
                                json!({"name": "Laptop", "width": 1366, "height": 768}),
                                cx,
                            )
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("remove-env-{i}")))
                        .label("Remove environment")
                        .danger()
                        .small()
                        .on_click(cx.listener(move |p, _, window, cx| {
                            p.confirm_remove(ENVS, i, what.clone(), window, cx)
                        })),
                ),
        )
    }

    /// The login password, kept in the OS keystore as `verify:<name>`.
    fn password_row(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let theme = cx.theme().clone();
        let id = verify_secret_key(name).0;
        let key = format!("token:{id}");
        let set = self.secrets.get(&id).copied().unwrap_or(false);
        let state = self.field(&key, FieldKind::Optional, window, cx);
        let (save, remove) = (id.clone(), id.clone());
        let mut controls = h_flex()
            .gap_2()
            .items_center()
            .child(
                div()
                    .text_xs()
                    .text_color(if set {
                        theme.success
                    } else {
                        theme.muted_foreground
                    })
                    .child(if set { "Set" } else { "Not set" }),
            )
            .child(
                div()
                    .w(px(200.0))
                    .child(Input::new(&state).small().mask_toggle()),
            )
            .child(
                Button::new(SharedString::from(format!("save-{id}")))
                    .label(if set { "Replace" } else { "Save" })
                    .primary()
                    .small()
                    .on_click(cx.listener(move |p, _, _, cx| p.save_token(save.clone(), cx))),
            );
        if set {
            controls = controls.child(
                Button::new(SharedString::from(format!("remove-{id}")))
                    .label("Remove")
                    .outline()
                    .small()
                    .on_click(cx.listener(move |p, _, _, cx| p.remove_token(remove.clone(), cx))),
            );
        }
        self.row(
            &key,
            "Password",
            "Kept in the OS keystore under this environment's name. Rename it and you need to save it again.",
            controls,
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::form::{CONTROLLED, covered, leaf_paths};
    use pabrica_config::Config;

    #[test]
    fn every_environment_key_has_a_control() {
        let c: Config = serde_json::from_value(serde_json::json!({
            "verification": { "environments": [{
                "name": "CC 9.30", "product_version": "9.30", "deployment": "cloud",
                "url": "https://cc.local", "username": "tester", "notes": "n",
                "viewports": [{ "name": "Phone", "width": 390, "height": 844 }]
            }]}
        }))
        .unwrap();
        let missing: Vec<String> = leaf_paths(&serde_json::to_value(&c).unwrap())
            .into_iter()
            .filter(|p| p.starts_with("verification") && !covered(p, CONTROLLED))
            .collect();
        assert!(missing.is_empty(), "no control for {missing:?}");
        assert_eq!(
            super::secret_keys(&c.verification.environments)[0].0,
            "verify:CC 9.30"
        );
        assert!(super::form::is_long_text(
            "verification.environments.0.notes"
        ));
    }
}
