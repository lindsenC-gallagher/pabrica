//! Launch at login (auto-launch). Owned by stream S8.

use std::sync::atomic::{AtomicBool, Ordering};

use auto_launch::{AutoLaunch, AutoLaunchBuilder};

#[derive(Debug, thiserror::Error)]
#[error("autostart failed: {0}")]
pub struct AutostartError(pub String);

pub trait Autostart: Send + Sync {
    fn is_enabled(&self) -> Result<bool, AutostartError>;
    fn set_enabled(&self, on: bool) -> Result<(), AutostartError>;
}

/// Registers this executable to start at login: registry on Windows, launch agent on macOS,
/// XDG autostart on Linux.
pub struct OsAutostart(AutoLaunch);

impl OsAutostart {
    pub fn for_current_exe() -> Result<Self, AutostartError> {
        let exe = std::env::current_exe().map_err(|e| AutostartError(e.to_string()))?;
        AutoLaunchBuilder::new()
            .set_app_name("pabrica")
            .set_app_path(&exe.to_string_lossy())
            // The window starts minimised from this when `app.start_minimised` is on.
            .set_args(&["--at-login"])
            .build()
            .map(Self)
            .map_err(|e| AutostartError(e.to_string()))
    }
}

impl Autostart for OsAutostart {
    fn is_enabled(&self) -> Result<bool, AutostartError> {
        self.0
            .is_enabled()
            .map_err(|e| AutostartError(e.to_string()))
    }

    fn set_enabled(&self, on: bool) -> Result<(), AutostartError> {
        let r = if on {
            self.0.enable()
        } else {
            self.0.disable()
        };
        r.map_err(|e| AutostartError(e.to_string()))
    }
}

/// A switch in memory, for tests and platforms without support.
#[derive(Default)]
pub struct MemoryAutostart(AtomicBool);

impl Autostart for MemoryAutostart {
    fn is_enabled(&self) -> Result<bool, AutostartError> {
        Ok(self.0.load(Ordering::SeqCst))
    }

    fn set_enabled(&self, on: bool) -> Result<(), AutostartError> {
        self.0.store(on, Ordering::SeqCst);
        Ok(())
    }
}
