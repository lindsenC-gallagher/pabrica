//! Marks on the review threads and files of a GitHub PR's own page. The page is untrusted: it
//! names a comment by number and gets back a few plain words. The button on a thread only shows
//! that thread in the PR pane, so the page cannot start or send anything with it.

use pabrica_core::ghplus::PrFindings;
use pabrica_core::{Command, EngineHandle, PrDetail, PrRef, Reply, ReviewThreadView, Task};
use serde_json::{Value, json};

use crate::detail::checks::{self, Tone};

/// The button on a review thread: the shell shows the thread with this comment in the PR pane.
pub struct ShowThread(pub u64);

/// The number of a comment a page sent: digits only.
pub fn number(text: &str) -> Option<u64> {
    let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    digits.then(|| text.parse().ok()).flatten()
}

/// The number GitHub gives a review comment, from its address (`...#discussion_r123`).
fn comment_number(t: &ReviewThreadView) -> Option<u64> {
    let url = t.comments.first()?.url.as_deref()?;
    number(url.rsplit_once("#discussion_r")?.1)
}

/// The open thread whose first comment is `comment`, by its place in `threads`.
pub fn thread_at(threads: &[ReviewThreadView], comment: u64) -> Option<usize> {
    let is = |t: &ReviewThreadView| !t.resolved && comment_number(t) == Some(comment);
    threads.iter().position(is)
}

/// What the page learns: each open thread's pills, and each file's open threads and findings.
pub fn marks(d: &PrDetail, tasks: &[Task], findings: Option<&PrFindings>) -> Value {
    let open = || d.threads.iter().filter(|t| !t.resolved);
    let threads: Vec<Value> = open()
        .filter_map(|t| {
            let id = comment_number(t)?;
            let pills = checks::thread_pills(t, tasks);
            let pills = pills.author.into_iter().chain(pills.verdict);
            let pills: Vec<Value> = pills
                .map(|(text, tone)| json!({ "text": text, "tone": class(tone) }))
                .collect();
            Some(json!({ "id": id.to_string(), "pills": pills }))
        })
        .collect();
    let mut files: serde_json::Map<String, Value> = Default::default();
    for t in open() {
        let (Some(path), Some(id)) = (&t.path, comment_number(t)) else {
            continue;
        };
        let f =
            (files.entry(path)).or_insert_with(|| json!({ "open": 0, "first": id.to_string() }));
        f["open"] = (f["open"].as_u64().unwrap_or(0) + 1).into();
    }
    // Only how many: the text of a finding is mine until I post it.
    for it in findings.iter().flat_map(|f| &f.items) {
        let path = it.location.split(':').next().unwrap_or_default().trim();
        if path.is_empty() {
            continue;
        }
        let f = files.entry(path).or_insert_with(|| json!({ "open": 0 }));
        f["findings"] = (f["findings"].as_u64().unwrap_or(0) + 1).into();
    }
    json!({ "threads": threads, "files": files })
}

fn class(tone: Tone) -> &'static str {
    match tone {
        Tone::Good => "good",
        Tone::Bad => "bad",
        Tone::Muted => "muted",
    }
}

/// Reads what [`marks`] needs. It only reads, and the engine answers from its copy.
pub async fn read(engine: &EngineHandle, pr: PrRef) -> Option<Value> {
    let ask = Command::PrGet {
        pr: pr.clone(),
        fresh: false,
    };
    let Ok(Reply::Pr(d)) = engine.call(ask).await else {
        return None;
    };
    let filter = Default::default();
    let tasks: Vec<Task> = match engine.call(Command::BoardGet { filter }).await {
        Ok(Reply::Board(b)) => (b.rows.into_iter())
            .filter(|r| {
                r.row
                    .pr
                    .as_ref()
                    .is_some_and(|p| (&p.repo, p.number) == (&pr.repo, pr.number))
            })
            .flat_map(|r| r.tasks)
            .map(|t| t.task)
            .collect(),
        _ => Vec::new(),
    };
    let findings = match engine.call(Command::PrFindings { pr }).await {
        Ok(Reply::Findings(f)) => f,
        _ => None,
    };
    Some(marks(&d, &tasks, findings.as_deref()))
}

