//! Which profile this process runs: your real one, or the separate `--demo` one (U6).

use std::sync::OnceLock;

/// A full set of folders, socket, lock and keystore entries. Profiles never share any of them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Profile {
    #[default]
    Normal,
    Demo,
}

impl Profile {
    /// The folder name under the config and data roots; also the socket base and keystore service.
    pub fn name(self) -> &'static str {
        match self {
            Profile::Normal => "pabrica",
            Profile::Demo => "pabrica-demo",
        }
    }

    pub fn keyring_service(self) -> &'static str {
        self.name()
    }

    pub fn is_demo(self) -> bool {
        self == Profile::Demo
    }
}

static PROFILE: OnceLock<Profile> = OnceLock::new();

/// Picks the profile for the whole process. Call it first thing in `main`; later calls are ignored.
pub fn set_profile(p: Profile) {
    let _ = PROFILE.set(p);
}

/// The process profile; [`Profile::Normal`] unless `main` chose otherwise.
pub fn profile() -> Profile {
    PROFILE.get().copied().unwrap_or_default()
}
