//! The REST page on a temp folder, against the fake engine (which answers `rest.send` with what it was asked).

use gpui::{Entity, VisualTestContext};
use pabrica_core::fixtures::FakeEngine;

use super::*;

const FILE: &str = "@host = https://cc.local

### List
GET {{host}}/cardholders

### Create
POST {{host}}/cardholders
";

fn open(
    app: &mut gpui::TestAppContext,
    dir: PathBuf,
) -> (Entity<RestPage>, &mut VisualTestContext) {
    open_with(app, dir, FakeEngine::start())
}

fn open_with(
    app: &mut gpui::TestAppContext,
    dir: PathBuf,
    engine: EngineHandle,
) -> (Entity<RestPage>, &mut VisualTestContext) {
    app.update(gpui_component::init);
    let mut page = None;
    let (_, cx) = app.add_window_view(|window, cx| {
        let p = cx.new(|cx| RestPage::new(engine, dir, window, cx));
        page = Some(p.clone());
        gpui_component::Root::new(p, window, cx)
    });
    cx.run_until_parked();
    (page.unwrap(), cx)
}

fn folder() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("cc.http"), FILE).unwrap();
    std::fs::write(d.path().join(ENV_FILE), NEW_ENV).unwrap();
    d
}

#[test]
fn the_page_lists_the_folder_and_sends_the_request_under_the_cursor() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = folder();
    let (page, cx) = open(app, d.path().to_path_buf());
    page.read_with(cx, |p, _| {
        assert_eq!(p.files, ["cc.http"]);
        assert_eq!(p.envs, ["dev"]);
        assert_eq!(p.env.as_deref(), Some("dev"));
        assert_eq!(p.open_name(), Some("cc.http"));
        assert_eq!(p.rows.len(), 2);
    });
    // The cursor on the Create block sends request 1, with the picked environment.
    page.update_in(cx, |p, window, cx| {
        p.history_dir = Some(d.path().join("history"));
        let line = p.rows[1].line;
        p.jump_to(line, window, cx);
        p.send(cx);
        assert!(p.busy);
    });
    // The fake engine answers on its own thread.
    for _ in 0..200 {
        cx.run_until_parked();
        if !page.read_with(cx, |p, _| p.busy) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    // Drawing shows the pretty body, the headers and the raw text without a panic.
    for (raw, headers) in [(false, false), (true, false), (false, true)] {
        page.update(cx, |p, _| {
            (p.raw, p.show_headers, p.body_view) = (raw, headers, None);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    page.read_with(cx, |p, _| {
        assert!(!p.busy);
        assert_eq!(p.error, None);
        let r = p.response.as_ref().expect("a response");
        assert_eq!(r.status, 200);
        let sent: serde_json::Value = serde_json::from_str(&r.body).unwrap();
        assert_eq!(sent["request"], 1);
        assert_eq!(sent["env"], "dev");
        assert_eq!(sent["file"], "cc.http");
        assert_eq!(p.history.len(), 1, "the send is in the history");
        assert_eq!(p.history[0].status, 200);
    });
    let kept = std::fs::read_to_string(d.path().join("history").join("cc.http.json")).unwrap();
    assert!(
        !kept.contains("cc.local"),
        "no filled-in URL on disk: {kept}"
    );
}

#[test]
fn new_requests_and_files_are_saved_to_the_folder() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = folder();
    let (page, cx) = open(app, d.path().to_path_buf());
    page.update_in(cx, |p, window, cx| {
        p.new_request(window, cx);
        assert_eq!(p.rows.len(), 3);
        p.save(window, cx);
    });
    let saved = std::fs::read_to_string(d.path().join("cc.http")).unwrap();
    assert!(saved.contains("### New request 3"), "{saved}");
    assert_eq!(pabrica_http::parse_http(&saved).unwrap().requests.len(), 3);
    page.update_in(cx, |p, window, cx| {
        p.create_file("orders", window, cx);
        assert_eq!(p.open_name(), Some("orders.http"));
        assert_eq!(p.files, ["cc.http", "orders.http"]);
        // A name taken already is refused, the file left alone.
        p.create_file("orders", window, cx);
    });
    assert_eq!(
        std::fs::read_to_string(d.path().join("orders.http")).unwrap(),
        NEW_FILE
    );
}

#[test]
fn an_empty_folder_shows_where_it_is_and_sends_nothing() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("rest");
    let (page, cx) = open(app, dir.clone());
    page.update_in(cx, |p, _, cx| {
        assert!(p.files.is_empty() && p.open_name().is_none());
        assert!(p.envs.is_empty());
        p.send(cx);
        assert!(!p.busy);
    });
    assert!(!dir.exists(), "opening the page writes nothing");
}

#[test]
fn f2_renames_the_open_file_in_place_and_keeps_its_edits_and_history() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = folder();
    std::fs::write(d.path().join("taken.http"), "GET https://taken\n").unwrap();
    let (page, cx) = open(app, d.path().to_path_buf());
    let history = d.path().join("history");
    page.update_in(cx, |p, window, cx| {
        p.history_dir = Some(history.clone());
        p.new_request(window, cx);
        p.focus_editor(window, cx);
        p.sending = Some("cc.http".into());
    });
    let sent = Sent {
        at_ms: 1,
        request: "List".into(),
        env: None,
        status: 200,
        elapsed_ms: 1,
        size: 1,
    };
    record_send(&history, "cc.http", sent).unwrap();
    let edited = page.read_with(cx, |p, cx| p.text(cx)).unwrap();

    // The name is picked without its extension, so typing replaces only that.
    cx.simulate_keystrokes("f2");
    cx.simulate_input("taken");
    cx.simulate_keystrokes("enter");
    page.read_with(cx, |p, _| {
        let r = p.renaming.as_ref().expect("the box stays open");
        assert_eq!(r.error.as_deref(), Some("taken.http already exists."));
        assert_eq!(p.open_name(), Some("cc.http"));
    });
    let taken = std::fs::read_to_string(d.path().join("taken.http")).unwrap();
    assert_eq!(taken, "GET https://taken\n", "never overwritten");

    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("CC");
    cx.simulate_keystrokes("enter");
    page.read_with(cx, |p, cx| {
        assert!(p.renaming.is_none());
        assert_eq!(p.open_name(), Some("CC.http"), "a case-only rename works");
        assert_eq!(p.files, ["CC.http", "taken.http"]);
        assert_eq!(p.text(cx), Some(edited.clone()), "edits are kept");
        assert!(p.dirty(cx), "and still unsaved");
        assert_eq!(p.sending.as_deref(), Some("CC.http"));
    });
    let on_disk = std::fs::read_to_string(d.path().join("CC.http")).unwrap();
    assert_eq!(on_disk, FILE, "a rename does not save");
    assert_eq!(load_history(&history, "CC.http").len(), 1);

    // Esc leaves the name alone and gives the keys back to the editor.
    cx.simulate_keystrokes("f2");
    cx.simulate_input("other");
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        let p = page.read(cx);
        assert!(p.renaming.is_none());
        assert_eq!(p.open_name(), Some("CC.http"));
        assert!(p.focus_handle(cx).is_focused(window));
    });
}

#[test]
fn a_double_click_renames_and_other_files_keep_their_unsaved_edits() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = folder();
    std::fs::write(d.path().join("b.http"), "GET https://b\n").unwrap();
    let (page, cx) = open(app, d.path().to_path_buf());
    // `b.http` sorts first, so it is the one open.
    page.update_in(cx, |p, window, cx| p.new_request(window, cx));
    let edited = page.read_with(cx, |p, cx| p.text(cx)).unwrap();
    let at = |name: &'static str, cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.debug_bounds(name).expect("the row is drawn").center()
    };
    let double = |at: gpui::Point<gpui::Pixels>, cx: &mut VisualTestContext| {
        for click_count in [1, 2] {
            cx.simulate_event(gpui::MouseDownEvent {
                position: at,
                button: gpui::MouseButton::Left,
                click_count,
                ..Default::default()
            });
            cx.simulate_event(gpui::MouseUpEvent {
                position: at,
                button: gpui::MouseButton::Left,
                click_count,
                ..Default::default()
            });
        }
    };
    // On the open file the first click must not read the file again over the edits.
    let b = at("rest-file-b.http", cx);
    double(b, cx);
    page.read_with(cx, |p, cx| {
        assert_eq!(p.renaming.as_ref().map(|r| r.from.as_str()), Some("b.http"));
        assert_eq!(p.text(cx), Some(edited.clone()));
    });
    cx.simulate_keystrokes("escape");
    // On another file, the edits left behind wait for it to be opened again.
    let cc = at("rest-file-cc.http", cx);
    double(cc, cx);
    cx.simulate_input("api");
    cx.simulate_keystrokes("enter");
    page.update_in(cx, |p, window, cx| {
        assert_eq!(p.open_name(), Some("api.http"));
        assert_eq!(p.files, ["api.http", "b.http"]);
        // Renaming a file that is not open moves its unsaved edits too, and opens nothing.
        p.start_rename("b.http", window, cx);
        p.finish_rename("z", window, cx);
        assert_eq!(p.open_name(), Some("api.http"));
        p.open_file("z.http", window, cx);
        assert_eq!(p.text(cx), Some(edited.clone()));
        assert!(p.dirty(cx));
        // The environments file has a fixed name.
        p.start_rename(ENV_FILE, window, cx);
        assert!(p.renaming.is_none());
    });
}

#[test]
fn vim_keys_edit_the_file_and_the_pages_own_keys_still_work() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = folder();
    std::fs::write(d.path().join("z.http"), "GET https://z\n").unwrap();
    let (page, cx) = open(app, d.path().to_path_buf());
    page.update_in(cx, |p, window, cx| {
        p.set_vim(true, cx);
        p.focus_editor(window, cx);
    });
    let mode =
        |cx: &mut VisualTestContext| page.read_with(cx, |p, _| p.vim.as_ref().map(|v| v.label()));
    let text = |cx: &mut VisualTestContext| page.read_with(cx, |p, cx| p.text(cx)).unwrap();
    let line = |cx: &mut VisualTestContext| {
        page.read_with(cx, |p, cx| {
            let open = p.open.as_ref().unwrap();
            open.editor.read(cx).cursor_position().line
        })
    };
    assert_eq!(mode(cx).as_deref(), Some("NORMAL"));
    cx.simulate_keystrokes("j j j k l h z");
    assert_eq!(line(cx), 2);
    assert_eq!(text(cx), FILE, "normal mode types nothing");
    cx.simulate_keystrokes("o");
    assert_eq!(mode(cx).as_deref(), Some("INSERT"));
    cx.simulate_input("# hjkl");
    cx.simulate_keystrokes("escape");
    assert_eq!(mode(cx).as_deref(), Some("NORMAL"));
    assert_eq!(text(cx), FILE.replace("### List\n", "### List\n# hjkl\n"));
    cx.simulate_keystrokes("u");
    assert_eq!(text(cx), FILE);

    // The page's keys in normal mode: a new request, which `u` takes back alone, and send.
    cx.simulate_keystrokes("alt-n");
    page.read_with(cx, |p, _| assert_eq!(p.rows.len(), 3));
    cx.simulate_keystrokes("u");
    assert_eq!(text(cx), FILE);
    page.read_with(cx, |p, _| {
        assert_eq!(p.rows.len(), 2, "the list follows an undo")
    });
    cx.simulate_keystrokes("ctrl-enter");
    page.read_with(cx, |p, _| assert!(p.busy || p.response.is_some()));
    assert_eq!(text(cx), FILE, "sending adds no line");
    cx.simulate_keystrokes("alt-r alt-v");
    page.read_with(cx, |p, _| assert!(p.raw && p.show_headers));

    // `:w` and Ctrl+S both save.
    cx.simulate_keystrokes("d d");
    let cut = text(cx);
    assert_ne!(cut, FILE);
    cx.simulate_keystrokes(": w enter");
    let disk = |name: &str| std::fs::read_to_string(d.path().join(name)).unwrap();
    assert_eq!(disk("cc.http"), cut);
    cx.simulate_keystrokes("u ctrl-s");
    assert_eq!(disk("cc.http"), FILE);

    // The rename box takes plain typing, then the editor is back in normal mode.
    cx.simulate_keystrokes("f2");
    cx.simulate_input("jj");
    cx.simulate_keystrokes("enter");
    page.read_with(cx, |p, _| assert_eq!(p.open_name(), Some("jj.http")));
    assert_eq!(mode(cx).as_deref(), Some("NORMAL"));

    // Another file: insert mode ends, and `u` never brings the last file's text into it.
    cx.simulate_keystrokes("i alt-f u");
    page.read_with(cx, |p, _| assert_eq!(p.open_name(), Some("z.http")));
    assert_eq!(text(cx), "GET https://z\n");

    // Drawn, normal mode is read only. Switched off, letters type again.
    cx.update(|window, cx| window.draw(cx).clear(cx));
    page.update(cx, |p, cx| p.set_vim(false, cx));
    assert_eq!(mode(cx), None);
    cx.simulate_input("j");
    assert_eq!(text(cx), "jGET https://z\n");
}

