//! The web view window: a GPUI window with a toolbar, and the platform web view as a child
//! of it below the toolbar. It is its own window, not a pane in the main one, because a native
//! child view always draws on top: it would cover the palette, menus and toasts there.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{
    App, AppContext, Bounds, Context, Entity, IntoElement, ParentElement, Render, Styled,
    TitlebarOptions, Window, WindowBounds, WindowHandle, WindowOptions, canvas, div, point, px,
    size,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, IconName, Root, Sizable, h_flex, v_flex};
use wry::dpi::{LogicalPosition, LogicalSize};
use wry::{NewWindowResponse, PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder};

/// What the web view reports back to the window.
enum Report {
    Title(String),
    Url(String),
    /// A link asked for a new window; it opens in this one instead.
    Open(String),
}

/// The one web view window, reused by every "Open here".
struct Open(WindowHandle<Root>, Entity<WebViewWindow>);

impl gpui::Global for Open {}

pub struct WebViewWindow {
    url: String,
    title: String,
    view: Rc<RefCell<Option<WebView>>>,
    /// Kept alive as long as the web view; it names the profile folder.
    _context: WebContext,
    _pump: gpui::Task<()>,
}

/// Opens `url` in the web view window, opening the window beside the main one if needed.
/// If the platform web view cannot start, the page opens in the browser instead.
pub fn show(url: &str, cx: &mut App) {
    if let Some(Open(handle, view)) = cx.try_global::<Open>() {
        let (handle, view) = (*handle, view.clone());
        let shown = handle.update(cx, |_, window, cx| {
            view.update(cx, |v, cx| v.load(url, cx));
            window.activate_window();
        });
        if shown.is_ok() {
            return;
        }
    }
    let bounds = beside_main(cx);
    let url = url.to_owned();
    let made: Rc<RefCell<Option<Entity<WebViewWindow>>>> = Rc::default();
    let task = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(480.0), px(360.0))),
            titlebar: Some(TitlebarOptions {
                title: Some(url.clone().into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        {
            let (made, url) = (made.clone(), url.clone());
            move |window, cx| {
                let v = cx.new(|cx| WebViewWindow::new(url, window, cx));
                *made.borrow_mut() = Some(v.clone());
                cx.new(|cx| Root::new(v, window, cx))
            }
        },
    );
    cx.spawn(async move |cx| {
        let handle = task.await;
        cx.update(|cx| {
            let view = made.borrow_mut().take();
            match (handle, view) {
                (Ok(handle), Some(view)) if view.read(cx).view.borrow().is_some() => {
                    cx.set_global(Open(handle, view));
                }
                (handle, _) => {
                    eprintln!("pabrica: the web view could not start; opening the browser");
                    if let Ok(h) = handle {
                        let _ = h.update(cx, |_, window, _| window.remove_window());
                    }
                    cx.open_url(&url);
                }
            }
        });
    })
    .detach();
}

/// To the right of the main window when the screen has room, else over its right half.
fn beside_main(cx: &mut App) -> Bounds<gpui::Pixels> {
    let w = px(960.0);
    let main = cx.active_window().and_then(|h| {
        h.update(cx, |_, window, cx| (window.bounds(), window.display(cx)))
            .ok()
    });
    let Some((main, display)) = main else {
        return Bounds::centered(None, size(w, px(860.0)), cx);
    };
    let screen = display.map(|d| d.bounds()).unwrap_or(main);
    let x = if main.right() + w <= screen.right() {
        main.right()
    } else {
        (main.right() - w).max(screen.left())
    };
    Bounds::new(point(x, main.top()), size(w, main.size.height))
}

/// The profile folder: one per pabrica profile, so `--demo` signs in separately.
fn data_dir() -> PathBuf {
    pabrica_config::Paths::from_system()
        .data_dir
        .join("webview")
}

impl WebViewWindow {
    fn new(url: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (tx, rx) = flume::unbounded::<Report>();
        let mut context = WebContext::new(Some(data_dir()));
        let view = match build(&url, window, &mut context, tx, cx) {
            Ok(v) => Some(v),
            Err(e) => {
                eprintln!("pabrica: web view: {e}");
                None
            }
        };
        let view = Rc::new(RefCell::new(view));
        let pump = cx.spawn(async move |this, cx| {
            while let Ok(report) = rx.recv_async().await {
                let done = this.update(cx, |this, cx| match report {
                    Report::Title(t) => {
                        this.title = t;
                        cx.notify();
                    }
                    Report::Url(u) => {
                        this.url = u;
                        cx.notify();
                    }
                    Report::Open(u) => this.load(&u, cx),
                });
                if done.is_err() {
                    break;
                }
            }
        });
        platform::start_pump(cx);
        Self {
            title: url.clone(),
            url,
            view,
            _context: context,
            _pump: pump,
        }
    }

    fn with_view(&self, f: impl FnOnce(&WebView) -> wry::Result<()>) {
        if let Some(v) = self.view.borrow().as_ref()
            && let Err(e) = f(v)
        {
            eprintln!("pabrica: web view: {e}");
        }
    }

    pub fn load(&mut self, url: &str, cx: &mut Context<Self>) {
        self.url = url.to_owned();
        self.with_view(|v| v.load_url(url));
        cx.notify();
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let url = self.url.clone();
        h_flex()
            .h(px(44.0))
            .flex_none()
            .px_2()
            .gap_1()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.title_bar)
            .child(
                Button::new("web-back")
                    .icon(IconName::ArrowLeft)
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, _, _| this.with_view(|v| v.go_back()))),
            )
            .child(
                Button::new("web-forward")
                    .icon(IconName::ArrowRight)
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, _, _| this.with_view(|v| v.go_forward()))),
            )
            .child(
                Button::new("web-reload")
                    .icon(IconName::RefreshCw)
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, _, _| this.with_view(|v| v.reload()))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(theme.secondary)
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .truncate()
                    .child(url.clone()),
            )
            .child(
                Button::new("web-browser")
                    .icon(IconName::ExternalLink)
                    .label("Open in browser")
                    .ghost()
                    .small()
                    .on_click(move |_, _, cx| cx.open_url(&url)),
            )
    }
}

