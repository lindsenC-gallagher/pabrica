//! One web view tab: a toolbar over the platform web view, shown in the main window in place
//! of the page, beside the sidebar. A native child view always draws on top of GPUI, so the
//! shell hides it while a dialog, the floating sidebar or an overlaid panel shows.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    AppContext as _, Bounds, Context, Entity, EventEmitter, Focusable as _, HitboxBehavior,
    InteractiveElement, IntoElement, ParentElement, Render, Styled, Window, canvas, div,
    prelude::FluentBuilder, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Escape, Input, InputEvent, InputState};
use gpui_component::popover::Popover;
use gpui_component::{ActiveTheme, Disableable as _, IconName, Placement, Sizable, h_flex, v_flex};
use wry::dpi::{LogicalPosition, LogicalSize};
use wry::raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, WindowHandle};
use wry::{NewWindowResponse, PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder};

use super::cover;
use super::downloads::{Done, Download};
use super::keyboard::{self, Chord};
use super::review::{self, ShowThread};
use crate::keymap::ActiveKeys;

/// What the web view reports back to the pane.
enum Report {
    Title(String),
    Url(String),
    /// A link asked for a new window.
    Open(String),
    /// A message the page's injected script posted.
    Page(super::PageMessage),
    /// The web view's address changed, with or without a page load.
    Moved,
    /// A message that acts as a key press (`webview::pressed_key`), with the keys down at that moment.
    Key(super::PageMessage, Vec<u16>),
    /// The page says the key of this app action was pressed, with the keys down at that moment.
    AppKey(&'static str, Vec<u16>),
    /// A script pabrica ran posted this (page URL, script id, message).
    Script(String, String, serde_json::Value),
    /// The page wants to save a file.
    Download(Download),
    Downloaded(Done),
}

/// A link in the page asked for a new window: the shell opens it in a new tab.
pub struct NewTab(pub String);

/// The page asked to close its tab (`x`).
pub struct CloseTab;

pub struct WebPane {
    url: String,
    /// The URL it opened with; `url` follows navigation.
    home: String,
    /// An address asked for before the web view started; it loads once it has.
    waiting: Option<String>,
    title: String,
    /// The address box: shows `url`, and takes a typed address.
    address: Entity<InputState>,
    _typed: gpui::Subscription,
    /// The favicon's URL and, once fetched, its image.
    icon: Option<(String, Option<Arc<gpui::Image>>)>,
    view: Rc<RefCell<Option<WebView>>>,
    /// Whether the native view is showing; tracked so each frame does not call the platform.
    shown: Cell<bool>,
    /// The page's place and the holes popups cut in it, as last given to the platform.
    cut: Rc<RefCell<Cut>>,
    /// The keys menu is open: the page hides under it where the platform cannot cut holes.
    menu_open: Rc<Cell<bool>>,
    /// The web view could not start; the page went to the browser instead.
    failed: bool,
    /// Kept alive as long as the web view; it names the profile folder.
    _context: Option<WebContext>,
    _build: gpui::Task<()>,
    _pump: gpui::Task<()>,
    /// The key settings the page last got, so only a change is sent.
    keys: pabrica_config::WebKeysConfig,
    _keys: gpui::Subscription,
    /// Too narrow for labels on the toolbar.
    narrow: Cell<bool>,
    /// When a key pressed in the page last ran an app action.
    last_key: Cell<Option<Instant>>,
    keyboard: keyboard::Shared,
    /// Set on the PRs page: links leave the inbox for app tabs, and rows get pabrica's line.
    inbox: Option<crate::prs::InboxMode>,
    /// The question where to save a file is open.
    pub(super) asking: Cell<bool>,
    /// The marks of its PR are being read, so the page cannot ask for them again.
    reviewing: Cell<bool>,
    /// The page had the keys before the Space menu or an app key took them.
    lent: Cell<bool>,
}

type Cut = (Bounds<gpui::Pixels>, Vec<Bounds<gpui::Pixels>>);

impl EventEmitter<NewTab> for WebPane {}
impl EventEmitter<CloseTab> for WebPane {}
impl EventEmitter<ShowThread> for WebPane {}
impl EventEmitter<crate::prs::ReviewPrs> for WebPane {}

/// The profile folder: one per pabrica profile, so `--demo` signs in separately.
fn data_dir() -> PathBuf {
    pabrica_config::Paths::from_system()
        .data_dir
        .join("webview")
}

impl WebPane {
    /// Creates the web view as a child of `window`, once the current update is over.
    pub fn new(url: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_mode(url, None, window, cx)
    }

    /// The PRs page's pane: GitHub's inbox, with its own small toolbar.
    pub fn new_inbox(
        url: String,
        mode: crate::prs::InboxMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_mode(url, Some(mode), window, cx)
    }

