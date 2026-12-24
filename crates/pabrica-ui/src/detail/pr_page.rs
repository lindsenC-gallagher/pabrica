//! The PR tab's GitHub-style parts: the header (title, number, state pill, branches), the
//! Conversation timeline and the merge box with its checks summary.

use super::caret::words;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, Div, Hsla, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use pabrica_core::{
    CheckRollup, CheckRun, Comment, Mergeable, PrDetail, PrSnapshot, RemoteState, ReviewDecision,
};

use super::DetailPane;
use super::avatar::{avatar, avatar_url};
use super::remote::{comment, emojify, state_label};
use super::views::{long_chip, markdown_with, one_line};
use crate::markdown::RemoteImages;

/// GitHub's pill colour for a PR state, as `0xRRGGBB`.
pub fn pill_color(s: RemoteState) -> u32 {
    match s {
        RemoteState::Draft => 0x6E7781,
        RemoteState::Merged | RemoteState::Queued => 0x8250DF,
        RemoteState::Closed => 0xCF222E,
        RemoteState::Open | RemoteState::Approved | RemoteState::ChangesRequested => 0x1F883D,
    }
}

/// The pill's word: GitHub's own, so Approved and Changes requested still read "Open".
pub fn pill_label(s: RemoteState) -> &'static str {
    match s {
        RemoteState::Approved | RemoteState::ChangesRequested => "Open",
        other => state_label(other),
    }
}

/// "ada wants to merge into main from feature/x", or "merged" once it has.
pub fn branch_line(author: &str, snap: &PrSnapshot) -> String {
    let verb = match snap.remote_state() {
        RemoteState::Merged => "merged",
        _ => "wants to merge",
    };
    format!(
        "{author} {verb} into {} from {}",
        snap.base_branch, snap.head_branch
    )
}

/// "3 comments · 4 checks · +120 −8 in 5 files", the counts GitHub puts on its tabs.
pub fn counts_line(d: &PrDetail) -> String {
    let n = d.comments.len() + d.threads.iter().map(|t| t.comments.len()).sum::<usize>();
    let plural = |n: usize, w: &str| format!("{n} {w}{}", if n == 1 { "" } else { "s" });
    let mut parts = vec![plural(n, "comment"), plural(d.checks.len(), "check")];
    if let Some(s) = d.size {
        parts.push(format!(
            "+{} −{} in {}",
            s.additions,
            s.deletions,
            plural(s.changed_files as usize, "file")
        ));
    }
    parts.join(" · ")
}

/// The merge box's checks headline, its counts line, and the overall state.
pub fn checks_summary(checks: &[CheckRun]) -> (CheckRollup, &'static str, String) {
    let count = |s| checks.iter().filter(|c| c.state == s).count();
    let (ok, bad, running) = (
        count(CheckRollup::Success),
        count(CheckRollup::Failure),
        count(CheckRollup::Pending),
    );
    let (state, head) = if checks.is_empty() {
        (CheckRollup::None, "No checks")
    } else if bad > 0 {
        (CheckRollup::Failure, "Some checks were not successful")
    } else if running > 0 {
        (CheckRollup::Pending, "Some checks haven't completed yet")
    } else {
        (CheckRollup::Success, "All checks have passed")
    };
    let mut parts = Vec::new();
    for (n, word) in [
        (ok, "successful"),
        (bad, "failing"),
        (running, "in progress"),
    ] {
        if n > 0 {
            parts.push(format!("{n} {word}"));
        }
    }
    let skipped = checks.len() - ok - bad - running;
    if skipped > 0 {
        parts.push(format!("{skipped} skipped"));
    }
    (state, head, parts.join(", "))
}

/// The review line of the merge box.
pub fn review_line(snap: &PrSnapshot) -> (CheckRollup, String) {
    let by = match snap.approvers.as_slice() {
        [] => String::new(),
        a => format!(" by {}", a.join(", ")),
    };
    match snap.review {
        ReviewDecision::Approved => (CheckRollup::Success, format!("Changes approved{by}")),
        ReviewDecision::ChangesRequested => (CheckRollup::Failure, "Changes requested".into()),
        ReviewDecision::ReviewRequired => (CheckRollup::Pending, "Review required".into()),
        ReviewDecision::None if !by.is_empty() => (CheckRollup::Success, format!("Approved{by}")),
        ReviewDecision::None => (CheckRollup::None, "No reviews yet".into()),
    }
}