#[test]
fn the_list_is_worked_by_key_and_the_editor_follows_its_cursor() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = folder();
    std::fs::write(d.path().join("z.http"), "### Z\nGET https://z\n").unwrap();
    let (page, cx) = open(app, d.path().to_path_buf());
    page.update_in(cx, |p, window, cx| p.focus_editor(window, cx));
    let draw = |cx: &mut VisualTestContext| cx.update(|window, cx| window.draw(cx).clear(cx));
    let on = |cx: &mut VisualTestContext| page.read_with(cx, |p, _| p.items()[p.cursor].clone());
    let in_list = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| page.read(cx).list_focus.is_focused(window))
    };
    let line = |cx: &mut VisualTestContext| {
        page.read_with(cx, |p, cx| {
            let open = p.open.as_ref().unwrap();
            open.editor.read(cx).cursor_position().line as usize
        })
    };
    cx.simulate_keystrokes("ctrl-shift-e");
    draw(cx);
    assert!(in_list(cx));
    let create = page.read_with(cx, |p, _| p.rows[1].line);
    cx.simulate_keystrokes("g g j j");
    assert_eq!(on(cx), Item::Request(Some(create)));
    assert_eq!(
        line(cx),
        create,
        "the editor's cursor follows, so Send sends this one"
    );
    assert!(in_list(cx), "and the list keeps the keys");
    // `l` shows the next file and stays; its requests are then in reach.
    cx.simulate_keystrokes("j l");
    draw(cx);
    assert_eq!(on(cx), Item::File("z.http".into()));
    page.read_with(cx, |p, _| assert_eq!(p.open_name(), Some("z.http")));
    assert!(in_list(cx));
    // F2 renames the file under the cursor, and the list gets the keys back on it.
    cx.simulate_keystrokes("k f2");
    cx.simulate_input("jj");
    cx.simulate_keystrokes("enter");
    draw(cx);
    assert_eq!(on(cx), Item::File("jj.http".into()));
    assert!(in_list(cx));
    page.read_with(cx, |p, _| assert_eq!(p.open_name(), Some("z.http")));
    cx.simulate_keystrokes("shift-g");
    assert_eq!(on(cx), Item::File(ENV_FILE.into()));
    // Enter goes on to the editor.
    cx.simulate_keystrokes("g g enter");
    draw(cx);
    page.read_with(cx, |p, _| assert_eq!(p.open_name(), Some("jj.http")));
    assert!(!in_list(cx));
    cx.simulate_input("x");
    page.read_with(cx, |p, cx| {
        assert!(p.dirty(cx), "typing lands in the editor")
    });
}

#[test]
fn every_toolbar_button_fits_beside_the_sidebar_at_the_smallest_window() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = folder();
    let deep = d
        .path()
        .join("a-long-folder-name")
        .join("another-long-folder-name/rest");
    std::fs::create_dir_all(&deep).unwrap();
    let envs: Vec<String> = (0..8)
        .map(|i| format!("\"environment-{i}\": {{}}"))
        .collect();
    let (page, cx) = open(app, deep.clone());
    // 1100 px less the sidebar at its widest usual size.
    for (width, env) in [
        (800.0, "{}".to_owned()),
        (800.0, format!("{{{}}}", envs.join(","))),
    ] {
        std::fs::write(deep.join(ENV_FILE), env).unwrap();
        page.update_in(cx, |p, window, cx| p.reload(window, cx));
        cx.simulate_resize(gpui::size(px(width), px(600.0)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let b = cx.debug_bounds("rest-buttons").expect("drawn");
        assert!(b.left() >= px(0.0) && b.right() <= px(width), "{b:?}");
        assert!(b.bottom() < px(300.0), "{b:?}");
    }
}

#[test]
fn the_status_and_the_response_buttons_fit_beside_the_sidebar_at_the_smallest_window() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = folder();
    let (page, cx) = open(app, d.path().to_path_buf());
    page.update_in(cx, |p, window, cx| {
        let line = p.rows[1].line;
        p.jump_to(line, window, cx);
        p.send(cx);
    });
    for _ in 0..200 {
        cx.run_until_parked();
        if !page.read_with(cx, |p, _| p.busy) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    page.update(cx, |p, cx| {
        assert!(p.response.is_some());
        p.note = Some("demo.http is on disk or has no unsaved text. ".repeat(5));
        cx.notify();
    });
    cx.simulate_resize(gpui::size(px(800.0), px(490.0)));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    for name in ["rest-response-buttons", "rest-note"] {
        let b = cx.debug_bounds(name).expect(name);
        assert!(
            b.right() <= px(800.0) && b.bottom() <= px(490.0),
            "{name}: {b:?}"
        );
    }
}

fn past(request: &str) -> Sent {
    Sent {
        at_ms: 0,
        request: request.into(),
        env: None,
        status: 200,
        elapsed_ms: 1,
        size: 1,
    }
}

/// Runs `act` and says which request went out, as the fake engine labels it, or the page's note.
fn sends(
    page: &Entity<RestPage>,
    cx: &mut VisualTestContext,
    act: impl FnOnce(&mut VisualTestContext),
) -> Result<String, String> {
    page.update(cx, |p, _| {
        p.response = None;
        p.note = None;
    });
    act(cx);
    for _ in 0..100 {
        cx.run_until_parked();
        if page.read_with(cx, |p, _| !p.busy) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    page.read_with(cx, |p, _| match &p.response {
        Some(r) => {
            assert_eq!(p.note, None, "one key, one send");
            Ok(r.request.clone())
        }
        None => Err(p.note.clone().unwrap_or_default()),
    })
}

#[test]
fn a_send_from_the_list_is_the_request_under_its_cursor_or_nothing() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = tempfile::tempdir().unwrap();
    let text = "### Read\nGET https://a\n\n### Remove\nDELETE https://a\n";
    std::fs::write(d.path().join("a.http"), text).unwrap();
    std::fs::write(d.path().join("b.http"), "### B\nGET https://b\n").unwrap();
    let (page, cx) = open(app, d.path().to_path_buf());
    page.update_in(cx, |p, window, cx| {
        p.focus_editor(window, cx);
        // Items: a.http, Read, Remove, the three below, b.http, Environments.
        p.history = vec![past("Gone"), past("Read"), past("Remove")];
    });
    let key = |cx: &mut VisualTestContext| cx.simulate_keystrokes("ctrl-enter");
    cx.simulate_keystrokes("ctrl-shift-e g g j j");
    assert_eq!(sends(&page, cx, key), Ok("request 1".into()));
    // A past send whose request is gone.
    cx.simulate_keystrokes("j");
    let why = sends(&page, cx, key).unwrap_err();
    assert!(why.contains("nothing was sent"), "{why}");
    cx.simulate_keystrokes("j");
    assert_eq!(sends(&page, cx, key), Ok("request 0".into()));
    // From the DELETE on to another file: the DELETE must not go.
    cx.simulate_keystrokes("j j");
    let why = sends(&page, cx, key).unwrap_err();
    assert!(
        why.contains("b.http") && why.contains("nothing was sent"),
        "{why}"
    );
    // The Send button acts on the same line, wherever the keys are by then.
    let other = cx.update(|_, cx| cx.focus_handle());
    let button = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.focus(&other, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        page.update_in(cx, |p, window, cx| p.send_here(window, cx));
    };
    assert!(sends(&page, cx, button).is_err());
    page.read_with(cx, |p, _| {
        assert_eq!(p.items()[p.cursor], Item::File("b.http".into()))
    });
    // The shell focuses this to run a palette or leader action.
    let back = cx.update(|_, cx| page.focus_handle(cx));
    cx.update(|window, cx| window.focus(&back, cx));
    assert!(sends(&page, cx, key).is_err());
    // Back in the editor, its own cursor counts again.
    page.update_in(cx, |p, window, cx| p.jump_to(1, window, cx));
    assert_eq!(sends(&page, cx, key), Ok("request 0".into()));
    page.read_with(cx, |p, cx| {
        assert!(!p.dirty(cx), "and no new line is typed")
    });
}

#[test]
fn a_cursor_outside_every_request_sends_nothing_unless_there_is_only_one() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = tempfile::tempdir().unwrap();
    let two = "@h = a\n### Remove\nDELETE https://{{h}}\n### B\nGET https://b\n### Notes\n# none\n";
    std::fs::write(d.path().join("a.http"), two).unwrap();
    std::fs::write(
        d.path().join("b.http"),
        "@h = b\n### B\nGET https://{{h}}\n",
    )
    .unwrap();
    let (page, cx) = open(app, d.path().to_path_buf());
    let key = |cx: &mut VisualTestContext| cx.simulate_keystrokes("ctrl-enter");
    for line in [0, 6] {
        page.update_in(cx, |p, window, cx| p.jump_to(line, window, cx));
        let why = sends(&page, cx, key).unwrap_err();
        assert!(why.contains("nothing was sent"), "{why}");
        page.read_with(cx, |p, cx| {
            assert_eq!(p.current_request(cx), None);
            let on = p.items()[p.cursor].clone();
            assert_eq!(on, Item::File("a.http".into()), "no request is highlighted");
        });
    }
    page.update_in(cx, |p, window, cx| {
        p.open_file("b.http", window, cx);
        p.jump_to(0, window, cx);
    });
    assert_eq!(sends(&page, cx, key), Ok("request 0".into()));
}

