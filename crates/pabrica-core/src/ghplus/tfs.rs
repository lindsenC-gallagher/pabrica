//! Checks on my own TFS work items, each with the fix pabrica can make (gh-plus `tfsme`).
//! Only items assigned to me, and Tasks named by my own ready-for-review PRs.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::WorkItemDraft;

/// TFS's estimate field on a Feature Backlog.
pub const SIZE_FIELD: &str = "Microsoft.VSTS.Scheduling.Size";

/// What a check needs to know about one work item.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WiFacts {
    pub id: u64,
    pub kind: String,
    pub state: String,
    pub title: String,
    /// The assignee's TFS identity id; `None` when unassigned.
    #[serde(default)]
    pub assigned_id: Option<String>,
    #[serde(default)]
    pub assigned_name: Option<String>,
    /// `DOMAIN\user`, which TFS takes when assigning.
    #[serde(default)]
    pub assigned_unique: Option<String>,
    #[serde(default)]
    pub size: Option<f64>,
    #[serde(default)]
    pub children: Vec<u64>,
    #[serde(default)]
    pub iteration: Option<String>,
}

/// What the host gave for the checks.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MineFacts {
    /// My TFS identity id.
    pub me_id: String,
    /// The work items my ready PRs name.
    pub pr_items: Vec<WiFacts>,
    /// My open Feature Backlogs.
    pub backlogs: Vec<WiFacts>,
    /// Their children.
    pub kids: Vec<WiFacts>,
}

/// One of my open, ready-for-review PRs and the work items it names.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReadyPr {
    /// `repo#12`.
    pub label: String,
    pub url: String,
    pub ids: Vec<u64>,
}

/// What a check found, and so what its fix does.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WiCheckKind {
    /// A Task my ready PR names is still open: Resolve it.
    Resolve { pr_label: String, pr_url: String },
    /// Every child of the Feature Backlog is closed: close it too.
    Close { tasks: usize },
    /// A child Task is Active while the backlog is Proposed: move it to `to`.
    Status { to: String, task: u64 },
    /// The backlog is in Test and its test Task belongs to someone else: hand it over.
    Assign {
        task: u64,
        to_name: String,
        to_unique: String,
    },
    /// The backlog has no estimate.
    Estimate,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WiCheck {
    /// Stable while the finding holds, e.g. `resolve-42`; the fix names it.
    pub key: String,
    pub id: u64,
    pub title: String,
    pub state: String,
    #[serde(flatten)]
    pub kind: WiCheckKind,
}

const GONE: [&str; 2] = ["Closed", "Removed"];

fn is_test(w: &WiFacts) -> bool {
    w.title
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word.starts_with("test"))
}

/// A Feature Backlog in a sprint, not parked on the project's backlog root.
fn in_sprint(w: &WiFacts) -> bool {
    w.iteration.as_deref().is_some_and(|i| i.contains('\\'))
}

/// What to tell me about my items. Pure.
pub fn find_mine(prs: &[ReadyPr], facts: &MineFacts) -> Vec<WiCheck> {
    let mut out = Vec::new();
    let mine = |w: &WiFacts| w.assigned_id.as_deref() == Some(facts.me_id.as_str());
    for w in &facts.pr_items {
        let done = GONE.contains(&w.state.as_str()) || w.state == "Resolved";
        if w.kind != "Task" || done || (w.assigned_id.is_some() && !mine(w)) {
            continue;
        }
        let Some(pr) = prs.iter().find(|p| p.ids.contains(&w.id)) else {
            continue;
        };
        out.push(check(
            w,
            "resolve",
            WiCheckKind::Resolve {
                pr_label: pr.label.clone(),
                pr_url: pr.url.clone(),
            },
        ));
    }
    for fb in facts.backlogs.iter().filter(|b| in_sprint(b)) {
        let kids: Vec<&WiFacts> = fb
            .children
            .iter()
            .filter_map(|id| facts.kids.iter().find(|k| k.id == *id))
            .filter(|k| k.state != "Removed")
            .collect();
        let tasks: Vec<&&WiFacts> = kids.iter().filter(|k| k.kind == "Task").collect();
        if !tasks.is_empty() && kids.iter().all(|k| k.state == "Closed") {
            out.push(check(
                fb,
                "close",
                WiCheckKind::Close { tasks: tasks.len() },
            ));
            continue; // about to close, so an estimate no longer matters
        }
        if fb.state == "Proposed"
            && let Some(t) = tasks.iter().find(|k| k.state == "Active")
        {
            let kind = WiCheckKind::Status {
                to: "Development".into(),
                task: t.id,
            };
            out.push(check(fb, "status", kind));
        }
        if fb.state == "Test"
            && let Some(t) = tasks.iter().find(|k| {
                is_test(k)
                    && k.assigned_id.is_some()
                    && !mine(k)
                    && !GONE.contains(&k.state.as_str())
            })
        {
            let kind = WiCheckKind::Assign {
                task: t.id,
                to_name: t.assigned_name.clone().unwrap_or_default(),
                to_unique: t.assigned_unique.clone().unwrap_or_default(),
            };
            let mut c = check(fb, "assign", kind);
            c.key = format!("assign-{}-{}", fb.id, t.id);
            out.push(c);
        }
        if fb.size.is_none() && mine(fb) {
            out.push(check(fb, "estimate", WiCheckKind::Estimate));
        }
    }
    out
}

fn check(w: &WiFacts, prefix: &str, kind: WiCheckKind) -> WiCheck {
    WiCheck {
        key: format!("{prefix}-{}", w.id),
        id: w.id,
        title: w.title.clone(),
        state: w.state.clone(),
        kind,
    }
}

