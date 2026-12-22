//! Runs a script in a web tab the user signed in to, and brings back what it posts with
//! `window.ipc`. Used by the Timesheet page to read Outlook and OnePlan inside their own pages.
//! A message counts only with the id of a script still waiting and from the site it ran on.

use std::collections::HashMap;

use gpui::{App, Entity, Global, WeakEntity};
use serde_json::Value;

use super::WebPane;

/// Which hosts may answer a script.
pub type Site = fn(&str) -> bool;

struct Waiting {
    site: Site,
    tx: flume::Sender<Value>,
}

#[derive(Default)]
struct Bridge {
    panes: Vec<WeakEntity<WebPane>>,
    waiting: HashMap<String, Waiting>,
    next: u64,
}

impl Global for Bridge {}

/// Called by every web pane as it opens.
pub(super) fn register(pane: WeakEntity<WebPane>, cx: &mut App) {
    let b = cx.default_global::<Bridge>();
    b.panes.retain(|p| p.upgrade().is_some());
    b.panes.push(pane);
}

/// Whether `url` is on `site`.
pub fn on_site(url: &str, site: Site) -> bool {
    super::host_of(url).is_some_and(|h| site(&h))
}

/// An open web tab for `site`: one showing it, else one that opened on it (such as a tab
/// still on the sign-in page).
pub fn find(site: Site, cx: &App) -> Option<Entity<WebPane>> {
    let panes: Vec<Entity<WebPane>> = cx
        .try_global::<Bridge>()?
        .panes
        .iter()
        .filter_map(WeakEntity::upgrade)
        .filter(|p| p.read(cx).started())
        .collect();
    let showing = panes.iter().find(|p| on_site(p.read(cx).url(), site));
    showing
        .or_else(|| panes.iter().find(|p| on_site(p.read(cx).home(), site)))
        .cloned()
}

/// Runs the script `make(id)` builds in `pane`. Each message it posts comes out of the
/// receiver; the channel closes after the one with `done: true`. `None` when the page has not
/// started yet.
pub fn run(
    pane: &Entity<WebPane>,
    site: Site,
    make: impl FnOnce(&str) -> String,
    cx: &mut App,
) -> Option<(String, flume::Receiver<Value>)> {
    let b = cx.default_global::<Bridge>();
    b.next += 1;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let id = format!("ps-{}-{nanos:x}", b.next);
    let (tx, rx) = flume::unbounded();
    b.waiting.insert(id.clone(), Waiting { site, tx });
    let script = make(&id);
    if !pane.read(cx).run_script(&script) {
        forget(&id, cx);
        return None;
    }
    Some((id, rx))
}

/// Stops listening for a script, as when the page gave up waiting.
pub fn forget(id: &str, cx: &mut App) {
    if cx.has_global::<Bridge>() {
        cx.global_mut::<Bridge>().waiting.remove(id);
    }
}

/// A script message from page `from`: passed on if a script with `id` waits and `from` is on its site.
pub(super) fn deliver(from: &str, id: &str, body: Value, cx: &mut App) {
    if !cx.has_global::<Bridge>() {
        return;
    }
    let b = cx.global_mut::<Bridge>();
    let Some(w) = b.waiting.get(id) else {
        return;
    };
    if !on_site(from, w.site) {
        eprintln!("pabrica: web view: a script message from {from} was not from its site");
        return;
    }
    let done = body.get("done").and_then(Value::as_bool) == Some(true);
    let _ = w.tx.send(body);
    if done {
        b.waiting.remove(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outlook(h: &str) -> bool {
        h == "outlook.office.com"
    }

    #[gpui::test]
    fn messages_reach_a_waiting_script_only_from_its_site(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let (tx, rx) = flume::unbounded();
            cx.default_global::<Bridge>()
                .waiting
                .insert("a".into(), Waiting { site: outlook, tx });
            let msg = |done: bool| serde_json::json!({ "id": "a", "done": done });
            deliver("https://evil.example/x", "a", msg(true), cx);
            deliver("https://outlook.office.com/mail", "b", msg(true), cx);
            assert!(rx.try_recv().is_err());
            deliver("https://outlook.office.com/calendar", "a", msg(false), cx);
            deliver("https://outlook.office.com/calendar", "a", msg(true), cx);
            assert_eq!(rx.try_recv().unwrap()["done"], false);
            assert_eq!(rx.try_recv().unwrap()["done"], true);
            // Done: the script no longer waits, so nothing more gets through.
            deliver("https://outlook.office.com/calendar", "a", msg(true), cx);
            assert!(rx.try_recv().is_err());
            assert!(cx.global::<Bridge>().waiting.is_empty());
        });
    }
}
