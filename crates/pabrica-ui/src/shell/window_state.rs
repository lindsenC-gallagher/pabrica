//! What the window had open, saved every few seconds and opened again at start, so a crash or a
//! reboot brings back the tabs and terminals, as herdr does with its `session.json`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{Context, Global, Window};
use pabrica_core::{Command, Reply, RowId, Session, SessionId, SessionState, TaskId};
use serde_json::{Value, json};

use crate::detail::DetailTarget;

use super::{Tab, Workspace};

const SAVE_EVERY: Duration = Duration::from_secs(3);
const CHECK_SIZE_EVERY: Duration = Duration::from_secs(1);

/// The window's restorable parts. Pages and the board come back on their own.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct WindowState {
    pub tabs: Vec<SavedTab>,
    pub active_tab: Option<usize>,
    /// The AWS sign-in terminal: profile and folder.
    pub sign_in: Option<(String, Option<String>)>,
    /// A row shell (`Ctrl+T`) open in the detail pane.
    pub shell: Option<RowId>,
    pub chat_open: bool,
    /// Ask Claude was on a new, still empty chat.
    pub chat_new: bool,
    /// You closed the PR pane beside web tabs.
    pub pr_pane_closed: bool,
    /// Pinned pages that were loaded, by URL, and the one in front.
    pub pins: Vec<String>,
    pub active_pin: Option<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum SavedTab {
    Web(String),
    Files {
        row: RowId,
        title: String,
    },
    /// The DevOps pod pane in its own tab: context, namespace and pod name.
    Pod(String, String, String),
}

/// The sign-in the temp terminal runs, kept for the save; the tab itself holds only a title.
struct SignIn(String, Option<String>);
impl Global for SignIn {}

pub(super) fn note_sign_in(profile: &str, dir: Option<String>, cx: &mut gpui::App) {
    cx.set_global(SignIn(profile.to_owned(), dir));
}

impl WindowState {
    pub fn to_json(&self) -> Value {
        let tabs: Vec<Value> = (self.tabs.iter())
            .map(|t| match t {
                SavedTab::Web(url) => json!({ "web": url }),
                SavedTab::Files { row, title } => json!({ "files": row.0, "title": title }),
                SavedTab::Pod(c, ns, name) => {
                    json!({ "pod": { "context": c, "namespace": ns, "name": name } })
                }
            })
            .collect();
        json!({
            "version": 1,
            "tabs": tabs,
            "active_tab": self.active_tab,
            "sign_in": self.sign_in.as_ref().map(|(p, d)| json!({ "profile": p, "dir": d })),
            "shell": self.shell.as_ref().map(|r| r.0.clone()),
            "chat_open": self.chat_open,
            "chat_new": self.chat_new,
            "pr_pane_closed": self.pr_pane_closed,
            "pins": self.pins,
            "active_pin": self.active_pin,
        })
    }

    /// Anything it cannot read is left out rather than failing the start.
    pub fn from_json(v: &Value) -> Self {
        let s = |v: &Value| v.as_str().map(str::to_owned);
        let tabs: Vec<SavedTab> = (v["tabs"].as_array().into_iter().flatten())
            .filter_map(|t| {
                let pod = &t["pod"];
                match (s(&t["web"]), s(&t["files"])) {
                    (Some(url), _) => Some(SavedTab::Web(url)),
                    (_, Some(row)) => Some(SavedTab::Files {
                        row: RowId(row),
                        title: s(&t["title"]).unwrap_or_default(),
                    }),
                    _ => Some(SavedTab::Pod(
                        s(&pod["context"])?,
                        s(&pod["namespace"])?,
                        s(&pod["name"])?,
                    )),
                }
            })
            .collect();
        let active_tab = (v["active_tab"].as_u64())
            .map(|i| i as usize)
            .filter(|i| *i < tabs.len());
        let pins: Vec<String> = (v["pins"].as_array().into_iter().flatten())
            .filter_map(s)
            .collect();
        let active_pin = (v["active_pin"].as_u64())
            .map(|i| i as usize)
            .filter(|i| *i < pins.len());
        Self {
            tabs,
            active_tab,
            sign_in: s(&v["sign_in"]["profile"]).map(|p| (p, s(&v["sign_in"]["dir"]))),
            shell: s(&v["shell"]).map(RowId),
            chat_open: v["chat_open"].as_bool().unwrap_or(false),
            chat_new: v["chat_new"].as_bool().unwrap_or(false),
            pr_pane_closed: v["pr_pane_closed"].as_bool().unwrap_or(false),
            pins,
            active_pin,
        }
    }
}

/// The sessions to open in a terminal again: those still held by me when pabrica stopped, one
/// per task, newest first.
fn taken_over(sessions: Vec<Session>) -> Vec<(SessionId, TaskId)> {
    let mut held: Vec<_> = (sessions.into_iter())
        .filter(|s| s.state == SessionState::Interactive)
        .filter_map(|s| Some((s.updated_at, s.id, s.task_id?)))
        .collect();
    held.sort_by_key(|(at, ..)| std::cmp::Reverse(*at));
    let mut seen = std::collections::HashSet::new();
    (held.into_iter())
        .filter(|(_, _, task)| seen.insert(task.clone()))
        .map(|(_, id, task)| (id, task))
        .collect()
}

