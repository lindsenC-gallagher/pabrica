//! Builds a provider from a Settings draft so "Test" can check an account before it is saved.

use std::sync::Arc;

use pabrica_config::{Config, SecretStore, secret_key_for};
use pabrica_core::{Identity, IntegrationDraft, ProviderId};
use pabrica_integrations::ado::{AdoConfig, AdoProvider, MemoryWorkItems};
use pabrica_integrations::github::{GithubConfig, GithubProvider};
use pabrica_integrations::gitlab::{GitlabConfig, GitlabProvider};
use pabrica_integrations::pagerduty::{IncidentSource, PagerDutyClient, PdError};
use pabrica_integrations::{MemoryCache, MemorySnapshots, Provider, ProviderError};

/// Makes a throwaway provider for a draft. `proxy` is `network.proxy`. Tests swap in a fake.
pub trait Connector: Send + Sync {
    fn connect(
        &self,
        id: ProviderId,
        draft: &IntegrationDraft,
        token: &str,
        proxy: Option<&str>,
    ) -> Result<Arc<dyn Provider>, ProviderError>;

    /// A PagerDuty client for polls, status changes and "Test".
    fn pagerduty(
        &self,
        api_url: &str,
        token: &str,
        proxy: Option<&str>,
    ) -> Result<Arc<dyn IncidentSource>, PdError> {
        let client = PagerDutyClient::connect(api_url, token, proxy.map(str::to_owned))?;
        Ok(Arc::new(client))
    }
}

/// The real providers, with an in-memory cache so a test never reads stale answers.
pub struct HttpConnector;

impl Connector for HttpConnector {
    fn connect(
        &self,
        id: ProviderId,
        draft: &IntegrationDraft,
        token: &str,
        proxy: Option<&str>,
    ) -> Result<Arc<dyn Provider>, ProviderError> {
        let cache = Arc::new(MemoryCache::new());
        let snaps = Arc::new(MemorySnapshots::default());
        let proxy = proxy.map(str::to_owned);
        Ok(match draft {
            IntegrationDraft::Github { host, .. } => {
                let mut cfg = GithubConfig::new(id, host);
                cfg.proxy = proxy;
                Arc::new(GithubProvider::connect(cfg, token, cache, snaps)?)
            }
            IntegrationDraft::Gitlab { base_url, .. } => {
                let mut cfg = GitlabConfig::new(id, base_url);
                cfg.proxy = proxy;
                Arc::new(GitlabProvider::connect(cfg, token, cache, snaps)?)
            }
            IntegrationDraft::Ado {
                base_url,
                project,
                api_version,
                ..
            } => {
                let mut cfg = AdoConfig::new(id, base_url, project);
                cfg.proxy = proxy;
                if !api_version.trim().is_empty() {
                    cfg.api_version = api_version.clone();
                }
                Arc::new(AdoProvider::connect(
                    cfg,
                    token,
                    cache,
                    Arc::new(MemoryWorkItems::default()),
                )?)
            }
        })
    }
}

fn same_url(a: &str, b: &str) -> bool {
    a.trim_end_matches('/')
        .eq_ignore_ascii_case(b.trim_end_matches('/'))
}

/// The configured account a draft describes, or a made-up id for a new one.
pub(crate) fn draft_account(cfg: &Config, d: &IntegrationDraft) -> (ProviderId, bool) {
    let i = &cfg.integrations;
    let found = match d {
        IntegrationDraft::Github { host, .. } => i
            .github
            .iter()
            .find(|a| a.host.eq_ignore_ascii_case(host))
            .map(|a| a.id.clone()),
        IntegrationDraft::Gitlab { base_url, .. } => i
            .gitlab
            .iter()
            .find(|a| same_url(&a.base_url, base_url))
            .map(|a| a.id.clone()),
        IntegrationDraft::Ado {
            base_url, project, ..
        } => i
            .ado
            .iter()
            .find(|a| same_url(&a.base_url, base_url) && a.project.eq_ignore_ascii_case(project))
            .map(|a| a.id.clone()),
    };
    match found {
        Some(id) => (ProviderId(id), true),
        None => {
            let id = match d {
                IntegrationDraft::Github { host, .. } => format!("github:{host}"),
                IntegrationDraft::Gitlab { base_url, .. } => format!("gitlab:{base_url}"),
                IntegrationDraft::Ado { base_url, .. } => format!("ado:{base_url}"),
            };
            (ProviderId(id), false)
        }
    }
}

fn typed_token(d: &IntegrationDraft) -> &str {
    match d {
        IntegrationDraft::Github { token, .. }
        | IntegrationDraft::Gitlab { token, .. }
        | IntegrationDraft::Ado { token, .. } => token.trim(),
    }
}

/// Signs in with the typed token, or the stored one when the field is blank.
pub(crate) async fn test_draft(
    connector: &dyn Connector,
    secrets: Option<&dyn SecretStore>,
    cfg: &Config,
    draft: &IntegrationDraft,
) -> Result<Identity, String> {
    let (id, known) = draft_account(cfg, draft);
    let token = match typed_token(draft) {
        "" => {
            let stored = match (known, secrets) {
                (true, Some(s)) => s
                    .get(&secret_key_for(&id))
                    .map_err(|e| format!("Could not read the saved token: {e}"))?,
                _ => None,
            };
            stored.ok_or_else(|| "No token: type one, or save one first.".to_owned())?
        }
        t => t.to_owned(),
    };
    let provider = connector
        .connect(id, draft, &token, cfg.network.proxy.as_deref())
        .map_err(|e| format!("Could not set up the connection: {e}"))?;
    provider.identity().await.map_err(|e| match e {
        ProviderError::Auth => "The server refused the token. Check it and its scopes.".to_owned(),
        ProviderError::RateLimited => "Rate limited. Try again in a few minutes.".to_owned(),
        e => format!("Could not reach the server: {e}"),
    })
}
