//! Th Ctrl+K command palette and global search. Owned by stream S10.
//!
//! Local commands and agents are matched here; rows, tasks, todos, PRs and work items come from
//! `Command::Search`. Ranking is pure (`rank`) so it is unit tested.

use gpui::{
    Action, App, AppContext, Context, Entity, EventEmitter, InteractiveElement, IntoElement,
    ParentElement, Render, Styled, Task, Window, div, prelude::FluentBuilder as _,
};
use gpui_component::{
    ActiveTheme, IndexPath, Sizable,
    command::{Command as CommandView, CommandGroup, CommandItem, CommandState},
    h_flex,
    kbd::Kbd,
    v_flex,
};
use pabrica_core::{
    Agent, Command, EngineHandle, EntityRef, RecentItem, Reply, Route, RowKind, SearchHit,
    SearchKind, SearchQuery, Skill,
};

use crate::keymap::{ActiveKeys, SHORTCUTS, display_keys};

gpui::actions!(palette, [Normal, Next, Prev, Open, Close, Insert]);

/// The palette's context; normal mode is the palette focused outside its text box.
pub const CONTEXT: &str = "Palette";

/// Normal-mode keys. Vim style's Esc in the text box (`keymap::VIM_SHORTCUTS`) gets you there.
fn bind(cx: &mut App) {
    let normal = Some("Palette && !Input");
    cx.bind_keys([
        gpui::KeyBinding::new("j", Next, normal),
        gpui::KeyBinding::new("down", Next, normal),
        gpui::KeyBinding::new("k", Prev, normal),
        gpui::KeyBinding::new("up", Prev, normal),
        gpui::KeyBinding::new("enter", Open, normal),
        gpui::KeyBinding::new("escape", Close, normal),
        gpui::KeyBinding::new("i", Insert, normal),
        gpui::KeyBinding::new("/", Insert, normal),
    ]);
    cx.bind_keys(crate::keymap::jump_bindings("Palette && !Input"));
    cx.bind_keys(crate::keymap::half_bindings("Palette && !Input"));
}

/// The entry `delta` steps from `current`, in display order, stopping at the ends.
pub fn step_path(entries: &[Entry], current: Option<IndexPath>, delta: isize) -> Option<IndexPath> {
    let mut groups: Vec<Group> = entries.iter().map(|e| e.group).collect();
    groups.dedup();
    let paths: Vec<IndexPath> = groups
        .iter()
        .enumerate()
        .flat_map(|(section, g)| {
            let n = entries.iter().filter(|e| e.group == *g).count();
            (0..n).map(move |row| IndexPath {
                section,
                row,
                column: 0,
            })
        })
        .collect();
    let at = current.and_then(|c| {
        paths
            .iter()
            .position(|p| p.section == c.section && p.row == c.row)
    });
    let next = match at {
        Some(i) => i
            .saturating_add_signed(delta)
            .min(paths.len().saturating_sub(1)),
        None => 0,
    };
    paths.get(next).copied()
}

/// Result groups, in display order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Group {
    /// Actions on a pasted link.
    Link,
    Recent,
    Pinned,
    Board,
    Todos,
    Agents,
    PullRequests,
    WorkItems,
    Artifacts,
    Commands,
    /// What each key does, for `?`.
    Keys,
}

impl Group {
    pub fn label(self) -> &'static str {
        match self {
            Group::Link => "Link",
            Group::Recent => "Recent",
            Group::Pinned => "Pinned pages",
            Group::Board => "Board",
            Group::Todos => "Todos",
            Group::Agents => "Agents and sessions",
            Group::PullRequests => "Pull requests",
            Group::WorkItems => "Work items",
            Group::Artifacts => "Artifacts and decisions",
            Group::Commands => "Commands",
            Group::Keys => "Keys",
        }
    }

    fn of(kind: SearchKind) -> Self {
        match kind {
            SearchKind::Row | SearchKind::Task => Group::Board,
            SearchKind::Todo => Group::Todos,
            SearchKind::Agent | SearchKind::Session => Group::Agents,
            SearchKind::Pr => Group::PullRequests,
            SearchKind::WorkItem => Group::WorkItems,
            SearchKind::Artifact | SearchKind::Decision => Group::Artifacts,
            SearchKind::Command => Group::Commands,
        }
    }
}

/// What a prefix narrows the search to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    All,
    /// `>`
    Commands,
    /// `#`: PRs and work items by number.
    Numbers,
    /// `@`
    Agents,
    /// `t:`
    Todos,
    /// `?`: every key, by what it does.
    Keys,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    pub scope: Scope,
    pub text: String,
}

pub fn parse_query(raw: &str) -> Query {
    let raw = raw.trim_start();
    let (scope, rest) = if let Some(r) = raw.strip_prefix('>') {
        (Scope::Commands, r)
    } else if let Some(r) = raw.strip_prefix('#') {
        (Scope::Numbers, r)
    } else if let Some(r) = raw.strip_prefix('@') {
        (Scope::Agents, r)
    } else if let Some(r) = raw.strip_prefix('?') {
        (Scope::Keys, r)
    } else if let Some(r) = raw.strip_prefix("t:") {
        (Scope::Todos, r)
    } else {
        (Scope::All, raw)
    };
    Query {
        scope,
        text: rest.trim().to_owned(),
    }
}

impl Query {
    /// The engine search this query needs, if any.
    pub fn search(&self) -> Option<SearchQuery> {
        let kinds = match self.scope {
            Scope::Commands | Scope::Keys => return None,
            Scope::All => vec![],
            Scope::Numbers => vec![SearchKind::Pr, SearchKind::WorkItem],
            Scope::Agents => vec![SearchKind::Agent, SearchKind::Session],
            Scope::Todos => vec![SearchKind::Todo],
        };
        if self.text.is_empty() {
            return None;
        }
        let link = (self.scope == Scope::All)
            .then(|| link_of(&self.text))
            .flatten();
        if link.as_ref().is_some_and(|l| l.kind == LinkKind::Other) {
            return None;
        }
        Some(SearchQuery {
            // The engine knows a PR or work item link by its full URL.
            text: link.map_or_else(|| self.text.clone(), |l| l.url),
            kinds,
            limit: 50,
        })
    }

