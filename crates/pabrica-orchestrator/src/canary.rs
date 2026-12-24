//! Watches the CloudWatch canary named in the runbook of each open incident, and says once when it
//! has recovered and once when it fails again. It only reads.

use std::path::Path;

use pabrica_config::{Cell, Config, runbooks_for};
use pabrica_core::devops::CanaryRun;
use pabrica_core::*;

use crate::pagerduty::Incidents;
use crate::state::{State, open_action};

/// How often it reads. A canary runs every minute at most.
pub const EVERY: chrono::Duration = chrono::Duration::minutes(1);

#[derive(Clone, Debug, PartialEq)]
pub struct Watched {
    pub incident: String,
    pub env: String,
    pub name: String,
    /// Passed runs in a row that count as recovered.
    pub green_runs: u32,
}

/// The canaries to read: those in the best runbook of each open incident.
pub fn watched(incidents: &Incidents, config: &Config, dir: &Path) -> Vec<Watched> {
    if incidents.is_empty() || !config.features.runbooks || !config.features.devops {
        return Vec::new();
    }
    let all: Vec<_> = pabrica_config::load_runbooks(dir)
        .into_iter()
        .filter_map(|(path, book)| Some((path, book.ok()?)))
        .collect();
    let mut out = Vec::new();
    for incident in incidents.values() {
        let best = runbooks_for(&all, incident).first().copied();
        let Some((_, book)) = all.iter().find(|(path, _)| Some(path) == best) else {
            continue;
        };
        let env = (book.environment.clone()).or_else(|| config.devops.current_target());
        for cell in &book.cells {
            if let (Cell::Canary(c), Some(env)) = (cell, &env) {
                out.push(Watched {
                    incident: incident.id.clone(),
                    env: env.clone(),
                    name: c.name.clone(),
                    green_runs: c.green_runs.unwrap_or(config.pagerduty.canary_green_runs),
                });
            }
        }
    }
    out
}

/// How the runs after `since` ended: whether they pass now, since when, and how many in a row.
/// `runs` has the newest first. `None` while there is nothing to say yet.
fn verdict(
    runs: &[CanaryRun],
    since: Timestamp,
    green_runs: u32,
) -> Option<(bool, Timestamp, usize)> {
    let done = |r: &&CanaryRun| r.passed.is_some() && r.at > since;
    let passes = runs.iter().find(done)?.passed == Some(true);
    let streak = runs.iter().filter(done);
    let streak = streak.take_while(|r| r.passed == Some(passes));
    let (count, first) = streak.fold((0, since), |(n, _), r| (n + 1, r.at));
    (!passes || count >= green_runs.max(1) as usize).then_some((passes, first, count))
}

impl State {
    pub(crate) fn on_canary(&mut self, w: &Watched, runs: &[CanaryRun], now: Timestamp) {
        let Some(incident) = self.incidents.get(&w.incident).cloned() else {
            return;
        };
        let Some((passes, first, count)) = verdict(runs, incident.created_at, w.green_runs) else {
            return;
        };
        let (title, body) = match passes {
            true => (
                format!("Recovered: {}", w.name),
                format!(
                    "The last {count} runs passed. Incident {} may be over.",
                    incident.numbered_title()
                ),
            ),
            false => (
                format!("Failed again: {}", w.name),
                format!("It did not recover after {}.", incident.numbered_title()),
            ),
        };
        let target = EntityRef::Url(incident.url.clone());
        self.notify(
            NotificationKind::Incident,
            title,
            body,
            Some(target.clone()),
            vec![open_action(target)],
            // One for each time it turns, also after a restart.
            format!("canary:{}:{}:{}", w.incident, w.name, first.timestamp()),
            now,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(mins: i64) -> Timestamp {
        chrono::DateTime::from_timestamp(1_800_000_000 + mins * 60, 0).unwrap()
    }

    /// Runs a minute apart from the first, oldest first: `p`assed, `f`ailed or `r`unning.
    fn runs(marks: &str) -> Vec<CanaryRun> {
        let run = |(i, m)| CanaryRun {
            at: at(i as i64),
            passed: match m {
                'p' => Some(true),
                'f' => Some(false),
                _ => None,
            },
            reason: None,
        };
        let mut all: Vec<_> = marks.chars().enumerate().map(run).collect();
        all.reverse();
        all
    }

    fn incident() -> Incident {
        serde_json::from_value(serde_json::json!({
            "id": "Q1", "title": "Checkout canary", "status": "triggered", "urgency": "high",
            "service": { "id": "S", "name": "checkout" }, "url": "https://x.test/Q1",
            "created_at": at(0)
        }))
        .unwrap()
    }

    #[test]
    fn it_says_once_that_the_canary_recovered_or_failed_again() {
        let mut s = State::new(Default::default(), &Config::default(), at(0));
        s.incidents.insert("Q1".into(), incident());
        let w = Watched {
            incident: "Q1".into(),
            env: "dev".into(),
            name: "checkout".into(),
            green_runs: 2,
        };
        // The first run is the one before the incident. It says nothing about after.
        for (marks, said) in [
            ("f", vec![]),
            ("fr", vec![]),
            ("fp", vec![]),
            ("fpp", vec!["Recovered: checkout"]),
            ("fppp", vec!["Recovered: checkout"]),
            (
                "fpppf",
                vec!["Recovered: checkout", "Failed again: checkout"],
            ),
            (
                "fpppffr",
                vec!["Recovered: checkout", "Failed again: checkout"],
            ),
        ] {
            s.on_canary(&w, &runs(marks), at(9));
            let titles: Vec<_> = s.notifications.iter().map(|n| n.title.as_str()).collect();
            assert_eq!(titles, said, "{marks}");
        }
        s.incidents.clear();
        s.on_canary(&w, &runs("fpppffpp"), at(9));
        assert_eq!(
            s.notifications.len(),
            2,
            "a resolved incident is not watched"
        );
    }

    #[test]
    fn it_reads_the_canary_of_the_best_runbook_with_the_number_of_the_cell_or_the_setting() {
        let dir = tempfile::tempdir().unwrap();
        let book = "---\ntitle: a\nenvironment: dev\nmatch:\n  - service: checkout\n---\n```canary\nname: one\n```\n```canary\nname: two\ngreen_runs: 5\n```\n";
        std::fs::write(dir.path().join("a.md"), book).unwrap();
        std::fs::write(dir.path().join("b.md"), "broken").unwrap();
        let mut c = Config::default();
        let all = Incidents::from([("Q1".to_owned(), incident())]);
        assert!(watched(&all, &c, dir.path()).is_empty(), "runbooks are off");
        c.features.runbooks = true;
        c.features.devops = true;
        let got = watched(&all, &c, dir.path());
        let got: Vec<_> = got
            .iter()
            .map(|w| (w.name.as_str(), w.green_runs))
            .collect();
        assert_eq!(got, [("one", 2), ("two", 5)]);
    }
}
