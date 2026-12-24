//! The PR's changes in the Files tab: changed files marked in the tree and listed above it,
//! changed lines marked beside the code, and the open file's diff inline or side by side.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, Hsla, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Task, Window, div, px,
};
use gpui_component::input::{
    Editor, EditorState, GutterDecoration, GutterDecorationCollection, LineDecoration,
    LineDecorationProvider, Rope, RopeExt as _, Spacer, SpacerProvider,
};
use gpui_component::{ActiveTheme, Theme, h_flex, v_flex};

use super::{At, FilesView, diff, language_for};

/// How the open file's changes show.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Mode {
    Inline,
    Split,
}

/// The open file's changes since the base.
pub(super) struct FileDiff {
    rel: String,
    hunks: Vec<diff::Hunk>,
    old: String,
}

pub(super) enum View {
    Inline(Entity<EditorState>),
    Split(Entity<EditorState>, Entity<EditorState>),
}

#[derive(Default)]
pub(super) struct Changes {
    /// The base branch's name and the merge-base commit.
    base: Option<(String, String)>,
    pub(super) files: HashMap<String, diff::Changed>,
    dirs: HashSet<String>,
    pub(super) mode: Option<Mode>,
    pub(super) file: Option<FileDiff>,
    pub(super) view: Option<View>,
    pub(super) gutter: Option<GutterDecorationCollection>,
    list_open: bool,
    /// The scroll offset both sides of a side-by-side view were last put at.
    synced: f64,
    _task: Option<Task<()>>,
    _file_task: Option<Task<()>>,
}

impl Changes {
    pub(super) fn mode_label(&self) -> &'static str {
        match self.mode {
            None => "Changes",
            Some(Mode::Inline) => "Changes: inline",
            Some(Mode::Split) => "Changes: side by side",
        }
    }

    /// The tree's mark for a path: its status letter, or a dot on a folder holding changes.
    pub(super) fn tree_mark(
        &self,
        rel: &str,
        dir: bool,
        theme: &Theme,
    ) -> Option<(SharedString, Hsla)> {
        if dir {
            return self.dirs.contains(rel).then(|| ("•".into(), theme.warning));
        }
        let c = self.files.get(rel)?;
        let color = match c.status {
            diff::Status::Added => theme.success,
            diff::Status::Deleted => theme.danger,
            diff::Status::Modified | diff::Status::Renamed => theme.warning,
        };
        Some((c.status.letter().into(), color))
    }

    /// Changed lines as byte ranges in `text`, with their colour, for the scrollbar and gutter.
    pub(super) fn ruler(&self, text: &Rope, theme: &Theme) -> Vec<(Range<usize>, Hsla)> {
        let Some(f) = &self.file else {
            return Vec::new();
        };
        let lines = |r: &Range<usize>| {
            let end = r.end.saturating_sub(1).max(r.start);
            text.line_start_offset(r.start)..text.line_end_offset(end)
        };
        diff::marks(&f.hunks)
            .iter()
            .map(|m| match m {
                diff::Mark::Added(r) => (lines(r), theme.success),
                diff::Mark::Modified(r) => (lines(r), theme.info),
                diff::Mark::Deleted(l) => {
                    let at = text.line_start_offset(*l);
                    (at..at, theme.danger)
                }
            })
            .collect()
    }

    /// The diff view's editors, which follow the wrap setting too.
    pub(super) fn editors(&self) -> Vec<&Entity<EditorState>> {
        match &self.view {
            Some(View::Inline(e)) => vec![e],
            Some(View::Split(a, b)) => vec![a, b],
            None => vec![],
        }
    }
}

/// Coloured rows of a diff view.
struct Bands(Vec<(usize, diff::Band)>);

impl LineDecorationProvider for Bands {
    fn line_decorations(&self, rows: Range<usize>, cx: &App) -> Vec<LineDecoration> {
        let theme = cx.theme();
        let from = self.0.partition_point(|(r, _)| *r < rows.start);
        self.0[from..]
            .iter()
            .take_while(|(r, _)| *r < rows.end)
            .map(|(r, b)| {
                let c = match b {
                    diff::Band::Added => theme.success,
                    diff::Band::Removed => theme.danger,
                };
                LineDecoration::new(*r).with_background(c.opacity(0.18))
            })
            .collect()
    }
}

/// Blank rows that keep the two sides of a side-by-side view level.
struct Pads(Vec<diff::Pad>);

impl SpacerProvider for Pads {
    fn spacers(&self, lines: Range<usize>, cx: &App) -> Vec<Spacer> {
        let fill = cx.theme().muted.opacity(0.35);
        self.0
            .iter()
            .filter(|(l, _, _)| lines.contains(l))
            .map(|&(l, rows, above)| {
                let s = if above {
                    Spacer::above(l, rows)
                } else {
                    Spacer::below(l, rows)
                };
                s.with_background(fill)
            })
            .collect()
    }
}