    fn wants(&self, group: Group) -> bool {
        match self.scope {
            Scope::All => true,
            Scope::Commands => group == Group::Commands,
            Scope::Numbers => matches!(group, Group::PullRequests | Group::WorkItems),
            Scope::Agents => group == Group::Agents,
            Scope::Todos => group == Group::Todos,
            Scope::Keys => group == Group::Keys,
        }
    }
}

/// What a palette command does.
#[derive(Clone)]
pub enum Run {
    Action(fn() -> Box<dyn Action>),
    /// A page's own action, e.g. `board::CloseRow`, run on that page.
    Page(&'static str),
    Theme(String),
}

#[derive(Clone)]
pub struct PaletteCommand {
    pub label: String,
    pub keys: Option<String>,
    pub run: Run,
}

/// The palette's commands: every keyboard action, then one per theme.
pub fn commands(themes: &[String], keys: &ActiveKeys) -> Vec<PaletteCommand> {
    let vim = keys.vim();
    SHORTCUTS
        .iter()
        .filter(|s| s.command)
        .map(|s| PaletteCommand {
            label: s.help.to_owned(),
            keys: Some(keys.keys(s)),
            run: Run::Action(s.action),
        })
        .chain(crate::leader::page_menus().flat_map(|(_, name, entries)| {
            entries.iter().filter_map(move |e| {
                Some(PaletteCommand {
                    label: format!("{name}: {}", e.label()),
                    keys: vim.then(|| format!("space {} {}", crate::leader::SCREEN, e.key)),
                    run: Run::Page(e.action()?),
                })
            })
        }))
        .chain(pabrica_core::Page::ALL.into_iter().flat_map(|p| {
            crate::leader::filter_menu(p).filter_map(move |e| {
                Some(PaletteCommand {
                    label: format!("{}: Filter by {}", p.label(), e.label()),
                    keys: vim.then(|| format!("space f {}", e.key)),
                    run: Run::Page(e.action()?),
                })
            })
        }))
        .chain(themes.iter().map(|t| PaletteCommand {
            label: format!("Theme: {t}"),
            keys: None,
            run: Run::Theme(t.clone()),
        }))
        .collect()
}

/// One action and all its keys, for `?`.
#[derive(Debug)]
pub struct KeyLine {
    action: &'static str,
    /// The page whose keys these are; `None` for a command.
    page: Option<&'static str>,
    label: String,
    keys: String,
    /// The command Enter runs, by its place in the list.
    command: Option<usize>,
}

/// Every action with a key: the commands, the app's shortcuts, then the keys of each page.
pub fn key_lines(commands: &[PaletteCommand], cx: &App) -> Vec<KeyLine> {
    let active = ActiveKeys::get(cx);
    let mut out: Vec<KeyLine> = Vec::new();
    let mut add = |l: KeyLine| {
        let same = |k: &&mut KeyLine| {
            k.action == l.action && !l.action.is_empty() && (k.page.is_none() || k.page == l.page)
        };
        match out.iter_mut().find(same) {
            Some(k) if k.keys.is_empty() => k.keys = l.keys,
            Some(k) if !l.keys.is_empty() => crate::key_sheet::add_keys(&mut k.keys, &l.keys),
            Some(_) => {}
            None => out.push(l),
        }
    };
    for (i, c) in commands.iter().enumerate() {
        let action = match &c.run {
            Run::Action(a) => a().name(),
            Run::Page(name) => name,
            Run::Theme(_) => continue,
        };
        add(KeyLine {
            action,
            page: None,
            label: c.label.clone(),
            keys: c.keys.as_deref().map(display_keys).unwrap_or_default(),
            command: Some(i),
        });
    }
    let vim: &[_] = if active.vim() {
        crate::keymap::VIM_SHORTCUTS
    } else {
        &[]
    };
    for s in SHORTCUTS.iter().chain(vim) {
        add(KeyLine {
            action: (s.action)().name(),
            page: None,
            label: s.help.to_owned(),
            keys: display_keys(&active.keys(s)),
            command: None,
        });
    }
    if active.vim() {
        for e in crate::leader::WINDOWS.iter().filter(|e| !e.quiet) {
            add(KeyLine {
                action: e.action().unwrap_or_default(),
                page: None,
                label: e.label().to_owned(),
                keys: display_keys(&format!("space w {}", e.key)),
                command: None,
            });
        }
    }
    for (page, contexts) in crate::key_sheet::PAGES {
        for (action, keys) in crate::key_sheet::page_keys(contexts, cx) {
            add(KeyLine {
                action,
                page: Some(page),
                label: format!("{page}: {}", crate::key_sheet::humanize(action)),
                keys,
                command: None,
            });
        }
    }
    if active.vim() {
        for (keys, help) in crate::key_sheet::WEB {
            add(KeyLine {
                action: "",
                page: Some("Web page"),
                label: format!("Web page: {help}"),
                keys: (*keys).to_owned(),
                command: None,
            });
        }
    }
    out.retain(|l| !l.keys.is_empty());
    out
}

/// The lines for `text`, which says what the key does, or names the key.
pub fn key_entries(lines: &[KeyLine], text: &str) -> Vec<Entry> {
    let key = text.to_lowercase();
    let mut out: Vec<Entry> = (lines.iter())
        .filter_map(|l| {
            let named = l.keys.to_lowercase().split(" / ").any(|k| k == key);
            Some(Entry {
                group: Group::Keys,
                title: l.label.clone(),
                subtitle: l.keys.clone(),
                target: l.command.map_or(Target::Key, Target::Command),
                score: if named { 4.0 } else { fuzzy(&l.label, text)? },
            })
        })
        .collect();
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    out
}

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// Only tells its keys: the action needs its own page.
    Key,
    Go(Route),
    /// Index into the command list.
    Command(usize),
    /// The new-row dialog with this kind and the link filled in.
    NewRow(RowKind, String),
    /// The link in a web view tab.
    Web(String),
    /// Pin the link in the sidebar, with this title, or one read from the page.
    Pin(String, Option<String>),
}

/// What a pasted link points at, judged from its path alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkKind {
    Pr,
    WorkItem,
    Other,
}

