//! What an Ask Claude chat about a PR or work item proposes to post there, as approve cards.
//!
//! Claude writes a proposal as a fenced block in its answer (`pabrica-reply`, `pabrica-resolve`,
//! `pabrica-description`). The engine takes the blocks out of the text and keeps them as cards;
//! nothing is posted until I approve one in the window.

use serde::{Deserialize, Serialize};

/// One card: what to post, and whether I have decided.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    pub id: String,
    pub action: ProposedAction,
    pub state: ProposalState,
    /// The AI disclaimer line added when it is posted, from the chat's model and effort.
    #[serde(default)]
    pub footer: String,
    /// The PR in the tab in front when I asked. A card posts only when it is the chat's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<crate::PrRef>,
    /// Why posting failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What a card posts on the chat's PR or work item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProposedAction {
    /// A reply on review thread `thread_id`, or a new comment when `None`.
    Reply {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        thread_id: Option<String>,
        body: String,
    },
    /// Replies `body` on the thread (when not empty), then resolves it.
    Resolve { thread_id: String, body: String },
    /// A new PR description.
    Description { body: String },
    /// A review comment on a file of the PR: on `line` (from `start_line` for a range), or on the
    /// whole file when `None`.
    Comment {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_line: Option<u32>,
        body: String,
    },
}

impl ProposedAction {
    pub fn body(&self) -> &str {
        match self {
            Self::Reply { body, .. }
            | Self::Resolve { body, .. }
            | Self::Comment { body, .. }
            | Self::Description { body } => body,
        }
    }

    /// The same action with `body` in place of its own.
    pub fn with_body(&self, body: String) -> Self {
        match self {
            Self::Reply { thread_id, .. } => Self::Reply {
                thread_id: thread_id.clone(),
                body,
            },
            Self::Resolve { thread_id, .. } => Self::Resolve {
                thread_id: thread_id.clone(),
                body,
            },
            Self::Description { .. } => Self::Description { body },
            Self::Comment {
                path,
                line,
                start_line,
                ..
            } => Self::Comment {
                path: path.clone(),
                line: *line,
                start_line: *start_line,
                body,
            },
        }
    }

    /// What the card's heading says.
    pub fn label(&self) -> String {
        match self {
            Self::Reply {
                thread_id: Some(_), ..
            } => "Reply on the thread".into(),
            Self::Reply {
                thread_id: None, ..
            } => "New comment".into(),
            Self::Resolve { .. } => "Reply and resolve the thread".into(),
            Self::Description { .. } => "New PR description".into(),
            Self::Comment { path, line, .. } => match (self.lines(), line) {
                (Some(l), Some(_)) => format!("Comment on {path}:{l}"),
                _ => format!("Comment on the file {path}"),
            },
        }
    }

    /// The lines a review comment is on, as `12` or `10-12`.
    pub fn lines(&self) -> Option<String> {
        match self {
            Self::Comment {
                line: Some(l),
                start_line,
                ..
            } => Some(match start_line {
                Some(s) => format!("{s}-{l}"),
                None => l.to_string(),
            }),
            _ => None,
        }
    }

    /// The info string of the block that proposes this, after `pabrica-`.
    pub fn block(&self) -> String {
        match self {
            Self::Reply {
                thread_id: Some(t), ..
            } => format!("reply thread={t}"),
            Self::Reply {
                thread_id: None, ..
            } => "reply".into(),
            Self::Resolve { thread_id, .. } => format!("resolve thread={thread_id}"),
            Self::Description { .. } => "description".into(),
            Self::Comment { path, .. } => match self.lines() {
                Some(l) => format!("comment line={l} file={path}"),
                None => format!("comment file={path}"),
            },
        }
    }