    fn with_mode(
        url: String,
        inbox: Option<crate::prs::InboxMode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (tx, rx) = flume::unbounded::<Report>();
        // gpui's own `Window::window_handle` shadows the trait method.
        // gtk starts first on Linux: the context and the event pump below both panic without it.
        let parent = HasWindowHandle::window_handle(window)
            .map_err(|e| anyhow::anyhow!("no window handle: {e}"))
            .and_then(|h| platform::init().map(|()| Parent(h.as_raw())));
        let (home, mode) = (url.clone(), inbox.clone());
        let keyboard = keyboard::Shared::default();
        let seen = keyboard.clone();
        // WebView2 runs its own message loop while it starts. Inside an update, a window
        // message in that loop found the app borrowed and crashed it (the Mentoring pin).
        let build_task = cx.spawn(async move |this, cx| {
            let mut context = None;
            let built = match parent {
                Err(e) => Err(e),
                Ok(p) => {
                    let context = context.insert(WebContext::new(Some(data_dir())));
                    let executor = cx.background_executor().clone();
                    // A tab restored at start-up comes before the config, which names the sign-in hosts.
                    for _ in 0..100 {
                        if cx.update(|cx| cx.has_global::<super::LinkPolicy>()) {
                            break;
                        }
                        executor.timer(Duration::from_millis(50)).await;
                    }
                    let policy = cx.update(|cx| super::policy(cx));
                    let (app_keys, vim) = cx.update(|cx| {
                        let keys = ActiveKeys::get(cx);
                        (super::keys::app_script(&keys), keys.vim())
                    });
                    start(
                        platform::browser_args(&policy.ado_hosts),
                        &IN_USE,
                        |args| {
                            let tx = tx.clone();
                            build(
                                &home,
                                &p,
                                context,
                                tx,
                                &policy,
                                (args, &app_keys, vim, seen.clone()),
                                mode.as_ref(),
                            )
                        },
                        async || executor.timer(Duration::from_millis(500)).await,
                    )
                    .await
                }
            };
            let _ = this.update(cx, |this, cx| this.started_with(built, context, cx));
        });
        let view = Rc::new(RefCell::new(None));
        let pump = cx.spawn_in(window, async move |this, cx| {
            while let Ok(report) = rx.recv_async().await {
                let done = this.update_in(cx, |this, window, cx| match report {
                    Report::Title(t) => {
                        this.title = t;
                        cx.notify();
                    }
                    Report::Moved => {
                        let at = this.live_url();
                        if at != this.url {
                            this.moved_to(at, window, cx);
                        }
                    }
                    Report::AppKey(name, held) => {
                        if this.takes_key(name, &held, window.is_window_active(), cx) {
                            // Else the page keeps the keys, and typing never reaches the panel that opens.
                            this.lend_keys();
                            super::run_app(name, true, cx);
                        } else {
                            this.refused(name, cx);
                        }
                    }
                    Report::Key(m, held) => {
                        if this.pressed(&m, &held, window.is_window_active()) {
                            this.on_page(m, cx);
                        } else {
                            this.refused(super::pressed_key(&m).unwrap_or_default(), cx);
                        }
                    }
                    Report::Url(u) => this.moved_to(u, window, cx),
                    Report::Open(u) => {
                        crate::telemetry::ui(
                            cx,
                            "web.new_window",
                            Some(u.clone()),
                            serde_json::Value::Null,
                        );
                        cx.emit(NewTab(u))
                    }
                    Report::Page(m) => this.on_page(m, cx),
                    Report::Download(d) => this.download(d, window, cx),
                    Report::Downloaded(d) => this.downloaded(d, window, cx),
                    Report::Script(from, id, body) => super::bridge::deliver(&from, &id, body, cx),
                });
                if done.is_err() {
                    break;
                }
            }
        });
        platform::start_pump(cx);
        super::bridge::register(cx.entity().downgrade(), cx);
        let keys = cx.observe_global::<super::LinkPolicy>(|this, cx| {
            let keys = super::policy(cx).keys;
            if keys != this.keys {
                let vim = ActiveKeys::get(cx).vim();
                this.with_view(|v| v.evaluate_script(&super::keys::update_script(&keys, vim)));
                this.keys = keys;
                cx.notify();
            }
        });
        let app_keys = cx.observe_global::<ActiveKeys>(|this, cx| {
            let active = ActiveKeys::get(cx);
            let js = super::keys::app_update_script(&active)
                + &super::keys::update_script(&this.keys, active.vim());
            this.with_view(|v| v.evaluate_script(&js));
            cx.notify();
        });
        let address = cx.new(|cx| InputState::new(window, cx).default_value(url.clone()));
        let typed = cx.subscribe_in(&address, window, |this, _, ev, window, cx| match ev {
            InputEvent::PressEnter { secondary, .. } => this.go_to_address(*secondary, window, cx),
            // As in a browser, the first click selects the whole address.
            InputEvent::Focus => this.address.update(cx, |s, cx| s.select_all(window, cx)),
            InputEvent::Blur => this.show_url(window, cx),
            _ => {}
        });
        Self {
            title: url.clone(),
            icon: None,
            home: url.clone(),
            waiting: None,
            url,
            address,
            _typed: typed,
            view,
            shown: Cell::new(true),
            cut: Default::default(),
            menu_open: Rc::new(Cell::new(false)),
            failed: false,
            _context: None,
            _build: build_task,
            _pump: pump,
            keys: super::policy(cx).keys,
            _keys: gpui::Subscription::join(keys, app_keys),
            narrow: Cell::new(false),
            last_key: Cell::new(None),
            keyboard,
            inbox,
            asking: Cell::new(false),
            reviewing: Cell::new(false),
            lent: Cell::new(false),
        }
    }

    /// Puts the page's URL back in the address box, unless the box is being typed in.
    fn show_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = self.url.clone();
        self.address.update(cx, |s, cx| {
            if !s.focus_handle(cx).is_focused(window) && s.value() != url {
                s.set_value(url, window, cx);
            }
        });
    }

    /// Enter in the address box: go there, or with Ctrl open it in the system browser.
    fn go_to_address(&mut self, external: bool, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.address.read(cx).value();
        let Some(url) = super::address_url(&typed) else {
            crate::telemetry::error(cx, "web.bad_address", &typed);
            return;
        };
        crate::telemetry::ui(
            cx,
            "web.address",
            Some(url.clone()),
            serde_json::Value::Null,
        );
        if external {
            super::open_external(&url, cx);
        } else {
            self.load(url);
        }
        self.leave_address(window, cx);
    }