#[test]
fn the_lists_cursor_stays_on_its_line_when_the_list_changes() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = tempfile::tempdir().unwrap();
    let text = "### Read\nGET https://a\n\n### Remove\nDELETE https://a\n";
    std::fs::write(d.path().join("b.http"), text).unwrap();
    let (page, cx) = open(app, d.path().to_path_buf());
    let sent = |name: &str| RestResponse {
        request: name.into(),
        ..Default::default()
    };
    page.update_in(cx, |p, window, cx| {
        p.history_dir = Some(d.path().join("history"));
        p.remember_send("b.http", None, &sent("Remove"));
        p.remember_send("b.http", None, &sent("Read"));
        p.focus_editor(window, cx);
    });
    // Items: b.http, Read, Remove, then the sends Read and Remove.
    cx.simulate_keystrokes("ctrl-shift-e g g j j j");
    let on = |cx: &mut VisualTestContext| page.read_with(cx, |p, _| p.items()[p.cursor].clone());
    let read = on(cx);
    assert_eq!(read, Item::Request(Some(1)));
    // A send that ends now adds a line above it; a new file adds one above that.
    page.update(cx, |p, _| p.remember_send("b.http", None, &sent("Remove")));
    assert_eq!(on(cx), read);
    std::fs::write(d.path().join("a.http"), "").unwrap();
    page.update_in(cx, |p, window, cx| p.reload(window, cx));
    assert_eq!(on(cx), read);
    // Lines that move under it take it along.
    page.update_in(cx, |p, window, cx| {
        let e = p.open.as_ref().unwrap().editor.clone();
        e.update(cx, |e, cx| e.set_value(format!("\n\n\n{text}"), window, cx));
        p.parse(cx);
    });
    assert_eq!(on(cx), Item::Request(Some(4)));
    // While another send runs, a second one says it did not go.
    page.update_in(cx, |p, window, cx| {
        p.busy = true;
        p.send_here(window, cx);
        assert!(p.note.as_ref().unwrap().contains("nothing was sent"));
        p.busy = false;
    });
    let key = |cx: &mut VisualTestContext| cx.simulate_keystrokes("ctrl-enter");
    assert_eq!(sends(&page, cx, key), Ok("request 0".into()));
}

/// The suggestion list as shown: each label and its detail. Empty when it is shut.
fn suggested(page: &Entity<RestPage>, cx: &mut VisualTestContext) -> Vec<(String, String)> {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    page.read_with(cx, |p, cx| {
        let menu = p
            .open
            .as_ref()
            .unwrap()
            .editor
            .read(cx)
            .completion_menu_state();
        let items = menu.items.iter().filter(|_| menu.open);
        items
            .map(|i| (i.label.clone(), i.detail.clone().unwrap_or_default()))
            .collect()
    })
}

