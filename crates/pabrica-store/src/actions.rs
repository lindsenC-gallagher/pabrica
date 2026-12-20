//! The append-only action log, for analysis (later.md "Record every action").

use pabrica_core::{ActionFilter, ActionRecord};
use rusqlite::types::Value;

use crate::sqlite::{ms, to_json};
use crate::{Store, StoreError};

impl Store {
    /// Appends `a` and returns its id.
    pub fn add_action(&self, a: &ActionRecord) -> Result<i64, StoreError> {
        let json = to_json(a)?;
        self.write(|tx| {
            tx.execute(
                "INSERT INTO actions(at, actor, kind, name, data) VALUES (?1, ?2, ?3, ?4, ?5)",
                (ms(a.at), a.actor.kind(), a.kind.as_str(), &a.name, json),
            )?;
            Ok(tx.last_insert_rowid())
        })
    }

    /// Appends `a` on a fresh connection to the database at `db`, for a panic hook: the shared
    /// connection may be locked by the thread that panicked.
    pub fn append_action_to(db: &std::path::Path, a: &ActionRecord) -> Result<(), StoreError> {
        let conn = rusqlite::Connection::open(db)?;
        conn.busy_timeout(std::time::Duration::from_secs(2))?;
        conn.execute(
            "INSERT INTO actions(at, actor, kind, name, data) VALUES (?1, ?2, ?3, ?4, ?5)",
            (
                ms(a.at),
                a.actor.kind(),
                a.kind.as_str(),
                &a.name,
                to_json(a)?,
            ),
        )?;
        Ok(())
    }

    /// Actions matching `f`, newest first, with their ids.
    pub fn actions(&self, f: &ActionFilter) -> Result<Vec<ActionRecord>, StoreError> {
        let mut sql = String::from("SELECT id, data FROM actions WHERE 1=1");
        let mut params: Vec<Value> = Vec::new();
        let mut and = |clause: &str, v: Value| {
            params.push(v);
            sql.push_str(&format!(" AND {clause} ?{}", params.len()));
        };
        if let Some(t) = f.since {
            and("at >=", Value::Integer(ms(t)));
        }
        if let Some(t) = f.until {
            and("at <", Value::Integer(ms(t)));
        }
        if let Some(a) = &f.actor {
            and("actor =", Value::Text(a.clone()));
        }
        if let Some(k) = f.kind {
            and("kind =", Value::Text(k.as_str().to_owned()));
        }
        if let Some(n) = &f.name {
            and("name =", Value::Text(n.clone()));
        }
        sql.push_str(" ORDER BY at DESC, id DESC");
        if f.limit > 0 {
            sql.push_str(&format!(" LIMIT {}", f.limit));
        }
        self.read(|c| {
            let mut st = c.prepare(&sql)?;
            let rows = st.query_map(rusqlite::params_from_iter(params), |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?;
            rows.map(|row| {
                let (id, json) = row?;
                let mut a: ActionRecord = serde_json::from_str(&json)?;
                a.id = id;
                Ok(a)
            })
            .collect()
        })
    }
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, Utc};
    use pabrica_core::{ActionFilter, ActionKind, ActionRecord, Actor, AgentId, SessionId};

    use crate::Store;

    fn action(actor: Actor, kind: ActionKind, name: &str, secs: i64) -> ActionRecord {
        ActionRecord {
            id: 0,
            at: Utc::now() + Duration::seconds(secs),
            actor,
            kind,
            name: name.into(),
            target: Some("T1".into()),
            error: None,
            payload: serde_json::json!({"x": 1}),
        }
    }

    #[test]
    fn actions_append_and_filter_newest_first() {
        let s = Store::open_in_memory().unwrap();
        let agent = Actor::Agent {
            agent: AgentId("developer".into()),
            session: SessionId("s1".into()),
        };
        let a = action(Actor::Me, ActionKind::TaskMove, "task.move", 0);
        let b = action(agent, ActionKind::Command, "task.complete", 10);
        let c = action(Actor::Me, ActionKind::Navigation, "app.screen_set", 20);
        let ids: Vec<i64> = [&a, &b, &c]
            .iter()
            .map(|x| s.add_action(x).unwrap())
            .collect();

        let all = s.actions(&ActionFilter::default()).unwrap();
        assert_eq!(
            all.iter().map(|x| x.id).collect::<Vec<_>>(),
            [ids[2], ids[1], ids[0]]
        );
        assert_eq!(all[2].name, "task.move");

        let mine = ActionFilter {
            actor: Some("me".into()),
            ..Default::default()
        };
        assert_eq!(s.actions(&mine).unwrap().len(), 2);
        let moves = ActionFilter {
            kind: Some(ActionKind::TaskMove),
            ..Default::default()
        };
        assert_eq!(s.actions(&moves).unwrap()[0].name, "task.move");
        let recent = ActionFilter {
            since: Some(b.at),
            limit: 1,
            ..Default::default()
        };
        assert_eq!(s.actions(&recent).unwrap()[0].name, "app.screen_set");
        let named = ActionFilter {
            name: Some("task.complete".into()),
            until: Some(c.at),
            limit: 0,
            ..Default::default()
        };
        assert_eq!(s.actions(&named).unwrap()[0].actor.kind(), "agent");
    }

    #[test]
    fn a_panic_record_lands_on_a_second_connection() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("p.db");
        let s = Store::open(&db).unwrap();
        let a = action(Actor::System, ActionKind::Lifecycle, "app.panic", 0);
        Store::append_action_to(&db, &a).unwrap();
        assert_eq!(
            s.actions(&ActionFilter::default()).unwrap()[0].name,
            "app.panic"
        );
    }
}
