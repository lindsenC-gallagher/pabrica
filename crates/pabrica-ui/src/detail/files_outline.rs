//! Reading aids of the Files tab: symbols (go to symbol, the outline, breadcrumbs, sticky scroll),
//! file tabs, word wrap, the problems list and peek definition.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext, Context, InteractiveElement, IntoElement, ParentElement, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Task, Window, div, px,
};
use gpui_component::input::{Editor, EditorState, Input, InputEvent, InputState, RopeExt as _};
use gpui_component::{ActiveTheme, Sizable as _, h_flex, v_flex};
use lsp_types as lt;

use super::{At, FilesView, LspState, Peek, Quick, SKIP, lsp, quick_open, read_text, symbols};

/// Go to symbol in repo reads no more files than this when no server answers.
const MAX_SCANNED: usize = 20_000;
/// The symbol list shows at most this many.
const SYMBOLS_SHOWN: usize = 200;

/// A symbol the box can open.
#[derive(Clone, Debug)]
pub(super) struct SymItem {
    name: String,
    kind: lt::SymbolKind,
    /// Its file, or its container, in grey after the name.
    detail: String,
    path: PathBuf,
    at: At,
    depth: usize,
}

/// The quick open box in go to symbol mode.
pub(super) struct SymQuick {
    repo: bool,
    /// The language server answers each query (`workspace/symbol`).
    server: bool,
    /// `None` while the repo is being read.
    items: Option<Arc<Vec<SymItem>>>,
    /// Shown items with the byte offsets of their matched letters.
    pub(super) picks: Vec<(usize, Vec<usize>)>,
}

/// The best matches for `query`, in file order when it is empty.
fn rank_items(items: &[SymItem], query: &str, limit: usize) -> Vec<(usize, Vec<usize>)> {
    if query.trim().is_empty() {
        return (0..items.len().min(limit))
            .map(|i| (i, Vec::new()))
            .collect();
    }
    let mut hits: Vec<(i32, usize, Vec<usize>)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, s)| quick_open::fuzzy_path(&s.name, query).map(|(sc, at)| (sc, i, at)))
        .collect();
    hits.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    hits.into_iter()
        .take(limit)
        .map(|(_, i, at)| (i, at))
        .collect()
}

/// Every symbol the line scanner finds in the repo's files, for go to symbol without a server.
fn scan_repo(root: &Path) -> Vec<SymItem> {
    let mut out = Vec::new();
    let files = quick_open::list_files(root, &SKIP);
    for rel in files
        .iter()
        .filter(|r| symbols::scannable(Path::new(r)))
        .take(MAX_SCANNED)
    {
        let path = rel.split('/').fold(root.to_path_buf(), |p, s| p.join(s));
        let Ok(text) = read_text(&path) else {
            continue;
        };
        out.extend(symbols::scan(&path, &text).into_iter().map(|s| SymItem {
            name: s.name,
            kind: s.kind,
            detail: format!("{rel}:{}", s.line + 1),
            at: At::Char(lt::Position::new(s.line, s.col)),
            path: path.clone(),
            depth: 0,
        }));
    }
    out
}