/// A link typed or pasted into search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// What was typed, e.g. `google.com`.
    pub text: String,
    /// The URL to open, with a scheme, e.g. `https://google.com`.
    pub url: String,
    pub kind: LinkKind,
}

/// File names that look like domains (`main.rs`); never treated as links.
const FILE_ENDINGS: &[&str] = &[
    "rs", "md", "ts", "tsx", "js", "jsx", "py", "cs", "json", "toml", "yaml", "yml", "txt", "sh",
    "ps1", "html", "css", "cpp", "h", "hpp", "go", "rb", "java", "sql", "xml", "lock", "log",
    "exe", "dll", "zip", "png", "jpg", "svg", "pdf",
];

/// The link in `text`, if the query is one. Spots loose links too: `google.com`,
/// `www.google.com`, `localhost:3000` and `10.0.0.5:8080` get a scheme added.
pub fn link_of(text: &str) -> Option<Link> {
    let typed = text.trim();
    if typed.is_empty() || typed.contains(char::is_whitespace) {
        return None;
    }
    let lower = typed.to_ascii_lowercase();
    let url = if lower.starts_with("https://") || lower.starts_with("http://") {
        typed.to_owned()
    } else if lower.contains("://") || lower.contains('@') {
        return None;
    } else {
        let authority = lower.split(['/', '?', '#']).next().unwrap_or_default();
        let (host, port) = match authority.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        };
        if port.is_some_and(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit())) {
            return None;
        }
        let local = host == "localhost" || is_ipv4(host);
        if !local && !is_domain(host) {
            return None;
        }
        let scheme = if local { "http" } else { "https" };
        format!("{scheme}://{typed}")
    };
    let path = url.split(['?', '#']).next().unwrap_or(&url);
    let kind = if path.contains("/_workitems/") {
        LinkKind::WorkItem
    } else if path.contains("/pull/") || path.contains("/merge_requests/") {
        LinkKind::Pr
    } else {
        LinkKind::Other
    };
    Some(Link {
        text: typed.to_owned(),
        url,
        kind,
    })
}

fn is_ipv4(host: &str) -> bool {
    host.parse::<std::net::Ipv4Addr>().is_ok()
}

