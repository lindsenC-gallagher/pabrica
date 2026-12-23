use super::*;

impl State {
    pub(super) fn record_visit(&mut self, target: EntityRef, now: Timestamp) {
        let title = self.title_of(&target);
        let recent = self
            .history
            .iter_mut()
            .filter(|h| h.target == target)
            .find(|h| (now - h.visited_at).num_seconds() < REVISIT_WINDOW_SECS);
        let entry = match recent {
            Some(h) => {
                h.visited_at = now;
                h.title = title;
                h.clone()
            }
            None => {
                let h = HistoryEntry {
                    id: HistoryId::new(),
                    target: target.clone(),
                    title,
                    subtitle: self.subtitle_of(&target),
                    visited_at: now,
                };
                self.history.push(h.clone());
                h
            }
        };
        self.out.changes.push(Change::History(entry));
        self.out
            .events
            .push(Event::changed(Topic::History, vec![target]));
    }

    pub fn title_of(&self, target: &EntityRef) -> String {
        match target {
            EntityRef::Row(id) => self
                .rows
                .iter()
                .find(|r| &r.id == id)
                .map(|r| r.title.clone()),
            EntityRef::Task(id) => self
                .tasks
                .iter()
                .find(|t| &t.id == id)
                .map(|t| t.title.clone()),
            EntityRef::Todo(id) => self
                .todos
                .iter()
                .find(|t| &t.id == id)
                .map(|t| t.title.clone()),
            EntityRef::Pr(pr) => self
                .pr_snapshot(pr)
                .map(|p| format!("#{} {}", pr.number, p.title)),
            EntityRef::WorkItem(wi) => self
                .work_items
                .iter()
                .find(|w| &w.wi == wi)
                .map(|w| format!("{} {}", wi.id, w.title)),
            EntityRef::Url(u) => Some(u.clone()),
        }
        .unwrap_or_else(|| target.key())
    }

    pub(super) fn subtitle_of(&self, target: &EntityRef) -> Option<String> {
        match target {
            EntityRef::Task(id) => {
                let t = self.tasks.iter().find(|t| &t.id == id)?;
                self.rows
                    .iter()
                    .find(|r| r.id == t.row_id)
                    .map(|r| r.title.clone())
            }
            EntityRef::Pr(pr) => Some(pr.repo.clone()),
            EntityRef::WorkItem(wi) => Some(wi.project.clone()),
            _ => None,
        }
    }

    /// `title`, with the row's title after a task's: "Human review" alone could be any row's.
    fn with_row(&self, target: &EntityRef, title: &str) -> String {
        match self.subtitle_of(target) {
            Some(row) if matches!(target, EntityRef::Task(_)) => format!("{title} · {row}"),
            _ => title.to_owned(),
        }
    }

    /// Names the row in every task hit.
    pub fn name_rows(&self, hits: &mut [SearchHit]) {
        for h in hits {
            h.title = self.with_row(&h.target, &h.title);
        }
    }

    pub(super) fn recent(&self, limit: u32) -> Vec<RecentItem> {
        let mut entries: Vec<&HistoryEntry> = self.history.iter().collect();
        entries.sort_by_key(|h| std::cmp::Reverse(h.visited_at));
        let mut out: Vec<RecentItem> = Vec::new();
        for h in entries {
            if out.iter().any(|r| r.target == h.target) {
                continue;
            }
            out.push(RecentItem {
                target: h.target.clone(),
                title: self.with_row(&h.target, &h.title),
                state: match &h.target {
                    EntityRef::Pr(pr) => self.pr_snapshot(pr).map(PrSnapshot::remote_state),
                    _ => None,
                },
                last_visited: h.visited_at,
                pinned: self.pinned.contains(&h.target),
            });
        }
        out.sort_by_key(|r| !r.pinned);
        out.truncate(limit as usize);
        out
    }

    /// The PR or work item a link names: a URL, or a bare work item id (`1234`, `#1234`, `AB#1234`).
    pub fn link_target(&self, text: &str) -> Option<EntityRef> {
        let by_id = pabrica_core::bare_work_item_id(text).and_then(|id| {
            // A bare id names a work item on the first Azure DevOps account set up.
            let (provider, _, project) = self.integrations.ado.first()?;
            Some(EntityRef::WorkItem(WorkItemRef {
                provider: provider.clone(),
                project: project.clone(),
                id,
            }))
        });
        by_id.or_else(|| crate::events::parse_url(text, &self.integrations))
    }

