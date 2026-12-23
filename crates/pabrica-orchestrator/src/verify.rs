//! Verify matrix tasks: where their screenshots go, the PR section, and the block when nothing is set up.

use pabrica_core::*;

use crate::state::State;

/// The question a Verify matrix task blocks with when `verification.environments` is empty.
use pabrica_core::NO_ENVIRONMENTS;

impl State {
    /// `<data_dir>/evidence/<row id>/verify`: the screenshots of one row's matrix.
    pub(crate) fn verify_dir(&self, row: &RowId) -> std::path::PathBuf {
        self.evidence_root.join(row.as_str()).join("verify")
    }

    /// Blocks a Verify matrix task that has no environments to check. True when it blocked.
    pub(crate) fn block_verify_without_envs(&mut self, task: &Task, now: Timestamp) -> bool {
        if task.kind != TaskKind::VerifyMatrix || !self.verify_envs.is_empty() {
            return false;
        }
        let reason = BlockReason::Question {
            text: NO_ENVIRONMENTS.into(),
            questions: Vec::new(),
        };
        let why = TransitionCause::Block { reason };
        self.move_task_as(
            &task.id,
            TaskStatus::Blocked,
            why,
            Some("pabrica".into()),
            now,
        )
        .is_ok()
    }

    /// Queues the tasks that wait for test environments, once there are some.
    pub(crate) fn start_verify_with_envs(&mut self, now: Timestamp) {
        if self.verify_envs.is_empty() {
            return;
        }
        let waits = |t: &&Task| t.status == TaskStatus::Blocked && waits_for_envs(t);
        let ids: Vec<_> = (self.tasks.iter().filter(waits))
            .map(|t| t.id.clone())
            .collect();
        for id in ids {
            let _ = self.move_task(&id, TaskStatus::Waiting, TransitionCause::Requeue, now);
        }
    }

    /// The row's verify matrix as a PR section, or nothing when no verdicts came in.
    pub(crate) fn verify_md(&self, row: &RowId) -> String {
        let arts: Vec<Artifact> = self
            .artifacts
            .iter()
            .filter(|a| &a.row_id == row)
            .cloned()
            .collect();
        match VerifyMatrix::from_artifacts(&arts).to_markdown() {
            t if t.is_empty() => t,
            t => format!("\n\n## Verification\n\n{}", t.trim_end()),
        }
    }
}

/// The passwords a Verify matrix session reads, one variable per environment that has one stored.
pub(crate) fn verify_secret_env(
    kind: TaskKind,
    envs: &[VerifyEnvironment],
    secrets: Option<&dyn pabrica_config::SecretStore>,
) -> Vec<(String, String)> {
    let (TaskKind::VerifyMatrix, Some(store)) = (kind, secrets) else {
        return Vec::new();
    };
    envs.iter()
        .filter_map(|e| match store.get(&verify_secret_key(&e.name)) {
            Ok(Some(v)) => Some((verify_secret_var(&e.name), v)),
            Ok(None) => None,
            Err(err) => {
                tracing::warn!("verify password for {}: {err}", e.name);
                None
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use pabrica_config::Config;
    use pabrica_core::*;

    use crate::state::State;

    fn state(envs: serde_json::Value) -> (State, RowId, Task) {
        let cfg: Config = serde_json::from_value(serde_json::json!({
            "pipelines": { "feature": ["develop", "verify_matrix", "raise_draft_pr"] },
            "verification": { "environments": envs },
        }))
        .unwrap();
        let now = chrono::Utc::now();
        let mut s = State::new(Default::default(), &cfg, now);
        s.evidence_root = std::path::Path::new("data").join("evidence");
        let id = s.create_row(NewRow::new(RowKind::Feature, "F"), now);
        let t = s
            .tasks
            .iter()
            .find(|t| t.row_id == id && t.kind == TaskKind::VerifyMatrix)
            .unwrap()
            .clone();
        (s, id, t)
    }

    #[test]
    fn the_prompt_lists_each_environment_and_size_and_saves_under_the_rows_verify_folder() {
        let (s, id, t) = state(serde_json::json!([
            { "name": "CC 9.30", "deployment": "onprem", "url": "https://cc930.local",
              "viewports": [{ "name": "Phone", "width": 390, "height": 844 }] }
        ]));
        let row = s.rows.iter().find(|r| r.id == id).unwrap().clone();
        let p = s.task_prompt(&row, &t);
        let dir = s.verify_dir(&id);
        assert!(dir.ends_with(std::path::Path::new(id.as_str()).join("verify")));
        assert!(p.contains("### CC 9.30 (on-prem)"), "{p}");
        assert!(p.contains("- [ ] Phone at 390×844"), "{p}");
        assert!(p.contains(&dir.display().to_string()), "{p}");
    }

    #[test]
    fn with_no_environments_the_task_blocks_and_points_to_settings() {
        let (mut s, _, t) = state(serde_json::json!([]));
        let now = chrono::Utc::now();
        assert!(s.block_verify_without_envs(&t, now));
        let t = s.task(&t.id).unwrap();
        assert_eq!(t.status, TaskStatus::Blocked);
        assert!(
            matches!(&t.block, Some(BlockReason::Question { text, .. }) if text.contains("Settings → Verification"))
        );
        assert_eq!(s.task_status.last().unwrap().by, "pabrica");
    }

    #[test]
    fn only_a_verify_session_gets_the_stored_passwords() {
        use pabrica_config::{MemorySecretStore, SecretStore};
        let store = MemorySecretStore::new();
        store.set(&verify_secret_key("CC 9.30"), "pw").unwrap();
        let envs: Vec<VerifyEnvironment> = serde_json::from_value(serde_json::json!([
            { "name": "CC 9.30" }, { "name": "Cloud" }
        ]))
        .unwrap();
        let env = super::verify_secret_env(TaskKind::VerifyMatrix, &envs, Some(&store));
        assert_eq!(
            env,
            [("PABRICA_VERIFY_SECRET_CC_9_30".to_owned(), "pw".to_owned())]
        );
        assert!(super::verify_secret_env(TaskKind::Develop, &envs, Some(&store)).is_empty());
    }

    #[test]
    fn verdicts_fill_the_pr_verification_section() {
        let (mut s, id, t) = state(serde_json::json!([{ "name": "A" }]));
        let now = chrono::Utc::now();
        assert!(!s.block_verify_without_envs(&t, now));
        assert_eq!(s.verify_md(&id), "");
        s.handle(
            Command::ArtifactAdd(NewArtifact {
                row_id: None,
                task_id: Some(t.id.clone()),
                kind: ArtifactKind::Verdict,
                title: "A / Phone: pass".into(),
                content_md: "Fine.\n\n```json\n{\"environment\":\"A\",\"viewport\":\"Phone\",\"verdict\":\"pass\"}\n```".into(),
                path: Some(s.verify_dir(&id).join("A--Phone.png")),
            }),
            now,
        )
        .unwrap();
        assert_eq!(
            s.verify_md(&id),
            "\n\n## Verification\n\n| Environment | Phone |\n|---|---|\n| A | pass |"
        );
    }
}
