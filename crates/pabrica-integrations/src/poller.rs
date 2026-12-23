//! One poll loop per provider: intervals, jitter, backoff and quota awareness. Owned by stream S3.
//!
//! The loop calls [`Provider::poll`] and sends a [`PollUpdate`] per round on a channel. The
//! provider keeps its own snapshots (see `SnapshotStore`); the engine dedupes events by key.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use pabrica_core::{
    HealthState, IntegrationEvent, IntegrationHealth, ProviderId, RateState, Timestamp,
};
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;

use crate::http::fraction;
use crate::provider::{Provider, ProviderError, Tracked};

#[derive(Clone, Debug, PartialEq)]
pub struct PollerConfig {
    /// The base interval; rows in flight poll at this rate.
    pub interval: Duration,
    /// Ceiling for error backoff and quota slow-down.
    pub max_interval: Duration,
    /// Spread each wait by up to this fraction either way, so providers never sync up.
    pub jitter: f64,
}

impl Default for PollerConfig {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(60),
            max_interval: Duration::from_secs(15 * 60),
            jitter: 0.1,
        }
    }
}

/// The result of one round.
#[derive(Clone, Debug, PartialEq)]
pub struct PollUpdate {
    pub provider: ProviderId,
    pub events: Vec<IntegrationEvent>,
    pub polled: Vec<(Timestamp, pabrica_core::PrSnapshot)>,
    pub health: IntegrationHealth,
}

/// How much quota is left, by the spec's thresholds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quota {
    Normal,
    /// Under 20%: intervals double.
    Low,
    /// Under 5%: only rows in flight are polled.
    Critical,
}

pub fn quota(rate: &RateState) -> Quota {
    match fraction(rate) {
        f if f < 0.05 => Quota::Critical,
        f if f < 0.20 => Quota::Low,
        _ => Quota::Normal,
    }
}

/// What a round should poll: cold PRs are dropped when quota is critical.
pub fn scope(tracked: &Tracked, rate: &RateState) -> Tracked {
    let mut t = tracked.clone();
    if quota(rate) == Quota::Critical {
        t.cold_prs.clear();
    }
    t
}

/// The wait before the next round. Pure, so it is tested without a clock.
///
/// `failures` is the count of failed rounds in a row; `jitter_unit` is in -1.0..=1.0.
pub fn next_delay(
    cfg: &PollerConfig,
    rate: &RateState,
    failures: u32,
    now: Timestamp,
    jitter_unit: f64,
) -> Duration {
    if let Some(until) = rate.paused_until.filter(|t| *t > now) {
        let wait = (until - now).to_std().unwrap_or_default();
        // A pause is the server's instruction: honour it exactly, plus a second of slack.
        return wait + Duration::from_secs(1);
    }
    let mut d = cfg.interval;
    if quota(rate) != Quota::Normal {
        d *= 2;
    }
    d = d.saturating_mul(1 << failures.min(10));
    d = d.min(cfg.max_interval);
    let spread = d.as_secs_f64() * cfg.jitter * jitter_unit.clamp(-1.0, 1.0);
    Duration::from_secs_f64((d.as_secs_f64() + spread).max(1.0))
}

pub fn health_state(err: Option<&ProviderError>) -> HealthState {
    match err {
        None => HealthState::Connected,
        Some(ProviderError::Auth) => HealthState::AuthFailed,
        Some(ProviderError::RateLimited) => HealthState::RateLimited,
        Some(_) => HealthState::Unreachable,
    }
}

/// A running poll loop. Dropping it stops the loop.
pub struct PollerHandle {
    kick: Arc<Notify>,
    task: JoinHandle<()>,
}

impl PollerHandle {
    /// Polls now instead of waiting out the interval (`r` on a row).
    pub fn refresh_now(&self) {
        self.kick.notify_one();
    }

    pub fn is_running(&self) -> bool {
        !self.task.is_finished()
    }
}

impl Drop for PollerHandle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Starts the loop on the current tokio runtime. It ends when `out` has no receiver.
pub fn spawn(
    provider: Arc<dyn Provider>,
    cfg: PollerConfig,
    tracked: watch::Receiver<Tracked>,
    out: flume::Sender<PollUpdate>,
) -> PollerHandle {
    spawn_reporting(provider, cfg, tracked, out, None)
}

