//! The History page: things you opened, newest first, grouped by day. Owned by stream S12.
//! See `docs/specs/history.md`.

use std::time::Duration;

use chrono::{Datelike, FixedOffset, Local, Offset};
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, Global,
    InteractiveElement, IntoElement, KeyBinding, MouseButton, ParentElement, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Task, Window, div, prelude::*,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::ContextMenuExt as _;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::{ActiveTheme, Sizable, h_flex, v_flex};
use pabrica_core::{
    Command, EngineHandle, EntityKind, EntityRef, HistoryEntry, HistoryFilter, HistoryId, Reply,
    Timestamp, Topic, Topics,
};

/// Ask the shell to open something in pabrica. Both personal pages emit it.
#[derive(Clone, Debug, PartialEq)]
pub struct OpenEntity(pub EntityRef);

/// Entries fetched per page; more load as the selection reaches the end.
pub const PAGE: u32 = 100;

/// The kinds the filter chips offer, in order. Keys `1` to `5` toggle them.
pub const KINDS: [EntityKind; 5] = [
    EntityKind::Row,
    EntityKind::Task,
    EntityKind::Pr,
    EntityKind::WorkItem,
    EntityKind::Todo,
];

pub fn kind_label(k: EntityKind) -> &'static str {
    match k {
        EntityKind::Row => "Row",
        EntityKind::Task => "Task",
        EntityKind::Todo => "Todo",
        EntityKind::Pr => "PR",
        EntityKind::WorkItem => "Work item",
        EntityKind::Url => "Link",
    }
}

/// The local offset now; good enough for grouping by day.
pub fn local_tz() -> FixedOffset {
    Local::now().offset().fix()
}

/// "Today", "Yesterday", "Mon 14 Dec", or with the year when it is not this year.
pub fn day_label(at: Timestamp, now: Timestamp, tz: FixedOffset) -> String {
    let d = at.with_timezone(&tz).date_naive();
    let today = now.with_timezone(&tz).date_naive();
    match (today - d).num_days() {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        _ if d.year() == today.year() => d.format("%a %-d %b").to_string(),
        _ => d.format("%a %-d %b %Y").to_string(),
    }
}

/// Groups entries (already newest first) by local day, keeping their order.
pub fn day_groups(
    entries: &[HistoryEntry],
    now: Timestamp,
    tz: FixedOffset,
) -> Vec<(String, Vec<&HistoryEntry>)> {
    let mut out: Vec<(String, Vec<&HistoryEntry>)> = Vec::new();
    for e in entries {
        let label = day_label(e.visited_at, now, tz);
        match out.last_mut() {
            Some((l, items)) if *l == label => items.push(e),
            _ => out.push((label, vec![e])),
        }
    }
    out
}

/// The filter the page sends; `before` pages backwards.
pub fn filter_for(kinds: &[EntityKind], text: &str, before: Option<Timestamp>) -> HistoryFilter {
    let text = text.trim();
    HistoryFilter {
        kinds: kinds.to_vec(),
        text: (!text.is_empty()).then(|| text.to_string()),
        before,
        limit: PAGE,
    }
}

/// Right-click Copy on an entry: its title, and its link or its ref.
pub fn copy_items(e: &HistoryEntry) -> Vec<(&'static str, String)> {
    let mut out = vec![("Copy title", e.title.clone())];
    if let Some(s) = &e.subtitle {
        out.push(("Copy subtitle", s.clone()));
    }
    out.push(match &e.target {
        EntityRef::Url(u) => ("Copy link", u.clone()),
        other => ("Copy ref", other.key()),
    });
    out
}

/// Turns a chip on or off, keeping [`KINDS`] order.
pub fn toggle_kind(kinds: &[EntityKind], k: EntityKind) -> Vec<EntityKind> {
    let on = !kinds.contains(&k);
    KINDS
        .iter()
        .copied()
        .filter(|x| if *x == k { on } else { kinds.contains(x) })
        .collect()
}

gpui::actions!(
    history,
    [
        SelectPrev,
        SelectNext,
        Open,
        OpenInBrowser,
        OpenInSystemBrowser,
        CopyLink,
        FocusFilter,
        LeaveFilter,
        ClearFilters,
        Kind1,
        Kind2,
        Kind3,
        Kind4,
        Kind5,
        LoadOlder,
        ClearOld,
        ClearAll,
    ]
);

