//! Copying text off the DevOps page: mouse-selectable text runs, and the plain text a
//! right-click "Copy" puts on the clipboard.

use gpui::{App, ClipboardItem, ElementId, SharedString, Window};
use gpui_base::SelectableText;
use gpui_component::WindowExt as _;
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use pabrica_core::{LogLine, PodLogLine};
use std::rc::Rc;

use crate::link_picker::{Item, open_titled};

/// Text the mouse can select; `Ctrl+C` copies the selection (gpui-base's Root binds it).
pub fn sel(id: impl Into<ElementId>, text: impl Into<SharedString>) -> SelectableText {
    SelectableText::new(id, text)
}

pub fn copy(text: impl Into<String>, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
}

/// A menu entry that copies `text`.
pub fn copy_item(label: impl Into<SharedString>, text: String) -> PopupMenuItem {
    PopupMenuItem::new(label).on_click(move |_, _, cx| copy(text.clone(), cx))
}

/// What a right-click menu copies: each line of it with its text.
pub type Copies = Vec<(&'static str, SharedString)>;

pub fn copies_menu(menu: PopupMenu, copies: Copies) -> PopupMenu {
    copies.into_iter().fold(menu, |menu, (label, text)| {
        menu.item(copy_item(label, text.into()))
    })
}

/// The right-click menus of a list with no cursor, by key: first the item, then what to copy.
pub fn pick_copies(things: Vec<(String, Copies)>, window: &mut Window, cx: &mut App) {
    if things.is_empty() {
        return window.push_notification("Nothing here to copy.", cx);
    }
    let items = things.into_iter().map(|(label, copies)| Item {
        label,
        does: Rc::new(move |window, cx| {
            let items = copies.iter().cloned().map(|(label, text)| Item {
                label: label.into(),
                does: Rc::new(move |_, cx| copy(text.clone(), cx)),
            });
            let title = "Copy  (j k move · Enter copies · Esc closes)";
            open_titled(title, items.collect(), false, window, cx);
        }),
    });
    let title = "Copy from  (j k move · Enter picks · / filters · Esc closes)";
    open_titled(title, items.collect(), false, window, cx);
}

/// One pod log line as `kubectl logs` prints it, with `[container]` first when there are several.
pub fn pod_line_text(l: &PodLogLine, multi: bool) -> String {
    if multi {
        format!("[{}] {}", l.container, l.text)
    } else {
        l.text.clone()
    }
}

/// The whole pod log, one line per entry.
pub fn pod_log_text(lines: &[PodLogLine], multi: bool) -> String {
    lines
        .iter()
        .map(|l| pod_line_text(l, multi))
        .collect::<Vec<_>>()
        .join("\n")
}

/// One CloudWatch line with its UTC time and where it came from.
pub fn log_line_text(l: &LogLine) -> String {
    format!(
        "{} {} {} {}",
        l.at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        l.source,
        l.group,
        l.message
    )
}

pub fn log_lines_text(lines: &[LogLine]) -> String {
    lines
        .iter()
        .map(log_line_text)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Table cells as one tab-separated line, so it pastes into a spreadsheet row.
pub fn row_text(cells: impl IntoIterator<Item = String>) -> String {
    cells.into_iter().collect::<Vec<_>>().join("\t")
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    fn pod_line(container: &str, text: &str) -> PodLogLine {
        PodLogLine {
            at: None,
            container: container.into(),
            text: text.into(),
        }
    }

    #[test]
    fn pod_logs_copy_with_the_container_only_when_there_are_several() {
        let lines = [pod_line("app", "started"), pod_line("sidecar", "ready")];
        assert_eq!(pod_log_text(&lines[..1], false), "started");
        assert_eq!(pod_log_text(&lines, true), "[app] started\n[sidecar] ready");
        assert_eq!(pod_log_text(&[], true), "");
    }

    #[test]
    fn log_lines_copy_with_time_source_and_group() {
        let l = LogLine {
            at: "2026-12-21T09:30:00.250Z".parse().unwrap(),
            source: "api".into(),
            group: "/aws/lambda/api".into(),
            stream: None,
            message: "GET /health 200".into(),
            trace: None,
            event: None,
        };
        assert_eq!(
            log_line_text(&l),
            "2026-12-21T09:30:00.250Z api /aws/lambda/api GET /health 200"
        );
        assert_eq!(log_lines_text(&[l.clone(), l]).lines().count(), 2);
    }

    #[test]
    fn rows_copy_tab_separated() {
        assert_eq!(row_text(["web-1".into(), "1/1".into()]), "web-1\t1/1");
    }

    #[gpui::test]
    fn copy_writes_the_clipboard(cx: &mut TestAppContext) {
        cx.update(|cx| copy("web-7d9f", cx));
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()),
            Some("web-7d9f".into())
        );
    }
}
