//! gh-plus features on the engine: checks on my TFS items, skill runs, findings, summary pages,
//! the PR inbox and the robot's job list.

use pabrica_core::ghplus::{self, PrSkillKind, ReadyPr};

use super::*;

/// How many finished jobs the robot lists.
const ROBOT_DONE: usize = 15;

impl Core {
    /// The first ADO account: TFS checks only make sense there.
    fn ado_provider(&self) -> Option<Arc<dyn Provider>> {
        self.providers
            .iter()
            .find(|(id, _)| id.0.starts_with("ado"))
            .map(|(_, l)| l.provider.clone())
    }

    /// My open, ready-for-review PRs on the board, with the work items each names.
    fn ready_prs(&self) -> Vec<ReadyPr> {
        self.state
            .rows
            .iter()
            .filter(|r| r.is_open() && matches!(r.kind, RowKind::Feature | RowKind::Bug))
            .filter_map(|r| {
                let p = self
                    .state
                    .prs
                    .iter()
                    .find(|p| Some(&p.pr) == r.pr.as_ref())?;
                (p.state == PrState::Open && !p.draft).then_some((r, p))
            })
            .map(|(r, p)| {
                let mut ids = ghplus::ab_ids(&p.title, &p.head_branch, "");
                ids.extend(r.work_item.as_ref().map(|w| w.id));
                let name = p.pr.repo.rsplit('/').next().unwrap_or(&p.pr.repo);
                ReadyPr {
                    label: format!("{name}#{}", p.pr.number),
                    url: p.url.clone(),
                    ids,
                }
            })
            .collect()
    }

    /// `workitem.checks` and `workitem.fix`, off the loop.
    pub(super) fn wi_checks(&self, fix: Option<(String, Option<f64>)>, reply: ReplyTx) {
        let Some(ado) = self.ado_provider() else {
            let e = EngineError::new(ErrorCode::Unsupported, "No Azure DevOps account is set up");
            let _ = reply.send(Err(e));
            return;
        };
        let prs = self.ready_prs();
        tokio::spawn(async move {
            let r = async {
                let ids: Vec<u64> = prs.iter().flat_map(|p| p.ids.clone()).collect();
                let facts = ado.my_item_facts(&ids).await.map_err(remote)?;
                let found = ghplus::find_mine(&prs, &facts);
                let Some((key, size)) = fix else {
                    return Ok(Reply::WorkItemChecks(found));
                };
                let Some(check) = found.into_iter().find(|c| c.key == key) else {
                    let why = "That is already fixed, or it is no longer yours.";
                    return Err(EngineError::new(ErrorCode::NotFound, why));
                };
                let steps = check
                    .drafts(size)
                    .map_err(|e| EngineError::new(ErrorCode::InvalidParams, e))?;
                let wi = WorkItemRef {
                    provider: ado.id(),
                    project: String::new(),
                    id: check.id,
                };
                for step in steps {
                    ado.update_work_item(&wi, &step).await.map_err(remote)?;
                }
                Ok(Reply::Ok)
            }
            .await;
            let _ = reply.send(r);
        });
    }

    /// `pr.skill`: a summary or review task on the PR's open row, else a new PR review row.
    /// One that waits or runs for the same commit is not made twice.
    pub(super) fn pr_skill(
        &mut self,
        pr: PrRef,
        skill: PrSkillKind,
        now: Timestamp,
    ) -> Result<Reply, EngineError> {
        let row = self
            .state
            .rows
            .iter()
            .find(|r| r.is_open() && r.pr.as_ref() == Some(&pr))
            .map(|r| r.id.clone());
        let Some(row_id) = row else {
            let mut new = NewRow::new(
                RowKind::PrReview,
                format!("Review {}#{}", pr.repo, pr.number),
            );
            new.pr = Some(pr);
            return self.state.handle(Command::RowCreate(new), now);
        };
        let kind = skill.task_kind();
        if let Some(id) = self.state.skill_running(&pr, kind) {
            return Ok(Reply::Created { id: id.0 });
        }
        let mut task = NewTask::manual(row_id, kind.label());
        task.kind = kind;
        self.state.handle(Command::TaskCreate(task), now)
    }

