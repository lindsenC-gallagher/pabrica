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
    WorkItemLink,
};

use super::avatar::{avatar, avatar_url};
use super::checks;
use super::pr_page;
use super::views::{chip, long_chip, markdown_with, muted, one_line, section};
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
    // A merged or closed PR's checks no longer matter, and a stale "running" misleads.
    let checks = if p.is_done() {
        CheckRollup::None
    } else {
        p.checks
    };
    chip(pr_chip_text(p), check_color(checks, cx))
}

/// "#42 Open · checks pass"; a merged or closed PR leaves its checks out.
pub fn pr_chip_text(p: &PrSnapshot) -> String {
    let mut text = format!("#{} {}", p.pr.number, state_label(p.remote_state()));
    if let Some(c) = checks_label(p.checks).filter(|_| !p.is_done()) {
        text.push_str(&format!(" · {c}"));
    }
    text
}

pub(super) fn pr_body(pane: &DetailPane, cx: &mut Context<DetailPane>) -> AnyElement {
    pr_view(pane, cx).into_any_element()
}

pub(super) use super::wi_form::wi_view;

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
pub(super) fn refresh_bar(
    pane: &DetailPane,
    cached: Option<Option<Timestamp>>,
    cx: &mut Context<DetailPane>,
) -> Div {
    let theme = cx.theme().clone();
    let mut bar = h_flex().flex_wrap().gap_2().items_center().child(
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
                .min_w_0()
                .max_w_full()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!("Could not load the latest detail: {n}")),
        );
    }
    bar
}

/// A button that opens the chat about `target` in the side panel, asking `prompt` when given.
pub(super) fn ask_button(
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    target: EntityRef,
    prompt: Option<String>,
    key: &str,
) -> Button {
    Button::new(id)
        .label(label)
        .small()
        .ghost()
        .child(crate::keymap::key_hint(key))
        .on_click(move |_, window, cx| ask(&target, prompt.as_deref(), "click", window, cx))
}

/// Opens the chat about `target`, as the button and its key do.
pub(super) fn ask(
    target: &EntityRef,
    prompt: Option<&str>,
    how: &'static str,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) {
    let ask = crate::chat::AskAbout {
        target: target.clone(),
        prompt: prompt.map(str::to_owned),
    };
    crate::telemetry::action(cx, &ask, how);
    window.dispatch_action(Box::new(ask), cx);
}