fn file() -> PathBuf {
    pabrica_config::Paths::from_system()
        .data_dir
        .join("window.json")
}

fn read(path: &Path) -> WindowState {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .map(|v| WindowState::from_json(&v))
        .unwrap_or_default()
}

/// Written beside, then renamed over, so a crash mid-write never leaves half a file.
fn write(path: &Path, state: &WindowState) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&state.to_json())?)?;
    std::fs::rename(tmp, path)
}

impl Workspace {
    fn window_state(&self, cx: &gpui::App) -> WindowState {
        let tabs = (self.tabs.iter())
            .filter_map(|t| match t {
                Tab::Web(pane, _) => Some(SavedTab::Web(pane.read(cx).url().to_owned())),
                Tab::Files { row, title, .. } => Some(SavedTab::Files {
                    row: row.clone(),
                    title: title.clone(),
                }),
                Tab::Pod(_) => (self.devops.read(cx).open_pod_key())
                    .map(|(c, ns, name)| SavedTab::Pod(c, ns, name)),
                // The engine knows which sessions were taken over.
                Tab::Session { .. } => None,
            })
            .collect::<Vec<_>>();
        // Not every tab is saved, so count only the tabs that are.
        let saved = |t: &Tab| match t {
            Tab::Pod(_) => self.devops.read(cx).open_pod_key().is_some(),
            Tab::Session { .. } => false,
            Tab::Web(..) | Tab::Files { .. } => true,
        };
        let active_tab = (self.active_tab)
            .filter(|i| self.tabs.get(*i).is_some_and(saved))
            .map(|i| self.tabs[..i].iter().filter(|t| saved(t)).count());
        let pins = (self.pinned.iter())
            .map(|(p, _)| p.read(cx).home().to_owned())
            .collect();
        let sign_in = (self.term.is_some())
            .then(|| cx.try_global::<SignIn>())
            .flatten()
            .map(|s| (s.0.clone(), s.1.clone()));
        let panes = [
            self.board.read(cx).detail_pane(),
            self.detail.as_ref().map(|(p, _)| p.clone()),
        ];
        let shell = panes.into_iter().flatten().find_map(|p| {
            let p = p.read(cx);
            match (p.shell() && p.terminal().is_some(), p.target()) {
                (true, DetailTarget::Row(row)) => Some(row.clone()),
                _ => None,
            }
        });
        WindowState {
            tabs,
            active_tab,
            sign_in,
            shell,
            chat_open: self.chat_open,
            chat_new: self.chat_panel.read(cx).is_new(),
            pr_pane_closed: self.pr_pane_closed,
            pins,
            active_pin: self.active_pin,
        }
    }

