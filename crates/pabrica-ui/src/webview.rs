//! Every web link opens in pabrica's own web view, a pane that takes the main window's page
//! area (U7, U10). Ctrl+click, Ctrl+O, `mailto:` links, and every link when `ui.webview` is off,
//! go to the system browser. Right-click a link for Open here, Open in browser and Copy link.

use gpui::{App, ClipboardItem, Global, InteractiveElement, ParentElement, Styled};
use gpui_component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use serde_json::Value;

pub mod bridge;
pub mod cover;
mod downloads;
#[cfg(test)]
pub(crate) mod edge_test;
pub(crate) mod keyboard;
pub mod keys;
mod pane;
pub mod review;
mod work_items;

pub use pane::{CloseTab, NewTab, WebPane};
#[cfg(test)]
pub(crate) use pane::{KeepTabs, PAGE_HAS_KEYS};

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
    /// `github.com` and the hosts of the configured GitHub accounts.
    pub github_hosts: Vec<String>,
    /// Where `AB#` numbers on GitHub pages lead (`work_items::base`); without it they are plain text.
    pub work_items: Option<String>,
    /// Vim-style keys in the page (`ui.web_keys`).
    pub keys: pabrica_config::WebKeysConfig,
}

impl Default for LinkPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            hosts: Vec::new(),
            ado_hosts: Vec::new(),
            github_hosts: vec!["github.com".into()],
            work_items: None,
            keys: Default::default(),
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
        let mut github_hosts = vec!["github.com".to_owned()];
        github_hosts.extend(hosts.iter().filter(|h| *h != "github.com").cloned());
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
            github_hosts,
            work_items: work_items::base(config),
            keys: config
                .pointer("/ui/web_keys")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default(),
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

    /// Whether `url` opens in the web view: any `http(s)` page while the web view is on.
    pub fn opens_here(&self, url: &str) -> bool {
        self.enabled && web_scheme(url)
    }
}

/// Schemes pabrica hands to the system. Others (`file:`, `ms-msdt:`, `search-ms:`) can run code.
pub fn safe_scheme(url: &str) -> bool {
    url.split_once(':').is_some_and(|(s, _)| {
        ["http", "https", "mailto"]
            .iter()
            .any(|k| s.eq_ignore_ascii_case(k))
    })
}

/// Whether the web view may show `url`: `http(s)` pages only.
pub fn web_scheme(url: &str) -> bool {
    safe_scheme(url) && url.contains("://")
}

/// Opens `url` with the system handler, but only for a safe scheme (security review S1, S5).
pub fn open_external(url: &str, cx: &mut App) {
    if safe_scheme(url) {
        crate::telemetry::ui(
            cx,
            "web.open_external",
            Some(url.to_owned()),
            serde_json::Value::Null,
        );
        cx.open_url(url);
    } else {
        crate::telemetry::error(cx, "web.blocked_link", url);
        eprintln!("pabrica: not opening {url}: only http, https and mailto links open");
    }
}

/// Opens a summary page pabrica saved (`pr.page`): only `<data>/pages/<32 hex>.html`.
pub fn open_summary_page(path: &std::path::Path, cx: &mut App) {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let in_pages = path
        .parent()
        .and_then(|p| p.file_name())
        .is_some_and(|d| d == "pages");
    let token = name.strip_suffix(".html").unwrap_or_default();
    if in_pages && token.len() == 32 && token.bytes().all(|b| b.is_ascii_hexdigit()) {
        let p = path.to_string_lossy().replace('\\', "/");
        cx.open_url(&format!("file:///{}", p.trim_start_matches('/')));
    }
}

