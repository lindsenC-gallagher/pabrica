use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use gpui::{TestAppContext, VisualTestContext};
use pabrica_config::{ConfigStore, MapEnv, MemorySecretStore, SecretError, SecretStore};
use pabrica_core::fixtures::FakeEngine;
use pabrica_core::{Command, EngineHandle, Reply, Route, SecretKey};
use pabrica_transfer::{Hello, Presence, Vault};

use super::*;

const MARKER: &str = "sk-MARKER-A7f3-never-show-me";

/// Never a real prompt. Counts the times it is asked.
#[derive(Clone, Default)]
struct FakeHello(Arc<AtomicUsize>);

impl Hello for FakeHello {
    fn available(&self) -> Result<(), String> {
        Ok(())
    }

    fn ask(&self, _: Option<isize>, _: &str) -> Presence {
        self.0.fetch_add(1, Ordering::SeqCst);
        Presence::Verified
    }
}

struct Home {
    dir: tempfile::TempDir,
    hello: FakeHello,
    store: Arc<MemorySecretStore>,
}

/// The keystore, shared with the test.
struct Shared(Arc<MemorySecretStore>);

impl SecretStore for Shared {
    fn get(&self, k: &SecretKey) -> Result<Option<String>, SecretError> {
        self.0.get(k)
    }
    fn set(&self, k: &SecretKey, v: &str) -> Result<(), SecretError> {
        self.0.set(k, v)
    }
    fn delete(&self, k: &SecretKey) -> Result<(), SecretError> {
        self.0.delete(k)
    }
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for d in ["config", "data", "out"] {
            std::fs::create_dir_all(dir.path().join(d)).unwrap();
        }
        std::fs::write(
            dir.path().join("config/config.yaml"),
            "integrations:\n  github:\n    - { id: gh, host: github.com }\n",
        )
        .unwrap();
        Self {
            dir,
            hello: Default::default(),
            store: Default::default(),
        }
    }

    fn transfer(&self, env: MapEnv) -> Arc<Transfer> {
        let config = self.dir.path().join("config");
        let live = ConfigStore::open(config.join("config.yaml")).unwrap();
        self.store.set(&SecretKey("gh".into()), MARKER).unwrap();
        let vault = Vault::new(Shared(self.store.clone()), self.hello.clone());
        let data = self.dir.path().join("data");
        Arc::new(Transfer::new(config, data, live, env, vault))
    }

    fn asked(&self) -> usize {
        self.hello.0.load(Ordering::SeqCst)
    }

    fn out(&self) -> PathBuf {
        self.dir.path().join("out").join("a.pabrica")
    }
}

/// A whole window on its own engine, on Settings, Data. Goes there by `app.navigate`, as a
/// socket client can.
fn open(app: &mut TestAppContext, t: Arc<Transfer>) -> (EngineHandle, &mut VisualTestContext) {
    let engine = FakeEngine::start();
    app.update(|cx| {
        gpui_component::init(cx);
        crate::keymap::bind(cx);
        cx.set_global(Transfers(t));
    });
    let e = engine.clone();
    let (_, cx) = app.add_window_view(|window, cx| {
        let w = cx.new(|cx| crate::Workspace::new(e, window, cx));
        gpui_component::Root::new(w, window, cx)
    });
    go(cx, &engine);
    (engine, cx)
}

fn go(cx: &mut VisualTestContext, engine: &EngineHandle) {
    let route = Route::Settings(Some("data".into()));
    send(cx, engine, Command::AppNavigate { route });
}

/// Sends a command as the socket does once `PABRICA_E2E_SOCKET_AS_UI` has let it through.
fn send(cx: &mut VisualTestContext, engine: &EngineHandle, command: Command) {
    let done = Arc::new(Mutex::new(false));
    let (d, e) = (done.clone(), engine.clone());
    std::thread::spawn(move || {
        let r = e.call_blocking(command);
        assert!(matches!(r, Ok(Reply::Ok)), "{r:?}");
        *d.lock().unwrap() = true;
    });
    assert!(wait(cx, || *done.lock().unwrap()));
    cx.run_until_parked();
}