    pub fn thread(&self) -> Option<&str> {
        match self {
            Self::Reply { thread_id, .. } => thread_id.as_deref(),
            Self::Resolve { thread_id, .. } => Some(thread_id),
            Self::Description { .. } | Self::Comment { .. } => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalState {
    #[default]
    Proposed,
    Posted,
    Rejected,
    Failed,
}

/// Takes `pabrica-*` proposal blocks out of an answer: the text left, and what they propose.
///
/// A block opens with three or more backticks and closes with a line of at least as many, so a
/// body wrapped in four backticks keeps its own code blocks.
pub fn take_proposals(md: &str) -> (String, Vec<ProposedAction>) {
    let mut text = Vec::new();
    let mut found = Vec::new();
    let mut lines = md.lines();
    while let Some(line) = lines.next() {
        let Some((fence, info)) = open_fence(line) else {
            text.push(line);
            continue;
        };
        let Some(kind) = info.strip_prefix("pabrica-") else {
            text.push(line);
            continue;
        };
        let mut body = Vec::new();
        let mut close = None;
        for l in lines.by_ref() {
            let t = l.trim();
            if t.len() >= fence && t.chars().all(|c| c == '`') {
                close = Some(l);
                break;
            }
            body.push(l);
        }
        match close.and_then(|_| action(kind, body.join("\n").trim().to_owned())) {
            Some(a) => found.push(a),
            // A broken or unknown block stays in the text, so nothing is lost.
            None => {
                text.push(line);
                text.extend(body);
                text.extend(close);
            }
        }
    }
    let mut out = text.join("\n");
    while out.contains("\n\n\n") {
        out = out.replace("\n\n\n", "\n\n");
    }
    (out.trim().to_owned(), found)
}

/// The fence length and info string of a line that opens a code block.
fn open_fence(line: &str) -> Option<(usize, &str)> {
    let t = line.trim_start();
    let n = t.chars().take_while(|c| *c == '`').count();
    (n >= 3).then(|| (n, t[n..].trim()))
}

fn action(info: &str, body: String) -> Option<ProposedAction> {
    if let Some(at) = info.strip_prefix("comment ") {
        return comment(at, body);
    }
    let mut words = info.split_whitespace();
    let kind = words.next()?;
    let thread = words
        .find_map(|w| w.strip_prefix("thread="))
        .map(str::to_owned)
        .filter(|t| !t.is_empty());
    match kind {
        "reply" if !body.is_empty() => Some(ProposedAction::Reply {
            thread_id: thread,
            body,
        }),
        "resolve" => Some(ProposedAction::Resolve {
            thread_id: thread?,
            body,
        }),
        "description" if !body.is_empty() => Some(ProposedAction::Description { body }),
        _ => None,
    }
}

/// `line=12 file=src/a.rs`, `line=10-12 file=...` or `file=...`. The path is last, so it may hold spaces.
fn comment(at: &str, body: String) -> Option<ProposedAction> {
    let (before, path) = at.split_once("file=")?;
    let path = path.trim().trim_matches('"').replace('\\', "/");
    if path.is_empty() || body.is_empty() {
        return None;
    }
    let (line, start_line) = match before.trim() {
        "" => (None, None),
        l => {
            let l = l.strip_prefix("line=")?;
            let (from, to) = l.split_once('-').unwrap_or((l, l));
            let (from, to): (u32, u32) = (from.parse().ok()?, to.parse().ok()?);
            if from == 0 || from > to {
                return None;
            }
            (Some(to), (from < to).then_some(from))
        }
    };
    Some(ProposedAction::Comment {
        path,
        line,
        start_line,
        body,
    })
}

/// The disclaimer every AI-drafted post ends with, e.g. `*🤖 Generated with Claude Code (Claude Opus xHigh)*`.
pub fn ai_footer(model: &str, effort: Option<&str>) -> String {
    let mut label = model_label(model);
    if let Some(e) = effort.map(effort_label).filter(|e| !e.is_empty()) {
        label = format!("{label} {e}");
    }
    format!("*🤖 Generated with Claude Code ({label})*")
}

/// `claude-opus-4-8` as `Claude Opus 4.8`, `opus` as `Claude Opus`.
pub fn model_label(model: &str) -> String {
    let m = model.trim();
    let rest = m.strip_prefix("claude-").unwrap_or(m);
    let mut parts = rest.split('-');
    let name = capitalise(parts.next().unwrap_or_default());
    let version: Vec<&str> = parts
        .take(2)
        .take_while(|p| p.chars().all(|c| c.is_ascii_digit()) && p.len() < 3)
        .collect();
    match version.is_empty() {
        true => format!("Claude {name}"),
        false => format!("Claude {name} {}", version.join(".")),
    }
}

fn effort_label(e: &str) -> String {
    match e.trim() {
        "xhigh" => "xHigh".into(),
        other => capitalise(other),
    }
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// `body` with the footer as its last line, unless it already ends with one.
pub fn with_footer(body: &str, footer: &str) -> String {
    let body = body.trim_end();
    if footer.is_empty() || body.contains("Generated with Claude Code") {
        return body.to_owned();
    }
    format!("{body}\n\n{footer}")
}

/// A PR description that asks to be left alone: `<!-- claude:no-update -->`, "do not update",
/// "hands off" and the like, matched loosely as the pr-raise skill does.
pub fn description_opted_out(body: &str) -> bool {
    let lower = body.to_lowercase();
    let squashed: String = lower.split_whitespace().collect::<Vec<_>>().join(" ");
    let marker = lower
        .split("<!--")
        .skip(1)
        .filter_map(|c| c.split("-->").next())
        .any(|c| c.trim() == "claude:no-update");
    marker
        || [
            "do not update",
            "do not edit",
            "don't touch",
            "dont touch",
            "no auto-update",
            "hands off",
            "leave this alone",
        ]
        .iter()
        .any(|p| squashed.contains(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_comment_block_names_its_file_and_line_and_reads_back_the_same() {
        let read = |info: &str| take_proposals(&format!("````pabrica-{info}\nHm.\n````")).1;
        for (info, label) in [
            ("comment line=12 file=src/a.rs", "Comment on src/a.rs:12"),
            (
                "comment line=10-12 file=my docs/a b.md",
                "Comment on my docs/a b.md:10-12",
            ),
            ("comment file=src/a.rs", "Comment on the file src/a.rs"),
        ] {
            let got = read(info);
            assert_eq!(got[0].label(), label);
            assert_eq!(got[0].block(), info);
            assert_eq!(got[0].with_body("Hm.".into()), got[0]);
        }
        for bad in [
            "comment line=12",
            "comment line=0 file=a",
            "comment line=9-3 file=a",
            "comment line=x file=a",
        ] {
            assert!(read(bad).is_empty(), "{bad} stays as text");
        }
    }

    #[test]
    fn proposal_blocks_leave_the_answer_and_become_cards() {
        let md = "Here is a draft.\n\n````pabrica-reply thread=PRRT_1\nThanks, fixed in `a.rs`.\n\n```rust\nlet x = 1;\n```\n````\n\nAnd a comment:\n\n```pabrica-reply\nLooks good.\n```\n\n```rust\nfn keep() {}\n```";
        let (text, found) = take_proposals(md);
        assert_eq!(
            text,
            "Here is a draft.\n\nAnd a comment:\n\n```rust\nfn keep() {}\n```"
        );
        assert_eq!(
            found,
            vec![
                ProposedAction::Reply {
                    thread_id: Some("PRRT_1".into()),
                    body: "Thanks, fixed in `a.rs`.\n\n```rust\nlet x = 1;\n```".into(),
                },
                ProposedAction::Reply {
                    thread_id: None,
                    body: "Looks good.".into(),
                },
            ]
        );
    }

    #[test]
    fn resolve_needs_a_thread_and_unknown_or_open_blocks_stay_as_text() {
        let (_, found) = take_proposals("```pabrica-resolve thread=T9\n```");
        assert_eq!(
            found,
            vec![ProposedAction::Resolve {
                thread_id: "T9".into(),
                body: String::new()
            }]
        );
        for md in [
            "```pabrica-resolve\nDone\n```",
            "```pabrica-merge\nnow\n```",
            "```pabrica-description\nnever closed",
        ] {
            let (text, found) = take_proposals(md);
            assert!(found.is_empty(), "{md}");
            assert!(text.starts_with("```pabrica-"), "{md}");
        }
        let (_, found) = take_proposals("```pabrica-description\n## Why\nFaster.\n```");
        assert_eq!(
            found,
            vec![ProposedAction::Description {
                body: "## Why\nFaster.".into()
            }]
        );
    }

    #[test]
    fn the_footer_names_the_model_and_effort() {
        assert_eq!(
            ai_footer("opus", Some("xhigh")),
            "*🤖 Generated with Claude Code (Claude Opus xHigh)*"
        );
        assert_eq!(
            ai_footer("claude-opus-4-8", Some("max")),
            "*🤖 Generated with Claude Code (Claude Opus 4.8 Max)*"
        );
        assert_eq!(
            ai_footer("fable", None),
            "*🤖 Generated with Claude Code (Claude Fable)*"
        );
        let f = ai_footer("opus", None);
        assert_eq!(with_footer("Fixed.\n", &f), format!("Fixed.\n\n{f}"));
        assert_eq!(
            with_footer(&format!("Fixed.\n\n{f}"), &f),
            format!("Fixed.\n\n{f}")
        );
    }

    #[test]
    fn opt_out_markers_protect_a_description() {
        for body in [
            "## Why\n<!-- claude:no-update -->",
            "<!--claude:no-update-->",
            "Please DO NOT UPDATE this text.",
            "Hands   off, I wrote this.",
        ] {
            assert!(description_opted_out(body), "{body}");
        }
        assert!(!description_opted_out("## Why\nThe login was slow."));
    }
}
