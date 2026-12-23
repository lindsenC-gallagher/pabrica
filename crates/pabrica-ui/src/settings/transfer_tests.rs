use gpui::{TestAppContext, VisualTestContext};
use pabrica_config::{ConfigStore, MapEnv};
use pabrica_core::fixtures::FakeEngine;

use super::*;
use crate::settings::SettingsPage;

struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for d in ["config", "data", "out"] {
            std::fs::create_dir_all(dir.path().join(d)).unwrap();
        }
        Self { dir }
    }

    fn transfer(&self, env: MapEnv) -> Arc<Transfer> {
        let config = self.dir.path().join("config");
        let store = ConfigStore::open(config.join("config.yaml")).unwrap();
        Arc::new(Transfer::new(
            config,
            self.dir.path().join("data"),
            store,
            env,
        ))
    }

    fn out(&self) -> PathBuf {
        self.dir.path().join("out").join("a.pabrica")
    }
}

/// Settings on its Data section, with the keys on the section list.
fn open(app: &mut TestAppContext, t: Arc<Transfer>) -> &mut VisualTestContext {
    let engine = FakeEngine::start();
    app.update(|cx| {
        gpui_component::init(cx);
        crate::keymap::bind(cx);
        cx.set_global(Transfers(t));
    });
    let mut page = None;
    let (_, cx) = app.add_window_view(|window, cx| {
        let p = cx.new(|cx| SettingsPage::new(engine, window, cx));
        page = Some(p.clone());
        gpui_component::Root::new(p, window, cx)
    });
    let page = page.unwrap();
    cx.update(|window, cx| {
        page.update(cx, |p, cx| p.show_section(Some("data"), cx));
        window.focus(&page.focus_handle(cx), cx);
    });
    cx.run_until_parked();
    cx
}

/// Runs the app until `done`, since the export runs on a real thread.
fn wait(cx: &mut VisualTestContext, done: impl Fn() -> bool) -> bool {
    for _ in 0..200 {
        cx.run_until_parked();
        if done() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    false
}

fn pick(cx: &mut VisualTestContext, to: PathBuf) {
    cx.run_until_parked();
    cx.simulate_new_path_selection(move |_| Some(to));
    cx.run_until_parked();
}

#[test]
fn e_f_e_exports_from_the_keyboard() {
    let home = Home::new();
    let mut app = TestAppContext::single();
    let cx = open(&mut app, home.transfer(MapEnv::default()));
    cx.simulate_keystrokes("e f");
    pick(cx, home.out());
    cx.simulate_keystrokes("e");
    assert!(wait(cx, || home.out().exists()));
}

/// `app.action` and the demo steps run any registered action, so there must be none.
#[test]
fn no_ui_action_exports_or_imports() {
    let app = TestAppContext::single();
    app.update(|cx| {
        for n in cx.all_action_names() {
            let l = n.to_lowercase();
            assert!(!l.contains("export") && !l.contains("import"), "{n}");
        }
    });
}