/// A dotted host whose last part is letters, like `google.com`, and not a file name.
fn is_domain(host: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    let Some(tld) = labels.last() else {
        return false;
    };
    labels.len() >= 2
        && tld.len() >= 2
        && tld.bytes().all(|b| b.is_ascii_alphabetic())
        && (labels[0] == "www" || !FILE_ENDINGS.contains(tld))
        && labels.iter().all(|l| {
            !l.is_empty()
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// The Link group's actions: new rows from the link, then open it in a web view tab.
/// `item` is the PR or work item's title, when search found it.
fn link_entries(link: &Link, item: Option<&str>) -> Vec<Entry> {
    let url = link.url.as_str();
    let kind = link.kind;
    let rows: &[(&str, RowKind)] = match kind {
        LinkKind::Pr => &[
            ("Review this PR", RowKind::PrReview),
            ("New feature from this PR", RowKind::Feature),
        ],
        LinkKind::WorkItem => &[
            ("New feature from this work item", RowKind::Feature),
            ("New bug from this work item", RowKind::Bug),
            ("Track this work item", RowKind::WorkItem),
        ],
        LinkKind::Other => &[],
    };
    let entry = |title: &str, subtitle: &str, target| Entry {
        group: Group::Link,
        title: title.into(),
        subtitle: subtitle.into(),
        target,
        score: 0.0,
    };
    rows.iter()
        .map(|(t, k)| entry(t, "New row", Target::NewRow(*k, url.to_owned())))
        .chain([
            entry(
                &format!("Open {} in in-app browser", link.text),
                "",
                Target::Web(url.to_owned()),
            ),
            entry(
                "Pin it",
                "Sidebar",
                Target::Pin(url.to_owned(), item.map(str::to_owned)),
            ),
        ])
        .collect()
}

/// `ui.pins` as (title, URL) pairs, in sidebar order.
pub fn pins_of(pins: &serde_json::Value) -> Vec<(String, String)> {
    let field = |p: &serde_json::Value, k: &str| {
        p.get(k)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    pins.as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let url = field(p, "url")?;
            Some((
                field(p, "title").unwrap_or_else(|| fallback_title(&url)),
                url,
            ))
        })
        .collect()
}

/// `entries` with the pinned pages whose title or URL matches the query, under Pinned pages.
pub fn with_pins(mut entries: Vec<Entry>, q: &Query, pins: &[(String, String)]) -> Vec<Entry> {
    if q.scope != Scope::All || q.text.trim().is_empty() {
        return entries;
    }
    let mut found: Vec<Entry> = pins
        .iter()
        .filter_map(|(title, url)| {
            let score = [fuzzy(title, &q.text), fuzzy(url, &q.text)]
                .into_iter()
                .flatten()
                .reduce(f32::max)?;
            Some(Entry {
                group: Group::Pinned,
                title: title.clone(),
                subtitle: url.clone(),
                target: Target::Web(url.clone()),
                score,
            })
        })
        .collect();
    found.sort_by(|a, b| b.score.total_cmp(&a.score));
    found.truncate(PER_GROUP);
    entries.extend(found);
    // Stable: each group keeps its own order.
    entries.sort_by_key(|e| e.group);
    entries
}

/// A pin's title when the page gives none: its host, without `www.`.
pub fn fallback_title(url: &str) -> String {
    let host = crate::webview::host_of(url).unwrap_or_else(|| url.to_owned());
    host.strip_prefix("www.").unwrap_or(&host).to_owned()
}

/// `pins` with a new pin for `url` at the end, or `None` if it is pinned already.
pub fn with_pin(pins: &serde_json::Value, url: &str, title: &str) -> Option<serde_json::Value> {
    let mut list = pins.as_array().cloned().unwrap_or_default();
    if list
        .iter()
        .any(|p| p.get("url").and_then(serde_json::Value::as_str) == Some(url))
    {
        return None;
    }
    list.push(serde_json::json!({ "title": title, "url": url }));
    Some(serde_json::Value::Array(list))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub group: Group,
    pub title: String,
    pub subtitle: String,
    pub target: Target,
    pub score: f32,
}

/// How well `label` matches `text`; `None` if some word of `text` is missing.
pub fn fuzzy(label: &str, text: &str) -> Option<f32> {
    let label = label.to_lowercase();
    let mut total = 0.0;
    let mut words = 0;
    for word in text.to_lowercase().split_whitespace() {
        words += 1;
        total += if label == word {
            3.0
        } else if label.starts_with(word) {
            2.0
        } else if label
            .split(|c: char| !c.is_alphanumeric())
            .any(|w| w.starts_with(word))
        {
            1.5
        } else if label.contains(word) {
            1.0
        } else if is_subsequence(word, &label) {
            0.4
        } else {
            return None;
        };
    }
    Some(if words == 0 {
        1.0
    } else {
        total / words as f32
    })
}

fn is_subsequence(needle: &str, hay: &str) -> bool {
    let mut hay = hay.chars();
    needle.chars().all(|c| hay.any(|h| h == c))
}

/// Results shown per group.
pub const PER_GROUP: usize = 8;

/// Merges engine hits with local agents and commands, boosts things opened lately, and orders
/// the result by group then score.
pub fn rank(
    q: &Query,
    hits: &[SearchHit],
    agents: &[Agent],
    commands: &[PaletteCommand],
    recent: &[RecentItem],
) -> Vec<Entry> {
    let boost = |target: &EntityRef| {
        recent
            .iter()
            .position(|r| &r.target == target)
            .map_or(0.0, |i| 1.0 - i as f32 / (recent.len() as f32 + 1.0))
    };
    let mut out: Vec<Entry> = Vec::new();
    let link = if q.scope == Scope::All {
        link_of(&q.text)
    } else {
        None
    };
    let is_item = |h: &&SearchHit| matches!(h.target, EntityRef::Pr(_) | EntityRef::WorkItem(_));
    if let Some(link) = &link {
        // The item itself, opened inside pabrica, heads the group.
        out.extend(hits.iter().filter(is_item).take(1).map(|h| Entry {
            group: Group::Link,
            title: format!("Open {} in pabrica", h.title),
            subtitle: kind_label(&h.target).into(),
            target: Target::Go(Route::Entity(h.target.clone())),
            score: 1.0,
        }));
        let item = hits.iter().find(is_item).map(|h| h.title.as_str());
        out.extend(link_entries(link, item));
        // A plain link shows its one choice and nothing else.
        if link.kind == LinkKind::Other {
            return out;
        }
    }
    if q.scope == Scope::All && q.text.is_empty() {
        out.extend(recent.iter().map(|r| Entry {
            group: Group::Recent,
            title: r.title.clone(),
            subtitle: kind_label(&r.target).into(),
            target: Target::Go(Route::Entity(r.target.clone())),
            score: if r.pinned { 2.0 } else { 1.0 },
        }));
    }
    out.extend(
        hits.iter()
            .filter(|h| q.wants(Group::of(h.kind)))
            .filter(|h| link.is_none() || !is_item(h))
            .map(|h| Entry {
                group: Group::of(h.kind),
                title: h.title.clone(),
                subtitle: match &h.target {
                    // PR numbers repeat across repos, so each one names its own.
                    EntityRef::Pr(p) => format!("{}#{}", p.repo, p.number),
                    t if h.snippet.is_empty() => kind_label(t).into(),
                    _ => h.snippet.clone(),
                },
                target: Target::Go(Route::Entity(h.target.clone())),
                score: h.score + boost(&h.target),
            }),
    );
    if q.wants(Group::Agents) && (q.scope == Scope::Agents || !q.text.is_empty()) {
        out.extend(agents.iter().filter_map(|a| {
            Some(Entry {
                group: Group::Agents,
                title: a.name.clone(),
                subtitle: Skill::list_text(&a.skill_set()),
                target: Target::Go(Route::Settings(Some("agents".into()))),
                score: fuzzy(&a.name, &q.text)?,
            })
        }));
    }
    if q.wants(Group::Commands) {
        out.extend(commands.iter().enumerate().filter_map(|(i, c)| {
            Some(Entry {
                group: Group::Commands,
                title: c.label.clone(),
                subtitle: c.keys.as_deref().map(display_keys).unwrap_or_default(),
                target: Target::Command(i),
                score: fuzzy(&c.label, &q.text)?,
            })
        }));
    }
    // Stable sort: equal scores keep engine and table order.
    out.sort_by(|a, b| a.group.cmp(&b.group).then(b.score.total_cmp(&a.score)));
    let mut kept: Vec<Entry> = Vec::with_capacity(out.len());
    for e in out {
        let in_group = kept.iter().filter(|k| k.group == e.group).count();
        let limit = if e.group == Group::Link
            || (e.group == Group::Commands && q.scope == Scope::Commands)
        {
            usize::MAX
        } else {
            PER_GROUP
        };
        if in_group < limit {
            kept.push(e);
        }
    }
    kept
}

/// The entry a confirmed palette row points at: sections are groups in display order.
pub fn entry_at(entries: &[Entry], path: IndexPath) -> Option<&Entry> {
    let mut groups: Vec<Group> = entries.iter().map(|e| e.group).collect();
    groups.dedup();
    let group = *groups.get(path.section)?;
    entries.iter().filter(|e| e.group == group).nth(path.row)
}

pub fn kind_label(target: &EntityRef) -> &'static str {
    match target {
        EntityRef::Row(_) => "Row",
        EntityRef::Task(_) => "Task",
        EntityRef::Todo(_) => "Todo",
        EntityRef::Pr(_) => "Pull request",
        EntityRef::WorkItem(_) => "Work item",
        EntityRef::Url(_) => "Link",
    }
}

pub enum PaletteEvent {
    Go(Route),
    NewRow(RowKind, String),
    Web(String),
    Run(Run),
    Dismissed,
}

pub struct Palette {
    engine: EngineHandle,
    pub(crate) state: Entity<CommandState>,
    query: Query,
    hits: Vec<SearchHit>,
    agents: Vec<Agent>,
    commands: Vec<PaletteCommand>,
    keys: Vec<KeyLine>,
    recent: Vec<RecentItem>,
    /// The sidebar's pinned pages: title and URL.
    pins: Vec<(String, String)>,
    entries: Vec<Entry>,
    _search: Option<Task<()>>,
    /// Focused in "normal mode": out of the text box, so j and k move the selection.
    focus: gpui::FocusHandle,
}

impl EventEmitter<PaletteEvent> for Palette {}

impl Palette {
    pub fn new(engine: EngineHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        bind(cx);
        let state = cx.new(|cx| CommandState::new(window, cx));
        let mut p = Self {
            engine,
            state,
            query: parse_query(""),
            hits: Vec::new(),
            agents: Vec::new(),
            commands: Vec::new(),
            keys: Vec::new(),
            recent: Vec::new(),
            pins: Vec::new(),
            entries: Vec::new(),
            _search: None,
            focus: cx.focus_handle(),
        };
        p.set_commands(&[], cx);
        p.rerank();
        p
    }

    /// The titles and right-hand texts of the results.
    #[cfg(test)]
    pub(crate) fn results(&self) -> Vec<(String, String)> {
        let all = self.entries.iter();
        all.map(|e| (e.title.clone(), e.subtitle.clone())).collect()
    }

    fn set_commands(&mut self, themes: &[String], cx: &App) {
        self.commands = commands(themes, &ActiveKeys::get(cx));
        self.keys = key_lines(&self.commands, cx);
        // The default style has no leader: a page's command shows the key it has on that page.
        for l in &self.keys {
            if let Some(c) = l.command.and_then(|i| self.commands.get_mut(i))
                && c.keys.is_none()
            {
                c.keys = Some(l.keys.clone());
            }
        }
    }

    /// Types `text` into the search box, as if from the keyboard (demo steps only).
    #[cfg(all(debug_assertions, feature = "demo"))]
    pub fn type_query(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_owned();
        self.state.update(cx, |s, cx| s.set_query(text, window, cx));
    }

    /// Confirms the highlighted row, as Enter does (demo steps only).
    #[cfg(all(debug_assertions, feature = "demo"))]
    pub fn confirm_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = self.state.read(cx).selected_index() {
            self.confirm(path, cx);
        }
    }

    /// Whether the palette, or its text box, has the keys: it is open.
    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    /// Starts at `query`, reloads agents, themes and recent items, and takes focus.
    pub fn open(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = query.to_owned();
        self.state.update(cx, |s, cx| s.set_query(text, window, cx));
        self.set_query(query, cx);
        self.state.update(cx, |s, cx| s.focus(window, cx));
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let agents = engine.call(Command::AgentList).await;
            let themes = engine.call(Command::ThemeList).await;
            let recent = engine.call(Command::HistoryRecent { limit: 15 }).await;
            let config = engine.call(Command::ConfigGet).await;
            let _ = this.update(cx, |p, cx| {
                if let Ok(Reply::Agents(a)) = agents {
                    p.agents = a;
                }
                let names: Vec<String> = match themes {
                    Ok(Reply::Themes(t)) => t
                        .into_iter()
                        .filter(|t| t.error.is_none())
                        .map(|t| t.name)
                        .collect(),
                    // No theme service (e.g. the fake engine): offer the built-ins.
                    _ => vec!["pabrica-dark".into(), "pabrica-light".into()],
                };
                p.set_commands(&names, cx);
                if let Ok(Reply::Config(c)) = &config {
                    p.pins = pins_of(c.pointer("/ui/pins").unwrap_or(&serde_json::Value::Null));
                }
                if let Ok(Reply::Recent(r)) = recent {
                    p.recent = r;
                }
                p.rerank();
                cx.notify();
            });
        })
        .detach();
    }

    fn set_query(&mut self, raw: &str, cx: &mut Context<Self>) {
        self.query = parse_query(raw);
        self.hits.clear();
        self.rerank();
        cx.notify();
        let Some(search) = self.query.search() else {
            self._search = None;
            return;
        };
        let engine = self.engine.clone();
        // Replacing the task drops (cancels) the previous search.
        self._search = Some(cx.spawn(async move |this, cx| {
            let result = engine.call(Command::Search(search)).await;
            let _ = this.update(cx, |p, cx| {
                if let Ok(Reply::SearchHits(h)) = result {
                    p.hits = h;
                    p.rerank();
                    cx.notify();
                }
            });
        }));
    }

    fn rerank(&mut self) {
        if self.query.scope == Scope::Keys {
            self.entries = key_entries(&self.keys, &self.query.text);
            return;
        }
        let entries = rank(
            &self.query,
            &self.hits,
            &self.agents,
            &self.commands,
            &self.recent,
        );
        self.entries = with_pins(entries, &self.query, &self.pins);
    }

    fn confirm(&mut self, path: IndexPath, cx: &mut Context<Self>) {
        let Some(entry) = entry_at(&self.entries, path) else {
            return;
        };
        let event = match &entry.target {
            Target::Go(route) => PaletteEvent::Go(route.clone()),
            Target::Command(i) => match self.commands.get(*i) {
                Some(c) => PaletteEvent::Run(c.run.clone()),
                None => return,
            },
            Target::NewRow(kind, url) => PaletteEvent::NewRow(*kind, url.clone()),
            Target::Web(url) => PaletteEvent::Web(url.clone()),
            Target::Key => PaletteEvent::Dismissed,
            Target::Pin(url, title) => {
                self.pin(url.clone(), title.clone(), cx);
                PaletteEvent::Dismissed
            }
        };
        let what = match &entry.target {
            Target::Go(_) => "go",
            Target::Command(_) => "command",
            Target::NewRow(..) => "new_row",
            Target::Web(_) => "web",
            Target::Key => "key",
            Target::Pin(..) => "pin",
        };
        let payload = serde_json::json!({
            "query": self.query.text, "scope": format!("{:?}", self.query.scope).to_lowercase(),
            "section": path.section, "row": path.row, "picked": what,
        });
        crate::telemetry::ui(cx, "palette.pick", Some(entry.title.to_string()), payload);
        cx.emit(event);
    }
}