    /// Esc or Enter: the box lets go of the keys and shows the page's URL; the page takes them.
    fn leave_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.blur(cx);
        self.show_url(window, cx);
        self.focus_page();
    }

    /// Keeps the new web view, or sends the page to the browser when it did not start.
    fn started_with(
        &mut self,
        built: anyhow::Result<WebView>,
        context: Option<WebContext>,
        cx: &mut Context<Self>,
    ) {
        match built {
            Ok(v) => {
                if !self.visible() {
                    let _ = v.set_visible(false);
                }
                *self.view.borrow_mut() = Some(v);
                // Popups already open have cut nothing yet.
                self.cut.take();
                self._context = context;
                if let Some(url) = self.waiting.take() {
                    self.load(url);
                }
            }
            #[cfg(test)]
            Err(_) if cx.has_global::<KeepTabs>() => {}
            Err(e) => {
                eprintln!("pabrica: web view: {e}");
                let p = serde_json::json!({ "error": e.to_string() });
                let url = self.waiting.take().unwrap_or_else(|| self.home.clone());
                crate::telemetry::track(
                    cx,
                    pabrica_core::ActionKind::Notice,
                    "web.error",
                    Some(url.clone()),
                    p,
                );
                self.failed = true;
                super::open_external(&url, cx);
                cx.emit(CloseTab);
            }
        }
        cx.notify();
    }

    /// The page is at `u` now, by a load or by its own script.
    fn moved_to(&mut self, u: String, window: &mut Window, cx: &mut Context<Self>) {
        crate::telemetry::ui(cx, "web.navigate", Some(u.clone()), serde_json::Value::Null);
        self.url = u;
        // Pages off the code hosts post no icon links, so use their site's favicon.
        if let Some(icon) = super::site_icon(&super::policy(cx), &self.url) {
            self.load_icon(icon, cx);
        }
        self.show_url(window, cx);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn move_to(&mut self, u: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.moved_to(u.into(), window, cx);
    }

    /// Tests: the page is elsewhere, before the tab heard of it.
    #[cfg(test)]
    pub(crate) fn jump(&mut self, u: &str) {
        self.url = u.into();
    }

    /// The page title, for the tab.
    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// Where the web view is now: GitHub changes page without loading one.
    pub fn live_url(&self) -> String {
        let at = self.view.borrow().as_ref().and_then(|v| v.url().ok());
        at.filter(|u| u.starts_with("http"))
            .unwrap_or_else(|| self.url.clone())
    }

    /// Whether a page's word that an app key was pressed is to be believed: this page is on
    /// show in the front window, the key was pressed, and it is not one of a flood.
    fn takes_key(&self, name: &str, held: &[u16], active: bool, cx: &gpui::App) -> bool {
        let chords = super::keys::app_chords(&ActiveKeys::get(cx), name);
        active
            && self.visible()
            && chords.iter().filter_map(|c| Chord::parse(c)).any(|c| {
                self.keyboard.used(c)
                    || c.held(held)
                        && (self.last_key.get())
                            .is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
            })
            && {
                self.last_key.set(Some(Instant::now()));
                true
            }
    }

    /// Whether the key behind `message` was pressed in this page. Without a keyboard to ask, off
    /// Windows, the page is believed, or `Ctrl+\\ Ctrl+N` could never leave it.
    pub(crate) fn pressed(&self, message: &super::PageMessage, held: &[u16], active: bool) -> bool {
        let Some(key) = super::pressed_key(message) else {
            return false;
        };
        let was = Chord::parse(key).is_some_and(|c| self.keyboard.used(c) || c.held(held));
        active && self.visible() && (was || cfg!(not(windows)))
    }

    /// Logs a key message that was not believed, once per key and site, as a page can flood it.
    fn refused(&self, key: &str, cx: &gpui::App) {
        let site = super::host_of(&self.url).unwrap_or_default();
        crate::telemetry::error(cx, "web.key_refused", &format!("{key} on {site}"));
    }

    /// Tests: WebView2 saw this key pressed with Ctrl or Alt.
    #[cfg(all(test, windows))]
    pub(crate) fn press(&self, chord: &str) {
        self.keyboard.press(Chord::parse(chord).unwrap());
    }

    /// Tests: the page says a key was pressed while `held` were down.
    #[cfg(test)]
    pub(crate) fn page_key(&mut self, held: &[u16], active: bool, cx: &mut Context<Self>) -> bool {
        self.takes_key("pabrica::AskClaude", held, active, cx)
    }

    /// The site's favicon, once fetched; the tab shows a globe until then.
    pub fn icon(&self) -> Option<Arc<gpui::Image>> {
        self.icon.as_ref().and_then(|(_, image)| image.clone())
    }

    pub(crate) fn on_page(&mut self, message: super::PageMessage, cx: &mut Context<Self>) {
        match message {
            super::PageMessage::Copy(text) => {
                let p = serde_json::json!({ "chars": text.chars().count() });
                crate::telemetry::ui(cx, "web.copy", Some(self.url.clone()), p);
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text))
            }
            super::PageMessage::Key(k) => {
                let p = serde_json::json!({ "key": k });
                crate::telemetry::ui(cx, "web.key", Some(self.url.clone()), p);
            }
            super::PageMessage::Release => self.release_keys(),
            super::PageMessage::Leader => {
                self.lend_keys();
                super::run_app("pabrica::Leader", true, cx);
            }
            // Sent on as `Report::AppKey`, with the keys that are down.
            super::PageMessage::App(_) => {}
            // Script messages go to the bridge before they reach here.
            super::PageMessage::Script { .. } => {}
            super::PageMessage::Close => {
                crate::telemetry::ui(
                    cx,
                    "web.close_request",
                    Some(self.url.clone()),
                    serde_json::Value::Null,
                );
                cx.emit(CloseTab)
            }
            super::PageMessage::Icons(hrefs) => {
                if let Some(url) = super::pick_icon(&self.url, &hrefs) {
                    self.load_icon(url, cx);
                }
            }
            super::PageMessage::Open { url, external } if self.inbox.is_some() => {
                let p = serde_json::json!({ "external": external });
                crate::telemetry::ui(cx, "prs.open", Some(url.clone()), p);
                match external {
                    true => super::open_external(&url, cx),
                    false => cx.emit(NewTab(url)),
                }
            }
            super::PageMessage::PrRows { id, urls } => {
                let (Some(mode), Some(engine)) = (self.inbox.clone(), super::engine(cx)) else {
                    return;
                };
                cx.spawn(async move |this, cx| {
                    let cards = crate::prs::rows::cards(&engine, &urls, &mode).await;
                    let js = crate::prs::rows::answer_script(&id, cards, &mode);
                    let _ = this.update(cx, |p, _| p.run_script(&js));
                })
                .detach();
            }
            super::PageMessage::Review(id) => {
                let hosts = super::policy(cx).github_hosts;
                let at = self.live_url();
                let pr = crate::shell::pr_from_url(&at);
                let pr = pr.filter(|_| crate::prs::on_github(&at, &hosts));
                let (Some(pr), Some(engine)) = (pr, super::engine(cx)) else {
                    return;
                };
                if self.reviewing.replace(true) {
                    return;
                }
                cx.spawn(async move |this, cx| {
                    let marks = review::read(&engine, pr).await;
                    let js = review::answer_script(&hosts, &id, marks);
                    let _ = this.update(cx, |p, _| {
                        p.reviewing.set(false);
                        p.run_script(&js);
                    });
                })
                .detach();
            }
            super::PageMessage::Thread(comment) => cx.emit(ShowThread(comment)),
            super::PageMessage::WorkItem(id) => {
                if let Some(base) = super::policy(cx).work_items {
                    let url = format!("{base}{id}");
                    crate::telemetry::ui(
                        cx,
                        "web.work_item",
                        Some(url.clone()),
                        serde_json::Value::Null,
                    );
                    cx.emit(NewTab(url))
                }
            }
            super::PageMessage::ReviewPrs(urls) if self.inbox.is_some() => {
                cx.emit(crate::prs::ReviewPrs(urls))
            }
            // Only the PRs page acts on these.
            super::PageMessage::Open { .. } | super::PageMessage::ReviewPrs(_) => {}
        }
    }

    /// Fetches the tab's icon through the engine, unless it already has that one.
    fn load_icon(&mut self, url: String, cx: &mut Context<Self>) {
        if self.icon.as_ref().is_some_and(|(u, _)| *u == url) {
            return;
        }
        let Some(engine) = super::engine(cx) else {
            return;
        };
        self.icon = Some((url.clone(), None));
        cx.spawn(async move |this, cx| {
            let image = super::fetch_icon(engine, url.clone())
                .await
                .map(|(format, bytes)| Arc::new(gpui::Image::from_bytes(format, bytes)));
            let _ = this.update(cx, |this, cx| {
                // Only if the page has not moved on to another icon meanwhile.
                if let Some((u, slot)) = this.icon.as_mut()
                    && *u == url
                {
                    *slot = image;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The URL it opened with.
    pub fn home(&self) -> &str {
        &self.home
    }

    /// Makes `url` the page it opened with, and goes there.
    pub fn set_home(&mut self, url: String, cx: &mut Context<Self>) {
        self.home = url;
        self.go_home(cx);
    }

    /// Back to the page it opened with, such as the PR inbox.
    pub fn go_home(&mut self, cx: &mut Context<Self>) {
        self.load(self.home.clone());
        cx.notify();
    }

    /// False once the platform web view failed to start; it then opened the browser itself.
    pub fn started(&self) -> bool {
        !self.failed
    }

    /// The page's back, forward and reload, for the app's keys while a web tab shows.
    pub fn back(&self) {
        self.with_view(|v| v.go_back());
    }

    pub fn forward(&self) {
        self.with_view(|v| v.go_forward());
    }

    pub fn reload(&self) {
        self.with_view(|v| v.reload());
    }

    /// Runs `js` in the page; false when the page has not started yet.
    pub fn run_script(&self, js: &str) -> bool {
        let ready = self.view.borrow().is_some();
        self.with_view(|v| v.evaluate_script(js));
        ready
    }

    /// Goes to `url`, now or once the web view has started.
    fn load(&mut self, url: String) {
        if self.view.borrow().is_some() {
            self.with_view(|v| v.load_url(&url));
        } else {
            self.waiting = Some(url.clone());
        }
        self.url = url;
    }

    fn with_view(&self, f: impl FnOnce(&WebView) -> wry::Result<()>) {
        if let Some(v) = self.view.borrow().as_ref()
            && let Err(e) = f(v)
        {
            eprintln!("pabrica: web view: {e}");
        }
    }

    /// Gives the page the keys, as a click in it does.
    pub fn focus_page(&self) {
        #[cfg(test)]
        PAGE_HAS_KEYS.set(true);
        self.with_view(|v| v.focus());
    }

    /// Takes the keys from the page for one app key or the Space menu.
    fn lend_keys(&self) {
        self.release_keys();
        self.lent.set(true);
    }

    /// Whether the page lent its keys since the last ask.
    pub fn take_lent(&self) -> bool {
        self.lent.take()
    }

    /// Takes the keys back from the page.
    pub fn release_keys(&self) {
        #[cfg(test)]
        PAGE_HAS_KEYS.set(false);
        self.with_view(|v| v.focus_parent());
    }

    /// Shows or hides the native view.
    pub fn set_shown(&self, on: bool) {
        // A menu left open on a tab that hides would keep the page hidden when it comes back.
        if !on {
            self.menu_open.set(false);
        }
        if self.shown.replace(on) != on {
            self.sync_visible();
        }
    }

    #[cfg(test)]
    pub(crate) fn inbox_mode(&self) -> Option<crate::prs::InboxMode> {
        self.inbox.clone()
    }

    #[cfg(test)]
    pub(crate) fn is_shown(&self) -> bool {
        self.visible()
    }

    #[cfg(test)]
    pub(super) fn holes(&self) -> Vec<Bounds<gpui::Pixels>> {
        self.cut.borrow().1.clone()
    }

    /// Shown by the shell and not covered by the keys menu.
    pub(super) fn visible(&self) -> bool {
        self.shown.get() && (cover::CUTS || !self.menu_open.get())
    }

    fn sync_visible(&self) {
        let on = self.visible();
        self.with_view(|v| v.set_visible(on));
        // A hidden WebView2 keeps Windows keyboard focus, so pabrica's inputs got no keys.
        if !on {
            self.with_view(|v| v.focus_parent());
        }
    }

    /// The keys menu opened or closed: the page hides under it, so the menu is never covered.
    fn set_menu_open(&self, open: bool) {
        if self.menu_open.replace(open) != open {
            self.sync_visible();
        }
    }

    /// The key of the keys button, on any web tab that has the button.
    pub fn toggle_keys_menu(&mut self, cx: &mut Context<Self>) {
        if self.inbox.is_some() || !self.keys.enabled || super::host_of(&self.url).is_none() {
            return;
        }
        let open = !self.menu_open.get();
        self.set_menu_open(open);
        if !open {
            self.focus_page();
        }
        cx.notify();
    }

    pub fn keys_menu_open(&self) -> bool {
        self.menu_open.get()
    }

    /// The vim-style keys for this site, like an extension's icon: a menu to turn them on or off
    /// here, key by key; hidden when they are off everywhere.
    fn keys_button(&self, cx: &Context<Self>) -> Option<impl IntoElement> {
        let host = super::host_of(&self.url)?;
        if !self.keys.enabled {
            return None;
        }
        let on = super::keys::site_on(&self.keys, &host);
        let tip = if on {
            "Vim keys work on this site (Ctrl+\\ Ctrl+N back to pabrica). The keys of this site"
        } else {
            "Vim keys are off on this site. Turn them on"
        };
        let tip = self.tip_with_keys("pabrica::ToggleWebKeys", tip, cx);
        let pane = cx.entity().downgrade();
        let icon = if on {
            gpui_kit_assets::IconName::Keyboard
        } else {
            gpui_kit_assets::IconName::KeyboardOff
        };
        let trigger = Button::new("web-keys")
            .debug_selector(|| "web-keys".into())
            .icon(icon)
            .ghost()
            .small()
            .tooltip(tip)
            .tooltip_placement(Placement::Left);
        // Boxes in a popover, as a menu would shut on the first tick.
        Some(
            Popover::new("web-keys-popover")
                .open(self.menu_open.get())
                .trigger(trigger)
                .content(move |_, _, cx| {
                    // Read on every draw, so a tick shows as soon as it is saved.
                    let keys = super::policy(cx).keys;
                    let on = super::keys::site_on(&keys, &host);
                    let active = super::keys::active_keys(&keys, &host);
                    let h = host.clone();
                    let list = v_flex().debug_selector(|| "web-keys-menu".into());
                    let mut list = list.gap_1p5().text_sm().child(
                        Checkbox::new("web-keys-site")
                            .label(format!("Keys on {host}"))
                            .checked(on)
                            .on_click(move |_, _, cx| super::toggle_keys(&h, cx)),
                    );
                    list = list.child(div().h(px(1.0)).bg(cx.theme().border));
                    for (i, (key, what)) in super::keys::KEYS.iter().enumerate() {
                        let h = host.clone();
                        list = list.child(
                            Checkbox::new(("web-key", i))
                                .label(format!("{key}  {what}"))
                                .checked(active.contains(key))
                                .disabled(!on)
                                .on_click(move |_, _, cx| super::toggle_site_key(&h, key, cx)),
                        );
                    }
                    list
                })
                .on_open_change(move |open, window, cx| {
                    // A click outside gives the keys to what it hit, Esc to the page.
                    let to_page = !*open && window.last_input_was_keyboard();
                    let _ = pane.update(cx, |p, cx| {
                        p.set_menu_open(*open);
                        if to_page {
                            p.focus_page();
                        }
                        cx.notify();
                    });
                }),
        )
    }

    /// `text` with the keys of the app action `name`, here and in the page.
    fn tip_with_keys(&self, name: &str, text: &str, cx: &gpui::App) -> String {
        let keys = ActiveKeys::get(cx);
        let here = crate::keymap::SHORTCUTS
            .iter()
            .find(|s| (s.action)().name() == name)
            .and_then(|s| keys.label((s.action)().as_ref()));
        app_tip(text, here, super::keys::app_key_label(&keys, name))
    }

    /// A button for one of the app's own actions, with the keys that work here and in the page.
    fn app_button(
        &self,
        id: &'static str,
        name: &'static str,
        text: &'static str,
        icon: impl Into<gpui_component::Icon>,
        cx: &Context<Self>,
    ) -> Button {
        let tip = self.tip_with_keys(name, text, cx);
        Button::new(id)
            .debug_selector(move || id.into())
            .icon(icon)
            .when(!self.narrow.get(), |b| b.label(text))
            .tooltip(tip)
            .tooltip_placement(Placement::Left)
            .small()
            .on_click(move |_, _, cx| super::run_app(name, false, cx))
    }

    /// The PRs page's toolbar: Reload, Back to inbox and Open in browser, around the title.
    fn inbox_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let url = self.url.clone();
        h_flex()
            .h(px(44.0))
            .flex_none()
            .px_2()
            .gap_1()
            .items_center()
            .border_b_1()
            .border_color(theme.title_bar_border)
            .bg(theme.title_bar)
            .child(
                Button::new("prs-reload")
                    .icon(IconName::RefreshCw)
                    .tooltip("Reload  F5")
                    .tooltip_placement(Placement::Right)
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, _, _| this.reload())),
            )
            .child(
                Button::new("prs-home")
                    .icon(IconName::Inbox)
                    .label("Back to inbox")
                    .child(crate::keymap::key_hint("Alt+Home"))
                    .tooltip("Back to the PR inbox")
                    .tooltip_placement(Placement::Right)
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| this.go_home(cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(self.title.clone()),
            )
            .child(
                Button::new("prs-browser")
                    .icon(IconName::ExternalLink)
                    .label("Open in browser")
                    .child(crate::keymap::key_hint("Ctrl+O"))
                    .tooltip("Open in your browser  Ctrl+O")
                    .tooltip_placement(Placement::Left)
                    .ghost()
                    .small()
                    .on_click(move |_, _, cx| super::open_external(&url, cx)),
            )
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        if self.inbox.is_some() {
            return self.inbox_toolbar(cx).into_any_element();
        }
        let keys = crate::keymap::ActiveKeys::get(cx);
        let tip = |name: &str, a: &dyn gpui::Action| match keys.label(a) {
            Some(k) => format!("{name}  {k}"),
            None => name.to_owned(),
        };
        let (back, forward) = (
            tip("Back", &crate::keymap::GoBack),
            tip("Forward", &crate::keymap::GoForward),
        );
        let theme = cx.theme();
        let url = self.url.clone();
        let view = self.view.clone();
        h_flex()
            .h(px(44.0))
            .flex_none()
            .px_2()
            .gap_1()
            .items_center()
            // Clicking the toolbar after the page takes keys back for the URL box.
            .on_mouse_down(gpui::MouseButton::Left, move |_, _, _| {
                if let Some(v) = view.borrow().as_ref() {
                    let _ = v.focus_parent();
                }
            })
            .border_b_1()
            .border_color(theme.title_bar_border)
            .bg(theme.title_bar)
            .child(
                Button::new("web-back")
                    .icon(IconName::ArrowLeft)
                    .tooltip(back)
                    .tooltip_placement(Placement::Right)
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, _, _| this.with_view(|v| v.go_back()))),
            )
            .child(
                Button::new("web-forward")
                    .icon(IconName::ArrowRight)
                    .tooltip(forward)
                    .tooltip_placement(Placement::Right)
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, _, _| this.with_view(|v| v.go_forward()))),
            )
            .child(
                Button::new("web-reload")
                    .icon(IconName::RefreshCw)
                    .tooltip("Reload  F5")
                    .tooltip_placement(Placement::Right)
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, _, _| this.with_view(|v| v.reload()))),
            )
            .child(
                div()
                    .debug_selector(|| "web-address".into())
                    .flex_1()
                    .min_w_0()
                    // The box lets Esc through: restore the URL and give the keys back.
                    .on_action(
                        cx.listener(|this, _: &Escape, window, cx| this.leave_address(window, cx)),
                    )
                    .child(Input::new(&self.address).small().aria_label("Address")),
            )
            .children(self.keys_button(cx))
            .children(crate::shell::pr_from_url(&self.url).map(|_| {
                self.app_button(
                    "web-pr",
                    "pabrica::TogglePrPane",
                    "PR pane",
                    gpui_kit_assets::IconName::GitPullRequest,
                    cx,
                )
                .ghost()
            }))
            .child(
                Button::new("web-browser")
                    .icon(IconName::ExternalLink)
                    .when(!self.narrow.get(), |b| {
                        b.label("Open in browser")
                            .child(crate::keymap::key_hint("Ctrl+O"))
                    })
                    .tooltip("Open in your browser  Ctrl+O")
                    .tooltip_placement(Placement::Left)
                    .ghost()
                    .small()
                    .on_click(move |_, _, cx| super::open_external(&url, cx)),
            )
            .child(
                self.app_button(
                    "web-ask",
                    "pabrica::AskClaude",
                    "Ask Claude",
                    IconName::Bot,
                    cx,
                )
                .primary(),
            )
            .into_any_element()
    }
}

