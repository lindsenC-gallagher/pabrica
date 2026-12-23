//! Writes the action log off the engine loop: records are buffered and saved in batches.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use pabrica_core::*;
use serde_json::{Value, json};

use crate::persist::{Change, EngineStore};

/// Records held before new ones are dropped and counted instead.
pub(crate) const CAPACITY: usize = 20_000;
/// A batch is written once it holds this many records, or `EVERY` after its first one.
const BATCH: usize = 200;
const EVERY: Duration = Duration::from_millis(250);
/// How long a run of counted events is summed before it becomes one record.
pub(crate) const COUNT_WINDOW: Duration = Duration::from_secs(1);

enum Msg {
    Record(ActionRecord),
    /// Adds `n` (and `bytes`) to the running total for this record's kind, name and target.
    Count {
        record: ActionRecord,
        n: u64,
        bytes: u64,
        window: Duration,
    },
    Flush(tokio::sync::oneshot::Sender<()>),
}

/// A cheap, cloneable handle; sending never blocks and never fails the caller.
#[derive(Clone)]
pub(crate) struct ActionSink {
    tx: flume::Sender<Msg>,
    dropped: Arc<AtomicU64>,
}

impl ActionSink {
    /// Starts the writer on the current tokio runtime.
    pub(crate) fn spawn(store: Arc<dyn EngineStore>) -> Self {
        let (tx, rx) = flume::bounded(CAPACITY);
        let dropped = Arc::new(AtomicU64::new(0));
        tokio::spawn(write_loop(rx, store, dropped.clone()));
        Self { tx, dropped }
    }

    pub(crate) fn record(&self, mut a: ActionRecord) {
        a.cut_urls();
        self.send(Msg::Record(a));
    }

    /// One more of a high-volume event, such as terminal output; summed per `window`.
    pub(crate) fn count(&self, record: ActionRecord, bytes: u64, window: Duration) {
        self.send(Msg::Count {
            record,
            n: 1,
            bytes,
            window,
        });
    }

    fn send(&self, m: Msg) {
        if self.tx.try_send(m).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Waits until everything sent so far is saved, so `actions.list` sees it.
    pub(crate) async fn flush(&self) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        if self.tx.send_async(Msg::Flush(tx)).await.is_ok() {
            let _ = tokio::time::timeout(Duration::from_secs(5), rx).await;
        }
    }
}

