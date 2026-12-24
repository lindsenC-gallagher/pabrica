//! The colour of each row on GitHub's PR lists, as in gh-plus. The page is untrusted: it may only name PR links, and gets back plain text.

use std::collections::HashMap;

use pabrica_core::ghplus::{ClaudeReview, InboxRow, MAX_INBOX_ROWS, PrNeed, PrNews};
use pabrica_core::{Command, EngineHandle, NewRow, PrRef, PrState, Reply, RowKind};
use serde_json::{Value, json};

use super::{InboxMode, is_pr_url};
use crate::webview;

/// How a row is filled, by its marks in `rows.css`, and why. All the page learns about a PR.
pub fn card(r: &InboxRow) -> Value {
    let mut marks = Vec::new();
    match r.news {
        Some(PrNews::Reset) => marks.push("reset"),
        Some(PrNews::Responded) => marks.push("responded"),
        // News matters more than being a draft.
        None if r.draft => marks.push("draft"),
        None => {}
    }
    marks.extend(r.bot.then_some("bot"));
    marks.extend(r.stacked.then_some("stacked"));
    let stacked = r.stacked.then(|| {
        format!(
            "Stacked on {}, so review the PR at the bottom of the stack first.",
            r.base_branch
        )
    });
    let why: Vec<String> = [
        stacked,
        r.why.clone(),
        r.draft.then(|| "Draft.".into()),
        r.bot.then(|| "Opened by a bot.".into()),
    ]
    .into_iter()
    .flatten()
    .collect();
    // A merged or closed PR has nothing left to review.
    let review = (r.state == PrState::Open).then(|| match &r.claude {
        None => json!({ "state": "none" }),
        Some(ClaudeReview::Queued) => json!({ "state": "queued" }),
        Some(ClaudeReview::Running) => json!({ "state": "running" }),
        Some(ClaudeReview::Failed { .. }) => json!({ "state": "failed" }),
        Some(ClaudeReview::Done { findings }) => json!({ "state": "done", "count": findings }),
    });
    json!({ "marks": marks, "why": why.join(" "), "review": review })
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
    let rows = read(engine, urls, mode).await?;
    let cards = rows.iter().map(|(u, r)| (u.clone(), card(r)));
    Some(Value::Object(cards.collect()))
}

/// What starts Claude's review of each of these PRs that has none yet: a PR review row on the
/// board, or another try of the review that failed.
pub async fn reviews(
    engine: &EngineHandle,
    urls: &[String],
    mode: &InboxMode,
) -> Option<Vec<Command>> {
    let rows = read(engine, urls, mode).await?;
    let mut prs = std::collections::HashSet::new();
    let todo = rows
        .into_iter()
        .filter(|(_, r)| r.state == PrState::Open && prs.insert(r.pr.clone()));
    let commands = todo.filter_map(|(url, r)| match r.claude {
        None => {
            // The row takes the PR's title once it loads.
            let mut new = NewRow::new(RowKind::PrReview, url);
            new.pr = Some(r.pr);
            Some(Command::RowCreate(new))
        }
        Some(ClaudeReview::Failed { task }) => Some(Command::TaskRetry {
            id: task,
            note: None,
            fresh: false,
        }),
        Some(_) => None,
    });
    Some(commands.collect())
}

/// What pabrica knows of each PR the page named.
async fn read(
    engine: &EngineHandle,
    urls: &[String],
    mode: &InboxMode,
) -> Option<Vec<(String, InboxRow)>> {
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
    let best = asked.iter().filter_map(|(u, prs)| {
        let of = prs.iter().filter_map(|p| rows.get(p));
        Some(((*u).clone(), of.min_by_key(|r| distance(r))?.clone()))
    });
    Some(best.collect())
}

/// The script that hands `cards` to the page. It names the hosts it may run on, since the
/// page may have gone elsewhere while the engine worked.
pub fn answer_script(id: &str, cards: Option<Value>, mode: &InboxMode) -> String {
    let args = format!("({}, {})", Value::from(id), cards.unwrap_or(Value::Null));
    on_page(&args, mode)
}

/// Makes the page read every row again.
pub fn refresh_script(mode: &InboxMode) -> String {
    on_page(".refresh()", mode)
}

/// Presses a review button in the page: of the selected row, or the one above the list.
pub fn press_script(all: bool, mode: &InboxMode) -> String {
    on_page(&format!(".press({all})"), mode)
}

fn on_page(call: &str, mode: &InboxMode) -> String {
    let here: Vec<String> = mode
        .hosts
        .iter()
        .map(|h| format!("location.hostname === {}", Value::from(h.as_str())))
        .collect();
    format!(
        "if (({}) && window.__pabricaPrRows) window.__pabricaPrRows{call};",
        here.join(" || "),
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
