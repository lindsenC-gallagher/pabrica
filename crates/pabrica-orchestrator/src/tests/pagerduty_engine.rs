//! Acknowledge and resolve through the engine, against a made-up PagerDuty.

use pabrica_integrations::pagerduty::PdError;

use super::*;

/// PagerDuty's side: a change shows in the list from the next poll on.
#[derive(Clone, Default)]
pub(super) struct Desk {
    list: Arc<Mutex<Vec<Incident>>>,
    changed: Arc<Mutex<Vec<(String, IncidentStatus)>>>,
    /// The next acknowledge or resolve fails with this.
    fails: Arc<Mutex<Option<PdError>>>,
    /// While a test has it, a poll that read its list does not answer.
    hold: Arc<tokio::sync::Mutex<()>>,
}

impl Desk {
    pub async fn poll(&self) -> Vec<Incident> {
        let list = {
            let mut list = self.list.lock().unwrap();
            for (id, status) in self.changed.lock().unwrap().drain(..) {
                for i in list.iter_mut().filter(|i| i.id == id) {
                    i.status = status;
                }
            }
            list.retain(|i| i.status != IncidentStatus::Resolved);
            list.clone()
        };
        let _held = self.hold.lock().await;
        list
    }

    pub fn set(&self, id: &str, status: IncidentStatus) -> Result<Incident, PdError> {
        if let Some(e) = self.fails.lock().unwrap().take() {
            return Err(e);
        }
        let list = self.list.lock().unwrap();
        let mut found = (list.iter().find(|i| i.id == id).cloned())
            .ok_or_else(|| PdError::Other(format!("no {id}")))?;
        self.changed.lock().unwrap().push((id.into(), status));
        found.status = status;
        Ok(found)
    }
}

fn incident(id: &str) -> Incident {
    Incident {
        id: id.into(),
        number: 42,
        title: "Checkout 5xx".into(),
        status: IncidentStatus::Triggered,
        urgency: IncidentUrgency::High,
        service: IncidentService {
            id: "PSVC1".into(),
            name: "checkout-api".into(),
        },
        url: format!("https://acme.pagerduty.com/incidents/{id}"),
        created_at: chrono::DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
        assignees: vec![],
    }
}

/// The engine's list, as the window reads it.
async fn listed(h: &H) -> Vec<(String, IncidentStatus)> {
    let Reply::Incidents(l) = h.call(Command::IncidentList).await else {
        panic!("no list")
    };
    let mut l: Vec<_> = l.into_iter().map(|i| (i.id, i.status)).collect();
    l.sort_by(|a, b| a.0.cmp(&b.0));
    l
}

async fn next_poll(h: &H) {
    h.clock.advance(chrono::Duration::seconds(61));
    h.call(Command::Demo(DemoCommand::Tick)).await;
}

fn polls(h: &H) -> usize {
    h.connector.1.load(std::sync::atomic::Ordering::SeqCst)
}

/// An engine that follows Q1 and Q2.
async fn on_call() -> H {
    let mut cfg = config();
    cfg.pagerduty.enabled = true;
    cfg.pagerduty.poll_secs = 60;
    let h = H::demo(cfg);
    *h.connector.2.list.lock().unwrap() = vec![incident("Q1"), incident("Q2")];
    h.secrets
        .set(&pabrica_config::pagerduty_secret(), "token")
        .unwrap();
    next_poll(&h).await;
    h.until(|| async { listed(&h).await.len() == 2 }).await;
    h
}

fn set(id: &str, status: IncidentStatus) -> Command {
    Command::IncidentSetStatus {
        id: id.into(),
        status,
    }
}

#[tokio::test]
async fn the_list_has_my_change_as_soon_as_the_reply_is_there() {
    use IncidentStatus::*;
    let h = on_call().await;
    // No poll answers from here on.
    let held = h.connector.2.hold.clone().lock_owned().await;
    h.call(set("Q1", Acknowledged)).await;
    let q = |id: &str, s| (id.to_owned(), s);
    assert_eq!(
        listed(&h).await,
        [q("Q1", Acknowledged), q("Q2", Triggered)]
    );
    h.call(set("Q1", Resolved)).await;
    assert_eq!(listed(&h).await, [q("Q2", Triggered)]);
    drop(held);
}

#[tokio::test]
async fn a_poll_from_before_my_change_does_not_bring_the_old_status_back() {
    let h = on_call().await;
    let held = h.connector.2.hold.clone().lock_owned().await;
    let before = polls(&h);
    next_poll(&h).await;
    h.until(|| async { polls(&h) == before + 1 }).await;
    // That poll has the old list and did not answer yet.
    h.call(set("Q1", IncidentStatus::Resolved)).await;
    drop(held);
    h.until(|| async { polls(&h) == before + 2 }).await;
    for _ in 0..20 {
        let l = listed(&h).await;
        assert!(l.iter().all(|(id, _)| id != "Q1"), "{l:?}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let notes = h.notifications().await;
    let of_q1 = notes.iter().filter(|n| n.dedupe_key == "incident:Q1");
    assert_eq!(of_q1.count(), 1, "no second notification for it");
}

#[tokio::test]
async fn a_refusal_says_so_and_no_answer_says_it_may_have_been_done() {
    let h = on_call().await;
    let mut say = Vec::new();
    for e in [
        PdError::Status {
            status: 400,
            message: "Requester User Not Found".into(),
        },
        PdError::Other("request failed: operation timed out".into()),
    ] {
        *h.connector.2.fails.lock().unwrap() = Some(e);
        let before = polls(&h);
        let c = set("Q1", IncidentStatus::Resolved);
        let e = h.engine.call(c).await.unwrap_err();
        assert_eq!(
            listed(&h).await.len(),
            2,
            "nothing is known to have changed"
        );
        say.push(e.message);
        if say.len() == 2 {
            h.until(|| async { polls(&h) > before }).await;
        }
    }
    assert!(say[0].contains("Requester User Not Found"), "{say:?}");
    assert!(!say[0].contains("may still"), "{say:?}");
    assert!(say[1].contains("may still have done this"), "{say:?}");
}