pub const CONTEXT: &str = "History";
const FILTER_CONTEXT: &str = "HistoryFilter";

struct Bound;
impl Global for Bound {}

fn bind(cx: &mut App) {
    if cx.has_global::<Bound>() {
        return;
    }
    cx.set_global(Bound);
    let c = Some(CONTEXT);
    cx.bind_keys(crate::keymap::jump_bindings(CONTEXT));
    cx.bind_keys(crate::keymap::half_bindings(CONTEXT));
    cx.bind_keys([
        KeyBinding::new("up", SelectPrev, c),
        KeyBinding::new("k", SelectPrev, c),
        KeyBinding::new("down", SelectNext, c),
        KeyBinding::new("j", SelectNext, c),
        KeyBinding::new("enter", Open, c),
        KeyBinding::new("o", OpenInBrowser, c),
        KeyBinding::new("ctrl-o", OpenInSystemBrowser, c),
        KeyBinding::new("y", CopyLink, c),
        KeyBinding::new("/", FocusFilter, c),
        KeyBinding::new("escape", ClearFilters, c),
        KeyBinding::new("1", Kind1, c),
        KeyBinding::new("2", Kind2, c),
        KeyBinding::new("3", Kind3, c),
        KeyBinding::new("4", Kind4, c),
        KeyBinding::new("5", Kind5, c),
        KeyBinding::new("m", LoadOlder, c),
        KeyBinding::new("x o", ClearOld, c),
        KeyBinding::new("x x", ClearAll, c),
        KeyBinding::new("escape", LeaveFilter, Some(FILTER_CONTEXT)),
    ]);
}

pub struct HistoryPage {
    engine: EngineHandle,
    entries: Vec<HistoryEntry>,
    kinds: Vec<EntityKind>,
    pub(crate) filter: Entity<InputState>,
    sel: Option<HistoryId>,
    /// The last page came back full, so older entries may exist.
    more: bool,
    error: Option<String>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    /// Take keyboard focus on the first render.
    refocus: bool,
    _subs: Vec<Subscription>,
    _watch: Task<()>,
}

impl EventEmitter<OpenEntity> for HistoryPage {}

