//! Where config, data and the socket live; XDG rules on every OS. Owned by stream S2.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::profile::{Profile, profile};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    /// Pipe name on Windows, socket path elsewhere. pabrica-api turns it into a socket name.
    pub socket: String,
}

impl Paths {
    /// The normal profile's folders from the environment. Empty variables count as unset.
    pub fn resolve(env: &dyn Env) -> Paths {
        Self::resolve_for(env, Profile::Normal)
    }

    /// `profile`'s folders: `<config>/<name>`, `<data>/<name>` and a socket of its own.
    /// The `PABRICA_*` folder overrides still win; another profile gets its own folder inside them.
    pub fn resolve_for(env: &dyn Env, profile: Profile) -> Paths {
        let name = profile.name();
        let var = |k: &str| env.var(k).filter(|v| !v.is_empty());
        // No home folder is rare (a stripped service account); the working folder is the least bad.
        let home = env.home_dir().unwrap_or_else(|| PathBuf::from("."));
        let config_dir = var("PABRICA_CONFIG_DIR")
            .map(|d| inside(PathBuf::from(d), profile))
            .unwrap_or_else(|| {
                var("XDG_CONFIG_HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join(".config"))
                    .join(name)
            });
        let data_dir = var("PABRICA_DATA_DIR")
            .map(|d| inside(PathBuf::from(d), profile))
            .unwrap_or_else(|| {
                var("XDG_DATA_HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| home.join(".local").join("share"))
                    .join(name)
            });
        let socket = var("PABRICA_SOCKET").unwrap_or_else(|| {
            if cfg!(windows) {
                let user = var("USERNAME").unwrap_or_else(|| "user".into());
                // The same pipe name `pabrica_api::resolve_socket` builds.
                let user: String = user
                    .chars()
                    .map(|c| match c {
                        c if c.is_ascii_alphanumeric() || c == '-' || c == '_' => c,
                        _ => '_',
                    })
                    .collect();
                format!("{name}-{user}")
            } else {
                var("XDG_RUNTIME_DIR")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| data_dir.clone())
                    .join(format!("{name}.sock"))
                    .to_string_lossy()
                    .into_owned()
            }
        });
        Paths {
            config_dir,
            data_dir,
            socket,
        }
    }

    /// The process profile's folders, from the real environment.
    pub fn from_system() -> Paths {
        Self::from_system_for(profile())
    }

    /// `profile`'s folders, from the real environment.
    pub fn from_system_for(profile: Profile) -> Paths {
        Self::resolve_for(&SystemEnv, profile)
    }

    /// `profile`'s folder for files pabrica can make again: on this PC only, never in the data
    /// folder, which may be synced.
    pub fn cache_dir(env: &dyn Env, profile: Profile) -> PathBuf {
        let var = |k: &str| env.var(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        var("XDG_CACHE_HOME")
            .or_else(|| cfg!(windows).then(|| var("LOCALAPPDATA")).flatten())
            .unwrap_or_else(|| {
                let home = env.home_dir().unwrap_or_else(|| PathBuf::from("."));
                home.join(".cache")
            })
            .join(profile.name())
    }

    /// The process profile's cache folder, from the real environment.
    pub fn cache_dir_from_system() -> PathBuf {
        Self::cache_dir(&SystemEnv, profile())
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.yaml")
    }

    /// Prometheus dashboard files (`metrics.rs`).
    pub fn dashboards_dir(&self) -> PathBuf {
        self.config_dir.join("dashboards")
    }

    /// Runbook files (`*.md`), see `pabrica_config::load_runbooks`.
    pub fn runbooks_dir(&self) -> PathBuf {
        self.config_dir.join("runbooks")
    }

    /// REST page collections (`*.http`) and their `http-client.env.json`.
    pub fn rest_dir(&self) -> PathBuf {
        rest_dir(&self.config_dir)
    }

    pub fn themes_dir(&self) -> PathBuf {
        self.config_dir.join("themes")
    }
}

/// `<config>/rest`: the engine has only the config folder, the UI has [`Paths`].
pub fn rest_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("rest")
}

/// An override folder as is for the normal profile; a sibling with `-demo` on its name for the demo.
fn inside(dir: PathBuf, profile: Profile) -> PathBuf {
    match profile {
        Profile::Normal => dir,
        Profile::Demo => match dir.file_name() {
            Some(n) => dir.with_file_name(format!("{}-demo", n.to_string_lossy())),
            None => dir.join(Profile::Demo.name()),
        },
    }
}

/// Environment lookups, so tests can fake them.
pub trait Env {
    fn var(&self, key: &str) -> Option<String>;
    fn home_dir(&self) -> Option<PathBuf>;
}

/// The real process environment.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemEnv;

impl Env for SystemEnv {
    fn var(&self, key: &str) -> Option<String> {
        std::env::var(key).ok()
    }

    fn home_dir(&self) -> Option<PathBuf> {
        dirs::home_dir()
    }
}

/// A fixed environment for tests.
#[derive(Clone, Debug, Default)]
pub struct MapEnv {
    pub vars: BTreeMap<String, String>,
    pub home: Option<PathBuf>,
}

impl MapEnv {
    pub fn new(home: impl Into<PathBuf>) -> Self {
        Self {
            vars: BTreeMap::new(),
            home: Some(home.into()),
        }
    }

