//! Short-lived Claude runs outside tasks, such as a clone's set-up prompt, for the Agents list.
//! A run adds itself with [`start`] and drops off when the guard is dropped.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use pabrica_core::TempSession;

static RUNS: Mutex<BTreeMap<u64, String>> = Mutex::new(BTreeMap::new());
static NEXT: AtomicU64 = AtomicU64::new(0);

/// Listed while it lives.
pub struct TempGuard(u64);

impl Drop for TempGuard {
    fn drop(&mut self) {
        RUNS.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.0);
    }
}

pub fn start(label: impl Into<String>) -> TempGuard {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    RUNS.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(id, label.into());
    TempGuard(id)
}

/// The runs in flight, oldest first.
pub fn list() -> Vec<TempSession> {
    RUNS.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .values()
        .map(|label| TempSession {
            label: label.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_run_is_listed_until_its_guard_drops() {
        let g = super::start("set up clone 9");
        assert!(super::list().iter().any(|t| t.label == "set up clone 9"));
        drop(g);
        assert!(!super::list().iter().any(|t| t.label == "set up clone 9"));
    }
}
