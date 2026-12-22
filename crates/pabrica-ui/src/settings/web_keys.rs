//! Settings → Web view keys: the vim-style keys in the web view, and where single keys are off.

use gpui::{Context, IntoElement, ParentElement, SharedString, Styled, Window, div, px};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Input, InputState};
use gpui_component::switch::Switch;
use gpui_component::{ActiveTheme, IconName, Sizable, h_flex, v_flex};
use serde_json::{Value, json};

use super::SettingsPage;
use super::form::FieldKind;
use super::sections::card;
use crate::webview::keys::KEYS;

const OFF_KEYS: &str = "ui.web_keys.off_keys";
const SITE_OFF_KEYS: &str = "ui.web_keys.site_off_keys";

/// `list` with `key` added or taken out, in the order of [`KEYS`].
fn toggled(list: &[String], key: &str, off: bool) -> Vec<String> {
    KEYS.iter()
        .map(|(k, _)| *k)
        .filter(|k| {
            if *k == key {
                off
            } else {
                list.iter().any(|o| o == k)
            }
        })
        .map(str::to_owned)
        .collect()
}

/// The host part of what was typed: `https://GitHub.com/x` becomes `github.com`.
fn site_of(raw: &str) -> Option<String> {
    let s = raw.trim().to_ascii_lowercase();
    let s = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .unwrap_or(&s);
    let host = s.split('/').next().unwrap_or_default().trim();
    (!host.is_empty() && !host.contains(' ')).then(|| host.to_owned())
}

/// A merge patch for one site's keys. Site names hold dots, so a dotted path cannot reach them;
/// `None` removes the site.
fn site_patch(site: &str, keys: Option<Vec<String>>) -> Value {
    json!({ "ui": { "web_keys": { "site_off_keys": { site: keys } } } })
}

impl SettingsPage {
    pub(super) fn web_keys(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let cfg = self.config.ui.web_keys.clone();
        let master = Switch::new("switch-ui.web_keys.enabled")
            .checked(cfg.enabled)
            .on_click(cx.listener(|p, on: &bool, _, cx| {
                p.set("ui.web_keys.enabled", Value::Bool(*on), cx)
            }));
        let mut col = v_flex()
            .child(self.row(
                "ui.web_keys.enabled",
                "Vim-style keys in the web view",
                "f for link hints, j and k to scroll, gg and G for top and bottom, H and L for back and forward, / to find, yy to copy the URL, x to close the tab.",
                master,
                cx,
            ))
            .child(self.text_row(
                "ui.web_keys.off_sites",
                "Sites where they are off",
                "Comma separated, such as mail.google.com. Subdomains count too. The web view toolbar turns them off for the site you are on.",
                FieldKind::List,
                window,
                cx,
            ))
            .child(self.section_title("Keys off on every site", cx));
        let mut every = v_flex().gap_1();
        for (key, what) in KEYS {
            let off = cfg.off_keys.iter().any(|k| k == key);
            every = every.child(
                Checkbox::new(SharedString::from(format!("web-key-off-{key}")))
                    .label(format!("{key:<2}  {what}"))
                    .checked(off)
                    .on_click(cx.listener(move |p, on: &bool, _, cx| {
                        let list = toggled(&p.config.ui.web_keys.off_keys, key, *on);
                        p.set(OFF_KEYS, json!(list), cx)
                    })),
            );
        }
        col = col
            .child(every)
            .child(self.section_title("Keys off on one site", cx))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("For a site whose own shortcuts clash with a few of these keys."),
            );
        for (site, off) in &cfg.site_off_keys {
            let mut ticks = h_flex().gap_3().flex_wrap();
            for (key, what) in KEYS {
                let s = site.clone();
                ticks = ticks.child(
                    Checkbox::new(SharedString::from(format!("site-key-off-{site}-{key}")))
                        .label(*key)
                        .tooltip(*what)
                        .checked(off.iter().any(|k| k == key))
                        .on_click(cx.listener(move |p, on: &bool, _, cx| {
                            let cur = p.config.ui.web_keys.site_off_keys.get(&s);
                            let list = toggled(cur.map_or(&[][..], Vec::as_slice), key, *on);
                            p.patch(SITE_OFF_KEYS.into(), site_patch(&s, Some(list)), cx)
                        })),
                );
            }
            let s = site.clone();
            col = col.child(
                card(cx)
                    .p_2()
                    .gap_2()
                    .child(
                        h_flex()
                            .justify_between()
                            .child(div().text_sm().child(site.clone()))
                            .child(
                                Button::new(SharedString::from(format!("remove-site-{site}")))
                                    .icon(IconName::Close)
                                    .ghost()
                                    .small()
                                    .on_click(cx.listener(move |p, _, _, cx| {
                                        let old =
                                            p.config.ui.web_keys.site_off_keys.get(&s).cloned();
                                        let (this, site) = (cx.entity().downgrade(), s.clone());
                                        crate::undo::push(
                                            format!("Removed key settings for {site}"),
                                            move |cx| {
                                                let patch = site_patch(&site, old);
                                                let _ = this.update(cx, |p, cx| {
                                                    p.patch(SITE_OFF_KEYS.into(), patch, cx)
                                                });
                                            },
                                            cx,
                                        );
                                        p.patch(SITE_OFF_KEYS.into(), site_patch(&s, None), cx)
                                    })),
                            ),
                    )
                    .child(ticks),
            );
        }
        let input = window.use_keyed_state("web-keys-new-site", cx, |window, cx| {
            InputState::new(window, cx).placeholder("github.com")
        });
        let typed = input.clone();
        let mut add = h_flex()
            .gap_2()
            .pt_2()
            .items_center()
            .child(div().w(px(220.0)).child(Input::new(&input).small()))
            .child(
                Button::new("add-web-keys-site")
                    .icon(IconName::Plus)
                    .label("Add site")
                    .outline()
                    .small()
                    .on_click(cx.listener(move |p, _, window, cx| {
                        let raw = typed.read(cx).value().to_string();
                        let Some(site) = site_of(&raw) else {
                            p.errors.insert(
                                SITE_OFF_KEYS.into(),
                                "Type a site such as github.com.".into(),
                            );
                            cx.notify();
                            return;
                        };
                        p.errors.remove(SITE_OFF_KEYS);
                        if !p.config.ui.web_keys.site_off_keys.contains_key(&site) {
                            p.patch(
                                SITE_OFF_KEYS.into(),
                                site_patch(&site, Some(Vec::new())),
                                cx,
                            );
                        }
                        typed.update(cx, |s, cx| s.set_value("", window, cx));
                    })),
            );
        if let Some(e) = self.errors.get(SITE_OFF_KEYS) {
            add = add.child(div().text_xs().text_color(theme.danger).child(e.clone()));
        }
        col.child(add)
    }
}