#[test]
fn suggestions_come_while_typing_and_one_esc_shuts_them_and_leaves_insert_mode() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("a.http"), "GET https://x\n\n").unwrap();
    std::fs::write(
        d.path().join(ENV_FILE),
        r#"{ "dev": { "host": "https://dev", "token": { "keystore": "rest:dev" } } }"#,
    )
    .unwrap();
    let (page, cx) = open(app, d.path().to_path_buf());
    page.update_in(cx, |p, window, cx| {
        p.set_vim(true, cx);
        p.focus_editor(window, cx);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.simulate_keystrokes("ctrl-space");
    assert!(suggested(&page, cx).is_empty(), "none in normal mode");
    // A header, picked with Enter, goes straight on to its values.
    cx.simulate_keystrokes("o");
    cx.simulate_input("auth");
    assert_eq!(suggested(&page, cx)[0].0, "Authorization");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.simulate_input("Bearer {{to");
    let host = |s: &str| (s.to_owned(), "dev, secret".to_owned());
    assert_eq!(suggested(&page, cx), [host("token")]);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let text = page.read_with(cx, |p, cx| p.text(cx).unwrap());
    assert_eq!(text, "GET https://x\nAuthorization: Bearer {{token}}\n\n");
    let mode = |cx: &mut VisualTestContext| {
        page.read_with(cx, |p, _| p.vim.as_ref().unwrap().mode.clone())
    };
    cx.simulate_input(" {{");
    assert_eq!(suggested(&page, cx).len(), 9);
    cx.simulate_keystrokes("escape");
    assert!(suggested(&page, cx).is_empty());
    assert_eq!(mode(cx), crate::detail::files::vim::Mode::Normal);
    // Without vim keys, Esc shuts the list and nothing else.
    page.update_in(cx, |p, window, cx| {
        p.set_vim(false, cx);
        p.focus_editor(window, cx);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.simulate_input("{{");
    assert!(!suggested(&page, cx).is_empty());
    let text = |cx: &mut VisualTestContext| page.read_with(cx, |p, cx| p.text(cx).unwrap());
    let before = text(cx);
    cx.simulate_keystrokes("escape");
    assert!(suggested(&page, cx).is_empty());
    assert_eq!(text(cx), before);
    cx.update(|window, cx| {
        let editor = page.focus_handle(cx);
        assert!(editor.is_focused(window), "the editor keeps the keys");
    });
}

#[test]
fn hovering_a_variable_says_where_it_is_from_and_never_shows_a_secret() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = tempfile::tempdir().unwrap();
    let text = "@api = {{host}}/api\nGET {{api}}/{{token}}/{{password}}/{{nope}}\nA: {{$guid}}\n";
    std::fs::write(d.path().join("a.http"), text).unwrap();
    std::fs::write(
        d.path().join(ENV_FILE),
        r#"{ "dev": { "host": "https://dev", "password": "hunter2", "token": { "keystore": "rest:dev" } } }"#,
    )
    .unwrap();
    let (page, cx) = open(app, d.path().to_path_buf());
    page.update_in(cx, |p, window, cx| {
        p.set_vim(true, cx);
        p.focus_editor(window, cx);
    });
    let card = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        page.read_with(cx, |p, cx| {
            let shown = p.open.as_ref().unwrap().editor.read(cx).hover_popover()?;
            Some(format!("{:?}", shown.hover.contents))
        })
    };
    let mut on = |name: &str, keys: &str| {
        let at = text.find(&format!("{{{{{name}")).unwrap() + 2;
        page.update_in(cx, |p, window, cx| {
            let e = p.open.as_ref().unwrap().editor.clone();
            e.update(cx, |e, cx| {
                let at = gpui_component::input::RopeExt::offset_to_position(e.text(), at);
                e.set_cursor_position(at, window, cx);
            });
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes(keys);
        let shown = card(cx).unwrap();
        // Esc shuts the card and stays in normal mode.
        cx.simulate_keystrokes("escape");
        assert_eq!(card(cx), None);
        shown
    };
    let api = on("api", "shift-k");
    assert!(
        api.contains("this file") && api.contains("https://dev/api"),
        "{api}"
    );
    assert!(on("host", "alt-q").contains("`dev` environment"));
    let token = on("token", "shift-k");
    assert!(
        token.contains("keystore secret") && token.contains("rest:dev"),
        "{token}"
    );
    let password = on("password", "shift-k");
    assert!(
        password.contains("hidden") && !password.contains("hunter2"),
        "{password}"
    );
    assert!(on("nope", "shift-k").contains("**not defined**"));
    assert!(on("$guid", "shift-k").contains("fresh for each send"));
}

/// A keystore in memory, behind an engine that knows only `secret.*`.
#[derive(Default)]
struct Keystore {
    values: HashMap<String, String>,
    /// The env file as it was when a value came in.
    file_then: Option<String>,
    refuses: bool,
    loses: bool,
    silent: bool,
}

type Shared = std::sync::Arc<std::sync::Mutex<Keystore>>;

fn keystore(dir: PathBuf, k: Keystore) -> (EngineHandle, Shared) {
    let (handle, inbox) = EngineHandle::channel();
    let shared = Shared::new(k.into());
    let store = shared.clone();
    std::thread::spawn(move || {
        while let Ok(req) = inbox.requests.recv() {
            let mut k = store.lock().unwrap();
            let failed = || Err(pabrica_core::EngineError::not_found("the keystore"));
            let answer = match req.command {
                Command::SecretStatus { keys } if !k.silent => Ok(Reply::Secrets(
                    keys.into_iter()
                        .map(|key| pabrica_core::SecretState {
                            set: k.values.contains_key(&key.0),
                            key,
                        })
                        .collect(),
                )),
                Command::SecretSet { key, value } if !k.refuses => {
                    k.file_then = std::fs::read_to_string(dir.join(ENV_FILE)).ok();
                    if !k.loses {
                        k.values.insert(key.0, value);
                    }
                    Ok(Reply::Ok)
                }
                _ => failed(),
            };
            let _ = req.reply.send(answer);
        }
    });
    (handle, shared)
}

const PLAIN_ENV: &str = r#"{
  "dev": { "host": "https://dev", "token": "marker-dev" },
  "prod": { "host": "https://prod", "token": "marker-prod" }
}
"#;

/// Puts the cursor on `what` and presses Alt+M, then waits for the keystore.
fn make_secret_at(page: &Entity<RestPage>, cx: &mut VisualTestContext, what: &str) -> String {
    page.update_in(cx, |p, window, cx| {
        let e = p.open.as_ref().unwrap().editor.clone();
        e.update(cx, |e, cx| {
            let at = e.value().find(what).unwrap();
            let at = gpui_component::input::RopeExt::offset_to_position(e.text(), at);
            e.set_cursor_position(at, window, cx);
        });
        p.note = None;
    });
    cx.simulate_keystrokes("alt-m");
    settle(page, cx)
}

fn settle(page: &Entity<RestPage>, cx: &mut VisualTestContext) -> String {
    for _ in 0..100 {
        cx.run_until_parked();
        if page.read_with(cx, |p, _| !p.moving) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    page.read_with(cx, |p, _| p.note.clone().unwrap_or_default())
}

#[test]
fn make_secret_moves_a_value_and_no_undo_or_register_brings_it_back() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = tempfile::tempdir().unwrap();
    let env = d.path().join(ENV_FILE);
    std::fs::write(&env, PLAIN_ENV).unwrap();
    let (engine, store) = keystore(d.path().into(), Keystore::default());
    let (page, cx) = open_with(app, d.path().to_path_buf(), engine);
    page.update_in(cx, |p, window, cx| {
        p.set_vim(true, cx);
        p.open_file(ENV_FILE, window, cx);
        p.focus_editor(window, cx);
        assert_eq!(p.warnings.len(), 2, "both tokens are marked");
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    // The value is in vim's register and undo, and another edit is unsaved.
    cx.simulate_keystrokes("g g j y y x");
    let copy = |text: &str, cx: &mut VisualTestContext| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.into()))
    };
    let copied = |cx: &mut VisualTestContext| cx.read_from_clipboard().and_then(|c| c.text());
    copy("marker-dev", cx);
    let note = make_secret_at(&page, cx, "marker-dev");
    assert!(
        note.contains("rest:dev:token") && !note.contains("marker"),
        "{note}"
    );
    assert!(note.contains("clipboard held it"), "{note}");
    assert_eq!(copied(cx).unwrap_or_default(), "");
    assert!(note.contains("change it where it was issued"), "{note}");
    {
        let k = store.lock().unwrap();
        assert_eq!(k.values["rest:dev:token"], "marker-dev");
        assert_eq!(
            k.file_then.as_deref(),
            Some(PLAIN_ENV),
            "the keystore came first"
        );
    }
    let moved = r#"{ "keystore": "rest:dev:token" }"#;
    let disk = std::fs::read_to_string(&env).unwrap();
    assert_eq!(
        disk,
        PLAIN_ENV.replace("\"marker-dev\"", moved),
        "only this changed on disk"
    );
    let text = |cx: &mut VisualTestContext| page.read_with(cx, |p, cx| p.text(cx).unwrap());
    let shown = text(cx);
    assert!(shown.contains(moved) && page.read_with(cx, |p, cx| p.dirty(cx)));
    for keys in ["u", "ctrl-z", "p", "."] {
        cx.simulate_keystrokes(keys);
        assert!(!text(cx).contains("marker-dev"), "{keys} brought it back");
    }
    // The same name in prod gets its own entry. Text around the value is not the value.
    copy("see marker-prod", cx);
    let note = make_secret_at(&page, cx, "marker-prod");
    assert!(!note.contains("clipboard"), "{note}");
    assert_eq!(copied(cx).as_deref(), Some("see marker-prod"));
    let k = store.lock().unwrap();
    assert_eq!(k.values["rest:prod:token"], "marker-prod");
    assert_eq!(k.values["rest:dev:token"], "marker-dev");
    page.read_with(cx, |p, _| assert!(p.warnings.is_empty()));
}

#[test]
fn make_secret_leaves_the_file_alone_when_the_keystore_does_not_take_it() {
    let bad = [
        Keystore {
            refuses: true,
            ..Default::default()
        },
        Keystore {
            loses: true,
            ..Default::default()
        },
        Keystore {
            silent: true,
            ..Default::default()
        },
        Keystore {
            values: [("rest:dev:token".into(), "older".into())].into(),
            ..Default::default()
        },
    ];
    for k in bad {
        let had = k.values.clone();
        let mut app = gpui::TestAppContext::single();
        let app = &mut app;
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(ENV_FILE), PLAIN_ENV).unwrap();
        let (engine, store) = keystore(d.path().into(), k);
        let (page, cx) = open_with(app, d.path().to_path_buf(), engine);
        page.update_in(cx, |p, window, cx| {
            p.open_file(ENV_FILE, window, cx);
            p.focus_editor(window, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let note = make_secret_at(&page, cx, "marker-dev");
        let disk = std::fs::read_to_string(d.path().join(ENV_FILE)).unwrap();
        assert_eq!(disk, PLAIN_ENV);
        assert_eq!(page.read_with(cx, |p, cx| p.text(cx).unwrap()), PLAIN_ENV);
        assert_eq!(store.lock().unwrap().values, had, "nothing is written over");
        let asks = cx.update(gpui_component::WindowExt::has_active_dialog);
        assert_eq!(asks, !had.is_empty(), "{note}");
        assert!(asks || !note.is_empty(), "it says why");
        assert!(!note.contains("marker"));
        if asks {
            // Replace is a choice of its own, and then it goes on as usual.
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.simulate_keystrokes("enter");
            settle(&page, cx);
            assert_eq!(store.lock().unwrap().values, had, "Enter replaces nothing");
            cx.simulate_keystrokes("alt-r");
            settle(&page, cx);
            assert_eq!(store.lock().unwrap().values["rest:dev:token"], "marker-dev");
            let disk = std::fs::read_to_string(d.path().join(ENV_FILE)).unwrap();
            assert!(!disk.contains("marker-dev"));
        }
    }
}

#[test]
fn a_secret_in_a_http_file_moves_to_the_picked_environment() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = tempfile::tempdir().unwrap();
    let text =
        "@password = marker-1\n@host = https://x\n\nGET {{host}}?token=marker-2\nA: {{password}}\n";
    std::fs::write(d.path().join("a.http"), text).unwrap();
    std::fs::write(
        d.path().join(ENV_FILE),
        r#"{ "dev": {}, "prod": { "t": { "keystore": "rest:dev:t" } }, "qa": { "t": { "keystore": "rest:dev:t" } } }"#,
    )
    .unwrap();
    let (engine, store) = keystore(d.path().into(), Keystore::default());
    let (page, cx) = open_with(app, d.path().to_path_buf(), engine);
    page.update_in(cx, |p, window, cx| {
        assert_eq!(p.env.as_deref(), Some("dev"));
        p.focus_editor(window, cx);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    // In a URL there is no name to keep: it says what to do and moves nothing.
    let note = make_secret_at(&page, cx, "marker-2");
    assert!(
        note.contains("This URL") && note.contains("@name = value"),
        "{note}"
    );
    assert!(store.lock().unwrap().values.is_empty());
    let note = make_secret_at(&page, cx, "marker-1");
    assert!(note.contains("not in prod, qa now"), "{note}");
    assert_eq!(
        store.lock().unwrap().values["rest:dev:password"],
        "marker-1"
    );
    let http = std::fs::read_to_string(d.path().join("a.http")).unwrap();
    assert_eq!(http, text.replace("@password = marker-1\n", ""));
    let env = std::fs::read_to_string(d.path().join(ENV_FILE)).unwrap();
    assert_eq!(
        pabrica_http::keystore_name(&pabrica_http::parse_env(&env).unwrap(), "dev", "password"),
        "rest:dev:password"
    );
    assert!(env.contains("rest:dev:password"), "{env}");
    // Two environments that share one entry: each can get its own.
    page.update_in(cx, |p, window, cx| {
        p.open_file(ENV_FILE, window, cx);
        assert_eq!(p.warnings.len(), 2);
    });
    let note = make_secret_at(&page, cx, "\"t\": { \"keystore\": \"rest:dev:t\" } } }");
    assert!(note.contains("rest:qa:t"), "{note}");
    let env = std::fs::read_to_string(d.path().join(ENV_FILE)).unwrap();
    assert!(
        env.contains(r#""prod": { "t": { "keystore": "rest:dev:t" } }"#),
        "{env}"
    );
    page.read_with(cx, |p, _| assert!(p.warnings.is_empty()));
}

#[test]
fn make_secret_says_when_the_file_on_disk_still_has_the_old_text() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = tempfile::tempdir().unwrap();
    let env = d.path().join(ENV_FILE);
    std::fs::write(&env, PLAIN_ENV).unwrap();
    let (engine, _) = keystore(d.path().into(), Keystore::default());
    let (page, cx) = open_with(app, d.path().to_path_buf(), engine);
    page.update_in(cx, |p, window, cx| {
        p.open_file(ENV_FILE, window, cx);
        p.focus_editor(window, cx);
        // Typed over the value on disk, and not saved.
        let e = p.open.as_ref().unwrap().editor.clone();
        let text = PLAIN_ENV.replace("marker-dev", "marker-new");
        e.update(cx, |e, cx| e.set_value(text, window, cx));
        p.parse(cx);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let note = make_secret_at(&page, cx, "marker-new");
    assert!(
        note.contains("not saved") && note.contains("Ctrl+S"),
        "{note}"
    );
    assert_eq!(std::fs::read_to_string(&env).unwrap(), PLAIN_ENV);
    cx.simulate_keystrokes("ctrl-s");
    assert!(
        !std::fs::read_to_string(&env)
            .unwrap()
            .contains("marker-dev")
    );
    // Saved text says nothing of the kind.
    let note = make_secret_at(&page, cx, "marker-prod");
    assert!(!note.contains("not saved"), "{note}");
}

/// The file is replaced whole: when that fails, all of it is still there.
#[test]
fn a_file_that_cannot_be_written_keeps_its_text() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = tempfile::tempdir().unwrap();
    let env = d.path().join(ENV_FILE);
    std::fs::write(&env, PLAIN_ENV).unwrap();
    // A folder where the new text would be written first.
    let tmp = format!(".{ENV_FILE}.{}.pabrica-tmp", std::process::id());
    std::fs::create_dir(d.path().join(tmp)).unwrap();
    let (engine, store) = keystore(d.path().into(), Keystore::default());
    let (page, cx) = open_with(app, d.path().to_path_buf(), engine);
    page.update_in(cx, |p, window, cx| {
        p.open_file(ENV_FILE, window, cx);
        p.focus_editor(window, cx);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let note = make_secret_at(&page, cx, "marker-dev");
    assert!(note.contains("still in a file"), "{note}");
    assert_eq!(std::fs::read_to_string(&env).unwrap(), PLAIN_ENV);
    assert!(store.lock().unwrap().values.contains_key("rest:dev:token"));
    let note = page.update_in(cx, |p, window, cx| {
        p.save(window, cx);
        p.note.clone().unwrap()
    });
    assert!(note.contains("Could not save"), "{note}");
}

#[cfg(windows)]
#[test]
fn a_save_waits_out_a_short_lock_and_keeps_the_text_after_a_long_one() {
    use std::os::windows::fs::OpenOptionsExt as _;
    let mut app = gpui::TestAppContext::single();
    let d = folder();
    let file = d.path().join("cc.http");
    let (page, cx) = open(&mut app, d.path().to_path_buf());
    // As a virus scanner has it: others may read it, and nothing else.
    let lock = || {
        let mut o = std::fs::OpenOptions::new();
        o.read(true).share_mode(1).open(&file).unwrap()
    };
    let note = |cx: &mut VisualTestContext| page.read_with(cx, |p, _| p.note.clone().unwrap());
    let wait = |cx: &mut VisualTestContext, ms| {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(ms));
        cx.run_until_parked();
    };
    type_at_end(&page, cx, "\n# mine\n");
    let held = lock();
    page.update_in(cx, |p, window, cx| p.save(window, cx));
    wait(cx, 50);
    drop(held);
    wait(cx, 50);
    assert!(note(cx).starts_with("Saved"), "{}", note(cx));
    let saved = std::fs::read_to_string(&file).unwrap();
    assert!(saved.ends_with("# mine\n"));

    type_at_end(&page, cx, "# more\n");
    let held = lock();
    page.update_in(cx, |p, window, cx| p.save(window, cx));
    for _ in 0..10 {
        wait(cx, 50);
    }
    drop(held);
    // It has given up, so nothing is written later.
    wait(cx, 1000);
    assert!(note(cx).contains("Could not save"), "{}", note(cx));
    assert!(page.read_with(cx, |p, cx| p.dirty(cx)));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), saved);
}

#[cfg(windows)]
#[test]
fn a_short_lock_neither_stops_save_all_nor_asks_twice() {
    use gpui_component::WindowExt as _;
    use std::os::windows::fs::OpenOptionsExt as _;
    let mut app = gpui::TestAppContext::single();
    let d = folder();
    let (a, b) = (d.path().join("a.http"), d.path().join("cc.http"));
    std::fs::write(&a, LISTED).unwrap();
    let (page, cx) = open(&mut app, d.path().to_path_buf());
    // Others may read and write it, and not replace it.
    let lock = |p: &std::path::Path| {
        let mut o = std::fs::OpenOptions::new();
        o.read(true).share_mode(3).open(p).unwrap()
    };
    let wait = |cx: &mut VisualTestContext| {
        for _ in 0..10 {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(50));
            cx.run_until_parked();
        }
    };
    for name in ["a.http", "cc.http"] {
        page.update_in(cx, |p, window, cx| p.open_file(name, window, cx));
        type_at_end(&page, cx, "# mine\n");
    }
    let held = lock(&b);
    page.update_in(cx, |p, window, cx| p.save_all(window, cx));
    drop(held);
    wait(cx);
    assert!(page.read_with(cx, |p, cx| p.unsaved(cx).is_empty()));
    for p in [&a, &b] {
        assert!(std::fs::read_to_string(p).unwrap().ends_with("# mine\n"));
    }

    // Ctrl+S twice, and then the file changes while both wait.
    page.update_in(cx, |p, window, cx| p.open_file("cc.http", window, cx));
    type_at_end(&page, cx, "# more\n");
    let held = lock(&b);
    for _ in 0..2 {
        page.update_in(cx, |p, window, cx| p.save(window, cx));
    }
    std::fs::write(&b, "### Theirs\nGET https://t\n").unwrap();
    drop(held);
    wait(cx);
    let asks = |cx: &mut VisualTestContext| cx.update(|w, cx| w.has_active_dialog(cx));
    assert!(asks(cx));
    cx.update(|w, cx| w.close_dialog(cx));
    cx.run_until_parked();
    assert!(!asks(cx), "one question");
}

fn set_style(vim: bool, cx: &mut VisualTestContext) {
    use crate::keymap::{self, KeymapStyle};
    let style = match vim {
        true => KeymapStyle::Vim,
        false => KeymapStyle::Default,
    };
    cx.update(|_, cx| {
        keymap::bind(cx);
        keymap::apply(&Default::default(), style, cx);
    });
}

#[test]
fn undo_after_a_reload_asks_before_it_drops_the_change_in_every_mode() {
    for (vim, keys) in [(false, "ctrl-z"), (true, "u"), (true, "ctrl-z")] {
        let mut app = gpui::TestAppContext::single();
        let d = folder();
        let file = d.path().join("cc.http");
        let (page, cx) = open(&mut app, d.path().to_path_buf());
        set_style(vim, cx);
        page.update_in(cx, |p, window, cx| {
            p.set_vim(vim, cx);
            p.focus_editor(window, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        // In vim mode, Ctrl+Z is for insert mode.
        if vim && keys == "ctrl-z" {
            cx.simulate_keystrokes("i");
        }
        std::fs::write(&file, LISTED).unwrap();
        page.update_in(cx, |p, window, cx| p.reload(window, cx));
        let text = |cx: &mut VisualTestContext| page.read_with(cx, |p, cx| p.text(cx)).unwrap();
        assert_eq!(text(cx), LISTED);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes(keys);
        assert_eq!(text(cx), FILE, "{vim} {keys}");
        cx.simulate_keystrokes("ctrl-s");
        assert!(asks(cx), "{vim} {keys}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), LISTED);
    }
}

#[cfg(windows)]
#[test]
fn the_save_keys_wait_out_a_lock_in_every_mode() {
    use std::os::windows::fs::OpenOptionsExt as _;
    for (vim, keys) in [
        (false, "ctrl-s"),
        (true, "ctrl-s"),
        (true, "i ctrl-s"),
        (true, ": w enter"),
    ] {
        let mut app = gpui::TestAppContext::single();
        let d = folder();
        let file = d.path().join("cc.http");
        let (page, cx) = open(&mut app, d.path().to_path_buf());
        set_style(vim, cx);
        page.update_in(cx, |p, window, cx| {
            p.set_vim(vim, cx);
            p.focus_editor(window, cx);
        });
        type_at_end(&page, cx, "# mine\n");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let mut o = std::fs::OpenOptions::new();
        let held = o.read(true).share_mode(1).open(&file).unwrap();
        for key in keys.split(' ') {
            cx.simulate_keystrokes(key);
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        let note = page.read_with(cx, |p, _| p.note.clone().unwrap());
        assert!(note.contains("Could not save"), "{vim} {keys}: {note}");
        drop(held);
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(50));
        cx.run_until_parked();
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.ends_with("# mine\n"), "{vim} {keys}");
    }
}

const LISTED: &str = "### A\nGET https://a\n\n### B\nGET https://b\n";

fn type_at_end(page: &Entity<RestPage>, cx: &mut VisualTestContext, more: &str) {
    page.update_in(cx, |p, window, cx| {
        let e = p.open.as_ref().unwrap().editor.clone();
        let text = format!("{}{more}", e.read(cx).value());
        e.update(cx, |e, cx| e.set_value(text, window, cx));
        p.parse(cx);
    });
}

fn asks(cx: &mut VisualTestContext) -> bool {
    cx.run_until_parked();
    cx.update(gpui_component::WindowExt::has_active_dialog)
}

#[test]
fn a_file_changed_on_disk_is_read_again_and_a_save_keeps_the_change() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = tempfile::tempdir().unwrap();
    let (a, env) = (d.path().join("a.http"), d.path().join(ENV_FILE));
    std::fs::write(&a, LISTED).unwrap();
    std::fs::write(&env, PLAIN_ENV).unwrap();
    let (page, cx) = open(app, d.path().to_path_buf());
    page.update_in(cx, |p, window, cx| {
        p.jump_to(4, window, cx);
        p.history = vec![past("A")];
        window.focus(&p.list_focus, cx);
    });
    let more = format!("{LISTED}\n### C\nGET https://c\n");
    std::fs::write(&a, &more).unwrap();
    page.update_in(cx, |p, window, cx| {
        p.reload(window, cx);
        assert_eq!(p.text(cx).unwrap(), more);
        assert_eq!(
            (p.rows.len(), p.current_request(cx)),
            (3, Some(1)),
            "the cursor stays"
        );
        assert_eq!(p.history.len(), 1);
        assert!(
            p.list_focus.is_focused(window),
            "the keys stay where they were"
        );
        assert!(!p.dirty(cx));
        p.save(window, cx);
    });
    assert_eq!(std::fs::read_to_string(&a).unwrap(), more);
    // Shorter than where the cursor was.
    std::fs::write(&a, "GET https://z").unwrap();
    page.update_in(cx, |p, window, cx| p.reload(window, cx));
    assert_eq!(
        page.read_with(cx, |p, cx| p.text(cx).unwrap()),
        "GET https://z"
    );
    page.update_in(cx, |p, window, cx| p.open_file(ENV_FILE, window, cx));
    let changed = PLAIN_ENV.replace("https://prod", "https://new");
    std::fs::write(&env, &changed).unwrap();
    page.update_in(cx, |p, window, cx| p.reload(window, cx));
    assert_eq!(page.read_with(cx, |p, cx| p.text(cx).unwrap()), changed);
    assert!(!asks(cx));
}

#[test]
fn a_save_over_a_change_on_disk_writes_nothing_until_i_choose() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = tempfile::tempdir().unwrap();
    let a = d.path().join("a.http");
    std::fs::write(&a, LISTED).unwrap();
    std::fs::write(d.path().join("b.http"), "GET https://b\n").unwrap();
    let (page, cx) = open(app, d.path().to_path_buf());
    let disk = || std::fs::read_to_string(&a).unwrap();
    type_at_end(&page, cx, "# mine\n");
    let mine = format!("{LISTED}# mine\n");
    let theirs = format!("{LISTED}# theirs\n");
    std::fs::write(&a, &theirs).unwrap();
    // My edits stay, through another file and back too.
    page.update_in(cx, |p, window, cx| {
        p.reload(window, cx);
        assert!(p.note.as_ref().unwrap().contains("changed on disk"));
        p.open_file("b.http", window, cx);
        p.open_file("a.http", window, cx);
        assert_eq!(p.text(cx).unwrap(), mine);
        p.save(window, cx);
    });
    assert_eq!(disk(), theirs, "nothing is written");
    assert!(asks(cx));
    page.update_in(cx, |p, window, cx| {
        gpui_component::WindowExt::close_all_dialogs(window, cx);
        p.keep_theirs("a.http", window, cx);
        assert_eq!(p.text(cx).unwrap(), theirs);
        assert!(!p.dirty(cx));
    });
    type_at_end(&page, cx, "# mine\n");
    std::fs::write(&a, LISTED).unwrap();
    page.update_in(cx, |p, window, cx| p.save(window, cx));
    assert!(asks(cx));
    // It changed again while the question was up: that one is asked about too.
    std::fs::write(&a, "# third\n").unwrap();
    page.update_in(cx, |p, window, cx| {
        gpui_component::WindowExt::close_all_dialogs(window, cx);
        p.save_over("a.http", Some(LISTED.into()), window, cx);
    });
    assert_eq!(disk(), "# third\n");
    assert!(asks(cx));
    page.update_in(cx, |p, window, cx| {
        gpui_component::WindowExt::close_all_dialogs(window, cx);
        p.save_over("a.http", Some("# third\n".into()), window, cx);
    });
    assert_eq!(disk(), format!("{theirs}# mine\n"));
    assert!(!asks(cx));
}

#[test]
fn a_file_deleted_on_disk_is_said_and_unsaved_edits_stay() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = tempfile::tempdir().unwrap();
    let a = d.path().join("a.http");
    std::fs::write(&a, LISTED).unwrap();
    std::fs::write(d.path().join("b.http"), "GET https://b\n").unwrap();
    let (page, cx) = open(app, d.path().to_path_buf());
    type_at_end(&page, cx, "# mine\n");
    std::fs::remove_file(&a).unwrap();
    page.update_in(cx, |p, window, cx| {
        p.reload(window, cx);
        assert!(p.note.as_ref().unwrap().contains("deleted"));
        assert_eq!(p.open_name(), Some("a.http"));
        assert!(p.files.contains(&"a.http".to_owned()), "still in the list");
        p.save(window, cx);
    });
    assert!(!a.exists() && asks(cx), "it is not made again unasked");
    page.update_in(cx, |p, window, cx| {
        gpui_component::WindowExt::close_all_dialogs(window, cx);
        p.save_over("a.http", None, window, cx);
    });
    assert_eq!(
        std::fs::read_to_string(&a).unwrap(),
        format!("{LISTED}# mine\n")
    );
    // With nothing unsaved, the page goes on to a file that exists.
    std::fs::remove_file(&a).unwrap();
    page.update_in(cx, |p, window, cx| {
        p.reload(window, cx);
        assert_eq!(p.open_name(), Some("b.http"));
        assert!(p.note.as_ref().unwrap().contains("a.http was deleted"));
    });
}

#[test]
fn make_secret_keeps_what_changed_on_disk() {
    for unsaved in [false, true] {
        let mut app = gpui::TestAppContext::single();
        let app = &mut app;
        let d = tempfile::tempdir().unwrap();
        let env = d.path().join(ENV_FILE);
        std::fs::write(&env, PLAIN_ENV).unwrap();
        let (engine, _) = keystore(d.path().into(), Keystore::default());
        let (page, cx) = open_with(app, d.path().to_path_buf(), engine);
        page.update_in(cx, |p, window, cx| {
            p.open_file(ENV_FILE, window, cx);
            p.focus_editor(window, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        if unsaved {
            type_at_end(&page, cx, "\n");
        }
        let theirs = PLAIN_ENV.replace("https://prod", "https://theirs");
        std::fs::write(&env, &theirs).unwrap();
        make_secret_at(&page, cx, "marker-dev");
        let moved = theirs.replace("\"marker-dev\"", r#"{ "keystore": "rest:dev:token" }"#);
        assert_eq!(std::fs::read_to_string(&env).unwrap(), moved);
        cx.simulate_keystrokes("ctrl-s");
        assert_eq!(asks(cx), unsaved);
        assert_eq!(
            std::fs::read_to_string(&env).unwrap(),
            moved,
            "a save drops nothing"
        );
    }
}

#[test]
fn the_page_sees_a_change_by_itself() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("a.http"), LISTED).unwrap();
    let (page, cx) = open(app, d.path().to_path_buf());
    page.update_in(cx, |p, window, cx| p.watch(window, cx));
    std::fs::write(d.path().join("a.http"), "GET https://new\n").unwrap();
    std::fs::write(d.path().join("b.http"), "GET https://b\n").unwrap();
    let seen = (0..300).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(20));
        cx.run_until_parked();
        page.read_with(cx, |p, cx| {
            p.text(cx).as_deref() == Some("GET https://new\n") && p.files.len() == 2
        })
    });
    assert!(seen);
}

#[test]
fn every_unsaved_file_is_named_and_saved_before_quitting() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = tempfile::tempdir().unwrap();
    for n in ["a.http", "b.http"] {
        std::fs::write(d.path().join(n), LISTED).unwrap();
    }
    let (page, cx) = open(app, d.path().to_path_buf());
    assert!(cx.update(|_, cx| crate::unsaved::names(cx)).is_empty());
    let unsaved = |cx: &mut VisualTestContext| cx.update(|_, cx| crate::unsaved::names(cx));
    type_at_end(&page, cx, "# mine\n");
    page.update_in(cx, |p, window, cx| p.open_file("b.http", window, cx));
    assert_eq!(
        unsaved(cx),
        ["a.http (REST)"],
        "one that is not open counts"
    );
    type_at_end(&page, cx, "# mine\n");
    assert_eq!(unsaved(cx), ["a.http (REST)", "b.http (REST)"]);
    // One of them changed on disk: that one is asked about and stays unsaved.
    std::fs::write(d.path().join("a.http"), "# theirs\n").unwrap();
    page.update_in(cx, |p, window, cx| p.save_all(window, cx));
    assert!(asks(cx));
    assert_eq!(unsaved(cx), ["a.http (REST)"]);
    let disk = |n: &str| std::fs::read_to_string(d.path().join(n)).unwrap();
    assert_eq!(
        (disk("a.http"), disk("b.http")),
        ("# theirs\n".into(), format!("{LISTED}# mine\n"))
    );
}

#[test]
fn a_save_of_text_that_undo_brought_back_asks_first() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = tempfile::tempdir().unwrap();
    let a = d.path().join("a.http");
    std::fs::write(&a, LISTED).unwrap();
    let (page, cx) = open(app, d.path().to_path_buf());
    let theirs = format!("{LISTED}# theirs\n");
    std::fs::write(&a, &theirs).unwrap();
    page.update_in(cx, |p, window, cx| {
        p.reload(window, cx);
        p.focus_editor(window, cx);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.simulate_keystrokes("ctrl-z");
    assert_eq!(
        page.read_with(cx, |p, cx| p.text(cx).unwrap()),
        LISTED,
        "undo works"
    );
    page.update_in(cx, |p, window, cx| p.save(window, cx));
    assert_eq!(std::fs::read_to_string(&a).unwrap(), theirs);
    assert!(asks(cx));
    page.update_in(cx, |p, window, cx| {
        gpui_component::WindowExt::close_all_dialogs(window, cx);
        p.save_over("a.http", Some(theirs.clone()), window, cx);
    });
    assert_eq!(std::fs::read_to_string(&a).unwrap(), LISTED);
    assert!(!asks(cx));
}

#[test]
fn a_rename_cannot_take_the_name_of_a_file_with_unsaved_edits() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = tempfile::tempdir().unwrap();
    for n in ["a.http", "b.http"] {
        std::fs::write(d.path().join(n), LISTED).unwrap();
    }
    let (page, cx) = open(app, d.path().to_path_buf());
    type_at_end(&page, cx, "# mine\n");
    // Gone from disk, so only the unsaved text still has the name.
    std::fs::remove_file(d.path().join("a.http")).unwrap();
    page.update_in(cx, |p, window, cx| {
        p.open_file("b.http", window, cx);
        p.start_rename("b.http", window, cx);
        p.finish_rename("A", window, cx);
        assert!(
            p.renaming
                .as_ref()
                .unwrap()
                .error
                .as_ref()
                .unwrap()
                .contains("unsaved")
        );
        assert!(d.path().join("b.http").exists());
        p.create_file("a", window, cx);
        assert!(p.note.as_ref().unwrap().contains("already exists"));
        assert!(!d.path().join("a.http").exists());
        p.open_file("a.http", window, cx);
        assert_eq!(p.text(cx).unwrap(), format!("{LISTED}# mine\n"));
    });
}

#[test]
fn the_page_watches_again_when_the_folder_comes_back() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = tempfile::tempdir().unwrap();
    let rest = d.path().join("rest");
    std::fs::create_dir(&rest).unwrap();
    let (page, cx) = open(app, rest.clone());
    page.update_in(cx, |p, window, cx| p.keep_watching(window, cx));
    assert!(page.read_with(cx, |p, _| p.watcher.is_some()));
    let later = |cx: &mut VisualTestContext| {
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(6));
        cx.run_until_parked();
    };
    std::fs::remove_dir(&rest).unwrap();
    later(cx);
    assert!(page.read_with(cx, |p, _| p.watcher.is_none()));
    std::fs::create_dir(&rest).unwrap();
    std::fs::write(rest.join("a.http"), LISTED).unwrap();
    later(cx);
    page.read_with(cx, |p, _| {
        assert!(p.watcher.is_some());
        assert_eq!(p.open_name(), Some("a.http"));
    });
}

