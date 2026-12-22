//! Pointers to things: rows, tasks, todos, pull requests, work items, URLs.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::ids::*;

/// A pull request (GitHub) or merge request (GitLab) on any host.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PrRef {
    /// e.g. `github:github.com`, `gitlab:gitlab.example.com`.
    pub provider: ProviderId,
    /// `owner/repo` or `group/sub/project`.
    pub repo: String,
    /// PR number or MR iid.
    pub number: u64,
}

impl fmt::Display for PrRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}#{}", self.provider, self.repo, self.number)
    }
}

/// An Azure DevOps work item.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct WorkItemRef {
    pub provider: ProviderId,
    pub project: String,
    pub id: u64,
}

impl fmt::Display for WorkItemRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}/{}", self.provider, self.project, self.id)
    }
}

/// Links, history, search and notifications all point at things with this.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "ref", rename_all = "snake_case")]
pub enum EntityRef {
    Row(RowId),
    Task(TaskId),
    Todo(TodoId),
    Pr(PrRef),
    WorkItem(WorkItemRef),
    Url(String),
}

impl EntityRef {
    pub fn kind(&self) -> EntityKind {
        match self {
            EntityRef::Row(_) => EntityKind::Row,
            EntityRef::Task(_) => EntityKind::Task,
            EntityRef::Todo(_) => EntityKind::Todo,
            EntityRef::Pr(_) => EntityKind::Pr,
            EntityRef::WorkItem(_) => EntityKind::WorkItem,
            EntityRef::Url(_) => EntityKind::Url,
        }
    }

    /// A stable string form, used in dedupe keys and as a store key.
    pub fn key(&self) -> String {
        match self {
            EntityRef::Row(id) => id.0.clone(),
            EntityRef::Task(id) => id.0.clone(),
            EntityRef::Todo(id) => id.0.clone(),
            EntityRef::Pr(pr) => pr.to_string(),
            EntityRef::WorkItem(wi) => wi.to_string(),
            EntityRef::Url(u) => u.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityKind {
    Row,
    Task,
    Todo,
    Pr,
    WorkItem,
    Url,
}

/// Whether `label` (a dev container's `devcontainer.local_folder` label) names `folder`:
/// Windows paths differ in case and slashes.
pub fn same_folder(label: &str, folder: &std::path::Path) -> bool {
    let norm = |s: &str| s.replace('\\', "/").trim_end_matches('/').to_lowercase();
    norm(label) == norm(&folder.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entity_ref_json_shape() {
        let r = EntityRef::Row(RowId::from("row_1"));
        assert_eq!(
            serde_json::to_value(&r).unwrap(),
            serde_json::json!({"kind": "row", "ref": "row_1"})
        );
    }

    #[test]
    fn pr_key_is_stable() {
        let pr = PrRef {
            provider: "github:github.com".into(),
            repo: "owner/repo".into(),
            number: 482,
        };
        assert_eq!(EntityRef::Pr(pr).key(), "github:github.com/owner/repo#482");
    }
}
