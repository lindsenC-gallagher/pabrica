//! REST v4 response shapes and their mapping onto the shared `PrSnapshot`.

use pabrica_core::{
    CheckRollup, CheckRun, Comment, HostMerge, Mergeable, PrRef, PrSnapshot, PrState, ProviderId,
    ReviewDecision, ReviewThreadView, Timestamp,
};
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
pub struct User {
    pub username: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub bot: bool,
}

impl User {
    /// Newer servers send `bot`; project and group access tokens are `*_bot_*` users.
    pub fn is_bot(&self) -> bool {
        let u = self.username.to_ascii_lowercase();
        self.bot || u.contains("_bot_") || u.ends_with("-bot") || u.ends_with("_bot")
    }
}

#[derive(Debug, Deserialize)]
pub struct Mr {
    pub iid: u64,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    pub state: String,
    #[serde(default)]
    pub draft: bool,
    /// Old servers only send this.
    #[serde(default)]
    pub work_in_progress: bool,
    #[serde(default)]
    pub sha: Option<String>,
    pub source_branch: String,
    pub target_branch: String,
    pub web_url: String,
    pub updated_at: Timestamp,
    #[serde(default)]
    pub detailed_merge_status: Option<String>,
    #[serde(default)]
    pub merge_status: Option<String>,
    #[serde(default)]
    pub has_conflicts: bool,
    #[serde(default)]
    pub head_pipeline: Option<Pipeline>,
    #[serde(default)]
    pub author: Option<User>,
    #[serde(default)]
    pub reviewers: Vec<User>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub references: Option<References>,
}

#[derive(Debug, Deserialize)]
pub struct References {
    /// `group/sub/project!42`.
    pub full: String,
}

#[derive(Debug, Deserialize)]
pub struct Pipeline {
    pub id: u64,
    #[serde(default)]
    pub project_id: Option<u64>,
    pub status: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct Approvals {
    #[serde(default)]
    pub approved: bool,
    /// Who approved; my name here is my approval.
    #[serde(default)]
    pub approved_by: Vec<Approver>,
}

#[derive(Debug, Deserialize)]
pub struct Approver {
    pub user: User,
}

impl Approvals {
    /// `Approved` when I am among the approvers. GitLab removes approvals on a push when the
    /// project says so; that shows here as `None`.
    pub fn mine(&self, me: &pabrica_core::Identity) -> Option<pabrica_core::MyReview> {
        self.approved_by
            .iter()
            .any(|a| me.is(&a.user.username))
            .then_some(pabrica_core::MyReview {
                state: pabrica_core::MyReviewState::Approved,
                commit: None,
            })
    }
}

#[derive(Debug, Deserialize)]
pub struct Discussion {
    pub id: String,
    #[serde(default)]
    pub notes: Vec<Note>,
}

#[derive(Debug, Deserialize)]
pub struct Note {
    pub id: u64,
    pub body: String,
    pub author: User,
    pub created_at: Timestamp,
    #[serde(default)]
    pub system: bool,
    #[serde(default)]
    pub resolvable: bool,
    #[serde(default)]
    pub resolved: bool,
    #[serde(default)]
    pub position: Option<Position>,
}

#[derive(Debug, Deserialize)]
pub struct Position {
    #[serde(default)]
    pub new_path: Option<String>,
    #[serde(default)]
    pub new_line: Option<u32>,
    #[serde(default)]
    pub old_path: Option<String>,
    #[serde(default)]
    pub old_line: Option<u32>,
}

impl Discussion {
    /// A review thread: its notes can be resolved and it is not a system note.
    pub fn is_thread(&self) -> bool {
        self.notes
            .first()
            .is_some_and(|n| n.resolvable && !n.system)
    }

    pub fn is_open(&self) -> bool {
        self.is_thread() && self.notes.iter().any(|n| n.resolvable && !n.resolved)
    }

    pub fn view(&self, mr_url: &str) -> ReviewThreadView {
        let pos = self.notes.first().and_then(|n| n.position.as_ref());
        ReviewThreadView {
            id: self.id.clone(),
            path: pos.and_then(|p| p.new_path.clone().or_else(|| p.old_path.clone())),
            line: pos.and_then(|p| p.new_line.or(p.old_line)),
            resolved: !self.is_open(),
            comments: self
                .notes
                .iter()
                .filter(|n| !n.system)
                .map(|n| n.comment(mr_url))
                .collect(),
        }
    }
}

impl Note {
    pub fn url(&self, mr_url: &str) -> String {
        format!("{mr_url}#note_{}", self.id)
    }

