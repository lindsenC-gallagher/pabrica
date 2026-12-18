//! Native pull request and work item panes (GPUI has no web view, see D14).

use gpui::{
    AnyElement, Context, Div, Hsla, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use pabrica_core::{
    CheckRollup, Comment, EntityRef, PrRef, PrSnapshot, RemoteState, Timestamp, WorkItemLink,
};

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
                .child(format!("Live detail unavailable: {n}")),
        );
    }
    bar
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
        return body.child(muted("Loading the pull request...", cx));
    };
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
        .child(markdown_with("pr-body", &d.body_md, Some(&images), cx))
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
    for (i, t) in d.threads.iter().enumerate() {
        let place = match (&t.path, t.line) {
            (Some(p), Some(l)) => format!("{p}:{l}"),
            (Some(p), None) => p.clone(),
            _ => "General".into(),
        };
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
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "{place}{}",
                        if t.resolved { " · resolved" } else { "" }
                    )),
            );
        for (j, c) in t.comments.iter().enumerate() {
            thread = thread.child(comment(c, format!("pr-th-{i}-{j}"), &images, cx));
        }
        body = body.child(thread);
    }
    body = body.child(section("Comments", cx));
    if d.comments.is_empty() {
        body = body.child(muted("No comments.", cx));
    }
    for (i, c) in d.comments.iter().enumerate() {
        body = body.child(comment(c, format!("pr-c-{i}"), &images, cx));
    }
    body
}

fn comment(
    c: &Comment,
    id: String,
    images: &RemoteImages,
    cx: &Context<DetailPane>,
) -> impl IntoElement {
    let theme = cx.theme();
    v_flex()
        .gap_1()
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!(
                    "{}{} · {}",
                    c.author,
                    if c.is_bot { " (bot)" } else { "" },
                    c.created_at.format("%Y-%m-%d %H:%M")
                )),
        )
        .child(markdown_with(id, &c.body_md, Some(images), cx))
}

pub(super) fn wi_view(pane: &DetailPane, cx: &mut Context<DetailPane>) -> impl IntoElement {
    let theme = cx.theme().clone();
    let cached = pane
        .wi
        .as_ref()
        .filter(|w| w.from_cache)
        .map(|w| w.fetched_at);
    let mut body = v_flex().gap_1().child(refresh_bar(pane, cached, cx));
    let Some(snap) = &pane.wi_snap else {
        return body.child(muted("Loading the work item...", cx));
    };
    let mut meta = h_flex()
        .gap_2()
        .flex_wrap()
        .child(chip(format!("AB#{}", snap.wi.id), theme.primary))
        .child(chip(snap.kind.clone(), theme.muted_foreground))
        .child(chip(snap.state.clone(), theme.info));
    if let Some(a) = &snap.assigned_to {
        meta = meta.child(chip(a.clone(), theme.muted_foreground));
    }
    if let Some(i) = &snap.iteration {
        meta = meta.child(chip(i.clone(), theme.muted_foreground));
    }
    body = body
        .child(div().text_lg().child(snap.title.clone()))
        .child(meta);
    let Some(d) = &pane.wi else {
        return body;
    };
    let images = RemoteImages::new(pane.engine.clone(), d.snapshot.wi.provider.clone());
    if let Some(area) = &d.area {
        body = body.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!("Area: {area}")),
        );
    }
    if !d.links.is_empty() {
        body = body.child(section("Links", cx));
        for (i, l) in d.links.iter().enumerate() {
            body = body.child(link_line(i, l, cx));
        }
    }
    body = body
        .child(section("Description", cx))
        .child(markdown_with(
            "wi-desc",
            &d.description_md,
            Some(&images),
            cx,
        ))
        .child(section("Acceptance criteria", cx))
        .child(markdown_with("wi-ac", &d.acceptance_md, Some(&images), cx))
        .child(section("Comments", cx));
    if d.comments.is_empty() {
        body = body.child(muted("No comments.", cx));
    }
    for (i, c) in d.comments.iter().enumerate() {
        body = body.child(comment(c, format!("wi-c-{i}"), &images, cx));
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
        .on_click(cx.listener(move |this, _, _, cx| match &target {
            Some(t) => this.open(t.clone(), cx),
            None => crate::webview::open(&url, cx),
        }));
    crate::webview::with_link_menu(line, menu_url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pabrica_core::fixtures::sample;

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