impl Focusable for HistoryPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl HistoryPage {
    pub fn new(engine: EngineHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        bind(cx);
        let events = engine.subscribe(Topics::of(&[Topic::History]));
        let watch = cx.spawn(async move |this, cx| {
            while events.recv_async().await.is_ok() {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                while events.try_recv().is_ok() {}
                if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                    break;
                }
            }
        });
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter (/)"));
        let sub = cx.subscribe_in(
            &filter,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => this.refresh(cx),
                InputEvent::PressEnter { .. } => window.focus(&this.focus, cx),
                _ => {}
            },
        );
        let mut page = Self {
            engine,
            entries: Vec::new(),
            kinds: Vec::new(),
            filter,
            sel: None,
            more: false,
            error: None,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            refocus: true,
            _subs: vec![sub],
            _watch: watch,
        };
        page.refresh(cx);
        page
    }

    fn current_filter(&self, before: Option<Timestamp>, cx: &App) -> HistoryFilter {
        filter_for(&self.kinds, &self.filter.read(cx).value(), before)
    }

    /// Reloads the first page.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let filter = self.current_filter(None, cx);
        self.fetch(filter, false, cx);
    }

    fn load_more(&mut self, cx: &mut Context<Self>) {
        if let (true, Some(last)) = (self.more, self.entries.last()) {
            let filter = self.current_filter(Some(last.visited_at), cx);
            self.more = false;
            self.fetch(filter, true, cx);
        }
    }

    fn fetch(&mut self, filter: HistoryFilter, append: bool, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let result = engine.call(Command::HistoryList { filter }).await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Reply::History(list)) => {
                        this.more = list.len() as u32 >= PAGE;
                        if append {
                            this.entries.extend(list);
                        } else {
                            this.entries = list;
                        }
                        let keep = this
                            .sel
                            .as_ref()
                            .is_some_and(|s| this.entries.iter().any(|e| &e.id == s));
                        if !keep {
                            this.sel = this.entries.first().map(|e| e.id.clone());
                        }
                        this.error = None;
                    }
                    Ok(other) => this.error = Some(format!("Unexpected reply: {other:?}")),
                    Err(e) => this.error = Some(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn sel_index(&self) -> Option<usize> {
        let s = self.sel.as_ref()?;
        self.entries.iter().position(|e| &e.id == s)
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.entries.is_empty() {
            return;
        }
        let next = match self.sel_index() {
            None => 0,
            Some(i) => (i as isize + delta).clamp(0, self.entries.len() as isize - 1) as usize,
        };
        self.sel = Some(self.entries[next].id.clone());
        if next + 1 == self.entries.len() {
            self.load_more(cx);
        }
        // Day headers sit between entries, so the child index runs ahead of the entry index.
        let headers = day_groups(&self.entries[..=next], chrono::Utc::now(), local_tz()).len();
        // The first visit brings the title of its day along.
        self.scroll
            .scroll_to_item(if next == 0 { 0 } else { next + headers });
        cx.notify();
    }

    /// `}` and `{`: the first visit of the next day, or back to the start of this one.
    fn jump_day(&mut self, forward: bool, _: &mut Window, cx: &mut Context<Self>) {
        let starts: Vec<usize> = day_groups(&self.entries, chrono::Utc::now(), local_tz())
            .iter()
            .scan(0, |n, (_, items)| {
                let start = *n;
                *n += items.len();
                Some(start)
            })
            .collect();
        let at = self.sel_index().unwrap_or(0);
        if let Some(to) = crate::reading_cursor::section_jump(&starts, at, forward) {
            self.step(to as isize - at as isize, cx);
        }
    }

    fn selected(&self) -> Option<&HistoryEntry> {
        self.entries.get(self.sel_index()?)
    }

    fn open(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.selected().map(|e| e.target.clone()) else {
            return;
        };
        match target {
            EntityRef::Url(u) => crate::webview::open(&u, cx),
            other => cx.emit(OpenEntity(other)),
        }
    }

    /// `o`: PRs, work items and links open in the app; `external` (Ctrl+O) in your browser.
    fn open_in_browser(&mut self, external: bool, cx: &mut Context<Self>) {
        let Some(target) = self.selected().map(|e| e.target.clone()) else {
            return;
        };
        let cmd = match target {
            EntityRef::Url(u) => return crate::webview::open_with(&u, external, cx),
            EntityRef::Pr(pr) => Command::PrGet { pr, fresh: false },
            EntityRef::WorkItem(wi) => Command::WorkItemGet { wi, fresh: false },
            _ => return,
        };
        let engine = self.engine.clone();
        cx.spawn(async move |this, cx| {
            let url = match engine.call(cmd).await {
                Ok(Reply::Pr(p)) => Ok(p.snapshot.url),
                Ok(Reply::WorkItem(w)) => Ok(w.snapshot.url),
                Ok(other) => Err(format!("Unexpected reply: {other:?}")),
                Err(e) => Err(e.to_string()),
            };
            let _ = this.update(cx, |this, cx| {
                match url {
                    Ok(u) => crate::webview::open_with(&u, external, cx),
                    Err(e) => this.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle(&mut self, k: EntityKind, cx: &mut Context<Self>) {
        self.kinds = toggle_kind(&self.kinds, k);
        self.refresh(cx);
    }

    fn clear_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.kinds.clear();
        self.filter.update(cx, |s, cx| s.set_value("", window, cx));
        window.focus(&self.focus, cx);
        self.refresh(cx);
    }

    fn clear_history(&mut self, before: Option<Timestamp>, cx: &mut Context<Self>) {
        let engine = self.engine.clone();
        let label = match before {
            Some(_) => "Cleared history older than 30 days",
            None => "Cleared history",
        };
        crate::undo::push_trash(label, &engine, pabrica_core::Trashed::History, cx);
        cx.spawn(async move |this, cx| {
            let result = engine.call(Command::HistoryClear { before }).await;
            let _ = this.update(cx, |this, cx| {
                if let Err(e) = result {
                    this.error = Some(e.to_string());
                }
                this.refresh(cx);
            });
        })
        .detach();
    }

    fn render_toolbar(&self, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mut chips = h_flex().gap_1();
        for (i, k) in KINDS.iter().copied().enumerate() {
            let on = self.kinds.contains(&k);
            chips = chips.child(
                Button::new(SharedString::from(format!("hist-kind-{i}")))
                    .label(kind_label(k))
                    .small()
                    .when(on, |b| b.primary())
                    .when(!on, |b| b.ghost())
                    .child(crate::keymap::key_hint(&(i + 1).to_string()))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(k, cx))),
            );
        }
        let month_ago = chrono::Utc::now() - chrono::Duration::days(30);
        h_flex()
            .px_3()
            .py_2()
            .gap_x_3()
            .gap_y_1()
            .flex_wrap()
            .border_b_1()
            .border_color(theme.border)
            .child(chips)
            .child(
                div()
                    .debug_selector(|| "filter-box".into())
                    .flex_none()
                    .w(gpui::px(240.0))
                    .key_context(FILTER_CONTEXT)
                    // Esc leaves the box with the text kept; Esc again, on the list, clears.
                    .on_action(cx.listener(|this, _: &LeaveFilter, window, cx| {
                        window.focus(&this.focus, cx)
                    }))
                    .child(Input::new(&self.filter).small()),
            )
            .child(div().flex_1())
            .child(
                Button::new("hist-clear-old")
                    .label("Clear older than 30 days")
                    .small()
                    .ghost()
                    .child(crate::keymap::key_hint("x o"))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.clear_history(Some(month_ago), cx)),
                    ),
            )
            .child(
                Button::new("hist-clear-all")
                    .debug_selector(|| "filter-end".into())
                    .label("Clear history")
                    .small()
                    .ghost()
                    .child(crate::keymap::key_hint("x x"))
                    .tooltip("Pinned items are kept")
                    .on_click(cx.listener(|this, _, _, cx| this.clear_history(None, cx))),
            )
    }
}

impl Render for HistoryPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.refocus {
            self.refocus = false;
            window.focus(&self.focus, cx);
        }
        let now = chrono::Utc::now();
        let tz = local_tz();
        let toolbar = self.render_toolbar(cx);
        let keyed = self.focus.is_focused(window);
        let theme = cx.theme().clone();

        let mut list = v_flex()
            .id("history-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px_3()
            .pb_3();
        if self.entries.is_empty() {
            list = list.child(
                div()
                    .pt_6()
                    .text_color(theme.muted_foreground)
                    .child(if self.kinds.is_empty() && self.filter.read(cx).value().is_empty() {
                        "Nothing opened yet. Rows, tasks, PRs, work items and todos you open show up here."
                    } else {
                        "Nothing matches the filter. Esc clears it."
                    }),
            );
        }
        for (label, items) in day_groups(&self.entries, now, tz) {
            list = list.child(
                div()
                    .pt_3()
                    .pb_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(label),
            );
            for e in items {
                let selected = self.sel.as_ref() == Some(&e.id);
                let id = e.id.clone();
                let group = SharedString::from(e.id.0.clone());
                let copies = copy_items(e);
                let link = copies.last().map(|c| c.1.clone()).unwrap_or_default();
                list = list.child(
                    h_flex()
                        .id(group.clone())
                        .debug_selector({
                            let id = e.id.0.clone();
                            move || format!("history-{id}")
                        })
                        .group(group.clone())
                        .gap_3()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .map(|d| crate::theme::keyboard_cursor(d, selected, keyed, cx))
                        .children(selected.then(|| crate::item_menu::here(cx)))
                        .hover(|d| d.bg(theme.secondary))
                        .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                            this.sel = Some(id.clone());
                            if ev.click_count() >= 2 {
                                this.open(cx);
                            }
                            cx.notify();
                        }))
                        .child(
                            div()
                                .w(gpui::px(44.0))
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(e.visited_at.with_timezone(&tz).format("%H:%M").to_string()),
                        )
                        .child(
                            div()
                                .w(gpui::px(72.0))
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(kind_label(e.target.kind())),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(e.title.clone()))
                        .children(
                            e.subtitle.clone().map(|s| {
                                div().text_xs().text_color(theme.muted_foreground).child(s)
                            }),
                        )
                        .child(crate::copy::hover_button(
                            SharedString::from(format!("copy-{}", e.id.0)),
                            group,
                            link,
                        ))
                        .context_menu(move |menu, _, _| crate::copy::menu(menu, &copies)),
                );
            }
        }
        if self.more {
            list = list.child(
                div().pt_2().child(
                    Button::new("hist-more")
                        .label("Load older")
                        .small()
                        .ghost()
                        .child(crate::keymap::key_hint("M"))
                        .on_click(cx.listener(|this, _, _, cx| this.load_more(cx))),
                ),
            );
        }

        let mut footer = h_flex()
            .px_3()
            .py_1()
            .gap_3()
            .text_xs()
            .border_t_1()
            .border_color(theme.border);
        if let Some(e) = &self.error {
            footer = footer.child(div().text_color(theme.danger).child(e.clone()));
        }
        // No key hint line: the keys are in the shortcut sheet (`?`, or Space ? in vim style).
        let footer = self.error.is_some().then_some(footer);

        v_flex()
            .size_full()
            .child(toolbar)
            .child(
                v_flex()
                    .id("history-body")
                    .flex_1()
                    .min_h_0()
                    .key_context(CONTEXT)
                    .track_focus(&self.focus)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| window.focus(&this.focus, cx)),
                    )
                    .on_action(cx.listener(|this, _: &SelectPrev, _, cx| this.step(-1, cx)))
                    .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.step(1, cx)))
                    .on_action(cx.listener(|this, _: &Open, _, cx| this.open(cx)))
                    .map(|d| crate::reading_cursor::on_sections(d, cx, Self::jump_day))
                    .map(|d| {
                        crate::keymap::on_jumps(d, cx, |this: &mut Self, j, _, cx| {
                            this.step(j.delta(), cx)
                        })
                    })
                    .on_action(
                        cx.listener(|this, _: &OpenInBrowser, _, cx| {
                            this.open_in_browser(false, cx)
                        }),
                    )
                    .on_action(cx.listener(|this, _: &CopyLink, _, cx| {
                        if let Some((_, link)) = this.selected().and_then(|e| copy_items(e).pop()) {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(link));
                        }
                    }))
                    .on_action(cx.listener(|this, _: &OpenInSystemBrowser, _, cx| {
                        this.open_in_browser(true, cx)
                    }))
                    .on_action(cx.listener(|this, _: &FocusFilter, window, cx| {
                        this.filter.update(cx, |s, cx| s.focus(window, cx))
                    }))
                    .on_action(cx.listener(|this, _: &ClearFilters, window, cx| {
                        this.clear_filters(window, cx)
                    }))
                    .on_action(cx.listener(|this, _: &Kind1, _, cx| this.toggle(KINDS[0], cx)))
                    .on_action(cx.listener(|this, _: &Kind2, _, cx| this.toggle(KINDS[1], cx)))
                    .on_action(cx.listener(|this, _: &Kind3, _, cx| this.toggle(KINDS[2], cx)))
                    .on_action(cx.listener(|this, _: &Kind4, _, cx| this.toggle(KINDS[3], cx)))
                    .on_action(cx.listener(|this, _: &Kind5, _, cx| this.toggle(KINDS[4], cx)))
                    .on_action(cx.listener(|this, _: &LoadOlder, _, cx| {
                        if this.more {
                            this.load_more(cx);
                        }
                    }))
                    .on_action(cx.listener(|this, _: &ClearOld, _, cx| {
                        let month_ago = chrono::Utc::now() - chrono::Duration::days(30);
                        this.clear_history(Some(month_ago), cx)
                    }))
                    .on_action(
                        cx.listener(|this, _: &ClearAll, _, cx| this.clear_history(None, cx)),
                    )
                    .relative()
                    // Last in the list, as `scroll_to_item` counts it among the children.
                    .child(list.vertical_scrollbar(&self.scroll))
                    .child(crate::theme::focus_ring(keyed, cx)),
            )
            .children(footer)
    }
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};
    use pabrica_core::{RowId, TodoId};

    use super::*;

    fn utc() -> FixedOffset {
        FixedOffset::east_opt(0).unwrap()
    }

    fn at(y: i32, mo: u32, d: u32, h: u32) -> Timestamp {
        Utc.with_ymd_and_hms(y, mo, d, h, 0, 0).unwrap()
    }

    fn entry(id: &str, target: EntityRef, visited: Timestamp) -> HistoryEntry {
        HistoryEntry {
            id: HistoryId::from(id),
            target,
            title: id.into(),
            subtitle: None,
            visited_at: visited,
        }
    }

    #[test]
    fn an_entry_copies_its_title_and_its_link_or_ref() {
        let mut e = entry(
            "PR 12",
            EntityRef::Url("https://a.dev".into()),
            at(2026, 1, 1, 1),
        );
        assert_eq!(
            copy_items(&e),
            [
                ("Copy title", "PR 12".to_owned()),
                ("Copy link", "https://a.dev".to_owned())
            ]
        );
        e.target = EntityRef::Row(pabrica_core::RowId::from("row_7"));
        e.subtitle = Some("Board".into());
        let got = copy_items(&e);
        assert_eq!(got[1], ("Copy subtitle", "Board".to_owned()));
        assert_eq!(got[2], ("Copy ref", "row_7".to_owned()));
    }

    #[test]
    fn day_labels() {
        let now = at(2026, 12, 16, 10);
        assert_eq!(day_label(at(2026, 12, 16, 1), now, utc()), "Today");
        assert_eq!(day_label(at(2026, 12, 15, 23), now, utc()), "Yesterday");
        assert_eq!(day_label(at(2026, 12, 14, 9), now, utc()), "Mon 14 Dec");
        assert_eq!(
            day_label(at(2025, 12, 14, 9), now, utc()),
            "Sun 14 Dec 2025"
        );
    }

    #[test]
    fn day_labels_use_the_local_day() {
        let now = at(2026, 12, 16, 10);
        let nz = FixedOffset::east_opt(13 * 3600).unwrap();
        // 12:00 UTC on the 15th is 01:00 on the 16th in NZ, the same day as now there.
        assert_eq!(day_label(at(2026, 12, 15, 12), now, nz), "Today");
    }

    #[test]
    fn groups_keep_order_by_day() {
        let now = at(2026, 12, 16, 10);
        let row = || EntityRef::Row(RowId::from("row_1"));
        let entries = vec![
            entry("h1", row(), at(2026, 12, 16, 9)),
            entry(
                "h2",
                EntityRef::Todo(TodoId::from("todo_1")),
                at(2026, 12, 16, 8),
            ),
            entry("h3", row(), at(2026, 12, 15, 20)),
            entry("h4", row(), at(2026, 12, 10, 20)),
        ];
        let groups = day_groups(&entries, now, utc());
        let shape: Vec<(String, Vec<&str>)> = groups
            .iter()
            .map(|(l, items)| (l.clone(), items.iter().map(|e| e.id.as_str()).collect()))
            .collect();
        assert_eq!(
            shape,
            [
                ("Today".to_string(), vec!["h1", "h2"]),
                ("Yesterday".to_string(), vec!["h3"]),
                ("Thu 10 Dec".to_string(), vec!["h4"]),
            ]
        );
        assert!(day_groups(&[], now, utc()).is_empty());
    }

    #[test]
    fn filter_from_chips_and_text() {
        let f = filter_for(&[EntityKind::Pr], "  doors ", None);
        assert_eq!(f.kinds, [EntityKind::Pr]);
        assert_eq!(f.text.as_deref(), Some("doors"));
        assert_eq!(f.limit, PAGE);
        assert_eq!(filter_for(&[], "   ", None).text, None);

        let pr = entry(
            "h",
            EntityRef::Pr(pabrica_core::PrRef {
                provider: "github:github.com".into(),
                repo: "example/doors".into(),
                number: 57,
            }),
            at(2026, 12, 16, 9),
        );
        assert!(f.matches(&HistoryEntry {
            title: "Doors retry".into(),
            ..pr.clone()
        }));
        assert!(!filter_for(&[EntityKind::Row], "", None).matches(&pr));
        assert!(!filter_for(&[], "", Some(at(2026, 12, 16, 9))).matches(&pr));
    }

    #[test]
    fn toggling_chips_keeps_their_order() {
        let k = toggle_kind(&[], EntityKind::Todo);
        assert_eq!(k, [EntityKind::Todo]);
        let k = toggle_kind(&k, EntityKind::Row);
        assert_eq!(k, [EntityKind::Row, EntityKind::Todo]);
        assert_eq!(toggle_kind(&k, EntityKind::Row), [EntityKind::Todo]);
    }
}
