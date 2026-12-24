//! On-call shift alerts: my PagerDuty shifts are read every few minutes, and the engine tick
//! raises one notification `shift_lead_mins` before a shift starts and one when it starts.
//!
//! Whose shifts: `pagerduty.user_id` if set, else the token's user, else (account key) the user
//! with `pagerduty.from_email`. An account key with neither watches nobody, quietly.

use pabrica_config::PagerDutyConfig;
use pabrica_core::*;
use pabrica_integrations::pagerduty::{IncidentSource, OnCallShift, PdError, TokenOwner};

use crate::persist::Change;
use crate::state::{State, open_action};

/// How often shifts are read; shifts change rarely and `/oncalls` is rate limited.
pub const SHIFT_POLL: chrono::Duration = chrono::Duration::minutes(5);
/// How far ahead each read looks.
const LOOKAHEAD: chrono::Duration = chrono::Duration::hours(12);
/// A shift that started longer ago than this (pabrica was closed) gets no start alert.
const START_GRACE: chrono::Duration = chrono::Duration::minutes(30);
const PROBLEM: &str = "pagerduty:oncall-problem";

/// One shift read's outcome, for the engine loop.
pub type ShiftsPolled = Result<Vec<OnCallShift>, String>;

/// The PagerDuty user whose shifts to watch; `None` for an account key with no `from_email`.
/// `cache` keeps a looked-up user with the `from_email` it was found by.
pub(crate) async fn watched_user(
    src: &dyn IncidentSource,
    cfg: &PagerDutyConfig,
    cache: &mut Option<(String, String)>,
) -> Result<Option<String>, PdError> {
    if let Some(id) = cfg
        .user_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Ok(Some(id.to_owned()));
    }
    let email = cfg.from_email.as_deref().unwrap_or("").trim().to_owned();
    if let Some((_, id)) = cache.as_ref().filter(|(by, _)| *by == email) {
        return Ok(Some(id.clone()));
    }
    let id = match src.owner().await? {
        TokenOwner::User(u) => u.id,
        TokenOwner::Account if email.is_empty() => return Ok(None),
        TokenOwner::Account => match src.user_by_email(&email).await? {
            Some(u) => u.id,
            None => {
                return Err(PdError::Other(format!(
                    "no PagerDuty user has the email {email} (pagerduty.from_email)"
                )));
            }
        },
    };
    *cache = Some((email, id.clone()));
    Ok(Some(id))
}

/// My shifts overlapping the next [`LOOKAHEAD`].
pub(crate) async fn poll_shifts(
    src: &dyn IncidentSource,
    cfg: &PagerDutyConfig,
    cache: &mut Option<(String, String)>,
    now: Timestamp,
) -> Result<Vec<OnCallShift>, PdError> {
    match watched_user(src, cfg, cache).await? {
        Some(user) => src.on_calls(&user, now, now + LOOKAHEAD).await,
        None => Ok(Vec::new()),
    }
}

/// A notification a shift calls for now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ShiftAlert {
    pub key: String,
    pub title: String,
    pub body: String,
    pub url: String,
}

/// The alerts due at `now`: "soon" from `lead_mins` before a start, "now" for up to
/// [`START_GRACE`] after it. A shift that carries on from another of mine on the same schedule
/// is not a new start, and the same schedule and start alert once across escalation levels.
pub(crate) fn due(shifts: &[OnCallShift], lead_mins: u32, now: Timestamp) -> Vec<ShiftAlert> {
    let lead = chrono::Duration::minutes(i64::from(lead_mins));
    let mut out: Vec<ShiftAlert> = Vec::new();
    for s in shifts {
        let carries_on = shifts.iter().any(|o| {
            o.schedule_id == s.schedule_id
                && o.start < s.start
                && o.end.is_some_and(|e| e >= s.start)
        });
        if carries_on || s.end.is_some_and(|e| e <= now) {
            continue;
        }
        let key = format!("oncall:{}:{}", s.schedule_id, s.start.to_rfc3339());
        let alert = if now >= s.start {
            (now < s.start + START_GRACE).then(|| ShiftAlert {
                key: format!("{key}:start"),
                title: format!("On call now: {}", s.name),
                body: span(s),
                url: s.url.clone(),
            })
        } else {
            (lead_mins > 0 && now >= s.start - lead).then(|| {
                let mins = (s.start - now).num_minutes().max(1);
                ShiftAlert {
                    key: format!("{key}:soon"),
                    title: format!("On call in {mins} min: {}", s.name),
                    body: span(s),
                    url: s.url.clone(),
                }
            })
        };
        if let Some(a) = alert.filter(|a| out.iter().all(|o| o.key != a.key)) {
            out.push(a);
        }
    }
    out
}

/// "09:00 to 17:00, level 1", in local time.
fn span(s: &OnCallShift) -> String {
    let local = |t: Timestamp| {
        t.with_timezone(&chrono::Local)
            .format("%a %H:%M")
            .to_string()
    };
    let end = s.end.map_or_else(|| "open-ended".to_owned(), local);
    format!(
        "{} to {end}, escalation level {}",
        local(s.start),
        s.escalation_level
    )
}

