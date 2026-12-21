//! Native pull request and work item panes (GPUI has no web view, see D14).

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, Div, Hsla, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use pabrica_core::{
    CheckRollup, Comment, EntityRef, PrDetail, PrRef, PrSnapshot, RemoteState, Timestamp,
    WorkItemLink, WorkItemRef,
};

use super::checks;
use super::views::{chip, markdown_with, muted, section};
use super::{DetailPane, DetailTarget};
use crate::markdown::RemoteImages;

/// A browser URL for a PR when no snapshot carries one. Only github.com has a fixed shape.
pub fn pr_web_url(pr: &PrRef) -> Option<String> {
    let host = pr.provider.0.strip_prefix("github:")?;
    Some(format!("https://{host}/{}/pull/{}", pr.repo, pr.number))
}

pub fn state_label(s: RemoteState) -> &'static str {
    match s {
        RemoteState::Draft => "Draft",
        RemoteState::Open => "Open",
        RemoteState::Approved => "Approved",
        RemoteState::ChangesRequested => "Changes requested",
        RemoteState::Queued => "In merge queue",
        RemoteState::Merged => "Merged",
        RemoteState::Closed => "Closed",
    }
}

pub fn checks_label(c: CheckRollup) -> Option<&'static str> {
    match c {
        CheckRollup::None => None,
        CheckRollup::Pending => Some("checks running"),
        CheckRollup::Success => Some("checks pass"),
        CheckRollup::Failure => Some("checks fail"),
    }
}

fn check_color(c: CheckRollup, cx: &gpui::App) -> Hsla {
    let t = cx.theme();
    match c {
        CheckRollup::Success => t.success,
        CheckRollup::Failure => t.danger,
        CheckRollup::Pending => t.warning,
        CheckRollup::None => t.muted_foreground,
    }
}

pub(super) fn pr_chip(p: &PrSnapshot, cx: &Context<DetailPane>) -> Div {
    let s = p.remote_state();
    let mut text = format!("#{} {}", p.pr.number, state_label(s));
    if let Some(c) = checks_label(p.checks) {
        text.push_str(&format!(" · {c}"));
    }
    chip(text, check_color(p.checks, cx))
}

pub(super) fn pr_body(pane: &DetailPane, cx: &mut Context<DetailPane>) -> AnyElement {
    pr_view(pane, cx).into_any_element()
}

pub(super) fn wi_body(pane: &DetailPane, cx: &mut Context<DetailPane>) -> AnyElement {
    wi_view(pane, cx).into_any_element()
}

/// "Fetched 3 min ago" under the Refresh button for a detail served from cache.
pub(super) fn cache_note(fetched_at: Option<Timestamp>, now: Timestamp) -> String {
    let Some(at) = fetched_at else {
        return "From cache".into();
    };
    match (now - at).num_minutes() {
        m if m < 1 => "Fetched just now".into(),
        m if m < 60 => format!("Fetched {m} min ago"),
        m if m < 48 * 60 => format!("Fetched {} h ago", m / 60),
        m => format!("Fetched {} days ago", m / (24 * 60)),
    }
}

/// `cached` is `Some(fetched_at)` when the detail came from cache.
fn refresh_bar(
    pane: &DetailPane,
    cached: Option<Option<Timestamp>>,
    cx: &mut Context<DetailPane>,
) -> Div {
    let theme = cx.theme().clone();
    let mut bar = h_flex().gap_2().items_center().child(
        Button::new("remote-refresh")
            .label("Refresh")
            .small()
            .ghost()
            .child(crate::keymap::key_hint("R"))
            .on_click(cx.listener(|this, _, _, cx| this.refresh_remote(cx))),
    );
    if let Some(at) = cached {
        bar = bar.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(cache_note(at, chrono::Utc::now())),
        );
    }
    if let Some(n) = &pane.remote_note {
        bar = bar.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!("Could not load the latest detail: {n}")),
        );
    }
    bar
}

