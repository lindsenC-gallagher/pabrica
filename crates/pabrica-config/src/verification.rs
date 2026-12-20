//! `verification.*`: the test environments a Verify matrix task checks a change on.
//! Holds no passwords: each one is in the keystore as `verify:<environment name>`.

use pabrica_core::VerifyEnvironment;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VerificationConfig {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub environments: Vec<VerifyEnvironment>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use pabrica_core::{Deployment, Viewport, default_viewports};

    const YAML: &str = r#"
environments:
  - name: CC 9.30 on-prem
    product_version: "9.30"
    deployment: onprem
    url: https://cc930.test.local
    username: tester
    notes: Log on with the tester operator.
    viewports:
      - { name: Phone, width: 390, height: 844 }
      - { name: 4K, width: 3840, height: 2160 }
  - name: Cloud
    deployment: cloud
    url: https://cloud.example.com
"#;

    #[test]
    fn reads_environments_with_their_screen_sizes() {
        let c: VerificationConfig = serde_saphyr::from_str(YAML).unwrap();
        let e = &c.environments[0];
        assert_eq!(
            (e.product_version.as_str(), e.deployment),
            ("9.30", Deployment::Onprem)
        );
        assert_eq!(e.username.as_deref(), Some("tester"));
        assert_eq!(e.viewports[1], Viewport::new("4K", 3840, 2160));
        let cloud = &c.environments[1];
        assert_eq!(cloud.deployment, Deployment::Cloud);
        assert!(cloud.viewports.is_empty());
        assert_eq!(cloud.viewports_or_default(), default_viewports());
    }

    #[test]
    fn empty_by_default_and_holds_no_secrets() {
        assert!(VerificationConfig::default().environments.is_empty());
        let c: VerificationConfig = serde_saphyr::from_str(YAML).unwrap();
        let out = serde_json::to_string(&c).unwrap().to_lowercase();
        for word in ["password", "secret", "token"] {
            assert!(
                !out.contains(word),
                "verification config should not hold {word}"
            );
        }
    }
}