/// The merge box's last line: can the branch merge?
pub fn merge_line(snap: &PrSnapshot) -> (CheckRollup, &'static str) {
    match snap.remote_state() {
        RemoteState::Merged => return (CheckRollup::Success, "Merged"),
        RemoteState::Closed => return (CheckRollup::None, "Closed without merging"),
        RemoteState::Queued => return (CheckRollup::Pending, "Waiting in the merge queue"),
        _ => {}
    }
    match snap.mergeable {
        Mergeable::Mergeable => (
            CheckRollup::Success,
            "This branch has no conflicts with the base branch",
        ),
        Mergeable::Conflict => (
            CheckRollup::Failure,
            "This branch has conflicts that must be resolved",
        ),
        Mergeable::Behind => (
            CheckRollup::Pending,
            "This branch is out-of-date with the base branch",
        ),
        Mergeable::Unknown => (CheckRollup::None, "Checking whether it can merge"),
    }
}

/// Issue comments oldest first, as the Conversation tab lists them.
pub fn timeline_order(comments: &[Comment]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..comments.len()).collect();
    order.sort_by_key(|&i| comments[i].created_at);
    order
}

pub(super) fn rollup_color(c: CheckRollup, cx: &gpui::App) -> Hsla {
    let t = cx.theme();
    match c {
        CheckRollup::Success => t.success,
        CheckRollup::Failure => t.danger,
        CheckRollup::Pending => t.warning,
        CheckRollup::None => t.muted_foreground,
    }
}

fn mark(c: CheckRollup) -> &'static str {
    match c {
        CheckRollup::Success => "✓",
        CheckRollup::Failure => "✕",
        CheckRollup::Pending => "●",
        CheckRollup::None => "○",
    }
}

/// Title, number, state pill, branches and counts, as the top of a GitHub PR page.
pub(super) fn header(snap: &PrSnapshot, d: Option<&PrDetail>, cx: &Context<DetailPane>) -> Div {
    let theme = cx.theme();
    let state = snap.remote_state();
    let pill = h_flex()
        .px_2()
        .py_0p5()
        .rounded_full()
        .bg(gpui::rgb(pill_color(state)))
        .text_xs()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(gpui::white())
        .child(words(pill_label(state)));
    let author = d.map_or("Someone", |d| d.author.as_str());
    let mut out = v_flex()
        .gap_1()
        .pb_2()
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .text_xl()
                .child(
                    div()
                        .min_w_0()
                        .max_w_full()
                        .child(words(snap.title.clone())),
                )
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(words(format!(" #{}", snap.pr.number))),
                )
                .flex()
                .flex_wrap()
                .gap_x_1(),
        )
        .child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .items_center()
                .child(pill)
                .child(
                    div()
                        .debug_selector(|| "pr-branch".into())
                        .min_w_0()
                        .max_w_full()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(words(branch_line(author, snap))),
                ),
        );
    let Some(d) = d else {
        return out;
    };
    out = out.child(
        div()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(words(counts_line(d))),
    );
    let teams = d.team_reviewers.clone().unwrap_or_default();
    if !d.labels.is_empty() || !teams.is_empty() {
        let mut meta = h_flex().gap_1().flex_wrap().items_center();
        for l in &d.labels {
            meta = meta.child(long_chip(l.clone(), theme.info));
        }
        if !teams.is_empty() {
            meta = meta.child(
                div()
                    .min_w_0()
                    .max_w_full()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(words(format!("Review requested from {}", teams.join(", ")))),
            );
        }
        out = out.child(meta);
    }
    out
}

