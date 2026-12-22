//! The PRs page: GitHub's own PR inbox in a web view kept alive between visits, so you can see
//! which PRs to review. A PR opened from it goes to an app tab; the inbox never navigates away.
//!
//! pabrica's extension (`extension/`) works here by injection, not as a loaded browser extension:
//! its page scripts run as init scripts, and their calls reach the engine through `window.ipc`,
//! limited to the reads in [`PAGE_METHODS`].

use std::sync::atomic::{AtomicU64, Ordering};

use gpui::{
    AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    ParentElement, Render, Styled, Subscription, Window, div,
};
use gpui_component::{ActiveTheme, v_flex};
use pabrica_core::{
    Access, Command, EngineHandle, HealthState, IntegrationHealth, PrState, ProviderId, RemoteHit,
    RemoteState, RowKind, RowView, Timestamp,
};
use serde_json::Value;

use crate::webview::{self, CloseTab, NewTab, WebPane};

/// What makes a web pane the PRs page: the GitHub hosts whose PR links open in tabs.
#[derive(Clone, Debug, PartialEq)]
pub struct InboxMode {
    pub hosts: Vec<String>,
}

/// Lower-case hosts of the configured GitHub accounts, plus `github.com`.
pub fn github_hosts(config: &Value) -> Vec<String> {
    let mut hosts: Vec<String> = accounts(config)
        .filter_map(|a| a.get("host")?.as_str().and_then(webview::host_of))
        .collect();
    hosts.push("github.com".into());
    hosts.dedup();
    hosts
}