/// A button that opens the chat about `target` in the side panel, asking `prompt` when given.
fn ask_button(
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    target: EntityRef,
    prompt: Option<String>,
) -> Button {
    Button::new(id)
        .label(label)
        .small()
        .ghost()
        .on_click(move |_, window, cx| {
            let ask = crate::chat::AskAbout {
                target: target.clone(),
                prompt: prompt.clone(),
            };
            crate::telemetry::action(cx, &ask, "click");
            window.dispatch_action(Box::new(ask), cx);
        })
}

/// Claude's description and work item checks, then the warnings that need no Claude.
fn check_bar(pane: &DetailPane, d: &PrDetail, pr: &EntityRef, cx: &Context<DetailPane>) -> Div {
    let theme = cx.theme();
    let mut buttons = h_flex().gap_1().flex_wrap();
    buttons = match pabrica_core::description_opted_out(&d.body_md) {
        true => buttons.child(muted("The description asks to be left alone.", cx)),
        false => buttons.child(ask_button(
            "pr-check-desc",
            "Check description",
            pr.clone(),
            Some(checks::DESCRIPTION_PROMPT.into()),
        )),
    };
    let linked = pane
        .row
        .as_ref()
        .and_then(|r| r.view.row.work_item.clone())
        .or_else(|| {
            let (provider, project) = pane.ado.clone()?;
            let s = &d.snapshot;
            let id = *checks::ab_ids(&s.title, &s.head_branch, &d.body_md).first()?;
            Some(WorkItemRef {
                provider: provider.into(),
                project,
                id,
            })
        });
    if let Some(wi) = linked {
        buttons = buttons.child(ask_button(
            "pr-check-wi",
            "Check work item",
            pr.clone(),
            Some(checks::work_item_prompt(&wi)),
        ));
    }
    let mut out = v_flex().gap_1().child(buttons);
    for (i, w) in checks::warnings(d, &pane.other_prs).into_iter().enumerate() {
        out = out.child(
            div()
                .id(("pr-warn", i))
                .text_xs()
                .text_color(theme.warning)
                .child(w),
        );
    }
    out
}

