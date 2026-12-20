//! Picks the model per agent and task kind (`pabrica_core::default_model` plus config). Owned by stream S6.

use std::collections::BTreeMap;

use pabrica_core::{Agent, ModelPolicy, TaskKind, default_model};
use serde::{Deserialize, Serialize};

/// Model per task kind from config `agents.models`. Values are CLI model aliases or full names.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ModelTable(pub BTreeMap<TaskKind, String>);

impl ModelTable {
    /// The override for `kind`, else the built-in default.
    pub fn model_for(&self, kind: TaskKind) -> &str {
        self.0
            .get(&kind)
            .map(String::as_str)
            .unwrap_or_else(|| default_model(kind))
    }
}

/// The model a session for `agent` on a `kind` task runs with. A model set for the kind in
/// config wins; without one ("role default") a fixed agent keeps its own model (DECISIONS U3).
pub fn pick_model(agent: &Agent, kind: TaskKind, table: &ModelTable) -> String {
    match (table.0.get(&kind), &agent.model) {
        (Some(m), _) => m.clone(),
        (None, ModelPolicy::Fixed(m)) => m.clone(),
        (None, ModelPolicy::Dynamic) => default_model(kind).to_owned(),
    }
}

/// Task kinds a local Claude session works on, in pipeline order. Human and remote kinds
/// are left out.
pub const CLAUDE_KINDS: [TaskKind; 21] = [
    TaskKind::Research,
    TaskKind::Plan,
    TaskKind::Develop,
    TaskKind::Review,
    TaskKind::Test,
    TaskKind::Evidence,
    TaskKind::VerifyMatrix,
    TaskKind::Investigate,
    TaskKind::Fix,
    TaskKind::Split,
    TaskKind::PrSummary,
    TaskKind::CodeReview,
    TaskKind::AddressComment,
    TaskKind::TriageComment,
    TaskKind::FixCi,
    TaskKind::FixTests,
    TaskKind::ResolveConflict,
    TaskKind::UpdateBranch,
    TaskKind::CleanupReady,
    TaskKind::CleanupMerged,
    TaskKind::Manual,
];

#[cfg(test)]
mod tests {
    use super::*;
    use pabrica_core::role_for;
    use pabrica_core::{AgentId, AgentRole};

    fn dynamic() -> Agent {
        Agent {
            id: AgentId::from("dyn"),
            name: "Dyn".into(),
            role: AgentRole::Dynamic,
            model: ModelPolicy::Dynamic,
            enabled: true,
            skills: Default::default(),
        }
    }

    #[test]
    fn dynamic_agents_use_the_table() {
        let t = ModelTable::default();
        for k in [
            TaskKind::Research,
            TaskKind::Plan,
            TaskKind::Split,
            TaskKind::Review,
            TaskKind::CodeReview,
            TaskKind::Investigate,
        ] {
            assert_eq!(pick_model(&dynamic(), k, &t), "fable");
        }
        for k in [
            TaskKind::Develop,
            TaskKind::Fix,
            TaskKind::Test,
            TaskKind::FixCi,
            TaskKind::CleanupMerged,
            TaskKind::PrSummary,
        ] {
            assert_eq!(pick_model(&dynamic(), k, &t), "opus");
        }
    }

    #[test]
    fn claude_kinds_leave_out_human_and_remote_work() {
        for k in CLAUDE_KINDS {
            assert_ne!(role_for(k), AgentRole::Human, "{k:?}");
            assert!(!k.runs_remotely());
        }
    }

    #[test]
    fn config_overrides_the_table() {
        let t: ModelTable = serde_json::from_str(r#"{"develop":"fable"}"#).unwrap();
        assert_eq!(pick_model(&dynamic(), TaskKind::Develop, &t), "fable");
        assert_eq!(pick_model(&dynamic(), TaskKind::Fix, &t), "opus");
    }
}
