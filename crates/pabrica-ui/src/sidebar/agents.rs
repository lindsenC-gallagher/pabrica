//! The sidebar's agents list: who is working, container agents and their icons.

use gpui::{App, IntoElement, ParentElement, Styled, div, prelude::FluentBuilder, px};
use std::collections::{BTreeMap, HashMap};

use gpui_component::{ActiveTheme, Icon, IconName, Sizable};
use pabrica_core::{BoardSnapshot, Notification, NotifyGroup, SessionState};

use super::*;

/// Sessions on the board that are doing something; those waiting on you first.
pub fn active_agents(b: &BoardSnapshot) -> Vec<ActiveAgent> {
    let mut out: Vec<ActiveAgent> = b
        .rows
        .iter()
        .flat_map(|r| &r.tasks)
        .filter_map(|t| {
            let s = t.session.as_ref()?;
            matches!(
                s.state,
                SessionState::Starting
                    | SessionState::Running
                    | SessionState::WaitingHuman
                    | SessionState::Interactive
            )
            .then(|| ActiveAgent {
                task_id: t.task.id.clone(),
                agent: t
                    .assignee_name
                    .clone()
                    .or_else(|| t.task.assignee.as_ref().map(ToString::to_string))
                    .unwrap_or_else(|| "unassigned".into()),
                task: t.task.title.clone(),
                state: s.state,
            })
        })
        .collect();
    out.sort_by_key(|a| a.state != SessionState::WaitingHuman);
    out
}

/// Names of the clone agents of repos with `devcontainer` on, from a `config.get` reply.
pub fn container_agents(config: &serde_json::Value) -> HashMap<String, std::path::PathBuf> {
    let repos = config
        .get("repos")
        .and_then(|r| r.as_array())
        .cloned()
        .unwrap_or_default();
    repos
        .iter()
        .filter(|r| r.get("devcontainer").and_then(|d| d.as_bool()) == Some(true))
        .flat_map(|r| {
            let id = r
                .get("id")
                .and_then(|i| i.as_str())
                .unwrap_or_default()
                .to_owned();
            let prefix = r
                .get("agent_prefix")
                .and_then(|p| p.as_str())
                .map(str::to_owned);
            let pool = r
                .get("pool")
                .and_then(|p| p.as_array())
                .cloned()
                .unwrap_or_default();
            pool.into_iter().filter_map(move |p| {
                let path = std::path::PathBuf::from(p.as_str()?);
                Some((
                    pabrica_core::clone_agent_name(&id, prefix.as_deref(), &path),
                    path,
                ))
            })
        })
        .collect()
}

/// What an agent is doing, as its icon shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// No Claude Code running, or its session is idle: zzz.
    Asleep,
    /// Working: an orbit ring spins round the icon.
    Busy,
    /// Waiting on me: a red circle behind the icon.
    Blocked,
}

pub fn look(state: Option<SessionState>) -> Look {
    match state {
        Some(SessionState::WaitingHuman) => Look::Blocked,
        Some(SessionState::Starting | SessionState::Running | SessionState::Interactive) => {
            Look::Busy
        }
        _ => Look::Asleep,
    }
}

/// Dev container folders running now, as `docker ps` labels them. Empty when Docker is down.
pub(super) fn running_container_folders() -> Vec<String> {
    let mut cmd = std::process::Command::new("docker");
    cmd.args([
        "ps",
        "--format",
        "{{.Label \"devcontainer.local_folder\"}}|{{.Label \"com.docker.compose.project.working_dir\"}}",
    ]);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
    cmd.output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter_map(container_folder)
                .collect()
        })
        .unwrap_or_default()
}

/// The clone folder from one `local_folder|compose working_dir` line. A container started with
/// `docker compose` instead of `devcontainer up` has no `local_folder`, only `<clone>\.devcontainer`.
pub fn container_folder(line: &str) -> Option<String> {
    let (local, compose) = line.split_once('|')?;
    if !local.trim().is_empty() {
        return Some(local.trim().to_owned());
    }
    let compose = compose.trim().trim_end_matches(['\\', '/']);
    let clone = compose.strip_suffix(".devcontainer")?;
    Some(clone.trim_end_matches(['\\', '/']).to_owned()).filter(|c| !c.is_empty())
}

