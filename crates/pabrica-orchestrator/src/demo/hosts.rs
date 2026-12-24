//! In-memory GitHub and Azure DevOps for the demo profile: PRs and work items seeded from core's
//! fixtures, every write kept here and shown on the next poll. Nothing leaves the machine.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use pabrica_core::fixtures::{FakeState, sample};
use pabrica_core::*;
use pabrica_integrations::diff::{default_test_pattern, diff_pr};
use pabrica_integrations::{
    ActOutcome, NewPr, Provider, ProviderAction, ProviderError, Tracked, WorkItemFields,
};

use crate::Clock;
use crate::sim::DEMO_LOGIN;

/// The reviewer who approves my demo PRs once they are ready and green.
const REVIEWER: &str = "sam";
const CHECKS: [&str; 2] = ["build", "unit tests"];

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Hosted {
    detail: PrDetail,
    /// The snapshot the last poll reported, to diff against.
    seen: Option<PrSnapshot>,
    /// Read once, so the next read is from the cache, as with a real host.
    read: bool,
}

#[derive(Default)]
struct GhState {
    prs: HashMap<PrRef, Hosted>,
    next: u64,
    /// PRs asking for my review, reported once as `ReviewRequested`.
    requests: Vec<PrRef>,
}

/// What the bare origin says about a PR's branch.
#[derive(Default)]
struct GitFacts {
    head_sha: Option<String>,
    mergeable: Option<Mergeable>,
}

/// GitHub for the demo: PRs live in memory and their branches in the demo's bare origin.
/// Checks pass one poll after a push, and sam approves my PR once it is ready and green.
pub struct DemoGithub {
    id: ProviderId,
    clock: Arc<dyn Clock>,
    /// `owner/repo` to its bare repo.
    origins: HashMap<String, PathBuf>,
    state: Mutex<GhState>,
}

impl DemoGithub {
    /// Seeded with the sample board's PRs (#42 mine, #57 sam's) and a review request (#61).
    /// New PRs are numbered after `highest`, the last one a run before this gave out.
    pub fn new(clock: Arc<dyn Clock>, origins: HashMap<String, PathBuf>, highest: u64) -> Self {
        let now = clock.now();
        let mut st = GhState {
            next: highest.max(100),
            ..Default::default()
        };
        let sample = FakeState::sample();
        let mut snaps = sample.prs;
        let mut audit = snaps[1].clone();
        audit.pr = sample::pr(61);
        audit.title = "Audit log for door overrides".into();
        audit.head_branch = "sam/audit-log".into();
        audit.head_sha = "5e6f7a8".into();
        audit.open_threads = 0;
        audit.my_review = None;
        audit.url = "https://github.com/example/doors/pull/61".into();
        audit.updated_at = now - chrono::Duration::minutes(30);
        st.requests.push(audit.pr.clone());
        snaps.push(audit);
        for s in snaps {
            let d = seeded_detail(s, now);
            st.prs.insert(
                d.snapshot.pr.clone(),
                Hosted {
                    detail: d,
                    seen: None,
                    read: false,
                },
            );
        }
        Self {
            id: sample::github(),
            clock,
            origins,
            state: Mutex::new(st),
        }
    }

    async fn facts(&self, pr: &PrRef, head: &str, base: &str) -> GitFacts {
        let Some(origin) = self.origins.get(&pr.repo) else {
            return GitFacts::default();
        };
        let head_ref = format!("refs/heads/{head}");
        let base_ref = format!("refs/heads/{base}");
        let Ok(sha) = git(origin, &["rev-parse", "--verify", "--quiet", &head_ref]).await else {
            return GitFacts::default();
        };
        let mergeable = if git(origin, &["merge-tree", "--write-tree", &base_ref, &sha])
            .await
            .is_err()
        {
            Mergeable::Conflict
        } else if git(origin, &["merge-base", "--is-ancestor", &base_ref, &sha])
            .await
            .is_err()
        {
            Mergeable::Behind
        } else {
            Mergeable::Mergeable
        };
        GitFacts {
            head_sha: Some(sha),
            mergeable: Some(mergeable),
        }
    }

