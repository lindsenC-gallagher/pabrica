//! Links to GitHub, GitLab and Azure DevOps open in pabrica's own web view, a pane that takes
//! the main window's page area (U7, U10); other links,
//! and every link when `ui.webview` is off, open in the browser. Right-click a code link for
//! Open here, Open in browser and Copy link.

use gpui::{App, ClipboardItem, Global, InteractiveElement, ParentElement, Styled};
use gpui_component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use serde_json::Value;

mod pane;

pub use pane::{NewTab, WebPane};

/// Hosts that are always code hosts, with or without an account for them.
const KNOWN: &[&str] = &["github.com", "gitlab.com", "dev.azure.com"];
/// Host suffixes for the same: old Azure DevOps organisations.
const KNOWN_SUFFIXES: &[&str] = &[".visualstudio.com"];

/// Which links open in the web view.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkPolicy {
    pub enabled: bool,
    /// Lower-case hosts of the configured GitHub, GitLab and Azure DevOps accounts.
    pub hosts: Vec<String>,
    /// Azure DevOps hosts, allowed Windows sign-in in the web view.
    pub ado_hosts: Vec<String>,
}

impl Default for LinkPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            hosts: Vec::new(),
            ado_hosts: Vec::new(),
        }
    }
}

impl Global for LinkPolicy {}

impl LinkPolicy {
    /// Reads `ui.webview` and the account hosts from a `config.get` reply.
    pub fn from_config(config: &Value) -> Self {
        let list = |path: &str, key: &str| -> Vec<String> {
            config
                .pointer(path)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|a| a.get(key)?.as_str().and_then(host_of))
                .collect()
        };
        let ado_hosts = list("/integrations/ado", "base_url");
        let mut hosts = list("/integrations/github", "host");
        hosts.extend(list("/integrations/gitlab", "base_url"));
        hosts.extend(ado_hosts.iter().cloned());
        hosts.sort();
        hosts.dedup();
        Self {
            enabled: config
                .pointer("/ui/webview")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            hosts,
            ado_hosts,
        }
    }

    /// Whether `url` is a page on a code host: a known one or a configured account's.
    pub fn is_code_link(&self, url: &str) -> bool {
        let Some(host) = host_of(url) else {
            return false;
        };
        KNOWN.contains(&host.as_str())
            || KNOWN_SUFFIXES.iter().any(|s| host.ends_with(s))
            || self.hosts.contains(&host)
            // `github.com` accounts also cover `www.github.com` and the like.
            || KNOWN.iter().any(|k| host.ends_with(&format!(".{k}")))
    }

    /// Whether `url` opens in the web view.
    pub fn opens_here(&self, url: &str) -> bool {
        self.enabled && self.is_code_link(url)
    }
}

/// The lower-case host of an `http(s)://` URL, or of a bare host such as `github.com`.
pub fn host_of(url: &str) -> Option<String> {
    let rest = match url.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("http") => rest,
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("https") => rest,
        Some(_) => return None,
        // A bare host, as in `integrations.github[].host`; `mailto:me@x` is not one.
        None if url.contains('@') => return None,
        None => url,
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?;
    let host = host.split(':').next()?.trim().to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

/// The policy in force; the default until the config has loaded.
pub fn policy(cx: &App) -> LinkPolicy {
    cx.try_global::<LinkPolicy>().cloned().unwrap_or_default()
}

/// Sets the policy from a `config.get` reply; called at start and after each config change.
pub fn init(config: &Value, cx: &mut App) {
    cx.set_global(LinkPolicy::from_config(config));
}

/// Opens `url`: code links in the web view, the rest in the browser.
pub fn open(url: &str, cx: &mut App) {
    if policy(cx).opens_here(url) {
        open_here(url, cx);
    } else {
        cx.open_url(url);
    }
}

/// Where "Open here" sends a URL: the main window's shell registers itself at start.
struct Host(std::rc::Rc<HostFn>);

type HostFn = dyn Fn(String, &mut App);

impl Global for Host {}

/// Registers the function that shows a URL in the main window's web view pane.
pub fn set_host(f: impl Fn(String, &mut App) + 'static, cx: &mut App) {
    cx.set_global(Host(std::rc::Rc::new(f)));
}

/// Opens `url` in the main window's web view pane, whatever the policy says.
pub fn open_here(url: &str, cx: &mut App) {
    match cx.try_global::<Host>().map(|h| h.0.clone()) {
        Some(host) => host(url.to_owned(), cx),
        None => cx.open_url(url),
    }
}

/// The right-click menu items for a link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkAction {
    OpenHere,
    OpenInBrowser,
    CopyLink,
}

