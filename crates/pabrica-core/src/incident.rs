//! PagerDuty incidents: what the poller keeps, the board row it makes, and the rules that pick
//! what happens when a new one arrives.

use serde::{Deserialize, Serialize};

use crate::ids::*;

/// One PagerDuty incident, as pabrica keeps it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Incident {
    /// PagerDuty's id, e.g. `Q2ABCDEF`.
    pub id: String,
    /// The number PagerDuty shows, e.g. `#1234`.
    #[serde(default)]
    pub number: u64,
    pub title: String,
    pub status: IncidentStatus,
    pub urgency: IncidentUrgency,
    pub service: IncidentService,
    /// The incident's page on PagerDuty.
    pub url: String,
    pub created_at: Timestamp,
    /// Who it is assigned to, by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assignees: Vec<String>,
    /// The board row that tracks it; set by the engine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row: Option<RowId>,
}

impl Incident {
    /// "#1234 Database CPU high".
    pub fn row_title(&self) -> String {
        if self.number > 0 {
            format!("#{} {}", self.number, self.title)
        } else {
            self.title.clone()
        }
    }

    /// The row's description: the facts an investigating agent starts from.
    pub fn row_body(&self) -> String {
        let mut b = format!(
            "PagerDuty incident {} on **{}**.\n\n- Status: {}\n- Urgency: {}\n- Opened: {}\n- Link: {}\n",
            self.id,
            self.service.name,
            self.status.label(),
            self.urgency.label(),
            self.created_at.format("%Y-%m-%d %H:%M UTC"),
            self.url
        );
        if !self.assignees.is_empty() {
            b.push_str(&format!("- Assigned to: {}\n", self.assignees.join(", ")));
        }
        b
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncidentService {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncidentStatus {
    Triggered,
    Acknowledged,
    Resolved,
}

impl IncidentStatus {
    pub fn label(self) -> &'static str {
        match self {
            IncidentStatus::Triggered => "Triggered",
            IncidentStatus::Acknowledged => "Acknowledged",
            IncidentStatus::Resolved => "Resolved",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            IncidentStatus::Triggered => "triggered",
            IncidentStatus::Acknowledged => "acknowledged",
            IncidentStatus::Resolved => "resolved",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncidentUrgency {
    High,
    Low,
}

impl IncidentUrgency {
    pub fn label(self) -> &'static str {
        match self {
            IncidentUrgency::High => "High",
            IncidentUrgency::Low => "Low",
        }
    }
}

/// What pabrica does when a new incident arrives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncidentAction {
    /// Raise a notification.
    Notify,
    /// Start the row's Investigate task now. Needs `pagerduty.auto_investigate`.
    Investigate,
    /// Add a todo to look at it.
    Todo,
}

/// One automation rule. The first rule that matches a new incident decides its actions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncidentRule {
    /// A service id or name; empty or `*` matches every service.
    #[serde(default)]
    pub service: String,
    /// Only incidents of this urgency; unset matches both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub urgency: Option<IncidentUrgency>,
    pub actions: Vec<IncidentAction>,
}

impl IncidentRule {
    pub fn matches(&self, i: &Incident) -> bool {
        let s = self.service.trim();
        let service = s.is_empty()
            || s == "*"
            || s.eq_ignore_ascii_case(&i.service.id)
            || s.eq_ignore_ascii_case(&i.service.name);
        service && self.urgency.is_none_or(|u| u == i.urgency)
    }
}

/// What happens for a new incident: the first matching rule's actions, else notify and investigate.
/// Investigate is dropped unless `auto_investigate` is on.
pub fn incident_actions(
    rules: &[IncidentRule],
    auto_investigate: bool,
    i: &Incident,
) -> Vec<IncidentAction> {
    let mut out = rules
        .iter()
        .find(|r| r.matches(i))
        .map(|r| r.actions.clone())
        .unwrap_or_else(|| vec![IncidentAction::Notify, IncidentAction::Investigate]);
    if !auto_investigate {
        out.retain(|a| *a != IncidentAction::Investigate);
    }
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn incident(service: &str, urgency: IncidentUrgency) -> Incident {
        Incident {
            id: "Q1".into(),
            number: 7,
            title: "CPU high".into(),
            status: IncidentStatus::Triggered,
            urgency,
            service: IncidentService {
                id: format!("P{service}"),
                name: service.into(),
            },
            url: "https://acme.pagerduty.com/incidents/Q1".into(),
            created_at: chrono::DateTime::UNIX_EPOCH,
            assignees: vec![],
            row: None,
        }
    }

    #[test]
    fn no_rule_means_notify_and_investigate_when_allowed() {
        let i = incident("api", IncidentUrgency::High);
        use IncidentAction::*;
        assert_eq!(incident_actions(&[], true, &i), vec![Notify, Investigate]);
        assert_eq!(incident_actions(&[], false, &i), vec![Notify]);
    }

    #[test]
    fn first_matching_rule_wins_by_service_and_urgency() {
        use IncidentAction::*;
        let rules = vec![
            IncidentRule {
                service: "Papi".into(),
                urgency: Some(IncidentUrgency::Low),
                actions: vec![Todo],
            },
            IncidentRule {
                service: "API".into(),
                urgency: None,
                actions: vec![Investigate, Notify],
            },
            IncidentRule {
                service: "*".into(),
                urgency: None,
                actions: vec![],
            },
        ];
        let low = incident("api", IncidentUrgency::Low);
        assert_eq!(incident_actions(&rules, true, &low), vec![Todo]);
        let high = incident("api", IncidentUrgency::High);
        assert_eq!(
            incident_actions(&rules, true, &high),
            vec![Notify, Investigate]
        );
        let other = incident("web", IncidentUrgency::High);
        assert!(incident_actions(&rules, true, &other).is_empty());
    }

    #[test]
    fn row_title_and_body_carry_the_facts() {
        let i = incident("api", IncidentUrgency::High);
        assert_eq!(i.row_title(), "#7 CPU high");
        let b = i.row_body();
        assert!(b.contains("**api**") && b.contains("Urgency: High") && b.contains(&i.url));
    }
}