pub(super) fn pr_view(pane: &DetailPane, cx: &mut Context<DetailPane>) -> impl IntoElement {
    let theme = cx.theme().clone();
    let cached = pane
        .pr
        .as_ref()
        .filter(|p| p.from_cache)
        .map(|p| p.fetched_at);
    let mut body = v_flex().gap_1().child(refresh_bar(pane, cached, cx));
    let Some(snap) = &pane.pr_snap else {
        return body.child(not_loaded(pane, "Loading the pull request...", cx));
    };
    let pr = EntityRef::Pr(snap.pr.clone());
    body = body.child(h_flex().gap_1().flex_wrap().child(ask_button(
        "pr-ask",
        "Ask Claude",
        pr.clone(),
        None,
    )));
    body = body.child(div().text_lg().child(snap.title.clone())).child(
        h_flex()
            .gap_2()
            .flex_wrap()
            .child(pr_chip(snap, cx))
            .child(chip(
                format!("{:?}", snap.mergeable),
                theme.muted_foreground,
            ))
            .child(chip(
                format!("{} → {}", snap.head_branch, snap.base_branch),
                theme.muted_foreground,
            ))
            .child(chip(
                format!("{} open threads", snap.open_threads),
                theme.muted_foreground,
            )),
    );
    let Some(d) = &pane.pr else {
        return body;
    };
    let images = RemoteImages::new(pane.engine.clone(), d.snapshot.pr.provider.clone());
    body = body.child(check_bar(pane, d, &pr, cx));
    let jumps = open_thread_lines(&d.threads);
    if !jumps.is_empty() {
        let mut list = v_flex().child(muted("Open threads (n next, p previous)", cx));
        for (i, (place, words)) in jumps {
            list = list.child(
                h_flex()
                    .id(("pr-jump", i))
                    .gap_2()
                    .px_1()
                    .rounded_sm()
                    .text_xs()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.list_hover))
                    .on_click(cx.listener(move |p, _, w, cx| p.jump_to_thread(i, w, cx)))
                    .w_full()
                    // A long path gives way first, cut short, so the line stays in the pane.
                    .child(
                        div()
                            .min_w(px(0.0))
                            .max_w(gpui::relative(0.6))
                            .truncate()
                            .text_color(theme.link)
                            .child(place),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(words),
                    ),
            );
        }
        body = body.child(list);
    }
    let mut labels = h_flex().gap_1().flex_wrap().child(
        div()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(format!("by {}", d.author)),
    );
    for l in &d.labels {
        labels = labels.child(chip(l.clone(), theme.info));
    }
    body = body
        .child(labels)
        .child(section("Description", cx))
        .child(markdown_with(
            pane,
            "pr-body",
            &d.body_md,
            Some(&images),
            cx,
        ))
        .child(section("Checks", cx));
    if d.checks.is_empty() {
        body = body.child(muted("No checks.", cx));
    }
    for c in &d.checks {
        let color = check_color(c.state, cx);
        body = body.child(
            h_flex()
                .gap_2()
                .child(div().w_2().h_2().rounded_full().bg(color))
                .child(div().text_sm().child(c.name.clone()))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(c.summary.clone().unwrap_or_default()),
                ),
        );
    }
    body = body.child(section("Review threads", cx));
    if d.threads.is_empty() {
        body = body.child(muted("No review threads.", cx));
    }
    let resolved = d.threads.iter().filter(|t| t.resolved).count();
    let open = d.threads.len() - resolved;
    if !d.threads.is_empty() {
        body = body.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!("{open} open, {resolved} resolved")),
        );
    }
    for (file, members) in thread_groups(&d.threads, pane.show_resolved_threads) {
        body = body.child(
            div()
                .pt_1()
                .text_sm()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(file),
        );
        for i in members {
            body = body.child(review_thread(i, &d.threads[i], pane, &pr, &images, cx));
        }
    }
    if resolved > 0 {
        let label = if pane.show_resolved_threads {
            "Hide resolved threads".to_owned()
        } else {
            format!(
                "Show {resolved} resolved thread{}",
                if resolved == 1 { "" } else { "s" }
            )
        };
        body = body.child(
            h_flex().child(
                Button::new("pr-th-resolved")
                    .ghost()
                    .xsmall()
                    .label(label)
                    .on_click(cx.listener(|p, _, _, cx| {
                        p.show_resolved_threads = !p.show_resolved_threads;
                        cx.notify();
                    })),
            ),
        );
    }
    body = body.child(section("Comments", cx));
    if d.comments.is_empty() {
        body = body.child(muted("No comments.", cx));
    }
    for (i, c) in d.comments.iter().enumerate() {
        body = body.child(comment(c, format!("pr-c-{i}"), pane, &images, cx));
    }
    body
}

/// Review threads grouped by file, files in path order and threads in line order; threads on
/// no file come last under "General". Resolved threads are left out unless `with_resolved`.
pub fn thread_groups(
    threads: &[pabrica_core::ReviewThreadView],
    with_resolved: bool,
) -> Vec<(String, Vec<usize>)> {
    let mut order: Vec<usize> = (0..threads.len())
        .filter(|&i| with_resolved || !threads[i].resolved)
        .collect();
    order.sort_by_key(|&i| {
        (
            threads[i].path.is_none(),
            threads[i].path.clone(),
            threads[i].line,
        )
    });
    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    for i in order {
        let file = threads[i].path.clone().unwrap_or_else(|| "General".into());
        match groups.last_mut() {
            Some((f, members)) if *f == file => members.push(i),
            _ => groups.push((file, vec![i])),
        }
    }
    groups
}

/// Where a thread sits: `path:line`, the path alone, or "General".
fn thread_place(t: &pabrica_core::ReviewThreadView) -> String {
    match (&t.path, t.line) {
        (Some(p), Some(l)) => format!("{p}:{l}"),
        (Some(p), None) => p.clone(),
        _ => "General".into(),
    }
}

