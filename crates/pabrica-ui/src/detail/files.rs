//! The row's Files tab: a file tree over the row's folder and the picked file, read-only, with
//! syntax highlighting. The first step of the built-in code editor (later.md).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};
use gpui_component::input::{Editor, EditorState};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use pabrica_core::{Command, EngineHandle, Reply, RowId};

/// Folders the tree leaves out: version control and build output.
const SKIP: [&str; 7] = [
    ".git",
    "target",
    "node_modules",
    "bin",
    "obj",
    ".vs",
    "dist",
];
/// Files bigger than this are not opened.
const MAX_BYTES: u64 = 2 * 1024 * 1024;
/// The tree stops listing after this many lines.
const MAX_ROWS: usize = 5000;

/// One line of the tree.
#[derive(Clone, Debug, PartialEq)]
pub struct TreeRow {
    pub depth: usize,
    pub path: PathBuf,
    pub dir: bool,
}

/// The tree under `root`, opening only the folders in `open`: folders first, then by name.
pub fn tree_rows(root: &Path, open: &BTreeSet<PathBuf>) -> Vec<TreeRow> {
    fn walk(dir: &Path, depth: usize, open: &BTreeSet<PathBuf>, out: &mut Vec<TreeRow>) {
        let mut entries: Vec<(bool, String, PathBuf)> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let is_dir = e.file_type().ok()?.is_dir();
                (!(is_dir && SKIP.contains(&name.as_str()))).then(|| (is_dir, name, e.path()))
            })
            .collect();
        entries.sort_by_key(|(d, n, _)| (!*d, n.to_lowercase()));
        for (is_dir, _, path) in entries {
            if out.len() >= MAX_ROWS {
                return;
            }
            let expand = is_dir && open.contains(&path);
            out.push(TreeRow {
                depth,
                path: path.clone(),
                dir: is_dir,
            });
            if expand {
                walk(&path, depth + 1, open, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, 0, open, &mut out);
    out
}

/// The highlighter language for a file, from its extension; plain text when unknown.
pub fn language_for(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    match ext.as_str() {
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "js" | "jsx" | "mjs" | "cjs" => "javascript",
        "cs" => "csharp",
        "c" | "cc" | "cpp" | "cxx" | "h" | "hh" | "hpp" | "hxx" => "cpp",
        "yaml" | "yml" => "yaml",
        "rs" => "rust",
        "json" => "json",
        "md" => "markdown",
        _ => "text",
    }
}

/// A file's text, or why it is not shown.
pub fn read_text(path: &Path) -> Result<String, String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_BYTES {
        return Err(format!("Too big to show ({} KB).", size / 1024));
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    if bytes.iter().take(8192).any(|b| *b == 0) {
        return Err("A binary file.".into());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub struct FilesView {
    root: Option<PathBuf>,
    error: Option<String>,
    open: BTreeSet<PathBuf>,
    selected: Option<PathBuf>,
    editor: Option<Entity<EditorState>>,
    note: Option<String>,
    tree_scroll: ScrollHandle,
}

impl FilesView {
    /// Asks the engine for the row's folder (readying its worktree or clone if needed).
    pub fn new(engine: EngineHandle, row: RowId, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            let reply = engine.call(Command::RowFolder { id: row }).await;
            let _ = this.update(cx, |v, cx| {
                match reply {
                    Ok(Reply::Folder { path }) => v.root = Some(path),
                    Ok(_) => v.error = Some("The engine sent no folder.".into()),
                    Err(e) => v.error = Some(e.message),
                }
                cx.notify();
            });
        })
        .detach();
        Self {
            root: None,
            error: None,
            open: BTreeSet::new(),
            selected: None,
            editor: None,
            note: None,
            tree_scroll: ScrollHandle::new(),
        }
    }

    /// Demo steps only: opens the folders on the way to `rel`, then the file.
    #[cfg(debug_assertions)]
    pub fn open_rel(&mut self, rel: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else {
            return;
        };
        let path = root.join(rel);
        self.open.extend(
            path.ancestors()
                .skip(1)
                .take_while(|p| p.starts_with(&root) && *p != root)
                .map(Path::to_path_buf),
        );
        self.click(
            &TreeRow {
                depth: 0,
                path,
                dir: false,
            },
            window,
            cx,
        );
    }

    fn click(&mut self, row: &TreeRow, window: &mut Window, cx: &mut Context<Self>) {
        if row.dir {
            if !self.open.remove(&row.path) {
                self.open.insert(row.path.clone());
            }
        } else {
            self.selected = Some(row.path.clone());
            match read_text(&row.path) {
                Ok(text) => {
                    let lang = language_for(&row.path);
                    self.editor = Some(cx.new(|cx| {
                        EditorState::new(window, cx)
                            .language(lang)
                            .soft_wrap(false)
                            .default_value(text)
                    }));
                    self.note = None;
                }
                Err(e) => {
                    self.editor = None;
                    self.note = Some(e);
                }
            }
        }
        cx.notify();
    }
}

impl Render for FilesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let muted = |t: String| {
            div()
                .p_3()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(t)
        };
        let Some(root) = self.root.clone() else {
            let text = match &self.error {
                Some(e) => format!("Could not open the row's folder: {e}"),
                None => "Getting the row's folder ready…".into(),
            };
            return div().size_full().child(muted(text)).into_any_element();
        };
        let mut list = v_flex().py_1();
        for (i, row) in tree_rows(&root, &self.open).into_iter().enumerate() {
            let name = row
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let mark = match (row.dir, self.open.contains(&row.path)) {
                (true, true) => "▾ ",
                (true, false) => "▸ ",
                _ => "  ",
            };
            let picked = self.selected.as_ref() == Some(&row.path);
            let r = row.clone();
            list = list.child(
                div()
                    .id(("file", i))
                    .pl(px(8.0 + 14.0 * row.depth as f32))
                    .pr_2()
                    .py_0p5()
                    .text_sm()
                    .truncate()
                    .cursor_pointer()
                    .when(picked, |d| d.bg(theme.accent))
                    .hover(|s| s.bg(theme.secondary_hover))
                    .child(SharedString::from(format!("{mark}{name}")))
                    .on_click(cx.listener(move |v, _, window, cx| v.click(&r, window, cx))),
            );
        }
        let right = match (&self.editor, &self.note) {
            (Some(state), _) => div()
                .size_full()
                .child(Editor::new(state).readonly(true).bordered(false).h_full())
                .into_any_element(),
            (None, Some(n)) => muted(n.clone()).into_any_element(),
            (None, None) => muted("Pick a file on the left.".into()).into_any_element(),
        };
        h_flex()
            .size_full()
            .items_start()
            .child(
                v_flex()
                    .w(px(260.0))
                    .h_full()
                    .flex_none()
                    .border_r_1()
                    .border_color(theme.border)
                    .child(crate::hover_scroll::hover_scroll(
                        "files-tree",
                        &self.tree_scroll,
                        list,
                    )),
            )
            .child(div().flex_1().min_w_0().h_full().child(right))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tree_lists_folders_first_skips_build_output_and_opens_on_request() {
        let root = std::env::temp_dir().join(format!("pabrica-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in ["src", "target", ".git", "docs"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        for f in ["src/main.rs", "README.md", "b.txt"] {
            std::fs::write(root.join(f), "x").unwrap();
        }
        let names = |rows: Vec<TreeRow>| -> Vec<String> {
            rows.iter()
                .map(|r| {
                    format!(
                        "{}{}",
                        " ".repeat(r.depth),
                        r.path.file_name().unwrap().to_string_lossy()
                    )
                })
                .collect()
        };
        assert_eq!(
            names(tree_rows(&root, &BTreeSet::new())),
            ["docs", "src", "b.txt", "README.md"]
        );
        let open = BTreeSet::from([root.join("src")]);
        assert_eq!(
            names(tree_rows(&root, &open)),
            ["docs", "src", " main.rs", "b.txt", "README.md"]
        );

        std::fs::write(root.join("bin.dat"), [0u8, 1, 2]).unwrap();
        assert!(read_text(&root.join("bin.dat")).is_err());
        assert_eq!(read_text(&root.join("b.txt")).unwrap(), "x");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn languages_follow_the_extension() {
        assert_eq!(language_for(Path::new("a/App.tsx")), "tsx");
        assert_eq!(language_for(Path::new("Door.cs")), "csharp");
        assert_eq!(language_for(Path::new("x.HPP")), "cpp");
        assert_eq!(language_for(Path::new("ci.yml")), "yaml");
        assert_eq!(language_for(Path::new("Makefile")), "text");
    }
}