    /// One poll's worth of time on one PR, then the events since the last poll.
    async fn advance(&self, pr: &PrRef) -> Vec<IntegrationEvent> {
        let Some((head, base)) = lock(&self.state).prs.get(pr).map(|h| {
            let s = &h.detail.snapshot;
            (s.head_branch.clone(), s.base_branch.clone())
        }) else {
            return Vec::new();
        };
        let facts = self.facts(pr, &head, &base).await;
        let now = self.clock.now();
        let mut st = lock(&self.state);
        let Some(h) = st.prs.get_mut(pr) else {
            return Vec::new();
        };
        // The first poll only takes note, like a real host's first look.
        if h.seen.is_some() && h.detail.snapshot.state == PrState::Open {
            step(&mut h.detail, facts, now);
        }
        let next = h.detail.snapshot.clone();
        let failed: Vec<String> = h
            .detail
            .checks
            .iter()
            .filter(|c| c.state == CheckRollup::Failure)
            .map(|c| c.name.clone())
            .collect();
        let evs = diff_pr(h.seen.as_ref(), &next, &failed, &default_test_pattern());
        h.seen = Some(next);
        evs
    }

    fn get(&self, pr: &PrRef) -> Result<PrDetail, ProviderError> {
        lock(&self.state)
            .prs
            .get(pr)
            .map(|h| h.detail.clone())
            .ok_or_else(|| ProviderError::NotFound(pr.to_string()))
    }

    /// Merges the PR's branch into its base in the bare origin, as GitHub's merge button does.
    async fn merge_in_origin(&self, d: &PrDetail) -> Result<(), ProviderError> {
        let s = &d.snapshot;
        let Some(origin) = self.origins.get(&s.pr.repo) else {
            return Ok(());
        };
        let fail = |e: String| ProviderError::Other(format!("the merge failed: {e}"));
        let base = format!("refs/heads/{}", s.base_branch);
        let head = format!("refs/heads/{}", s.head_branch);
        let tree = git(origin, &["merge-tree", "--write-tree", &base, &head])
            .await
            .map_err(|_| fail("the branch conflicts with its base".into()))?;
        let tree = tree.lines().next().unwrap_or_default().to_owned();
        let msg = format!("Merge pull request #{} from {}", s.pr.number, s.head_branch);
        let commit = git(
            origin,
            &["commit-tree", &tree, "-p", &base, "-p", &head, "-m", &msg],
        )
        .await
        .map_err(fail)?;
        git(origin, &["update-ref", &base, &commit])
            .await
            .map_err(fail)?;
        Ok(())
    }
}

/// Moves a PR on by one poll: a new head reruns the checks, pending checks pass, and sam
/// approves my ready, green PR.
fn step(d: &mut PrDetail, facts: GitFacts, now: Timestamp) {
    let s = &mut d.snapshot;
    let before = s.clone();
    if let Some(m) = facts.mergeable {
        s.mergeable = m;
    }
    let pushed = facts.head_sha.as_ref().is_some_and(|h| h != &s.head_sha);
    if let Some(h) = facts.head_sha.filter(|_| pushed) {
        s.head_sha = h;
        s.checks = CheckRollup::Pending;
    } else if s.checks == CheckRollup::Pending {
        s.checks = CheckRollup::Success;
    } else if d.author == DEMO_LOGIN
        && !s.draft
        && s.checks == CheckRollup::Success
        && s.mergeable == Mergeable::Mergeable
        && s.review != ReviewDecision::Approved
    {
        s.review = ReviewDecision::Approved;
        s.approvers = vec![REVIEWER.into()];
        d.comments.push(comment(
            REVIEWER,
            "Looks good to me. Approving.",
            now,
            &s.url,
            d.comments.len(),
        ));
    }
    for c in &mut d.checks {
        c.state = s.checks;
    }
    if *s != before {
        s.updated_at = now;
    }
}