/// The jump list: each open thread in drawn order, as (index, place, first words of its first comment).
pub fn open_thread_lines(
    threads: &[pabrica_core::ReviewThreadView],
) -> Vec<(usize, (String, String))> {
    thread_groups(threads, false)
        .into_iter()
        .flat_map(|(_, members)| members)
        .map(|i| {
            let t = &threads[i];
            let words = t.comments.first().map(|c| bot_summary(&c.body_md));
            (i, (thread_place(t), words.unwrap_or_default()))
        })
        .collect()
}

fn review_thread(
    i: usize,
    t: &pabrica_core::ReviewThreadView,
    pane: &DetailPane,
    pr: &EntityRef,
    images: &RemoteImages,
    cx: &Context<DetailPane>,
) -> AnyElement {
    let theme = cx.theme();
    let place = thread_place(t);
    let line = t
        .line
        .map_or_else(|| "File".to_owned(), |l| format!("Line {l}"));
    let mut thread = v_flex()
            .p_2()
            .gap_1()
            .rounded_md()
            .border_1()
            .border_color(if t.resolved {
                theme.border
            } else {
                theme.warning
            })
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "{line}{}",
                                if t.resolved { " · resolved" } else { "" }
                            )),
                    )
                    .children((!t.resolved).then(|| {
                        let prompt = format!(
                            "Draft a reply to the review thread {} ({place}). Read the thread and the code it points at first.",
                            t.id
                        );
                        ask_button(("pr-th-ask", i), "Draft reply", pr.clone(), Some(prompt))
                            .xsmall()
                    })),
            );
    for (j, c) in t.comments.iter().enumerate() {
        thread = thread.child(comment(c, format!("pr-th-{i}-{j}"), pane, images, cx));
    }
    // An open thread marks its place, as section headings do, for n, p and the jump list.
    if !t.resolved {
        let view = cx.entity().downgrade();
        let mark = gpui::canvas(
            move |b, _, cx| {
                let _ = view.update(cx, |p, _| p.thread_marks.push((i, b.top())));
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        thread = thread.relative().child(mark);
    }
    thread.into_any_element()
}

fn comment(
    c: &Comment,
    id: String,
    pane: &DetailPane,
    images: &RemoteImages,
    cx: &Context<DetailPane>,
) -> AnyElement {
    let theme = cx.theme();
    let card = v_flex()
        .id(gpui::SharedString::from(format!("{id}-card")))
        .gap_1()
        .p_2()
        .border_1()
        .border_color(theme.border)
        .rounded(theme.radius);
    let head = h_flex()
        .gap_2()
        .text_xs()
        .child(
            div()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(c.author.clone()),
        )
        .when(c.is_bot, |h| h.child(chip("bot", theme.muted_foreground)))
        .child(
            div()
                .text_color(theme.muted_foreground)
                .child(c.created_at.format("%Y-%m-%d %H:%M").to_string()),
        );
    // Bots (coverage tables, plugin notes) fold to one line so people's comments stand out.
    if c.is_bot && !pane.open_bot_comments.contains(&c.id) {
        let cid = c.id.clone();
        return card
            .cursor_pointer()
            .hover(|s| s.bg(theme.list_hover))
            .tooltip(|window, cx| {
                gpui_component::tooltip::Tooltip::new("Show the whole comment").build(window, cx)
            })
            .on_click(cx.listener(move |p, _, _, cx| {
                p.open_bot_comments.insert(cid.clone());
                cx.notify();
            }))
            .child(
                head.child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_color(theme.muted_foreground)
                        .child(bot_summary(&c.body_md)),
                ),
            )
            .into_any_element();
    }
    card.child(head)
        .child(markdown_with(
            pane,
            id,
            &emojify(&c.body_md),
            Some(images),
            cx,
        ))
        .into_any_element()
}

