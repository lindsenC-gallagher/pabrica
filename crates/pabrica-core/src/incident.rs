//! PagerDuty incidents, as the poller keeps them. The DevOps page lists them; they never become
//! board rows (dropped 2026-12-22).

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
}

impl Incident {
    /// "#1234 Database CPU high".
    pub fn numbered_title(&self) -> String {
        if self.number > 0 {
            format!("#{} {}", self.number, self.title)
        } else {
            self.title.clone()
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncidentService {
    pub id: String,
    pub name: String,
}

/// The PagerDuty shift I am on now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnCall {
    /// The schedule's name.
    pub name: String,
    pub escalation_level: u32,
    /// `None` when it has no end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<Timestamp>,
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
        }
    }

    #[test]
    fn numbered_title_leads_with_the_number() {
        let mut i = incident("api", IncidentUrgency::High);
        assert_eq!(i.numbered_title(), "#7 CPU high");
        i.number = 0;
        assert_eq!(i.numbered_title(), "CPU high");
    }
}
