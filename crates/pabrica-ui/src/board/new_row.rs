//! The new-row dialog: kind, title, details, repo, PR or work item link, where it starts, YOLO, hold.

use crate::form_frame::form_frame;
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, ParentElement, Render, Styled, Subscription, Task, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::switch::Switch;
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use pabrica_core::{
    Command, EngineHandle, EntityRef, NewRow, PipelineTemplates, Reply, RepoId, RowId, RowKind,
    SearchQuery, StartAt, TaskKind,
};

pub enum NewRowEvent {
    Create(Box<NewRow>),
    /// The link already has this row: show it instead, reopening it first when `reopen`.
    ShowExisting {
        row: RowId,
        reopen: bool,
    },
    Cancel,
}

pub struct NewRowForm {
    pub(super) kind: RowKind,
    title: Entity<InputState>,
    body: Entity<TextareaState>,
    link: Entity<InputState>,
    repos: Vec<RepoId>,
    repo: Option<RepoId>,
    start: StartAt,
    yolo: bool,
    hold: bool,
    /// The pipelines in use, for the Start choices.
    pipelines: PipelineTemplates,
    error: Option<String>,
    engine: EngineHandle,
    /// Each repo with its `origin` URL, to match a pasted link to its repo.
    remotes: Vec<(RepoId, Option<String>)>,
    /// The title the link filled in; a title you typed is never replaced.
    auto_title: Option<String>,
    /// Looking up the link's title; a new link drops the old lookup.
    lookup: Option<Task<()>>,
    looking: bool,
    /// A row already made from the link.
    duplicate: Option<Duplicate>,
    /// The link it opened with.
    given: Option<String>,
    /// Has the keys after Esc in a box.
    pub(super) rest: FocusHandle,
    _subs: Vec<Subscription>,
}

impl EventEmitter<NewRowEvent> for NewRowForm {}

impl Focusable for NewRowForm {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.title.focus_handle(cx)
    }
}

/// The built-in pipeline steps a feature or bug row can start at, in order.
pub fn start_steps(kind: RowKind) -> Vec<TaskKind> {
    start_steps_in(kind, &pabrica_core::default_pipelines())
}

/// The steps a feature or bug row can start at in `pipelines`. Other kinds start at the top.
pub fn start_steps_in(kind: RowKind, pipelines: &PipelineTemplates) -> Vec<TaskKind> {
    if !kind.takes_yolo() {
        return Vec::new();
    }
    pipelines
        .0
        .get(&kind)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.kind)
        .collect()
}

/// `owner/name` (or just `name`) of the repo a PR, work item or remote URL points at, lower case.
/// Knows GitHub and GitLab paths, Azure DevOps `_git/<name>`, and `git@host:owner/name.git`.
pub fn repo_key(url: &str) -> Option<String> {
    let url = url.trim().trim_end_matches('/');
    let path = match url.split_once("://") {
        Some((_, rest)) => rest.split_once('/')?.1,
        // scp-like `git@github.com:owner/name.git`
        None => url.split_once(':')?.1,
    };
    let path = path.split(['?', '#']).next()?;
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let clean = |s: &str| s.trim_end_matches(".git").to_lowercase();
    if let Some(i) = parts.iter().position(|p| *p == "_git") {
        return parts.get(i + 1).map(|n| clean(n));
    }
    // GitLab puts `/-/` before merge requests; GitHub has owner/name first.
    let end = parts
        .iter()
        .position(|p| *p == "-")
        .unwrap_or(parts.len().min(2));
    match &parts[..end] {
        [] => None,
        [name] => Some(clean(name)),
        [.., owner, name] => Some(format!("{}/{}", owner.to_lowercase(), clean(name))),
    }
}

