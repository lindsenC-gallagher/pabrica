//! Time behind a trait so engine tests can move it. Owned by stream S8.

use std::sync::Mutex;

use pabrica_core::Timestamp;

pub trait Clock: Send + Sync {
    fn now(&self) -> Timestamp;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        chrono::Utc::now()
    }
}

/// A clock that only moves when told to.
pub struct FakeClock(Mutex<Timestamp>);

impl FakeClock {
    pub fn new(at: Timestamp) -> Self {
        Self(Mutex::new(at))
    }

    pub fn advance(&self, by: chrono::Duration) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) += by;
    }

    pub fn set(&self, at: Timestamp) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = at;
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Timestamp {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Real time plus an offset the demo controls can push forward, to fire reminders now (U6).
pub struct OffsetClock {
    base: std::sync::Arc<dyn Clock>,
    offset: Mutex<chrono::Duration>,
}

impl OffsetClock {
    pub fn new(base: std::sync::Arc<dyn Clock>) -> Self {
        Self {
            base,
            offset: Mutex::new(chrono::Duration::zero()),
        }
    }

    pub fn offset(&self) -> chrono::Duration {
        *self.offset.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Moves the clock to `at` if that is ahead of it.
    pub fn jump_to(&self, at: Timestamp) {
        let now = self.now();
        if at > now {
            *self.offset.lock().unwrap_or_else(|e| e.into_inner()) += at - now;
        }
    }
}

impl Clock for OffsetClock {
    fn now(&self) -> Timestamp {
        self.base.now() + self.offset()
    }
}