    /// For a pasted PR or work item link, or `AB#1234`: the item itself, then any row made from it.
    pub fn link_hits(&self, q: &SearchQuery) -> Vec<SearchHit> {
        // In search a bare number is too common to read as a work item, so it needs `AB#`.
        let text = q.text.trim();
        let id_like = pabrica_core::bare_work_item_id(text).is_some();
        if id_like && !text.to_ascii_uppercase().starts_with("AB#") {
            return Vec::new();
        }
        let Some(target) = self.link_target(text) else {
            return Vec::new();
        };
        let (kind, title) = match &target {
            EntityRef::Pr(p) => (
                SearchKind::Pr,
                self.pr_snapshot(p)
                    .map_or_else(|| format!("{}#{}", p.repo, p.number), |s| s.title.clone()),
            ),
            EntityRef::WorkItem(w) => (
                SearchKind::WorkItem,
                self.work_items
                    .iter()
                    .find(|s| &s.wi == w)
                    .map_or_else(|| format!("Work item {}", w.id), |s| s.title.clone()),
            ),
            _ => return Vec::new(),
        };
        let rows = self.rows.iter().filter(|r| match &target {
            EntityRef::Pr(p) => r.pr.as_ref() == Some(p),
            EntityRef::WorkItem(w) => r.work_item.as_ref() == Some(w),
            _ => false,
        });
        let mut out = vec![SearchHit {
            target: target.clone(),
            kind,
            title,
            snippet: String::new(),
            score: 1000.0,
        }];
        out.extend(rows.map(|r| SearchHit {
            target: EntityRef::Row(r.id.clone()),
            kind: SearchKind::Row,
            title: r.title.clone(),
            snippet: if r.is_open() {
                "Row".into()
            } else {
                "Closed row".into()
            },
            score: 999.0,
        }));
        out
    }

    /// `123` or `#123`: the PRs in History with that number, newest visit first. A PR opened by
    /// its link counts too.
    pub fn history_pr_hits(&self, q: &SearchQuery) -> Vec<SearchHit> {
        let text = q.text.trim();
        let digits = text.strip_prefix('#').unwrap_or(text);
        let wanted = q.kinds.is_empty() || q.kinds.contains(&SearchKind::Pr);
        let is_number = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
        let Some(number) = digits.parse().ok().filter(|_: &u64| wanted && is_number) else {
            return Vec::new();
        };
        let mut seen: Vec<(PrRef, Timestamp)> = Vec::new();
        for h in &self.history {
            let pr = match &h.target {
                EntityRef::Pr(p) => Some(p.clone()),
                EntityRef::Url(u) => match crate::events::parse_url(u, &self.integrations) {
                    Some(EntityRef::Pr(p)) => Some(p),
                    _ => None,
                },
                _ => None,
            };
            let Some(pr) = pr.filter(|p| p.number == number) else {
                continue;
            };
            match seen.iter_mut().find(|(p, _)| *p == pr) {
                Some((_, at)) => *at = h.visited_at.max(*at),
                None => seen.push((pr, h.visited_at)),
            }
        }
        seen.sort_by_key(|(_, at)| std::cmp::Reverse(*at));
        seen.into_iter()
            .take(q.limit as usize)
            .enumerate()
            .map(|(i, (pr, _))| SearchHit {
                title: self
                    .pr_snapshot(&pr)
                    .map_or_else(|| format!("{}#{number}", pr.repo), |s| s.title.clone()),
                snippet: pr.repo.clone(),
                kind: SearchKind::Pr,
                target: EntityRef::Pr(pr),
                // Above any text match, in this order.
                score: 900.0 - i as f32,
            })
            .collect()
    }

    /// Substring search over the board and todos, for stores without an index.
    pub fn search_local(&self, q: &SearchQuery) -> Vec<SearchHit> {
        let text = q.text.to_lowercase();
        let wants = |k: SearchKind| q.kinds.is_empty() || q.kinds.contains(&k);
        let hit = |target, kind, title: &str| SearchHit {
            target,
            kind,
            title: title.to_owned(),
            snippet: String::new(),
            score: 1.0,
        };
        let mut out = Vec::new();
        if wants(SearchKind::Row) {
            out.extend(
                self.rows
                    .iter()
                    .filter(|r| r.title.to_lowercase().contains(&text))
                    .map(|r| hit(EntityRef::Row(r.id.clone()), SearchKind::Row, &r.title)),
            );
        }
        if wants(SearchKind::Task) {
            out.extend(
                self.tasks
                    .iter()
                    .filter(|t| t.title.to_lowercase().contains(&text))
                    .map(|t| hit(EntityRef::Task(t.id.clone()), SearchKind::Task, &t.title)),
            );
        }
        if wants(SearchKind::Todo) {
            out.extend(
                self.todos
                    .iter()
                    .filter(|t| t.title.to_lowercase().contains(&text))
                    .map(|t| hit(EntityRef::Todo(t.id.clone()), SearchKind::Todo, &t.title)),
            );
        }
        out.truncate(q.limit as usize);
        out
    }
}