/// The repo `link` belongs to: one whose remote names the same repo, else one whose id is the
/// repo's name. `None` when nothing matches or the link names no repo.
pub fn infer_repo(link: &str, repos: &[(RepoId, Option<String>)]) -> Option<RepoId> {
    let want = repo_key(link)?;
    let name = |k: &str| k.rsplit('/').next().unwrap_or(k).to_owned();
    let by_remote = |exact: bool| {
        repos.iter().find(|(_, remote)| {
            remote.as_deref().and_then(repo_key).is_some_and(|have| {
                if exact {
                    have == want
                } else {
                    name(&have) == name(&want)
                }
            })
        })
    };
    by_remote(true)
        .or_else(|| by_remote(false))
        .or_else(|| {
            repos
                .iter()
                .find(|(id, _)| id.0.to_lowercase() == name(&want))
        })
        .map(|(id, _)| id.clone())
}

/// A row already made from the link.
#[derive(Clone, Debug, PartialEq)]
pub struct Duplicate {
    pub row: RowId,
    pub title: String,
    pub closed: bool,
}

/// What a link tells the form: the item's title and any row already made from it.
#[derive(Default)]
struct LinkInfo {
    title: Option<String>,
    duplicate: Option<Duplicate>,
}

/// The search text for a link: a bare id `1234` or `#1234` reads as `AB#1234`.
pub fn link_query(link: &str) -> String {
    match pabrica_core::bare_work_item_id(link) {
        Some(id) => format!("AB#{id}"),
        None => link.trim().to_owned(),
    }
}

/// The first row among `hits` made from the linked item, open rows before closed ones.
pub fn duplicate_in(hits: &[pabrica_core::SearchHit]) -> Option<Duplicate> {
    // The engine lists rows made from the item straight after the item itself.
    let item = hits
        .iter()
        .position(|h| matches!(h.target, EntityRef::Pr(_) | EntityRef::WorkItem(_)))?;
    let after = hits[item + 1..].iter();
    let made = after.take_while(|h| {
        matches!(h.target, EntityRef::Row(_)) && matches!(h.snippet.as_str(), "Row" | "Closed row")
    });
    let rows = made.filter_map(|h| match &h.target {
        EntityRef::Row(id) => Some(Duplicate {
            row: id.clone(),
            title: h.title.clone(),
            closed: h.snippet == "Closed row",
        }),
        _ => None,
    });
    let mut rows: Vec<Duplicate> = rows.collect();
    rows.sort_by_key(|d| d.closed);
    rows.into_iter().next()
}

/// The linked PR's or work item's title and any row made from it, through the engine's accounts.
async fn link_info(engine: &EngineHandle, link: &str) -> LinkInfo {
    let query = SearchQuery {
        text: link_query(link),
        kinds: Vec::new(),
        limit: 20,
    };
    let Ok(Reply::SearchHits(hits)) = engine.call(Command::Search(query)).await else {
        return LinkInfo::default();
    };
    let duplicate = duplicate_in(&hits);
    let item = hits
        .into_iter()
        .map(|h| h.target)
        .find(|t| matches!(t, EntityRef::Pr(_) | EntityRef::WorkItem(_)));
    let cmd = match item {
        Some(EntityRef::Pr(pr)) => Command::PrGet { pr, fresh: false },
        Some(EntityRef::WorkItem(wi)) => Command::WorkItemGet { wi, fresh: false },
        _ => return LinkInfo::default(),
    };
    let title = match engine.call(cmd).await {
        Ok(Reply::Pr(d)) => Some(d.snapshot.title),
        Ok(Reply::WorkItem(d)) => Some(d.snapshot.title),
        _ => None,
    };
    LinkInfo { title, duplicate }
}

/// The `origin` URL in a clone's `.git/config`, if it has one.
pub fn origin_url(repo_dir: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(repo_dir.join(".git").join("config")).ok()?;
    let mut in_origin = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_origin = line == "[remote \"origin\"]";
        } else if in_origin && let Some(v) = line.strip_prefix("url") {
            return Some(v.trim_start().trim_start_matches('=').trim().to_owned());
        }
    }
    None
}

/// What the form's boxes and switches hold.
pub struct Fields<'a> {
    pub kind: RowKind,
    pub title: &'a str,
    pub body: &'a str,
    pub link: &'a str,
    pub repo: Option<RepoId>,
    pub start: StartAt,
    pub yolo: bool,
    pub hold: bool,
}