    /// `pr.findings`: the newest Code review report on any of the PR's rows that lists findings.
    pub(super) fn pr_findings(&self, pr: &PrRef) -> Reply {
        let rows: Vec<&RowId> = self
            .state
            .rows
            .iter()
            .filter(|r| r.pr.as_ref() == Some(pr))
            .map(|r| &r.id)
            .collect();
        let reviews: Vec<&TaskId> = self
            .state
            .tasks
            .iter()
            .filter(|t| rows.contains(&&t.row_id) && t.kind == TaskKind::CodeReview)
            .map(|t| &t.id)
            .collect();
        let found = self
            .state
            .artifacts
            .iter()
            .filter(|a| a.kind == ArtifactKind::ReviewReport)
            .filter(|a| a.task_id.as_ref().is_some_and(|t| reviews.contains(&t)))
            .filter_map(|a| {
                Some((
                    a,
                    a.task_id.clone()?,
                    ghplus::parse_findings(&a.content_md)?,
                ))
            })
            .max_by_key(|(a, _, _)| a.created_at)
            .map(|(a, task, items)| {
                Box::new(ghplus::PrFindings {
                    row: a.row_id.clone(),
                    task,
                    at: a.created_at,
                    items,
                })
            });
        Reply::Findings(found)
    }

    /// `pr.page`: the newest Summary on the PR's rows as a page under `<data>/pages`.
    pub(super) fn pr_page(&self, pr: &PrRef) -> Result<Reply, EngineError> {
        let summary = self
            .state
            .artifacts
            .iter()
            .filter(|a| a.kind == ArtifactKind::Summary)
            .filter(|a| {
                self.state
                    .rows
                    .iter()
                    .any(|r| r.id == a.row_id && r.pr.as_ref() == Some(pr))
            })
            .max_by_key(|a| a.created_at)
            .ok_or_else(|| EngineError::not_found(format!("a summary of {pr}")))?;
        let token = uuid::Uuid::new_v4().simple().to_string();
        let dir = self.deps.options.data_dir.join("pages");
        let path = dir.join(format!("{token}.html"));
        let html = summary_page(&format!("{} #{}", pr.repo, pr.number), &summary.content_md);
        std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(&path, html))
            .map_err(|e| EngineError::new(ErrorCode::Internal, e.to_string()))?;
        Ok(Reply::Page { path, token })
    }

    /// Claude's review of `pr` on any of its rows, also a closed one.
    fn claude_review(&self, pr: &PrRef) -> Option<ghplus::ClaudeReview> {
        let of = self.state.rows.iter().filter(|r| r.pr.as_ref() == Some(pr));
        let rows: Vec<&Row> = of.collect();
        let tasks = (self.state.tasks.iter()).filter(|t| rows.iter().any(|r| r.id == t.row_id));
        let findings = match self.pr_findings(pr) {
            Reply::Findings(Some(f)) => u32::try_from(f.items.len()).ok(),
            _ => None,
        };
        let waits = |r: &&Row| r.kind == RowKind::PrReview && r.is_open();
        ghplus::ClaudeReview::of(tasks, findings, rows.iter().any(waits))
    }

    /// `inbox.rows`: the board's own PRs, and what the hosts know of all of them, off the loop.
    pub(super) fn inbox_rows(&mut self, mut prs: Vec<PrRef>, now: Timestamp, reply: ReplyTx) {
        prs.truncate(ghplus::MAX_INBOX_ROWS);
        let filter = Command::BoardGet {
            filter: Default::default(),
        };
        let items = self.state.work_items.clone();
        let mut found: HashMap<PrRef, ghplus::InboxRow> = match self.state.handle(filter, now) {
            Ok(Reply::Board(b)) => b
                .rows
                .iter()
                .filter(|r| r.row.is_open())
                .filter_map(|r| ghplus::InboxRow::from_board(r, &items))
                .map(|r| (r.pr.clone(), r))
                .collect(),
            _ => HashMap::new(),
        };
        let mut reviews: HashMap<PrRef, ghplus::ClaudeReview> = (prs.iter())
            .filter_map(|p| Some((p.clone(), self.claude_review(p)?)))
            .collect();
        let mut rest: HashMap<ProviderId, Vec<PrRef>> = HashMap::new();
        for pr in prs.iter().filter(|p| found.get(p).is_none_or(|r| !r.mine)) {
            let of = rest.entry(pr.provider.clone()).or_default();
            if !of.contains(pr) {
                of.push(pr.clone());
            }
        }
        let asks: Vec<_> = rest
            .into_iter()
            .filter_map(|(id, prs)| Some((self.provider(&id)?, prs)))
            .collect();
        tokio::spawn(async move {
            for (p, prs) in asks {
                match p.pr_glances(&prs).await {
                    Ok(gs) => {
                        for g in &gs {
                            found
                                .entry(g.snapshot.pr.clone())
                                .and_modify(|r| r.take_news(g))
                                .or_insert_with(|| ghplus::InboxRow::from_glance(g, &items));
                        }
                    }
                    // Those rows stay plain; the board's own still show.
                    Err(e) => tracing::debug!(error = %e, "inbox rows not read"),
                }
            }
            let rows = prs.iter().filter_map(|p| {
                let mut row = found.remove(p)?;
                row.claude = reviews.remove(p);
                Some(row)
            });
            let rows = rows.collect();
            let _ = reply.send(Ok(Reply::InboxRows(rows)));
        });
    }

    /// `inbox.get` and `robot.jobs` read the board as `board.get` shows it.
    pub(super) fn ghplus_view(&mut self, jobs: bool, now: Timestamp) -> Result<Reply, EngineError> {
        let filter = Command::BoardGet {
            filter: Default::default(),
        };
        let Reply::Board(board) = self.state.handle(filter, now)? else {
            return Err(EngineError::new(ErrorCode::Internal, "no board"));
        };
        if !jobs {
            return Ok(Reply::Inbox(ghplus::inbox(&board.rows)));
        }
        let activities: Vec<Activity> = self
            .activities
            .iter()
            .map(|(key, label)| Activity {
                key: key.clone(),
                label: label.clone(),
            })
            .collect();
        let j = ghplus::jobs(
            &board.rows,
            &self.state.task_status,
            &activities,
            ROBOT_DONE,
        );
        Ok(Reply::Jobs(Box::new(j)))
    }
}

/// A summary as a self-contained page. Raw HTML in the markdown is escaped.
pub(crate) fn summary_page(title: &str, md: &str) -> String {
    let body = pabrica_integrations::markdown_to_html(md);
    let title = title
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>{title}</title><style>body{{font:16px/1.5 system-ui,sans-serif;max-width:52rem;\
         margin:2rem auto;padding:0 1rem;color:#1f2328}}pre{{background:#f6f8fa;padding:.75rem;\
         overflow:auto}}code{{font-family:ui-monospace,monospace}}table{{border-collapse:collapse}}\
         td,th{{border:1px solid #d0d7de;padding:.25rem .5rem}}</style></head>\
         <body><h1>{title}</h1>\n{body}\n</body></html>\n"
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_summary_page_escapes_html_and_titles_itself() {
        let p = super::summary_page("o/<r> #1", "# Goal\n\n<script>x()</script>\n\n**ok**");
        assert!(p.starts_with("<!DOCTYPE html>"));
        assert!(p.contains("<title>o/&lt;r&gt; #1</title>"));
        assert!(!p.contains("<script>"), "{p}");
        assert!(p.contains("<strong>ok</strong>"));
    }
}