impl Render for WebPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (view, cut) = (self.view.clone(), self.cut.clone());
        let pane = cx.entity().downgrade();
        // Keeps the native view over this area as the window and panels resize.
        let body = canvas(
            move |bounds, window, cx| {
                if let Some(v) = view.borrow().as_ref() {
                    let _ = v.set_bounds(rect(bounds));
                }
                cover::start_frame(window, cx);
                let narrow = bounds.size.width < NARROW;
                let _ = pane.update(cx, |p, cx| {
                    if p.narrow.replace(narrow) != narrow {
                        // Next frame: this one is already being drawn.
                        let me = cx.entity();
                        cx.defer(move |cx| me.update(cx, |_, cx| cx.notify()));
                    }
                });
                let page = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                // Once this frame is drawn: popups are laid out after the page.
                window.defer(cx, move |window, cx| {
                    let holes =
                        cover::holes(bounds, window, cx, |p| !page.is_hovered_at(p, window));
                    let now = (bounds, holes);
                    if *cut.borrow() == now {
                        return;
                    }
                    if let Some(v) = view.borrow().as_ref() {
                        cover::cut(v, now.0, &now.1, window.scale_factor());
                    }
                    cut.replace(now);
                });
            },
            |_, _, _, _| {},
        )
        .size_full();
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(self.toolbar(cx))
            .when(self.failed, |d| {
                d.child(
                    div()
                        .p_4()
                        .text_sm()
                        .child("The web view did not start, so this page opened in your browser."),
                )
            })
            .child(
                div()
                    .debug_selector(|| "web-page".into())
                    .flex_1()
                    .min_h_0()
                    .child(body),
            )
    }
}

