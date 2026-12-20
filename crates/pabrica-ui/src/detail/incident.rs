//! Acknowledge and Resolve on an incident row. They reach PagerDuty only from these clicks.

use gpui::{Context, IntoElement, ParentElement, Styled};
use gpui_component::button::Button;
use gpui_component::{Sizable, h_flex};
use pabrica_core::{Command, IncidentStatus, Row, RowKind};

use super::DetailPane;

/// The buttons for an open incident row; `None` for any other row.
pub(super) fn actions(row: &Row, cx: &mut Context<DetailPane>) -> Option<impl IntoElement> {
    if row.kind != RowKind::Incident || !row.is_open() {
        return None;
    }
    let button = |status: IncidentStatus, label: &'static str, done: &'static str| {
        let id = row.id.0.clone();
        Button::new(label)
            .label(label)
            .outline()
            .small()
            .on_click(cx.listener(move |pane, _, _, cx| {
                let cmd = set_status(&id, status);
                pane.run(vec![cmd], done, cx);
            }))
    };
    Some(
        h_flex()
            .gap_2()
            .child(button(
                IncidentStatus::Acknowledged,
                "Acknowledge",
                "Acknowledged in PagerDuty",
            ))
            .child(button(
                IncidentStatus::Resolved,
                "Resolve",
                "Resolved in PagerDuty",
            )),
    )
}

/// The command a button sends: the engine finds the incident from its row.
fn set_status(row: &str, status: IncidentStatus) -> Command {
    Command::IncidentSetStatus {
        id: row.to_owned(),
        status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_buttons_name_the_row_and_are_window_only() {
        let c = set_status("row_1", IncidentStatus::Resolved);
        assert!(c.ui_only());
        assert_eq!(
            c,
            Command::IncidentSetStatus {
                id: "row_1".into(),
                status: IncidentStatus::Resolved
            }
        );
    }
}