/// The colour TFS gives a work item type, as `0xRRGGBB`; grey for a type it has no colour for.
pub fn type_color(kind: &str) -> u32 {
    let k = kind.to_ascii_lowercase();
    match k.as_str() {
        "bug" => 0xCC293D,
        "task" => 0xF2CB1D,
        "user story" | "product backlog item" | "requirement" => 0x009CCC,
        "epic" => 0xFF7B00,
        "issue" | "impediment" => 0xB4009E,
        "test case" | "test plan" | "test suite" => 0x004B50,
        _ if k.starts_with("feature") => 0x773B93,
        _ => 0x6B7280,
    }
}

/// Which box of the TFS form a link sits in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkGroup {
    /// Pull requests, branches, commits and builds.
    Development,
    /// Other work items: parent, child, related, successor...
    Related,
    /// Hyperlinks and anything else.
    Other,
}

pub fn link_group(l: &WorkItemLink) -> LinkGroup {
    const DEV: &[&str] = &["pull request", "branch", "commit", "build"];
    let name = l.name.to_ascii_lowercase();
    match &l.target {
        Some(EntityRef::Pr(_)) => LinkGroup::Development,
        Some(EntityRef::WorkItem(_)) => LinkGroup::Related,
        _ if DEV.iter().any(|d| name.contains(d)) => LinkGroup::Development,
        _ => LinkGroup::Other,
    }
}

/// `Label value` in the header line, label muted.
fn meta_field(label: &'static str, value: String, cx: &Context<DetailPane>) -> Div {
    h_flex()
        .gap_1()
        .min_w_0()
        .text_xs()
        .child(div().text_color(cx.theme().muted_foreground).child(label))
        .child(div().truncate().child(value))
}

/// The work item laid out like the TFS form: header, main and side columns, then Discussion.
pub(super) fn wi_view(pane: &DetailPane, cx: &mut Context<DetailPane>) -> impl IntoElement {
    let theme = cx.theme().clone();
    let cached = pane
        .wi
        .as_ref()
        .filter(|w| w.from_cache)
        .map(|w| w.fetched_at);
    let mut body = v_flex().gap_1().child(refresh_bar(pane, cached, cx));
    let Some(snap) = &pane.wi_snap else {
        return body.child(not_loaded(pane, "Loading the work item...", cx));
    };
    body = body.child(h_flex().gap_1().child(ask_button(
        "wi-ask",
        "Ask Claude",
        EntityRef::WorkItem(snap.wi.clone()),
        None,
    )));
    let d = pane.wi.as_ref();
    let color: Hsla = gpui::rgb(type_color(&snap.kind)).into();
    let mut meta = h_flex()
        .gap_x_3()
        .gap_y_1()
        .flex_wrap()
        .child(chip(snap.state.clone(), theme.info));
    for (label, value) in [
        ("Assigned to", snap.assigned_to.as_ref()),
        ("Reason", d.and_then(|d| d.reason.as_ref())),
        ("Area", d.and_then(|d| d.area.as_ref())),
        ("Iteration", snap.iteration.as_ref()),
    ] {
        if let Some(v) = value {
            meta = meta.child(meta_field(label, v.clone(), cx));
        }
    }
    body = body.child(
        v_flex()
            .gap_1()
            .pl_2()
            .border_l_4()
            .border_color(color)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().w_2p5().h_2p5().rounded_sm().bg(color))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!("{} {}", snap.kind.to_uppercase(), snap.wi.id)),
                    ),
            )
            .child(div().text_lg().child(snap.title.clone()))
            .child(meta),
    );
    let Some(d) = d else {
        return body;
    };
    let images = RemoteImages::new(pane.engine.clone(), d.snapshot.wi.provider.clone());

    let mut main = v_flex().flex_grow(2.).flex_basis(px(300.)).min_w_0();
    let texts: [(&'static str, &'static str, &str); 4] = [
        ("Description", "wi-desc", &d.description_md),
        ("Repro Steps", "wi-repro", &d.repro_md),
        ("System Info", "wi-sysinfo", &d.system_info_md),
        ("Acceptance Criteria", "wi-ac", &d.acceptance_md),
    ];
    let mut any_text = false;
    for (title, id, text) in texts {
        if !text.trim().is_empty() {
            any_text = true;
            main = main.child(section(title, cx)).child(markdown_with(
                pane,
                id,
                text,
                Some(&images),
                cx,
            ));
        }
    }
    if !any_text {
        main = main
            .child(section("Description", cx))
            .child(muted("Nothing written yet.", cx));
    }

    let mut side = v_flex().flex_grow(1.).flex_basis(px(200.)).min_w_0();
    if !d.details.is_empty() {
        side = side.child(section("Details", cx));
        for f in &d.details {
            side = side.child(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .child(
                        div()
                            .w(px(110.))
                            .flex_shrink_0()
                            .text_color(theme.muted_foreground)
                            .child(f.label.clone()),
                    )
                    .child(div().min_w_0().child(f.value.clone())),
            );
        }
    }
    for (group, title) in [
        (LinkGroup::Development, "Development"),
        (LinkGroup::Related, "Related Work"),
        (LinkGroup::Other, "Links"),
    ] {
        let links: Vec<(usize, &WorkItemLink)> = d
            .links
            .iter()
            .enumerate()
            .filter(|(_, l)| link_group(l) == group)
            .collect();
        if links.is_empty() {
            continue;
        }
        side = side.child(section(title, cx));
        for (i, l) in links {
            side = side.child(link_line(i, l, cx));
        }
    }

    body = body.child(
        h_flex()
            .flex_wrap()
            .items_start()
            .gap_x_4()
            .child(main)
            .child(side),
    );
    body = body.child(section("Discussion", cx));
    if d.comments.is_empty() {
        body = body.child(muted("No comments.", cx));
    }
    for (i, c) in d.comments.iter().enumerate() {
        body = body.child(comment(c, format!("wi-c-{i}"), pane, &images, cx));
    }
    body
}