#[cfg(test)]
thread_local! {
    /// Tests have no native view: who was given the keys last, the page or the app.
    pub(crate) static PAGE_HAS_KEYS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Tests of the shell set this: a test window has no native view, and the tab would close.
#[cfg(test)]
pub(crate) struct KeepTabs;
#[cfg(test)]
impl gpui::Global for KeepTabs {}

/// Below this width the toolbar's buttons lose their labels, so the address keeps some room.
const NARROW: gpui::Pixels = px(700.0);

/// The tooltip of an app action: its key, and the one in the page when that differs.
fn app_tip(text: &str, here: Option<String>, in_page: Option<String>) -> String {
    match (here, in_page) {
        (Some(h), Some(p)) if h != p => format!("{text}  {h}, or {p} in the page"),
        (Some(k), _) | (None, Some(k)) => format!("{text}  {k}"),
        (None, None) => text.to_owned(),
    }
}

fn rect(b: Bounds<gpui::Pixels>) -> Rect {
    Rect {
        position: LogicalPosition::new(f32::from(b.origin.x), f32::from(b.origin.y)).into(),
        size: LogicalSize::new(f32::from(b.size.width), f32::from(b.size.height)).into(),
    }
}

/// The main window's native handle, kept so the web view can be built outside an update.
struct Parent(RawWindowHandle);

impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // SAFETY: the main window outlives every web pane in it.
        Ok(unsafe { WindowHandle::borrow_raw(self.0) })
    }
}

/// The browser flags of the last web view that started.
static IN_USE: Mutex<Option<String>> = Mutex::new(None);

/// WebView2 refuses a view whose flags differ from those of the views open on the same profile.
const FLAGS_DIFFER: &str = "0x8007139F";

