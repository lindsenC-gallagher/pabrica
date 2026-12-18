//! The Raise draft PR task's IO: push the row's branch, then open a draft PR on the host
//! that `origin` points at. Runs in the engine, so it spends no tokens.

use std::collections::HashMap;
use std::sync::Arc;

use pabrica_config::Config;
use pabrica_core::{ProviderId, Row};
use pabrica_integrations::{NewPr, Provider};

use crate::pipeline::Raised;
use crate::{PushOutcome, Workspaces};

pub(crate) struct RaiseResult {
    /// The push, for the row's push record; `None` when it never ran.
    pub pushed: Option<Result<PushOutcome, String>>,
    pub result: Result<Raised, String>,
}

pub(crate) async fn raise_pr(
    ws: &dyn Workspaces,
    cfg: &Config,
    providers: &HashMap<ProviderId, Arc<dyn Provider>>,
    row: &Row,
    untrusted: bool,
    title: String,
    body: String,
) -> RaiseResult {
    let repo = row.repo.as_ref().and_then(|r| cfg.repo(r)).cloned();
    let pushed = ws
        .push(row, repo.as_ref(), untrusted)
        .await
        .map_err(|e| e.to_string());
    let head = match &pushed {
        Ok(PushOutcome::Pushed { branch, .. }) => branch.clone(),
        Ok(PushOutcome::Skipped(why)) => {
            let result = Ok(Raised::Skipped(why.clone()));
            return RaiseResult {
                pushed: Some(pushed),
                result,
            };
        }
        Err(e) => {
            let result = Err(format!("the push failed: {e}"));
            return RaiseResult {
                pushed: Some(pushed),
                result,
            };
        }
    };
    let result = async {
        let target = ws
            .pr_target(row, repo.as_ref(), untrusted)
            .await
            .map_err(|e| e.to_string())?;
        let Some(target) = target else {
            return Ok(Raised::Skipped(
                "the folder has no origin to open a PR on".into(),
            ));
        };
        let (host, slug) = parse_remote(&target.origin)
            .ok_or_else(|| format!("cannot read the origin URL {}", target.origin))?;
        let p = provider_for_host(cfg, providers, &host)
            .ok_or_else(|| format!("no signed-in GitHub or GitLab account for {host}"))?;
        let new = NewPr {
            repo: slug,
            head,
            base: target.base,
            title,
            body,
            draft: true,
        };
        p.create_pr(&new)
            .await
            .map(Raised::Opened)
            .map_err(|e| e.to_string())
    }
    .await;
    RaiseResult {
        pushed: Some(pushed),
        result,
    }
}

/// `git@host:o/r.git`, `ssh://git@host/o/r` or `https://host/o/r.git` as (host, `o/r`).
pub(crate) fn parse_remote(url: &str) -> Option<(String, String)> {
    let url = url.trim();
    let (host, path) = match url.split_once("://") {
        Some((_, rest)) => rest.split_once('/')?,
        None => url.split_once(':')?,
    };
    let host = host.rsplit('@').next()?.split(':').next()?.to_lowercase();
    let slug = path.trim_matches('/').trim_end_matches(".git").to_owned();
    (host.len() > 1 && slug.contains('/')).then_some((host, slug))
}

/// The running provider for a GitHub host or GitLab base URL host.
fn provider_for_host(
    cfg: &Config,
    providers: &HashMap<ProviderId, Arc<dyn Provider>>,
    host: &str,
) -> Option<Arc<dyn Provider>> {
    let i = &cfg.integrations;
    let host_of = |base: &str| parse_remote(&format!("{base}/x/y")).map(|(h, _)| h);
    let github = i
        .github
        .iter()
        .filter(|a| a.host.eq_ignore_ascii_case(host));
    let gitlab = i
        .gitlab
        .iter()
        .filter(|a| host_of(&a.base_url).as_deref() == Some(host));
    github
        .map(|a| a.id.as_str())
        .chain(gitlab.map(|a| a.id.as_str()))
        .find_map(|id| providers.get(&ProviderId(id.to_owned())).cloned())
}

#[cfg(test)]
mod tests {
    use super::parse_remote;

    #[test]
    fn remotes_parse_to_host_and_repo() {
        let gh = Some(("github.com".to_owned(), "o/app".to_owned()));
        assert_eq!(parse_remote("git@github.com:o/app.git"), gh);
        assert_eq!(parse_remote("https://github.com/o/app.git"), gh);
        assert_eq!(parse_remote("ssh://git@github.com:22/o/app"), gh);
        assert_eq!(
            parse_remote("https://gitlab.example.com/group/sub/app.git"),
            Some(("gitlab.example.com".into(), "group/sub/app".into()))
        );
        assert_eq!(parse_remote("C:/repos/app"), None);
    }
}