/// The row the form describes, or what is missing.
pub fn build_row(f: Fields) -> Result<NewRow, &'static str> {
    let Fields {
        kind,
        title,
        body,
        link,
        repo,
        start,
        yolo,
        hold,
    } = f;
    let (mut title, mut link) = (title.trim(), link.trim());
    // The form starts in Link, so words typed there are the title.
    if title.is_empty() && !link.contains("://") && pabrica_core::bare_work_item_id(link).is_none()
    {
        (title, link) = (link, "");
    }
    if title.is_empty() && link.is_empty() {
        return Err("Give it a title, or paste a PR or work item link.");
    }
    let mut row = NewRow::new(kind, if title.is_empty() { link } else { title });
    row.body_md = body.trim().to_owned();
    row.url = (!link.is_empty()).then(|| link.to_owned());
    row.repo = repo;
    row.start = if start_steps(kind).is_empty() {
        StartAt::Auto
    } else {
        start
    };
    row.yolo = yolo && kind.takes_yolo();
    row.hold = hold;
    Ok(row)
}

impl NewRowForm {
    pub fn new(
        kind: RowKind,
        repos: Vec<RepoId>,
        repo: Option<RepoId>,
        remotes: Vec<(RepoId, Option<String>)>,
        engine: EngineHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let title = cx.new(|cx| InputState::new(window, cx).placeholder("What is it?"));
        let body = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder("Details for the agents (optional)")
        });
        let link =
            cx.new(|cx| InputState::new(window, cx).placeholder("PR or work item URL (optional)"));
        crate::unsaved::watch_text(&link, "a new row", cx);
        crate::unsaved::watch_text(&title, "a new row", cx);
        crate::unsaved::watch_text(&body, "a new row", cx);
        let enter = cx.subscribe_in(&title, window, |this, _, ev: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                this.submit(cx);
            }
        });
        let done = cx.subscribe_in(&body, window, |this, _, ev: &InputEvent, _, cx| {
            if let InputEvent::PressEnter {
                secondary: true, ..
            } = ev
            {
                this.submit(cx);
            }
        });
        let linked = cx.subscribe_in(&link, window, |this, _, ev: &InputEvent, window, cx| {
            match ev {
                InputEvent::Change => this.link_changed(window, cx),
                InputEvent::PressEnter {
                    secondary: true, ..
                } => this.submit(cx),
                // Enter in Link moves on to the title.
                InputEvent::PressEnter { .. } => this.title.update(cx, |s, cx| s.focus(window, cx)),
                _ => {}
            }
        });
        Self {
            kind,
            title,
            body,
            link,
            repos,
            repo,
            start: StartAt::Auto,
            yolo: false,
            hold: false,
            pipelines: pabrica_core::default_pipelines(),
            error: None,
            engine,
            remotes,
            auto_title: None,
            lookup: None,
            looking: false,
            duplicate: None,
            given: None,
            rest: cx.focus_handle(),
            _subs: vec![enter, linked, done],
        }
    }

    /// A new link picks its repo at once, and looks up its title to fill in.
    fn link_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let link = self.link.read(cx).value().trim().to_owned();
        if let Some(r) = infer_repo(&link, &self.remotes) {
            self.repo = Some(r);
        }
        self.looking = false;
        self.lookup = None;
        self.duplicate = None;
        if link.starts_with("http") || pabrica_core::bare_work_item_id(&link).is_some() {
            self.looking = true;
            let engine = self.engine.clone();
            self.lookup = Some(cx.spawn_in(window, async move |this, cx| {
                let info = link_info(&engine, &link).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    this.looking = false;
                    this.duplicate = info.duplicate;
                    if let Some(t) = info.title {
                        this.fill_title(t, window, cx);
                    }
                    cx.notify();
                });
            }));
        }
        cx.notify();
    }

    /// Puts `title` in the Title box unless you typed your own there.
    fn fill_title(&mut self, title: String, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.title.read(cx).value().trim().to_owned();
        if !now.is_empty() && self.auto_title.as_deref() != Some(now.as_str()) {
            return;
        }
        self.auto_title = Some(title.clone());
        self.title
            .update(cx, |s, cx| s.set_value(title, window, cx));
    }

    /// "Already on the board" with Open, or Reopen for a closed row.
    fn duplicate_note(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let d = self.duplicate.clone()?;
        let theme = cx.theme();
        let (said, label) = if d.closed {
            ("A closed row already has this link", "Reopen it")
        } else {
            ("A row already has this link", "Open it")
        };
        Some(
            h_flex()
                .gap_2()
                .p_2()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.warning)
                .text_sm()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .child(format!("{said}: {}", d.title)),
                )
                .child(
                    Button::new("nr-duplicate")
                        .label(label)
                        .child(crate::keymap::key_hint("Alt+O"))
                        .primary()
                        .xsmall()
                        .on_click(cx.listener(|this, _, _, cx| this.show_existing(cx))),
                ),
        )
    }

    #[cfg(test)]
    pub(super) fn found(&mut self, row: RowId, cx: &mut Context<Self>) {
        self.duplicate = Some(Duplicate {
            row,
            title: "There already".into(),
            closed: false,
        });
        cx.notify();
    }

    fn show_existing(&mut self, cx: &mut Context<Self>) {
        if let Some(d) = &self.duplicate {
            cx.emit(NewRowEvent::ShowExisting {
                row: d.row.clone(),
                reopen: d.closed,
            })
        }
    }

    fn set_kind(&mut self, k: RowKind, cx: &mut Context<Self>) {
        self.kind = k;
        self.start = StartAt::Auto;
        cx.notify();
    }

    /// The form's own keys, which work while you type. False for any other key.
    fn key(&mut self, k: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        if k.modifiers != gpui::Modifiers::alt() {
            return false;
        }
        if k.key == "o" {
            self.show_existing(cx);
            return true;
        }
        let n = k.key.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
        let kind = n.and_then(|n| RowKind::ALL.into_iter().nth(n));
        if let Some(kind) = kind {
            self.set_kind(kind, cx);
        }
        kind.is_some()
    }

    fn title_help(&self) -> &'static str {
        if self.looking {
            "Looking up the link's title..."
        } else {
            "Filled in from the link; leave it blank to use the PR's or work item's title."
        }
    }

    /// Anything I typed: not the link it opened with, nor a title that was looked up.
    pub fn has_text(&self, cx: &App) -> bool {
        let (link, title) = (self.link.read(cx).value(), self.title.read(cx).value());
        let typed = |now: &str, given: Option<&String>| {
            !now.trim().is_empty() && given.is_none_or(|g| g.as_str() != now)
        };
        typed(&link, self.given.as_ref())
            || typed(&title, self.auto_title.as_ref())
            || !self.body.read(cx).value().trim().is_empty()
    }

    /// More than the link, so opening the row that has the link would lose something.
    pub fn has_details(&self, cx: &App) -> bool {
        let title = self.title.read(cx).value();
        let typed = !title.trim().is_empty() && self.auto_title.as_deref() != Some(&*title);
        typed || !self.body.read(cx).value().trim().is_empty()
    }

    /// Shown again with what I typed before.
    pub fn reopened(&mut self, repos: Vec<RepoId>, remotes: Vec<(RepoId, Option<String>)>) {
        (self.repos, self.remotes) = (repos, remotes);
    }

    /// Call it once the dialog is open: that takes the keys.
    pub fn focus_box(&self, window: &mut Window, cx: &mut Context<Self>) {
        let empty = |i: &Entity<InputState>| i.read(cx).value().is_empty();
        let first = match empty(&self.link) && empty(&self.title) {
            true => &self.link,
            false => &self.title,
        };
        first.clone().update(cx, |s, cx| s.focus(window, cx));
    }

    /// Uses `pipelines` (the config's) for the Start choices.
    pub fn set_pipelines(&mut self, pipelines: PipelineTemplates) {
        self.pipelines = pipelines;
    }

    /// Fills the Link box, as when a link pasted in search starts the row.
    pub fn set_link(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        let url = url.to_owned();
        self.given = Some(url.clone());
        self.link.update(cx, |s, cx| s.set_value(url, window, cx));
    }

    pub(super) fn submit(&mut self, cx: &mut Context<Self>) {
        let built = build_row(Fields {
            kind: self.kind,
            title: &self.title.read(cx).value(),
            body: &self.body.read(cx).value(),
            link: &self.link.read(cx).value(),
            repo: self.repo.clone(),
            start: self.start,
            yolo: self.yolo,
            hold: self.hold,
        });
        match built {
            Ok(row) => cx.emit(NewRowEvent::Create(Box::new(row))),
            Err(e) => {
                self.error = Some(e.into());
                cx.notify();
            }
        }
    }

    fn field(label: &str, help: Option<&str>, control: impl IntoElement, cx: &App) -> gpui::Div {
        let muted = cx.theme().muted_foreground;
        v_flex()
            .gap_1()
            .child(div().text_sm().child(label.to_owned()))
            .child(control)
            .children(help.map(|h| div().text_xs().text_color(muted).child(h.to_owned())))
    }

    fn start_label(start: StartAt) -> String {
        match start {
            StartAt::Auto => "Auto: from the PR".into(),
            StartAt::Step(k) => format!("At {}", k.label()),
        }
    }
}