fn comment(author: &str, body: &str, at: Timestamp, url: &str, n: usize) -> Comment {
    Comment {
        id: format!("IC_demo_{n}"),
        author: author.into(),
        is_bot: false,
        body_md: body.into(),
        created_at: at,
        url: Some(format!("{url}#issuecomment-demo-{n}")),
    }
}

fn thread(
    id: &str,
    author: &str,
    path: &str,
    line: u32,
    body: &str,
    at: Timestamp,
) -> ReviewThreadView {
    ReviewThreadView {
        id: id.into(),
        path: Some(path.into()),
        line: Some(line),
        resolved: false,
        comments: vec![Comment {
            id: format!("{id}_c1"),
            author: author.into(),
            is_bot: false,
            body_md: body.into(),
            created_at: at,
            url: None,
        }],
    }
}

/// The detail a sample snapshot stands for: who wrote it, its threads and checks.
fn seeded_detail(s: PrSnapshot, now: Timestamp) -> PrDetail {
    let at = now - chrono::Duration::hours(1);
    let (author, body, threads) = match s.pr.number {
        42 => (
            DEMO_LOGIN,
            "Let operators edit door schedules from the web client.\n\nAB#1234",
            vec![thread(
                "PRRT_1",
                "sam",
                "src/editor.rs",
                3,
                "Should GET /schedules/{id} return 404 or an empty list when a door has no slots?",
                at,
            )],
        ),
        57 => (
            "sam",
            "Retries failed controller syncs with exponential backoff.",
            vec![
                thread(
                    "PRRT_9",
                    DEMO_LOGIN,
                    "src/retry.rs",
                    5,
                    "Cap the backoff at 30 seconds",
                    at,
                ),
                thread(
                    "PRRT_10",
                    "lee",
                    "src/retry.rs",
                    4,
                    "Name the attempt limit?",
                    at,
                ),
                thread(
                    "PRRT_11",
                    "lee",
                    "src/retry.rs",
                    1,
                    "Jitter would help here.",
                    at,
                ),
            ],
        ),
        _ => (
            "sam",
            "Keeps a record of every manual door override for the audit trail.",
            vec![],
        ),
    };
    let checks = CHECKS
        .iter()
        .map(|n| CheckRun {
            name: (*n).into(),
            state: s.checks,
            url: None,
            summary: None,
        })
        .collect();
    PrDetail {
        checks_cut: false,
        author: author.into(),
        body_md: body.into(),
        checks,
        threads,
        comments: vec![],
        labels: vec![],
        from_cache: false,
        fetched_at: Some(now),
        size: None,
        team_reviewers: None,
        snapshot: s,
    }
}

fn open_threads(d: &PrDetail) -> u32 {
    d.threads.iter().filter(|t| !t.resolved).count() as u32
}

#[async_trait]
impl Provider for DemoGithub {
    fn id(&self) -> ProviderId {
        self.id.clone()
    }

    async fn identity(&self) -> Result<Identity, ProviderError> {
        Ok(Identity {
            provider: self.id.clone(),
            login: DEMO_LOGIN.into(),
            display_name: Some("Octo Me".into()),
        })
    }

    async fn poll(&self, tracked: &Tracked) -> Result<Vec<IntegrationEvent>, ProviderError> {
        let known: HashSet<&PrRef> = tracked.hot_prs.iter().chain(&tracked.cold_prs).collect();
        let mut evs = Vec::new();
        let requests = std::mem::take(&mut lock(&self.state).requests);
        for pr in requests.into_iter().filter(|p| !known.contains(p)) {
            let at = self.get(&pr)?.snapshot.updated_at;
            evs.push(IntegrationEvent::new(
                EntityRef::Pr(pr),
                EventKind::ReviewRequested,
                at,
            ));
        }
        for pr in known {
            evs.extend(self.advance(pr).await);
        }
        Ok(evs)
    }

