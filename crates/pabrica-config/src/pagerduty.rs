//! `pagerduty.*`: which incidents pabrica follows and what it does with a new one. The API
//! token lives in the keystore under [`PAGERDUTY_SECRET`], never here.

use pabrica_core::{IncidentRule, SecretKey};
use serde::{Deserialize, Serialize};

/// The keystore entry holding the PagerDuty REST API token.
pub const PAGERDUTY_SECRET: &str = "pagerduty";

pub fn pagerduty_secret() -> SecretKey {
    SecretKey(PAGERDUTY_SECRET.into())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PagerDutyConfig {
    /// Off until I turn it on; a saved token alone does nothing.
    pub enabled: bool,
    /// `https://api.pagerduty.com`, or `https://api.eu.pagerduty.com` for an EU account.
    pub api_url: String,
    /// Service ids to follow; empty means every service the token sees.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub services: Vec<String>,
    /// Team ids to follow; empty means every team.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub teams: Vec<String>,
    /// Only incidents assigned to the token's user. Needs a user token.
    pub assigned_to_me: bool,
    /// Seconds between polls; at least 30.
    pub poll_secs: u32,
    /// Lets the Investigate action start an agent by itself. Off by default.
    pub auto_investigate: bool,
    /// The `From` email PagerDuty needs to acknowledge or resolve with an account token.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_email: Option<String>,
    /// The first rule matching a new incident picks what happens; none means notify and investigate.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<IncidentRule>,
}

impl Default for PagerDutyConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            api_url: "https://api.pagerduty.com".into(),
            services: Vec::new(),
            teams: Vec::new(),
            assigned_to_me: false,
            poll_secs: 60,
            auto_investigate: false,
            from_email: None,
            rules: Vec::new(),
        }
    }
}

impl PagerDutyConfig {
    /// The poll interval, never under 30 s so one app cannot burn the account's rate limit.
    pub fn poll_every(&self) -> std::time::Duration {
        std::time::Duration::from_secs(u64::from(self.poll_secs.max(30)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_off_and_rules_parse() {
        let c: PagerDutyConfig = serde_saphyr::from_str(
            "enabled: true\nservices: [PABC]\nrules:\n  - service: PABC\n    urgency: high\n    actions: [notify, investigate]\n",
        )
        .unwrap();
        assert!(c.enabled && !c.auto_investigate && !c.assigned_to_me);
        assert_eq!(c.poll_secs, 60);
        assert_eq!(c.rules[0].actions.len(), 2);
        let low = PagerDutyConfig {
            poll_secs: 1,
            ..Default::default()
        };
        assert_eq!(low.poll_every().as_secs(), 30);
        assert!(!PagerDutyConfig::default().enabled);
    }
}