fn accounts(config: &Value) -> impl Iterator<Item = &Value> {
    config
        .pointer("/integrations/github")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

/// The page the PRs page shows: `ui.pr_inbox_url`, else the first GitHub account's PR inbox.
/// GitHub Enterprise Server has no `/pulls/inbox`, so there it is the review requests list.
pub fn inbox_url(config: &Value) -> String {
    if let Some(url) = config
        .pointer("/ui/pr_inbox_url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|u| webview::web_scheme(u))
    {
        return url.to_owned();
    }
    let host = accounts(config)
        .find_map(|a| a.get("host")?.as_str().and_then(webview::host_of))
        .unwrap_or_else(|| "github.com".into());
    if host == "github.com" {
        "https://github.com/pulls/inbox".into()
    } else {
        format!("https://{host}/pulls/review-requested")
    }
}

/// Whether `url` is a pull request on one of `hosts`: `/<owner>/<repo>/pull/<n>`, any tab of it.
pub fn is_pr_url(url: &str, hosts: &[String]) -> bool {
    let Some(host) = webview::host_of(url) else {
        return false;
    };
    if !hosts.contains(&host) && host != "www.github.com" {
        return false;
    }
    let Some(path) = url
        .split_once("://")
        .and_then(|(_, rest)| rest.find('/').map(|i| &rest[i..]))
    else {
        return false;
    };
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let mut parts = path.split('/').skip(1);
    let (owner, repo, pull, number) = (parts.next(), parts.next(), parts.next(), parts.next());
    owner.is_some_and(|o| !o.is_empty())
        && repo.is_some_and(|r| !r.is_empty())
        && pull == Some("pull")
        && number.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether `from` is a page on one of `hosts`; only those may post the PRs page's messages.
pub fn on_github(from: &str, hosts: &[String]) -> bool {
    webview::host_of(from).is_some_and(|h| hosts.contains(&h))
}

/// The methods the PRs page's copy of the extension may call: the list colours. It is a subset
/// of the extension endpoint's `EXTENSION_METHODS`, and reads only, since page scripts share
/// the page's own JavaScript world, unlike a real extension's isolated one.
pub const PAGE_METHODS: &[&str] = &["inbox.get"];

/// On [`PAGE_METHODS`], never window-only, `app.*` or `secret.*`.
pub fn ext_method_ok(method: &str) -> bool {
    !method.starts_with("app.")
        && !method.starts_with("secret.")
        && PAGE_METHODS.contains(&method)
        && Command::info(method).is_some_and(|m| m.access != Access::WindowOnly)
}

/// Each call gets its own connection id, well clear of the socket's.
static NEXT: AtomicU64 = AtomicU64::new(1 << 40);

/// Runs one call from the page as a socket client would, after the same checks as the endpoint.
pub async fn ext_call(engine: &EngineHandle, method: &str, params: Value) -> Result<Value, String> {
    if !ext_method_ok(method) {
        return Err(format!("the PRs page may not call {method}"));
    }
    let cmd = Command::from_method(method, params).map_err(|e| e.message)?;
    if cmd.writes() {
        return Err(format!("the PRs page may not call {method}"));
    }
    engine
        .for_socket()
        .with_connection(NEXT.fetch_add(1, Ordering::Relaxed))
        .as_session(None)
        .call(cmd)
        .await
        .map(|r| r.to_result_value())
        .map_err(|e| e.message)
}

/// The script that answers call `id` in the page.
pub fn reply_script(id: &str, result: Result<Value, String>) -> String {
    let id = Value::from(id);
    match result {
        Ok(v) => format!("window.__pabricaExtReply && window.__pabricaExtReply({id}, true, {v});"),
        Err(e) => format!(
            "window.__pabricaExtReply && window.__pabricaExtReply({id}, false, {});",
            Value::from(e)
        ),
    }
}

const SHIM: &str = r#"(() => {
  if (window.top !== window || window.__pabricaPrs) return;
  window.__pabricaPrs = true;
  const post = (m) => window.ipc.postMessage(JSON.stringify(m));
  const inInbox = () => location.pathname.startsWith('/pulls');
  // A link that leaves the inbox opens in a pabrica tab, so the inbox stays put. Enter on a link clicks it.
  window.addEventListener('click', (e) => {
    if (e.button !== 0 || !inInbox()) return;
    const a = e.target instanceof Element ? e.target.closest('a[href]') : null;
    if (!a) return;
    const u = new URL(a.href, location.href);
    if (!/^https?:$/.test(u.protocol)) return;
    if (u.host === location.host && u.pathname.startsWith('/pulls')) return;
    e.preventDefault();
    e.stopImmediatePropagation();
    post({ kind: 'pabrica.open', url: u.href, external: e.ctrlKey || e.metaKey });
  }, true);
  const waiting = new Map();
  let next = 0;
  window.__pabricaExtReply = (id, ok, value) => {
    const w = waiting.get(id);
    if (!w) return;
    waiting.delete(id);
    if (ok) w[0](value); else w[1](new Error(value));
  };
  const start = () => {
    const css = document.createElement('style');
    css.textContent = /*CSS*/;
    document.head.append(css);
    /*UI*/
    // The extension asks its service worker; here pabrica answers through window.ipc.
    window.pabrica.ask = (method, params = {}) => new Promise((resolve, reject) => {
      const id = `x${++next}`;
      waiting.set(id, [resolve, reject]);
      post({ kind: 'pabrica.ext', id, method, params });
      setTimeout(() => { if (waiting.delete(id)) reject(new Error('No answer from pabrica')); }, 30000);
    });
    /*GITHUB*/
  };
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', start);
  else start();
})();"#;

/// The init script for the PRs page: link routing, then the extension's GitHub page scripts.
pub fn inbox_script() -> String {
    let css = include_str!("../../../extension/content/style.css");
    SHIM.replace("/*CSS*/", &Value::from(css).to_string())
        .replace("/*UI*/", include_str!("../../../extension/content/ui.js"))
        .replace(
            "/*GITHUB*/",
            include_str!("../../../extension/content/github.js"),
        )
}

/// My open PRs, split into drafts and those ready for review.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MyPrs {
    pub draft: u32,
    pub review: u32,
}

impl MyPrs {
    /// The sidebar tooltip's count line, e.g. "2 draft, 3 in review"; zeros are left out.
    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        if self.draft > 0 {
            parts.push(format!("{} draft", self.draft));
        }
        if self.review > 0 {
            parts.push(format!("{} in review", self.review));
        }
        if parts.is_empty() {
            "No open PRs of yours".into()
        } else {
            parts.join(", ")
        }
    }
}

/// The search behind the counts: open PRs I wrote, never ones I am asked to review.
pub const MINE_QUERY: &str = "is:open archived:false author:@me";

/// Counts the open PRs in a `search.remote` reply for [`MINE_QUERY`].
pub fn count_hits(hits: &[RemoteHit]) -> MyPrs {
    let mut out = MyPrs::default();
    for h in hits {
        match h.state {
            Some(RemoteState::Draft) => out.draft += 1,
            Some(RemoteState::Open) => out.review += 1,
            _ => {}
        }
    }
    out
}