impl Render for WebViewWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_window_title(&self.title);
        let view = self.view.clone();
        let theme = cx.theme();
        let body = if view.borrow().is_some() {
            // Keeps the native view over this area as the window resizes.
            canvas(
                move |bounds, _, _| {
                    if let Some(v) = view.borrow().as_ref() {
                        let _ = v.set_bounds(rect(bounds));
                    }
                },
                |_, _, _, _| {},
            )
            .size_full()
            .into_any_element()
        } else {
            div()
                .p_4()
                .text_color(theme.danger)
                .child("The web view could not start. Use Open in browser.")
                .into_any_element()
        };
        v_flex()
            .size_full()
            .bg(theme.background)
            .child(self.toolbar(cx))
            .child(div().flex_1().min_h_0().child(body))
    }
}

fn rect(b: Bounds<gpui::Pixels>) -> Rect {
    Rect {
        position: LogicalPosition::new(f32::from(b.origin.x), f32::from(b.origin.y)).into(),
        size: LogicalSize::new(f32::from(b.size.width), f32::from(b.size.height)).into(),
    }
}

/// Creates the platform web view as a child of `window`, below the toolbar.
fn build(
    url: &str,
    window: &mut Window,
    context: &mut WebContext,
    tx: flume::Sender<Report>,
    cx: &App,
) -> anyhow::Result<WebView> {
    platform::init()?;
    let vp = window.viewport_size();
    let initial = Bounds::new(
        point(px(0.0), px(44.0)),
        size(vp.width, (vp.height - px(44.0)).max(px(0.0))),
    );
    let (title, nav, open) = (tx.clone(), tx.clone(), tx);
    let builder = WebViewBuilder::new_with_web_context(context)
        .with_url(url)
        .with_bounds(rect(initial))
        .with_document_title_changed_handler(move |t| {
            let _ = title.send(Report::Title(t));
        })
        .with_on_page_load_handler(move |event, url| {
            if matches!(event, PageLoadEvent::Started | PageLoadEvent::Finished) {
                let _ = nav.send(Report::Url(url));
            }
        })
        .with_new_window_req_handler(move |url, _| {
            let _ = open.send(Report::Open(url));
            NewWindowResponse::Deny
        });
    let builder = platform::configure(builder, &super::policy(cx).ado_hosts);
    Ok(platform::build_child(builder, window)?)
}

