//! Builds the task prompt and the appended system rules. Owned by stream S6.

use std::fmt::Write;

use pabrica_core::{Artifact, Decision, Row, RowId, Task, TaskKind};

/// The rules every agent gets, appended to Claude Code's system prompt.
pub fn system_rules(task: &Task) -> String {
    let id = &task.id;
    format!(
        "You are an agent working inside pabrica, on task {id}.\n\
         Rules:\n\
         1. When the task is done, run `pabrica api task.complete '{{\"id\":\"{id}\",\"summary\":\"...\",\"artifacts\":[{{\"kind\":\"summary\",\"title\":\"...\",\"content_md\":\"...\"}}]}}'`. \
         Artifact kinds: research, plan, summary, review_report, file, link.\n\
         2. If you need the human, run `pabrica api task.block '{{\"id\":\"{id}\",\"question\":\"...\"}}'` and stop. \
         Ending your turn without either call also asks the human, with your last message.\n\
         3. Record choices that could have gone another way with `pabrica api decision.add '{{\"row_id\":\"{row}\",\"question\":\"...\",\"choice\":\"...\",\"why\":\"...\"}}'`. \
         Run `pabrica api docs` to learn the rest of the API.\n\
         4. Stay inside your working folder and on your branch.\n\
         5. Read files with the Read tool and search with Grep and Glob, not `cat`, `grep` or `find` in Bash. \
         Run one command per Bash call: no `;`, `&&`, `||` or `|` chains, and no `cd` first, since you already start in your folder. \
         A chain that mixes a read with anything else asks the human every time.\n\
         When the JSON is long or holds a backslash, `$`, `?`, `*`, brackets or quotes, run `pabrica api <method> - <<'EOF'`, then the JSON, then `EOF` alone on the last line, with nothing else in the command. That form never needs the human's permission.",
        row = task.row_id,
    )
}

/// What one pipeline phase does, so a Research agent does not build the whole feature.
pub fn kind_brief(kind: TaskKind) -> Option<&'static str> {
    Some(match kind {
        TaskKind::Research => {
            "This is the research phase only. Read the code and find out what the row needs. \
             Do not change, create or commit any files. Report your findings as a `research` artifact."
        }
        TaskKind::Plan => {
            "This is the planning phase only. Turn the research into a short step-by-step plan. \
             Do not change, create or commit any files. Report it as a `plan` artifact."
        }
        TaskKind::Investigate => {
            "This is the investigation phase only. Find the cause of the bug and propose a fix. \
             Do not change, create or commit any files. Report it as a `research` artifact."
        }
        TaskKind::Develop => {
            "Build what the plan describes, with tests. Run the tests, then commit to your branch."
        }
        TaskKind::Fix => {
            "Fix the bug, with a test that fails without the fix. Run the tests, then commit to your branch."
        }
        TaskKind::Review => {
            "Review the commits on your branch against the default branch. Fix small problems \
             yourself and commit; report the rest as a `review_report` artifact."
        }
        TaskKind::Test => {
            "Run the project's tests and check the change does what the row asks. \
             Add any missing test and commit it. Report the results."
        }
        TaskKind::AddressComment => {
            "A review comment needs addressing: a bot's, or a person's the human agreed should be fixed. Read the whole thread with `pabrica api pr.get` first. \
             If the comment is right, fix it with a test, run the tests and commit to your branch, then call \
             `task.complete`: pabrica posts your summary as the reply on the thread and resolves it. \
             If the comment is wrong, or you cannot fix it, call `task.block` saying why; it then goes to the human."
        }
        TaskKind::TriageComment => {
            "A person left this review comment. Judge it; do not change, create or commit any files, and do not reply on the PR. \
             Read the whole thread with `pabrica api pr.get` and the code it points at. Then call `task.block` with your verdict, \
             which the human decides on:\n\
             1. AI-written? Yes, no or unsure, and the signals you used. A bot account is a strong yes; for a person, \
             weigh the wording, generic advice, and boilerplate like summaries or severity badges.\n\
             2. Do you agree? Yes, partly or no, and why.\n\
             3. If you agree: the fix you propose, with the files to change."
        }
        _ => return None,
    })
}