/// The fallback: open GitHub PRs on board rows of mine. A PR review row is someone else's PR.
pub fn mine_on_board(rows: &[RowView]) -> MyPrs {
    let mut out = MyPrs::default();
    let mine = rows
        .iter()
        .filter(|r| r.row.is_open() && r.row.kind != RowKind::PrReview);
    for pr in mine.filter_map(|r| r.pr.as_ref()) {
        if pr.state != PrState::Open || !pr.pr.provider.0.starts_with("github:") {
            continue;
        }
        if pr.draft {
            out.draft += 1;
        } else {
            out.review += 1;
        }
    }
    out
}

/// The counts to show. `search.remote` drops a provider's error, so an empty reply may be a
/// failed search: the board's own rows count then.
pub fn pick(hits: Option<&[RemoteHit]>, board: MyPrs) -> MyPrs {
    match hits {
        Some(h) if !h.is_empty() => count_hits(h),
        _ => board,
    }
}

/// The GitHub accounts' provider ids, from a `config.get` reply.
pub fn github_ids(config: &Value) -> Vec<ProviderId> {
    accounts(config)
        .filter_map(|a| a.get("id")?.as_str().map(ProviderId::from))
        .collect()
}

/// Whether an account has quota to spare: connected, not paused, a tenth of its limit left.
pub fn quota_ok(h: &IntegrationHealth, now: Timestamp) -> bool {
    h.state == HealthState::Connected
        && h.rate.as_ref().is_none_or(|r| {
            r.paused_until.is_none_or(|t| t <= now)
                && match (r.remaining, r.limit) {
                    (Some(left), Some(limit)) if limit > 0 => left * 10 >= limit,
                    _ => true,
                }
        })
}

/// The newest poll of a GitHub account with quota to spare: a new one means search again.
pub fn newest_poll(
    health: &[IntegrationHealth],
    ids: &[ProviderId],
    now: Timestamp,
) -> Option<Timestamp> {
    health
        .iter()
        .filter(|h| ids.contains(&h.id) && quota_ok(h, now))
        .filter_map(|h| h.last_poll)
        .max()
}

/// The fewest seconds between two searches, whatever the polls do.
pub const MIN_GAP_SECS: u64 = 30;

/// Whether to search now: a poll since the last search, and the gap since it has passed.
pub fn search_due(
    poll: Option<Timestamp>,
    seen: Option<Timestamp>,
    since_last: Option<std::time::Duration>,
) -> bool {
    poll.is_some_and(|p| seen.is_none_or(|s| p > s))
        && since_last.is_none_or(|d| d.as_secs() >= MIN_GAP_SECS)
}

/// The page: the inbox's web pane, made on the first visit and kept until the app closes.
pub struct PrsPage {
    url: String,
    hosts: Vec<String>,
    pane: Option<(Entity<WebPane>, Vec<Subscription>)>,
    focus: FocusHandle,
}

impl PrsPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            url: inbox_url(&Value::Null),
            hosts: github_hosts(&Value::Null),
            pane: None,
            focus: cx.focus_handle(),
        }
    }

    /// Takes the inbox URL and GitHub hosts from a `config.get` reply; a new URL loads at once.
    pub fn set_config(&mut self, config: &Value, cx: &mut Context<Self>) {
        self.hosts = github_hosts(config);
        let url = inbox_url(config);
        if url != self.url {
            self.url = url.clone();
            if let Some((pane, _)) = &self.pane {
                pane.update(cx, |p, cx| p.set_home(url, cx));
            }
        }
    }

    /// The web pane, once the page has been shown.
    pub fn pane(&self) -> Option<&Entity<WebPane>> {
        self.pane.as_ref().map(|(p, _)| p)
    }

    /// Shows the page: makes the web pane on the first visit; later visits keep the page as it was.
    pub fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pane.is_some() {
            return;
        }
        let mode = InboxMode {
            hosts: self.hosts.clone(),
        };
        let url = self.url.clone();
        let pane = cx.new(|cx| WebPane::new_inbox(url, mode, window, cx));
        let subs = vec![
            // A PR link that loaded the whole page, or asked for a new window: an app tab.
            cx.subscribe(&pane, |_, _, ev: &NewTab, cx| {
                webview::open_with(&ev.0, false, cx)
            }),
            // `x` and a failed start ask to close a tab; the page has none to close.
            cx.subscribe(&pane, |_, _, _: &CloseTab, _| {}),
        ];
        self.pane = Some((pane, subs));
        cx.notify();
    }
}

