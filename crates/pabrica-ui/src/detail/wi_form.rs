//! The Work item tab, laid out like the Azure DevOps work item form: a coloured header with the
//! title, people, tags and the State / Area grid, then Description, Details and Links columns.

use super::caret::words;
use gpui::{Context, Div, Hsla, IntoElement, ParentElement, Styled, div, px};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use pabrica_core::{EntityRef, WorkItemField, WorkItemLink};

use super::DetailPane;
use super::avatar::avatar;
use super::remote::{
    LinkGroup, ask_button, comment, link_group, link_line, not_loaded, refresh_bar, type_color,
};
use super::views::{markdown_with, muted, one_line, section};
use crate::markdown::RemoteImages;

/// The colour Azure DevOps gives a state's category, as `0xRRGGBB`.
pub fn state_color(state: &str) -> u32 {
    match state.to_ascii_lowercase().as_str() {
        "new" | "proposed" | "to do" | "design" => 0xB2B2B2,
        "active" | "committed" | "in progress" | "approved" | "open" | "doing" => 0x007ACC,
        "resolved" | "ready" | "in review" | "testing" => 0xFF9D00,
        "closed" | "done" | "completed" => 0x339933,
        "removed" | "cut" => 0xE0E0E0,
        _ => 0x007ACC,
    }
}

/// The form shows Tags as chips under the title, so they leave the Details grid.
pub fn split_tags(details: &[WorkItemField]) -> (Vec<String>, Vec<&WorkItemField>) {
    let mut tags = Vec::new();
    let mut rest = Vec::new();
    for f in details {
        if f.label == "Tags" {
            tags.extend(
                f.value
                    .split(';')
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(str::to_owned),
            );
        } else {
            rest.push(f);
        }
    }
    (tags, rest)
}

/// One line of the header grid: a fixed-width muted label, then the value.
fn grid_line(label: &'static str, value: impl IntoElement, cx: &Context<DetailPane>) -> Div {
    h_flex()
        .gap_2()
        .min_w_0()
        .text_sm()
        .child(
            div()
                // "Iteration" on one line, at any text size.
                .w(gpui::rems(5.25))
                .flex_shrink_0()
                .text_color(cx.theme().muted_foreground)
                .child(words(label)),
        )
        .child(value)
}