/// Where a work item link goes: a PR or work item opens in this pane, anything else in the browser.
pub fn link_target(l: &WorkItemLink) -> Option<DetailTarget> {
    match &l.target {
        Some(EntityRef::Pr(pr)) => Some(DetailTarget::Pr(pr.clone())),
        Some(EntityRef::WorkItem(wi)) => Some(DetailTarget::WorkItem(wi.clone())),
        _ => None,
    }
}

fn link_line(i: usize, l: &WorkItemLink, cx: &mut Context<DetailPane>) -> impl IntoElement {
    let theme = cx.theme().clone();
    let target = link_target(l);
    let url = l.url.clone();
    let menu_url = url.clone();
    let shown = match &target {
        Some(DetailTarget::Pr(pr)) => format!("{}#{}", pr.repo, pr.number),
        Some(DetailTarget::WorkItem(wi)) => format!("AB#{}", wi.id),
        _ => l.url.clone(),
    };
    let line = h_flex()
        .id(("wi-link", i))
        .gap_2()
        .p_1()
        .rounded_sm()
        .cursor_pointer()
        .hover(|s| s.bg(theme.secondary))
        .child(chip(l.name.clone(), theme.muted_foreground))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
                .text_color(theme.link)
                .child(shown),
        )
        .on_click(cx.listener(move |this, ev, _, cx| match &target {
            Some(t) => this.open(t.clone(), cx),
            None => crate::webview::open_click(&url, ev, cx),
        }));
    crate::webview::with_link_menu(line, menu_url)
}

/// The line in place of a PR or work item that has not loaded: `loading`, or why it never will.
fn not_loaded(pane: &DetailPane, loading: &'static str, cx: &Context<DetailPane>) -> Div {
    match pane.remote_note {
        Some(_) => muted(
            "Could not load it, and nothing is cached. Check Settings → Integrations, then Refresh.",
            cx,
        ),
        None => muted(loading, cx),
    }
}

