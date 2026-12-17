//! REST response shapes: user, notifications, search, pulls, comments.

use pabrica_core::{PrRef, ProviderId, Timestamp};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub struct User {
    pub login: String,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Notification {
    pub reason: String,
    pub updated_at: Timestamp,
    pub subject: Subject,
    pub repository: Repository,
}

#[derive(Debug, Deserialize)]
pub struct Subject {
    pub title: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub latest_comment_url: Option<String>,
    #[serde(rename = "type")]
    pub kind: String,
}

#[derive(Debug, Deserialize)]
pub struct Repository {
    pub full_name: String,
    pub html_url: String,
}

/// An issue comment, review comment or the PR itself: all carry these three.
#[derive(Debug, Deserialize)]
pub struct Authored {
    #[serde(default)]
    pub user: Option<User>,
    #[serde(default)]
    pub body: Option<String>,
    pub html_url: String,
}

/// One comment from `GET /repos/{o}/{r}/issues/{n}/comments`.
#[derive(Debug, Deserialize)]
pub struct IssueComment {
    pub id: u64,
    #[serde(default)]
    pub user: Option<User>,
    #[serde(default)]
    pub body: Option<String>,
    pub html_url: String,
    pub created_at: Timestamp,
}

#[derive(Debug, Deserialize)]
pub struct SearchResult {
    #[serde(default)]
    pub items: Vec<SearchItem>,
}

#[derive(Debug, Deserialize)]
pub struct SearchItem {
    pub number: u64,
    pub title: String,
    pub html_url: String,
    pub repository_url: String,
    pub state: String,
    #[serde(default)]
    pub draft: Option<bool>,
    pub updated_at: Timestamp,
    #[serde(default)]
    pub pull_request: Option<PullLinks>,
}

#[derive(Debug, Deserialize)]
pub struct PullLinks {
    #[serde(default)]
    pub merged_at: Option<Timestamp>,
}

#[derive(Debug, Deserialize)]
pub struct Pull {
    pub node_id: String,
    #[serde(default)]
    pub draft: bool,
}

/// Just the number of a PR, from `POST /pulls` or a `?head=` list.
#[derive(Debug, Deserialize)]
pub struct PullNumber {
    pub number: u64,
}

/// `.../repos/owner/repo` and the rest of the path after it.
fn after_repos(url: &str) -> Option<(String, Vec<&str>)> {
    let (_, tail) = url.split_once("/repos/")?;
    let mut parts = tail.split('/');
    let owner = parts.next()?;
    let name = parts.next()?;
    Some((format!("{owner}/{name}"), parts.collect()))
}

/// `https://api.github.com/repos/o/r/pulls/42` (or `/issues/42`) as a PR.
pub fn pr_from_api_url(provider: &ProviderId, url: &str) -> Option<PrRef> {
    let (repo, rest) = after_repos(url)?;
    match rest.as_slice() {
        ["pulls" | "issues", n, ..] => Some(PrRef {
            provider: provider.clone(),
            repo,
            number: n.parse().ok()?,
        }),
        _ => None,
    }
}

/// `https://api.github.com/repos/o/r` as `o/r`.
pub fn repo_from_api_url(url: &str) -> Option<String> {
    after_repos(url).map(|(repo, _)| repo)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_urls_parse_on_github_and_enterprise() {
        let id: ProviderId = "github:github.com".into();
        let pr = pr_from_api_url(&id, "https://api.github.com/repos/o/r/pulls/42").unwrap();
        assert_eq!((pr.repo.as_str(), pr.number), ("o/r", 42));
        let ghe = pr_from_api_url(&id, "https://ghe.corp/api/v3/repos/team/app/pulls/7").unwrap();
        assert_eq!((ghe.repo.as_str(), ghe.number), ("team/app", 7));
        assert!(pr_from_api_url(&id, "https://api.github.com/repos/o/r").is_none());
        assert_eq!(
            repo_from_api_url("https://api.github.com/repos/o/r").as_deref(),
            Some("o/r")
        );
    }
}