#[cfg(target_os = "windows")]
mod platform {
    use wry::{WebViewBuilder, WebViewBuilderExtWindows};

    pub fn init() -> anyhow::Result<()> {
        Ok(())
    }

    /// wry's own default flags, plus Windows sign-in for the Azure DevOps hosts so on-prem
    /// TFS signs in without a prompt. Intranet hosts already get it from the zone rules.
    pub fn configure<'a>(builder: WebViewBuilder<'a>, ado_hosts: &[String]) -> WebViewBuilder<'a> {
        builder.with_additional_browser_args(browser_args(ado_hosts))
    }

    pub fn browser_args(ado_hosts: &[String]) -> String {
        let mut args = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection".to_owned();
        if !ado_hosts.is_empty() {
            args.push_str(&format!(" --auth-server-allowlist={}", ado_hosts.join(",")));
        }
        args
    }

    pub fn build_child(
        builder: WebViewBuilder<'_>,
        window: &gpui::Window,
    ) -> wry::Result<wry::WebView> {
        builder.build_as_child(window)
    }

    pub fn start_pump<T: 'static>(_: &mut gpui::Context<T>) {}
}

#[cfg(target_os = "macos")]
mod platform {
    use wry::WebViewBuilder;

    pub fn init() -> anyhow::Result<()> {
        Ok(())
    }

    pub fn configure<'a>(builder: WebViewBuilder<'a>, _: &[String]) -> WebViewBuilder<'a> {
        builder
    }

    pub fn build_child(
        builder: WebViewBuilder<'_>,
        window: &gpui::Window,
    ) -> wry::Result<wry::WebView> {
        builder.build_as_child(window)
    }

    pub fn start_pump<T: 'static>(_: &mut gpui::Context<T>) {}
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

    pub fn configure<'a>(builder: WebViewBuilder<'a>, _: &[String]) -> WebViewBuilder<'a> {
        builder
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
        window: &gpui::Window,
    ) -> wry::Result<wry::WebView> {
        // gpui's own `Window::window_handle` shadows the trait method.
        let handle = HasWindowHandle::window_handle(window)
            .map_err(|_| wry::Error::UnsupportedWindowHandle)?;
        let raw = match handle.as_raw() {
            RawWindowHandle::Xcb(h) => {
                RawWindowHandle::Xlib(XlibWindowHandle::new(h.window.get().into()))
            }
            // Wayland has no child windows: the caller falls back to the browser.
            RawWindowHandle::Xlib(h) => RawWindowHandle::Xlib(h),
            _ => return Err(wry::Error::UnsupportedWindowHandle),
        };
        builder.build_as_child(&Xlib(raw))
    }

    /// Runs gtk's events alongside GPUI's while the web view window is open.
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
                while gtk::events_pending() {
                    gtk::main_iteration_do(false);
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "windows")]
    #[test]
    fn ado_hosts_get_windows_sign_in_and_wry_defaults_stay() {
        let args = super::platform::browser_args(&["tfs.example.com".into(), "ado.corp".into()]);
        assert!(args.starts_with("--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection"));
        assert!(args.ends_with(" --auth-server-allowlist=tfs.example.com,ado.corp"));
        assert!(!super::platform::browser_args(&[]).contains("auth-server"));
    }
}