type CountKey = (ActionKind, String, Option<String>, &'static str);

struct Counted {
    record: ActionRecord,
    n: u64,
    bytes: u64,
    since: Instant,
    window: Duration,
}

impl Counted {
    fn into_record(self) -> ActionRecord {
        let mut a = self.record;
        let mut payload = match a.payload {
            Value::Object(o) => o,
            Value::Null => Default::default(),
            other => [("value".to_owned(), other)].into_iter().collect(),
        };
        payload.insert("count".into(), json!(self.n));
        if self.bytes > 0 {
            payload.insert("bytes".into(), json!(self.bytes));
        }
        a.payload = Value::Object(payload);
        a
    }
}

async fn write_loop(
    rx: flume::Receiver<Msg>,
    store: Arc<dyn EngineStore>,
    dropped: Arc<AtomicU64>,
) {
    let mut batch: Vec<ActionRecord> = Vec::new();
    let mut counts: HashMap<CountKey, Counted> = HashMap::new();
    let mut first: Option<Instant> = None;
    loop {
        let msg = match tokio::time::timeout(EVERY, rx.recv_async()).await {
            Ok(Ok(m)) => Some(m),
            Ok(Err(_)) => break,
            Err(_) => None,
        };
        let mut waiting = None;
        match msg {
            Some(Msg::Record(a)) => {
                first.get_or_insert_with(Instant::now);
                batch.push(a);
            }
            Some(Msg::Count {
                record,
                n,
                bytes,
                window,
            }) => {
                let key = (
                    record.kind,
                    record.name.clone(),
                    record.target.clone(),
                    record.actor.kind(),
                );
                let c = counts.entry(key).or_insert_with(|| Counted {
                    record,
                    n: 0,
                    bytes: 0,
                    since: Instant::now(),
                    window,
                });
                c.n += n;
                c.bytes += bytes;
            }
            Some(Msg::Flush(tx)) => waiting = Some(tx),
            None => {}
        }
        let now = Instant::now();
        let all = waiting.is_some();
        let due: Vec<CountKey> = counts
            .iter()
            .filter(|(_, c)| all || now.duration_since(c.since) >= c.window)
            .map(|(k, _)| k.clone())
            .collect();
        for k in due {
            if let Some(c) = counts.remove(&k) {
                first.get_or_insert(now);
                batch.push(c.into_record());
            }
        }
        let full = batch.len() >= BATCH || first.is_some_and(|f| now.duration_since(f) >= EVERY);
        if all || (full && !batch.is_empty()) {
            let lost = dropped.swap(0, Ordering::Relaxed);
            if lost > 0 {
                batch.push(dropped_record(lost));
            }
            write(&*store, std::mem::take(&mut batch)).await;
            first = None;
        }
        if let Some(tx) = waiting {
            let _ = tx.send(());
        }
    }
    let rest: Vec<ActionRecord> = counts.into_values().map(Counted::into_record).collect();
    batch.extend(rest);
    write(&*store, batch).await;
}

async fn write(store: &dyn EngineStore, batch: Vec<ActionRecord>) {
    if batch.is_empty() {
        return;
    }
    // Logging must never break the app: a failed write is only traced.
    if let Err(e) = store
        .apply(batch.into_iter().map(Change::Action).collect())
        .await
    {
        tracing::debug!("could not save the action log: {e}");
    }
}

fn dropped_record(n: u64) -> ActionRecord {
    ActionRecord {
        id: 0,
        at: chrono::Utc::now(),
        actor: Actor::System,
        kind: ActionKind::Lifecycle,
        name: "log.dropped".into(),
        target: None,
        error: None,
        payload: json!({ "count": n }),
    }
}

/// The keystore, with every read and write logged by key name. Values never reach the log.
pub(crate) struct LoggedSecrets {
    inner: Arc<dyn pabrica_config::SecretStore>,
    log: ActionSink,
    clock: Arc<dyn crate::Clock>,
}

impl LoggedSecrets {
    pub(crate) fn new(
        inner: Arc<dyn pabrica_config::SecretStore>,
        log: ActionSink,
        clock: Arc<dyn crate::Clock>,
    ) -> Self {
        Self { inner, log, clock }
    }

    fn note<T>(&self, op: &str, key: &SecretKey, r: &Result<T, pabrica_config::SecretError>) {
        let mut a = crate::actions::system(
            ActionKind::Secret,
            op,
            Some(key.0.clone()),
            Value::Null,
            self.clock.now(),
        );
        a.error = r.as_ref().err().map(|e| e.to_string());
        self.log.record(a);
    }
}

impl pabrica_config::SecretStore for LoggedSecrets {
    fn get(&self, key: &SecretKey) -> Result<Option<String>, pabrica_config::SecretError> {
        let r = self.inner.get(key);
        let mut a = crate::actions::system(
            ActionKind::Secret,
            "secret.read",
            Some(key.0.clone()),
            json!({ "found": matches!(r, Ok(Some(_))) }),
            self.clock.now(),
        );
        a.error = r.as_ref().err().map(|e| e.to_string());
        self.log.record(a);
        r
    }

    fn set(&self, key: &SecretKey, value: &str) -> Result<(), pabrica_config::SecretError> {
        let r = self.inner.set(key, value);
        self.note("secret.write", key, &r);
        r
    }

    fn delete(&self, key: &SecretKey) -> Result<(), pabrica_config::SecretError> {
        let r = self.inner.delete(key);
        self.note("secret.delete", key, &r);
        r
    }

    fn is_set(&self, key: &SecretKey) -> Result<bool, pabrica_config::SecretError> {
        let r = self.inner.is_set(key);
        self.note("secret.status", key, &r);
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persist::MemoryStore;

    fn rec(name: &str) -> ActionRecord {
        ActionRecord {
            id: 0,
            at: chrono::Utc::now(),
            actor: Actor::System,
            kind: ActionKind::Event,
            name: name.into(),
            target: Some("t1".into()),
            error: None,
            payload: Value::Null,
        }
    }

    #[tokio::test]
    async fn records_are_saved_in_a_batch_and_counts_are_summed() {
        let store = Arc::new(MemoryStore::new());
        let sink = ActionSink::spawn(store.clone());
        sink.record(rec("a"));
        for _ in 0..5 {
            sink.count(rec("terminal.output"), 10, Duration::from_secs(60));
        }
        sink.flush().await;
        let all = store.actions(&ActionFilter::default()).await.unwrap();
        assert_eq!(all.len(), 2);
        let summed = all.iter().find(|a| a.name == "terminal.output").unwrap();
        assert_eq!(summed.payload, json!({"count": 5, "bytes": 50}));
    }

    #[tokio::test]
    async fn an_overflow_is_counted_and_logged() {
        let store = Arc::new(MemoryStore::new());
        let sink = ActionSink::spawn(store.clone());
        sink.dropped.fetch_add(3, Ordering::Relaxed);
        sink.record(rec("a"));
        sink.flush().await;
        let all = store.actions(&ActionFilter::default()).await.unwrap();
        let lost = all.iter().find(|a| a.name == "log.dropped").unwrap();
        assert_eq!(lost.payload, json!({"count": 3}));
    }
}
