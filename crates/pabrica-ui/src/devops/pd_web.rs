//! DevOps → PagerDuty's way into the PagerDuty web app (`pagerduty.web_url`), signed in
//! through the web view's own session. Kept in a global so the page needs no new fields.

use gpui::{AnyElement, App, Context, Global, IntoElement, ParentElement, Styled, div};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, h_flex};
use pabrica_core::{Command, EngineHandle, Reply};
use serde_json::Value;

#[derive(Default)]
struct PdWeb {
    url: Option<String>,
    /// Whether a PagerDuty API token is saved; `None` until known.
    token: Option<bool>,
    /// The page opened by itself once this session already.
    auto_opened: bool,
}

impl Global for PdWeb {}

/// `pagerduty.web_url` from a `config.get` reply, if it is an `http(s)` page.
fn web_url(config: &Value) -> Option<String> {
    pabrica_config::lookup(config, "pagerduty.web_url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|u| crate::webview::web_scheme(u))
        .map(str::to_owned)
}

/// Rereads the web address and whether a token is saved, then redraws the view.
pub(super) fn load<T: 'static>(engine: EngineHandle, cx: &mut Context<T>) {
    cx.spawn(async move |this, cx| {
        let config = engine.call(Command::ConfigGet).await;
        let keys = vec![pabrica_config::pagerduty_secret()];
        let secrets = engine.call(Command::SecretStatus { keys }).await;
        let _ = this.update(cx, |_, cx| {
            let st = cx.default_global::<PdWeb>();
            if let Ok(Reply::Config(v)) = config {
                st.url = web_url(&v);
            }
            if let Ok(Reply::Secrets(s)) = secrets {
                st.token = Some(s.iter().any(|s| s.set));
            }
            cx.notify();
        });
    })
    .detach();
}

/// Whether to open the page by itself now: there is one, no token, and not yet this session.
fn auto_open(st: &PdWeb) -> Option<String> {
    (st.token == Some(false) && !st.auto_opened)
        .then(|| st.url.clone())
        .flatten()
}

/// The "Open PagerDuty" bar, when `pagerduty.web_url` is set. The first time it shows with no
/// API token saved, it opens the page in a web tab by itself.
pub(super) fn bar(cx: &mut App) -> Option<AnyElement> {
    let st = cx.default_global::<PdWeb>();
    if let Some(url) = auto_open(st) {
        st.auto_opened = true;
        // Not during the draw: opening a tab updates the shell.
        cx.defer(move |cx| crate::webview::open_here(&url, cx));
    }
    let url = cx.try_global::<PdWeb>()?.url.clone()?;
    let theme = cx.theme().clone();
    let shown = url.clone();
    Some(
        h_flex()
            .px_3()
            .py_2()
            .gap_3()
            .items_center()
            .child(
                Button::new("devops-pd-open-web")
                    .label("Open PagerDuty")
                    .child(crate::keymap::key_hint("Ctrl+O"))
                    .primary()
                    .tooltip(crate::webview::link_tip(&url))
                    .on_click(move |ev, _, cx| crate::webview::open_click(&url, ev, cx)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(shown),
            )
            .into_any_element(),
    )
}

/// Opens the page of PagerDuty here, once its address is known.
pub(super) fn open(cx: &mut App) {
    if let Some(url) = cx.try_global::<PdWeb>().and_then(|p| p.url.clone()) {
        crate::webview::open_here(&url, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_an_http_web_url_is_used() {
        let cfg = |u: &str| json!({ "pagerduty": { "web_url": u } });
        assert_eq!(
            web_url(&cfg(" https://acme.pagerduty.com/incidents ")).as_deref(),
            Some("https://acme.pagerduty.com/incidents")
        );
        assert_eq!(web_url(&cfg("file:///c:/x")), None);
        assert_eq!(web_url(&json!({})), None);
    }

    #[test]
    fn it_opens_by_itself_once_and_only_without_a_token() {
        let url = Some("https://acme.pagerduty.com/incidents".to_owned());
        let mut st = PdWeb {
            url: url.clone(),
            token: Some(false),
            auto_opened: false,
        };
        assert_eq!(auto_open(&st), url);
        st.auto_opened = true;
        assert_eq!(auto_open(&st), None);
        for token in [Some(true), None] {
            let st = PdWeb {
                url: url.clone(),
                token,
                auto_opened: false,
            };
            assert_eq!(auto_open(&st), None);
        }
    }
}