/// An agent's icon. A dev container agent's is green while its container runs, grey when it is
/// down; the look adds zzz, an orbit ring or a red circle.
pub(super) fn agent_icon(container: Option<bool>, look: Look, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let color = match (look, container) {
        (Look::Blocked, _) => theme.danger_foreground,
        (_, Some(true)) => theme.success,
        (_, Some(false)) => theme.muted_foreground,
        (Look::Asleep, None) => theme.muted_foreground,
        (_, None) => theme.foreground,
    };
    let (ring, red) = (theme.info, theme.danger);
    let asleep = look == Look::Asleep;
    let icon = if container.is_some() {
        Icon::new(gpui_kit_assets::IconName::Container)
    } else {
        Icon::new(IconName::Bot)
    };
    let z = |(left, top, size): (f32, f32, f32)| {
        div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .text_size(px(size))
            .line_height(px(size))
            .font_weight(gpui::FontWeight::BOLD)
            .child("z")
    };
    div()
        .relative()
        .flex_none()
        .size(px(ICON_BOX))
        .flex()
        .items_center()
        .justify_center()
        .when(look == Look::Blocked, |d| d.rounded_full().bg(red))
        .when(look == Look::Busy, |d| {
            let at = px(ring_offset());
            d.child(
                div().absolute().left(at).top(at).child(
                    gpui_component::spinner::Spinner::new()
                        .icon(Icon::empty().data(THIN_RING))
                        .color(ring)
                        .with_size(px(RING)),
                ),
            )
        })
        .child(icon.xsmall().text_color(color))
        .when(asleep, |d| d.children(ZZZ.map(z)))
}

/// An agent icon's box, and the working ring drawn round it.
pub(super) const ICON_BOX: f32 = 14.0;
pub(super) const RING: f32 = 20.0;

/// Lucide's loader circle with a hairline stroke, so the ring does not crowd the icon.
pub(super) const THIN_RING: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"><path d="M21 12a9 9 0 1 1-6.219-8.56"/></svg>"#;

/// Where the ring starts from the box's corner, so both share a centre.
pub(super) fn ring_offset() -> f32 {
    -(RING - ICON_BOX) / 2.0
}

/// The idle marks as (left, top, size) from the icon's corner, rising to the right.
pub(super) const ZZZ: [(f32, f32, f32); 3] =
    [(10.0, 3.0, 5.0), (13.0, 0.0, 6.0), (16.0, -3.0, 7.0)];

/// Room above the first agent line, so the top "z" is not clipped by the scroll area.
pub(super) const AGENTS_TOP_ROOM: f32 = 4.0;

/// One line per agent: the roster in order with its active task, if any, then anyone else working.
pub fn agent_lines<'a>(
    roster: &'a [pabrica_core::Agent],
    active: &'a [ActiveAgent],
) -> Vec<(&'a str, Option<&'a ActiveAgent>)> {
    let mut out: Vec<_> = roster
        .iter()
        .map(|a| (a.name.as_str(), active.iter().find(|x| x.agent == a.name)))
        .collect();
    let others = active
        .iter()
        .filter(|x| !roster.iter().any(|a| a.name == x.agent));
    out.extend(others.map(|x| (x.agent.as_str(), Some(x))));
    out
}

/// Unread notifications counted under each sidebar icon.
pub fn unread_by_group(unread: &[Notification]) -> BTreeMap<NotifyGroup, u32> {
    let mut out = BTreeMap::new();
    for n in unread.iter().filter(|n| n.resolved_at.is_none()) {
        *out.entry(n.kind.group()).or_insert(0) += 1;
    }
    out
}

/// Unread titles per group, newest first.
pub fn titles_by_group(unread: &[Notification]) -> BTreeMap<NotifyGroup, Vec<String>> {
    let mut sorted: Vec<&Notification> =
        unread.iter().filter(|n| n.resolved_at.is_none()).collect();
    sorted.sort_by_key(|n| std::cmp::Reverse(n.created_at));
    let mut out: BTreeMap<NotifyGroup, Vec<String>> = BTreeMap::new();
    for n in sorted {
        out.entry(n.kind.group()).or_default().push(n.title.clone());
    }
    out
}

/// The icon's hover text: its name, then up to six unread titles.
pub fn hover_list(head: &str, titles: Option<&Vec<String>>) -> String {
    let titles = titles.map_or(&[][..], Vec::as_slice);
    if titles.is_empty() {
        return format!("{head}\nNothing unread");
    }
    let mut lines = vec![head.to_owned()];
    lines.extend(titles.iter().take(6).map(|t| format!("• {t}")));
    if titles.len() > 6 {
        lines.push(format!("and {} more", titles.len() - 6));
    }
    lines.join("\n")
}

/// "stopped (idle) 14:32" for a dev container agent whose container pabrica stopped for idling.
pub fn idle_note(
    stopped: Option<&pabrica_core::Timestamp>,
    tz: chrono::FixedOffset,
) -> Option<String> {
    stopped.map(|at| format!("stopped (idle) {}", at.with_timezone(&tz).format("%H:%M")))
}

#[cfg(test)]
mod idle_tests {
    #[test]
    fn a_stopped_agent_says_so_with_the_local_time() {
        let at = chrono::DateTime::parse_from_rfc3339("2026-12-22T01:05:00Z")
            .unwrap()
            .to_utc();
        let nz = chrono::FixedOffset::east_opt(13 * 3600).unwrap();
        assert_eq!(
            super::idle_note(Some(&at), nz).as_deref(),
            Some("stopped (idle) 14:05")
        );
        assert_eq!(super::idle_note(None, nz), None);
    }
}