#[cfg(test)]
mod tests {
    use super::super::form::{CONTROLLED, covered, leaf_paths};
    use super::*;
    use pabrica_config::Config;

    #[test]
    fn every_web_keys_key_has_a_control() {
        let c: Config = serde_json::from_value(json!({ "ui": { "web_keys": {
            "enabled": false, "off_sites": ["mail.google.com"], "off_keys": ["x"],
            "site_off_keys": { "github.com": ["j", "k"] }
        }}}))
        .unwrap();
        let missing: Vec<String> = leaf_paths(&serde_json::to_value(&c).unwrap())
            .into_iter()
            .filter(|p| p.starts_with("ui.web_keys") && !covered(p, CONTROLLED))
            .collect();
        assert!(missing.is_empty(), "no control for {missing:?}");
    }

    #[test]
    fn ticking_a_key_keeps_the_list_in_key_order() {
        let list = toggled(&["x".into()], "j", true);
        assert_eq!(list, ["j", "x"]);
        assert_eq!(toggled(&list, "x", false), ["j"]);
        assert!(toggled(&[], "nope", true).is_empty());
    }

    #[test]
    fn a_typed_site_becomes_its_host() {
        assert_eq!(
            site_of(" https://GitHub.com/org/repo ").as_deref(),
            Some("github.com")
        );
        assert_eq!(
            site_of("mail.google.com").as_deref(),
            Some("mail.google.com")
        );
        assert_eq!(site_of("  "), None);
        assert_eq!(site_of("two words"), None);
    }

    #[test]
    fn a_site_patch_adds_or_removes_one_site_and_keeps_the_others() {
        let mut v = json!({ "ui": { "web_keys": { "site_off_keys": { "a.com": ["x"] } } } });
        pabrica_config::merge_patch(&mut v, &site_patch("github.com", Some(vec!["j".into()])));
        pabrica_config::merge_patch(&mut v, &site_patch("a.com", None));
        let c: Config = serde_json::from_value(v).unwrap();
        assert_eq!(
            c.ui.web_keys.site_off_keys,
            [("github.com".to_owned(), vec!["j".to_owned()])].into()
        );
    }
}
