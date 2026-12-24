//! Buttons of the library show a key (`buttons.rs`). This finds the other things that take a click.

use std::path::Path;

const CURSOR: &str = "the cursor of the list gets to it, and Enter opens it";
const LINKS: &str = "g x lists it";
const TAB_KEYS: &str = "] and [, Ctrl+PageDown and Ctrl+PageUp";
const TOOLBAR: &str = "a button of the toolbar, with its key on it";

/// `(file, id, how a key does it)`. The id is as in the source, or the start of the element.
const BY_KEY: &[(&str, &str, &str)] = &[
    ("board/view.rs", "(id, index", "o"),
    ("board/view.rs", "add-task", "t"),
    ("board/view.rs", "card-{}", CURSOR),
    ("board/view.rs", "closed", "x"),
    ("board/view.rs", "closed-hide", "x"),
    (
        "board/view.rs",
        "d.text_color(theme.info)",
        "g x in its pane",
    ),
    (
        "board/view.rs",
        "graveyard-heading",
        "G, and Space M G in vim style",
    ),
    ("board/view.rs", "hold", "Shift+H"),
    ("board/view.rs", "pr-line", "o"),
    ("board/view.rs", "row-header", CURSOR),
    (
        "board/view.rs",
        "wi-parent",
        "g x in the pane of the work item",
    ),
    ("board/view.rs", "yolo", "Ctrl+Alt+Y"),
    ("detail/files.rs", "file", CURSOR),
    ("detail/files.rs", "line(i)", CURSOR),
    ("detail/files.rs", "ref", "Alt+Shift+R"),
    (
        "detail/files_changes.rs",
        "files-changes-head",
        "Ctrl+Alt+G picks one of its files",
    ),
    ("detail/files_outline.rs", "crumb", "Ctrl+Shift+O"),
    ("detail/files_outline.rs", "outline", "Ctrl+Shift+O"),
    ("detail/files_outline.rs", "problem", "F8"),
    ("detail/files_outline.rs", "self.strip", TAB_KEYS),
    ("detail/files_outline.rs", "sticky", "Ctrl+Shift+O"),
    ("detail/files_outline.rs", "sym", CURSOR),
    ("detail/ghplus.rs", "pr-spec", LINKS),
    ("detail/pr_page.rs", "row.cursor_pointer()", LINKS),
    ("detail/remote.rs", "pr-jump", "n and p"),
    ("detail/remote.rs", "return card", "z o"),
    ("detail/remote.rs", "wi-link", LINKS),
    ("detail/verify.rs", "Some(path) => cell", LINKS),
    ("detail/views.rs", "desc-edit", "the Edit key"),
    (
        "detail/views.rs",
        "detail-short-ref",
        "Shift+F10 on the board: Copy row ref or task ref",
    ),
    ("detail/views.rs", "detail-title", "the Edit key"),
    ("detail/views.rs", "detail-yolo", "Ctrl+Alt+Y"),
    ("detail/views.rs", "let line = line", LINKS),
    ("detail/views.rs", "row-task", LINKS),
    (
        "devops/kube_table.rs",
        "kube-star-{ix}",
        "the star keys of the table",
    ),
    (
        "devops/metrics.rs",
        "metrics-legend-{dash}-{panel}-{i}",
        "f",
    ),
    ("devops/mod.rs", "line-trace-{i}", "Enter on the line"),
    ("devops/mod.rs", "trace-{}", "t"),
    ("history.rs", "group.clone(", CURSOR),
    ("logs/cloud.rs", "logs-star", "the star key of the list"),
    ("logs/mod.rs", ".child(", TOOLBAR),
    ("logs/mod.rs", ".map(|(i, (side, id, label))| {", TAB_KEYS),
    ("logs/mod.rs", "h_flex()", TOOLBAR),
    ("logs/mod.rs", "self.strip", TAB_KEYS),
    ("logs/rows.rs", "el.relative()", CURSOR),
    ("markdown.rs", "id", LINKS),
    ("panel.rs", "id", "Alt+Shift+Left and Right"),
    ("panel.rs", "sidebar-agents-resize", "Alt+Shift+Up and Down"),
    ("rest/mod.rs", "rest-file", CURSOR),
    ("rest/mod.rs", "rest-files", "F2"),
    ("rest/mod.rs", "rest-request", CURSOR),
    ("settings/mod.rs", "section-{}", CURSOR),
    (
        "settings/sections.rs",
        "SharedString::from(key.clone(",
        "Tab, then Enter",
    ),
    ("settings/usage.rs", "r.cursor_pointer()", "o"),
    ("shell/tabs.rs", "self.strip", TAB_KEYS),
    (
        "sidebar/lights.rs",
        "id",
        "the section of the service in Settings",
    ),
    ("sidebar/mod.rs", "board-kind", CURSOR),
    ("sidebar/mod.rs", "devops-view", CURSOR),
    ("sidebar/mod.rs", "fold.key(", "z p, z r and z a"),
    ("sidebar/render.rs", "line.cursor_pointer()", CURSOR),
    ("sidebar/render.rs", "sidebar-row", CURSOR),
    ("snooze_picker.rs", "snooze-pick", CURSOR),
    ("timesheet/mod.rs", "ts-cell-{i}-{j}", CURSOR),
    ("timesheet/mod.rs", "ts-ev-{i}-{j}", CURSOR),
    ("timesheet/mod.rs", "ts-pick", CURSOR),
    (
        "timesheet/mod.rs",
        "ts-task-name",
        "the cursor of the cells",
    ),
    ("toast.rs", "feed", CURSOR),
    ("toast.rs", "toast-line", "the key in its tooltip"),
    ("todo/mod.rs", ".child(", "c, then the arrows"),
    ("todo/mod.rs", "chips = chips.child(", "o"),
    (
        "todo/mod.rs",
        "crate::theme::keyboard_cursor(chip(\"ed-due\".into(), due, cx), on(0), true, cx)",
        "c, then the arrows",
    ),
    ("todo/mod.rs", "group.clone(", CURSOR),
    ("todo/mod.rs", "meta = meta.child(", "c, then the arrows"),
    ("todo/mod.rs", "preview = preview.child(", "Alt+X"),
    ("webview.rs", "id", "g x or o"),
];

