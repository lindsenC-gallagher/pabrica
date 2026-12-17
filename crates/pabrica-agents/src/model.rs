//! Picks the model per agent and task kind (`pabrica_core::default_model` plus config). Owned by stream S6.

use std::collections::BTreeMap;

use pabrica_core::{
    Agent, AgentId, AgentRole, ModelPolicy, TaskKind, default_model, role_fits, role_for,
};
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
pub const CLAUDE_KINDS: [TaskKind; 19] = [
    TaskKind::Research,
    TaskKind::Plan,
    TaskKind::Develop,
    TaskKind::Review,
    TaskKind::Test,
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

/// The agent a `kind` task goes to when the whole roster is free, and the model it runs.
/// With no fitting agent, the model is the table's.
pub fn resolve_model<'a>(
    roster: &'a [Agent],
    kind: TaskKind,
    table: &ModelTable,
) -> (Option<&'a Agent>, String) {
    let free = |a: &&Agent| a.enabled && !a.is_human();
    let need = role_for(kind);
    let agent = roster
        .iter()
        .filter(free)
        .find(|a| a.role == need)
        .or_else(|| roster.iter().filter(free).find(|a| role_fits(a.role, kind)));
    let model = match agent {
        Some(a) => pick_model(a, kind, table),
        None => table.model_for(kind).to_owned(),
    };
    (agent, model)
}

/// Architect, Developer, Reviewer, Tester and me. Used when config has no roster.
pub fn default_roster() -> Vec<Agent> {
    let agent = |id: &str, name: &str, role, model: &str| Agent {
        id: AgentId::from(id),
        name: name.into(),
        role,
        model: ModelPolicy::Fixed(model.into()),
        enabled: true,
    };
    vec![
        agent("architect", "Architect", AgentRole::Architect, "fable"),
        agent("developer", "Developer", AgentRole::Developer, "opus"),
        agent("reviewer", "Reviewer", AgentRole::Reviewer, "fable"),
        agent("tester", "Tester", AgentRole::Tester, "opus"),
        Agent {
            id: AgentId::me(),
            name: "me".into(),
            role: AgentRole::Human,
            model: ModelPolicy::Dynamic,
            enabled: true,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dynamic() -> Agent {
        Agent {
            id: AgentId::from("dyn"),
            name: "Dyn".into(),
            role: AgentRole::Dynamic,
            model: ModelPolicy::Dynamic,
            enabled: true,
        }
    }

    #[test]
    fn fixed_agents_keep_their_model() {
        let roster = default_roster();
        let t = ModelTable::default();
        assert_eq!(pick_model(&roster[0], TaskKind::Develop, &t), "fable");
        assert_eq!(pick_model(&roster[1], TaskKind::Research, &t), "opus");
        assert_eq!(pick_model(&roster[2], TaskKind::Review, &t), "fable");
        assert_eq!(pick_model(&roster[3], TaskKind::Test, &t), "opus");
        assert!(roster[4].is_human());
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
    fn a_model_set_for_an_operation_beats_the_agents_own() {
        let roster = default_roster();
        let t: ModelTable =
            serde_json::from_str(r#"{"develop":"fable","research":"opus"}"#).unwrap();
        assert_eq!(pick_model(&roster[1], TaskKind::Develop, &t), "fable");
        assert_eq!(pick_model(&roster[0], TaskKind::Research, &t), "opus");
        // Role default: no entry, so each agent keeps its own model.
        assert_eq!(pick_model(&roster[1], TaskKind::Fix, &t), "opus");
        assert_eq!(pick_model(&roster[2], TaskKind::Review, &t), "fable");
    }

    #[test]
    fn claude_kinds_leave_out_human_and_remote_work() {
        for k in CLAUDE_KINDS {
            assert_ne!(role_for(k), AgentRole::Human, "{k:?}");
            assert!(!k.runs_remotely());
        }
    }

    #[test]
    fn resolving_names_the_agent_and_its_model() {
        let roster = default_roster();
        let mut t = ModelTable::default();
        let (a, m) = resolve_model(&roster, TaskKind::Develop, &t);
        assert_eq!(
            (a.map(|a| a.name.as_str()), m.as_str()),
            (Some("Developer"), "opus")
        );
        t.0.insert(TaskKind::Develop, "fable".into());
        assert_eq!(resolve_model(&roster, TaskKind::Develop, &t).1, "fable");
        // Manual tasks need a dynamic agent; there is none, so the table decides.
        assert_eq!(
            resolve_model(&roster, TaskKind::Manual, &t),
            (None, "opus".into())
        );
        let mut off = roster.clone();
        off[1].enabled = false;
        assert_eq!(resolve_model(&off, TaskKind::Fix, &t).0, None);
    }

    #[test]
    fn config_overrides_the_table() {
        let t: ModelTable = serde_json::from_str(r#"{"develop":"fable"}"#).unwrap();
        assert_eq!(pick_model(&dynamic(), TaskKind::Develop, &t), "fable");
        assert_eq!(pick_model(&dynamic(), TaskKind::Fix, &t), "opus");
    }
}