    async fn refresh_pr(&self, pr: &PrRef) -> Result<Vec<IntegrationEvent>, ProviderError> {
        self.get(pr)?;
        Ok(self.advance(pr).await)
    }

    async fn pr_glances(
        &self,
        prs: &[PrRef],
    ) -> Result<Vec<pabrica_core::ghplus::PrGlance>, ProviderError> {
        let seen = prs.iter().filter_map(|p| self.get(p).ok());
        Ok(seen
            .map(|d| pabrica_core::ghplus::PrGlance {
                mine: d.author == DEMO_LOGIN,
                asked: Default::default(),
                bot: false,
                replied: false,
                pushed: false,
                snapshot: d.snapshot,
            })
            .collect())
    }

    async fn pr_detail(&self, pr: &PrRef, fresh: bool) -> Result<PrDetail, ProviderError> {
        let mut st = lock(&self.state);
        let h = (st.prs.get_mut(pr)).ok_or_else(|| ProviderError::NotFound(pr.to_string()))?;
        let from_cache = std::mem::replace(&mut h.read, true) && !fresh;
        if !from_cache {
            h.detail.fetched_at = Some(self.clock.now());
        }
        let mut d = h.detail.clone();
        d.from_cache = from_cache;
        Ok(d)
    }

    async fn work_item_detail(
        &self,
        wi: &WorkItemRef,
        _fresh: bool,
    ) -> Result<WorkItemDetail, ProviderError> {
        Err(ProviderError::NotFound(wi.to_string()))
    }

    async fn search(&self, query: &str) -> Result<Vec<RemoteHit>, ProviderError> {
        let q = query.trim().to_lowercase();
        let st = lock(&self.state);
        let mut hits: Vec<RemoteHit> = st
            .prs
            .values()
            .map(|h| &h.detail.snapshot)
            .filter(|s| {
                s.title.to_lowercase().contains(&q)
                    || q.trim_start_matches('#') == s.pr.number.to_string()
            })
            .map(|s| RemoteHit {
                provider: self.id.clone(),
                target: EntityRef::Pr(s.pr.clone()),
                title: s.title.clone(),
                subtitle: Some(format!("{}#{}", s.pr.repo, s.pr.number)),
                state: Some(s.remote_state()),
                url: s.url.clone(),
            })
            .collect();
        hits.sort_by(|a, b| a.url.cmp(&b.url));
        Ok(hits)
    }

    async fn act(&self, action: ProviderAction) -> Result<ActOutcome, ProviderError> {
        let now = self.clock.now();
        if let ProviderAction::Merge { pr, sha, .. } = &action {
            let d = self.get(pr)?;
            if d.snapshot.state != PrState::Open {
                return Err(ProviderError::Other("the PR is not open".into()));
            }
            if sha.as_ref().is_some_and(|s| s != &d.snapshot.head_sha) {
                return Err(ProviderError::Other(
                    "the head moved since you approved".into(),
                ));
            }
            self.merge_in_origin(&d).await?;
        }
        let mut st = lock(&self.state);
        let h = st
            .prs
            .get_mut(action.pr())
            .ok_or_else(|| ProviderError::NotFound(action.pr().to_string()))?;
        let d = &mut h.detail;
        match action {
            ProviderAction::MarkReady(_) => d.snapshot.draft = false,
            ProviderAction::Merge { .. } => d.snapshot.state = PrState::Merged,
            ProviderAction::ResolveThread {
                thread_id, body, ..
            } => {
                let t = d
                    .threads
                    .iter_mut()
                    .find(|t| t.id == thread_id)
                    .ok_or_else(|| ProviderError::NotFound(thread_id.clone()))?;
                if !body.trim().is_empty() {
                    let n = t.comments.len() + 1;
                    t.comments.push(Comment {
                        id: format!("{thread_id}_c{n}"),
                        ..comment(DEMO_LOGIN, &body, now, "", n)
                    });
                }
                t.resolved = true;
            }
            ProviderAction::Reply {
                thread_id, body, ..
            } => match thread_id {
                Some(id) => {
                    let t = d
                        .threads
                        .iter_mut()
                        .find(|t| t.id == id)
                        .ok_or_else(|| ProviderError::NotFound(id.clone()))?;
                    let n = t.comments.len() + 1;
                    t.comments.push(Comment {
                        id: format!("{id}_c{n}"),
                        ..comment(DEMO_LOGIN, &body, now, "", n)
                    });
                }
                None => {
                    let c = comment(DEMO_LOGIN, &body, now, &d.snapshot.url, d.comments.len());
                    d.comments.push(c);
                }
            },
            ProviderAction::Comment {
                path, line, body, ..
            } => {
                let at = line.map_or(path.clone(), |l| format!("{path}:{l}"));
                let body = format!("On {at}\n\n{body}");
                let c = comment(DEMO_LOGIN, &body, now, &d.snapshot.url, d.comments.len());
                d.comments.push(c);
            }
            ProviderAction::UpdateDescription { body, .. } => d.body_md = body,
        }
        d.snapshot.open_threads = open_threads(d);
        d.snapshot.updated_at = now;
        Ok(ActOutcome::Done)
    }