/// Builds with the `wanted` flags, else with those in use. A closed app's browser can hold the
/// profile a moment longer, so it tries for a few seconds before it gives up.
async fn start<T>(
    wanted: String,
    in_use: &Mutex<Option<String>>,
    mut build: impl FnMut(&str) -> anyhow::Result<T>,
    pause: impl AsyncFn(),
) -> anyhow::Result<T> {
    let mut tries = 0;
    loop {
        let mut flags = vec![wanted.clone()];
        flags.extend(in_use.lock().ok().and_then(|f| f.clone()));
        flags.dedup();
        let mut refused = None;
        for f in flags {
            match build(&f) {
                Ok(view) => {
                    if let Ok(mut u) = in_use.lock() {
                        *u = Some(f);
                    }
                    return Ok(view);
                }
                Err(e) if e.to_string().contains(FLAGS_DIFFER) => refused = Some(e),
                Err(e) => return Err(e),
            }
        }
        tries += 1;
        if let Some(e) = refused
            && tries >= 6
        {
            return Err(e);
        }
        pause().await;
    }
}

/// Creates the platform web view as a child of `parent`; the first paint sizes it.
fn build(
    url: &str,
    parent: &Parent,
    context: &mut WebContext,
    tx: flume::Sender<Report>,
    policy: &super::LinkPolicy,
    (args, app_keys, vim, keyboard): (&str, &str, bool, keyboard::Shared),
    inbox: Option<&crate::prs::InboxMode>,
) -> anyhow::Result<WebView> {
    let (title, nav, open, page, pr) = (tx.clone(), tx.clone(), tx.clone(), tx.clone(), tx.clone());
    let code = policy.clone();
    let typed = keyboard.clone();
    let (refused, asks) = (tx.clone(), Rc::new(Cell::new(false)));
    let can_ask = asks.clone();
    let (github, pr_hosts) = (
        inbox.map(|m| m.hosts.clone()),
        inbox.map(|m| m.hosts.clone()),
    );
    let builder = WebViewBuilder::new_with_web_context(context)
        .with_url(url)
        .with_initialization_script(super::ICON_SCRIPT)
        .with_initialization_script(super::keys::script(&policy.keys, vim))
        .with_initialization_script(app_keys)
        // Outlook and OnePlan helpers for the Timesheet page; inert on every other site.
        .with_initialization_script(pabrica_timesheet::script::init_script())
        // Before the PRs page's, which opens every link it sees a click on.
        .with_initialization_script(
            (policy.work_items.as_ref())
                .map(|base| super::work_items::script(&policy.github_hosts, base))
                .unwrap_or_default(),
        )
        .with_initialization_script(review::script(&policy.github_hosts))
        .with_initialization_script(
            inbox
                .map(|_| crate::prs::inbox_script())
                .unwrap_or_default(),
        )
        .with_ipc_handler(move |req| {
            let from = req.uri().to_string();
            match super::PageMessage::parse(req.body()) {
                Some(super::PageMessage::Script { id, body }) => {
                    let _ = page.send(Report::Script(from, id, body));
                }
                Some(super::PageMessage::App(name)) => {
                    let _ = page.send(Report::AppKey(
                        name,
                        typed.held(|| platform::held_keys(false)),
                    ));
                }
                // The PRs page's own messages, only from a GitHub page in it.
                Some(m @ (super::PageMessage::Open { .. } | super::PageMessage::PrRows { .. })) => {
                    if github
                        .as_ref()
                        .is_some_and(|h| crate::prs::on_github(&from, h))
                    {
                        let _ = page.send(Report::Page(m));
                    }
                }
                Some(
                    m @ (super::PageMessage::WorkItem(_)
                    | super::PageMessage::Review(_)
                    | super::PageMessage::Thread(_)),
                ) => {
                    if crate::prs::on_github(&from, &code.github_hosts) {
                        let _ = page.send(Report::Page(m));
                    }
                }
                Some(m) if super::page_may_send(&code, &from, &m) => {
                    let _ = page.send(match super::pressed_key(&m) {
                        // WebView2 reports no press of a plain key, so a quick tap counts too.
                        Some(key) => {
                            let plain = !key.contains('-');
                            let held = typed.held(|| platform::held_keys(plain));
                            Report::Key(m, held)
                        }
                        None => Report::Page(m),
                    });
                }
                _ => {}
            }
        })
        .with_navigation_handler(move |url| {
            // On the PRs page a PR that loads the whole page goes to an app tab instead.
            if pr_hosts
                .as_ref()
                .is_some_and(|h| crate::prs::is_pr_url(&url, h))
            {
                let _ = pr.send(Report::Open(url));
                return false;
            }
            super::may_navigate(&url)
        })
        .with_bounds(rect(Bounds::default()))
        .with_document_title_changed_handler(move |t| {
            let _ = title.send(Report::Title(t));
        })
        .with_on_page_load_handler(move |event, url| {
            if matches!(event, PageLoadEvent::Started | PageLoadEvent::Finished) {
                let _ = nav.send(Report::Url(url));
            }
        })
        // wry allows every download otherwise.
        .with_download_started_handler(move |_, _| {
            if !can_ask.get() {
                let _ = refused.send(Report::Downloaded(Done::Refused));
            }
            can_ask.get()
        })
        .with_new_window_req_handler(move |url, _| {
            let _ = open.send(Report::Open(url));
            NewWindowResponse::Deny
        });
    let builder = platform::configure(builder, args);
    let view = platform::build_child(builder, parent)?;
    platform::on_keyboard(&view, keyboard);
    #[cfg(windows)]
    {
        let (ask, done) = (tx.clone(), tx.clone());
        let watched = super::downloads::native::watch(
            &view,
            move |d| drop(ask.send(Report::Download(d))),
            move |d| drop(done.send(Report::Downloaded(d))),
        );
        asks.set(watched.is_ok());
    }
    platform::on_source_changed(&view, move || {
        let _ = tx.send(Report::Moved);
    });
    Ok(view)
}

#[cfg(all(test, windows))]
pub(crate) use platform::is_down;
pub(super) use platform::key_code;