impl FilesView {
    /// Reads which files changed since the base branch, off the UI thread.
    pub(super) fn load_changes(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else {
            return;
        };
        self.changes._task = Some(cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move {
                    let (name, sha) = diff::merge_base(&root)?;
                    let files = diff::changed_files(&root, &sha)?;
                    Ok::<_, String>((name, sha, files))
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                // Not a git folder, or no default branch: nothing to mark.
                let Ok((name, sha, files)) = found else {
                    return;
                };
                let (_, dirs) = diff::by_path(&files);
                let c = &mut v.changes;
                c.base = Some((name, sha));
                c.dirs = dirs;
                c.files = files.into_iter().map(|f| (f.rel.clone(), f)).collect();
                cx.notify();
            });
        }));
    }

    /// Reads the open file's hunks and its text at the base, then marks its changed lines.
    pub(super) fn load_file_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(root), Some(path), Some(editor)) = (
            self.root.clone(),
            self.selected.clone(),
            self.editor.clone(),
        ) else {
            return;
        };
        let rel = self.rel(&path).replace('\\', "/");
        let (Some(changed), Some((_, base))) = (
            self.changes.files.get(&rel).cloned(),
            self.changes.base.clone(),
        ) else {
            return;
        };
        let new = editor.read(cx).value().to_string();
        self.changes._file_task = Some(cx.spawn_in(window, async move |this, cx| {
            let r = rel.clone();
            let (hunks, old) = cx
                .background_spawn(async move {
                    let hunks = diff::file_hunks(&root, &base, &changed, &new);
                    (hunks, diff::old_text(&root, &base, &changed))
                })
                .await;
            let _ = this.update_in(cx, |v, window, cx| {
                if v.selected.as_ref() != Some(&path) {
                    return;
                }
                v.changes.file = Some(FileDiff { rel: r, hunks, old });
                v.mark_changed_lines(cx);
                v.refresh_ruler(cx);
                if v.changes.mode.is_some() {
                    v.build_diff_view(window, cx);
                }
                cx.notify();
            });
        }));
    }

    /// Bars beside the changed lines: green added, blue changed, a red line where lines went.
    fn mark_changed_lines(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.clone() else {
            return;
        };
        let theme = cx.theme().clone();
        let marks: Vec<GutterDecoration> = {
            let e = editor.read(cx);
            self.changes
                .ruler(e.text(), &theme)
                .into_iter()
                .map(|(r, c)| GutterDecoration::new(r).with_color(c))
                .collect()
        };
        match &self.changes.gutter {
            Some(g) => g.set(marks, cx),
            None => {
                let g = editor.update(cx, |e, cx| {
                    e.create_gutter_decorations_collection(marks, cx)
                });
                self.changes.gutter = Some(g);
            }
        }
    }

    /// Ctrl+Shift+G: the open file's changes inline, then side by side, then the file again.
    pub(super) fn toggle_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.changes.mode = match self.changes.mode {
            None => Some(Mode::Inline),
            Some(Mode::Inline) => Some(Mode::Split),
            Some(Mode::Split) => None,
        };
        crate::telemetry::ui(
            cx,
            "files.changes",
            None,
            serde_json::json!({ "mode": self.changes.mode_label() }),
        );
        self.changes.view = None;
        if self.changes.mode.is_some() {
            self.build_diff_view(window, cx);
        }
        cx.notify();
    }

    /// Builds the read-only editors of the diff view from the open file's hunks.
    fn build_diff_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(mode), Some(f), Some(editor)) =
            (self.changes.mode, &self.changes.file, &self.editor)
        else {
            return;
        };
        let lang = language_for(std::path::Path::new(&f.rel));
        let wrap = self.wrap;
        let new = editor.read(cx).value().to_string();
        let make = |text: String,
                    bands: Vec<(usize, diff::Band)>,
                    pads: Option<Vec<diff::Pad>>,
                    window: &mut Window,
                    cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut e = EditorState::new(window, cx)
                    .language(lang)
                    .soft_wrap(wrap)
                    .default_value(text);
                e.create_line_decorations_collection(Rc::new(Bands(bands)), cx);
                if let Some(p) = pads {
                    e.set_spacer_provider(Some(Rc::new(Pads(p))), cx);
                }
                e
            })
        };
        self.changes.view = Some(match mode {
            Mode::Inline => {
                let i = diff::inline(&f.old, &new, &f.hunks);
                View::Inline(make(i.text, i.bands, None, window, cx))
            }
            Mode::Split => {
                let s = diff::split(&f.hunks);
                let old = f.old.clone();
                let left = make(old, s.old_bands, Some(s.old_pad), window, cx);
                let right = make(new, s.new_bands, Some(s.new_pad), window, cx);
                View::Split(left, right)
            }
        });
        self.changes.synced = 0.0;
    }

    pub(super) fn render_diff(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let view = self.changes.view.as_ref()?;
        let theme = cx.theme().clone();
        let base = self
            .changes
            .base
            .as_ref()
            .map(|(name, sha)| format!("{name} at {}", sha.get(..8).unwrap_or(sha)))
            .unwrap_or_default();
        let side = |label: String, e: &Entity<EditorState>| {
            v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(
                    div()
                        .px_2()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .child(Editor::new(e).readonly(true).bordered(false).h_full()),
                )
        };
        Some(match view {
            View::Inline(e) => side(
                format!("Changes since {base}: red lines went, green came"),
                e,
            )
            .size_full()
            .into_any_element(),
            View::Split(a, b) => h_flex()
                .size_full()
                .child(side(base, a).border_r_1().border_color(theme.border))
                .child(side("This branch, with your edits".into(), b))
                .into_any_element(),
        })
    }

    /// Keeps the two sides of a side-by-side diff scrolled together: the one that moved leads.
    pub(super) fn sync_diff_scroll(&mut self, cx: &mut Context<Self>) {
        let Some(View::Split(a, b)) = &self.changes.view else {
            return;
        };
        let (ya, yb) = (a.read(cx).scroll_y_f64(), b.read(cx).scroll_y_f64());
        let last = self.changes.synced;
        let (to, follower) = if ya != last {
            (ya, b.clone())
        } else if yb != last {
            (yb, a.clone())
        } else {
            return;
        };
        self.changes.synced = to;
        cx.defer(move |cx| follower.update(cx, |e, cx| e.set_scroll_y_f64(to, cx)));
    }

    /// The changed files still there, to pick one by key.
    pub(super) fn pick_changed(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = &self.root else { return };
        let mut files: Vec<&diff::Changed> = self.changes.files.values().collect();
        files.retain(|c| c.status != diff::Status::Deleted);
        files.sort_by(|a, b| a.rel.cmp(&b.rel));
        let item = |c: &diff::Changed| {
            let path = c.rel.split('/').fold(root.clone(), |p, s| p.join(s));
            let me = cx.entity().downgrade();
            crate::link_picker::Item {
                label: c.rel.clone(),
                does: Rc::new(move |w, cx| {
                    let _ = me.update(cx, |v, cx| {
                        v.focus_editor = true;
                        v.open_at(path.clone(), None::<At>, w, cx)
                    });
                }),
            }
        };
        let items: Vec<_> = files.into_iter().map(item).collect();
        if !items.is_empty() {
            crate::link_picker::open_titled("Changed files", items, true, window, cx);
        }
    }

    /// Above the tree: the changed files since the base, folded away until clicked.
    pub(super) fn render_changed_list(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (name, _) = self.changes.base.as_ref()?;
        if self.changes.files.is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let mut files: Vec<&diff::Changed> = self.changes.files.values().collect();
        files.sort_by(|a, b| a.rel.cmp(&b.rel));
        let open = self.changes.list_open;
        let head = h_flex()
            .id("files-changes-head")
            .flex_none()
            .gap_1()
            .px_2()
            .py_1()
            .text_xs()
            .cursor_pointer()
            .text_color(theme.muted_foreground)
            .hover(|s| s.bg(theme.secondary_hover))
            .child(if open { "▾" } else { "▸" })
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(format!("{} changed since {name}", files.len())),
            )
            .child(crate::keymap::key_hint(&crate::keymap::display_keys(
                super::CHANGED_KEYS,
            )))
            .on_click(cx.listener(|v, _, _, cx| {
                v.changes.list_open = !v.changes.list_open;
                cx.notify();
            }));
        let mut list = v_flex()
            .id("files-changes-list")
            .max_h(px(200.0))
            .overflow_y_scroll();
        if open {
            for (i, c) in files.into_iter().enumerate() {
                let root = self.root.clone()?;
                let path = c.rel.split('/').fold(root, |p, s| p.join(s));
                let (letter, color) = self.changes.tree_mark(&c.rel, false, &theme)?;
                let gone = c.status == diff::Status::Deleted;
                list = list.child(
                    h_flex()
                        .id(("changed", i))
                        .flex_none()
                        .gap_2()
                        .px_3()
                        .text_xs()
                        .when(!gone, |d| {
                            d.cursor_pointer().hover(|s| s.bg(theme.secondary_hover))
                        })
                        .child(
                            div()
                                .flex_none()
                                .w(px(10.0))
                                .text_color(color)
                                .child(letter),
                        )
                        .child(div().min_w_0().truncate().child(c.rel.clone()))
                        .when(!gone, |d| {
                            d.on_click(cx.listener(move |v, _, w, cx| {
                                v.open_at(path.clone(), None::<At>, w, cx)
                            }))
                        }),
                );
            }
        }
        Some(
            v_flex()
                .flex_none()
                .border_b_1()
                .border_color(theme.border)
                .child(head)
                .child(list)
                .into_any_element(),
        )
    }
}
