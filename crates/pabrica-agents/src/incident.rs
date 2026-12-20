//! The brief for an Investigate task on a PagerDuty incident row.

/// Read-only evidence gathering: logs, pods, recent deploys, then the likely cause.
pub const INCIDENT_INVESTIGATE: &str = "This is an incident investigation. A PagerDuty alert fired; \
the row below has its service, urgency, status and link. Find the likely cause fast and report it. \
Look only: do not change, create or commit any files, do not restart, scale or delete anything, \
and never acknowledge or resolve the incident (the human does that in pabrica).\n\n\
Gather evidence, newest first:\n\
1. **Pods.** `pabrica api devops.pods` lists pods across the configured environments \
(pass `{\"filter\":{\"env\":\"staging\",\"namespace\":\"...\"}}` to narrow it). For a pod that is not ready or restarts, \
`pabrica api devops.pod` with `{\"context\":..,\"namespace\":..,\"name\":..}` gives its events and last log lines.\n\
2. **Logs.** `pabrica api devops.logs.query` with `{\"filter\":\"ERROR\",\"minutes\":60}` searches the \
configured environments' log groups as one timeline (`\"sources\":[\"staging\"]` picks one); follow a request with `pabrica api devops.trace` and \
`{\"id\":\"<trace id>\"}`.\n\
3. **Recent deploys.** What changed just before the alert: `pabrica api board.get` for rows whose PR \
merged lately, `pabrica api pr.get` for a PR's checks and merge time, and `gh pr list --state merged` \
or `git log --since` in a repo that serves this service.\n\n\
If a `devops.*` call fails because nothing is configured, say so and carry on with what you have.\n\n\
Report back on the row: save one `research` artifact titled \"Incident findings\" with the timeline \
(times in UTC), the evidence (quote the log lines, pod events and PRs you used), the likely cause \
with how sure you are, and what the human could do next (roll back PR X, restart pod Y). \
Then `task.complete` with the likely cause in one line.";

#[cfg(test)]
mod tests {
    use super::INCIDENT_INVESTIGATE;

    #[test]
    fn the_brief_is_read_only_and_names_the_devops_commands() {
        for needle in [
            "do not change",
            "never acknowledge or resolve",
            "devops.pods",
            "devops.logs.query",
            "devops.trace",
            "Incident findings",
        ] {
            assert!(INCIDENT_INVESTIGATE.contains(needle), "{needle}");
        }
    }
}