impl Render for NewRowForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut kinds = h_flex().gap_1().flex_wrap();
        for (i, k) in RowKind::ALL.into_iter().enumerate() {
            let b = Button::new(("nr-kind", i))
                .label(k.label())
                .small()
                .child(crate::keymap::key_hint(&format!("Alt+{}", i + 1)))
                .on_click(cx.listener(move |this, _, _, cx| this.set_kind(k, cx)));
            kinds = kinds.child(if this_kind(self, k) {
                b.primary()
            } else {
                b.ghost()
            });
        }

        let me = cx.entity().downgrade();
        let repo_label = self
            .repo
            .as_ref()
            .map_or("No repo".to_owned(), |r| r.0.clone());
        let picks: Vec<Option<RepoId>> = std::iter::once(None)
            .chain(self.repos.iter().cloned().map(Some))
            .collect();
        let current = self.repo.clone();
        let repo = Button::new("nr-repo")
            .label(repo_label)
            .outline()
            .small()
            .dropdown_menu(move |mut menu, _, _| {
                for r in picks.clone() {
                    let label = r.as_ref().map_or("No repo".to_owned(), |r| r.0.clone());
                    let me = me.clone();
                    let pick = r.clone();
                    menu = menu.item(PopupMenuItem::new(label).checked(current == r).on_click(
                        move |_, _, cx| {
                            let _ = me.update(cx, |this, cx| {
                                this.repo = pick.clone();
                                cx.notify();
                            });
                        },
                    ));
                }
                menu
            });

        let steps = start_steps_in(self.kind, &self.pipelines);
        let mut col = v_flex()
            .gap_3()
            .p_4()
            .w_full()
            .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, window, cx| {
                if crate::kept::sends(ev, window, cx) {
                    cx.stop_propagation();
                    this.submit(cx);
                }
            }))
            .child(crate::kept::form_title("New row", &self.rest, window, cx))
            .child(Self::field("Kind", None, kinds, cx))
            .child(Self::field(
                "Link",
                Some(
                    "Paste a PR or work item link, or AB#1234: the title and repo fill in from it.",
                ),
                Input::new(&self.link),
                cx,
            ))
            .children(self.duplicate_note(cx))
            .child(Self::field(
                "Title",
                Some(self.title_help()),
                Input::new(&self.title),
                cx,
            ))
            .child(Self::field(
                "Details",
                None,
                Textarea::new(&self.body).h(px(110.0)),
                cx,
            ));
        if !self.repos.is_empty() {
            col = col.child(Self::field("Repo", None, repo, cx));
        }
        if !steps.is_empty() {
            let me = cx.entity().downgrade();
            let current = self.start;
            let choices: Vec<StartAt> = std::iter::once(StartAt::Auto)
                .chain(steps.into_iter().map(StartAt::Step))
                .collect();
            let start = Button::new("nr-start")
                .label(Self::start_label(self.start))
                .outline()
                .small()
                .dropdown_menu(move |mut menu, _, _| {
                    for s in choices.clone() {
                        let me = me.clone();
                        menu = menu.item(
                            PopupMenuItem::new(Self::start_label(s))
                                .checked(current == s)
                                .on_click(move |_, _, cx| {
                                    let _ = me.update(cx, |this, cx| {
                                        this.start = s;
                                        cx.notify();
                                    });
                                }),
                        );
                    }
                    menu
                });
            col = col.child(Self::field(
                "Start",
                Some("For work already under way. Auto starts a draft PR at Review and a ready one at Human review. Picking a step marks the steps before it done."),
                start,
                cx,
            ));
        }
        let mut switches = h_flex().gap_6();
        if self.kind.takes_yolo() {
            switches = switches.child(
                Switch::new("nr-yolo")
                    .label("YOLO")
                    .checked(self.yolo)
                    .tooltip("Agents decide for you and list each call on a Signoff at the end")
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        this.yolo = *on;
                        cx.notify();
                    })),
            );
        }
        switches = switches.child(
            Switch::new("nr-hold")
                .label("Hold")
                .checked(self.hold)
                .tooltip("Added, but no agent starts on it until you release it")
                .on_click(cx.listener(|this, on: &bool, _, cx| {
                    this.hold = *on;
                    cx.notify();
                })),
        );
        col = col.child(switches.debug_selector(|| "form-last".into()));
        let buttons = vec![
            Button::new("nr-cancel")
                .label("Cancel")
                .child(crate::keymap::key_hint("Esc"))
                .ghost()
                .on_click(cx.listener(|_, _, _, cx| cx.emit(NewRowEvent::Cancel)))
                .into_any_element(),
            Button::new("nr-create")
                .label("Add row")
                .child(crate::keymap::key_hint("Ctrl+Enter"))
                .primary()
                .on_click(cx.listener(|this, _, _, cx| this.submit(cx)))
                .into_any_element(),
        ];
        let error = self.error.as_deref();
        let form = form_frame(col, error, buttons, window, cx);
        form.on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, _, cx| {
            if this.key(&ev.keystroke, cx) {
                cx.stop_propagation();
            }
        }))
    }
}

