//! The verify matrix on a task or row: environments down, screen sizes across, one verdict per cell.

use super::caret::words;
use gpui::{
    AnyElement, Context, Hsla, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use pabrica_core::{Artifact, Verdict, VerifyMatrix};

use super::DetailPane;

const NAME_W: f32 = 160.0;
const CELL_W: f32 = 130.0;

/// The screenshots of the matrix, each with its name.
pub(super) fn shots(artifacts: &[Artifact]) -> Vec<(String, std::path::PathBuf)> {
    let m = VerifyMatrix::from_artifacts(artifacts);
    let mut out = Vec::new();
    for (e, env) in m.environments.iter().enumerate() {
        for (v, size) in m.viewports.iter().enumerate() {
            if let Some(path) = m.cell(e, v).and_then(|c| c.screenshot.clone()) {
                out.push((format!("Screenshot: {env}, {size}"), path));
            }
        }
    }
    out
}

/// The matrix built from `verdict` artifacts, or nothing when there are none.
pub(super) fn matrix_view(
    id: &str,
    artifacts: &[Artifact],
    cx: &Context<DetailPane>,
) -> Option<AnyElement> {
    let m = VerifyMatrix::from_artifacts(artifacts);
    if m.is_empty() {
        return None;
    }
    let theme = cx.theme().clone();
    let colour = |v: Verdict| -> Hsla {
        match v {
            Verdict::Pass => theme.success,
            Verdict::Fail => theme.danger,
            Verdict::Blocked => theme.warning,
        }
    };
    let (pass, fail, blocked) = m.counts();
    let mut head = h_flex()
        .gap_1()
        .child(div().w(px(NAME_W)).text_xs().child(words("Environment")));
    for v in &m.viewports {
        head = head.child(div().w(px(CELL_W)).text_xs().child(words(v.clone())));
    }
    let mut table = v_flex()
        .gap_1()
        .child(
            h_flex()
                .gap_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(words(format!(
                    "{pass} pass · {fail} fail · {blocked} blocked"
                )))
                .children((!shots(artifacts).is_empty()).then(|| crate::keymap::key_hint("G X"))),
        )
        .child(head.text_color(theme.muted_foreground));
    for (e, env) in m.environments.iter().enumerate() {
        let mut line = h_flex()
            .gap_1()
            .items_start()
            .child(div().w(px(NAME_W)).text_sm().child(words(env.clone())));
        for v in 0..m.viewports.len() {
            let cell = div()
                .id(SharedString::from(format!("{id}-verify-{e}-{v}")))
                .w(px(CELL_W))
                .p_1()
                .rounded_sm()
                .border_1();
            let cell = match m.cell(e, v) {
                None => cell
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(words("not run")),
                Some(c) => {
                    let col = colour(c.verdict);
                    let mut cell = cell.border_color(col).child(
                        div()
                            .text_xs()
                            .text_color(col)
                            .child(words(c.verdict.label().to_uppercase())),
                    );
                    if !c.note.trim().is_empty() {
                        cell = cell.child(div().text_xs().child(words(c.note.clone())));
                    }
                    match c.screenshot.clone() {
                        Some(path) => cell
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.secondary))
                            .on_click(move |_, _, cx| crate::webview::open_image(&path, cx)),
                        None => cell,
                    }
                }
            };
            line = line.child(cell);
        }
        table = table.child(line);
    }
    Some(table.into_any_element())
}