/// As [`spawn`], and also says what each round polls as it starts; its `PollUpdate` ends it.
pub fn spawn_reporting(
    provider: Arc<dyn Provider>,
    cfg: PollerConfig,
    tracked: watch::Receiver<Tracked>,
    out: flume::Sender<PollUpdate>,
    started: Option<flume::Sender<(ProviderId, Tracked)>>,
) -> PollerHandle {
    let kick = Arc::new(Notify::new());
    let task = tokio::spawn(run(provider, cfg, tracked, out, started, kick.clone()));
    PollerHandle { kick, task }
}

async fn run(
    provider: Arc<dyn Provider>,
    cfg: PollerConfig,
    tracked: watch::Receiver<Tracked>,
    out: flume::Sender<PollUpdate>,
    started: Option<flume::Sender<(ProviderId, Tracked)>>,
    kick: Arc<Notify>,
) {
    let id = provider.id();
    let mut failures = 0u32;
    let mut rng = Jitter::seeded(&id);
    loop {
        let round = scope(&tracked.borrow(), &provider.rate());
        if let Some(tx) = &started {
            let _ = tx.send((id.clone(), round.clone()));
        }
        let result = provider.poll(&round).await;
        let rate = provider.rate();
        let now = Utc::now();
        let (events, err) = match result {
            Ok(evs) => (evs, None),
            Err(e) => (Vec::new(), Some(e)),
        };
        if let Some(e) = &err {
            tracing::warn!(provider = %id, error = %e, "poll failed");
        }
        failures = if err.is_some() { failures + 1 } else { 0 };
        let update = PollUpdate {
            provider: id.clone(),
            events,
            polled: provider.take_polled(),
            health: IntegrationHealth {
                id: id.clone(),
                state: health_state(err.as_ref()),
                identity: None,
                last_poll: Some(now),
                rate: Some(rate.clone()),
                message: err.as_ref().map(ToString::to_string),
            },
        };
        if out.send_async(update).await.is_err() {
            return;
        }
        // Auth failures wait the longest: polling cannot help until the token is fixed.
        let failures_for_delay = match err {
            Some(ProviderError::Auth) => 31,
            _ => failures,
        };
        let delay = next_delay(&cfg, &rate, failures_for_delay, now, rng.unit());
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = kick.notified() => {}
        }
    }
}

/// A tiny xorshift: jitter needs spread, not quality.
struct Jitter(u64);