    fn rate(&self) -> RateState {
        RateState::default()
    }

    async fn pr_diff(&self, pr: &PrRef) -> Result<String, ProviderError> {
        let s = self.get(pr)?.snapshot;
        let origin = self
            .origins
            .get(&pr.repo)
            .ok_or(ProviderError::Unsupported)?;
        let range = format!("refs/heads/{}...{}", s.base_branch, s.head_sha);
        git(origin, &["diff", "--no-color", &range])
            .await
            .map_err(ProviderError::Other)
    }

    async fn create_pr(&self, new: &NewPr) -> Result<PrRef, ProviderError> {
        if let Some(open) = lock(&self.state).prs.values().find(|h| {
            let s = &h.detail.snapshot;
            s.pr.repo == new.repo && s.head_branch == new.head && s.state == PrState::Open
        }) {
            return Ok(open.detail.snapshot.pr.clone());
        }
        let now = self.clock.now();
        let pr = {
            let mut st = lock(&self.state);
            st.next += 1;
            PrRef {
                provider: self.id.clone(),
                repo: new.repo.clone(),
                number: st.next,
            }
        };
        let facts = self.facts(&pr, &new.head, &new.base).await;
        let s = PrSnapshot {
            host: Default::default(),
            pr: pr.clone(),
            title: new.title.clone(),
            state: PrState::Open,
            draft: new.draft,
            mergeable: facts.mergeable.unwrap_or(Mergeable::Mergeable),
            review: ReviewDecision::ReviewRequired,
            checks: CheckRollup::Pending,
            head_sha: facts
                .head_sha
                .unwrap_or_else(|| format!("demo{}", pr.number)),
            head_branch: new.head.clone(),
            base_branch: new.base.clone(),
            open_threads: 0,
            updated_at: now,
            url: format!("https://github.com/{}/pull/{}", new.repo, pr.number),
            my_review: None,
            in_merge_queue: false,
            approvers: Vec::new(),
        };
        let mut d = seeded_detail(s, now);
        d.author = DEMO_LOGIN.into();
        d.body_md = new.body.clone();
        d.threads.clear();
        lock(&self.state).prs.insert(
            pr.clone(),
            Hosted {
                detail: d,
                seen: None,
                read: false,
            },
        );
        Ok(pr)
    }
}

/// Runs git in `dir` off the engine thread; the error is git's own message.
async fn git(dir: &std::path::Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = tokio::process::Command::new("git");
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let out = cmd
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "Octo Me")
        .env("GIT_AUTHOR_EMAIL", "octo-me@example.com")
        .env("GIT_COMMITTER_NAME", "GitHub (demo)")
        .env("GIT_COMMITTER_EMAIL", "noreply@example.com")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