#[test]
fn make_secret_warns_when_the_file_has_another_name_on_disk() {
    for file in [ENV_FILE, "a.http"] {
        let mut app = gpui::TestAppContext::single();
        let app = &mut app;
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(ENV_FILE), PLAIN_ENV).unwrap();
        let http = "@api_key = marker-dev\nGET https://a\n";
        std::fs::write(d.path().join("a.http"), http).unwrap();
        let other = d.path().join("other.txt");
        std::fs::hard_link(d.path().join(file), &other).unwrap();
        let (engine, _) = keystore(d.path().into(), Keystore::default());
        let (page, cx) = open_with(app, d.path().to_path_buf(), engine);
        page.update_in(cx, |p, window, cx| {
            p.open_file(file, window, cx);
            p.focus_editor(window, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let note = make_secret_at(&page, cx, "marker-dev");
        assert!(
            !note.contains("Moved") && note.contains("hard link"),
            "{note}"
        );
        assert!(
            std::fs::read_to_string(&other)
                .unwrap()
                .contains("marker-dev")
        );
    }
}

/// Undo, then one more letter: the text is a new one, but still without the outside change.
#[test]
fn a_save_after_undo_and_more_typing_still_asks() {
    for through in ["typing", "another file", "save all"] {
        let mut app = gpui::TestAppContext::single();
        let app = &mut app;
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a.http");
        std::fs::write(&a, LISTED).unwrap();
        std::fs::write(d.path().join("b.http"), LISTED).unwrap();
        let (page, cx) = open(app, d.path().to_path_buf());
        let theirs = format!("{LISTED}# theirs\n");
        std::fs::write(&a, &theirs).unwrap();
        page.update_in(cx, |p, window, cx| {
            p.reload(window, cx);
            p.focus_editor(window, cx);
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes("ctrl-z");
        if through != "typing" {
            page.update_in(cx, |p, window, cx| {
                p.open_file("b.http", window, cx);
                p.open_file("a.http", window, cx);
            });
        }
        type_at_end(&page, cx, "x");
        page.update_in(cx, |p, window, cx| match through {
            "save all" => p.save_all(window, cx),
            _ => p.save(window, cx),
        });
        assert_eq!(std::fs::read_to_string(&a).unwrap(), theirs, "{through}");
        assert!(asks(cx), "{through}");
        page.update_in(cx, |p, window, cx| {
            gpui_component::WindowExt::close_all_dialogs(window, cx);
            p.save_over("a.http", Some(theirs.clone()), window, cx);
        });
        assert_eq!(std::fs::read_to_string(&a).unwrap(), format!("{LISTED}x"));
        // Answered once, so the next save does not ask.
        type_at_end(&page, cx, "y");
        page.update_in(cx, |p, window, cx| p.save(window, cx));
        assert!(!asks(cx));
        assert_eq!(std::fs::read_to_string(&a).unwrap(), format!("{LISTED}xy"));
    }
}

#[test]
fn a_folder_made_again_between_two_checks_is_watched() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = tempfile::tempdir().unwrap();
    let rest = d.path().join("rest");
    std::fs::create_dir(&rest).unwrap();
    let (page, cx) = open(app, rest.clone());
    page.update_in(cx, |p, window, cx| p.keep_watching(window, cx));
    std::fs::remove_dir(&rest).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));
    std::fs::create_dir(&rest).unwrap();
    std::fs::write(rest.join("a.http"), LISTED).unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(6));
    cx.run_until_parked();
    assert_eq!(
        page.read_with(cx, |p, _| p.open_name().map(str::to_owned)),
        Some("a.http".into())
    );
    std::fs::write(rest.join("a.http"), "GET https://new\n").unwrap();
    let seen = (0..300).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(20));
        cx.run_until_parked();
        page.read_with(cx, |p, cx| {
            p.text(cx).as_deref() == Some("GET https://new\n")
        })
    });
    assert!(seen, "the new folder is watched");
}