impl Render for Palette {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let mut view = CommandView::new(&self.state)
            .filterable(false)
            .bordered(false)
            .large()
            .max_h(gpui::px(420.0))
            .placeholder("Search or paste a link  > commands  ? keys  # ids  @ agents");
        let mut i = 0;
        while i < self.entries.len() {
            let group = self.entries[i].group;
            // A link's choices sit right under the box, with no heading.
            let mut g = CommandGroup::new();
            if group != Group::Link {
                g = g.label(group.label());
            }
            while i < self.entries.len() && self.entries[i].group == group {
                g = g.item(item(&self.entries[i], cx));
                i += 1;
            }
            view = view.group(g);
        }
        let on_query = this.clone();
        let on_confirm = this.clone();
        view = view
            .on_query(move |q, _, cx| {
                let q = q.to_owned();
                let _ = on_query.update(cx, |p, cx| p.set_query(&q, cx));
            })
            .on_confirm(move |path, _, cx| {
                let _ = on_confirm.update(cx, |p, cx| p.confirm(path, cx));
            })
            .on_cancel(move |_, cx| {
                let _ = this.update(cx, |_, cx| cx.emit(PaletteEvent::Dismissed));
            })
            .empty(|_, _, cx| {
                div()
                    .p_4()
                    .text_color(cx.theme().muted_foreground)
                    .child("Nothing matches")
            });
        v_flex()
            .w_full()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|p, _: &Normal, window, cx| window.focus(&p.focus, cx)))
            .on_action(cx.listener(|p, _: &Insert, window, cx| {
                p.state.update(cx, |s, cx| s.focus(window, cx))
            }))
            .on_action(cx.listener(|p, _: &Next, window, cx| p.step(1, window, cx)))
            .on_action(cx.listener(|p, _: &Prev, window, cx| p.step(-1, window, cx)))
            .map(|d| {
                crate::keymap::on_jumps(d, cx, |p, j, window, cx| p.step(j.delta(), window, cx))
            })
            .on_action(cx.listener(|p, _: &Open, _, cx| {
                if let Some(path) = p.state.read(cx).selected_index() {
                    p.confirm(path, cx);
                }
            }))
            .on_action(cx.listener(|_, _: &Close, _, cx| cx.emit(PaletteEvent::Dismissed)))
            .child(view)
    }
}