/// Opens an agent-reported screenshot with the system viewer, only if it is an image file.
pub fn open_image(path: &std::path::Path, cx: &mut App) {
    let image = path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        ["png", "jpg", "jpeg", "gif", "webp", "bmp"]
            .iter()
            .any(|k| e.eq_ignore_ascii_case(k))
    });
    if image {
        cx.open_with_system(path);
    } else {
        eprintln!("pabrica: not opening {}: not an image", path.display());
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

/// A message from the script pabrica injects into every page, sent with `window.ipc`.
#[derive(Clone, Debug, PartialEq)]
pub enum PageMessage {
    /// The page's `<link rel="icon">` URLs, in page order.
    Icons(Vec<String>),
    /// `yy`: copy this text, the page's URL.
    Copy(String),
    /// `x`: close the tab.
    Close,
    /// A web key command ran, such as `j` or `gg`, for the action log.
    Key(String),
    /// Ctrl+\ Ctrl+N: give the keys back to the app, as in the terminal.
    Release,
    /// Space, outside a text box: the Space menu.
    Leader,
    /// One of the app's own keys, pressed in the page; the action is from `keys::APP_ACTIONS`.
    App(&'static str),
    /// A script pabrica ran in the page reports back; `bridge` checks its id and site.
    Script { id: String, body: Value },
    /// The PRs page's script: a click on a link that leaves the inbox; `external` is Ctrl held.
    Open { url: String, external: bool },
    /// The PRs page's script asks what these PRs need (`crate::prs::rows::cards` checks them).
    PrRows { id: String, urls: Vec<String> },
    /// The PRs page's script: review these PRs with Claude, as rows on the board.
    ReviewPrs(Vec<String>),
    /// A click on `AB#<number>` in a GitHub page (`work_items.js`).
    WorkItem(u32),
    /// A GitHub PR page asks for its marks (`review.js`), with an id for the answer.
    Review(String),
    /// The button on a review thread: the number of its first comment.
    Thread(u64),
}

impl PageMessage {
    /// Reads a message like `{"kind":"icons","hrefs":[...]}`; anything else is ignored.
    pub fn parse(body: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(body).ok()?;
        match v.get("kind")?.as_str()? {
            "icons" => Some(PageMessage::Icons(
                v.get("hrefs")?
                    .as_array()?
                    .iter()
                    .filter_map(|h| h.as_str().map(str::to_owned))
                    .collect(),
            )),
            "copy" => Some(PageMessage::Copy(v.get("text")?.as_str()?.to_owned())),
            "close" => Some(PageMessage::Close),
            "release" => Some(PageMessage::Release),
            "leader" => Some(PageMessage::Leader),
            "app" => {
                let name = v.get("action")?.as_str()?;
                (keys::APP_ACTIONS.into_iter().find(|a| *a == name)).map(PageMessage::App)
            }
            "pabrica.script" => Some(PageMessage::Script {
                id: v.get("id")?.as_str()?.to_owned(),
                body: v.clone(),
            }),
            "pabrica.open" => Some(PageMessage::Open {
                url: v.get("url")?.as_str()?.to_owned(),
                external: v.get("external").and_then(Value::as_bool).unwrap_or(false),
            }),
            "pabrica.review_prs" => Some(PageMessage::ReviewPrs(
                (v.get("urls")?.as_array()?.iter())
                    .filter_map(|u| u.as_str().map(str::to_owned))
                    .collect(),
            )),
            "pabrica.prs" => Some(PageMessage::PrRows {
                id: v.get("id")?.as_str()?.to_owned(),
                urls: v
                    .get("urls")?
                    .as_array()?
                    .iter()
                    .filter_map(|u| u.as_str().map(str::to_owned))
                    .collect(),
            }),
            "pabrica.workitem" => {
                work_items::number(v.get("id")?.as_str()?).map(PageMessage::WorkItem)
            }
            "pabrica.review" => Some(PageMessage::Review(v.get("id")?.as_str()?.to_owned())),
            "pabrica.thread" => review::number(v.get("id")?.as_str()?).map(PageMessage::Thread),
            "key" => {
                let k = v.get("key")?.as_str()?;
                WEB_KEYS
                    .contains(&k)
                    .then(|| PageMessage::Key(k.to_owned()))
            }
            _ => None,
        }
    }
}

/// The web key commands a page may report; anything else is ignored.
const WEB_KEYS: [&str; 10] = ["f", "j", "k", "gg", "G", "H", "L", "/", "yy", "x"];

/// Whether a web view tab may go to `url`: web pages only, never `file:` or an app protocol (S11).
pub fn may_navigate(url: &str) -> bool {
    web_scheme(url) || url.starts_with("about:") || url.starts_with("blob:")
}

/// The URL typed text in the address box goes to: `https://` added when it has no scheme.
/// `None` for anything a web tab may not show, such as `file:` or `javascript:`.
pub fn address_url(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() || text.contains(char::is_whitespace) {
        return None;
    }
    // `localhost:3000` is a host and port, `mailto:x` a scheme.
    let scheme = text.split_once(':').filter(|(s, rest)| {
        s.starts_with(|c: char| c.is_ascii_alphabetic())
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
            && !rest.starts_with(|c: char| c.is_ascii_digit())
    });
    let url = match scheme {
        Some(_) => text.to_owned(),
        None => format!("https://{text}"),
    };
    may_navigate(&url).then_some(url)
}

/// The last key of a message that acts as a key press. A page can post the message itself, so
/// it counts only while that key is down.
pub fn pressed_key(message: &PageMessage) -> Option<&'static str> {
    match message {
        PageMessage::Release => Some("ctrl-n"),
        PageMessage::Leader => Some("space"),
        PageMessage::Close => Some("x"),
        PageMessage::Copy(_) => Some("y"),
        _ => None,
    }
}

/// Whether page `from` may send `message`. Copy and icon fetches only from code hosts (S11).
pub fn page_may_send(policy: &LinkPolicy, from: &str, message: &PageMessage) -> bool {
    matches!(
        message,
        PageMessage::Close
            | PageMessage::Key(_)
            | PageMessage::Release
            | PageMessage::Leader
            | PageMessage::App(_)
            | PageMessage::Script { .. }
    ) || policy.is_code_link(from)
}

/// Reports the page's favicon links once the page has its head.
pub const ICON_SCRIPT: &str = r#"(() => {
  if (window.top !== window) return;
  const send = () => {
    const hrefs = [...document.querySelectorAll('link[rel~="icon" i]')].map(l => l.href).filter(Boolean);
    window.ipc.postMessage(JSON.stringify({ kind: 'icons', hrefs }));
  };
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', send);
  else send();
})();"#;