/// Only on Windows can the app check the keyboard itself, so elsewhere no key in a page runs an
/// app action. The toolbar buttons do.
#[cfg(not(target_os = "windows"))]
mod no_keyboard {
    pub fn on_source_changed(_: &wry::WebView, _: impl Fn() + 'static) {}

    pub fn on_keyboard(_: &wry::WebView, _: super::keyboard::Shared) {}

    pub fn held_keys(_: bool) -> Vec<u16> {
        Vec::new()
    }

    pub fn key_code(_: &str) -> Option<u16> {
        None
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use wry::{WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows as _};

    // Declared here: the windows-sys feature for them rebuilds every dependency.
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetAsyncKeyState(key: i32) -> i16;
        fn GetKeyState(key: i32) -> i16;
        fn VkKeyScanW(ch: u16) -> i16;
    }

    pub fn init() -> anyhow::Result<()> {
        Ok(())
    }

    pub fn configure<'a>(builder: WebViewBuilder<'a>, args: &str) -> WebViewBuilder<'a> {
        builder.with_additional_browser_args(args)
    }

    /// wry's own default flags, plus Windows sign-in for the Azure DevOps hosts so on-prem
    /// TFS signs in without a prompt. Intranet hosts already get it from the zone rules.
    pub fn browser_args(ado_hosts: &[String]) -> String {
        let mut args = "--disable-features=msWebOOUI,msPdfOOUI".to_owned();
        if !ado_hosts.is_empty() {
            args.push_str(&format!(" --auth-server-allowlist={}", ado_hosts.join(",")));
        }
        args
    }

    pub fn build_child(
        builder: WebViewBuilder<'_>,
        parent: &super::Parent,
    ) -> wry::Result<wry::WebView> {
        builder.build_as_child(parent)
    }

    pub fn start_pump<T: 'static>(_: &mut gpui::Context<T>) {}

    /// Runs `moved` whenever the address changes, also when the page's script changes it.
    pub fn on_source_changed(view: &wry::WebView, moved: impl Fn() + 'static) {
        let handler = webview2_com::SourceChangedEventHandler::create(Box::new(move |_, _| {
            moved();
            Ok(())
        }));
        let mut token = 0;
        // SAFETY: the web view is alive here, and keeps the handler for its own lifetime.
        if let Err(e) = unsafe { view.webview().add_SourceChanged(&handler, &mut token) } {
            eprintln!("pabrica: web view: {e}");
        }
    }

    /// The Windows key codes that are down now. It only reads the keyboard.
    /// With `tapped`, also those pressed since the last look, for an app too busy to look in time.
    /// Not Shift, Ctrl and Alt: one tapped earlier does not belong to this key.
    pub fn held_keys(tapped: bool) -> Vec<u16> {
        // SAFETY: no pointers; it takes any key code.
        (0x08..0xFF)
            .filter(|k| {
                let tapped = tapped && !(0x10..=0x12).contains(k);
                is_down(unsafe { GetAsyncKeyState(i32::from(*k)) }, tapped)
            })
            .collect()
    }

    /// The top bit is "down now", the lowest "pressed since the last call".
    pub fn is_down(state: i16, tapped: bool) -> bool {
        state < 0 || tapped && state & 1 == 1
    }

    /// Notes each key pressed with Ctrl or Alt in the page, and whether the page has the keys. The
    /// browser says so before the page hears of the key, and a page cannot fake it.
    pub fn on_keyboard(view: &wry::WebView, keyboard: super::keyboard::Shared) {
        use webview2_com::Microsoft::Web::WebView2::Win32::{
            COREWEBVIEW2_KEY_EVENT_KIND, COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
            COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN, COREWEBVIEW2_PHYSICAL_KEY_STATUS,
        };
        let (on, off) = (keyboard.clone(), keyboard.clone());
        let handler =
            webview2_com::AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
                let (mut key, mut status) = (0, COREWEBVIEW2_PHYSICAL_KEY_STATUS::default());
                // SAFETY: each writes to its own local.
                unsafe {
                    args.KeyEventKind(&mut kind)?;
                    args.VirtualKey(&mut key)?;
                    args.PhysicalKeyStatus(&mut status)?;
                }
                let down = [
                    COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
                    COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
                ];
                if down.contains(&kind) && !status.WasKeyDown.as_bool() {
                    // SAFETY: no pointers. During this event it gives the state for this key.
                    let with = |code| unsafe { GetKeyState(code) } < 0;
                    // Its "pressed since the last look" is used up: Ctrl+X is no tap of x.
                    unsafe { GetAsyncKeyState(key as i32) };
                    keyboard.press(super::Chord {
                        key: key as u16,
                        ctrl: with(0x11),
                        alt: with(0x12),
                        shift: with(0x10),
                    });
                }
                Ok(())
            }));
        let got = webview2_com::FocusChangedEventHandler::create(Box::new(move |_, _| {
            // Forgets what was typed elsewhere since the last look.
            held_keys(true);
            on.focus(true);
            Ok(())
        }));
        let lost = webview2_com::FocusChangedEventHandler::create(Box::new(move |_, _| {
            off.focus(false);
            Ok(())
        }));
        held_keys(true);
        let (c, mut token) = (view.controller(), 0);
        // SAFETY: the web view is alive here, and its controller keeps the handlers.
        let added = unsafe {
            c.add_AcceleratorKeyPressed(&handler, &mut token)
                .and_then(|()| c.add_GotFocus(&got, &mut token))
                .and_then(|()| c.add_LostFocus(&lost, &mut token))
        };
        if let Err(e) = added {
            eprintln!("pabrica: web view: {e}");
        }
    }

    /// The Windows key code of a key as the keymap spells it.
    pub fn key_code(key: &str) -> Option<u16> {
        if key == "space" {
            return Some(0x20);
        }
        if let Some(n) = key.strip_prefix('f').and_then(|n| n.parse::<u16>().ok()) {
            return (1..=24).contains(&n).then_some(0x6F + n);
        }
        let mut units = key.encode_utf16();
        let (Some(c), None) = (units.next(), units.next()) else {
            return None;
        };
        // SAFETY: no pointers. The low byte is the key code; -1 means no such key.
        let code = unsafe { VkKeyScanW(c) };
        (code != -1).then_some(code as u16 & 0xFF)
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use wry::WebViewBuilder;

    pub fn init() -> anyhow::Result<()> {
        Ok(())
    }

    pub fn configure<'a>(builder: WebViewBuilder<'a>, _: &str) -> WebViewBuilder<'a> {
        builder
    }

    pub fn browser_args(_: &[String]) -> String {
        String::new()
    }

    pub fn build_child(
        builder: WebViewBuilder<'_>,
        parent: &super::Parent,
    ) -> wry::Result<wry::WebView> {
        builder.build_as_child(parent)
    }

    pub fn start_pump<T: 'static>(_: &mut gpui::Context<T>) {}

    pub use super::no_keyboard::*;
}

#[cfg(target_os = "linux")]
mod platform {
    use std::time::Duration;

    use wry::WebViewBuilder;
    use wry::raw_window_handle::{
        HandleError, HasWindowHandle, RawWindowHandle, WindowHandle, XlibWindowHandle,
    };

    pub fn init() -> anyhow::Result<()> {
        gtk::init().map_err(|e| anyhow::anyhow!("gtk: {e}"))
    }

