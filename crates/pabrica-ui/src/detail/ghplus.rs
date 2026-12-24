//! gh-plus on the PR pane: the skill buttons, the review's findings, the summary page, the
//! changed specs, and other-language translation files folded away.

use super::caret::words;
use gpui::{
    App, Context, Div, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled,
    Window, div,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use pabrica_core::ghplus::{self, DiffFile, PrFindings, PrSkillKind};
use pabrica_core::{Command, EntityRef, PrRef, Reply};

use super::remote::ask_button;
use super::views::{long_chip, muted, one_line, section};
use super::{DetailPane, DetailTarget};

/// What the pane loaded for one PR.
#[derive(Default)]
pub(crate) struct GhPlus {
    pr: Option<PrRef>,
    pub(super) findings: Option<PrFindings>,
    /// The findings I ticked, and where each was drawn last.
    pub(super) picked: std::collections::BTreeSet<usize>,
    pub(super) finding_at: std::collections::BTreeMap<usize, gpui::Bounds<gpui::Pixels>>,
    files: Vec<DiffFile>,
    /// The head commit and base branch `files` was asked for, and when that failed.
    diff_of: Option<(String, String)>,
    diff_failed: Option<std::time::Instant>,
    /// The spec whose diff is open.
    open_spec: Option<usize>,
    /// Where the row of the open spec was drawn last.
    spec_at: Option<gpui::Bounds<gpui::Pixels>>,
    pub(super) show_translations: bool,
    note: Option<String>,
}

impl GhPlus {
    /// A finding, a spec and a translation, with `long` for each name.
    #[cfg(test)]
    pub(super) fn fill_for_test(&mut self, long: &str) {
        let f = |path: String| DiffFile {
            path,
            added: 1,
            removed: 2,
            text: format!("+{long}"),
        };
        self.files = vec![
            f(format!("docs/specs/{long}.md")),
            f(format!("po/{long}/de.po")),
        ];
        self.open_spec = Some(0);
        self.show_translations = true;
        let item = serde_json::json!({ "severity": "High", "title": long, "location": long,
            "problem": long });
        self.findings = serde_json::from_value(serde_json::json!({ "row": "r", "task": "t",
            "at": "2026-12-23T00:00:00Z", "items": [item] }))
        .ok();
    }

    /// Refresh asks for the diff again at once.
    pub(super) fn retry_diff(&mut self) {
        self.diff_of = None;
    }
}

/// How long a diff that failed is not asked for again: hosts keep no copy of it.
const DIFF_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// The changed files split three ways: specs, the rest, and other-language translations.
pub fn file_groups(files: &[DiffFile]) -> (Vec<usize>, Vec<usize>, Vec<usize>) {
    let (mut specs, mut rest, mut foreign) = (Vec::new(), Vec::new(), Vec::new());
    for (i, f) in files.iter().enumerate() {
        match () {
            _ if ghplus::is_foreign_po(&f.path) => foreign.push(i),
            _ if ghplus::is_spec_file(&f.path) => specs.push(i),
            _ => rest.push(i),
        }
    }
    (specs, rest, foreign)
}

/// "de, fr, ja": the locales of the folded translation files, each once.
pub fn locales(files: &[DiffFile], foreign: &[usize]) -> String {
    let mut out: Vec<String> = foreign
        .iter()
        .filter_map(|&i| ghplus::po_locale(&files[i].path))
        .collect();
    out.sort();
    out.dedup();
    out.join(", ")
}

impl DetailPane {
    /// Loads the findings of the PR the pane shows, and its diff when its head or base changed.
    pub(super) fn load_ghplus(&mut self, pr: PrRef, cx: &mut Context<Self>) {
        if self.ghplus.pr.as_ref() != Some(&pr) {
            self.ghplus = GhPlus {
                pr: Some(pr.clone()),
                ..Default::default()
            };
        }
        let now = cx.background_executor().now();
        let shown = self.pr.as_ref().filter(|d| d.snapshot.pr == pr);
        let of = shown.map(|d| {
            let s = &d.snapshot;
            (s.head_sha.clone(), s.base_branch.clone())
        });
        let g = &mut self.ghplus;
        let retry = g.diff_failed.is_some_and(|t| now - t >= DIFF_WAIT);
        let ask_diff = of.is_none() || g.diff_of != of || retry;
        if ask_diff {
            g.diff_of = of;
            g.diff_failed = None;
        }
        let asked = self.target.clone();
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let findings = engine.call(Command::PrFindings { pr: pr.clone() }).await;
            let diff = match ask_diff {
                true => Some(engine.call(Command::PrDiff { pr: pr.clone() }).await),
                false => None,
            };
            let _ = this.update(cx, |this, cx| {
                if this.target != asked || this.ghplus.pr.as_ref() != Some(&pr) {
                    return;
                }
                let g = &mut this.ghplus;
                if let Ok(Reply::Findings(f)) = findings {
                    let f = f.map(|f| *f);
                    if f != g.findings {
                        g.picked.clear();
                        g.finding_at.clear();
                    }
                    g.findings = f;
                }
                match diff {
                    Some(Ok(Reply::Diff(d))) => g.files = ghplus::diff_files(&d.text),
                    Some(_) => g.diff_failed = Some(cx.background_executor().now()),
                    None => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The PR the pane shows, which its buttons act on.
    pub(super) fn shown_pr(&self) -> Option<PrRef> {
        self.pr.as_ref().map(|d| d.snapshot.pr.clone())
    }

    /// Puts a failure in the note under the buttons, while they are still those of `pr`.
    fn note_failed(&mut self, pr: &PrRef, failed: &mut Option<String>) {
        if self.shown_pr().as_ref() == Some(pr) && !self.away && failed.is_some() {
            self.ghplus.note = failed.take();
        }
    }

    pub(super) fn run_skill(&mut self, skill: PrSkillKind, cx: &mut Context<Self>) {
        let Some(pr) = self.shown_pr() else {
            return;
        };
        let (what, id) = (self.name(), cx.entity_id());
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let r = engine
                .call(Command::PrSkill {
                    pr: pr.clone(),
                    skill,
                })
                .await;
            let mut failed = r.err().map(|e| e.message);
            let _ = this.update(cx, |this, cx| {
                if failed.is_none() && this.shown_pr().as_ref() == Some(&pr) {
                    this.ghplus.note = Some(match skill {
                        PrSkillKind::Summary => "pabrica started a summary.".into(),
                        PrSkillKind::Review => "pabrica started a code review.".into(),
                    });
                }
                this.note_failed(&pr, &mut failed);
                cx.notify();
            });
            if let Some(e) = failed {
                cx.update(|cx| super::say_failed(id, &what, &e, cx));
            }
        })
        .detach();
    }

    pub(super) fn open_summary_page(&mut self, cx: &mut Context<Self>) {
        let Some(pr) = self.shown_pr() else {
            return;
        };
        let (what, id) = (self.name(), cx.entity_id());
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let r = engine.call(Command::PrPage { pr: pr.clone() }).await;
            let mut failed = r.as_ref().err().map(|e| e.message.clone());
            let _ = this.update(cx, |this, cx| {
                if let Ok(Reply::Page { path, .. }) = &r
                    && this.shown_pr().as_ref() == Some(&pr)
                {
                    crate::webview::open_summary_page(path, cx);
                    this.ghplus.note = None;
                }
                this.note_failed(&pr, &mut failed);
                cx.notify();
            });
            if let Some(e) = failed {
                cx.update(|cx| super::say_failed(id, &what, &e, cx));
            }
        })
        .detach();
    }
}

/// The skill bar, findings, specs and folded translations, under the check bar.
impl DetailPane {
    #[cfg(test)]
    pub(crate) fn set_files(&mut self, files: Vec<DiffFile>, cx: &mut Context<Self>) {
        self.ghplus.files = files;
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn spec_open(&self) -> Option<usize> {
        self.ghplus.open_spec
    }

    fn toggle_spec(&mut self, i: usize, cx: &mut Context<Self>) {
        let was = self.ghplus.open_spec.take();
        self.ghplus.open_spec = (was != Some(i)).then_some(i);
        cx.notify();
    }

    /// The spec files, for `g x`: a pick shows or hides the changes, as a click does.
    pub(super) fn spec_items(&self, cx: &Context<Self>) -> Vec<crate::link_picker::Item> {
        let tab = match &self.target {
            DetailTarget::Row(_) => Some(super::ROW_TAB_PR),
            DetailTarget::Task(_) => return Vec::new(),
            _ => None,
        };
        let me = cx.entity().downgrade();
        let item = |i: usize| {
            let me = me.clone();
            let does = move |window: &mut Window, cx: &mut App| {
                let _ = me.update(cx, |p, cx| {
                    if let Some(tab) = tab {
                        p.set_tab(tab, cx);
                    }
                    p.toggle_spec(i, cx);
                });
                let me = me.clone();
                // Once it is drawn, for its place.
                window.on_next_frame(move |_, cx| {
                    let _ = me.update(cx, |p, cx| {
                        if let Some(at) = p.ghplus.spec_at.take() {
                            crate::reading_cursor::bring_into_view(&p.body_scroll, at);
                            cx.notify();
                        }
                    });
                });
            };
            crate::link_picker::Item {
                label: format!("Spec: {}", self.ghplus.files[i].path),
                does: std::rc::Rc::new(does),
            }
        };
        file_groups(&self.ghplus.files)
            .0
            .into_iter()
            .map(item)
            .collect()
    }
}

pub(super) fn ghplus_view(pane: &DetailPane, pr: &EntityRef, cx: &mut Context<DetailPane>) -> Div {
    let g = &pane.ghplus;
    let theme = cx.theme().clone();
    let bar = h_flex()
        .gap_1()
        .flex_wrap()
        .child(
            Button::new("pr-skill-summary")
                .label("Summarise")
                .child(crate::keymap::key_hint("M S"))
                .small()
                .ghost()
                .on_click(cx.listener(|p, _, _, cx| p.run_skill(PrSkillKind::Summary, cx))),
        )
        .child(
            Button::new("pr-skill-review")
                .label("Review")
                .child(crate::keymap::key_hint("M R"))
                .small()
                .ghost()
                .on_click(cx.listener(|p, _, _, cx| p.run_skill(PrSkillKind::Review, cx))),
        )
        .child(
            Button::new("pr-summary-page")
                .label("Open summary page")
                .child(crate::keymap::key_hint("M P"))
                .small()
                .ghost()
                .on_click(cx.listener(|p, _, _, cx| p.open_summary_page(cx))),
        );
    let mut out = v_flex().gap_1().child(bar);
    if let Some(note) = &g.note {
        out = out.child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(words(note.clone())),
        );
    }

    if let Some(f) = g.findings.as_ref().filter(|f| !f.items.is_empty()) {
        let ticked = g.picked.len();
        out = out.child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(section("Findings", cx))
                .child(crate::keymap::key_hint("M X"))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(words("ticks one".to_owned())),
                )
                .children((ticked > 0).then(|| {
                    Button::new("pr-findings-draft")
                        .label(match ticked {
                            1 => "Draft 1 comment".to_owned(),
                            n => format!("Draft {n} comments"),
                        })
                        .child(crate::keymap::key_hint("M C"))
                        .small()
                        .on_click(cx.listener(|p, _, w, cx| p.draft_comment(w, cx)))
                })),
        );
        for (i, it) in f.items.iter().enumerate() {
            let colour = match it.severity.as_str() {
                "Critical" | "High" => theme.danger,
                "Medium" => theme.warning,
                _ => theme.muted_foreground,
            };
            let tick = gpui_component::checkbox::Checkbox::new(("pr-finding-tick", i))
                .checked(g.picked.contains(&i))
                .on_click(cx.listener(move |p, _, _, cx| p.tick_finding(i, cx)));
            let mut head = h_flex()
                .gap_1()
                .flex_wrap()
                .child(tick)
                .child(long_chip(it.severity.clone(), colour))
                .child(
                    div()
                        .min_w_0()
                        .max_w_full()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(words(it.title.clone())),
                );
            if !it.location.is_empty() {
                head = head.child(
                    one_line(it.location.clone())
                        .text_xs()
                        .text_color(theme.link),
                );
            }
            out = out.child(
                v_flex()
                    .id(("pr-finding", i))
                    .relative()
                    .child(crate::reading_cursor::mark(
                        cx,
                        move |p: &mut DetailPane, b| {
                            p.ghplus.finding_at.insert(i, b);
                        },
                    ))
                    .gap_0p5()
                    .child(head)
                    .child(div().text_sm().child(words(it.problem.clone())))
                    .child(h_flex().child(ask_button(
                        ("pr-finding-draft", i),
                        "Draft comment",
                        pr.clone(),
                        Some(it.comment_prompt()),
                        "M C",
                    ))),
            );
        }
    }

    let (specs, _, foreign) = file_groups(&g.files);
    if !specs.is_empty() {
        out = out.child(
            h_flex()
                .gap_2()
                .child(section("Specs", cx))
                .child(crate::keymap::key_hint("G X")),
        );
        for i in specs {
            let f = &g.files[i];
            let open = g.open_spec == Some(i);
            out = out.child(
                h_flex()
                    .id(("pr-spec", i))
                    .gap_2()
                    .text_sm()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.list_hover))
                    .on_click(cx.listener(move |p, _, _, cx| p.toggle_spec(i, cx)))
                    .relative()
                    .children(open.then(|| {
                        crate::reading_cursor::mark(cx, |p: &mut DetailPane, b| {
                            p.ghplus.spec_at = Some(b)
                        })
                    }))
                    .child(one_line(f.path.clone()).text_color(theme.link))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.success)
                            .child(words(format!("+{}", f.added))),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.danger)
                            .child(words(format!("-{}", f.removed))),
                    ),
            );
            if open {
                out = out.child(
                    div()
                        .p_1()
                        .rounded_sm()
                        .bg(theme.muted)
                        .text_xs()
                        .font_family(theme.mono_font_family.clone())
                        .whitespace_normal()
                        .children(f.text.lines().map(|l| {
                            let c = match l.as_bytes().first() {
                                Some(b'+') => theme.success,
                                Some(b'-') => theme.danger,
                                _ => theme.foreground,
                            };
                            div().text_color(c).child(words(l.to_owned()))
                        })),
                );
            }
        }
    }

    if !foreign.is_empty() {
        let label = match g.show_translations {
            true => "Hide other-language translation files".to_owned(),
            false => format!(
                "{} other-language translation file{} folded ({})",
                foreign.len(),
                if foreign.len() == 1 { "" } else { "s" },
                locales(&g.files, &foreign)
            ),
        };
        out = out.child(
            h_flex().child(
                Button::new("pr-translations")
                    .ghost()
                    .xsmall()
                    .tooltip(label.clone())
                    .label(label)
                    .max_w_full()
                    .child(crate::keymap::key_hint("M L"))
                    .on_click(cx.listener(|p, _, _, cx| {
                        p.ghplus.show_translations = !p.ghplus.show_translations;
                        cx.notify();
                    })),
            ),
        );
        if g.show_translations {
            for i in foreign {
                out = out.child(muted_line(&g.files[i].path, cx));
            }
        }
    }
    if g.files.is_empty() && g.findings.is_none() {
        out = out.child(muted("No review findings yet.", cx));
    }
    out
}

fn muted_line(text: &str, cx: &Context<DetailPane>) -> Div {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(words(text.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(path: &str) -> DiffFile {
        DiffFile {
            path: path.into(),
            added: 1,
            removed: 0,
            text: String::new(),
        }
    }

    #[test]
    fn specs_are_picked_out_and_other_languages_fold() {
        let files = vec![
            f("src/a.rs"),
            f("docs/specs/chat.md"),
            f("po/de.po"),
            f("po/en.po"),
            f("locales/fr/messages.po"),
            f("po/de_DE.po"),
        ];
        let (specs, rest, foreign) = file_groups(&files);
        assert_eq!(specs, [1]);
        assert_eq!(rest, [0, 3], "English translations stay in view");
        assert_eq!(foreign, [2, 4, 5]);
        assert_eq!(locales(&files, &foreign), "de, de_DE, fr");
    }
}