/// The save in between does not make the older text safe.
#[test]
fn undoing_past_a_save_to_the_text_before_a_reload_asks() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = tempfile::tempdir().unwrap();
    let a = d.path().join("a.http");
    std::fs::write(&a, LISTED).unwrap();
    let (page, cx) = open(app, d.path().to_path_buf());
    let theirs = format!("{LISTED}# theirs\n");
    std::fs::write(&a, &theirs).unwrap();
    page.update_in(cx, |p, window, cx| {
        p.reload(window, cx);
        let e = p.open.as_ref().unwrap().editor.clone();
        e.update(cx, |e, cx| e.insert("x", window, cx));
        p.save(window, cx);
        p.focus_editor(window, cx);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let saved = std::fs::read_to_string(&a).unwrap();
    assert!(saved.contains('x') && saved.contains("# theirs"));
    cx.simulate_keystrokes("ctrl-z ctrl-z");
    assert_eq!(page.read_with(cx, |p, cx| p.text(cx).unwrap()), LISTED);
    page.update_in(cx, |p, window, cx| p.save(window, cx));
    assert!(asks(cx));
    assert_eq!(std::fs::read_to_string(&a).unwrap(), saved);
}

/// A plain save after it still notices what changed on disk meanwhile.
#[test]
fn unsaved_edits_come_back_from_the_recovery_file() {
    let d = tempfile::tempdir().unwrap();
    let a = d.path().join("a.http");
    std::fs::write(&a, LISTED).unwrap();
    std::fs::write(d.path().join("b.http"), LISTED).unwrap();
    let mut app = gpui::TestAppContext::single();
    let (page, cx) = open(&mut app, d.path().to_path_buf());
    let lost = page.update_in(cx, |p, window, cx| {
        for name in ["a.http", "b.http"] {
            p.open_file(name, window, cx);
            let e = p.open.as_ref().unwrap().editor.clone();
            e.update(cx, |e, cx| e.insert("x", window, cx));
        }
        p.lost(cx)
    });
    assert_eq!(lost.len(), 2);
    page.update(cx, |p, cx| {
        p.open.as_mut().unwrap().undone = true;
        assert_eq!(p.lost(cx)[0].base, None);
    });

    std::fs::write(&a, "GET https://theirs.example\n").unwrap();
    let mut app = gpui::TestAppContext::single();
    let (page, cx) = open(&mut app, d.path().to_path_buf());
    page.update_in(cx, |p, window, cx| {
        for l in lost.clone() {
            assert!(p.take_back(l, window, cx));
        }
        let names = |all: Vec<crate::recovery::Lost>| {
            let mut all: Vec<_> = all.into_iter().map(|l| (l.name, l.text)).collect();
            all.sort();
            all
        };
        assert_eq!(names(p.lost(cx)), names(lost));
        p.open_file("a.http", window, cx);
        p.save(window, cx);
    });
    assert!(asks(cx));
    assert!(std::fs::read_to_string(&a).unwrap().contains("theirs"));
}

/// It can hold a password, so it never goes to the clipboard.
#[test]
fn older_text_of_a_file_comes_back_as_a_file_of_its_own() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("a.http"), LISTED).unwrap();
    std::fs::write(d.path().join("a (recovered).http"), LISTED).unwrap();
    let mut app = gpui::TestAppContext::single();
    let (page, cx) = open(&mut app, d.path().to_path_buf());
    let lost = |name: &str, text: &str| crate::recovery::Lost {
        kind: disk::KIND.into(),
        name: name.into(),
        text: text.into(),
        base: Some(LISTED.into()),
    };
    page.update_in(cx, |p, window, cx| {
        for text in [
            "GET https://new\n",
            "GET https://old\n",
            "GET https://older\n",
        ] {
            assert!(p.take_back(lost("a.http", text), window, cx));
        }
        for text in ["{}", "{ }"] {
            assert!(p.take_back(lost(ENV_FILE, text), window, cx));
        }
        let names = p.unsaved(cx);
        assert!(names.contains(&"a.http (REST)".into()));
        for name in [
            "a (recovered 2).http",
            "a (recovered 3).http",
            "http-client.env (recovered).http",
        ] {
            assert!(names.contains(&format!("{name} (REST)")), "{names:?}");
            assert!(p.files.contains(&name.to_owned()));
            assert!(!d.path().join(name).exists());
        }
        p.open_file("a (recovered 2).http", window, cx);
        assert_eq!(p.text(cx).as_deref(), Some("GET https://old\n"));
        p.save(window, cx);
    });
    assert!(!asks(cx));
    let saved = std::fs::read_to_string(d.path().join("a (recovered 2).http"));
    assert_eq!(saved.unwrap(), "GET https://old\n");
}