impl Palette {
    /// Adds `url` to `ui.pins`, as Settings → Pinned pages does, titled from the page if need be.
    fn pin(&self, url: String, title: Option<String>, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |_, _| {
            let title = match title {
                Some(t) => t,
                None => match engine.call(Command::WebTitle { url: url.clone() }).await {
                    Ok(Reply::WebTitle { title: Some(t) }) => t,
                    _ => fallback_title(&url),
                },
            };
            let Ok(Reply::Config(config)) = engine.call(Command::ConfigGet).await else {
                return;
            };
            let pins = config.pointer("/ui/pins").cloned().unwrap_or_default();
            if let Some(pins) = with_pin(&pins, &url, &title) {
                let patch = serde_json::json!({ "ui": { "pins": pins } });
                let _ = engine.call(Command::ConfigPatch { patch }).await;
            }
        })
        .detach();
    }

    /// Normal mode: moves the highlight `delta` entries, as j and k do.
    fn step(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.state.read(cx).selected_index();
        let next = step_path(&self.entries, current, delta);
        self.state
            .update(cx, |s, cx| s.set_selected_index(next, window, cx));
    }
}

fn item(e: &Entry, cx: &App) -> CommandItem {
    let title = e.title.clone();
    let subtitle = e.subtitle.clone();
    let muted = cx.theme().muted_foreground;
    let is_keys = matches!(e.group, Group::Commands | Group::Keys) && !subtitle.is_empty();
    CommandItem::new().label(title.clone()).child(move |_, _| {
        let right = if is_keys {
            Kbd::label(subtitle.clone()).into_any_element()
        } else {
            div()
                .text_xs()
                .text_color(muted)
                .child(subtitle.clone())
                .into_any_element()
        };
        h_flex()
            .w_full()
            .justify_between()
            .gap_3()
            // The list's scrollbar overlays its right edge; keep text clear of it.
            .pr_4()
            .child(div().flex_1().min_w_0().truncate().child(title.clone()))
            .child(div().flex_none().child(right))
    })
}

#[cfg(test)]
mod tests {
    use pabrica_core::{AgentRole, ModelPolicy, RowId, TodoId};

    use super::*;

    fn hit(kind: SearchKind, target: EntityRef, title: &str, score: f32) -> SearchHit {
        SearchHit {
            target,
            kind,
            title: title.into(),
            snippet: String::new(),
            score,
        }
    }

    fn row(id: &str) -> EntityRef {
        EntityRef::Row(RowId::from(id))
    }

    #[test]
    fn prefixes_narrow_the_scope() {
        assert_eq!(parse_query(">theme").scope, Scope::Commands);
        assert_eq!(parse_query("#482").text, "482");
        assert_eq!(parse_query("#482").scope, Scope::Numbers);
        assert_eq!(parse_query("@ dev").scope, Scope::Agents);
        assert_eq!(parse_query("t:kpi").text, "kpi");
        assert_eq!(parse_query("  login ").text, "login");
        assert!(parse_query(">x").search().is_none());
        assert!(parse_query("").search().is_none());
        let s = parse_query("#482").search().unwrap();
        assert_eq!(s.kinds, vec![SearchKind::Pr, SearchKind::WorkItem]);
    }

    #[test]
    fn fuzzy_prefers_prefix_over_substring() {
        let prefix = fuzzy("Go to Board", "go").unwrap();
        let word = fuzzy("Go to Board", "board").unwrap();
        let inner = fuzzy("Go to Board", "oar").unwrap();
        let sub = fuzzy("Go to Board", "gtb").unwrap();
        assert!(prefix > word && word > inner && inner > sub);
        assert!(fuzzy("Go to Board", "todo").is_none());
        assert!(fuzzy("Pause or resume the agent queue", "queue pause").is_some());
    }