struct Item {
    detail: WorkItemDetail,
    seen_rev: Option<u32>,
    read: bool,
    changed: Vec<String>,
}

/// Azure DevOps for the demo: the sample work items, plus any id asked for as a new Bug.
/// Fill in TFS writes land here and raise the item's `rev`.
pub struct DemoAdo {
    id: ProviderId,
    clock: Arc<dyn Clock>,
    items: Mutex<BTreeMap<u64, Item>>,
}

impl DemoAdo {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        let now = clock.now();
        let items = FakeState::sample()
            .work_items
            .into_iter()
            .map(|s| {
                let id = s.wi.id;
                let item = Item {
                    detail: sample::work_item_detail(s, now),
                    seen_rev: None,
                    read: false,
                    changed: Vec::new(),
                };
                (id, item)
            })
            .collect();
        Self {
            id: sample::ado(),
            clock,
            items: Mutex::new(items),
        }
    }

    /// The item, made up as an active Bug the first time an unknown id is asked for.
    fn with_item<T>(&self, wi: &WorkItemRef, f: impl FnOnce(&mut Item) -> T) -> T {
        let now = self.clock.now();
        let mut items = lock(&self.items);
        let item = items.entry(wi.id).or_insert_with(|| {
            let snap = WorkItemSnapshot {
                wi: wi.clone(),
                rev: 1,
                title: format!("Bug {}: door stays locked after a schedule change", wi.id),
                kind: "Bug".into(),
                state: "Active".into(),
                assigned_to: Some("Me".into()),
                iteration: Some("Doors\\Sprint 42".into()),
                url: format!(
                    "https://tfs.example.com/tfs/DefaultCollection/{}/_workitems/edit/{}",
                    wi.project, wi.id
                ),
                updated_at: now,
                parent: None,
            };
            let mut detail = sample::work_item_detail(snap, now);
            detail.comments.clear();
            Item {
                detail,
                seen_rev: None,
                read: false,
                changed: Vec::new(),
            }
        });
        f(item)
    }
}

/// Puts one field of a Fill in TFS draft where the work item page shows it.
fn apply_field(d: &mut WorkItemDetail, field: &str, value: &str) {
    let text = plain(value);
    match field {
        "System.Title" => d.snapshot.title = value.to_owned(),
        "System.State" => d.snapshot.state = value.to_owned(),
        "System.Description" => d.description_md = text,
        "Microsoft.VSTS.TCM.ReproSteps" => d.repro_md = text,
        "Microsoft.VSTS.TCM.SystemInfo" => d.system_info_md = text,
        "Microsoft.VSTS.Common.AcceptanceCriteria" => d.acceptance_md = text,
        other => {
            let label = other.rsplit('.').next().unwrap_or(other).to_owned();
            match d.details.iter_mut().find(|f| f.label == label) {
                Some(f) => f.value = text,
                None => d.details.push(WorkItemField { label, value: text }),
            }
        }
    }
}

/// Field HTML as the plain text the work item page shows: list items and breaks kept, tags dropped.
fn plain(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i]);
        let Some(j) = rest[i..].find('>') else {
            rest = &rest[i..];
            break;
        };
        let tag = rest[i + 1..i + j].trim().to_lowercase();
        match tag.split_whitespace().next().unwrap_or_default() {
            "li" => out.push_str("- "),
            "br" | "br/" | "/p" | "/li" | "/div" => out.push('\n'),
            _ => {}
        }
        rest = &rest[i + j + 1..];
    }
    out.push_str(rest);
    out.trim().to_owned()
}

#[async_trait]
impl Provider for DemoAdo {
    fn id(&self) -> ProviderId {
        self.id.clone()
    }

    async fn identity(&self) -> Result<Identity, ProviderError> {
        Ok(Identity {
            provider: self.id.clone(),
            login: "Me".into(),
            display_name: Some("Me".into()),
        })
    }

