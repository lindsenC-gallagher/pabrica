//! What window deletes removed, kept in memory a short while so `trash.restore` can put it back
//! under the same ids. Nothing here is written to disk or logged.

use pabrica_core::*;

/// How long a deleted record stays restorable.
const KEEP_SECS: i64 = 10 * 60;
/// A secret value stays in memory two minutes at most, even if no one drops it.
const KEEP_SECRET_SECS: i64 = 2 * 60;
/// Older items go first past this many.
const MAX_ITEMS: usize = 50;

/// One removed thing, as it was.
pub enum Kept {
    Todo(Box<Todo>, Vec<Reminder>),
    Reminder(Reminder),
    History(Vec<HistoryEntry>),
    Notification(Box<Notification>),
    Secret(String),
}

// By hand, so a secret value can never reach a log through `{:?}`.
impl std::fmt::Debug for Kept {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Kept::Todo(..) => "Todo",
            Kept::Reminder(_) => "Reminder",
            Kept::History(_) => "History",
            Kept::Notification(_) => "Notification",
            Kept::Secret(_) => "Secret(..)",
        })
    }
}

#[derive(Debug, Default)]
pub struct Trash {
    items: Vec<(Trashed, Kept, Timestamp)>,
}

impl Trash {
    /// Keeps `kept` under `key`, replacing an older item with the same key.
    pub fn put(&mut self, key: Trashed, kept: Kept, now: Timestamp) {
        self.expire(now);
        self.items.retain(|(k, _, _)| k != &key);
        self.items.push((key, kept, now));
        if self.items.len() > MAX_ITEMS {
            self.items.remove(0);
        }
    }

    /// Takes the item back out, if it is still kept.
    pub fn take(&mut self, key: &Trashed, now: Timestamp) -> Result<Kept, EngineError> {
        self.expire(now);
        let i = self
            .items
            .iter()
            .position(|(k, _, _)| k == key)
            .ok_or_else(|| EngineError::not_found("nothing to put back: the undo ran out"))?;
        Ok(self.items.remove(i).1)
    }

    pub fn drop_item(&mut self, key: &Trashed) {
        self.items.retain(|(k, _, _)| k != key);
    }

    fn expire(&mut self, now: Timestamp) {
        self.items.retain(|(k, _, at)| {
            let keep = match k {
                Trashed::Secret { .. } => KEEP_SECRET_SECS,
                _ => KEEP_SECS,
            };
            (now - *at).num_seconds() < keep
        });
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.items.len()
    }
}

impl super::State {
    /// Puts a trashed record back under its own ids. A secret is the engine's to restore.
    pub(super) fn restore(&mut self, kept: Kept) {
        use crate::persist::Change;
        match kept {
            Kept::Todo(todo, reminders) => {
                let id = todo.id.clone();
                self.todos.retain(|t| t.id != id);
                self.todos.push(*todo);
                self.save_todo(self.todos.len() - 1);
                for r in reminders {
                    self.put_reminder(r);
                }
            }
            Kept::Reminder(r) => {
                // A reminder whose todo is gone has nothing to hang on.
                if self.todos.iter().any(|t| t.id == r.todo_id) {
                    self.put_reminder(r);
                }
            }
            Kept::History(entries) => {
                for h in entries {
                    if !self.history.iter().any(|x| x.id == h.id) {
                        self.out.changes.push(Change::History(h.clone()));
                        self.history.push(h);
                    }
                }
                self.out
                    .events
                    .push(Event::changed(Topic::History, Vec::new()));
            }
            Kept::Notification(n) => {
                if let Some(x) = self.notifications.iter_mut().find(|x| x.id == n.id) {
                    *x = *n;
                    self.out.changes.push(Change::Notification(x.clone()));
                }
                self.out.events.push(Event::NotificationsChanged);
            }
            Kept::Secret(_) => {}
        }
    }

    fn put_reminder(&mut self, r: Reminder) {
        let todo = r.todo_id.clone();
        self.reminders.retain(|x| x.id != r.id);
        self.out
            .changes
            .push(crate::persist::Change::Reminder(r.clone()));
        self.reminders.push(r);
        self.out
            .events
            .push(Event::changed(Topic::Todo, vec![EntityRef::Todo(todo)]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: i64) -> Timestamp {
        chrono::DateTime::from_timestamp(1_800_000_000 + secs, 0).unwrap()
    }

    #[test]
    fn secrets_go_after_two_minutes_and_records_after_ten() {
        let mut t = Trash::default();
        let secret = Trashed::Secret {
            key: SecretKey::from("github:github.com"),
        };
        t.put(secret.clone(), Kept::Secret("ghp_x".into()), at(0));
        t.put(Trashed::History, Kept::History(vec![]), at(0));
        assert!(t.take(&secret, at(121)).is_err(), "the secret is gone");
        assert!(t.take(&Trashed::History, at(599)).is_ok());
        assert_eq!(t.len(), 0);
    }

    #[test]
    fn debug_never_shows_a_secret() {
        assert_eq!(format!("{:?}", Kept::Secret("ghp_x".into())), "Secret(..)");
    }
}