/// Runs the app until `done`, since the export runs on a real thread.
fn wait(cx: &mut VisualTestContext, done: impl Fn() -> bool) -> bool {
    for _ in 0..300 {
        cx.run_until_parked();
        if done() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    false
}

/// Opens the export, ticks the secrets and picks a file: one key press away from Windows Hello.
/// False when `f` opened no save dialog.
fn arm(cx: &mut VisualTestContext, home: &Home) -> bool {
    cx.simulate_keystrokes("e");
    // The names are looked up on a thread.
    for _ in 0..20 {
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    cx.simulate_keystrokes("s f");
    cx.run_until_parked();
    let asked = cx.did_prompt_for_new_path();
    if asked {
        let to = home.out();
        cx.simulate_new_path_selection(move |_| Some(to));
    }
    cx.run_until_parked();
    asked
}

/// Opens the import and picks the file: one key press away from importing.
fn arm_import(cx: &mut VisualTestContext, home: &Home) {
    cx.simulate_keystrokes("i f");
    cx.run_until_parked();
    assert!(cx.did_prompt_for_paths());
    let from = home.out();
    cx.simulate_path_prompt_response(move |_| Some(vec![from]));
    for _ in 0..40 {
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// What has the keys, if a dialog is open.
fn focused(cx: &mut VisualTestContext) -> Option<FocusHandle> {
    cx.update(|window, cx| window.focused(cx).filter(|_| window.has_active_dialog(cx)))
}

/// Back to Settings, Data with no dialog, whatever the last action did.
fn reset(cx: &mut VisualTestContext, engine: &EngineHandle) {
    cx.update(|window, cx| window.close_all_dialogs(cx));
    send(
        cx,
        engine,
        Command::AppNavigate {
            route: Route::Board,
        },
    );
    go(cx, engine);
}

/// A whole window overflows the default stack in debug.
fn big_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap();
}

/// The dialog and app actions a test can run. The other pages have nothing in this dialog, and
/// some of their actions open other programs.
fn safe_actions(cx: &mut VisualTestContext) -> Vec<&'static str> {
    cx.update(|_, cx| {
        cx.all_action_names()
            .iter()
            .copied()
            .filter(|n| {
                let ns = n.split("::").next().unwrap_or("");
                !["pabrica", "demo"].contains(&ns)
                    // gpui's test window panics on it when a text box has the keys.
                    && !n.ends_with("::ShowCharacterPalette")
                    && (ns == "settings" || crate::leader::home(n).is_none())
                    && ![
                        "board",
                        "detail",
                        "devops",
                        "rest",
                        "logs",
                        "timesheet",
                        "prs",
                    ]
                    .contains(&ns)
            })
            .collect()
    })
}

/// The socket with `PABRICA_E2E_SOCKET_AS_UI`, an agent, Ask Claude and a demo step all come
/// down to a UI action by name. With the dialog one key away from exporting, none of them does it.
#[test]
fn no_app_action_can_press_export_but_a_key_can() {
    big_stack(|| {
        let home = Home::new();
        let mut app = TestAppContext::single();
        let (engine, cx) = open(&mut app, home.transfer(MapEnv::default()));
        let names = safe_actions(cx);
        assert!(names.iter().any(|n| n.contains("Confirm")), "{names:?}");
        let mut armed = None;
        for n in names {
            // Set up again if the last action closed the dialog or moved the keys away.
            if armed.is_none() || focused(cx) != armed {
                reset(cx, &engine);
                assert!(arm(cx, &home), "not armed before {n}");
                armed = focused(cx);
            }
            send(cx, &engine, Command::AppAction { name: n.into() });
            assert_eq!(home.asked(), 0, "{n} reached Windows Hello");
        }
        assert!(!home.out().exists());

        // The proof that the dialog really was armed: the same state and one real key.
        let mut app = TestAppContext::single();
        let (_, cx) = open(&mut app, home.transfer(MapEnv::default()));
        assert!(arm(cx, &home));
        cx.simulate_keystrokes("e enter");
        assert!(
            !wait(cx, || home.asked() > 0),
            "a plain key exports nothing"
        );
        cx.simulate_keystrokes("alt-e");
        // Encrypting takes seconds on a busy PC.
        assert!((0..10).any(|_| wait(cx, || home.out().exists())));
        assert_eq!(home.asked(), 1);
        let text = std::fs::read_to_string(home.out()).unwrap();
        assert!(text.contains(MARKER));
    });
}

/// The demo steps can press keys, so with their switch set the keys do nothing.
#[test]
fn with_a_debug_switch_set_the_keys_do_nothing() {
    big_stack(|| {
        for v in ["PABRICA_UI_DEMO", "PABRICA_E2E_SOCKET_AS_UI"] {
            let home = Home::new();
            let mut app = TestAppContext::single();
            let (_, cx) = open(&mut app, home.transfer(MapEnv::default().with(v, "1")));
            assert!(!arm(cx, &home), "{v}");
            cx.simulate_keystrokes("alt-e");
            assert!(!wait(cx, || home.asked() > 0 || home.out().exists()), "{v}");
        }
    });
}

/// Every line the window sends to the action log, searched for the value.
#[test]
fn the_action_log_names_the_secrets_and_never_their_values() {
    big_stack(|| {
        let home = Home::new();
        let mut app = TestAppContext::single();
        let (_, cx) = open(&mut app, home.transfer(MapEnv::default()));
        let (handle, inbox) = EngineHandle::channel();
        cx.update(|_, cx| crate::telemetry::init(handle, cx));
        assert!(arm(cx, &home));
        cx.simulate_keystrokes("alt-e");
        let log = Mutex::new(String::new());
        // Encrypting takes seconds on a busy PC.
        for _ in 0..3000 {
            cx.executor().advance_clock(crate::telemetry::EVERY);
            cx.run_until_parked();
            for env in inbox.requests.try_iter() {
                *log.lock().unwrap() += &serde_json::to_string(&env.command).unwrap();
                let _ = env.reply.send(Ok(Reply::Ok));
            }
            if log.lock().unwrap().contains("config.exported") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let log = log.into_inner().unwrap();
        assert!(log.contains("config.exported"), "{log}");
        assert!(log.contains(r#""secrets":["gh"]"#), "{log}");
        assert!(!log.contains(MARKER));
        assert!(!log.contains("a.pabrica"), "nor where the file went");
    });
}

/// `i`, choose, `Alt+I` imports. The secret here stays, since replacing it was not ticked, and with
/// the dialog ready no UI action starts it.
#[test]
fn alt_i_imports_and_keeps_a_secret_that_was_not_ticked() {
    big_stack(|| {
        let home = Home::new();
        let t = home.transfer(MapEnv::default());
        let request = Request {
            target: home.out(),
            secrets: vec!["gh".into()],
        };
        t.export(request, None, &Cancel::default()).unwrap();
        let config = home.dir.path().join("config/config.yaml");
        let exported = std::fs::read_to_string(&config).unwrap();
        std::fs::write(&config, "app: {}\n").unwrap();
        let key = SecretKey("gh".into());
        home.store.set(&key, "mine").unwrap();
        // The import replaces it on another thread.
        let now = || std::fs::read_to_string(&config).unwrap_or_default();

        let mut app = TestAppContext::single();
        let (engine, cx) = open(&mut app, t);
        let mut armed = None;
        for n in safe_actions(cx) {
            if armed.is_none() || focused(cx) != armed {
                reset(cx, &engine);
                arm_import(cx, &home);
                armed = focused(cx);
            }
            send(cx, &engine, Command::AppAction { name: n.into() });
            assert_eq!(now(), "app: {}\n", "{n}");
        }
        reset(cx, &engine);
        arm_import(cx, &home);
        // The stored `gh` token would go to a host this config does not name, so it wants a tick.
        cx.simulate_keystrokes("alt-i");
        assert!(!wait(cx, || now() == exported), "not ticked yet");
        cx.simulate_keystrokes("tab tab space");
        // A tick box answers when the key comes up.
        let keystroke = gpui::Keystroke::parse("space").unwrap();
        cx.simulate_event(gpui::KeyUpEvent { keystroke });
        cx.simulate_keystrokes("i");
        assert!(!wait(cx, || now() == exported), "a plain i imports nothing");
        cx.simulate_keystrokes("alt-i");
        assert!(wait(cx, || now() == exported), "{}", now());
        assert_eq!(home.store.get(&key).unwrap().as_deref(), Some("mine"));
    });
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
