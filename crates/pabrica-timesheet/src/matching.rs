//! Matching calendar events to tasks: the first rule that matches wins.

use crate::{Config, Event, MatchRule};

/// What the rules made of one event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Match {
    /// Rule `rule` gives the event to `task`.
    Task { task: String, rule: usize },
    /// Rule `rule` drops the event, e.g. lunch.
    Ignore { rule: usize },
    /// No rule matched; the user picks a task or leaves it out.
    Unmatched,
}

/// An event with what the rules made of it.
#[derive(Clone, Debug, PartialEq)]
pub struct MatchedEvent {
    pub event: Event,
    pub matched: Match,
}

/// Matches one subject. Exact and contains compare trimmed and in lower case.
pub fn match_subject(subject: &str, config: &Config) -> Match {
    let s = subject.trim().to_lowercase();
    for (i, rule) in config.rules.iter().enumerate() {
        if rule.task.as_deref().is_some_and(|t| config.ignores(t)) {
            continue;
        }
        let hit = match (&rule.matcher, &rule.regex) {
            (MatchRule::Exact(v), _) => s == v.trim().to_lowercase(),
            (MatchRule::Contains(v), _) => s.contains(&v.trim().to_lowercase()),
            (MatchRule::Regex(_), Some(re)) => re.is_match(subject),
            (MatchRule::Regex(_), None) => false,
        };
        if hit {
            return match &rule.task {
                Some(task) => Match::Task {
                    task: task.clone(),
                    rule: i,
                },
                None => Match::Ignore { rule: i },
            };
        }
    }
    Match::Unmatched
}

/// Matches every event, one result each, in order.
pub fn match_events(events: &[Event], config: &Config) -> Vec<MatchedEvent> {
    events
        .iter()
        .map(|e| MatchedEvent {
            event: e.clone(),
            matched: match_subject(&e.subject, config),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_config;

    fn config(rules: &str) -> Config {
        let yaml = format!(
            "version: 1\ntimezone: Pacific/Auckland\ntasks:\n  labour: {{ name: Labour, residual_fill: true }}\n  meetings: {{ name: Meetings }}\n  training: {{ name: Training }}\n  holiday: {{ name: Holiday, is_public_holiday: true }}\nevents:\n{rules}"
        );
        parse_config(&yaml, "config.yml").unwrap()
    }

    fn task(t: &str, rule: usize) -> Match {
        Match::Task {
            task: t.into(),
            rule,
        }
    }

    #[test]
    fn exact_ignores_case_and_outer_spaces_but_not_extra_words() {
        let c = config("  - match: { type: exact, value: Stand Up }\n    task: meetings\n");
        assert_eq!(match_subject("stand up", &c), task("meetings", 0));
        assert_eq!(match_subject("  STAND UP  ", &c), task("meetings", 0));
        assert_eq!(match_subject("Stand Up - WebClient", &c), Match::Unmatched);
    }

    #[test]
    fn contains_ignores_case() {
        let c = config("  - match: { type: contains, value: retro }\n    task: meetings\n");
        assert_eq!(match_subject("Sprint RETRO", &c), task("meetings", 0));
        assert_eq!(match_subject("Planning", &c), Match::Unmatched);
    }

    #[test]
    fn regex_ignores_case_with_or_without_the_inline_flag() {
        let c = config(
            "  - match: { type: regex, value: \"^seminar\" }\n    task: training\n  - match: { type: regex, value: \"(?i)^Personal:\" }\n    ignore: true\n",
        );
        assert_eq!(match_subject("SEMINAR on Rust", &c), task("training", 0));
        assert_eq!(
            match_subject("personal: dentist", &c),
            Match::Ignore { rule: 1 }
        );
        assert_eq!(match_subject("A seminar", &c), Match::Unmatched);
    }

    #[test]
    fn a_rule_for_an_ignored_task_is_passed_over() {
        let c = config(
            "  - match: { type: contains, value: team }\n    task: meetings\n  - match: { type: contains, value: team day }\n    task: training\nignore_tasks: [meetings]\n",
        );
        assert_eq!(match_subject("Team day", &c), task("training", 1));
        assert_eq!(match_subject("Team sync", &c), Match::Unmatched);
    }

    #[test]
    fn the_first_matching_rule_wins() {
        let c = config(
            "  - match: { type: contains, value: lunch }\n    ignore: true\n  - match: { type: contains, value: team }\n    task: meetings\n  - match: { type: contains, value: team }\n    task: training\n",
        );
        assert_eq!(match_subject("Team lunch", &c), Match::Ignore { rule: 0 });
        assert_eq!(match_subject("Team sync", &c), task("meetings", 1));
        assert_eq!(match_subject("Anything else", &c), Match::Unmatched);
    }
}
