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
    app.update(gpui_component::init);
    let engine = FakeEngine::start();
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