/// The icon a page shows: its first `http(s)` icon link, else `/favicon.ico` on its site.
pub fn pick_icon(page: &str, hrefs: &[String]) -> Option<String> {
    let is_web = |u: &str| {
        let l = u.to_ascii_lowercase();
        l.starts_with("https://") || l.starts_with("http://")
    };
    if let Some(h) = hrefs.iter().find(|h| is_web(h)) {
        return Some(h.clone());
    }
    if !is_web(page) {
        return None;
    }
    let start = page.find("://")? + 3;
    let end = page[start..]
        .find(['/', '?', '#'])
        .map_or(page.len(), |e| start + e);
    Some(format!("{}/favicon.ico", &page[..end]))
}

/// The favicon to fetch for a page off the code hosts, from its own address: such pages may not
/// post icon links (S11, C15), so it is `/favicon.ico` on the site the tab went to.
pub fn site_icon(policy: &LinkPolicy, page: &str) -> Option<String> {
    (!policy.is_code_link(page))
        .then(|| pick_icon(page, &[]))
        .flatten()
}

/// Fetches an icon through the engine (`web.icon`, so `network.proxy` applies): PNG or SVG.
pub async fn fetch_icon(
    engine: pabrica_core::EngineHandle,
    url: String,
) -> Option<(gpui::ImageFormat, Vec<u8>)> {
    use pabrica_core::{Command, Reply};
    let Reply::Image {
        content_type,
        bytes,
    } = engine.call(Command::WebIcon { url }).await.ok()?
    else {
        return None;
    };
    let format = match content_type.as_deref() {
        Some("image/svg+xml") => gpui::ImageFormat::Svg,
        _ => gpui::ImageFormat::Png,
    };
    Some((format, bytes))
}

/// The engine, once `init` has run.
pub fn engine(cx: &App) -> Option<pabrica_core::EngineHandle> {
    cx.try_global::<Engine>().map(|e| e.0.clone())
}

/// The policy in force; the default until the config has loaded.
pub fn policy(cx: &App) -> LinkPolicy {
    cx.try_global::<LinkPolicy>().cloned().unwrap_or_default()
}

