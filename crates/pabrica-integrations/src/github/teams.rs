//! Keeps team review requests after I review. GitHub drops a team's request when a member
//! reviews; only teams that vanished in the same poll as a new review of mine come back, so a
//! team the author removed on purpose stays removed.

use pabrica_core::Timestamp;

/// What the last poll saw on one PR.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct TeamsSeen {
    pub teams: Vec<String>,
    /// My newest review then; a later one may have dropped a team.
    pub my_last_review: Option<Timestamp>,
}

/// Teams to ask again, and what to remember for the next poll.
pub(crate) fn teams_to_restore(
    prev: Option<&TeamsSeen>,
    now: &[String],
    my_reviews: &[Timestamp],
    draft: bool,
) -> (Vec<String>, TeamsSeen) {
    let newest = my_reviews.iter().max().copied();
    let restore: Vec<String> = match prev {
        Some(p) if !draft && newest > p.my_last_review => p
            .teams
            .iter()
            .filter(|t| !now.contains(t))
            .cloned()
            .collect(),
        _ => Vec::new(),
    };
    let mut teams = now.to_vec();
    teams.extend(restore.iter().cloned());
    let seen = TeamsSeen {
        teams,
        my_last_review: newest.max(prev.and_then(|p| p.my_last_review)),
    };
    (restore, seen)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(min: u32) -> Timestamp {
        chrono::Utc
            .with_ymd_and_hms(2026, 12, 1, 9, min, 0)
            .unwrap()
    }

    fn teams(t: &[&str]) -> Vec<String> {
        t.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn a_team_dropped_by_my_new_review_comes_back_once() {
        let (r, seen) = teams_to_restore(None, &teams(&["web", "api"]), &[], false);
        assert!(r.is_empty(), "first sight only remembers");
        let (r, seen) = teams_to_restore(Some(&seen), &teams(&["api"]), &[at(5)], false);
        assert_eq!(r, teams(&["web"]));
        assert_eq!(seen.teams, teams(&["api", "web"]));
        // The same review does not restore a team removed later.
        let (r, _) = teams_to_restore(Some(&seen), &teams(&[]), &[at(5)], false);
        assert!(r.is_empty());
    }

    #[test]
    fn a_team_removed_without_my_review_or_on_a_draft_stays_removed() {
        let seen = TeamsSeen {
            teams: teams(&["web"]),
            my_last_review: Some(at(1)),
        };
        assert!(
            teams_to_restore(Some(&seen), &[], &[at(1)], false)
                .0
                .is_empty()
        );
        assert!(
            teams_to_restore(Some(&seen), &[], &[at(9)], true)
                .0
                .is_empty()
        );
        assert_eq!(
            teams_to_restore(Some(&seen), &[], &[at(1), at(9)], false).0,
            teams(&["web"])
        );
    }
}