    #[test]
    fn groups_come_in_fixed_order_and_recent_boosts() {
        let hits = vec![
            hit(
                SearchKind::Todo,
                EntityRef::Todo(TodoId::from("t1")),
                "login todo",
                1.0,
            ),
            hit(SearchKind::Row, row("r1"), "login page", 1.0),
            hit(SearchKind::Row, row("r2"), "login api", 1.0),
        ];
        let recent = vec![RecentItem {
            target: row("r2"),
            title: "login api".into(),
            state: None,
            last_visited: chrono::Utc::now(),
            pinned: false,
        }];
        let cmds = commands(&[], &ActiveKeys::default());
        let out = rank(&parse_query("login"), &hits, &[], &cmds, &recent);
        let titles: Vec<&str> = out.iter().map(|e| e.title.as_str()).collect();
        assert_eq!(titles, ["login api", "login page", "login todo"]);
        assert_eq!(out[0].group, Group::Board);
    }

    #[test]
    fn pinned_pages_match_by_title_or_url_and_open_in_the_web_view() {
        let pins = pins_of(&serde_json::json!([
            { "title": "Mentoring", "url": "https://wiki.example/mentor" },
            { "url": "https://grafana.example/d/doors" }
        ]));
        assert_eq!(pins[1].0, "grafana.example", "no title: the host");
        let find = |q: &str| with_pins(Vec::new(), &parse_query(q), &pins);
        let by_title = find("mentor");
        assert_eq!(by_title.len(), 1);
        assert_eq!(by_title[0].group, Group::Pinned);
        assert_eq!(
            by_title[0].target,
            Target::Web("https://wiki.example/mentor".into())
        );
        assert_eq!(find("doors")[0].title, "grafana.example", "by URL");
        assert!(
            find("").is_empty(),
            "an empty query shows recent items instead"
        );
        assert!(find(">mentor").is_empty(), "not in the command scope");
    }

    #[test]
    fn command_scope_lists_only_commands() {
        let hits = vec![hit(SearchKind::Row, row("r1"), "theme row", 1.0)];
        let cmds = commands(
            &["pabrica-dark".into(), "pabrica-light".into()],
            &ActiveKeys::default(),
        );
        let out = rank(&parse_query(">theme"), &hits, &[], &cmds, &[]);
        assert!(out.iter().all(|e| e.group == Group::Commands));
        assert!(out[..2].iter().all(|e| e.title.contains("pabrica-")));
        let all = rank(&parse_query(">"), &[], &[], &cmds, &[]);
        assert_eq!(all.len(), cmds.len());
    }

    #[test]
    fn empty_query_shows_recent_then_commands() {
        let recent = vec![RecentItem {
            target: row("r1"),
            title: "fix login".into(),
            state: None,
            last_visited: chrono::Utc::now(),
            pinned: true,
        }];
        let out = rank(
            &parse_query(""),
            &[],
            &[],
            &commands(&[], &ActiveKeys::default()),
            &recent,
        );
        assert_eq!(out[0].group, Group::Recent);
        assert_eq!(out[0].target, Target::Go(Route::Entity(row("r1"))));
        assert!(out[1..].iter().all(|e| e.group == Group::Commands));
    }