/// The Conversation timeline: the description as the first entry, then each comment in time
/// order, hung on a line down the left as GitHub draws it.
pub(super) fn timeline(
    pane: &DetailPane,
    d: &PrDetail,
    images: &RemoteImages,
    cx: &Context<DetailPane>,
) -> AnyElement {
    let theme = cx.theme();
    let provider = d.snapshot.pr.provider.0.as_str();
    let picture = avatar_url(provider, &d.author, false);
    let opener = v_flex()
        .border_1()
        .border_color(theme.border)
        .rounded(theme.radius)
        .child(
            h_flex()
                .gap_2()
                .px_2()
                .py_1()
                .items_center()
                .text_xs()
                .bg(theme.secondary)
                .border_b_1()
                .border_color(theme.border)
                .child(avatar(pane, &d.author, picture, 20., cx))
                .child(one_line(d.author.clone()).font_weight(gpui::FontWeight::SEMIBOLD))
                .child(
                    div()
                        .flex_none()
                        .text_color(theme.muted_foreground)
                        .child(words("opened this pull request")),
                ),
        )
        .child(div().p_2().child(markdown_with(
            pane,
            "pr-body",
            &emojify(&d.body_md),
            Some(images),
            cx,
        )));
    let mut items = v_flex().gap_3().pl_4().child(opener);
    for i in timeline_order(&d.comments) {
        let c = &d.comments[i];
        items = items.child(comment(c, format!("pr-c-{i}"), provider, pane, images, cx));
    }
    div()
        .relative()
        .child(
            div()
                .absolute()
                .left(px(6.))
                .top_0()
                .bottom_0()
                .w(px(2.))
                .bg(theme.border),
        )
        .child(items)
        .into_any_element()
}

fn box_line(id: &'static str, state: CheckRollup, text: String, cx: &Context<DetailPane>) -> Div {
    let color = rollup_color(state, cx);
    h_flex()
        .gap_2()
        .px_3()
        .py_2()
        .items_center()
        .child(
            div()
                .id(id)
                .w(px(16.))
                .flex_shrink_0()
                .text_color(color)
                .child(mark(state)),
        )
        .child(div().min_w_0().text_sm().child(words(text)))
}

/// The merge box: review state, the checks summary with each check, and whether it can merge.
pub(super) fn merge_box(d: &PrDetail, cx: &Context<DetailPane>) -> Div {
    let theme = cx.theme().clone();
    let snap = &d.snapshot;
    let (review_state, review) = review_line(snap);
    let (check_state, head, counts) = checks_summary(&d.checks);
    let (merge_state, merge) = merge_line(snap);
    let mut checks = v_flex().child(
        box_line("pr-box-checks", check_state, head.to_owned(), cx)
            .child(
                div()
                    .debug_selector(|| "pr-checks-count".into())
                    .min_w_0()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(words(counts)),
            )
            .children(
                d.checks
                    .iter()
                    .any(|c| c.url.is_some())
                    .then(|| crate::keymap::key_hint("G X")),
            ),
    );
    for (i, c) in d.checks.iter().enumerate() {
        let url = c.url.clone();
        checks = checks.child(
            h_flex()
                .id(("pr-check", i))
                .gap_2()
                .pl(px(40.))
                .pr_3()
                .py_0p5()
                .items_center()
                .when_some(url, |row, url| {
                    row.cursor_pointer()
                        .hover(|s| s.bg(theme.list_hover))
                        .on_click(move |ev, _, cx| crate::webview::open_click(&url, ev, cx))
                })
                .child(
                    div()
                        .w(px(12.))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(rollup_color(c.state, cx))
                        .child(mark(c.state)),
                )
                .child(div().min_w_0().text_sm().child(words(c.name.clone())))
                .children(c.summary.clone().map(|s| {
                    one_line(s)
                        .flex_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                })),
        );
    }
    v_flex()
        .border_1()
        .border_color(rollup_color(check_state.max_with(merge_state), cx))
        .rounded(theme.radius)
        .child(box_line("pr-box-review", review_state, review, cx))
        .child(div().h(px(1.)).bg(theme.border))
        .child(checks)
        .child(div().h(px(1.)).bg(theme.border))
        .child(box_line("pr-box-merge", merge_state, merge.to_owned(), cx))
}

trait Worst {
    fn max_with(self, other: CheckRollup) -> CheckRollup;
}