impl FilesView {
    /// Reads the open file's symbols: from the server when it runs, else the line scanner.
    pub(super) fn refresh_symbols(&mut self, cx: &mut Context<Self>) {
        let (Some(path), Some(editor)) = (self.selected.clone(), &self.editor) else {
            return;
        };
        let text = editor.read(cx).text().clone();
        let edits = self.edits;
        let server = match (&self.lsp, &self.doc) {
            (LspState::Ready(c), Some(uri)) => Some(c.document_symbols(uri.clone())),
            _ => None,
        };
        self._symbols_task = Some(cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move {
                    if let Some(f) = server
                        && let Ok(Some(r)) = f.await
                    {
                        let s = symbols::from_lsp(r, &text);
                        if !s.is_empty() {
                            return (s, true);
                        }
                    }
                    (symbols::scan(&path, &text.to_string()), false)
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                if v.edits == edits {
                    (v.symbols, v.symbols_lsp) = found;
                    cx.notify();
                }
            });
        }));
    }

    /// After typing stops for a moment.
    pub(super) fn refresh_symbols_soon(&mut self, cx: &mut Context<Self>) {
        let edits = self.edits;
        self._symbols_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            let _ = this.update(cx, |v, cx| {
                if v.edits == edits {
                    v.refresh_symbols(cx);
                }
            });
        }));
    }

    /// The symbols around the cursor, outermost first.
    pub(super) fn cursor_symbols(&self, cx: &gpui::App) -> Vec<&symbols::Symbol> {
        let Some(e) = &self.editor else {
            return Vec::new();
        };
        symbols::enclosing(&self.symbols, e.read(cx).cursor_position().line)
    }

    /// Moves the cursor to `line`, `col` in the open file and gives the editor the keys.
    fn go_line(&mut self, line: u32, col: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.remember(cx);
        if let Some(e) = &self.editor {
            e.update(cx, |e, cx| {
                e.set_cursor_position(lt::Position::new(line, col), window, cx);
                e.focus(window, cx);
            });
        }
    }

    /// Ctrl+Shift+O (`repo` false) or Ctrl+T: the quick open box, ranking symbols.
    pub(super) fn open_symbols(&mut self, repo: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else {
            return;
        };
        let Some(path) = self
            .selected
            .clone()
            .filter(|_| self.editor.is_some() || repo)
        else {
            return;
        };
        let back = match self.quick.take() {
            Some(q) => q.back,
            None => window.focused(cx),
        };
        crate::telemetry::ui(
            cx,
            "files.go_to_symbol",
            None,
            serde_json::json!({ "repo": repo }),
        );
        let hint = if repo {
            "Go to a symbol in the repo"
        } else {
            "Go to a symbol in this file"
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        input.update(cx, |i, cx| i.focus(window, cx));
        let sub = cx.subscribe(&input, |v, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                v.quick_rank(cx);
            }
        });
        let server = repo && matches!(self.lsp, LspState::Ready(_));
        let (items, list) = if !repo {
            let items = self.symbols.iter().map(|s| SymItem {
                name: s.name.clone(),
                kind: s.kind,
                detail: format!("{}", s.line + 1),
                path: path.clone(),
                at: At::Char(lt::Position::new(s.line, s.col)),
                depth: s.depth,
            });
            (Some(Arc::new(items.collect())), Task::ready(()))
        } else if server {
            (Some(Arc::default()), Task::ready(()))
        } else {
            let list = cx.spawn(async move |this, cx| {
                let items = cx.background_spawn(async move { scan_repo(&root) }).await;
                let _ = this.update(cx, |v, cx| {
                    if let Some(s) = v.quick.as_mut().and_then(|q| q.sym.as_mut()) {
                        s.items = Some(Arc::new(items));
                    }
                    v.quick_rank(cx);
                });
            });
            (None, list)
        };
        self.quick = Some(Quick {
            text: false,
            input,
            files: Some(Arc::default()),
            hits: Vec::new(),
            found: Vec::new(),
            searching: false,
            cursor: 0,
            back,
            scroll: ScrollHandle::new(),
            sym: Some(SymQuick {
                repo,
                server,
                items,
                picks: Vec::new(),
            }),
            _sub: sub,
            _list: list,
            _rank: None,
        });
        self.sym_rank(cx);
        cx.notify();
    }

    pub(super) fn sym_rank(&mut self, cx: &mut Context<Self>) {
        let Some(q) = &mut self.quick else {
            return;
        };
        let Some(s) = &mut q.sym else {
            return;
        };
        let query = q.input.read(cx).value().to_string();
        if s.server {
            let LspState::Ready(client) = &self.lsp else {
                return;
            };
            let f = client.workspace_symbols(query.clone());
            q.searching = true;
            q._rank = Some(cx.spawn(async move |this, cx| {
                let hits = f.await.unwrap_or_default();
                let _ = this.update(cx, |v, cx| {
                    let root = v.root.clone();
                    let Some(q) = &mut v.quick else {
                        return;
                    };
                    let Some(s) = &mut q.sym else {
                        return;
                    };
                    let items: Vec<SymItem> = hits
                        .into_iter()
                        .filter_map(|h| {
                            let path = lsp::uri_path(&h.uri)?;
                            let rel = root
                                .as_ref()
                                .and_then(|r| path.strip_prefix(r).ok())
                                .map(|p| p.to_string_lossy().replace('\\', "/"));
                            let place = rel.unwrap_or_else(|| path.display().to_string());
                            Some(SymItem {
                                name: h.name,
                                kind: h.kind,
                                detail: format!("{place}:{}", h.at.line + 1),
                                path,
                                at: At::Lsp(h.at),
                                depth: 0,
                            })
                        })
                        .collect();
                    s.picks = rank_items(&items, &query, SYMBOLS_SHOWN);
                    s.items = Some(Arc::new(items));
                    q.searching = false;
                    q.cursor = 0;
                    q.scroll.scroll_to_item(0);
                    cx.notify();
                });
            }));
            return cx.notify();
        }
        let Some(items) = s.items.clone() else {
            return;
        };
        let limit = if s.repo { SYMBOLS_SHOWN } else { 2000 };
        q._rank = Some(cx.spawn(async move |this, cx| {
            let picks = cx
                .background_spawn(async move { rank_items(&items, &query, limit) })
                .await;
            let _ = this.update(cx, |v, cx| {
                if let Some(q) = &mut v.quick
                    && let Some(s) = &mut q.sym
                {
                    s.picks = picks;
                    q.cursor = 0;
                    q.scroll.scroll_to_item(0);
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn sym_pick(
        &mut self,
        i: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(q) = &self.quick else {
            return;
        };
        let Some(s) = &q.sym else {
            return;
        };
        let i = i.unwrap_or(q.cursor);
        let Some(item) = s
            .picks
            .get(i)
            .and_then(|(n, _)| s.items.as_ref()?.get(*n).cloned())
        else {
            return;
        };
        crate::telemetry::ui(
            cx,
            "files.symbol_open",
            Some(item.name.clone()),
            serde_json::Value::Null,
        );
        self.quick = None;
        match &self.editor {
            Some(e) if self.selected.as_ref() == Some(&item.path) => {
                e.update(cx, |e, cx| e.focus(window, cx))
            }
            _ => self.focus_editor = true,
        }
        self.open_at(item.path, Some(item.at), window, cx);
    }

    pub(super) fn render_sym_quick(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let q = self.quick.as_ref()?;
        let s = q.sym.as_ref()?;
        let theme = cx.theme().clone();
        let strong = gpui::HighlightStyle {
            font_weight: Some(gpui::FontWeight::BOLD),
            color: Some(theme.link),
            ..Default::default()
        };
        let mut list = v_flex()
            .id("files-symbol-list")
            .max_h(px(360.0))
            .overflow_y_scroll()
            .track_scroll(&q.scroll);
        if let Some(items) = &s.items {
            for (i, (n, at)) in s.picks.iter().enumerate() {
                let Some(item) = items.get(*n) else {
                    continue;
                };
                let runs = at.iter().map(|&b| {
                    let len = item.name[b..].chars().next().map_or(1, char::len_utf8);
                    (b..b + len, strong)
                });
                let name = gpui::StyledText::new(item.name.clone()).with_highlights(runs);
                list = list.child(
                    h_flex()
                        .id(("sym", i))
                        .flex_none()
                        .gap_2()
                        .px_3()
                        .py_0p5()
                        .pl(px(12.0 + 12.0 * item.depth as f32))
                        .text_sm()
                        .cursor_pointer()
                        .when(i == q.cursor, |d| d.bg(theme.accent))
                        .hover(|s| s.bg(theme.secondary_hover))
                        .child(
                            div()
                                .flex_none()
                                .w(px(56.0))
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(symbols::kind_label(item.kind)),
                        )
                        .child(div().min_w_0().truncate().child(name))
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(item.detail.clone()),
                        )
                        .on_click(cx.listener(move |v, _, w, cx| v.sym_pick(Some(i), w, cx))),
                );
            }
        }
        let empty = match &s.items {
            None => Some("Reading the repo's symbols…"),
            Some(_) if q.searching => Some("Searching…"),
            Some(items) if items.is_empty() && !s.repo => Some("No symbols found in this file."),
            Some(_) if s.picks.is_empty() && s.server && q.input.read(cx).value().is_empty() => {
                Some("Type a name.")
            }
            Some(_) if s.picks.is_empty() => Some("No symbol matches."),
            _ => None,
        };
        let source = if s.server || (!s.repo && self.symbols_lsp) {
            "From the language server."
        } else {
            "Found by scanning the code: no language server runs for it."
        };
        let panel = v_flex()
            .key_context("QuickOpen")
            .occlude()
            .w(px(640.0))
            .max_w_full()
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius)
            .shadow_lg()
            .child(div().p_2().child(Input::new(&q.input).small()))
            .children(empty.map(|t| {
                div()
                    .px_3()
                    .pb_2()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(t)
            }))
            .child(list.pb_1())
            .child(
                div()
                    .px_3()
                    .pb_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(source),
            );
        let overlay = h_flex()
            .absolute()
            .top_2()
            .left_0()
            .right_0()
            .justify_center()
            .child(panel);
        Some(overlay.into_any_element())
    }

    pub(super) fn toggle_outline(&mut self, cx: &mut Context<Self>) {
        self.outline = !self.outline;
        cx.notify();
    }

    /// The outline: every symbol in the file, the one holding the cursor highlighted.
    pub(super) fn render_outline(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.outline {
            return None;
        }
        let theme = cx.theme().clone();
        let here = self.cursor_symbols(cx).last().map(|s| (s.line, s.col));
        let mut list = v_flex().py_1();
        for (i, s) in self.symbols.iter().enumerate() {
            let (line, col) = (s.line, s.col);
            list = list.child(
                h_flex()
                    .id(("outline", i))
                    .flex_none()
                    .gap_1()
                    .pl(px(8.0 + 12.0 * s.depth as f32))
                    .pr_2()
                    .text_xs()
                    .cursor_pointer()
                    .when(here == Some((line, col)), |d| d.bg(theme.accent))
                    .hover(|s| s.bg(theme.secondary_hover))
                    .child(
                        div()
                            .flex_none()
                            .text_color(theme.muted_foreground)
                            .child(symbols::kind_label(s.kind)),
                    )
                    .child(div().min_w_0().truncate().child(s.name.clone()))
                    .on_click(cx.listener(move |v, _, w, cx| v.go_line(line, col, w, cx))),
            );
        }
        let head = if self.symbols.is_empty() {
            "No symbols"
        } else if self.symbols_lsp {
            "Outline"
        } else {
            "Outline (scanned)"
        };
        Some(
            v_flex()
                .w(px(240.0))
                .h_full()
                .flex_none()
                .border_l_1()
                .border_color(theme.border)
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(head),
                )
                .child(crate::hover_scroll::hover_scroll_list(
                    "files-outline",
                    &self.outline_scroll,
                    list,
                ))
                .into_any_element(),
        )
    }

    /// The bar's path and the symbols around the cursor; a symbol jumps to its line.
    pub(super) fn render_breadcrumbs(&self, path: &Path, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let rel = self.rel(path).replace('\\', "/");
        let sep = || {
            div()
                .flex_none()
                .text_color(theme.muted_foreground)
                .child("›")
        };
        let mut row = h_flex().flex_1().min_w(px(160.0)).gap_1().overflow_hidden();
        let parts: Vec<&str> = rel.split('/').collect();
        for (i, p) in parts.iter().enumerate() {
            if i > 0 {
                row = row.child(sep());
            }
            let last = i + 1 == parts.len();
            let text = if last && self.dirty {
                format!("{p} ●")
            } else {
                p.to_string()
            };
            row = row.child(
                div()
                    .flex_none()
                    .when(!last, |d| d.text_color(theme.muted_foreground))
                    .child(text),
            );
        }
        for (i, s) in self.cursor_symbols(cx).into_iter().enumerate() {
            let (line, col) = (s.line, s.col);
            row = row.child(sep()).child(
                div()
                    .id(("crumb", i))
                    .flex_none()
                    .cursor_pointer()
                    .hover(|d| d.text_color(theme.link))
                    .child(s.name.clone())
                    .on_click(cx.listener(move |v, _, w, cx| v.go_line(line, col, w, cx))),
            );
        }
        row.into_any_element()
    }

    /// Sticky scroll: the lines of the symbols the top of the view is inside, pinned over it.
    pub(super) fn render_sticky(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let editor = self.editor.as_ref()?;
        let e = editor.read(cx);
        let top = super::files_minimap::on_screen(e)?.0 as u32;
        let mut heads = symbols::sticky(&self.symbols, top, 3);
        // The headers hide the first lines of the view: what is under them counts too.
        if !heads.is_empty() {
            heads = symbols::sticky(&self.symbols, top + heads.len() as u32, 3);
        }
        if heads.is_empty() {
            return None;
        }
        let lh = e.line_height()?;
        let x = e.text_origin_offset().unwrap_or(px(0.0));
        let theme = cx.theme().clone();
        let mut rows = v_flex();
        for (i, s) in heads.iter().enumerate() {
            let text = e.text().slice_line(s.line as usize).to_string();
            let (line, col) = (s.line, s.col);
            rows = rows.child(
                div()
                    .id(("sticky", i))
                    .h(lh)
                    .pl(x)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .cursor_pointer()
                    .hover(|d| d.bg(theme.secondary_hover))
                    .child(SharedString::from(text.trim_end().to_string()))
                    .on_click(cx.listener(move |v, _, w, cx| v.go_line(line, col, w, cx))),
            );
        }
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                // Leaves the scrollbar and its marks uncovered.
                .right(px(14.0))
                .bg(theme.background)
                .border_b_1()
                .border_color(theme.border)
                .shadow_sm()
                .font_family(theme.mono_font_family.clone())
                .text_size(theme.mono_font_size)
                .line_height(lh)
                .child(rows)
                .into_any_element(),
        )
    }

    /// Alt+Z: long lines wrap, or scroll sideways.
    pub(super) fn toggle_wrap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.wrap = !self.wrap;
        let wrap = self.wrap;
        for e in self.editor.iter().chain(self.changes.editors()) {
            e.update(cx, |e, cx| e.set_soft_wrap(wrap, window, cx));
        }
        cx.notify();
    }

    /// `/` in the file tree: find in the open file, or in every file when none is open.
    pub(super) fn find_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.editor {
            Some(e) => e.update(cx, |e, cx| {
                e.focus(window, cx);
                e.open_search(false, cx);
            }),
            None => self.open_quick(true, window, cx),
        }
    }

    /// The file tabs; a single click previews (italic), a double click keeps it.
    pub(super) fn render_tabs(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.tabs.is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let active = self.active_tab();
        let mut row = h_flex()
            .id("files-tabs")
            .flex_none()
            .w_full()
            .overflow_x_scroll()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.secondary);
        for (i, t) in self.tabs.iter().enumerate() {
            let name = t
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let on = active == Some(i);
            let dirty = on && self.dirty;
            let path = t.path.clone();
            row = row.child(
                h_flex()
                    .id(("tab", i))
                    .debug_selector(move || format!("file-tab-{i}"))
                    .flex_none()
                    .gap_1()
                    .pl_3()
                    .pr_1()
                    .py_1()
                    .text_xs()
                    .cursor_pointer()
                    .border_r_1()
                    .border_color(theme.border)
                    .when(on, |d| d.bg(theme.background))
                    .when(!on, |d| d.text_color(theme.muted_foreground))
                    .hover(|s| s.bg(theme.secondary_hover))
                    .child(div().when(t.preview, |d| d.italic()).child(name))
                    .child(
                        div()
                            .id(("tab-close", i))
                            .w(px(16.0))
                            .text_center()
                            .rounded(theme.radius)
                            .hover(|s| s.bg(theme.muted))
                            .child(if dirty { "●" } else { "×" })
                            .tooltip(|w, cx| {
                                let keys = crate::keymap::display_keys(super::CLOSE_KEYS);
                                let tip = format!("Close ({keys}, or :q in vim)");
                                gpui_component::tooltip::Tooltip::new(tip).build(w, cx)
                            })
                            .on_click(cx.listener(move |v, _, w, cx| {
                                cx.stop_propagation();
                                v.close_tab(i, w, cx);
                            })),
                    )
                    .on_aux_click(crate::middle_click::middle_click(
                        cx.listener(move |v, _, w, cx| v.close_tab(i, w, cx)),
                    ))
                    .on_click(cx.listener(move |v, ev: &gpui::ClickEvent, w, cx| {
                        if ev.click_count() > 1 {
                            v.keep_tab(&path, cx);
                        } else {
                            v.open_at(path.clone(), None, w, cx);
                        }
                    })),
            );
        }
        Some(row.into_any_element())
    }

    /// Every diagnostic the server sent, by file; a click opens it.
    pub(super) fn render_problems(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.problems {
            return None;
        }
        let theme = cx.theme().clone();
        let mut files: Vec<(&PathBuf, &Vec<lt::Diagnostic>)> = self.diags.iter().collect();
        files.sort_by_key(|(p, _)| p.as_path());
        let mut list = v_flex();
        let mut n = 0usize;
        for (path, diags) in files {
            for d in diags {
                let (word, color) = match d.severity {
                    Some(lt::DiagnosticSeverity::ERROR) => ("Error", theme.danger),
                    Some(lt::DiagnosticSeverity::WARNING) => ("Warning", theme.warning),
                    _ => ("Info", theme.info),
                };
                let place = format!("{}:{}", self.rel(path), d.range.start.line + 1);
                let (p, at) = (path.clone(), d.range.start);
                let message = d.message.lines().next().unwrap_or_default().to_string();
                list = list.child(
                    h_flex()
                        .id(("problem", n))
                        .gap_3()
                        .px_3()
                        .py_0p5()
                        .text_sm()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.secondary_hover))
                        .child(div().flex_none().w(px(56.0)).text_color(color).child(word))
                        .child(div().flex_none().text_color(theme.link).child(place))
                        .child(
                            div()
                                .truncate()
                                .text_color(theme.muted_foreground)
                                .child(message),
                        )
                        .on_click(cx.listener(move |v, _, w, cx| {
                            v.open_at(p.clone(), Some(At::Lsp(at)), w, cx)
                        })),
                );
                n += 1;
            }
        }
        let head = match n {
            0 if matches!(self.lsp, LspState::Ready(_)) => "No problems.".to_string(),
            0 => format!(
                "No problems known. {}",
                (self.lsp_status()).unwrap_or_else(|| "No language server is running.".into())
            ),
            n => format!("{n} problems. F8 and Shift+F8 step through this file's."),
        };
        Some(self.bottom_panel("problems", head, list, &self.problems_scroll, cx))
    }

    /// A panel under the editor with a heading, a Close link and a scrolling body.
    fn bottom_panel(
        &self,
        id: &'static str,
        head: String,
        body: impl IntoElement,
        scroll: &ScrollHandle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        v_flex()
            .flex_none()
            .max_h(px(220.0))
            .border_t_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .justify_between()
                    .px_3()
                    .py_1()
                    .text_sm()
                    .child(head)
                    .child(
                        div()
                            .id(id)
                            .cursor_pointer()
                            .text_color(theme.muted_foreground)
                            .child("Close")
                            .on_click(cx.listener(move |v, _, _, cx| {
                                match id {
                                    "problems" => v.problems = false,
                                    _ => v.peek = None,
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(crate::hover_scroll::hover_scroll(id, scroll, body))
            .into_any_element()
    }

    /// Alt+F12: the definition under the cursor, in a read-only editor under this one.
    pub(super) fn peek_definition(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.peek.take().is_some() {
            return cx.notify();
        }
        let (LspState::Ready(client), Some(editor), Some(uri)) =
            (&self.lsp, &self.editor, &self.doc)
        else {
            let why = match &self.lsp {
                LspState::Off(s) | LspState::Failed(s) | LspState::Starting(s) => s,
                _ => "None runs for this kind of file.",
            };
            self.note = Some(format!("Peek definition needs a language server. {why}"));
            return cx.notify();
        };
        let e = editor.read(cx);
        let at = lsp::to_lsp(e.text(), e.text().offset_to_position(e.cursor()));
        crate::telemetry::ui(
            cx,
            "lsp.peek",
            Some(uri.to_string()),
            serde_json::Value::Null,
        );
        let f = client.definition(uri.clone(), at);
        cx.spawn_in(window, async move |this, cx| {
            let found = cx
                .background_spawn(async move {
                    let link = f.await?.into_iter().next().ok_or("No definition found.")?;
                    let path =
                        lsp::uri_path(&link.target_uri).ok_or("The definition is not a file.")?;
                    let text = read_text(&path)?;
                    Ok::<_, String>((path, link.target_selection_range.start, text))
                })
                .await;
            let _ = this.update_in(cx, |v, window, cx| {
                match found {
                    Ok((path, at, text)) => {
                        let lang = super::language_for(&path);
                        let wrap = v.wrap;
                        let editor = cx.new(|cx| {
                            EditorState::new(window, cx)
                                .language(lang)
                                .soft_wrap(wrap)
                                .default_value(text)
                        });
                        let at = editor.update(cx, |e, cx| {
                            let at = lsp::from_lsp(e.text(), at);
                            e.set_cursor_position(at, window, cx);
                            at
                        });
                        v.peek = Some(Peek { path, at, editor });
                    }
                    Err(e) => v.note = Some(format!("Peek: {e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_peek(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let peek = self.peek.as_ref()?;
        let theme = cx.theme().clone();
        let place = format!("{}:{}", self.rel(&peek.path), peek.at.line + 1);
        let (path, at) = (peek.path.clone(), peek.at);
        Some(
            v_flex()
                .flex_none()
                .h(px(260.0))
                .border_t_1()
                .border_color(theme.border)
                .child(
                    h_flex()
                        .gap_3()
                        .px_3()
                        .py_1()
                        .text_sm()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(format!("Peek: {place}")),
                        )
                        .child(
                            div()
                                .id("peek-open")
                                .cursor_pointer()
                                .text_color(theme.link)
                                .child("Open")
                                .on_click(cx.listener(move |v, _, w, cx| {
                                    v.peek = None;
                                    v.open_at(path.clone(), Some(At::Char(at)), w, cx);
                                })),
                        )
                        .child(
                            div()
                                .id("peek-close")
                                .cursor_pointer()
                                .text_color(theme.muted_foreground)
                                .child("Close (Alt+F12)")
                                .on_click(cx.listener(|v, _, _, cx| {
                                    v.peek = None;
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div().flex_1().min_h_0().child(
                        Editor::new(&peek.editor)
                            .readonly(true)
                            .bordered(false)
                            .h_full(),
                    ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str) -> SymItem {
        SymItem {
            name: name.into(),
            kind: lt::SymbolKind::FUNCTION,
            detail: String::new(),
            path: PathBuf::new(),
            at: At::Char(lt::Position::default()),
            depth: 0,
        }
    }

    #[test]
    fn symbols_rank_by_fuzzy_match_and_list_in_order_when_empty() {
        let items = [item("render"), item("refresh_ruler"), item("open_at")];
        assert_eq!(
            rank_items(&items, "", 10)
                .iter()
                .map(|p| p.0)
                .collect::<Vec<_>>(),
            [0, 1, 2]
        );
        let r = rank_items(&items, "rr", 10);
        assert_eq!(r[0].0, 1, "word starts win: refresh_ruler");
        assert!(rank_items(&items, "zz", 10).is_empty());
        assert_eq!(rank_items(&items, "", 2).len(), 2, "capped");
    }
}