/// The key of the global Ask Claude, which asks about what the pane shows.
pub(super) fn ask_key(cx: &gpui::App) -> String {
    crate::keymap::ActiveKeys::get(cx)
        .label(&crate::keymap::AskClaude)
        .unwrap_or_default()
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
            "M D",
        )),
    };
    if let Some(wi) = pane.linked_work_item() {
        buttons = buttons.child(ask_button(
            "pr-check-wi",
            "Check work item",
            pr.clone(),
            Some(checks::work_item_prompt(&wi)),
            "M W",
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
    body = body
        .child(pr_page::header(snap, pane.pr.as_ref(), cx))
        .child(h_flex().gap_1().flex_wrap().child(ask_button(
            "pr-ask",
            "Ask Claude",
            pr.clone(),
            None,
            &ask_key(cx),
        )));
    let Some(d) = &pane.pr else {
        return body;
    };
    let images = RemoteImages::new(pane.engine.clone(), d.snapshot.pr.provider.clone());
    body = body.child(check_bar(pane, d, &pr, cx));
    body = body.child(super::ghplus::ghplus_view(pane, &pr, cx));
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
    body = body
        .child(section("Conversation", cx))
        .child(pr_page::timeline(pane, d, &images, cx))
        .child(section("Checks", cx))
        .child(pr_page::merge_box(d, cx));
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
            one_line(file)
                .pt_1()
                .text_sm()
                .font_weight(gpui::FontWeight::SEMIBOLD),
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
                    .child(crate::keymap::key_hint("M T"))
                    .on_click(cx.listener(|p, _, _, cx| {
                        p.show_resolved_threads = !p.show_resolved_threads;
                        cx.notify();
                    })),
            ),
        );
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

pub(super) fn reply_prompt(t: &pabrica_core::ReviewThreadView) -> String {
    format!(
        "Draft a reply to the review thread {} ({}). Read the thread and the code it points at first.",
        t.id,
        thread_place(t)
    )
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

/// The host of a PR reference, for avatar pictures.
fn pr_provider(pr: &EntityRef) -> String {
    match pr {
        EntityRef::Pr(p) => p.provider.0.clone(),
        _ => String::new(),
    }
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
    let line = t
        .line
        .map_or_else(|| "File".to_owned(), |l| format!("Line {l}"));
    let tasks: Vec<pabrica_core::Task> = pane
        .row
        .as_ref()
        .map(|r| r.view.tasks.iter().map(|t| t.task.clone()).collect())
        .unwrap_or_default();
    let pills = checks::thread_pills(t, &tasks);
    let tone = |t: checks::Tone| match t {
        checks::Tone::Good => theme.success,
        checks::Tone::Bad => theme.danger,
        checks::Tone::Muted => theme.muted_foreground,
    };
    let pill_row = h_flex()
        .gap_1()
        .children(pills.author.map(|(l, t)| chip(l, tone(t))))
        .children(pills.verdict.map(|(l, t)| chip(l, tone(t))));
    let mut thread =
        v_flex()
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
                        h_flex()
                            .min_w_0()
                            .flex_wrap()
                            .gap_2()
                            .child(div().text_xs().text_color(theme.muted_foreground).child(
                                format!("{line}{}", if t.resolved { " · resolved" } else { "" }),
                            ))
                            .child(pill_row),
                    )
                    .children((!t.resolved).then(|| {
                        let prompt = Some(reply_prompt(t));
                        ask_button(("pr-th-ask", i), "Draft reply", pr.clone(), prompt, "M Y")
                            .xsmall()
                    })),
            );
    for (j, c) in t.comments.iter().enumerate() {
        thread = thread.child(comment(
            c,
            format!("pr-th-{i}-{j}"),
            &pr_provider(pr),
            pane,
            images,
            cx,
        ));
    }
    if !t.resolved {
        thread = thread.child(super::thread_reply::reply_area(i, t, pane, cx));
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

/// A comment card as GitHub draws one: a header bar (avatar, author, time), then the body.
/// `provider` names the host, for the author's picture.
pub(super) fn comment(
    c: &Comment,
    id: String,
    provider: &str,
    pane: &DetailPane,
    images: &RemoteImages,
    cx: &Context<DetailPane>,
) -> AnyElement {
    let theme = cx.theme();
    let card = v_flex()
        .id(gpui::SharedString::from(format!("{id}-card")))
        .border_1()
        .border_color(theme.border)
        .rounded(theme.radius);
    let picture = avatar_url(provider, &c.author, c.is_bot);
    let head = h_flex()
        .gap_2()
        .px_2()
        .py_1()
        .items_center()
        .text_xs()
        .child(avatar(pane, &c.author, picture, 20., cx))
        .child(
            one_line(c.author.clone())
                .max_w(gpui::relative(0.5))
                .font_weight(gpui::FontWeight::SEMIBOLD),
        )
        .when(c.is_bot, |h| {
            h.child(chip("bot", theme.muted_foreground).flex_none())
        })
        .child(
            div()
                .flex_none()
                .text_color(theme.muted_foreground)
                .child(crate::local_time(c.created_at, "%Y-%m-%d %H:%M")),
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
    card.child(
        head.bg(theme.secondary)
            .border_b_1()
            .border_color(theme.border),
    )
    .child(div().p_2().child(markdown_with(
        pane,
        id,
        &emojify(&c.body_md),
        Some(images),
        cx,
    )))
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

/// Where a work item link goes: a PR or work item opens in this pane, anything else in the browser.
pub fn link_target(l: &WorkItemLink) -> Option<DetailTarget> {
    match &l.target {
        Some(EntityRef::Pr(pr)) => Some(DetailTarget::Pr(pr.clone())),
        Some(EntityRef::WorkItem(wi)) => Some(DetailTarget::WorkItem(wi.clone())),
        _ => None,
    }
}

pub(super) fn link_line(
    i: usize,
    l: &WorkItemLink,
    cx: &mut Context<DetailPane>,
) -> impl IntoElement {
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
        .child(long_chip(l.name.clone(), theme.muted_foreground).max_w(gpui::relative(0.5)))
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
pub(super) fn not_loaded(
    pane: &DetailPane,
    loading: &'static str,
    cx: &Context<DetailPane>,
) -> Div {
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

#[cfg(test)]
mod chip_tests {
    use super::*;
    use pabrica_core::{PrState, fixtures::FakeState};

    #[test]
    fn a_merged_pr_chip_leaves_its_checks_out() {
        let mut p = FakeState::sample().prs[0].clone();
        p.state = PrState::Open;
        p.draft = false;
        p.checks = CheckRollup::Pending;
        assert!(pr_chip_text(&p).ends_with(" · checks running"));
        p.state = PrState::Merged;
        assert_eq!(pr_chip_text(&p), format!("#{} Merged", p.pr.number));
    }
}