impl State {
    /// The shift I am on at `now`, the first to be called when there are more.
    pub(crate) fn on_call(&self, now: Timestamp) -> Option<OnCall> {
        let on = |s: &&OnCallShift| s.start <= now && s.end.is_none_or(|e| e > now);
        let s = (self.shifts.iter().filter(on)).min_by_key(|s| s.escalation_level)?;
        Some(OnCall {
            name: s.name.clone(),
            escalation_level: s.escalation_level,
            until: s.end,
        })
    }

    /// Tells the window when a shift of mine starts or ends.
    pub(crate) fn note_on_call(&mut self, now: Timestamp) {
        let on = self.on_call(now);
        if self.was_on_call != on {
            self.was_on_call = on;
            let e = Event::changed(Topic::Integrations, vec![]);
            self.out.events.push(e);
        }
    }

    /// A shift read's outcome. A failure raises one integration problem until a read works.
    pub(crate) fn on_shifts(&mut self, polled: ShiftsPolled, now: Timestamp) {
        match polled {
            Ok(list) => {
                self.shifts = list;
                let mut any = false;
                for n in self
                    .notifications
                    .iter_mut()
                    .filter(|n| n.dedupe_key == PROBLEM && n.resolved_at.is_none())
                {
                    n.resolved_at = Some(now);
                    self.out.changes.push(Change::Notification(n.clone()));
                    any = true;
                }
                if any {
                    self.out.events.push(Event::NotificationsChanged);
                }
            }
            Err(e) => {
                tracing::warn!("PagerDuty on-call read failed: {e}");
                self.notify(
                    NotificationKind::IntegrationProblem,
                    "PagerDuty: could not read your on-call shifts".into(),
                    e,
                    None,
                    Vec::new(),
                    PROBLEM.into(),
                    now,
                );
            }
        }
    }