impl WiCheck {
    /// One line for people.
    pub fn text(&self) -> String {
        let id = self.id;
        match &self.kind {
            WiCheckKind::Resolve { pr_label, .. } => {
                format!(
                    "AB#{id} is {} but {pr_label} is ready for review: resolve it.",
                    self.state
                )
            }
            WiCheckKind::Close { tasks } => {
                format!("Every task under AB#{id} is closed ({tasks}): close it.")
            }
            WiCheckKind::Status { to, task } => {
                format!(
                    "AB#{task} is Active but AB#{id} is still {}: move it to {to}.",
                    self.state
                )
            }
            WiCheckKind::Assign { to_name, task, .. } => {
                format!(
                    "AB#{id} is in Test: assign it to {to_name}, who has the test task AB#{task}."
                )
            }
            WiCheckKind::Estimate => format!("AB#{id} has no estimate."),
        }
    }

    /// The writes that fix it, in order. A Task not started goes through Active first, since
    /// TFS has no Proposed to Resolved move. `size` is the estimate I typed.
    pub fn drafts(&self, size: Option<f64>) -> Result<Vec<WorkItemDraft>, String> {
        let one = |field: &str, value: String| WorkItemDraft {
            fields: BTreeMap::from([(field.to_owned(), value)]),
            comment: None,
        };
        let state = |s: &str| one("System.State", s.to_owned());
        Ok(match &self.kind {
            WiCheckKind::Resolve { .. } if self.state != "Active" => {
                vec![state("Active"), state("Resolved")]
            }
            WiCheckKind::Resolve { .. } => vec![state("Resolved")],
            WiCheckKind::Close { .. } => vec![state("Closed")],
            WiCheckKind::Status { to, .. } => vec![state(to)],
            WiCheckKind::Assign { to_unique, .. } => {
                vec![one("System.AssignedTo", to_unique.clone())]
            }
            WiCheckKind::Estimate => match size.filter(|s| *s > 0.0 && s.is_finite()) {
                Some(s) => vec![one(SIZE_FIELD, s.to_string())],
                None => return Err("Type an estimate above 0.".into()),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wi(id: u64, kind: &str, state: &str, who: Option<&str>) -> WiFacts {
        WiFacts {
            id,
            kind: kind.into(),
            state: state.into(),
            title: format!("Item {id}"),
            assigned_id: who.map(Into::into),
            assigned_name: who.map(|w| format!("{w} name")),
            assigned_unique: who.map(|w| format!("DOM\\{w}")),
            iteration: Some("Doors\\Sprint 9".into()),
            ..Default::default()
        }
    }

    fn pr(ids: &[u64]) -> ReadyPr {
        ReadyPr {
            label: "web#7".into(),
            url: "https://github.com/o/web/pull/7".into(),
            ids: ids.to_vec(),
        }
    }

    #[test]
    fn a_task_my_ready_pr_names_should_be_resolved_through_active() {
        let facts = MineFacts {
            me_id: "me".into(),
            pr_items: vec![
                wi(1, "Task", "Proposed", Some("me")),
                wi(2, "Task", "Resolved", Some("me")),
                wi(3, "Task", "Active", Some("sam")),
                wi(4, "Bug", "Active", Some("me")),
            ],
            ..Default::default()
        };
        let found = find_mine(&[pr(&[1, 2, 3, 4])], &facts);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].key, "resolve-1");
        let steps = found[0].drafts(None).unwrap();
        assert_eq!(steps.len(), 2, "Proposed goes through Active");
        assert_eq!(steps[1].fields["System.State"], "Resolved");
        assert!(found[0].text().contains("web#7"));
    }

    #[test]
    fn backlog_checks_close_move_hand_over_and_estimate() {
        let mut done = wi(10, "Feature Backlog", "Development", Some("me"));
        done.children = vec![11, 12];
        let mut proposed = wi(20, "Feature Backlog", "Proposed", Some("me"));
        proposed.children = vec![21];
        let mut test = wi(30, "Feature Backlog", "Test", Some("me"));
        test.children = vec![31];
        test.size = Some(3.0);
        let mut parked = wi(40, "Feature Backlog", "Proposed", Some("me"));
        parked.iteration = Some("Doors".into());
        let mut tester = wi(31, "Task", "Proposed", Some("tess"));
        tester.title = "Test the doors".into();
        let facts = MineFacts {
            me_id: "me".into(),
            backlogs: vec![done, proposed, test, parked],
            kids: vec![
                wi(11, "Task", "Closed", Some("me")),
                wi(12, "Task", "Closed", None),
                wi(21, "Task", "Active", Some("me")),
                tester,
            ],
            ..Default::default()
        };
        let keys: Vec<String> = find_mine(&[], &facts).into_iter().map(|c| c.key).collect();
        assert_eq!(
            keys,
            ["close-10", "status-20", "estimate-20", "assign-30-31"],
            "a parked backlog is left alone"
        );
    }

    #[test]
    fn fixes_write_one_field_and_an_estimate_needs_a_number() {
        let c = |kind| WiCheck {
            key: "k".into(),
            id: 5,
            title: "t".into(),
            state: "Test".into(),
            kind,
        };
        let assign = c(WiCheckKind::Assign {
            task: 6,
            to_name: "Tess".into(),
            to_unique: "DOM\\tess".into(),
        });
        assert_eq!(
            assign.drafts(None).unwrap()[0].fields["System.AssignedTo"],
            "DOM\\tess"
        );
        assert!(c(WiCheckKind::Estimate).drafts(None).is_err());
        assert!(c(WiCheckKind::Estimate).drafts(Some(-1.0)).is_err());
        assert_eq!(
            c(WiCheckKind::Estimate).drafts(Some(5.0)).unwrap()[0].fields[SIZE_FIELD],
            "5"
        );
    }
}
