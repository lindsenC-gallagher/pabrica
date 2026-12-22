//! gh-plus features built into pabrica: checks on my TFS items, the PR inbox, the robot's job
//! list, review findings, and the spec and translation file rules. Pure: the engine and the UI
//! feed them data.

pub mod files;
pub mod findings;
pub mod inbox;
pub mod robot;
pub mod rows;
pub mod tfs;

pub use files::*;
pub use findings::*;
pub use inbox::*;
pub use robot::*;
pub use rows::*;
pub use tfs::*;

/// The work items a PR names: the title's `AB#`s, else the branch's, else the description's.
/// A description often names follow-ups too, so it is the last resort.
pub fn ab_ids(title: &str, branch: &str, body: &str) -> Vec<u64> {
    [title, branch, body]
        .into_iter()
        .map(ids_in)
        .find(|ids| !ids.is_empty())
        .unwrap_or_default()
}

fn ids_in(text: &str) -> Vec<u64> {
    let mut out = Vec::new();
    let upper = text.to_uppercase();
    for (i, m) in upper.match_indices("AB#") {
        let digits: String = upper[i + m.len()..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        if let Ok(id) = digits.parse::<u64>()
            && !out.contains(&id)
        {
            out.push(id);
        }
    }
    out
}

/// What `pr.skill` runs on a PR.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrSkillKind {
    /// A PR summary task.
    Summary,
    /// A code review task, whose report lists findings.
    Review,
}

impl PrSkillKind {
    pub fn task_kind(self) -> crate::TaskKind {
        match self {
            PrSkillKind::Summary => crate::TaskKind::PrSummary,
            PrSkillKind::Review => crate::TaskKind::CodeReview,
        }
    }
}