    pub fn configure<'a>(builder: WebViewBuilder<'a>, _: &str) -> WebViewBuilder<'a> {
        builder
    }

    pub fn browser_args(_: &[String]) -> String {
        String::new()
    }

    /// GPUI hands out an XCB handle; WebKitGTK wants Xlib, and the window id is the same.
    struct Xlib(RawWindowHandle);

    impl HasWindowHandle for Xlib {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            // SAFETY: the id comes from a window that outlives this call.
            Ok(unsafe { WindowHandle::borrow_raw(self.0) })
        }
    }

    pub fn build_child(
        builder: WebViewBuilder<'_>,
        parent: &super::Parent,
    ) -> wry::Result<wry::WebView> {
        let raw = match parent.0 {
            RawWindowHandle::Xcb(h) => {
                RawWindowHandle::Xlib(XlibWindowHandle::new(h.window.get().into()))
            }
            // Wayland has no child windows: the caller falls back to the browser.
            RawWindowHandle::Xlib(h) => RawWindowHandle::Xlib(h),
            _ => return Err(wry::Error::UnsupportedWindowHandle),
        };
        builder.build_as_child(&Xlib(raw))
    }

    pub use super::no_keyboard::*;

    /// Runs gtk's events alongside GPUI's while a web view is open.
    pub fn start_pump<T: 'static>(cx: &mut gpui::Context<T>) {
        static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if STARTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        cx.spawn(async move |_, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                while gtk::is_initialized() && gtk::events_pending() {
                    gtk::main_iteration_do(false);
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    /// The native page draws over GPUI, so a toolbar tooltip must open beside its button,
    /// inside the toolbar, never above or below it (later.md 2026-12-22).
    #[test]
    fn every_toolbar_tooltip_opens_beside_its_button() {
        let src = include_str!("pane.rs");
        let lines: Vec<&str> = src.lines().collect();
        let tips: Vec<usize> = (0..lines.len())
            .filter(|&i| lines[i].trim_start().starts_with(".tooltip("))
            .collect();
        assert!(tips.len() >= 5, "found {} tooltips", tips.len());
        for i in tips {
            assert!(
                lines[i + 1].contains(".tooltip_placement(Placement::Left)")
                    || lines[i + 1].contains(".tooltip_placement(Placement::Right)"),
                "line {}: a tooltip without a side placement",
                i + 1
            );
        }
    }

    /// A menu drawn by GPUI sits under the native page, so each one hides the page while open.
    #[test]
    fn every_toolbar_menu_hides_the_page_while_open() {
        let src = include_str!("pane.rs");
        let src = src.split("mod tests {").next().unwrap_or(src);
        assert!(!src.contains(".dropdown_menu("), "a tick would shut it");
        let menus: Vec<&str> = src.split("Popover::new(").skip(1).collect();
        assert!(!menus.is_empty());
        for m in menus {
            let next = m.find("Button::new(\"").unwrap_or(m.len());
            assert!(
                m[..next].contains(".on_open_change(") && m[..next].contains("set_menu_open"),
                "a dropdown that does not hide the page"
            );
        }
    }

    /// WebView2 as it behaves: every open view on the profile must share one set of flags.
    fn profile(open: Option<&str>, wanted: &str, in_use: Option<&str>) -> (bool, usize) {
        let in_use = super::Mutex::new(in_use.map(str::to_owned));
        let pauses = std::cell::Cell::new(0);
        let built = block(super::start(
            wanted.to_owned(),
            &in_use,
            |f| match open {
                Some(o) if o != f && pauses.get() < 2 => {
                    anyhow::bail!("Error {{ code: HRESULT(0x8007139F) }}")
                }
                _ => Ok(()),
            },
            async || pauses.set(pauses.get() + 1),
        ));
        (built.is_ok(), pauses.get())
    }

    fn block<T>(f: impl Future<Output = T>) -> T {
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        match std::pin::pin!(f).poll(&mut cx) {
            std::task::Poll::Ready(v) => v,
            std::task::Poll::Pending => panic!("nothing here waits"),
        }
    }

    /// A tab restored before the config had other flags, so every later link went to the browser
    /// until it closed (later.md 2026-12-22).
    #[test]
    fn a_page_opens_beside_one_with_other_flags() {
        // The open view's flags are known: the new page uses them, with no wait.
        assert_eq!(profile(Some("old"), "new", Some("old")), (true, 0));
        assert_eq!(profile(None, "new", None), (true, 0));
        // A closing app's browser still holds the profile: wait for it.
        assert_eq!(profile(Some("old"), "new", None), (true, 2));
    }

    #[test]
    fn a_page_that_cannot_start_gives_up() {
        let tries = std::cell::Cell::new(0);
        let run = |error: &'static str| {
            tries.set(0);
            let in_use = super::Mutex::new(None);
            let built: anyhow::Result<()> = block(super::start(
                "a".into(),
                &in_use,
                |_| {
                    tries.set(tries.get() + 1);
                    anyhow::bail!(error)
                },
                async || {},
            ));
            assert!(built.is_err());
            tries.get()
        };
        assert_eq!(run("0x8007139F"), 6);
        // Any other fault, such as no WebView2 on this PC, goes to the browser at once.
        assert_eq!(run("not installed"), 1);
    }

    /// The test window has no native handle, so the start fails and the browser gets the address.
    #[gpui::test]
    fn an_address_set_before_the_page_starts_is_kept(app: &mut gpui::TestAppContext) {
        app.update(gpui_component::init);
        let (_, cx) = app.add_window_view(|window, cx| {
            let mut p = super::WebPane::new("https://example.com/a".into(), window, cx);
            p.address.update(cx, |s, cx| {
                s.set_value("https://example.com/typed", window, cx)
            });
            p.go_to_address(false, window, cx);
            p
        });
        cx.run_until_parked();
        assert_eq!(
            cx.opened_url().as_deref(),
            Some("https://example.com/typed")
        );
    }

    /// The test window has no native handle, so the page never starts; the toolbar still draws.
    #[gpui::test]
    fn the_address_box_selects_all_goes_on_enter_and_esc_puts_the_url_back(
        app: &mut gpui::TestAppContext,
    ) {
        use gpui::AppContext as _;
        app.update(gpui_component::init);
        let mut pane = None;
        let (_, cx) = app.add_window_view(|window, cx| {
            let p = cx.new(|cx| super::WebPane::new("https://example.com/a".into(), window, cx));
            pane = Some(p.clone());
            gpui_component::Root::new(p, window, cx)
        });
        let pane = pane.unwrap();
        // Focus events only fire in the active window.
        cx.update(|window, _| window.activate_window());
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
        };
        let value = |cx: &mut gpui::VisualTestContext| {
            pane.read_with(cx, |p, cx| p.address.read(cx).value().to_string())
        };
        let focus = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                let a = pane.read(cx).address.clone();
                a.update(cx, |s, cx| s.focus(window, cx));
            });
            draw(cx);
        };
        draw(cx);
        assert_eq!(value(cx), "https://example.com/a");

        // Focus selects it all, so typing replaces it; Esc puts the URL back.
        focus(cx);
        cx.simulate_input("typo");
        assert_eq!(value(cx), "typo");
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert_eq!(value(cx), "https://example.com/a");

        focus(cx);
        cx.simulate_input("github.com/o/r");
        cx.simulate_keystrokes("enter");
        draw(cx);
        assert_eq!(
            pane.read_with(cx, |p, _| p.url.clone()),
            "https://github.com/o/r"
        );
        assert_eq!(value(cx), "https://github.com/o/r");

        focus(cx);
        cx.simulate_input("example.org");
        cx.simulate_keystrokes("ctrl-enter");
        draw(cx);
        assert_eq!(cx.opened_url().as_deref(), Some("https://example.org"));
        assert_eq!(
            pane.read_with(cx, |p, _| p.url.clone()),
            "https://github.com/o/r"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn ado_hosts_get_windows_sign_in_and_wry_defaults_stay() {
        let args = super::platform::browser_args(&["tfs.example.com".into(), "ado.corp".into()]);
        assert!(args.starts_with("--disable-features=msWebOOUI,msPdfOOUI "));
        assert!(
            !args.contains("SmartScreen"),
            "SmartScreen stays on (security review 2026-12-21)"
        );
        assert!(args.ends_with(" --auth-server-allowlist=tfs.example.com,ado.corp"));
        assert!(!super::platform::browser_args(&[]).contains("auth-server"));
    }
}
