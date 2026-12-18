//! Builds providers from configured accounts, so a saved token or an edited account applies
//! without a restart.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use pabrica_config::{AdoAccount, Config, GithubAccount, GitlabAccount};
use pabrica_core::ProviderId;
use pabrica_integrations::ado::{AdoConfig, AdoProvider};
use pabrica_integrations::github::{GithubConfig, GithubProvider};
use pabrica_integrations::gitlab::{GitlabConfig, GitlabProvider};
use pabrica_integrations::{Provider, ProviderError};
use pabrica_store::Store;

use crate::{StoreSnapshots, StoreWorkItems};

/// One configured integration account.
#[derive(Clone, Debug, PartialEq)]
pub enum Account {
    Github(GithubAccount),
    Gitlab(GitlabAccount),
    Ado(AdoAccount),
}

impl Account {
    pub fn id(&self) -> ProviderId {
        let id = match self {
            Account::Github(a) => &a.id,
            Account::Gitlab(a) => &a.id,
            Account::Ado(a) => &a.id,
        };
        ProviderId(id.clone())
    }
}

/// Every account in the config, GitHub first.
pub fn accounts(cfg: &Config) -> Vec<Account> {
    let i = &cfg.integrations;
    let gh = i.github.iter().cloned().map(Account::Github);
    let gl = i.gitlab.iter().cloned().map(Account::Gitlab);
    let ado = i.ado.iter().cloned().map(Account::Ado);
    gh.chain(gl).chain(ado).collect()
}

/// The account's token: from the `gh` CLI when it names a gh login, else from the keystore.
/// `Ok(None)`: none saved yet.
pub(crate) fn account_token(
    acct: &Account,
    secrets: Option<&dyn pabrica_config::SecretStore>,
) -> Result<Option<String>, String> {
    if let Account::Github(GithubAccount {
        host,
        gh_user: Some(user),
        ..
    }) = acct
    {
        return gh_token(host, user).map(Some);
    }
    let Some(s) = secrets else { return Ok(None) };
    s.get(&pabrica_config::secret_key_for(&acct.id()))
        .map_err(|e| format!("could not read the saved token: {e}"))
}

/// `gh auth token` for one login, without switching gh's active account.
fn gh_token(host: &str, user: &str) -> Result<String, String> {
    let mut cmd = std::process::Command::new("gh");
    cmd.args(gh_token_args(host, user))
        .stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // No console window flashing up from the GUI.
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().map_err(|e| format!("could not run gh: {e}"))?;
    let token = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if !out.status.success() || token.is_empty() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "gh has no token for {user} on {host}: {}. Run `gh auth login --hostname {host}`.",
            err.trim()
        ));
    }
    Ok(token)
}

pub(crate) fn gh_token_args(host: &str, user: &str) -> [String; 6] {
    ["auth", "token", "--hostname", host, "--user", user].map(str::to_owned)
}

/// Tells tokens apart without keeping a second copy of them.
pub(crate) fn token_hash(token: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    token.hash(&mut h);
    h.finish()
}

/// Makes the live provider for an account. Tests swap in a fake.
pub trait ProviderFactory: Send + Sync {
    /// `cfg` supplies the settings every account shares, such as `network.proxy`.
    fn build(
        &self,
        cfg: &Config,
        account: &Account,
        token: &str,
    ) -> Result<Arc<dyn Provider>, ProviderError>;
}

/// The real providers, cached and snapshotted in the store.
pub struct StoreProviders(pub Store);

impl ProviderFactory for StoreProviders {
    fn build(
        &self,
        cfg: &Config,
        account: &Account,
        token: &str,
    ) -> Result<Arc<dyn Provider>, ProviderError> {
        let store = &self.0;
        let cache = Arc::new(store.clone());
        let proxy = cfg.network.proxy.clone();
        Ok(match account {
            Account::Github(a) => {
                let mut gc = GithubConfig::new(a.id.clone(), &a.host);
                gc.track_review_requests = a.auto_track_review_requests;
                gc.ignore_bot_comments = a.ignore_bot_comments;
                gc.claude_bot = a.claude_bot.clone();
                gc.proxy = proxy;
                if let Ok(re) = regex::Regex::new(&a.test_check_pattern) {
                    gc.test_check_pattern = re;
                }
                let snaps = Arc::new(StoreSnapshots(store.clone()));
                Arc::new(GithubProvider::connect(gc, token, cache, snaps)?)
            }
            Account::Gitlab(a) => {
                let mut gc = GitlabConfig::new(a.id.clone(), &a.base_url);
                gc.tls_ca_file = a.tls_ca_file.clone();
                gc.claude_bot = a.claude_bot.clone();
                gc.proxy = proxy;
                let snaps = Arc::new(StoreSnapshots(store.clone()));
                Arc::new(GitlabProvider::connect(gc, token, cache, snaps)?)
            }
            Account::Ado(a) => {
                let seen = Arc::new(StoreWorkItems(store.clone()));
                let mut ac = AdoConfig::from_account(a);
                ac.proxy = proxy;
                Arc::new(AdoProvider::connect(ac, token, cache, seen)?)
            }
        })
    }
}