impl Focusable for PrsPage {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for PrsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.pane() {
            Some(p) => p.clone().into_any_element(),
            None => div()
                .p_4()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child("Loading the PR inbox…")
                .into_any_element(),
        };
        v_flex()
            .id("prs-page")
            .track_focus(&self.focus)
            .size_full()
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn hosts() -> Vec<String> {
        github_hosts(
            &json!({ "integrations": { "github": [{ "id": "github:ghe", "host": "GHE.Corp.example" }] } }),
        )
    }

    #[test]
    fn pr_links_are_found_on_github_and_enterprise_hosts() {
        let h = hosts();
        assert_eq!(h, ["ghe.corp.example", "github.com"]);
        for url in [
            "https://github.com/example/doors/pull/42",
            "https://github.com/example/doors/pull/42/files?w=1#diff",
            "https://www.github.com/o/r/pull/7",
            "https://ghe.corp.example/team/app/pull/3/commits",
            "http://GHE.corp.example:8443/team/app/pull/3",
        ] {
            assert!(is_pr_url(url, &h), "{url}");
        }
        for url in [
            "https://github.com/pulls/inbox",
            "https://github.com/pulls?q=is%3Aopen",
            "https://github.com/example/doors/pulls",
            "https://github.com/example/doors/issues/42",
            "https://github.com/example/doors/pull/new/branch",
            "https://github.com/example/doors/pull/",
            "https://gitlab.com/g/p/pull/1",
            "https://ghe.other.example/o/r/pull/1",
            "javascript:alert(1)//github.com/o/r/pull/1",
        ] {
            assert!(!is_pr_url(url, &h), "{url}");
        }
    }

    #[test]
    fn only_github_pages_may_post_the_inbox_messages() {
        let h = hosts();
        assert!(on_github("https://github.com/pulls/inbox", &h));
        assert!(on_github("https://ghe.corp.example/pulls", &h));
        assert!(!on_github("https://evil.example/pulls", &h));
        assert!(!on_github("https://gitlab.com/pulls", &h));
    }

    #[test]
    fn the_inbox_url_defaults_to_github_and_can_be_set() {
        assert_eq!(inbox_url(&json!({})), "https://github.com/pulls/inbox");
        let ghes = json!({ "integrations": { "github": [{ "id": "github:ghe", "host": "ghe.corp.example" }] } });
        assert_eq!(
            inbox_url(&ghes),
            "https://ghe.corp.example/pulls/review-requested"
        );
        let set = json!({ "ui": { "pr_inbox_url": " https://github.com/notifications " } });
        assert_eq!(inbox_url(&set), "https://github.com/notifications");
        // A setting that is not a web page is ignored.
        let bad = json!({ "ui": { "pr_inbox_url": "file:///C:/x.html" } });
        assert_eq!(inbox_url(&bad), "https://github.com/pulls/inbox");
        let config = serde_json::to_value(pabrica_config::Config::default()).unwrap();
        assert_eq!(inbox_url(&config), "https://github.com/pulls/inbox");
    }

    #[test]
    fn the_page_may_call_only_reads_the_extension_endpoint_allows() {
        let endpoint = include_str!("../../pabrica-api/src/http.rs");
        for m in PAGE_METHODS {
            assert!(ext_method_ok(m), "{m}");
            assert!(endpoint.contains(&format!("    \"{m}\",\n")), "{m}");
            let cmd = Command::from_method(m, json!({})).unwrap();
            assert!(!cmd.writes(), "{m} writes");
        }
        for m in [
            "chat.send",
            "pr.skill",
            "workitem.fix",
            "app.action",
            "secret.set",
            "config.patch",
            "board.get",
        ] {
            assert!(!ext_method_ok(m), "{m}");
        }
    }