    /// Raises the shift alerts due at `now`; each dedupe key fires once, across restarts too.
    pub(crate) fn check_shifts(&mut self, cfg: &PagerDutyConfig, now: Timestamp) {
        for a in due(&self.shifts, cfg.shift_lead_mins, now) {
            let target = (!a.url.is_empty()).then(|| EntityRef::Url(a.url.clone()));
            let actions = target.iter().cloned().map(open_action).collect();
            self.notify(
                NotificationKind::OnCallShift,
                a.title,
                a.body,
                target,
                actions,
                a.key,
                now,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use pabrica_config::Config;
    use pabrica_integrations::pagerduty::{IncidentQuery, PdUser};

    use super::*;

    fn at(hm: &str) -> Timestamp {
        format!("2026-12-22T{hm}:00Z").parse().unwrap()
    }

    fn shift(id: &str, start: &str, end: &str) -> OnCallShift {
        OnCallShift {
            schedule_id: id.into(),
            name: format!("{id} primary"),
            escalation_level: 1,
            start: at(start),
            end: Some(at(end)),
            url: format!("https://acme.pagerduty.com/schedules/{id}"),
        }
    }

    fn titles(v: &[ShiftAlert]) -> Vec<&str> {
        v.iter().map(|a| a.title.as_str()).collect()
    }

    #[test]
    fn i_am_on_call_from_the_start_of_a_shift_to_its_end() {
        let mut st = State::new(
            crate::Loaded::default(),
            &pabrica_config::Config::default(),
            at("00:00"),
        );
        let mut second = shift("PSCH2", "08:00", "20:00");
        second.escalation_level = 2;
        st.shifts = vec![second, shift("PSCH1", "09:00", "17:00")];
        let mut told = |time: &str| {
            st.out.events.clear();
            st.note_on_call(at(time));
            (st.on_call(at(time)).map(|c| c.name), st.out.events.len())
        };
        let on = |n: &str| Some(format!("{n} primary"));
        assert_eq!(told("07:59"), (None, 0));
        assert_eq!(told("08:00"), (on("PSCH2"), 1));
        assert_eq!(told("08:30"), (on("PSCH2"), 0), "nothing new to tell");
        assert_eq!(told("09:00"), (on("PSCH1"), 1), "level 1 is called first");
        assert_eq!(told("17:00"), (on("PSCH2"), 1));
        assert_eq!(told("20:00"), (None, 1));
    }

    #[test]
    fn alerts_come_lead_minutes_before_and_at_the_start() {
        let s = [shift("PSCH1", "09:00", "17:00")];
        assert!(due(&s, 15, at("08:44")).is_empty());
        assert_eq!(
            titles(&due(&s, 15, at("08:45"))),
            ["On call in 15 min: PSCH1 primary"]
        );
        assert_eq!(
            titles(&due(&s, 15, at("09:00"))),
            ["On call now: PSCH1 primary"]
        );
        assert_eq!(due(&s, 15, at("09:29")).len(), 1);
        // Opened long after the start: no late alert.
        assert!(due(&s, 15, at("09:30")).is_empty());
        // Lead 0: only the start.
        assert!(due(&s, 0, at("08:59")).is_empty());
    }

    #[test]
    fn a_carried_on_shift_and_a_second_level_do_not_alert_again() {
        let mut level2 = shift("PSCH1", "09:00", "17:00");
        level2.escalation_level = 2;
        let s = [
            shift("PSCH1", "01:00", "09:00"),
            shift("PSCH1", "09:00", "17:00"),
            level2,
            shift("PSCH2", "09:00", "10:00"),
        ];
        assert_eq!(
            titles(&due(&s, 15, at("09:00"))),
            ["On call now: PSCH2 primary"]
        );
    }

    #[test]
    fn each_alert_notifies_once_and_a_failed_read_is_one_problem() {
        let mut st = State::new(Default::default(), &Config::default(), at("08:00"));
        let cfg = PagerDutyConfig::default();
        st.on_shifts(Ok(vec![shift("PSCH1", "09:00", "17:00")]), at("08:00"));
        for t in ["08:45", "08:50", "09:00", "09:05"] {
            st.check_shifts(&cfg, at(t));
        }
        let notes: Vec<&Notification> = st
            .notifications
            .iter()
            .filter(|n| n.kind == NotificationKind::OnCallShift)
            .collect();
        assert_eq!(notes.len(), 2);
        let url = EntityRef::Url("https://acme.pagerduty.com/schedules/PSCH1".into());
        assert_eq!(notes[1].target, Some(url));
        let open = |st: &State| {
            st.notifications
                .iter()
                .filter(|n| n.dedupe_key == PROBLEM && n.resolved_at.is_none())
                .count()
        };
        st.on_shifts(Err("PagerDuty refused the token".into()), at("09:10"));
        st.on_shifts(Err("PagerDuty refused the token".into()), at("09:15"));
        assert_eq!(open(&st), 1);
        // A failed read keeps the shifts it had.
        assert_eq!(st.shifts.len(), 1);
        st.on_shifts(Ok(vec![]), at("09:20"));
        assert_eq!(open(&st), 0);
    }

    struct Fake {
        owner: TokenOwner,
        asked: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl IncidentSource for Fake {
        async fn open_incidents(&self, _q: &IncidentQuery) -> Result<Vec<Incident>, PdError> {
            Ok(Vec::new())
        }
        async fn incident(&self, id: &str) -> Result<Incident, PdError> {
            Err(PdError::Other(id.into()))
        }
        async fn set_status(
            &self,
            id: &str,
            _s: IncidentStatus,
            _f: Option<&str>,
        ) -> Result<Incident, PdError> {
            Err(PdError::Other(id.into()))
        }
        async fn owner(&self) -> Result<TokenOwner, PdError> {
            self.asked.lock().unwrap().push("owner".into());
            Ok(self.owner.clone())
        }
        async fn user_by_email(&self, email: &str) -> Result<Option<PdUser>, PdError> {
            self.asked.lock().unwrap().push(email.into());
            Ok((email == "sam@acme.test").then(|| PdUser {
                id: "PUSR9".into(),
                name: "Sam".into(),
                email: email.into(),
            }))
        }
    }

    #[tokio::test]
    async fn the_watched_user_is_the_setting_the_token_user_or_the_from_email() {
        let account = Fake {
            owner: TokenOwner::Account,
            asked: Mutex::new(Vec::new()),
        };
        let mut cache = None;
        let mut cfg = PagerDutyConfig {
            user_id: Some(" PUSR1 ".into()),
            ..Default::default()
        };
        let got = watched_user(&account, &cfg, &mut cache).await.unwrap();
        assert_eq!(got.as_deref(), Some("PUSR1"));
        assert!(account.asked.lock().unwrap().is_empty());
        // An account key with no email watches nobody, without an error.
        cfg.user_id = None;
        assert_eq!(
            watched_user(&account, &cfg, &mut cache).await.unwrap(),
            None
        );
        cfg.from_email = Some("sam@acme.test".into());
        let got = watched_user(&account, &cfg, &mut cache).await.unwrap();
        assert_eq!(got.as_deref(), Some("PUSR9"));
        // Cached while the email stays the same.
        let asked = account.asked.lock().unwrap().len();
        watched_user(&account, &cfg, &mut cache).await.unwrap();
        assert_eq!(account.asked.lock().unwrap().len(), asked);
        cfg.from_email = Some("nobody@acme.test".into());
        assert!(watched_user(&account, &cfg, &mut cache).await.is_err());
        let user = Fake {
            owner: TokenOwner::User(PdUser {
                id: "PUSR2".into(),
                name: "Me".into(),
                email: "me@acme.test".into(),
            }),
            asked: Mutex::new(Vec::new()),
        };
        let got = watched_user(&user, &cfg, &mut None).await.unwrap();
        assert_eq!(got.as_deref(), Some("PUSR2"));
    }
}
