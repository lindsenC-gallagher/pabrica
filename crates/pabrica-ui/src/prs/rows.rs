//! pabrica's own lines on GitHub's PR lists: what each PR needs from me, checks, review, base
//! and work item. The page is untrusted: it may only name PR links, and gets back plain text.

use std::collections::HashMap;

use pabrica_core::ghplus::{InboxRow, MAX_INBOX_ROWS, PrNeed};
use pabrica_core::{
    CheckRollup, Command, EngineHandle, Mergeable, PrRef, PrState, Reply, ReviewDecision,
};
use serde_json::{Value, json};

use super::{InboxMode, is_pr_url};
use crate::webview;

/// How a word or a row looks. `Bad`, `Todo` and `Go` on a row mean it is my move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Bad,
    Todo,
    Go,
    Busy,
    Wait,
}

impl Tone {
    /// The tail of its `pabrica-` class in `rows.css`.
    fn class(self) -> &'static str {
        match self {
            Tone::Bad => "bad",
            Tone::Todo => "todo",
            Tone::Go => "go",
            Tone::Busy => "busy",
            Tone::Wait => "wait",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chip {
    pub tone: Tone,
    pub text: String,
    pub href: Option<String>,
}

impl Chip {
    fn new(tone: Tone, text: impl Into<String>) -> Self {
        Self {
            tone,
            text: text.into(),
            href: None,
        }
    }
}

/// All the page learns about a PR.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub tone: Tone,
    pub need: &'static str,
    pub chips: Vec<Chip>,
}

impl Card {
    fn to_json(&self) -> Value {
        let chips: Vec<Value> = self
            .chips
            .iter()
            .map(|c| json!({ "tone": c.tone.class(), "text": c.text, "href": c.href }))
            .collect();
        json!({ "tone": self.tone.class(), "need": self.need, "chips": chips })
    }
}

fn need(n: PrNeed) -> (Tone, &'static str) {
    match n {
        PrNeed::FixChecks => (Tone::Bad, "Fix the checks"),
        PrNeed::FixConflict => (Tone::Bad, "Fix the conflict"),
        PrNeed::AddressChanges => (Tone::Bad, "Make the changes"),
        PrNeed::AnswerComments => (Tone::Todo, "Answer comments"),
        PrNeed::UpdateBranch => (Tone::Todo, "Update the branch"),
        PrNeed::Review => (Tone::Todo, "Review it"),
        PrNeed::ReviewAgain => (Tone::Todo, "Review it again"),
        PrNeed::ReadReplies => (Tone::Todo, "Read the replies"),
        PrNeed::Merge => (Tone::Go, "Merge it"),
        PrNeed::FinishDraft => (Tone::Wait, "Your draft"),
        PrNeed::WaitForChecks => (Tone::Wait, "Waiting for checks"),
        PrNeed::WaitForReview => (Tone::Wait, "Waiting for review"),
        PrNeed::WaitForAuthor => (Tone::Wait, "Waiting for author"),
        PrNeed::IApproved => (Tone::Wait, "You approved"),
        PrNeed::TheirDraft => (Tone::Wait, "Still a draft"),
        PrNeed::InQueue => (Tone::Wait, "In merge queue"),
        PrNeed::Nothing => (Tone::Wait, "Nothing to do"),
        PrNeed::Merged => (Tone::Wait, "Merged"),
        PrNeed::Closed => (Tone::Wait, "Closed"),
    }
}

/// The row's words, always in the same order: checks, review, base, comments, work item.
pub fn card(r: &InboxRow) -> Card {
    let (tone, need) = need(r.need);
    let mut chips = Vec::new();
    if r.state == PrState::Open {
        match r.checks {
            CheckRollup::Failure => chips.push(Chip::new(Tone::Bad, "Checks fail")),
            CheckRollup::Pending => chips.push(Chip::new(Tone::Busy, "Checks running")),
            CheckRollup::Success => chips.push(Chip::new(Tone::Go, "Checks pass")),
            CheckRollup::None => {}
        }
        match r.review {
            ReviewDecision::ChangesRequested => {
                chips.push(Chip::new(Tone::Bad, "Changes requested"));
            }
            ReviewDecision::Approved => chips.push(Chip::new(Tone::Go, "Approved")),
            ReviewDecision::ReviewRequired => {
                chips.push(Chip::new(Tone::Busy, "Needs approval"));
            }
            ReviewDecision::None => {}
        }
        match r.mergeable {
            Mergeable::Conflict => chips.push(Chip::new(
                Tone::Bad,
                format!("Conflicts with {}", r.base_branch),
            )),
            Mergeable::Behind => {
                chips.push(Chip::new(Tone::Todo, format!("Behind {}", r.base_branch)));
            }
            _ if r.stacked => chips.push(Chip::new(Tone::Wait, format!("On {}", r.base_branch))),
            _ => {}
        }
        match r.open_threads {
            0 => {}
            1 => chips.push(Chip::new(Tone::Wait, "1 open comment")),
            n => chips.push(Chip::new(Tone::Wait, format!("{n} open comments"))),
        }
    }
    if let Some(w) = &r.work_item {
        let mut text = format!("{} {}", w.kind.as_deref().unwrap_or("Work item"), w.id);
        if let Some(state) = &w.state {
            text.push_str(&format!(" ({state})"));
        }
        chips.push(Chip {
            href: w.url.clone().filter(|u| webview::web_scheme(u)),
            ..Chip::new(Tone::Wait, text)
        });
    }
    Card { tone, need, chips }
}

/// The PR a page's link names, on one of the configured GitHub hosts.
fn pr_of(url: &str, mode: &InboxMode) -> Option<PrRef> {
    if !is_pr_url(url, &mode.hosts) {
        return None;
    }
    let host = webview::host_of(url)?;
    let path = url.split_once("://")?.1.split_once('/')?.1;
    let mut parts = path.split(['/', '?', '#']);
    let (owner, repo) = (parts.next()?, parts.next()?);
    let number = parts.nth(1)?.parse().ok()?;
    let provider = mode.accounts.get(&host).cloned();
    Some(PrRef {
        provider: provider.unwrap_or_else(|| format!("github:{host}").into()),
        repo: format!("{owner}/{repo}"),
        number,
    })
}

/// A card per URL the page asked about; URLs that are not PRs, or not known, are left out.
pub async fn cards(engine: &EngineHandle, urls: &[String], mode: &InboxMode) -> Option<Value> {
    let asked: Vec<(&String, PrRef)> = urls
        .iter()
        .take(MAX_INBOX_ROWS)
        .filter_map(|u| Some((u, pr_of(u, mode)?)))
        .collect();
    let prs = asked.iter().map(|(_, p)| p.clone()).collect();
    let Ok(Reply::InboxRows(rows)) = engine.call(Command::InboxRows { prs }).await else {
        return None;
    };
    let rows: HashMap<&PrRef, Value> = rows.iter().map(|r| (&r.pr, card(r).to_json())).collect();
    let out: serde_json::Map<String, Value> = asked
        .iter()
        .filter_map(|(u, p)| Some(((*u).clone(), rows.get(p)?.clone())))
        .collect();
    Some(Value::Object(out))
}

/// The script that hands `cards` to the page. It names the hosts it may run on, since the
/// page may have gone elsewhere while the engine worked.
pub fn answer_script(id: &str, cards: Option<Value>, mode: &InboxMode) -> String {
    let here: Vec<String> = mode
        .hosts
        .iter()
        .map(|h| format!("location.hostname === {}", Value::from(h.as_str())))
        .collect();
    format!(
        "if (({}) && window.__pabricaPrRows) window.__pabricaPrRows({}, {});",
        here.join(" || "),
        Value::from(id),
        cards.unwrap_or(Value::Null)
    )
}

/// The page script with its styles inside.
pub fn script() -> String {
    include_str!("rows.js").replace(
        "/*CSS*/",
        &Value::from(include_str!("rows.css")).to_string(),
    )
}

#[cfg(test)]
mod tests;