/// Hands `marks` to the page. It may have gone to another PR or site while the engine worked.
pub fn answer_script(hosts: &[String], id: &str, marks: Option<Value>) -> String {
    format!(
        "if ({}.includes(location.hostname)) window.__pabricaReview?.({}, {});",
        Value::from(hosts),
        Value::from(id),
        marks.unwrap_or(Value::Null)
    )
}

/// The page script; it does nothing on a page that is not on one of `hosts`.
pub fn script(hosts: &[String]) -> String {
    include_str!("review.js").replace("/*HOSTS*/", &Value::from(hosts).to_string())
}

#[cfg(test)]
mod tests {
    use pabrica_core::fixtures::FakeState;

    use super::super::PageMessage;
    use super::*;

    fn pr() -> PrDetail {
        let comment = |n: u32, author: &str| {
            json!({ "id": format!("C{n}"), "author": author, "body_md": "please <b>fix</b>",
                "created_at": "2026-12-24T00:00:00Z",
                "url": format!("https://github.com/example/doors/pull/42#discussion_r{n}") })
        };
        let thread = |n: u32, path: &str, resolved: bool| {
            json!({ "id": format!("T{n}"), "path": path, "line": n, "resolved": resolved,
                "comments": [comment(n, if n == 1 { "Copilot" } else { "sam" })] })
        };
        let snapshot = serde_json::to_value(&FakeState::sample().prs[0]).unwrap();
        serde_json::from_value(json!({ "snapshot": snapshot, "author": "lee", "body_md": "",
            "checks": [], "comments": [],
            "threads": [thread(1, "a.rs", false), thread(2, "a.rs", false), thread(3, "b.rs", true)] }))
        .unwrap()
    }

    #[test]
    fn the_page_gets_pills_and_counts_but_no_finding_text() {
        let item = |location: &str| {
            json!({ "severity": "High", "title": "secret title", "location": location,
                "problem": "secret problem" })
        };
        let findings: PrFindings = serde_json::from_value(json!({ "row": "r", "task": "t",
            "at": "2026-12-24T00:00:00Z", "items": [item("a.rs:7"), item("c.rs"), item("")] }))
        .unwrap();
        let got = marks(&pr(), &[], Some(&findings));
        assert_eq!(
            got,
            json!({
                "threads": [
                    { "id": "1", "pills": [{ "text": "AI · account", "tone": "muted" }] },
                    { "id": "2", "pills": [] },
                ],
                "files": {
                    "a.rs": { "open": 2, "first": "1", "findings": 1 },
                    "c.rs": { "open": 0, "findings": 1 },
                },
            })
        );
        let threads = pr().threads;
        assert_eq!(thread_at(&threads, 2), Some(1));
        assert_eq!(thread_at(&threads, 3), None, "resolved");
        assert_eq!(thread_at(&threads, 9), None);
    }

    #[test]
    fn a_page_may_only_name_a_comment_by_number() {
        let sent = |id: Value| {
            PageMessage::parse(&json!({ "kind": "pabrica.thread", "id": id }).to_string())
        };
        assert_eq!(sent(json!("123")), Some(PageMessage::Thread(123)));
        for bad in [
            json!(""),
            json!("-1"),
            json!("1a"),
            json!("T1"),
            json!(1),
            json!("99999999999999999999"),
        ] {
            assert_eq!(sent(bad.clone()), None, "{bad}");
        }
    }

    /// `cargo test -p pabrica-ui the_review_script -- --ignored`
    #[test]
    #[ignore = "starts a browser"]
    fn the_review_script_marks_threads_and_files_in_a_browser() {
        let page =
            include_str!("review_test.html").replace("/*SCRIPT*/", &script(&["127.0.0.1".into()]));
        assert_eq!(
            super::super::edge_test::run(page, "/example/doors/pull/7/files").as_deref(),
            Ok("all good")
        );
    }
}