#[test]
fn new_lines_use_the_files_own_line_ending() {
    let mut app = gpui::TestAppContext::single();
    let app = &mut app;
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("a.http"), "GET https://a\r\n").unwrap();
    let (page, cx) = open(app, d.path().to_path_buf());
    page.update_in(cx, |p, window, cx| {
        p.open_file("a.http", window, cx);
        p.focus_editor(window, cx);
        p.vim = None;
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let text = |cx: &mut VisualTestContext| {
        page.read_with(cx, |p, cx| {
            let e = p.open.as_ref().unwrap().editor.read(cx);
            e.value().to_string()
        })
    };
    cx.simulate_keystrokes("end enter x");
    assert_eq!(text(cx), "GET https://a\r\nx\r\n");
    page.update_in(cx, |p, window, cx| p.new_request(window, cx));
    assert_eq!(text(cx).matches('\n').count(), 5);
    assert_eq!(text(cx).matches("\r\n").count(), 5);
}

/// Without this, only emptying its text stops every quit from asking.
#[test]
fn an_unsaved_file_that_was_never_on_disk_can_be_discarded() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("a.http"), LISTED).unwrap();
    let mut app = gpui::TestAppContext::single();
    let (page, cx) = open(&mut app, d.path().to_path_buf());
    let lost = |text: &str| crate::recovery::Lost {
        kind: disk::KIND.into(),
        name: "a.http".into(),
        text: text.into(),
        base: Some(LISTED.into()),
    };
    page.update_in(cx, |p, window, cx| {
        for text in [
            "GET https://new\n",
            "GET https://old\n",
            "GET https://older\n",
        ] {
            assert!(p.take_back(lost(text), window, cx));
        }
        p.focus_editor(window, cx);
    });
    let press = |keys: &str, cx: &mut VisualTestContext| {
        for k in keys.split(' ') {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.simulate_keystrokes(k);
            cx.run_until_parked();
        }
    };
    let unsaved = |cx: &mut VisualTestContext| page.read_with(cx, |p, cx| p.unsaved(cx));
    // a.http is on disk, so its text is not the only copy.
    assert!(cx.debug_bounds("rest-discard").is_none());
    assert_eq!(unsaved(cx).len(), 3);

    // Open in the editor. Esc and Enter keep it.
    let (one, two) = ("a (recovered).http", "a (recovered 2).http");
    page.update_in(cx, |p, window, cx| {
        p.open_file(one, window, cx);
        p.focus_editor(window, cx);
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("rest-discard").is_some());
    press("ctrl-shift-delete", cx);
    assert!(asks(cx));
    press("enter escape", cx);
    assert_eq!(unsaved(cx).len(), 3);
    press("ctrl-shift-delete alt-d", cx);
    assert!(!asks(cx));
    page.read_with(cx, |p, _| {
        assert_ne!(p.open_name(), Some(one));
        assert!(!p.files.contains(&one.to_owned()));
    });
    assert_eq!(unsaved(cx).len(), 2);

    // Not open, under the list's cursor: the open file and its edits are left alone.
    page.update_in(cx, |p, window, cx| {
        p.open_file("a.http", window, cx);
        window.focus(&p.list_focus, cx);
        p.in_list = true;
        p.cursor_to_file(two);
    });
    press("ctrl-shift-delete alt-d", cx);
    assert_eq!(unsaved(cx), ["a.http (REST)"]);
    assert!(page.read_with(cx, |p, cx| p.text(cx).unwrap().contains("new")));

    // The environments template, which has no file yet either.
    page.update_in(cx, |p, window, cx| {
        p.open_file(ENV_FILE, window, cx);
        p.focus_editor(window, cx);
    });
    assert_eq!(unsaved(cx).len(), 2);
    // From its right-click menu, where Discard is the only item.
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let row = cx.debug_bounds("rest-file-http-client.env.json").unwrap();
    let right = gpui::MouseButton::Right;
    cx.simulate_mouse_down(row.center(), right, gpui::Modifiers::none());
    cx.simulate_mouse_up(row.center(), right, gpui::Modifiers::none());
    cx.run_until_parked();
    press("down enter", cx);
    assert!(asks(cx));
    press("alt-d", cx);
    assert_eq!(unsaved(cx), ["a.http (REST)"]);
    let on_disk = std::fs::read_dir(d.path()).unwrap().count();
    assert_eq!(on_disk, 1);
}

#[test]
fn discarding_the_only_file_gives_the_keys_to_the_list() {
    discard_the_only_file(false, "ctrl-shift-delete");
    discard_the_only_file(true, "ctrl-shift-delete");
    discard_the_only_file(true, "i ctrl-shift-delete");
}

fn discard_the_only_file(vim: bool, keys: &str) {
    let d = tempfile::tempdir().unwrap();
    let mut app = gpui::TestAppContext::single();
    let (page, cx) = open(&mut app, d.path().to_path_buf());
    set_style(vim, cx);
    page.update_in(cx, |p, window, cx| {
        p.set_vim(vim, cx);
        p.open_file(ENV_FILE, window, cx);
        p.focus_editor(window, cx);
    });
    let press = |keys: &str, cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
    };
    press(keys, cx);
    press("alt-d", cx);
    page.update_in(cx, |p, window, _| {
        assert!(p.open.is_none() && p.list_focus.is_focused(window));
    });
    press("ctrl-alt-n", cx);
    assert!(page.read_with(cx, |p, _| p.new_file.is_some()));
}