    pub fn comment(&self, mr_url: &str) -> Comment {
        Comment {
            id: self.id.to_string(),
            author: self.author.username.clone(),
            is_bot: self.author.is_bot(),
            body_md: absolute_uploads(&self.body, mr_url),
            created_at: self.created_at,
            url: Some(self.url(mr_url)),
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct Job {
    pub name: String,
    pub status: String,
    #[serde(default)]
    pub allow_failure: bool,
    #[serde(default)]
    pub web_url: Option<String>,
    #[serde(default)]
    pub stage: Option<String>,
}

impl Job {
    /// A failure that blocks the pipeline; allowed failures do not count.
    pub fn is_blocking_failure(&self) -> bool {
        self.status == "failed" && !self.allow_failure
    }

    pub fn check(&self) -> CheckRun {
        CheckRun {
            name: self.name.clone(),
            state: pipeline_state(&self.status),
            url: self.web_url.clone(),
            summary: self.stage.clone(),
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct Todo {
    pub action_name: String,
    pub target_type: String,
    #[serde(default)]
    pub target: Option<TodoTarget>,
    pub target_url: String,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub author: Option<User>,
    #[serde(default)]
    pub project: Option<Project>,
    pub created_at: Timestamp,
}

#[derive(Debug, Deserialize)]
pub struct TodoTarget {
    #[serde(default)]
    pub iid: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub struct Project {
    pub path_with_namespace: String,
}

/// One of my contributions, from `GET /events?action=commented`.
#[derive(Debug, Deserialize)]
pub struct Event {
    #[serde(default)]
    pub project_id: Option<u64>,
    #[serde(default)]
    pub note: Option<EventNote>,
}

#[derive(Debug, Deserialize)]
pub struct EventNote {
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub noteable_type: Option<String>,
    #[serde(default)]
    pub noteable_iid: Option<u64>,
}

impl Event {
    /// `(project id, issue iid, body)` when this is a comment on an issue.
    pub fn issue(&self) -> Option<(u64, u64, &str)> {
        let n = self.note.as_ref()?;
        (n.noteable_type.as_deref() == Some("Issue")).then_some((
            self.project_id?,
            n.noteable_iid?,
            n.body.as_str(),
        ))
    }
}

#[derive(Debug, Deserialize)]
pub struct Issue {
    pub web_url: String,
}

#[derive(Debug, Deserialize)]
pub struct GqlResponse {
    #[serde(default)]
    pub data: Option<serde_json::Value>,
    #[serde(default)]
    pub errors: Vec<GqlError>,
}

#[derive(Debug, Deserialize)]
pub struct GqlError {
    pub message: String,
}

/// A pipeline or job status as a rollup. Canceled and skipped pipelines say nothing.
pub fn pipeline_state(status: &str) -> CheckRollup {
    match status {
        "success" => CheckRollup::Success,
        "failed" => CheckRollup::Failure,
        "created"
        | "waiting_for_resource"
        | "preparing"
        | "pending"
        | "running"
        | "manual"
        | "scheduled"
        | "waiting_for_callback" => CheckRollup::Pending,
        _ => CheckRollup::None,
    }
}

impl Mr {
    pub fn head_sha(&self) -> String {
        self.sha.clone().unwrap_or_default()
    }

    pub fn checks(&self) -> CheckRollup {
        self.head_pipeline
            .as_ref()
            .map_or(CheckRollup::None, |p| pipeline_state(&p.status))
    }

    /// `None` while GitLab is still working the status out.
    fn mergeable(&self) -> Option<Mergeable> {
        let detailed = self.detailed_merge_status.as_deref();
        if detailed == Some("conflict") || self.has_conflicts {
            return Some(Mergeable::Conflict);
        }
        match detailed {
            Some("need_rebase") => Some(Mergeable::Behind),
            Some("mergeable") => Some(Mergeable::Mergeable),
            Some("checking" | "unchecked" | "preparing" | "approvals_syncing") => None,
            Some(_) => Some(Mergeable::Unknown),
            // Servers before 15.6 only have `merge_status`.
            None => match self.merge_status.as_deref() {
                Some("can_be_merged") => Some(Mergeable::Mergeable),
                Some("cannot_be_merged") => Some(Mergeable::Conflict),
                _ => None,
            },
        }
    }

    /// What GitLab says about merging, apart from conflicts and a rebase.
    fn host(&self) -> HostMerge {
        let Some(mergeable) = self.mergeable() else {
            return HostMerge::Checking;
        };
        let why = match self.detailed_merge_status.as_deref() {
            _ if mergeable == Mergeable::Mergeable => return HostMerge::Allows,
            _ if mergeable != Mergeable::Unknown => return HostMerge::Silent,
            Some("ci_must_pass") => "its pipeline has to pass first",
            Some("ci_still_running") => "its pipeline is still running",
            Some("commits_status") => "its branch is gone or has no commits",
            Some("discussions_not_resolved") => "some threads are not resolved",
            Some("draft_status") => "it is a draft",
            Some("jira_association_missing") => "its title or description has to name a Jira issue",
            Some("locked_lfs_files") => "it changes LFS files that someone else has locked",
            Some("locked_paths") => "it changes files that someone else has locked",
            Some("merge_request_blocked") => "another merge request has to be merged first",
            Some("merge_time") => "it can be merged only after a set time",
            Some("not_approved") => "it still needs an approval",
            Some("not_open") => "it is not open",
            Some("requested_changes") => "changes were requested",
            Some("security_policy_pipeline_check") => {
                "every pipeline of its last commit has to pass first"
            }
            Some("security_policy_violations") => "it breaks a security policy",
            Some("status_checks_must_pass") => "its status checks have not all passed",
            Some("title_regex") => "its title does not follow the rule of the project",
            other => return HostMerge::Refuses(other.unwrap_or_default().replace('_', " ")),
        };
        HostMerge::Refuses(why.into())
    }

    fn review(&self, approvals: &Approvals) -> ReviewDecision {
        // `approved` is true with zero rules and zero approvals, so someone must have approved.
        if approvals.approved && !approvals.approved_by.is_empty() {
            ReviewDecision::Approved
        } else if self.detailed_merge_status.as_deref() == Some("requested_changes") {
            ReviewDecision::ChangesRequested
        } else if !self.reviewers.is_empty() {
            ReviewDecision::ReviewRequired
        } else {
            ReviewDecision::None
        }
    }

    /// The shared snapshot shape. `prev` holds the merge status while GitLab rechecks it.
    pub fn snapshot(
        &self,
        pr: &PrRef,
        approvals: &Approvals,
        open_threads: u32,
        prev: Option<&PrSnapshot>,
    ) -> PrSnapshot {
        let head_sha = self.head_sha();
        let mergeable = self.mergeable().unwrap_or_else(|| {
            prev.filter(|p| p.head_sha == head_sha)
                .map_or(Mergeable::Unknown, |p| p.mergeable)
        });
        PrSnapshot {
            host: self.host(),
            pr: pr.clone(),
            title: self.title.clone(),
            state: match self.state.as_str() {
                "merged" => PrState::Merged,
                "closed" => PrState::Closed,
                _ => PrState::Open,
            },
            draft: self.draft || self.work_in_progress,
            mergeable,
            review: self.review(approvals),
            checks: self.checks(),
            head_sha,
            head_branch: self.source_branch.clone(),
            base_branch: self.target_branch.clone(),
            open_threads,
            updated_at: self.updated_at,
            url: self.web_url.clone(),
            approvers: Vec::new(),
            in_merge_queue: false,
            my_review: None,
        }
    }

    /// The project path, from `references.full` or else the web URL.
    pub fn project_path(&self) -> Option<String> {
        if let Some(r) = &self.references
            && let Some((path, _)) = r.full.rsplit_once('!')
            && !path.is_empty()
        {
            return Some(path.to_owned());
        }
        let (head, _) = self.web_url.split_once("/-/merge_requests/")?;
        let rest = head.split_once("://")?.1;
        Some(rest.split_once('/')?.1.to_owned())
    }

    pub fn pr(&self, provider: &ProviderId) -> Option<PrRef> {
        Some(PrRef {
            provider: provider.clone(),
            repo: self.project_path()?,
            number: self.iid,
        })
    }
}

/// `group/sub/project` as one path segment: `group%2Fsub%2Fproject`.
pub fn encode_path(path: &str) -> String {
    url::form_urlencoded::byte_serialize(path.as_bytes()).collect()
}

/// `https://host[/sub]/group/sub/project/-/merge_requests/42[#...]` as a `PrRef`. `base_url`
/// is the instance root, so a self-hosted sub-path is not taken for a group.
pub fn pr_from_url(provider: &ProviderId, base_url: &str, url: &str) -> Option<PrRef> {
    let base = base_url.trim_end_matches('/');
    let tail = url.strip_prefix(base)?.strip_prefix('/')?;
    let (path, rest) = tail.split_once("/-/merge_requests/")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if path.is_empty() {
        return None;
    }
    Some(PrRef {
        provider: provider.clone(),
        repo: path.to_owned(),
        number: digits.parse().ok()?,
    })
}

/// GitLab writes uploads as `/uploads/<secret>/<file>`, relative to the project.
pub fn absolute_uploads(md: &str, mr_url: &str) -> String {
    match mr_url.split_once("/-/merge_requests/") {
        Some((project, _)) => md.replace("](/uploads/", &format!("]({project}/uploads/")),
        None => md.to_owned(),
    }
}

/// A project upload's web URL as its API URL, which takes the token:
/// `{base}/group/p/uploads/s/f.png` is `{base}/api/v4/projects/group%2Fp/uploads/s/f.png`.
pub fn upload_api_url(base_url: &str, url: &str) -> Option<String> {
    let base = base_url.trim_end_matches('/');
    let tail = url.strip_prefix(base)?.strip_prefix('/')?;
    let (project, file) = tail.split_once("/uploads/")?;
    let id = match project.strip_prefix("-/project/") {
        Some(id) => id.to_owned(),
        None => encode_path(project.trim_end_matches("/-")),
    };
    (!id.is_empty() && file.split('/').count() == 2)
        .then(|| format!("{base}/api/v4/projects/{id}/uploads/{file}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uploads_become_absolute_then_api_urls() {
        let mr = "https://gitlab.example.com/doors/web/-/merge_requests/7";
        assert_eq!(
            absolute_uploads("see ![a](/uploads/ab12/a.png)", mr),
            "see ![a](https://gitlab.example.com/doors/web/uploads/ab12/a.png)"
        );
        let base = "https://gitlab.example.com";
        assert_eq!(
            upload_api_url(
                base,
                "https://gitlab.example.com/doors/web/uploads/ab12/a.png"
            )
            .as_deref(),
            Some("https://gitlab.example.com/api/v4/projects/doors%2Fweb/uploads/ab12/a.png")
        );
        assert_eq!(
            upload_api_url(
                base,
                "https://gitlab.example.com/-/project/42/uploads/ab12/a.png"
            )
            .as_deref(),
            Some("https://gitlab.example.com/api/v4/projects/42/uploads/ab12/a.png")
        );
        assert_eq!(
            upload_api_url(base, "https://gitlab.example.com/doors/web/a.png"),
            None
        );
        assert_eq!(
            upload_api_url(base, "https://other.example.com/x/uploads/s/a.png"),
            None
        );
    }

    #[test]
    fn nested_group_paths_parse_and_encode() {
        let id: ProviderId = "gitlab:gitlab.com".into();
        let pr = pr_from_url(
            &id,
            "https://gitlab.com",
            "https://gitlab.com/acme/platform/web/-/merge_requests/42#note_9",
        )
        .unwrap();
        assert_eq!((pr.repo.as_str(), pr.number), ("acme/platform/web", 42));
        assert_eq!(encode_path(&pr.repo), "acme%2Fplatform%2Fweb");
        assert_eq!(encode_path("a.b/c-d_e"), "a.b%2Fc-d_e");

        let sub = pr_from_url(
            &id,
            "https://git.example.org/gitlab/",
            "https://git.example.org/gitlab/team/app/-/merge_requests/7/diffs",
        )
        .unwrap();
        assert_eq!((sub.repo.as_str(), sub.number), ("team/app", 7));
        assert!(
            pr_from_url(
                &id,
                "https://gitlab.com",
                "https://gitlab.com/a/b/-/issues/3"
            )
            .is_none()
        );
        assert!(
            pr_from_url(
                &id,
                "https://other.com",
                "https://gitlab.com/a/-/merge_requests/1"
            )
            .is_none()
        );
    }

    #[test]
    fn bots_are_recognised() {
        let u = |name: &str, bot| User {
            username: name.into(),
            name: None,
            bot,
        };
        assert!(u("project_12_bot_3f2a", false).is_bot());
        assert!(u("review-bot", false).is_bot());
        assert!(u("duo", true).is_bot());
        assert!(!u("sam", false).is_bot());
        assert!(!u("abbott", false).is_bot());
    }
}
