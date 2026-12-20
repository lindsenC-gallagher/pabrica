//! Numbers rows and tasks for their short refs (`R7`, `T42`) and keeps the counters.

use pabrica_core::*;

use crate::persist::Change;
use crate::state::{State, kv};

impl State {
    /// Numbers rows and tasks saved before short refs existed, in creation order.
    pub(crate) fn number_unnumbered(&mut self) {
        let (last, rows, tasks) = backfill_seqs(&mut self.rows, &mut self.tasks, self.ref_counters);
        for r in self.rows.iter().filter(|r| rows.contains(&r.id)) {
            self.out.changes.push(Change::Row(r.clone()));
        }
        for t in self.tasks.iter().filter(|t| tasks.contains(&t.id)) {
            self.out.changes.push(Change::Task(t.clone()));
        }
        if last != self.ref_counters {
            self.ref_counters = last;
            self.save_ref_counters();
        }
    }

    pub(crate) fn next_row_seq(&mut self) -> u64 {
        self.ref_counters.0 += 1;
        self.save_ref_counters();
        self.ref_counters.0
    }

    pub(crate) fn number_tasks(&mut self, tasks: &mut [Task]) {
        for t in tasks {
            self.ref_counters.1 += 1;
            t.seq = self.ref_counters.1;
        }
        self.save_ref_counters();
    }

    fn save_ref_counters(&mut self) {
        let v = serde_json::to_value(self.ref_counters).unwrap_or_default();
        self.kv(kv::REF_COUNTERS, v);
    }

    /// Swaps `R<n>`/`T<n>` in the command's id params for full ids.
    pub(crate) fn resolve_short_refs(&self, cmd: Command) -> Result<Command, EngineError> {
        resolve_short_refs(cmd, &self.rows, &self.tasks)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::{Duration, TimeZone, Utc};
    use pabrica_config::Config;
    use pabrica_store::Store;

    use super::*;
    use crate::persist::{EngineStore, Loaded};
    use crate::{FakeClock, SqliteEngineStore};

    fn t0() -> Timestamp {
        Utc.with_ymd_and_hms(2026, 12, 1, 9, 0, 0).unwrap()
    }

    fn engine_store(store: &Store) -> SqliteEngineStore {
        SqliteEngineStore::new(store.clone(), Arc::new(FakeClock::new(t0())))
    }

    /// Opens the state on what the store holds, then saves what it changed.
    async fn reopen(store: &Store) -> State {
        let es = engine_store(store);
        let mut s = State::new(es.load().await.unwrap(), &Config::default(), t0());
        flush(&es, &mut s).await;
        s
    }

    async fn flush(es: &SqliteEngineStore, s: &mut State) {
        let changes = std::mem::take(&mut s.out.changes);
        es.apply(changes).await.unwrap();
    }

    /// Titles with their numbers, in number order.
    type Seqs = Vec<(String, u64)>;

    fn seqs(s: &State) -> (Seqs, Seqs) {
        let mut rows: Vec<_> = s.rows.iter().map(|r| (r.title.clone(), r.seq)).collect();
        let mut tasks: Vec<_> = s.tasks.iter().map(|t| (t.title.clone(), t.seq)).collect();
        rows.sort_by_key(|x| x.1);
        tasks.sort_by_key(|x| x.1);
        (rows, tasks)
    }

    #[tokio::test]
    async fn old_rows_and_tasks_are_numbered_in_creation_order_once() {
        let store = Store::open_in_memory().unwrap();
        let mut s = reopen(&store).await;
        let b = s.create_row(
            NewRow::new(RowKind::Personal, "b"),
            t0() + Duration::hours(1),
        );
        let a = s.create_row(NewRow::new(RowKind::Personal, "a"), t0());
        s.add_tasks(
            vec![NewTask::manual(b.clone(), "b1")],
            t0() + Duration::hours(2),
        );
        s.add_tasks(
            vec![NewTask::manual(a.clone(), "a1")],
            t0() + Duration::hours(1),
        );
        // Forget every number, as a database from before short refs would.
        let mut old = Loaded {
            rows: s.rows.clone(),
            tasks: s.tasks.clone(),
            ..Default::default()
        };
        old.rows.iter_mut().for_each(|r| r.seq = 0);
        old.tasks.iter_mut().for_each(|t| t.seq = 0);
        let mut s = State::new(old, &Config::default(), t0());
        let es = engine_store(&store);
        flush(&es, &mut s).await;
        let (rows, tasks) = seqs(&s);
        assert_eq!(rows, [("a".into(), 1), ("b".into(), 2)]);
        assert_eq!(tasks, [("a1".into(), 1), ("b1".into(), 2)]);
        assert_eq!(s.ref_counters, (2, 2));
        // Numbered rows stay as they are on the next start.
        let s = State::new(es.load().await.unwrap(), &Config::default(), t0());
        assert_eq!(seqs(&s), (rows, tasks));
        assert!(
            !s.out
                .changes
                .iter()
                .any(|c| matches!(c, Change::Row(_) | Change::Task(_)))
        );
    }

    #[tokio::test]
    async fn counters_only_go_up_and_survive_a_restart() {
        let store = Store::open_in_memory().unwrap();
        let mut s = reopen(&store).await;
        let r1 = s.create_row(NewRow::new(RowKind::Personal, "one"), t0());
        s.add_tasks(
            vec![NewTask::manual(r1.clone(), "x"), NewTask::manual(r1, "y")],
            t0(),
        );
        s.create_row(NewRow::new(RowKind::Personal, "two"), t0());
        let es = engine_store(&store);
        flush(&es, &mut s).await;
        assert_eq!(s.ref_counters, (2, 2));
        // A number handed out but never saved on a row is still never reused.
        es.apply(vec![Change::Kv(
            kv::REF_COUNTERS.into(),
            serde_json::json!([5, 9]),
        )])
        .await
        .unwrap();
        let mut s = reopen(&store).await;
        let r = s.create_row(NewRow::new(RowKind::Personal, "three"), t0());
        let t = s.add_tasks(vec![NewTask::manual(r.clone(), "z")], t0());
        assert_eq!(s.row(&r).unwrap().seq, 6);
        assert_eq!(s.task(&t[0]).unwrap().seq, 10);
        assert_eq!(s.row(&r).unwrap().short_ref(), "R6");
    }

    #[tokio::test]
    async fn resolves_refs_and_refuses_unknown_ones() {
        let store = Store::open_in_memory().unwrap();
        let mut s = reopen(&store).await;
        let r = s.create_row(NewRow::new(RowKind::Personal, "one"), t0());
        let t = s.add_tasks(vec![NewTask::manual(r.clone(), "x")], t0());
        let cmd = s
            .resolve_short_refs(Command::TaskMove {
                id: "T1".into(),
                to: TaskStatus::InProgress,
            })
            .unwrap();
        assert_eq!(
            cmd,
            Command::TaskMove {
                id: t[0].clone(),
                to: TaskStatus::InProgress
            }
        );
        let cmd = s.resolve_short_refs(Command::RowGet { id: "r1".into() });
        assert_eq!(cmd.unwrap(), Command::RowGet { id: r });
        let err = s
            .resolve_short_refs(Command::RowGet { id: "R2".into() })
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::NotFound);
    }
}