#[test]
fn esc_leaves_a_box_first_and_only_a_secret_is_asked_about() {
    use gpui_component::WindowExt as _;
    for vim in [true, false] {
        let mut app = gpui::TestAppContext::single();
        let d = folder();
        let (page, cx) = open(&mut app, d.path().to_path_buf());
        set_style(vim, cx);
        page.update(cx, |p, cx| p.set_vim(vim, cx));
        page.update_in(cx, |p, window, cx| p.start_new_file(window, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_input("api");
        cx.simulate_keystrokes("escape");
        assert!(
            page.read_with(cx, |p, _| p.new_file.is_some()),
            "vim: {vim}"
        );
        cx.simulate_keystrokes("escape");
        assert!(
            page.read_with(cx, |p, _| p.new_file.is_none()),
            "vim: {vim}"
        );
        page.update_in(cx, |p, window, cx| p.start_new_file(window, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_input("2");
        cx.simulate_keystrokes("escape enter");
        page.read_with(cx, |p, _| assert_eq!(p.open_name(), Some("api2.http")));

        page.update_in(cx, |p, window, cx| {
            p.secrets = vec![("k".into(), false), ("other".into(), false)];
            p.start_secret("k".into(), window, cx)
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_input("hunter2");
        let typed = |cx: &mut VisualTestContext| {
            page.read_with(cx, |p, cx| {
                let (k, i, _) = p.secret_input.as_ref()?;
                Some((k.clone(), i.read(cx).value().to_string()))
            })
        };
        let hunter = Some(("k".to_owned(), "hunter2".to_owned()));
        let asks = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.update(|window, cx| window.has_active_dialog(cx))
        };
        cx.simulate_keystrokes("escape");
        assert!(!asks(cx) && typed(cx) == hunter, "vim: {vim}");
        cx.simulate_keystrokes("escape");
        assert!(asks(cx) && typed(cx) == hunter, "vim: {vim}");
        cx.simulate_keystrokes("escape");
        assert!(!asks(cx) && typed(cx) == hunter, "vim: {vim}");
        // Nor does another environment or another key drop it.
        page.update(cx, |p, cx| p.set_env("prod".into(), cx));
        assert_eq!(typed(cx), hunter);
        page.update_in(cx, |p, window, cx| {
            p.start_secret("other".into(), window, cx)
        });
        assert!(asks(cx) && typed(cx) == hunter);
        cx.simulate_keystrokes("alt-d");
        assert!(!asks(cx));
        assert_eq!(
            typed(cx),
            Some(("other".into(), String::new())),
            "vim: {vim}"
        );
    }
}

/// Waits for the page to say something.
fn noted(page: &Entity<RestPage>, cx: &mut VisualTestContext) -> String {
    for _ in 0..500 {
        cx.run_until_parked();
        if let Some(note) = page.read_with(cx, |p, _| p.note.clone()) {
            return note;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    String::new()
}

#[test]
fn a_refused_secret_is_still_in_its_box_and_the_box_shows_without_its_key() {
    let mut app = gpui::TestAppContext::single();
    let d = folder();
    let refuses = Keystore {
        refuses: true,
        ..Default::default()
    };
    let (engine, store) = keystore(d.path().into(), refuses);
    let (page, cx) = open_with(&mut app, d.path().to_path_buf(), engine);
    page.update_in(cx, |p, window, cx| {
        p.secrets = vec![("k".into(), false)];
        p.start_secret("k".into(), window, cx)
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.simulate_input("hunter2");
    cx.simulate_keystrokes("enter");
    let note = noted(&page, cx);
    assert!(note.contains("Could not store k"), "{note}");
    // The env file has no such key, so the list does not have it either.
    page.update_in(cx, |p, window, cx| {
        assert!(!p.secrets.iter().any(|(k, _)| k == "k"));
        p.start_secret("k".into(), window, cx)
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    store.lock().unwrap().refuses = false;
    page.update(cx, |p, _| p.note = None);
    cx.simulate_keystrokes("enter");
    let note = noted(&page, cx);
    assert!(note.contains("Stored k"), "{note}");
    assert_eq!(store.lock().unwrap().values["k"], "hunter2");
}

#[test]
fn a_short_secret_is_stored_with_a_warning() {
    for (value, warns) in [("12345", true), (" 1234 ", true), ("123456", false)] {
        let mut app = gpui::TestAppContext::single();
        let d = folder();
        let (engine, store) = keystore(d.path().into(), Keystore::default());
        let (page, cx) = open_with(&mut app, d.path().to_path_buf(), engine);
        page.update_in(cx, |p, window, cx| {
            p.note = None;
            p.set_secret("k".into(), value.into(), window, cx)
        });
        let note = noted(&page, cx);
        assert_eq!(note.contains("not hidden"), warns, "{value:?}: {note}");
        assert_eq!(store.lock().unwrap().values["k"], value);
    }
}

#[test]
fn edits_to_a_file_deleted_outside_can_be_discarded() {
    for vim in [true, false] {
        let mut app = gpui::TestAppContext::single();
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a.http");
        std::fs::write(&a, LISTED).unwrap();
        std::fs::write(d.path().join("b.http"), "GET https://b\n").unwrap();
        let (page, cx) = open(&mut app, d.path().to_path_buf());
        set_style(vim, cx);
        page.update_in(cx, |p, _, cx| p.set_vim(vim, cx));
        let press = |keys: &str, cx: &mut VisualTestContext| {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.simulate_keystrokes(keys);
            cx.run_until_parked();
            page.read_with(cx, |p, _| p.note.clone().unwrap_or_default())
        };
        page.update_in(cx, |p, window, cx| p.focus_editor(window, cx));
        type_at_end(&page, cx, "# mine\n");
        std::fs::remove_file(&a).unwrap();
        page.update_in(cx, |p, window, cx| p.reload(window, cx));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("rest-discard").is_some());
        press("ctrl-shift-delete", cx);
        assert!(asks(cx));
        press("alt-d", cx);
        page.read_with(cx, |p, cx| {
            assert!(p.unsaved(cx).is_empty() && !p.files.contains(&"a.http".to_owned()));
        });
        assert!(!a.exists());
    }
}

#[test]
fn normal_mode_has_a_block_over_the_letter_and_insert_mode_has_not() {
    use crate::detail::files::vim_editor::under;
    let mut app = gpui::TestAppContext::single();
    let d = folder();
    let (page, cx) = open(&mut app, d.path().to_path_buf());
    for vim in [true, false] {
        page.update_in(cx, |p, window, cx| {
            p.set_vim(vim, cx);
            p.focus_editor(window, cx);
        });
        cx.simulate_keystrokes("ctrl-home");
        let block = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let (at, letter) = page.read_with(cx, |p, cx| {
                under(p.open.as_ref().unwrap().editor.read(cx)).unwrap()
            });
            let back = cx.update(|_, cx| crate::detail::caret::block_colors(true, cx).0);
            let quads = cx.update(|window, _| window.painted_quads());
            let shown = quads.iter().any(|q| {
                q.background.as_solid() == Some(back)
                    && q.bounds.origin.x.as_f32() > 0.
                    && (q.bounds.origin.y.as_f32() / 2. - f32::from(at.top())).abs() < 2.
            });
            (shown, letter)
        };
        let letters: Vec<char> = FILE.chars().collect();
        if !vim {
            assert!(!block(cx).0, "no block without vim");
            continue;
        }
        assert_eq!(block(cx), (true, letters[0]));
        cx.simulate_keystrokes("l l");
        assert_eq!(block(cx), (true, letters[2]));
        cx.simulate_keystrokes("v l");
        assert_eq!(block(cx), (true, letters[3]), "on the last letter picked");
        cx.simulate_keystrokes("escape i");
        assert!(!block(cx).0, "insert mode has the thin line");
        cx.simulate_keystrokes("escape");
    }
}

#[test]
fn a_key_opens_the_menu_of_a_file_in_the_list() {
    let mut app = gpui::TestAppContext::single();
    app.update(crate::item_menu::init);
    let d = folder();
    let (page, cx) = open(&mut app, d.path().to_path_buf());
    page.update_in(cx, |p, window, cx| p.focus_editor(window, cx));
    cx.simulate_keystrokes("ctrl-shift-e g g");
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.simulate_keystrokes("shift-f10");
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let stack = cx.update(|window, _| window.context_stack());
    assert!(stack.iter().any(|c| c.contains("PopupMenu")));
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert!(page.read_with(cx, |p, _| p.renaming.is_some()), "Rename");
}

#[test]
fn the_response_headers_scroll_by_key_and_the_keys_stay_in_the_response() {
    for vim in [true, false] {
        let mut app = gpui::TestAppContext::single();
        let d = folder();
        let (page, cx) = open(&mut app, d.path().to_path_buf());
        page.update_in(cx, |p, window, cx| {
            p.set_vim(vim, cx);
            p.response = Some(RestResponse {
                status: 200,
                body: "one\ntwo".into(),
                headers: (0..200)
                    .map(|i| (format!("h{i}"), "v".to_owned()))
                    .collect(),
                ..Default::default()
            });
            p.focus_editor(window, cx);
            cx.notify();
        });
        let pane = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            page.update_in(cx, |p, window, cx| p.pane(window, cx))
        };
        let top = |cx: &mut VisualTestContext| {
            page.read_with(cx, |p, _| f32::from(p.headers_scroll.offset().y))
        };
        assert_eq!(pane(cx), Pane::Editor);
        cx.dispatch_action(FocusPaneNext);
        assert_eq!(pane(cx), Pane::Response);
        cx.simulate_keystrokes("alt-v");
        assert_eq!(pane(cx), Pane::Response, "the headers have the keys");
        assert_eq!(top(cx), 0.);
        cx.simulate_keystrokes("shift-g");
        pane(cx);
        assert!(top(cx) < -100., "G goes to the last header");
        cx.simulate_keystrokes("g g");
        pane(cx);
        assert_eq!(top(cx), 0.);
        cx.simulate_keystrokes("ctrl-d d pagedown");
        pane(cx);
        assert!(top(cx) < 0.);
        cx.simulate_keystrokes("alt-v");
        pane(cx);
        assert_eq!(pane(cx), Pane::Response, "the body has them");
        cx.simulate_keystrokes("alt-r");
        pane(cx);
        assert_eq!(pane(cx), Pane::Response, "raw keeps them");
        cx.dispatch_action(FocusPanePrev);
        assert_eq!(pane(cx), Pane::Editor);
    }
}

#[test]
fn a_key_deletes_a_file_after_a_question() {
    for vim in [true, false] {
        for (keys, from_list) in [("ctrl-shift-delete", false), ("delete", true)] {
            let mut app = gpui::TestAppContext::single();
            let d = tempfile::tempdir().unwrap();
            let a = d.path().join("a.http");
            std::fs::write(&a, LISTED).unwrap();
            std::fs::write(d.path().join("b.http"), "GET https://b\n").unwrap();
            let (page, cx) = open(&mut app, d.path().to_path_buf());
            set_style(vim, cx);
            page.update_in(cx, |p, window, cx| {
                p.set_vim(vim, cx);
                p.focus_editor(window, cx);
            });
            let press = |keys: &str, cx: &mut VisualTestContext| {
                cx.update(|window, cx| window.draw(cx).clear(cx));
                cx.simulate_keystrokes(keys);
                cx.run_until_parked();
            };
            if from_list {
                press("ctrl-shift-e", cx);
                press("home", cx);
            }
            press(keys, cx);
            assert!(asks(cx), "vim {vim} {keys}");
            press("escape", cx);
            assert!(!asks(cx) && a.exists(), "vim {vim} {keys}: kept");
            press(keys, cx);
            press("alt-d", cx);
            assert!(!a.exists(), "vim {vim} {keys}");
            page.read_with(cx, |p, _| assert_eq!(p.files, ["b.http"]));
        }
    }
}

#[test]
fn the_response_fills_the_page_moves_beside_the_editor_and_resizes_by_key() {
    for vim in [true, false] {
        let mut app = gpui::TestAppContext::single();
        let d = folder();
        let (page, cx) = open(&mut app, d.path().to_path_buf());
        set_style(vim, cx);
        page.update_in(cx, |p, window, cx| {
            p.set_vim(vim, cx);
            p.response = Some(RestResponse {
                status: 200,
                body: r#"{"id":7,"name":"Door"}"#.into(),
                headers: vec![("content-type".into(), "application/json".into())],
                request_headers: vec![("Accept".into(), "*/*".into())],
                ..Default::default()
            });
            p.focus_editor(window, cx);
        });
        let press = |keys: &str, cx: &mut VisualTestContext| {
            if !keys.is_empty() {
                cx.simulate_keystrokes(keys);
            }
            for _ in 0..2 {
                cx.run_until_parked();
                cx.update(|window, cx| window.draw(cx).clear(cx));
            }
        };
        let at = |id: &'static str, cx: &mut VisualTestContext| cx.debug_bounds(id);
        press("alt-o", cx);
        press("alt-o", cx);
        let (editor, below) = (
            at("rest-editor", cx).unwrap(),
            at("rest-response", cx).unwrap(),
        );
        assert!(below.top() >= editor.bottom(), "below first");

        // From the editor, wider means a bigger editor.
        press("alt-shift-right", cx);
        let smaller = at("rest-response", cx).unwrap();
        assert!(smaller.size.height < below.size.height, "vim {vim}");
        cx.dispatch_action(FocusPaneNext);
        press("alt-shift-right", cx);
        press("alt-shift-right", cx);
        let bigger = at("rest-response", cx).unwrap();
        assert!(bigger.size.height > below.size.height, "vim {vim}");
        page.read_with(cx, |p, _| {
            let kept = p.split.height.unwrap();
            assert!((kept - f32::from(bigger.size.height)).abs() < 3., "{kept}");
        });

        press("alt-o", cx);
        let (editor, beside) = (
            at("rest-editor", cx).unwrap(),
            at("rest-response", cx).unwrap(),
        );
        assert!(beside.left() >= editor.right(), "vim {vim}: beside it");

        cx.dispatch_action(ToggleModalDetail);
        press("", cx);
        assert!(page.read_with(cx, |p, _| p.full), "vim {vim}: full screen");
        let full = at("rest-response", cx).unwrap();
        assert!(full.size.width > beside.size.width);
        // The body is copied as it shows, one field a line.
        press("ctrl-shift-s", cx);
        let copied = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
        assert_eq!(copied, "{\n  \"id\": 7,\n  \"name\": \"Door\"\n}");
        press("alt-v", cx);
        assert!(page.read_with(cx, |p, _| p.show_headers && p.full));
        press("escape", cx);
        assert!(!page.read_with(cx, |p, _| p.full), "vim {vim}: Esc leaves");
        assert!(at("rest-editor", cx).is_some());
    }
}