impl Worst for CheckRollup {
    /// The worse of two states, for the merge box's border.
    fn max_with(self, other: CheckRollup) -> CheckRollup {
        let rank = |c: CheckRollup| match c {
            CheckRollup::Failure => 3,
            CheckRollup::Pending => 2,
            CheckRollup::Success => 1,
            CheckRollup::None => 0,
        };
        if rank(other) > rank(self) {
            other
        } else {
            self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pabrica_core::{PrRef, PrSize, PrState};

    fn snap() -> PrSnapshot {
        PrSnapshot {
            host: Default::default(),
            pr: PrRef {
                provider: "github:github.com".into(),
                repo: "o/r".into(),
                number: 7,
            },
            title: "Add a thing".into(),
            state: PrState::Open,
            draft: false,
            mergeable: Mergeable::Mergeable,
            review: ReviewDecision::ReviewRequired,
            checks: CheckRollup::Success,
            head_sha: "abc".into(),
            head_branch: "feature/x".into(),
            base_branch: "main".into(),
            open_threads: 0,
            updated_at: chrono::Utc::now(),
            url: String::new(),
            my_review: None,
            in_merge_queue: false,
            approvers: Vec::new(),
        }
    }

    fn run(name: &str, state: CheckRollup) -> CheckRun {
        CheckRun {
            name: name.into(),
            state,
            url: None,
            summary: None,
        }
    }

    #[test]
    fn the_header_reads_like_github() {
        let mut s = snap();
        assert_eq!(pill_label(s.remote_state()), "Open");
        assert_eq!(pill_color(s.remote_state()), 0x1F883D);
        assert_eq!(
            branch_line("ada", &s),
            "ada wants to merge into main from feature/x"
        );
        s.review = ReviewDecision::Approved;
        assert_eq!(
            pill_label(s.remote_state()),
            "Open",
            "approval keeps the pill"
        );
        s.draft = true;
        assert_eq!(pill_label(s.remote_state()), "Draft");
        s.state = PrState::Merged;
        assert_eq!(pill_color(s.remote_state()), 0x8250DF);
        assert_eq!(
            branch_line("ada", &s),
            "ada merged into main from feature/x"
        );
    }

    #[test]
    fn the_checks_summary_names_the_worst_state_and_counts_each() {
        assert_eq!(checks_summary(&[]).1, "No checks");
        let all = [
            run("a", CheckRollup::Success),
            run("b", CheckRollup::Success),
        ];
        assert_eq!(
            checks_summary(&all),
            (
                CheckRollup::Success,
                "All checks have passed",
                "2 successful".into()
            )
        );
        let mixed = [
            run("a", CheckRollup::Success),
            run("b", CheckRollup::Pending),
            run("c", CheckRollup::Failure),
            run("d", CheckRollup::None),
        ];
        assert_eq!(
            checks_summary(&mixed),
            (
                CheckRollup::Failure,
                "Some checks were not successful",
                "1 successful, 1 failing, 1 in progress, 1 skipped".into()
            )
        );
    }

    #[test]
    fn the_merge_box_says_who_approved_and_whether_it_can_merge() {
        let mut s = snap();
        assert_eq!(review_line(&s).1, "Review required");
        s.review = ReviewDecision::Approved;
        s.approvers = vec!["bo".into(), "cy".into()];
        assert_eq!(review_line(&s).1, "Changes approved by bo, cy");
        s.mergeable = Mergeable::Conflict;
        assert_eq!(merge_line(&s).0, CheckRollup::Failure);
        s.state = PrState::Merged;
        assert_eq!(merge_line(&s).1, "Merged");
    }

    #[test]
    fn counts_and_timeline_order() {
        let c = |id: &str, mins: i64| Comment {
            id: id.into(),
            author: "a".into(),
            is_bot: false,
            body_md: String::new(),
            created_at: chrono::DateTime::UNIX_EPOCH + chrono::Duration::minutes(mins),
            url: None,
        };
        let d = PrDetail {
            checks_cut: false,
            snapshot: snap(),
            author: "ada".into(),
            body_md: String::new(),
            checks: vec![run("a", CheckRollup::Success)],
            threads: vec![pabrica_core::ReviewThreadView {
                id: "t".into(),
                path: None,
                line: None,
                resolved: false,
                comments: vec![c("t1", 0)],
            }],
            comments: vec![c("late", 9), c("early", 1)],
            labels: Vec::new(),
            from_cache: false,
            fetched_at: None,
            size: Some(PrSize {
                additions: 12,
                deletions: 3,
                changed_files: 1,
            }),
            team_reviewers: None,
        };
        assert_eq!(counts_line(&d), "3 comments · 1 check · +12 −3 in 1 file");
        assert_eq!(timeline_order(&d.comments), [1, 0]);
    }
}