fn group_title(title: &'static str, cx: &Context<DetailPane>) -> Div {
    v_flex()
        .pb_1()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(section(title, cx))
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
        return body.child(not_loaded(pane, "Loading the work item...", cx));
    };
    body = body.child(h_flex().gap_1().child(ask_button(
        "wi-ask",
        "Ask Claude",
        EntityRef::WorkItem(snap.wi.clone()),
        None,
        &super::remote::ask_key(cx),
    )));
    let d = pane.wi.as_ref();
    let color: Hsla = gpui::rgb(type_color(&snap.kind)).into();
    let state_dot: Hsla = gpui::rgb(state_color(&snap.state)).into();
    let (tags, details) = d.map_or((Vec::new(), Vec::new()), |d| split_tags(&d.details));

    let who = snap.assigned_to.clone();
    let mut people = h_flex().gap_3().flex_wrap().items_center().text_sm().child(
        h_flex()
            .min_w_0()
            .max_w_full()
            .gap_1p5()
            .items_center()
            .child(avatar(pane, who.as_deref().unwrap_or("?"), None, 22., cx))
            .child(match &who {
                Some(name) => one_line(name.clone()),
                None => one_line("Unassigned").text_color(theme.muted_foreground),
            }),
    );
    if let Some(d) = d {
        let n = d.comments.len();
        people = people.child(
            div()
                .text_color(theme.muted_foreground)
                .child(words(format!(
                    "💬 {n} comment{}",
                    if n == 1 { "" } else { "s" }
                ))),
        );
    }
    for t in tags {
        people = people.child(
            one_line(t)
                .px_2()
                .rounded_sm()
                .bg(theme.secondary)
                .text_xs(),
        );
    }

    let state = h_flex()
        .min_w_0()
        .gap_1p5()
        .items_center()
        .child(div().size(px(9.)).flex_none().rounded_full().bg(state_dot))
        .child(one_line(snap.state.clone()));
    let text = |v: Option<&String>| {
        v.cloned().map_or_else(
            || div().into_any_element(),
            |v| one_line(v).into_any_element(),
        )
    };
    let grid = h_flex()
        .flex_wrap()
        .gap_x_6()
        .gap_y_1()
        .child(
            v_flex()
                .flex_basis(px(220.))
                .flex_grow(1.)
                .min_w_0()
                .child(grid_line("State", state, cx))
                .child(grid_line(
                    "Reason",
                    text(d.and_then(|d| d.reason.as_ref())),
                    cx,
                )),
        )
        .child(
            v_flex()
                .flex_basis(px(220.))
                .flex_grow(1.)
                .min_w_0()
                .child(grid_line("Area", text(d.and_then(|d| d.area.as_ref())), cx))
                .child(grid_line("Iteration", text(snap.iteration.as_ref()), cx)),
        );

    body = body.child(
        v_flex()
            .gap_2()
            .pl_3()
            .py_2()
            .border_l_4()
            .border_color(color)
            .border_b_1()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().size(px(10.)).flex_none().rounded_sm().bg(color))
                    .child(
                        one_line(format!("{} {}", snap.kind.to_uppercase(), snap.wi.id))
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground),
                    ),
            )
            .child(
                div()
                    .text_xl()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(words(snap.title.clone())),
            )
            .child(people)
            .child(grid)
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(words(format!(
                        "Updated {}",
                        crate::local_time(snap.updated_at, "%Y-%m-%d %H:%M")
                    ))),
            ),
    );
    let Some(d) = d else {
        return body;
    };
    let images = RemoteImages::new(pane.engine.clone(), d.snapshot.wi.provider.clone());

    // Left column: the long texts, then Discussion, as the form has them.
    let mut main = v_flex().flex_grow(2.).flex_basis(px(320.)).min_w_0();
    let texts: [(&'static str, &'static str, &str); 4] = [
        ("Description", "wi-desc", &d.description_md),
        ("Repro Steps", "wi-repro", &d.repro_md),
        ("System Info", "wi-sysinfo", &d.system_info_md),
        ("Acceptance Criteria", "wi-ac", &d.acceptance_md),
    ];
    let mut any_text = false;
    for (title, id, text) in texts {
        if !text.trim().is_empty() {
            any_text = true;
            main = main.child(group_title(title, cx)).child(markdown_with(
                pane,
                id,
                text,
                Some(&images),
                cx,
            ));
        }
    }
    if !any_text {
        main = main
            .child(group_title("Description", cx))
            .child(muted("Nothing written yet.", cx));
    }
    main = main.child(group_title("Discussion", cx));
    if d.comments.is_empty() {
        main = main.child(muted("No comments.", cx));
    }
    let provider = d.snapshot.wi.provider.0.clone();
    for (i, c) in d.comments.iter().enumerate() {
        main = main.child(comment(
            c,
            format!("wi-c-{i}"),
            &provider,
            pane,
            &images,
            cx,
        ));
    }

    let mut middle = v_flex().flex_grow(1.).flex_basis(px(200.)).min_w_0();
    if !details.is_empty() {
        middle = middle.child(group_title("Details", cx));
        for f in details {
            middle = middle.child(
                v_flex()
                    .py_0p5()
                    .text_sm()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(words(f.label.clone())),
                    )
                    .child(div().min_w_0().child(words(f.value.clone()))),
            );
        }
    }

    let mut side = v_flex().flex_grow(1.).flex_basis(px(200.)).min_w_0();
    for (group, title) in [
        (LinkGroup::Development, "Development"),
        (LinkGroup::Related, "Related Work"),
        (LinkGroup::Other, "Links"),
    ] {
        let links: Vec<(usize, &WorkItemLink)> = d
            .links
            .iter()
            .enumerate()
            .filter(|(_, l)| link_group(l) == group)
            .collect();
        if links.is_empty() {
            continue;
        }
        side = side.child(group_title(title, cx));
        for (i, l) in links {
            side = side.child(link_line(i, l, cx));
        }
    }

    body.child(
        h_flex()
            .flex_wrap()
            .items_start()
            .gap_x_6()
            .child(main)
            .child(middle)
            .child(side),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_get_the_colour_of_their_devops_category() {
        assert_eq!(state_color("New"), 0xB2B2B2);
        assert_eq!(state_color("Active"), 0x007ACC);
        assert_eq!(state_color("Resolved"), 0xFF9D00);
        assert_eq!(state_color("Closed"), 0x339933);
        assert_eq!(state_color("Done"), 0x339933);
        assert_eq!(state_color("Something custom"), 0x007ACC);
    }

    #[test]
    fn tags_leave_the_details_grid_as_chips() {
        let f = |l: &str, v: &str| WorkItemField {
            label: l.into(),
            value: v.into(),
        };
        let details = [
            f("Priority", "2"),
            f("Tags", "ui; ; Door Works "),
            f("Effort", "3"),
        ];
        let (tags, rest) = split_tags(&details);
        assert_eq!(tags, ["ui", "Door Works"]);
        let labels: Vec<&str> = rest.iter().map(|f| f.label.as_str()).collect();
        assert_eq!(labels, ["Priority", "Effort"]);
    }
}