    async fn poll(&self, tracked: &Tracked) -> Result<Vec<IntegrationEvent>, ProviderError> {
        let mut evs = Vec::new();
        for wi in &tracked.work_items {
            self.with_item(wi, |item| {
                let s = &item.detail.snapshot;
                if item.seen_rev.is_some_and(|r| r != s.rev) {
                    let kind = EventKind::WorkItemChanged {
                        rev: s.rev,
                        fields: std::mem::take(&mut item.changed),
                    };
                    evs.push(IntegrationEvent::new(
                        EntityRef::WorkItem(wi.clone()),
                        kind,
                        s.updated_at,
                    ));
                }
                item.seen_rev = Some(s.rev);
            });
        }
        Ok(evs)
    }

    async fn pr_detail(&self, _pr: &PrRef, _fresh: bool) -> Result<PrDetail, ProviderError> {
        Err(ProviderError::Unsupported)
    }

    async fn work_item_detail(
        &self,
        wi: &WorkItemRef,
        fresh: bool,
    ) -> Result<WorkItemDetail, ProviderError> {
        let now = self.clock.now();
        Ok(self.with_item(wi, |item| {
            let from_cache = std::mem::replace(&mut item.read, true) && !fresh;
            if !from_cache {
                item.detail.fetched_at = Some(now);
            }
            let mut d = item.detail.clone();
            d.from_cache = from_cache;
            d
        }))
    }

    async fn search(&self, query: &str) -> Result<Vec<RemoteHit>, ProviderError> {
        let q = query.trim().trim_start_matches("AB#").to_lowercase();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        Ok(lock(&self.items)
            .values()
            .map(|i| &i.detail.snapshot)
            .filter(|s| s.wi.id.to_string() == q || s.title.to_lowercase().contains(&q))
            .map(|s| RemoteHit {
                provider: self.id.clone(),
                target: EntityRef::WorkItem(s.wi.clone()),
                title: s.title.clone(),
                subtitle: Some(format!("{} {}", s.kind, s.wi.id)),
                state: Some(RemoteState::Open),
                url: s.url.clone(),
            })
            .collect())
    }

    async fn act(&self, _action: ProviderAction) -> Result<ActOutcome, ProviderError> {
        Err(ProviderError::Unsupported)
    }

    fn rate(&self) -> RateState {
        RateState::default()
    }

    async fn work_item_fields(&self, wi: &WorkItemRef) -> Result<WorkItemFields, ProviderError> {
        Ok(self.with_item(wi, |item| {
            let d = &item.detail;
            let pairs = [
                ("System.Title", &d.snapshot.title),
                ("System.State", &d.snapshot.state),
                ("System.Description", &d.description_md),
                ("Microsoft.VSTS.TCM.ReproSteps", &d.repro_md),
            ];
            WorkItemFields {
                rev: d.snapshot.rev,
                fields: pairs.map(|(k, v)| (k.to_owned(), v.clone())).into(),
            }
        }))
    }

    async fn change_work_item(
        &self,
        wi: &WorkItemRef,
        _rev: u32,
        draft: &WorkItemDraft,
    ) -> Result<(), ProviderError> {
        self.update_work_item(wi, draft).await
    }

    async fn update_work_item(
        &self,
        wi: &WorkItemRef,
        draft: &WorkItemDraft,
    ) -> Result<(), ProviderError> {
        let now = self.clock.now();
        self.with_item(wi, |item| {
            let d = &mut item.detail;
            for (field, value) in &draft.fields {
                apply_field(d, field, value);
                item.changed.push(field.clone());
            }
            if let Some(c) = draft.comment.as_ref().filter(|c| !c.trim().is_empty()) {
                let n = d.comments.len() + 1;
                d.comments.push(Comment {
                    id: format!("{}-demo-c{n}", wi.id),
                    author: "Me".into(),
                    is_bot: false,
                    body_md: plain(c),
                    created_at: now,
                    url: None,
                });
                item.changed.push("System.CommentCount".into());
            }
            d.snapshot.rev += 1;
            d.snapshot.updated_at = now;
        });
        Ok(())
    }

