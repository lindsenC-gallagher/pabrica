//! Nothing in Ask Claude runs past the panel's edge, however long a title, branch or name is.

use pabrica_core::{ChatId, Page, PrRef, SessionId, fixtures::FakeEngine};
use serde_json::json;

use super::*;
use crate::detail::cut_tests::{Lined, TITLE, WIDTHS, WORD, cut_off};

fn message(role: &str, extra: Value) -> ChatMessage {
    let mut m = json!({ "id": role, "chat": "c", "role": role, "text_md": WORD,
        "at": "2026-12-23T00:00:00Z", "context_label": format!("Row {WORD}") });
    m.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(m).unwrap()
}

fn card(id: &str, state: &str) -> Value {
    json!({ "id": id, "state": state, "footer": WORD, "error": WORD,
        "action": { "kind": "reply", "thread_id": WORD, "body": WORD } })
}

#[test]
fn a_chat_with_long_names_stays_in_the_panel() {
    let mut app = gpui::TestAppContext::single();
    app.update(gpui_component::init);
    let engine = FakeEngine::start();
    let mut panel = None;
    let (_, cx) = app.add_window_view(|window, cx| {
        let p = cx.new(|cx| ChatPanel::new(engine.clone(), window, cx));
        panel = Some(p.clone());
        let lined = cx.new(|_| Lined(p.into()));
        gpui_component::Root::new(lined, window, cx)
    });
    let panel = panel.unwrap();
    let call = |state: &str| json!({ "call_id": state, "method": WORD, "params": { "title": WORD }, "state": state });
    let answer = json!({ "tool_calls": [call("done"), call("awaiting_confirm")],
        "proposals": [card("a", "proposed"), card("b", "posted")] });
    let full = Conversation {
        chat: Some(Chat {
            id: ChatId::from("c"),
            title: TITLE.into(),
            session: SessionId::from("s"),
            allow_writes: false,
            updated_at: chrono::Utc::now(),
            subject: Some(EntityRef::Pr(PrRef {
                provider: "github.com".into(),
                repo: format!("o/{WORD}"),
                number: 1,
            })),
        }),
        messages: vec![message("user", json!({})), message("assistant", answer)],
        busy: true,
        error: Some(WORD.into()),
    };
    let mut wrong = Vec::new();
    for (name, convo) in [("empty", Conversation::default()), ("full", full)] {
        panel.update(cx, |p, cx| {
            p.convo = convo;
            p.model = WORD.into();
            let row = EntityRef::Row(RowId::from("r"));
            let seen = json!({ "page": Page::Board, "focus": row,
                "focus_label": format!("R1 · {TITLE}") });
            p.context = Some(serde_json::from_value(seen).unwrap());
            cx.notify();
        });
        for w in WIDTHS {
            let cut = cut_off(w, cx);
            wrong.extend(cut.iter().map(|c| format!("{name}, {w} px: {c}")));
        }
    }
    assert!(wrong.is_empty(), "cut off:\n{}", wrong.join("\n"));
}

#[test]
fn a_long_label_shows_whole_in_its_own_tooltip() {
    let mut app = gpui::TestAppContext::single();
    app.update(gpui_component::init);
    let engine = FakeEngine::start();
    let mut panel = None;
    let (_, cx) = app.add_window_view(|window, cx| {
        let p = cx.new(|cx| ChatPanel::new(engine.clone(), window, cx));
        panel = Some(p.clone());
        gpui_component::Root::new(p, window, cx)
    });
    let label = json!({ "context_label": "Row with a long name ".repeat(15) });
    panel.unwrap().update(cx, |p, cx| {
        p.convo.messages = vec![message("user", label.clone()), message("user", label)];
        cx.notify();
    });
    let (w, h) = (px(1100.), px(600.));
    cx.simulate_resize(gpui::size(w, h));
    let draw = |cx: &mut gpui::VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    };
    for name in ["chat-with-0", "chat-with-1"] {
        draw(cx);
        let at = cx.debug_bounds(name).expect(name).center();
        cx.simulate_mouse_move(at, None, Default::default());
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        draw(cx);
        let tip = cx.debug_bounds("full-text");
        let tip = tip.unwrap_or_else(|| panic!("{name} has no tooltip"));
        assert!(tip.left() >= px(0.) && tip.right() <= w, "{name}: {tip:?}");
        assert!(tip.bottom() <= h, "{name}: {tip:?}");
        cx.simulate_mouse_move(gpui::point(px(2.), h - px(2.)), None, Default::default());
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
    }
}
