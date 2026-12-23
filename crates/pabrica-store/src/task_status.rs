//! Task status history, for the row Timeline.

use pabrica_core::{RowId, TaskStatusChange};

use crate::sqlite::{ms, query_all, to_json};
use crate::{Store, StoreError};

impl Store {
    pub fn add_task_status(&self, c: &TaskStatusChange) -> Result<(), StoreError> {
        let json = to_json(c)?;
        self.write(|tx| {
            tx.execute(
                "INSERT INTO task_status(row_id, task_id, at, data) VALUES (?1, ?2, ?3, ?4)",
                (c.row_id.0.as_str(), c.task_id.0.as_str(), ms(c.at), json),
            )?;
            Ok(())
        })
    }

    /// One row's changes, oldest first.
    pub fn task_status_for_row(&self, row: &RowId) -> Result<Vec<TaskStatusChange>, StoreError> {
        self.read(|c| {
            query_all(
                c,
                "SELECT data FROM task_status WHERE row_id = ?1 ORDER BY at, id",
                [row.0.as_str()],
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use pabrica_core::fixtures::FakeState;
    use pabrica_core::{TaskStatus, TaskStatusChange};

    use crate::Store;

    #[test]
    fn task_status_changes_round_trip_per_row_and_go_with_the_row() {
        let s = Store::open_in_memory().unwrap();
        let state = FakeState::sample();
        let row = &state.rows[0];
        let task = state.tasks.iter().find(|t| t.row_id == row.id).unwrap();
        s.upsert_row(row).unwrap();
        let change = |from, to, secs| TaskStatusChange {
            task_id: task.id.clone(),
            row_id: row.id.clone(),
            from,
            to,
            at: row.created_at + chrono::Duration::seconds(secs),
            by: "developer".into(),
            why: None,
        };
        let later = change(TaskStatus::InProgress, TaskStatus::Closed, 20);
        let first = change(TaskStatus::Waiting, TaskStatus::InProgress, 10);
        s.add_task_status(&later).unwrap();
        s.add_task_status(&first).unwrap();
        assert_eq!(s.task_status_for_row(&row.id).unwrap(), [first, later]);
        s.delete_row(&row.id).unwrap();
        assert!(s.task_status_for_row(&row.id).unwrap().is_empty());
    }
}