/// GitHub's common emoji shortcodes, for the ones bots and people write most.
const EMOJI: &[(&str, &str)] = &[
    ("+1", "👍"),
    ("-1", "👎"),
    ("bug", "🐛"),
    ("bulb", "💡"),
    ("computer", "💻"),
    ("construction", "🚧"),
    ("eyes", "👀"),
    ("fire", "🔥"),
    ("heart", "❤️"),
    ("heavy_check_mark", "✔️"),
    ("information_source", "ℹ️"),
    ("lock", "🔒"),
    ("memo", "📝"),
    ("no_entry", "⛔"),
    ("question", "❓"),
    ("red_circle", "🔴"),
    ("robot", "🤖"),
    ("rocket", "🚀"),
    ("smile", "😄"),
    ("sparkles", "✨"),
    ("star", "⭐"),
    ("tada", "🎉"),
    ("thumbsdown", "👎"),
    ("thumbsup", "👍"),
    ("warning", "⚠️"),
    ("white_check_mark", "✅"),
    ("x", "❌"),
    ("yellow_circle", "🟡"),
    ("green_circle", "🟢"),
];

/// `:name:` shortcodes from [`EMOJI`] turned into emoji; unknown ones stay as written.
pub fn emojify(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(':') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let name_len = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '-')))
            .unwrap_or(after.len());
        let hit = after[name_len..]
            .starts_with(':')
            .then(|| EMOJI.iter().find(|(n, _)| *n == &after[..name_len]))
            .flatten();
        match hit {
            Some((_, e)) => {
                out.push_str(e);
                rest = &after[name_len + 1..];
            }
            None => {
                out.push(':');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// A bot comment's folded line: its first line of plain words, cut to 100 characters.
pub fn bot_summary(body: &str) -> String {
    let line = body
        .lines()
        .map(|l| l.trim_start_matches(['#', '>', '|', '*', '-', ' ']).trim())
        .find(|l| !l.is_empty() && !l.starts_with('<') && !l.starts_with("!["))
        .unwrap_or("");
    let line = emojify(line);
    match line.char_indices().nth(100) {
        Some((i, _)) => format!("{}…", &line[..i]),
        None => line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pabrica_core::fixtures::sample;

    #[test]
    fn threads_group_by_file_in_line_order_and_resolved_ones_fold() {
        let t = |path: Option<&str>, line: Option<u32>, resolved: bool| {
            pabrica_core::ReviewThreadView {
                id: String::new(),
                path: path.map(str::to_owned),
                line,
                resolved,
                comments: vec![],
            }
        };
        let threads = [
            t(Some("src/b.rs"), Some(9), false),
            t(None, None, false),
            t(Some("src/a.rs"), Some(30), false),
            t(Some("src/b.rs"), Some(2), true),
            t(Some("src/a.rs"), Some(4), false),
        ];
        assert_eq!(
            thread_groups(&threads, false),
            vec![
                ("src/a.rs".to_owned(), vec![4, 2]),
                ("src/b.rs".to_owned(), vec![0]),
                ("General".to_owned(), vec![1]),
            ]
        );
        assert_eq!(
            thread_groups(&threads, true)[1],
            ("src/b.rs".to_owned(), vec![3, 0])
        );
    }

    #[test]
    fn the_jump_list_has_each_open_thread_in_drawn_order_with_its_first_words() {
        let at = chrono::Utc::now();
        let t = |path: Option<&str>, line: Option<u32>, resolved: bool, body: &str| {
            pabrica_core::ReviewThreadView {
                id: String::new(),
                path: path.map(str::to_owned),
                line,
                resolved,
                comments: vec![Comment {
                    id: String::new(),
                    author: "sam".into(),
                    is_bot: false,
                    body_md: body.into(),
                    created_at: at,
                    url: None,
                }],
            }
        };
        let threads = [
            t(
                Some("src/b.rs"),
                Some(9),
                false,
                "Why **clone** here?\nMore.",
            ),
            t(Some("src/a.rs"), Some(4), true, "Done"),
            t(None, None, false, ":bug: general note"),
            t(Some("src/a.rs"), None, false, "Rename this file"),
        ];
        let line = |p: &str, w: &str| (p.to_owned(), w.to_owned());
        assert_eq!(
            open_thread_lines(&threads),
            vec![
                (3, line("src/a.rs", "Rename this file")),
                (0, line("src/b.rs:9", "Why **clone** here?")),
                (2, line("General", "🐛 general note")),
            ]
        );
    }

    #[test]
    fn shortcodes_become_emoji_and_other_colons_stay() {
        assert_eq!(emojify(":white_check_mark: passed :x: 1"), "✅ passed ❌ 1");
        assert_eq!(
            emojify("at 10:30, :unknown_one: and a:b"),
            "at 10:30, :unknown_one: and a:b"
        );
        assert_eq!(emojify("::+1::"), ":👍:");
    }

    #[test]
    fn a_bot_comment_folds_to_its_first_words() {
        let body = "<img src=x>\n\n## :warning: Quality Gate failed\n| a | b |";
        assert_eq!(bot_summary(body), "⚠️ Quality Gate failed");
        assert_eq!(bot_summary(&"word ".repeat(40)).chars().count(), 101);
    }

    #[test]
    fn cache_note_says_how_old_the_copy_is() {
        let now = chrono::Utc::now();
        let ago = |m| Some(now - chrono::Duration::minutes(m));
        assert_eq!(cache_note(None, now), "From cache");
        assert_eq!(cache_note(ago(0), now), "Fetched just now");
        assert_eq!(cache_note(ago(5), now), "Fetched 5 min ago");
        assert_eq!(cache_note(ago(180), now), "Fetched 3 h ago");
        assert_eq!(cache_note(ago(3 * 24 * 60), now), "Fetched 3 days ago");
    }

    #[test]
    fn pr_and_work_item_links_open_in_the_pane() {
        let link = |target| WorkItemLink {
            name: "Hyperlink".into(),
            url: "https://x".into(),
            target,
        };
        let pr = sample::pr(42);
        assert_eq!(
            link_target(&link(Some(EntityRef::Pr(pr.clone())))),
            Some(DetailTarget::Pr(pr))
        );
        let wi = sample::work_item(7);
        assert_eq!(
            link_target(&link(Some(EntityRef::WorkItem(wi.clone())))),
            Some(DetailTarget::WorkItem(wi))
        );
        assert_eq!(link_target(&link(None)), None);
    }

    #[test]
    fn links_sort_into_the_tfs_form_boxes() {
        let link = |name: &str, target| WorkItemLink {
            name: name.into(),
            url: "vstfs:///Git/Ref/x".into(),
            target,
        };
        let pr = Some(EntityRef::Pr(sample::pr(42)));
        let wi = Some(EntityRef::WorkItem(sample::work_item(7)));
        assert_eq!(
            link_group(&link("GitHub Pull Request", pr)),
            LinkGroup::Development
        );
        assert_eq!(link_group(&link("Branch", None)), LinkGroup::Development);
        assert_eq!(
            link_group(&link("Fixed in Commit", None)),
            LinkGroup::Development
        );
        assert_eq!(link_group(&link("Parent", wi)), LinkGroup::Related);
        assert_eq!(link_group(&link("Hyperlink", None)), LinkGroup::Other);
    }

    #[test]
    fn work_item_types_get_their_tfs_colour() {
        assert_eq!(type_color("Bug"), 0xCC293D);
        assert_eq!(type_color("task"), 0xF2CB1D);
        assert_eq!(type_color("User Story"), 0x009CCC);
        assert_eq!(type_color("Feature Backlog Item"), 0x773B93);
        assert_eq!(type_color("Spike"), 0x6B7280);
    }

    #[test]
    fn github_prs_get_a_browser_url() {
        assert_eq!(
            pr_web_url(&sample::pr(42)).as_deref(),
            Some("https://github.com/example/doors/pull/42")
        );
        let mut gl = sample::pr(1);
        gl.provider = "gitlab:gitlab.com".into();
        assert_eq!(pr_web_url(&gl), None);
    }
}