    #[test]
    fn the_script_carries_the_extension_and_answers_by_id() {
        let s = inbox_script();
        assert!(s.contains("window.pabrica = {"), "ui.js is in");
        assert!(s.contains("colourList"), "github.js is in");
        assert!(s.contains(".pabrica-c-waiting"), "style.css is in");
        assert!(!s.contains("/*UI*/") && !s.contains("/*GITHUB*/") && !s.contains("/*CSS*/"));
        assert_eq!(
            reply_script("x1", Ok(json!([1]))),
            "window.__pabricaExtReply && window.__pabricaExtReply(\"x1\", true, [1]);"
        );
        // Ids and messages go in as JSON strings, so a quote cannot end the call.
        assert!(
            reply_script("a\");alert(1);(\"", Err("no".into())).contains(r#""a\");alert(1);(\"""#)
        );
    }

    fn hit(state: RemoteState) -> RemoteHit {
        RemoteHit {
            provider: "github:github.com".into(),
            target: pabrica_core::EntityRef::Url("https://github.com/o/r/pull/1".into()),
            title: "t".into(),
            subtitle: None,
            state: Some(state),
            url: "https://github.com/o/r/pull/1".into(),
        }
    }

    #[test]
    fn counts_split_drafts_from_prs_in_review() {
        let hits = [
            hit(RemoteState::Draft),
            hit(RemoteState::Open),
            hit(RemoteState::Open),
            hit(RemoteState::Merged),
            hit(RemoteState::Closed),
        ];
        let c = count_hits(&hits);
        assert_eq!(
            c,
            MyPrs {
                draft: 1,
                review: 2
            }
        );
        assert_eq!(c.label(), "1 draft, 2 in review");
        assert_eq!(
            MyPrs {
                draft: 0,
                review: 3
            }
            .label(),
            "3 in review"
        );
        assert_eq!(MyPrs::default().label(), "No open PRs of yours");
        // An empty or failed search falls back to the board's rows.
        let board = MyPrs {
            draft: 4,
            review: 0,
        };
        assert_eq!(pick(Some(&[]), board), board);
        assert_eq!(pick(None, board), board);
        assert_eq!(pick(Some(&hits), board), c);
    }

    #[test]
    fn only_my_prs_count() {
        assert!(MINE_QUERY.contains("author:@me"));
        assert!(!MINE_QUERY.contains("review-requested"));
        let state = pabrica_core::fixtures::FakeState::sample();
        let board = state.board(&Default::default());
        let template = board
            .rows
            .iter()
            .find(|r| r.pr.is_some())
            .expect("the sample board has a PR row")
            .clone();
        let mk = |kind: RowKind, draft: bool, state: PrState, provider: &str| {
            let mut r = template.clone();
            r.row.kind = kind;
            r.row.state = pabrica_core::RowState::Open;
            let mut pr = template.pr.clone().expect("the fixture row has a PR");
            pr.draft = draft;
            pr.state = state;
            pr.pr.provider = provider.into();
            r.pr = Some(pr);
            r
        };
        let rows = vec![
            mk(RowKind::Feature, true, PrState::Open, "github:github.com"),
            mk(RowKind::Bug, false, PrState::Open, "github:github.com"),
            // Someone else's PR I review: never counted.
            mk(RowKind::PrReview, false, PrState::Open, "github:github.com"),
            mk(
                RowKind::Feature,
                false,
                PrState::Merged,
                "github:github.com",
            ),
            mk(RowKind::Feature, false, PrState::Open, "ado:tfs"),
        ];
        assert_eq!(
            mine_on_board(&rows),
            MyPrs {
                draft: 1,
                review: 1
            }
        );
    }

    #[test]
    fn searches_follow_polls_with_quota_and_a_gap() {
        use chrono::{Duration, Utc};
        let now = Utc::now();
        let id: ProviderId = "github:github.com".into();
        let mut h = IntegrationHealth {
            id: id.clone(),
            state: HealthState::Connected,
            identity: None,
            last_poll: Some(now),
            rate: None,
            message: None,
        };
        let ids = [id];
        assert_eq!(newest_poll(&[h.clone()], &ids, now), Some(now));
        assert_eq!(newest_poll(&[h.clone()], &[], now), None);
        h.rate = Some(pabrica_core::RateState {
            remaining: Some(10),
            limit: Some(5000),
            ..Default::default()
        });
        assert_eq!(newest_poll(&[h.clone()], &ids, now), None, "low quota");
        h.rate = Some(pabrica_core::RateState {
            paused_until: Some(now + Duration::minutes(1)),
            ..Default::default()
        });
        assert!(!quota_ok(&h, now));
        let secs = std::time::Duration::from_secs;
        assert!(search_due(Some(now), None, None));
        assert!(
            !search_due(Some(now), Some(now), Some(secs(600))),
            "no new poll"
        );
        assert!(search_due(
            Some(now),
            Some(now - Duration::seconds(60)),
            Some(secs(60))
        ));
        assert!(
            !search_due(Some(now), Some(now - Duration::seconds(60)), Some(secs(5))),
            "too soon"
        );
        assert!(!search_due(None, None, None));
    }
}