/// Sets the policy from a `config.get` reply; called at start and after each config change.
pub fn init(config: &Value, engine: pabrica_core::EngineHandle, cx: &mut App) {
    cx.set_global(LinkPolicy::from_config(config));
    cx.set_global(Engine(engine));
}

/// The engine, for the web view's own config changes.
struct Engine(pabrica_core::EngineHandle);

impl Global for Engine {}

/// Turns the vim-style keys on or off for `host`, in `ui.web_keys.off_sites`.
pub fn toggle_keys(host: &str, cx: &mut App) {
    let Some(engine) = cx.try_global::<Engine>().map(|e| e.0.clone()) else {
        return;
    };
    let sites = keys::toggle_site(&policy(cx).keys, host);
    let patch = serde_json::json!({ "ui": { "web_keys": { "off_sites": sites } } });
    cx.spawn(async move |_| {
        let _ = engine
            .call(pabrica_core::Command::ConfigPatch { patch })
            .await;
    })
    .detach();
}

/// Turns one vim-style key on or off for `host`, in `ui.web_keys.site_off_keys`.
pub fn toggle_site_key(host: &str, key: &str, cx: &mut App) {
    let Some(engine) = cx.try_global::<Engine>().map(|e| e.0.clone()) else {
        return;
    };
    let map = keys::toggle_site_key(&policy(cx).keys, host, key);
    let patch = serde_json::json!({ "ui": { "web_keys": { "site_off_keys": map } } });
    cx.spawn(async move |_| {
        let _ = engine
            .call(pabrica_core::Command::ConfigPatch { patch })
            .await;
    })
    .detach();
}

/// Opens `url`: web pages in the web view, the rest in the browser.
pub fn open(url: &str, cx: &mut App) {
    open_with(url, false, cx);
}

/// The one place that decides where a link goes; `external` is Ctrl held, or Ctrl+O.
pub fn open_with(url: &str, external: bool, cx: &mut App) {
    if !external && policy(cx).opens_here(url) {
        open_here(url, cx);
    } else {
        open_external(url, cx);
    }
}

/// Opens `url` for a click: Ctrl+click sends it to the system browser.
pub fn open_click(url: &str, event: &gpui::ClickEvent, cx: &mut App) {
    open_with(url, external_click(event), cx);
}

/// Whether a click asks for the system browser: Ctrl held.
pub fn external_click(event: &gpui::ClickEvent) -> bool {
    event.modifiers().control
}

/// The line every link tooltip ends with.
pub const CTRL_TIP: &str = "Ctrl+click: open in your browser";

/// A link's tooltip: the URL, and how to send it to the browser.
pub fn link_tip(url: &str) -> String {
    format!("{url}\n{CTRL_TIP}")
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
        None => open_external(url, cx),
    }
}

/// Runs one of the app's own actions by name, for a web page's toolbar and keys.
struct Runner(std::rc::Rc<RunFn>);

