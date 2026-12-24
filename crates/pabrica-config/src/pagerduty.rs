//! `pagerduty.*`: which incidents pabrica follows on the DevOps page. The API
//! token lives in the keystore under [`PAGERDUTY_SECRET`], never here.

use pabrica_core::SecretKey;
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
    /// The `From` email PagerDuty needs to acknowledge or resolve with an account token.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_email: Option<String>,
    /// The PagerDuty user whose on-call shifts to watch. Blank: the token's user, else the
    /// user with `from_email` (an account key has no user of its own).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    /// Minutes before a shift starts to warn; 0 warns only at the start.
    pub shift_lead_mins: u32,
    /// The runbook a shift start will open, once runbooks exist.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shift_runbook: Option<String>,
    /// A new incident opens its runbook by itself, unless I am typing or one is open.
    pub open_runbook: bool,
    /// Passed runs in a row that make a canary "recovered". A `canary` cell can name its own number.
    pub canary_green_runs: u32,
    /// The PagerDuty web app, e.g. `https://acme.pagerduty.com/incidents`, for the DevOps view.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web_url: Option<String>,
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
            from_email: None,
            user_id: None,
            shift_lead_mins: 15,
            shift_runbook: None,
            open_runbook: false,
            canary_green_runs: 2,
            web_url: None,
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
    fn defaults_are_off_and_old_rule_keys_are_ignored() {
        let c: PagerDutyConfig = serde_saphyr::from_str(
            "enabled: true\nservices: [PABC]\nrules:\n  - service: PABC\n    urgency: high\n    actions: [notify, investigate]\n",
        )
        .unwrap();
        assert!(c.enabled && !c.assigned_to_me);
        assert_eq!(c.poll_secs, 60);
        assert_eq!(c.shift_lead_mins, 15);
        assert!(c.web_url.is_none() && c.user_id.is_none() && c.shift_runbook.is_none());
        assert!(!c.open_runbook && c.canary_green_runs == 2);
        assert_eq!(c.services, ["PABC"]);
        let low = PagerDutyConfig {
            poll_secs: 1,
            ..Default::default()
        };
        assert_eq!(low.poll_every().as_secs(), 30);
        assert!(!PagerDutyConfig::default().enabled);
    }
}