fn this_kind(f: &NewRowForm, k: RowKind) -> bool {
    f.kind == k
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_names_its_repo_on_every_host() {
        let k = |u: &str| repo_key(u);
        assert_eq!(
            k("https://github.com/GGLSecDev/cc-workspaces/pull/1074/files").as_deref(),
            Some("gglsecdev/cc-workspaces")
        );
        assert_eq!(
            k("git@github.com:GGLSecDev/CC-Workspaces.git").as_deref(),
            Some("gglsecdev/cc-workspaces")
        );
        assert_eq!(
            k("https://gitlab.x.com/g/sub/proj/-/merge_requests/9").as_deref(),
            Some("sub/proj")
        );
        assert_eq!(
            k("https://tfs.x/Coll/Proj/_git/Command-Centre/pullrequest/5").as_deref(),
            Some("command-centre")
        );
        assert_eq!(k("AB#1234"), None);
    }

    #[test]
    fn a_link_picks_the_repo_whose_remote_matches_else_by_id() {
        let repos = vec![
            (
                RepoId::from("ccws"),
                Some("https://github.com/GGLSecDev/cc-workspaces.git".to_owned()),
            ),
            (RepoId::from("pabrica"), None),
        ];
        let pick = |u: &str| infer_repo(u, &repos).map(|r| r.0);
        assert_eq!(
            pick("https://github.com/GGLSecDev/cc-workspaces/pull/1").as_deref(),
            Some("ccws")
        );
        assert_eq!(
            pick("https://github.com/someone/pabrica/pull/2").as_deref(),
            Some("pabrica")
        );
        assert_eq!(pick("https://github.com/o/other/pull/3"), None);
    }

    #[test]
    fn origin_is_read_from_git_config() {
        let dir = std::env::temp_dir().join(format!("pabrica-origin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir(dir.as_path().join(".git")).unwrap();
        std::fs::write(
            dir.as_path().join(".git/config"),
            "[remote \"upstream\"]\n\turl = https://x/up.git\n[remote \"origin\"]\n\turl = git@github.com:o/r.git\n",
        )
        .unwrap();
        assert_eq!(
            origin_url(dir.as_path()).as_deref(),
            Some("git@github.com:o/r.git")
        );
        assert_eq!(origin_url(&dir.as_path().join("none")), None);
    }

    #[test]
    fn a_row_made_from_the_link_is_a_duplicate_open_ones_first() {
        use pabrica_core::{SearchHit, SearchKind};
        let hit = |target: EntityRef, snippet: &str| SearchHit {
            target,
            kind: SearchKind::Row,
            title: "t".into(),
            snippet: snippet.into(),
            score: 1.0,
        };
        let wi = EntityRef::WorkItem(pabrica_core::WorkItemRef {
            provider: "ado:work".into(),
            project: "P".into(),
            id: 7,
        });
        let hits = vec![
            hit(wi.clone(), ""),
            hit(EntityRef::Row("r_closed".into()), "Closed row"),
            hit(EntityRef::Row("r_open".into()), "Row"),
            hit(EntityRef::Row("r_text".into()), "matched words"),
        ];
        let d = duplicate_in(&hits).unwrap();
        assert_eq!((d.row.0.as_str(), d.closed), ("r_open", false));
        assert!(duplicate_in(&hits[..2]).unwrap().closed);
        assert_eq!(duplicate_in(&[hit(wi, "")]), None);
        assert_eq!(link_query(" 1234 "), "AB#1234");
        assert_eq!(link_query("#12"), "AB#12");
    }

    #[test]
    fn the_form_builds_a_row_and_needs_a_title_or_a_link() {
        let blank = |kind| Fields {
            kind,
            title: "",
            body: "",
            link: "",
            repo: None,
            start: StartAt::Auto,
            yolo: false,
            hold: false,
        };
        let row = build_row(Fields {
            title: " Export ",
            body: "by month",
            repo: Some("app".into()),
            start: StartAt::Step(TaskKind::Develop),
            yolo: true,
            ..blank(RowKind::Feature)
        })
        .unwrap();
        assert_eq!(row.title, "Export");
        assert_eq!(row.body_md, "by month");
        assert_eq!(row.repo, Some("app".into()));
        assert_eq!(row.start, StartAt::Step(TaskKind::Develop));
        assert!(row.yolo);
        let url = "https://github.com/o/app/pull/7";
        let row = build_row(Fields {
            link: url,
            yolo: true,
            hold: true,
            ..blank(RowKind::Personal)
        })
        .unwrap();
        assert_eq!((row.title.as_str(), row.url.as_deref()), (url, Some(url)));
        assert!(!row.yolo, "only feature and bug rows take YOLO");
        assert!(row.hold);
        // Words in Link are the title, and a work item number is a link.
        for (link, title, url) in [
            ("Fix it", "Fix it", None),
            ("AB#12", "AB#12", Some("AB#12")),
        ] {
            let row = build_row(Fields {
                link,
                ..blank(RowKind::Feature)
            })
            .unwrap();
            assert_eq!((row.title.as_str(), row.url.as_deref()), (title, url));
        }
        assert!(
            build_row(Fields {
                title: " ",
                ..blank(RowKind::Feature)
            })
            .is_err()
        );
    }

    #[test]
    fn only_rows_with_a_pipeline_offer_a_start_step() {
        assert_eq!(start_steps(RowKind::Feature)[0], TaskKind::Research);
        assert!(start_steps(RowKind::Bug).contains(&TaskKind::Fix));
        assert!(start_steps(RowKind::Personal).is_empty());
        assert!(start_steps(RowKind::PrReview).is_empty());
    }
}