type RunFn = dyn Fn(&'static str, bool, &mut App);

impl Global for Runner {}

/// Registers the function that runs an app action; its flag says the page had the keys.
pub fn set_runner(f: impl Fn(&'static str, bool, &mut App) + 'static, cx: &mut App) {
    cx.set_global(Runner(std::rc::Rc::new(f)));
}

/// Runs the app action `name`; `in_page` when its key was pressed in the page.
pub fn run_app(name: &'static str, in_page: bool, cx: &mut App) {
    if let Some(run) = cx.try_global::<Runner>().map(|r| r.0.clone()) {
        run(name, in_page, cx);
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

    /// The items a link's menu shows: all three for a web page, browser and copy otherwise.
    pub fn for_link(url: &str) -> Vec<LinkAction> {
        let mut out = Vec::new();
        if web_scheme(url) {
            out.push(LinkAction::OpenHere);
        }
        out.extend([LinkAction::OpenInBrowser, LinkAction::CopyLink]);
        out
    }

    pub fn run(self, url: &str, cx: &mut App) {
        match self {
            LinkAction::OpenHere => open_here(url, cx),
            LinkAction::OpenInBrowser => open_external(url, cx),
            LinkAction::CopyLink => cx.write_to_clipboard(ClipboardItem::new_string(url.into())),
        }
    }
}

/// Fills a context menu with the actions for `url`.
pub fn link_menu(mut menu: PopupMenu, url: &str) -> PopupMenu {
    for action in LinkAction::for_link(url) {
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
    el.context_menu(move |menu, _, _| link_menu(menu, &url))
}

/// A link to `url` showing the URL: click opens it, right-click shows the link menu.
pub fn link(id: impl Into<gpui::ElementId>, url: String, cx: &App) -> impl gpui::IntoElement {
    use gpui::StatefulInteractiveElement;
    use gpui_component::ActiveTheme;
    let open_url = url.clone();
    let tip = link_tip(&url);
    let el = gpui::div()
        .id(id)
        .text_sm()
        .text_color(cx.theme().link)
        .cursor_pointer()
        .child(url.clone())
        .tooltip(move |w, cx| gpui_component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
        .on_click(move |ev, _, cx| open_click(&open_url, ev, cx));
    with_link_menu(el, url)
}

#[cfg(test)]
mod tests {
    /// gpui's default link handler opens any scheme through the shell, so every markdown view
    /// in the app must set its own (security review 2026-12-21, finding 1).
    /// Every `.rs` file under the crate's `src`.
    fn sources() -> Vec<std::path::PathBuf> {
        fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, out);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    out.push(p);
                }
            }
        }
        let mut files = Vec::new();
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        walk(&src, &mut files);
        files
    }

    /// One helper decides where a link goes, so no other file opens the browser itself.
    #[test]
    fn only_this_module_opens_the_system_browser() {
        for f in sources() {
            let name = f.file_name().unwrap().to_string_lossy();
            let src = std::fs::read_to_string(&f).unwrap();
            // markdown.rs opens a local attachment file, not a link.
            let allowed = name == "webview.rs"
                || (name == "markdown.rs" && src.matches("open_url(").count() == 1);
            assert!(
                allowed || !src.contains("open_url("),
                "{}: calls open_url",
                f.display()
            );
        }
    }

    #[test]
    fn every_markdown_view_routes_its_links_through_the_policy() {
        let views = ["TextView::markdown(", "TextView::new(", "TextView::html("];
        for f in sources() {
            let src = std::fs::read_to_string(&f).unwrap();
            for (i, _) in src.match_indices("TextView::") {
                let rest = &src[i..];
                if !views.iter().any(|v| rest.starts_with(v)) || src[..i].ends_with("\"") {
                    continue;
                }
                // The handler sits on the same builder, within the statement or the match.
                let window = &rest[..rest.len().min(600)];
                assert!(
                    window.contains("on_link_click"),
                    "{}: a TextView without on_link_click",
                    f.display()
                );
            }
        }
    }

    use super::*;
    use serde_json::json;

    #[test]
    fn a_page_may_run_only_the_listed_app_actions() {
        let ask = PageMessage::parse(r#"{"kind":"app","action":"pabrica::AskClaude"}"#);
        assert_eq!(ask, Some(PageMessage::App("pabrica::AskClaude")));
        let any = "https://example.org/";
        assert!(page_may_send(&LinkPolicy::default(), any, &ask.unwrap()));
        for other in ["pabrica::Quit", "pabrica::NewChat", "board::NewRow"] {
            let m = format!(r#"{{"kind":"app","action":"{other}"}}"#);
            assert_eq!(PageMessage::parse(&m), None, "{other}");
        }
    }

    fn config() -> Value {
        json!({
            "integrations": {
                "github": [{ "id": "github:ghe", "host": "GHE.Corp.example" }],
                "ado": [{ "id": "ado:tfs", "base_url": "https://tfs.example.com:8080/tfs/Coll/", "project": "p" }],
                "gitlab": [{ "id": "gitlab:x", "base_url": "https://gitlab.example.com" }],
            }
        })
    }

    #[cfg(windows)]
    #[test]
    fn a_plain_key_counts_when_down_or_tapped_since_the_last_look() {
        use pane::is_down;
        assert!(is_down(i16::MIN, false) && is_down(1, true));
        assert!(!is_down(1, false) && !is_down(0, true));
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
            assert!(p.is_code_link(url), "{url}");
        }
        for url in [
            "https://wiki.example.com/doors",
            "https://notgithub.com/x",
            "pabrica://agent/1",
        ] {
            assert!(!p.is_code_link(url), "{url}");
        }
    }

    #[test]
    fn every_web_page_opens_here_and_the_rest_in_the_system() {
        let p = LinkPolicy::from_config(&config());
        for url in [
            "https://github.com/example/doors/pull/42",
            "https://wiki.example.com/doors",
            "http://localhost:3000/x",
        ] {
            assert!(p.opens_here(url), "{url}");
        }
        for url in [
            "mailto:me@example.com",
            "pabrica://agent/1",
            "file:///C:/x.bat",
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
        assert!(!p.opens_here("https://wiki.example.com"));
        // The menu still offers Open here, so one page can still open inside pabrica.
        assert_eq!(
            LinkAction::for_link("https://github.com/a/b"),
            [
                LinkAction::OpenHere,
                LinkAction::OpenInBrowser,
                LinkAction::CopyLink
            ]
        );
    }

    #[test]
    fn pages_off_the_code_hosts_get_their_site_favicon() {
        let p = LinkPolicy::from_config(&config());
        assert_eq!(
            site_icon(&p, "https://wiki.example.com/doors?x=1").as_deref(),
            Some("https://wiki.example.com/favicon.ico")
        );
        // Code hosts post their own icon links, so the page's address is not used.
        assert_eq!(site_icon(&p, "https://github.com/o/r"), None);
        assert_eq!(site_icon(&p, "about:blank"), None);
    }
    #[test]
    fn a_page_icon_is_its_link_or_the_site_favicon() {
        let hrefs = |h: &[&str]| h.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            pick_icon(
                "https://github.com/o/r",
                &hrefs(&[
                    "data:image/png;base64,AA",
                    "https://github.githubassets.com/f.svg"
                ])
            )
            .as_deref(),
            Some("https://github.githubassets.com/f.svg")
        );
        assert_eq!(
            pick_icon("https://example.com:8443/a/b?c", &[]).as_deref(),
            Some("https://example.com:8443/favicon.ico")
        );
        assert_eq!(
            pick_icon("http://localhost:3000", &[]).as_deref(),
            Some("http://localhost:3000/favicon.ico")
        );
        assert_eq!(pick_icon("about:blank", &[]), None);
    }

    #[test]
    fn web_keys_come_from_config() {
        assert!(LinkPolicy::from_config(&config()).keys.enabled);
        let mut c = config();
        c["ui"] = json!({ "web_keys": { "off_sites": ["mail.example.com"], "off_keys": ["x"] } });
        let keys = LinkPolicy::from_config(&c).keys;
        assert!(keys.enabled);
        assert_eq!(keys.off_sites, ["mail.example.com"]);
        assert_eq!(keys.off_keys, ["x"]);
    }

    #[test]
    fn page_messages_parse_and_junk_is_ignored() {
        assert_eq!(
            PageMessage::parse(r#"{"kind":"icons","hrefs":["https://a/i.png",3]}"#),
            Some(PageMessage::Icons(vec!["https://a/i.png".into()]))
        );
        assert_eq!(
            PageMessage::parse(r#"{"kind":"copy","text":"https://a/b"}"#),
            Some(PageMessage::Copy("https://a/b".into()))
        );
        assert_eq!(
            PageMessage::parse(r#"{"kind":"close"}"#),
            Some(PageMessage::Close)
        );
        assert_eq!(
            PageMessage::parse(r#"{"kind":"release"}"#),
            Some(PageMessage::Release)
        );
        assert_eq!(
            PageMessage::parse(r#"{"kind":"key","key":"gg"}"#),
            Some(PageMessage::Key("gg".into()))
        );
        assert_eq!(
            PageMessage::parse(r#"{"kind":"key","key":"hunter2"}"#),
            None
        );
        let script =
            PageMessage::parse(r#"{"kind":"pabrica.script","id":"t1","progress":"Reading"}"#);
        assert!(
            matches!(script, Some(PageMessage::Script { id, body }) if id == "t1" && body["progress"] == "Reading")
        );
        assert_eq!(PageMessage::parse(r#"{"kind":"pabrica.script"}"#), None);
        assert_eq!(PageMessage::parse(r#"{"kind":"nope"}"#), None);
        assert_eq!(PageMessage::parse("not json"), None);
    }

    #[test]
    fn mail_links_get_browser_and_copy_only() {
        assert_eq!(
            LinkAction::for_link("mailto:me@example.com"),
            [LinkAction::OpenInBrowser, LinkAction::CopyLink]
        );
        let labels: Vec<_> = LinkAction::for_link("https://wiki.example.com/a")
            .iter()
            .map(|a| a.label())
            .collect();
        assert_eq!(labels, ["Open here", "Open in browser", "Copy link"]);
    }

    #[test]
    fn only_web_and_mail_links_reach_the_system() {
        for ok in [
            "https://example.com/a",
            "HTTP://example.com",
            "mailto:me@example.com",
        ] {
            assert!(safe_scheme(ok), "{ok}");
        }
        for bad in [
            "file:///C:/Users/me/run.bat",
            r"file://\\host\share\x.exe",
            r"search-ms:query=x&crumb=location:\\host\share",
            "ms-msdt:/id PCWDiagnostic",
            r"C:\Windows\System32\calc.exe",
            "javascript:alert(1)",
            " https://example.com",
            "run.bat",
        ] {
            assert!(!safe_scheme(bad), "{bad}");
            assert!(!may_navigate(bad), "{bad}");
        }
        assert!(!web_scheme("mailto:me@example.com"));
        assert!(may_navigate("https://login.example.com/sso"));
    }

    #[test]
    fn a_typed_address_gets_https_and_keeps_the_link_rules() {
        for (typed, url) in [
            ("github.com/o/r", "https://github.com/o/r"),
            ("  example.com  ", "https://example.com"),
            ("localhost:3000/x", "https://localhost:3000/x"),
            ("http://intranet/a", "http://intranet/a"),
            ("HTTPS://Example.com", "HTTPS://Example.com"),
            ("about:blank", "about:blank"),
        ] {
            assert_eq!(address_url(typed).as_deref(), Some(url), "{typed}");
        }
        for typed in [
            "",
            "   ",
            "two words",
            "file:///C:/x.bat",
            "javascript:alert(1)",
            "mailto:me@example.com",
            "ms-msdt:/id x",
        ] {
            assert_eq!(address_url(typed), None, "{typed}");
        }
    }

    #[test]
    fn only_code_host_pages_may_copy_or_fetch_icons() {
        let p = LinkPolicy::from_config(&config());
        let copy = PageMessage::Copy("x".into());
        assert!(page_may_send(&p, "https://github.com/o/r", &copy));
        assert!(!page_may_send(&p, "https://evil.example.org/", &copy));
        let icons = PageMessage::Icons(vec![]);
        assert!(!page_may_send(&p, "https://evil.example.org/", &icons));
        assert!(page_may_send(
            &p,
            "https://evil.example.org/",
            &PageMessage::Close
        ));
    }

    #[test]
    fn the_prs_page_messages_parse_and_come_only_from_code_hosts() {
        let open = PageMessage::parse(
            r#"{"kind":"pabrica.open","url":"https://github.com/o/r/pull/1","external":true}"#,
        );
        assert_eq!(
            open,
            Some(PageMessage::Open {
                url: "https://github.com/o/r/pull/1".into(),
                external: true
            })
        );
        let rows = PageMessage::parse(r#"{"kind":"pabrica.prs","id":"r1","urls":["u",3]}"#);
        assert_eq!(
            rows,
            Some(PageMessage::PrRows {
                id: "r1".into(),
                urls: vec!["u".into()]
            })
        );
        // No message names a method, so the page cannot ask for a command.
        for body in [
            r#"{"kind":"pabrica.prs","id":"r1"}"#,
            r#"{"kind":"pabrica.ext","id":"x1","method":"config.get"}"#,
        ] {
            assert_eq!(PageMessage::parse(body), None);
        }
        let p = LinkPolicy::from_config(&config());
        let rows = rows.unwrap();
        assert!(page_may_send(&p, "https://github.com/pulls/inbox", &rows));
        assert!(!page_may_send(&p, "https://evil.example.org/", &rows));
        assert!(!page_may_send(
            &p,
            "https://evil.example.org/",
            &open.unwrap()
        ));
    }
}