impl LinkAction {
    pub fn label(self) -> &'static str {
        match self {
            LinkAction::OpenHere => "Open here",
            LinkAction::OpenInBrowser => "Open in browser",
            LinkAction::CopyLink => "Copy link",
        }
    }

    /// The items a link's menu shows: all three for a code link, browser and copy otherwise.
    pub fn for_link(policy: &LinkPolicy, url: &str) -> Vec<LinkAction> {
        let mut out = Vec::new();
        if policy.is_code_link(url) {
            out.push(LinkAction::OpenHere);
        }
        out.extend([LinkAction::OpenInBrowser, LinkAction::CopyLink]);
        out
    }

    pub fn run(self, url: &str, cx: &mut App) {
        match self {
            LinkAction::OpenHere => open_here(url, cx),
            LinkAction::OpenInBrowser => cx.open_url(url),
            LinkAction::CopyLink => cx.write_to_clipboard(ClipboardItem::new_string(url.into())),
        }
    }
}

/// Fills a context menu with the actions for `url`.
pub fn link_menu(mut menu: PopupMenu, url: &str, cx: &App) -> PopupMenu {
    for action in LinkAction::for_link(&policy(cx), url) {
        let url = url.to_owned();
        menu = menu.item(
            PopupMenuItem::new(action.label()).on_click(move |_, _, cx| action.run(&url, cx)),
        );
    }
    menu
}

/// Gives `el` the link right-click menu for `url`.
pub fn with_link_menu<E>(el: E, url: String) -> gpui_component::menu::ContextMenu<E>
where
    E: InteractiveElement + ParentElement + Styled + 'static,
{
    el.context_menu(move |menu, _, cx| link_menu(menu, &url, cx))
}

/// A link to `url` showing the URL: click opens it, right-click shows the link menu.
pub fn link(id: impl Into<gpui::ElementId>, url: String, cx: &App) -> impl gpui::IntoElement {
    use gpui::StatefulInteractiveElement;
    use gpui_component::ActiveTheme;
    let open_url = url.clone();
    let el = gpui::div()
        .id(id)
        .text_sm()
        .text_color(cx.theme().link)
        .cursor_pointer()
        .child(url.clone())
        .on_click(move |_, _, cx| open(&open_url, cx));
    with_link_menu(el, url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn config() -> Value {
        json!({
            "integrations": {
                "github": [{ "id": "github:ghe", "host": "GHE.Corp.example" }],
                "ado": [{ "id": "ado:tfs", "base_url": "https://tfs.example.com:8080/tfs/Coll/", "project": "p" }],
                "gitlab": [{ "id": "gitlab:x", "base_url": "https://gitlab.example.com" }],
            }
        })
    }

    #[test]
    fn hosts_come_from_urls_and_bare_names() {
        assert_eq!(
            host_of("https://me:pw@GitHub.com:443/a/b?c#d").as_deref(),
            Some("github.com")
        );
        assert_eq!(host_of("github.com").as_deref(), Some("github.com"));
        assert_eq!(host_of("mailto:me@example.com"), None);
        assert_eq!(host_of("file:///c:/x"), None);
        assert_eq!(host_of("https://"), None);
    }

    #[test]
    fn code_links_are_known_hosts_and_configured_accounts() {
        let p = LinkPolicy::from_config(&config());
        assert!(p.enabled);
        assert_eq!(p.ado_hosts, ["tfs.example.com"]);
        for url in [
            "https://github.com/example/doors/pull/42",
            "https://gitlab.com/g/p/-/merge_requests/1",
            "https://dev.azure.com/org/proj/_workitems/edit/5",
            "https://org.visualstudio.com/proj",
            "https://ghe.corp.example/o/r/issues/3",
            "https://tfs.example.com:8080/tfs/Coll/p/_workitems/edit/5678",
            "https://gitlab.example.com/g/p/-/issues/9",
            "https://gist.github.com/x",
        ] {
            assert!(p.opens_here(url), "{url}");
        }
        for url in [
            "https://wiki.example.com/doors",
            "https://notgithub.com/x",
            "pabrica://agent/1",
        ] {
            assert!(!p.opens_here(url), "{url}");
        }
    }

    #[test]
    fn turning_the_web_view_off_sends_everything_to_the_browser() {
        let mut c = config();
        c["ui"] = json!({ "webview": false });
        let p = LinkPolicy::from_config(&c);
        assert!(!p.opens_here("https://github.com/a/b"));
        // The menu still offers Open here, so one page can still open inside pabrica.
        assert_eq!(
            LinkAction::for_link(&p, "https://github.com/a/b"),
            [
                LinkAction::OpenHere,
                LinkAction::OpenInBrowser,
                LinkAction::CopyLink
            ]
        );
    }

    #[test]
    fn other_links_get_browser_and_copy_only() {
        let p = LinkPolicy::default();
        assert_eq!(
            LinkAction::for_link(&p, "https://wiki.example.com"),
            [LinkAction::OpenInBrowser, LinkAction::CopyLink]
        );
        let labels: Vec<_> = LinkAction::for_link(&p, "https://github.com/a")
            .iter()
            .map(|a| a.label())
            .collect();
        assert_eq!(labels, ["Open here", "Open in browser", "Copy link"]);
    }
}