    /// Opens what the last run had open, then saves every few seconds from here on.
    pub(super) fn start_window_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Tests build the window too, and must never touch the real file.
        if cfg!(test) {
            return;
        }
        let path = file();
        let saved = read(&path);
        self.restore_window(saved.clone(), window, cx);
        cx.spawn(async move |this, cx| {
            let mut last = saved;
            loop {
                cx.background_executor().timer(SAVE_EVERY).await;
                let Ok(now) = this.update(cx, |ws, cx| ws.window_state(cx)) else {
                    break;
                };
                if now != last {
                    if let Err(e) = write(&path, &now) {
                        eprintln!("pabrica: could not save the open tabs: {e}");
                    }
                    last = now;
                }
            }
        })
        .detach();
    }

    /// gpui drops a resize that comes while the app is busy, such as in a call to a web view, and
    /// never asks for the size again. So look at it every second.
    pub(super) fn follow_size(&self, window: &mut Window, cx: &mut Context<Self>) {
        // Elsewhere the two sizes can differ by the window's frame.
        if !cfg!(any(windows, test)) {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            while this.upgrade().is_some() {
                cx.background_executor().timer(CHECK_SIZE_EVERY).await;
                // The window alone: its observers update the workspace.
                let _ = cx.update(|window, cx| {
                    if window.bounds().size != window.viewport_size() {
                        window.bounds_changed(cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn restore_window(
        &mut self,
        s: WindowState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pr_pane_closed = s.pr_pane_closed;
        for url in &s.pins {
            self.open_pin(url.clone(), window, cx);
        }
        for t in &s.tabs {
            match t {
                SavedTab::Web(url) => self.open_web(url.clone(), window, cx),
                SavedTab::Files { row, title } => {
                    self.open_files(row.clone(), title.clone(), window, cx)
                }
                SavedTab::Pod(c, ns, name) => {
                    let key = (c.clone(), ns.clone(), name.clone());
                    self.devops.update(cx, |d, cx| d.restore_pod_tab(key, cx));
                    self.open_pod_tab(cx);
                }
            }
        }
        self.switch_tab(s.active_tab.filter(|i| *i < self.tabs.len()), cx);
        // A pinned page in front wins over the app page; switch_tab cleared it.
        let front = (s.active_pin)
            .and_then(|i| s.pins.get(i))
            .and_then(|url| (self.pinned.iter()).position(|(p, _)| p.read(cx).home() == url));
        if s.active_tab.is_none()
            && let Some(i) = front
        {
            self.active_pin = Some(i);
        }
        // The last tab that opened has the keys, and it may be hidden behind this one.
        self.focus_page(window, cx);
        if s.chat_open {
            self.chat_open = true;
        }
        if s.chat_new {
            self.chat_panel.update(cx, |c, cx| c.new_chat(cx));
        }
        if let Some((profile, dir)) = &s.sign_in {
            self.open_sign_in(profile, dir.clone(), window, cx);
        }
        // The newest taken-over session wins the one detail pane over a plain shell. The others
        // get a tab each.
        let engine = self.engine.clone();
        let shell = s.shell;
        cx.spawn_in(window, async move |this, cx| {
            let sessions = match engine.call(Command::SessionList { task: None }).await {
                Ok(Reply::Sessions(s)) => s,
                _ => Vec::new(),
            };
            let mut held = taken_over(sessions).into_iter();
            let _ = this.update_in(cx, |ws, window, cx| {
                let newest = held.next();
                for (id, task) in held {
                    ws.add_session_tab(task, id, window, cx);
                }
                let (target, session) = match (newest, shell) {
                    (Some((id, task)), _) => (DetailTarget::Task(task), Some(id)),
                    (None, Some(row)) => (DetailTarget::Row(row), None),
                    (None, None) => return,
                };
                ws.board.update(cx, |b, cx| b.open_detail(target, None, cx));
                let Some(pane) = ws.board.read(cx).detail_pane() else {
                    return;
                };
                pane.update(cx, |p, cx| match session {
                    Some(id) => p.take_over_session(id, window, cx),
                    None => p.open_shell(window, cx),
                });
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeZone, Utc};
    use pabrica_core::AgentId;

    #[test]
    fn the_open_tabs_round_trip_through_the_file() {
        let state = WindowState {
            tabs: vec![
                SavedTab::Web("https://github.com/o/r/pull/7".into()),
                SavedTab::Files {
                    row: RowId("r1".into()),
                    title: "Login".into(),
                },
                SavedTab::Pod("dev".into(), "doors".into(), "doors-api-7d9c5-abcde".into()),
            ],
            active_tab: Some(1),
            sign_in: Some(("dev".into(), Some("C:/infra".into()))),
            shell: Some(RowId("r2".into())),
            chat_open: true,
            chat_new: true,
            pr_pane_closed: true,
            pins: vec![
                "https://mentoring.local".into(),
                "https://wiki.local".into(),
            ],
            active_pin: Some(1),
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("window.json");
        write(&path, &state).unwrap();
        assert_eq!(read(&path), state);
        assert_eq!(
            read(&dir.path().join("missing.json")),
            WindowState::default()
        );
    }

    #[test]
    fn a_damaged_or_old_file_opens_what_it_can() {
        let v = json!({ "tabs": [{ "web": "https://a" }, { "pod": 1 }, 7], "active_tab": 5, "pins": ["https://p", 3], "active_pin": 1 });
        let s = WindowState::from_json(&v);
        assert_eq!(s.tabs, [SavedTab::Web("https://a".into())]);
        assert_eq!(s.active_tab, None, "past the end");
        assert!(!s.chat_open && s.shell.is_none() && s.sign_in.is_none());
        assert_eq!(s.pins, ["https://p"]);
        assert_eq!(s.active_pin, None, "past the end");
    }

    #[test]
    fn every_taken_over_session_opens_again_newest_first() {
        let session = |state, mins, task: Option<&str>| Session {
            id: SessionId::new(),
            claude_session_id: Some("c".into()),
            task_id: task.map(|t| TaskId(t.into())),
            agent_id: AgentId("a1".into()),
            cwd: Default::default(),
            model: "opus".into(),
            effort: None,
            state,
            context_tokens: 0,
            context_limit: 0,
            cost_usd: 0.0,
            last_action: None,
            updated_at: Utc.with_ymd_and_hms(2026, 12, 22, 9, mins, 0).unwrap(),
        };
        let list = [
            session(SessionState::Interactive, 1, Some("old")),
            session(SessionState::Interactive, 5, Some("new")),
            session(SessionState::Running, 9, Some("agent")),
            session(SessionState::Interactive, 9, None),
            session(SessionState::Interactive, 3, Some("new")),
        ];
        let got: Vec<_> = (taken_over(list.into()).into_iter())
            .map(|(_, task)| task.0)
            .collect();
        assert_eq!(got, ["new", "old"], "one per task");
    }
}