    pub fn with(mut self, key: &str, value: impl Into<String>) -> Self {
        self.vars.insert(key.into(), value.into());
        self
    }
}

impl Env for MapEnv {
    fn var(&self, key: &str) -> Option<String> {
        self.vars.get(key).cloned()
    }

    fn home_dir(&self) -> Option<PathBuf> {
        self.home.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_follow_xdg_layout_under_home() {
        let home = PathBuf::from("/home/me");
        let p = Paths::resolve(&MapEnv::new(&home).with("USERNAME", "me"));
        assert_eq!(p.config_dir, home.join(".config").join("pabrica"));
        assert_eq!(
            p.data_dir,
            home.join(".local").join("share").join("pabrica")
        );
        assert_eq!(
            p.config_file(),
            home.join(".config").join("pabrica").join("config.yaml")
        );
        if cfg!(windows) {
            assert_eq!(p.socket, "pabrica-me");
        } else {
            assert!(p.socket.ends_with("pabrica.sock"));
        }
    }

    #[test]
    fn xdg_variables_are_honoured() {
        let env = MapEnv::new("/home/me")
            .with("XDG_CONFIG_HOME", "/cfg")
            .with("XDG_DATA_HOME", "/data")
            .with("XDG_RUNTIME_DIR", "/run/user/1");
        let p = Paths::resolve(&env);
        assert_eq!(p.config_dir, PathBuf::from("/cfg").join("pabrica"));
        assert_eq!(p.data_dir, PathBuf::from("/data").join("pabrica"));
        if !cfg!(windows) {
            assert_eq!(p.socket, "/run/user/1/pabrica.sock");
        }
    }

    #[test]
    fn pabrica_overrides_win_and_empty_vars_are_unset() {
        let env = MapEnv::new("/home/me")
            .with("XDG_CONFIG_HOME", "")
            .with("PABRICA_CONFIG_DIR", "/c")
            .with("PABRICA_DATA_DIR", "/d")
            .with("PABRICA_SOCKET", "custom");
        let p = Paths::resolve(&env);
        assert_eq!(p.config_dir, PathBuf::from("/c"));
        assert_eq!(p.data_dir, PathBuf::from("/d"));
        assert_eq!(p.socket, "custom");
        let p = Paths::resolve(&MapEnv::new("/home/me").with("XDG_CONFIG_HOME", ""));
        assert_eq!(p.config_dir, PathBuf::from("/home/me/.config/pabrica"));
    }

    #[test]
    fn the_cache_is_local_to_the_pc_and_apart_for_the_demo() {
        let env = MapEnv::new("/home/me")
            .with("LOCALAPPDATA", "/local")
            .with("PABRICA_DATA_DIR", "/onedrive/pabrica");
        let base = PathBuf::from(if cfg!(windows) {
            "/local"
        } else {
            "/home/me/.cache"
        });
        assert_eq!(
            Paths::cache_dir(&env, Profile::Normal),
            base.join("pabrica")
        );
        assert_eq!(
            Paths::cache_dir(&env, Profile::Demo),
            base.join("pabrica-demo")
        );
        let env = env.with("XDG_CACHE_HOME", "/cache");
        assert_eq!(
            Paths::cache_dir(&env, Profile::Normal),
            PathBuf::from("/cache").join("pabrica")
        );
    }

    #[test]
    fn demo_profile_shares_nothing_with_the_normal_one() {
        let envs = [
            MapEnv::new("/home/me").with("USERNAME", "me"),
            MapEnv::new("/home/me")
                .with("XDG_CONFIG_HOME", "/cfg")
                .with("XDG_DATA_HOME", "/data")
                .with("XDG_RUNTIME_DIR", "/run/user/1"),
            MapEnv::new("/home/me")
                .with("PABRICA_CONFIG_DIR", "/c")
                .with("PABRICA_DATA_DIR", "/d"),
        ];
        for env in &envs {
            let normal = Paths::resolve_for(env, Profile::Normal);
            let demo = Paths::resolve_for(env, Profile::Demo);
            assert_eq!(normal, Paths::resolve(env));
            assert!(
                demo.config_dir.ends_with("pabrica-demo") || demo.config_dir.ends_with("c-demo")
            );
            assert_eq!(demo.config_dir.parent(), normal.config_dir.parent());
            assert!(demo.data_dir.ends_with("pabrica-demo") || demo.data_dir.ends_with("d-demo"));
            assert!(!demo.config_dir.starts_with(&normal.config_dir));
            assert!(!demo.data_dir.starts_with(&normal.data_dir));
            assert!(!normal.data_dir.starts_with(&demo.data_dir));
            assert_ne!(demo.config_file(), normal.config_file());
            assert_ne!(demo.themes_dir(), normal.themes_dir());
            assert_ne!(demo.socket, normal.socket);
            assert!(demo.socket.contains("pabrica-demo"), "{}", demo.socket);
        }
        assert_ne!(
            Profile::Demo.keyring_service(),
            Profile::Normal.keyring_service()
        );
        assert_eq!(Profile::Normal.keyring_service(), crate::KEYRING_SERVICE);
        assert_eq!(
            crate::OsKeyring::for_profile(Profile::Demo).service,
            "pabrica-demo"
        );
    }
}