/// What an agent in a YOLO row (U9) does instead of asking the human.
pub fn yolo_brief(row: &RowId) -> String {
    format!(
        "## YOLO mode\n\n\
         This row runs in YOLO mode. The human is away until the Signoff at the end, so do not ask questions \
         and do not call `task.block` for a choice. When something could go more than one way:\n\n\
         1. Pick the most reasonable option, preferring the one that is easiest to reverse.\n\
         2. Record it: `pabrica api decision.add - <<'EOF'` then \
         `{{\"row_id\":\"{row}\",\"question\":\"...\",\"choice\":\"...\",\"reason\":\"...\",\"alternatives\":[\"...\"],\"significance\":\"high\",\"how_to_reverse\":\"...\",\"on_behalf_of_user\":true}}` then `EOF`.\n\
         3. Carry on with the task.\n\n\
         Significance: `high` changes what users see, a public API, stored data or security; \
         `medium` is a design choice inside the change; `low` is naming, style or a small detail.\n\n\
         Some things stay with the human even now: merging, marking the PR ready, force pushing or pushing \
         the default branch, secrets, config, deleting branches or worktrees, network installs, and anything \
         outside your folder. pabrica asks the human for those; do not try another way round."
    )
}

/// The first user turn: the row, the task, and what earlier phases left behind.
pub fn task_prompt(
    row: &Row,
    task: &Task,
    artifacts: &[Artifact],
    decisions: &[Decision],
) -> String {
    let mut p = String::new();
    let _ = writeln!(p, "# Task: {} ({})", task.title, task.kind.label());
    if let Some(brief) = kind_brief(task.kind) {
        let _ = writeln!(p, "\n{brief}");
    }
    if !task.body_md.trim().is_empty() {
        let _ = writeln!(p, "\n{}", task.body_md.trim());
    }
    if let Some(url) = &task.url {
        let _ = writeln!(p, "\nLink: {url}");
    }

    let _ = writeln!(p, "\n## Row: {} ({})", row.title, row.kind.label());
    if let Some(b) = &row.branch {
        let _ = writeln!(p, "- Branch: {b}");
    }
    if let Some(pr) = &row.pr {
        let _ = writeln!(p, "- Pull request: {pr}");
    }
    if let Some(wi) = &row.work_item {
        let _ = writeln!(p, "- Work item: {wi}");
    }
    if !row.body_md.trim().is_empty() {
        let _ = writeln!(p, "\n{}", row.body_md.trim());
    }

    if !artifacts.is_empty() {
        let _ = writeln!(p, "\n## Artifacts from earlier tasks");
        for a in artifacts {
            let _ = writeln!(p, "\n### {} ({:?})", a.title, a.kind);
            if let Some(path) = &a.path {
                let _ = writeln!(p, "File: {}", path.display());
            }
            if !a.content_md.trim().is_empty() {
                let _ = writeln!(p, "\n{}", a.content_md.trim());
            }
        }
    }

    if !decisions.is_empty() {
        let _ = writeln!(p, "\n## Decisions already made");
        for d in decisions {
            let why = if d.why.is_empty() {
                String::new()
            } else {
                format!(" Why: {}", d.why)
            };
            let verdict = match &d.yolo.review {
                Some(r) if !r.accepted => format!(
                    " The human rejected this: {}",
                    r.note.as_deref().unwrap_or("")
                ),
                _ => String::new(),
            };
            let _ = writeln!(p, "- {} {}.{why}{verdict}", d.question, d.choice);
        }
    }

    if row.yolo {
        let _ = writeln!(p, "\n{}", yolo_brief(&row.id));
    }

    let _ = writeln!(
        p,
        "\nDo the task, then report with `pabrica api task.complete` as your rules say."
    );
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    use pabrica_core::*;

    fn now() -> Timestamp {
        chrono::Utc::now()
    }

    fn row() -> Row {
        Row {
            id: RowId::from("row_1"),
            kind: RowKind::Feature,
            title: "Dark mode".into(),
            body_md: "Add a dark theme.".into(),
            state: RowState::Open,
            rank: 0,
            hold: false,
            yolo: false,
            parent: None,
            depends_on: vec![],
            repo: None,
            branch: Some("pabrica/dark-mode".into()),
            pr: None,
            work_item: None,
            created_at: now(),
            closed_at: None,
        }
    }

    fn task() -> Task {
        Task {
            id: TaskId::from("task_1"),
            row_id: RowId::from("row_1"),
            kind: TaskKind::Plan,
            title: "Plan dark mode".into(),
            body_md: String::new(),
            status: TaskStatus::InProgress,
            block: None,
            resolution: None,
            assignee: None,
            depends_on: vec![],
            origin: TaskOrigin::Pipeline,
            session: None,
            order: 0,
            url: None,
            created_at: now(),
            answer: None,
        }
    }

    #[test]
    fn read_only_phases_are_told_not_to_change_files() {
        let mut t = task();
        for kind in [TaskKind::Research, TaskKind::Plan, TaskKind::Investigate] {
            t.kind = kind;
            let p = task_prompt(&row(), &t, &[], &[]);
            assert!(
                p.contains("Do not change, create or commit any files"),
                "{kind:?}"
            );
        }
        t.kind = TaskKind::Develop;
        assert!(task_prompt(&row(), &t, &[], &[]).contains("commit to your branch"));
    }

    #[test]
    fn comment_tasks_say_who_resolves_and_who_decides() {
        let mut t = task();
        t.kind = TaskKind::TriageComment;
        let p = task_prompt(&row(), &t, &[], &[]);
        assert!(p.contains("do not change, create or commit any files"));
        assert!(p.contains("AI-written?") && p.contains("Do you agree?"));
        t.kind = TaskKind::AddressComment;
        let p = task_prompt(&row(), &t, &[], &[]);
        assert!(p.contains("posts your summary as the reply on the thread and resolves it"));
    }

    #[test]
    fn rules_tell_the_agent_how_to_report() {
        let r = system_rules(&task());
        assert!(r.contains(r#"task.complete '{"id":"task_1""#));
        assert!(r.contains(r#"task.block '{"id":"task_1""#));
        assert!(r.contains(r#""row_id":"row_1""#));
        assert!(r.contains("pabrica api docs"));
        assert!(r.contains("pabrica api <method> - <<'EOF'"));
    }

    #[test]
    fn rules_ask_for_one_command_per_bash_call() {
        let r = system_rules(&task());
        assert!(r.contains("Run one command per Bash call"));
        assert!(r.contains("Read tool"));
    }

    #[test]
    fn prompt_carries_row_task_artifacts_and_decisions() {
        let art = Artifact {
            id: ArtifactId::from("art_1"),
            row_id: RowId::from("row_1"),
            task_id: None,
            kind: ArtifactKind::Research,
            title: "Research notes".into(),
            content_md: "Themes live in YAML.".into(),
            path: None,
            created_at: now(),
        };
        let dec = Decision {
            id: DecisionId::from("dec_1"),
            row_id: RowId::from("row_1"),
            question: "Where do colours live?".into(),
            choice: "Theme files".into(),
            why: "Hot reload".into(),
            made_by: AgentId::from("architect"),
            at: now(),
            task_id: None,
            yolo: OnBehalf::default(),
        };
        let p = task_prompt(&row(), &task(), &[art], &[dec]);
        for s in [
            "# Task: Plan dark mode (Plan)",
            "## Row: Dark mode",
            "Branch: pabrica/dark-mode",
            "Add a dark theme.",
            "Research notes",
            "Themes live in YAML.",
            "Where do colours live? Theme files. Why: Hot reload",
        ] {
            assert!(p.contains(s), "missing {s:?} in\n{p}");
        }
    }

    #[test]
    fn a_yolo_row_tells_the_agent_to_decide_and_record() {
        let plain = task_prompt(&row(), &task(), &[], &[]);
        assert!(!plain.contains("YOLO"));
        let mut r = row();
        r.yolo = true;
        let p = task_prompt(&r, &task(), &[], &[]);
        for s in [
            "## YOLO mode",
            "do not call `task.block` for a choice",
            "easiest to reverse",
            r#""on_behalf_of_user":true"#,
            r#""row_id":"row_1""#,
            "\"significance\"",
            "force pushing",
        ] {
            assert!(p.contains(s), "missing {s:?} in\n{p}");
        }
    }
}
