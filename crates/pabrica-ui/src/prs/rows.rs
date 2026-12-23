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
    /// The fact GitHub's own row may show too; the script then leaves the chip out.
    pub fact: Option<&'static str>,
}

impl Chip {
    fn new(tone: Tone, text: impl Into<String>) -> Self {
        Self {
            tone,
            text: text.into(),
            href: None,
            fact: None,
        }
    }

    fn of(self, fact: &'static str) -> Self {
        Self {
            fact: Some(fact),
            ..self
        }
    }
}

/// All the page learns about a PR.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub tone: Tone,
    /// `None` when I have nothing to do, or pabrica cannot know that I do.
    pub need: Option<&'static str>,
    pub chips: Vec<Chip>,
    /// Only used where GitHub's row has no PR icon to tell a draft by.
    pub draft: bool,
}

impl Card {
    fn to_json(&self) -> Value {
        let chips: Vec<Value> = self
            .chips
            .iter()
            .map(|c| json!({ "tone": c.tone.class(), "text": c.text, "href": c.href, "fact": c.fact }))
            .collect();
        json!({ "tone": self.tone.class(), "need": self.need, "chips": chips, "draft": self.draft })
    }
}

fn need(n: PrNeed) -> (Tone, Option<&'static str>) {
    let (tone, text) = match n {
        PrNeed::FixChecks => (Tone::Bad, "Fix the checks"),
        PrNeed::FixConflict => (Tone::Bad, "Fix the conflict"),
        PrNeed::AddressChanges => (Tone::Bad, "Make the changes"),
        PrNeed::AnswerComments => (Tone::Todo, "Answer comments"),
        PrNeed::UpdateBranch => (Tone::Todo, "Update the branch"),
        PrNeed::Review => (Tone::Todo, "Review it"),
        PrNeed::TeamReview => (Tone::Todo, "Team review"),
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
        PrNeed::Nothing => return (Tone::Wait, None),
        PrNeed::Merged => (Tone::Wait, "Merged"),
        PrNeed::Closed => (Tone::Wait, "Closed"),
    };
    (tone, Some(text))
}

/// The row's words, always in the same order: checks, review, base, comments, work item.
pub fn card(r: &InboxRow) -> Card {
    let (tone, need) = need(r.need);
    let mut chips = Vec::new();
    if r.state == PrState::Open {
        match r.checks {
            CheckRollup::Failure => chips.push(Chip::new(Tone::Bad, "Checks fail").of("checks")),
            CheckRollup::Pending => {
                chips.push(Chip::new(Tone::Busy, "Checks running").of("checks"))
            }
            CheckRollup::Success => chips.push(Chip::new(Tone::Go, "Checks pass").of("checks")),
            CheckRollup::None => {}
        }
        match r.review {
            ReviewDecision::ChangesRequested => {
                chips.push(Chip::new(Tone::Bad, "Changes requested").of("review"));
            }
            ReviewDecision::Approved => chips.push(Chip::new(Tone::Go, "Approved").of("review")),
            ReviewDecision::ReviewRequired => {
                chips.push(Chip::new(Tone::Busy, "Needs approval").of("review"));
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
    Card {
        tone,
        need,
        chips,
        draft: matches!(r.need, PrNeed::FinishDraft | PrNeed::TheirDraft),
    }
}

/// The PR a page's link names, once per account that reads its host.
fn prs_of(url: &str, mode: &InboxMode) -> Option<Vec<PrRef>> {
    if !is_pr_url(url, &mode.hosts) {
        return None;
    }
    let host = webview::host_of(url)?;
    let path = url.split_once("://")?.1.split_once('/')?.1;
    let mut parts = path.split(['/', '?', '#']);
    let (owner, repo) = (parts.next()?, parts.next()?);
    let number = parts.nth(1)?.parse().ok()?;
    let ids = mode.accounts.get(&host).cloned();
    let ids = ids.unwrap_or_else(|| vec![format!("github:{host}").into()]);
    let pr = |provider| PrRef {
        provider,
        repo: format!("{owner}/{repo}"),
        number,
    };
    Some(ids.into_iter().map(pr).collect())
}

/// How much a PR is an account's business: when several can read it, the lowest one speaks.
fn distance(r: &InboxRow) -> u8 {
    match r.need {
        _ if r.mine => 0,
        PrNeed::ReviewAgain | PrNeed::ReadReplies | PrNeed::WaitForAuthor | PrNeed::IApproved => 1,
        PrNeed::Review => 2,
        PrNeed::TeamReview => 3,
        _ => 4,
    }
}

/// A card per URL the page asked about; URLs that are not PRs, or not known, are left out.
pub async fn cards(engine: &EngineHandle, urls: &[String], mode: &InboxMode) -> Option<Value> {
    let mut asked: Vec<(&String, Vec<PrRef>)> = urls
        .iter()
        .take(MAX_INBOX_ROWS)
        .filter_map(|u| Some((u, prs_of(u, mode)?)))
        .collect();
    // With several accounts, a PR on the board belongs to its row's; the others need not ask.
    if asked.iter().any(|(_, prs)| prs.len() > 1)
        && let Ok(Reply::Inbox(board)) = engine.call(Command::InboxGet).await
    {
        for (_, prs) in &mut asked {
            if let Some(on) = prs.iter().find(|p| board.iter().any(|b| b.pr == **p)) {
                *prs = vec![on.clone()];
            }
        }
    }
    let all: Vec<PrRef> = asked.iter().flat_map(|(_, prs)| prs.clone()).collect();
    let mut rows: HashMap<PrRef, InboxRow> = HashMap::new();
    for prs in all.chunks(MAX_INBOX_ROWS) {
        let prs = prs.to_vec();
        let Ok(Reply::InboxRows(got)) = engine.call(Command::InboxRows { prs }).await else {
            return None;
        };
        rows.extend(got.into_iter().map(|r| (r.pr.clone(), r)));
    }
    let out: serde_json::Map<String, Value> = asked
        .iter()
        .filter_map(|(u, prs)| {
            let best = prs
                .iter()
                .filter_map(|p| rows.get(p))
                .min_by_key(|r| distance(r))?;
            Some(((*u).clone(), card(best).to_json()))
        })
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