/// Elements that take the keys on their own, or that `buttons.rs` looks at.
const LIBRARY: &[&str] = &[
    "Button::new",
    "MenuItem::new",
    "Checkbox::new",
    "Switch::new",
    "ComponentTab::new",
    "button(",
    "menu.item(",
    "pin_icon(",
    "tool(",
];

fn files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let path = e.path();
        if path.is_dir() {
            files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// What takes the click on `lines[at]`: its id, or else the start of its element.
fn taker(lines: &[&str], at: usize) -> Option<String> {
    let depth = indent(lines[at]);
    let mut id = None;
    for i in (0..at).rev().filter(|i| !lines[*i].trim().is_empty()) {
        let line = lines[i].trim();
        if indent(lines[i]) == depth && id.is_none() && line.starts_with(".id(") {
            let near = lines[i..at].iter().take(3).copied().collect::<String>();
            let named = near.split('"').nth(1).map(str::to_owned);
            id = Some(named.unwrap_or_else(|| line[4..].trim_end_matches(')').to_owned()));
        }
        if indent(lines[i]) < depth {
            let ours = LIBRARY.iter().any(|l| line.contains(l));
            return (!ours).then(|| id.unwrap_or_else(|| line.to_owned()));
        }
    }
    id
}

fn found() -> Vec<(String, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let (mut all, mut out) = (Vec::new(), Vec::new());
    files(&root, &mut all);
    for path in all {
        let name = path
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if name.contains("test") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            if line.trim_start().starts_with(".on_click(")
                && let Some(t) = taker(&lines, i)
            {
                out.push((name.clone(), t));
            }
        }
    }
    out
}

#[test]
fn what_takes_a_click_and_is_no_button_has_a_key() {
    let found = found();
    assert!(found.len() > 40, "the search finds them: {}", found.len());
    let known = |f: &str, t: &str| BY_KEY.iter().any(|(a, b, _)| (*a, *b) == (f, t));
    let new: Vec<_> = found.iter().filter(|(f, t)| !known(f, t)).collect();
    assert!(
        new.is_empty(),
        "give these a key, then list them in BY_KEY:\n{new:#?}"
    );
    let gone = |(f, t, _): &&(&str, &str, &str)| {
        !found
            .iter()
            .any(|(a, b)| (a, b) == (&f.to_string(), &t.to_string()))
    };
    let old: Vec<_> = BY_KEY.iter().filter(gone).collect();
    assert!(old.is_empty(), "these are gone from the source:\n{old:#?}");
}