impl Jitter {
    fn seeded(id: &ProviderId) -> Self {
        let time = Utc::now().timestamp_nanos_opt().unwrap_or_default() as u64;
        let name = id.0.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
        });
        Self((time ^ name) | 1)
    }

    /// A value in -1.0..=1.0.
    fn unit(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 as f64 / u64::MAX as f64) * 2.0 - 1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use pabrica_core::{Identity, PrDetail, PrRef, RemoteHit, WorkItemDetail, WorkItemRef};
    use std::sync::Mutex;

    use crate::provider::ProviderAction;

    fn rate(remaining: u32, limit: u32) -> RateState {
        RateState {
            remaining: Some(remaining),
            limit: Some(limit),
            ..Default::default()
        }
    }

    fn cfg() -> PollerConfig {
        PollerConfig {
            jitter: 0.0,
            ..Default::default()
        }
    }

    #[test]
    fn low_quota_doubles_the_interval() {
        let now = Utc::now();
        assert_eq!(
            next_delay(&cfg(), &rate(4000, 5000), 0, now, 0.0),
            Duration::from_secs(60)
        );
        assert_eq!(
            next_delay(&cfg(), &rate(900, 5000), 0, now, 0.0),
            Duration::from_secs(120)
        );
        assert_eq!(quota(&rate(200, 5000)), Quota::Critical);
        assert_eq!(quota(&RateState::default()), Quota::Normal);
    }

    #[test]
    fn critical_quota_polls_only_hot_prs() {
        let pr = |n| PrRef {
            provider: "github:github.com".into(),
            repo: "o/r".into(),
            number: n,
        };
        let t = Tracked {
            hot_prs: vec![pr(1)],
            cold_prs: vec![pr(2)],
            work_items: vec![],
            issues: vec![],
        };
        assert_eq!(scope(&t, &rate(4000, 5000)), t);
        let s = scope(&t, &rate(100, 5000));
        assert_eq!(s.hot_prs, vec![pr(1)]);
        assert!(s.cold_prs.is_empty());
    }

    #[test]
    fn retry_after_pause_is_honoured() {
        let now = Utc::now();
        let mut r = rate(4000, 5000);
        r.paused_until = Some(now + chrono::Duration::seconds(300));
        assert_eq!(
            next_delay(&cfg(), &r, 0, now, 0.0),
            Duration::from_secs(301)
        );
        r.paused_until = Some(now - chrono::Duration::seconds(5));
        assert_eq!(next_delay(&cfg(), &r, 0, now, 0.0), Duration::from_secs(60));
    }

    #[test]
    fn failures_back_off_up_to_the_ceiling() {
        let now = Utc::now();
        let r = RateState::default();
        assert_eq!(
            next_delay(&cfg(), &r, 1, now, 0.0),
            Duration::from_secs(120)
        );
        assert_eq!(
            next_delay(&cfg(), &r, 3, now, 0.0),
            Duration::from_secs(480)
        );
        assert_eq!(
            next_delay(&cfg(), &r, 40, now, 0.0),
            Duration::from_secs(900)
        );
    }

    #[test]
    fn jitter_stays_inside_its_band() {
        let c = PollerConfig::default();
        let now = Utc::now();
        let r = RateState::default();
        assert_eq!(next_delay(&c, &r, 0, now, 1.0), Duration::from_secs(66));
        assert_eq!(next_delay(&c, &r, 0, now, -1.0), Duration::from_secs(54));
        let mut j = Jitter::seeded(&"github:github.com".into());
        for _ in 0..1000 {
            let u = j.unit();
            assert!((-1.0..=1.0).contains(&u));
        }
    }

    struct FakeProvider {
        polls: Mutex<Vec<Tracked>>,
        fail: Mutex<Option<ProviderError>>,
    }

    #[async_trait]
    impl Provider for FakeProvider {
        fn id(&self) -> ProviderId {
            "fake:one".into()
        }
        async fn identity(&self) -> Result<Identity, ProviderError> {
            Err(ProviderError::Unsupported)
        }
        async fn poll(&self, tracked: &Tracked) -> Result<Vec<IntegrationEvent>, ProviderError> {
            self.polls.lock().unwrap().push(tracked.clone());
            if let Some(e) = self.fail.lock().unwrap().take() {
                return Err(e);
            }
            let ev = IntegrationEvent::new(
                pabrica_core::EntityRef::Url("u".into()),
                pabrica_core::EventKind::ReviewRequested,
                Utc::now(),
            );
            Ok(vec![ev])
        }
        async fn pr_detail(&self, _: &PrRef, _: bool) -> Result<PrDetail, ProviderError> {
            Err(ProviderError::Unsupported)
        }
        async fn work_item_detail(
            &self,
            _: &WorkItemRef,
            _: bool,
        ) -> Result<WorkItemDetail, ProviderError> {
            Err(ProviderError::Unsupported)
        }
        async fn search(&self, _: &str) -> Result<Vec<RemoteHit>, ProviderError> {
            Ok(vec![])
        }
        async fn act(&self, _: ProviderAction) -> Result<crate::ActOutcome, ProviderError> {
            Err(ProviderError::Unsupported)
        }
        fn rate(&self) -> RateState {
            RateState::default()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn loop_sends_updates_and_refresh_polls_at_once() {
        let fake = Arc::new(FakeProvider {
            polls: Mutex::new(vec![]),
            fail: Mutex::new(Some(ProviderError::Auth)),
        });
        let (_tx, rx) = watch::channel(Tracked::default());
        let (out, updates) = flume::unbounded();
        let handle = spawn(fake.clone(), PollerConfig::default(), rx, out);

        let first = updates.recv_async().await.unwrap();
        assert_eq!(first.health.state, HealthState::AuthFailed);
        assert!(first.events.is_empty());

        handle.refresh_now();
        let second = updates.recv_async().await.unwrap();
        assert_eq!(second.health.state, HealthState::Connected);
        assert_eq!(second.events.len(), 1);
        assert_eq!(fake.polls.lock().unwrap().len(), 2);

        drop(updates);
        handle.refresh_now();
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!handle.is_running(), "loop ends when nobody listens");
    }
}