    #[test]
    fn agents_match_locally() {
        let agents = vec![Agent {
            id: "a1".into(),
            name: "Developer".into(),
            role: AgentRole::Developer,
            model: ModelPolicy::Dynamic,
            enabled: true,
            skills: Default::default(),
        }];
        let out = rank(
            &parse_query("@dev"),
            &[],
            &agents,
            &commands(&[], &ActiveKeys::default()),
            &[],
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].group, Group::Agents);
        let all = rank(
            &parse_query("@"),
            &[],
            &agents,
            &commands(&[], &ActiveKeys::default()),
            &[],
        );
        assert_eq!(all.len(), 1);
    }

    #[test]
    fn confirmed_path_maps_to_entry() {
        let hits = vec![
            hit(SearchKind::Row, row("r1"), "login page", 1.0),
            hit(
                SearchKind::Todo,
                EntityRef::Todo(TodoId::from("t1")),
                "login todo",
                1.0,
            ),
        ];
        let out = rank(
            &parse_query("login"),
            &hits,
            &[],
            &commands(&[], &ActiveKeys::default()),
            &[],
        );
        let at = |section, row| IndexPath {
            section,
            row,
            column: 0,
        };
        assert_eq!(
            entry_at(&out, at(1, 0)).map(|e| e.title.as_str()),
            Some("login todo")
        );
        assert_eq!(
            entry_at(&out, at(0, 0)).map(|e| e.title.as_str()),
            Some("login page")
        );
        assert!(entry_at(&out, at(0, 1)).is_none());
        assert!(entry_at(&out, at(9, 0)).is_none());
    }

    #[test]
    fn a_pasted_link_offers_new_rows_and_open_choices_first() {
        use pabrica_core::PrRef;
        let pr_url = "https://github.com/o/app/pull/7/files";
        let pr = EntityRef::Pr(PrRef {
            provider: "github:github.com".into(),
            repo: "o/app".into(),
            number: 7,
        });
        let hits = vec![
            hit(SearchKind::Pr, pr.clone(), "Login fix", 1000.0),
            hit(SearchKind::Row, row("r1"), "Review: Login fix", 999.0),
        ];
        let out = rank(
            &parse_query(pr_url),
            &hits,
            &[],
            &commands(&[], &ActiveKeys::default()),
            &[],
        );
        let link: Vec<&str> = out
            .iter()
            .filter(|e| e.group == Group::Link)
            .map(|e| e.title.as_str())
            .collect();
        assert_eq!(
            link,
            [
                "Open Login fix in pabrica",
                "Review this PR",
                "New feature from this PR",
                &format!("Open {pr_url} in in-app browser"),
                "Pin it",
            ]
        );
        assert_eq!(out[0].target, Target::Go(Route::Entity(pr)));
        assert_eq!(
            out[1].target,
            Target::NewRow(RowKind::PrReview, pr_url.into())
        );
        // The row made from it still shows, under Board; the PR is not listed twice.
        assert!(
            out.iter()
                .any(|e| e.group == Group::Board && e.title == "Review: Login fix")
        );
        assert!(!out.iter().any(|e| e.group == Group::PullRequests));

        let wi = "https://dev.azure.com/acme/Proj/_workitems/edit/1234";
        assert_eq!(link_of(wi).map(|l| l.kind), Some(LinkKind::WorkItem));
        let out = rank(&parse_query(wi), &[], &[], &[], &[]);
        assert_eq!(out[0].target, Target::NewRow(RowKind::Feature, wi.into()));
        assert_eq!(out.len(), 5);

        assert_eq!(link_of("see https://x.com"), None);
    }

    #[test]
    fn a_plain_link_offers_only_the_in_app_browser() {
        let any = "https://example.com/docs?a=b";
        let hits = vec![hit(SearchKind::Row, row("r1"), "example", 1.0)];
        let cmds = commands(&[], &ActiveKeys::default());
        let out = rank(&parse_query(any), &hits, &[], &cmds, &[]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].title, format!("Open {any} in in-app browser"));
        assert_eq!(out[0].target, Target::Web(any.into()));
        assert!(parse_query(any).search().is_none());

        let out = rank(&parse_query("www.google.com"), &[], &[], &cmds, &[]);
        assert_eq!(out[0].title, "Open www.google.com in in-app browser");
        assert_eq!(out[0].target, Target::Web("https://www.google.com".into()));
        assert_eq!(
            out[1].target,
            Target::Pin("https://www.google.com".into(), None)
        );
    }

    #[test]
    fn pinning_a_link_takes_the_item_or_page_title() {
        use pabrica_core::PrRef;
        let pr_url = "https://github.com/o/app/pull/7";
        let pr = EntityRef::Pr(PrRef {
            provider: "github:github.com".into(),
            repo: "o/app".into(),
            number: 7,
        });
        let hits = vec![hit(SearchKind::Pr, pr, "Login fix", 1000.0)];
        let out = rank(&parse_query(pr_url), &hits, &[], &[], &[]);
        let pin = out.iter().find(|e| e.title == "Pin it").map(|e| &e.target);
        assert_eq!(
            pin,
            Some(&Target::Pin(pr_url.into(), Some("Login fix".into())))
        );
        assert_eq!(fallback_title("https://www.google.com/a"), "google.com");
    }

    #[test]
    fn a_pin_is_added_once() {
        let pins = serde_json::json!([{ "title": "Loop", "url": "https://loop.example" }]);
        let added = with_pin(&pins, "https://google.com", "Google").unwrap();
        assert_eq!(added.as_array().map(Vec::len), Some(2));
        assert_eq!(added[1]["title"], "Google");
        assert!(with_pin(&pins, "https://loop.example", "Again").is_none());
        let first = with_pin(&serde_json::Value::Null, "https://a.b", "A").unwrap();
        assert_eq!(first[0]["url"], "https://a.b");
    }

    #[test]
    fn loose_links_are_spotted_and_get_a_scheme() {
        let url = |t: &str| link_of(t).map(|l| l.url);
        assert_eq!(url("google.com").as_deref(), Some("https://google.com"));
        assert_eq!(
            url("www.google.com/maps?q=x").as_deref(),
            Some("https://www.google.com/maps?q=x")
        );
        assert_eq!(
            url("localhost:3000").as_deref(),
            Some("http://localhost:3000")
        );
        assert_eq!(
            url("127.0.0.1:8080/a").as_deref(),
            Some("http://127.0.0.1:8080/a")
        );
        assert_eq!(
            url("HTTP://Example.com").as_deref(),
            Some("HTTP://Example.com")
        );
        let pr = link_of("github.com/o/app/pull/7").unwrap();
        assert_eq!(pr.kind, LinkKind::Pr);
        assert_eq!(pr.text, "github.com/o/app/pull/7");
        // The engine searches the full URL, so it finds the PR.
        assert_eq!(
            parse_query("github.com/o/app/pull/7")
                .search()
                .unwrap()
                .text,
            "https://github.com/o/app/pull/7"
        );
        for not in [
            "login",
            "t42",
            "main.rs",
            "docs/api.md",
            "1.5",
            "localhost:abc",
            "me@example.com",
            "ftp://x.com",
            "a..com",
            "-a.com",
            "google.com fix",
        ] {
            assert_eq!(link_of(not), None, "{not}");
        }
        assert!(parse_query(">google.com").search().is_none());
        assert_eq!(
            parse_query("#google.com").search().unwrap().text,
            "google.com"
        );
    }

    #[test]
    fn groups_are_capped() {
        let hits: Vec<SearchHit> = (0..20)
            .map(|i| hit(SearchKind::Row, row(&format!("r{i}")), "x", 1.0))
            .collect();
        let out = rank(&parse_query("x"), &hits, &[], &[], &[]);
        assert_eq!(out.len(), PER_GROUP);
    }

    #[test]
    fn a_pr_hit_names_its_repo_and_opens_the_pr() {
        let pr = |repo: &str| {
            EntityRef::Pr(pabrica_core::PrRef {
                provider: "github:github.com".into(),
                repo: repo.into(),
                number: 123,
            })
        };
        let hits = ["o/app", "o/web"].map(|r| hit(SearchKind::Pr, pr(r), "Login fix", 900.0));
        for text in ["123", "#123"] {
            let out = rank(&parse_query(text), &hits, &[], &[], &[]);
            let subs: Vec<_> = out.iter().map(|e| e.subtitle.as_str()).collect();
            assert_eq!(subs, ["o/app#123", "o/web#123"]);
            assert_eq!(out[1].target, Target::Go(Route::Entity(pr("o/web"))));
        }
    }

    #[test]
    fn a_short_ref_hit_comes_first() {
        use pabrica_core::{ShortRef, TaskId};
        let task = EntityRef::Task(TaskId::from("task_42"));
        let hits = vec![
            hit(SearchKind::Row, row("r1"), "T42 notes", 1.0),
            hit(SearchKind::Task, task.clone(), "T42 Fix login", 1000.0),
        ];
        let q = parse_query("t42");
        assert_eq!(q.scope, Scope::All);
        assert_eq!(ShortRef::parse(&q.text), Some(ShortRef::Task(42)));
        let out = rank(&q, &hits, &[], &[], &[]);
        assert_eq!(out[0].title, "T42 Fix login");
    }
}