    async fn answer_in_comment(
        &self,
        wi: &WorkItemRef,
        comment_id: &str,
        html: &str,
    ) -> Result<(), ProviderError> {
        self.with_item(wi, |item| {
            let all = &mut item.detail.comments;
            if let Some(c) = all.iter_mut().find(|c| c.id == comment_id) {
                c.body_md = format!("{}\n\n**Answer:**\n\n{}", c.body_md, plain(html));
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FakeClock;

    fn clock() -> Arc<dyn Clock> {
        Arc::new(FakeClock::new(chrono::Utc::now()))
    }

    fn tracked(prs: &[PrRef]) -> Tracked {
        Tracked {
            hot_prs: prs.to_vec(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn a_raised_pr_goes_green_then_approved_then_merged() {
        let gh = DemoGithub::new(clock(), HashMap::new(), 0);
        let pr = gh
            .create_pr(&NewPr {
                repo: "example/doors".into(),
                head: "pabrica/x".into(),
                base: "main".into(),
                title: "X".into(),
                body: "AB#1".into(),
                draft: true,
            })
            .await
            .unwrap();
        assert_eq!(pr.number, 101);
        let t = tracked(std::slice::from_ref(&pr));
        let first = gh.poll(&t).await.unwrap();
        assert!(first.iter().any(|e| e.kind == EventKind::ReviewRequested));
        let green = gh.poll(&t).await.unwrap();
        assert!(
            green
                .iter()
                .any(|e| matches!(e.kind, EventKind::CiPassed { .. })),
            "{green:?}"
        );
        // A draft is never approved.
        assert!(gh.poll(&t).await.unwrap().is_empty());
        gh.act(ProviderAction::MarkReady(pr.clone())).await.unwrap();
        let kinds: Vec<EventKind> = gh
            .poll(&t)
            .await
            .unwrap()
            .into_iter()
            .map(|e| e.kind)
            .collect();
        assert!(kinds.contains(&EventKind::PrReady), "{kinds:?}");
        assert!(
            kinds
                .iter()
                .any(|k| matches!(k, EventKind::PrApproved { .. })),
            "{kinds:?}"
        );
        assert!(
            kinds
                .iter()
                .any(|k| matches!(k, EventKind::PrMergeReady { .. })),
            "{kinds:?}"
        );
        let sha = gh.pr_detail(&pr, true).await.unwrap().snapshot.head_sha;
        let merge = ProviderAction::Merge {
            pr: pr.clone(),
            method: MergeMethod::Merge,
            sha: Some(sha),
        };
        gh.act(merge).await.unwrap();
        let merged = gh.poll(&t).await.unwrap();
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].kind, EventKind::PrMerged);
    }

    #[tokio::test]
    async fn a_fill_in_tfs_write_shows_on_the_item_and_the_next_poll() {
        let ado = DemoAdo::new(clock());
        let wi = WorkItemRef {
            provider: sample::ado(),
            project: "Doors".into(),
            id: 9001,
        };
        let t = Tracked {
            work_items: vec![wi.clone()],
            ..Default::default()
        };
        assert!(ado.poll(&t).await.unwrap().is_empty());
        let draft = WorkItemDraft {
            fields: [(
                "Microsoft.VSTS.TCM.ReproSteps".to_owned(),
                "<ol><li>Save</li></ol>".to_owned(),
            )]
            .into(),
            comment: Some("Filled in by pabrica".into()),
        };
        ado.update_work_item(&wi, &draft).await.unwrap();
        let d = ado.work_item_detail(&wi, true).await.unwrap();
        assert!(d.repro_md.contains("Save"), "{}", d.repro_md);
        assert_eq!(d.comments.len(), 1);
        let evs = ado.poll(&t).await.unwrap();
        assert!(
            matches!(&evs[..], [e] if matches!(&e.kind, EventKind::WorkItemChanged { rev: 2, .. })),
            "{evs:?}"
        );
    }
}
