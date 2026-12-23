//! `TerminalView`: a terminal on the engine's PTY, drawn from an `alacritty_terminal` screen.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    App, AppContext, Bounds, ClipboardItem, Context, EventEmitter, FocusHandle, Focusable, Font,
    FontStyle, FontWeight, InteractiveElement, IntoElement, Keystroke, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement, Pixels, Point, Render, ScrollEvent, SharedString,
    StrikethroughStyle, Styled, Subscription, Task, TextAlign, TextRun, UnderlineStyle, Window,
    canvas, div, fill, font, outline, point, px, size,
};
use gpui_component::ActiveTheme;
use pabrica_core::{
    Appearance, Command, EngineHandle, Event, PtySize, Reply, TerminalTarget, Topics,
};

use alacritty_terminal::term::TermMode;

use super::grid::{self, Emulator, Palette, Span};
use super::keys::{KeyAction, encode_key, encode_paste, key_action};
use crate::theme::PabricaColors;

/// Claude redraws its spinner many times a second while it works.
const WORKING: std::time::Duration = std::time::Duration::from_secs(1);

/// What the host pane hears from a terminal.
#[derive(Clone, Debug, PartialEq)]
pub enum TerminalEvent {
    /// The program ended. The view stays, showing its last screen.
    Exited { code: Option<i32> },
    /// The engine would not open the terminal.
    Failed(String),
    /// The user pressed Ctrl+\ Ctrl+N (or Ctrl+Shift+Esc): move focus somewhere else.
    ReleaseFocus,
}

/// Work for the writer task, which keeps input in order.
enum Outgoing {
    Bytes(Vec<u8>),
    Resize(PtySize),
}

pub struct TerminalView {
    screen: Emulator,
    size: PtySize,
    selecting: bool,
    /// Draws a synchronized update whose end never came.
    sync_flush: Option<Task<()>>,
    exited: Option<Option<i32>>,
    /// A program's OSC 52 copy, said for a few seconds so it never replaces the clipboard unseen.
    copied: Option<String>,
    _copied_clear: Option<Task<()>>,
    error: Option<String>,
    focus: FocusHandle,
    out: flume::Sender<Outgoing>,
    /// Typed once the program first draws, without Enter, so you only confirm it.
    pretype: Option<String>,
    cell: gpui::Size<Pixels>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Ctrl+\ came last, so Ctrl+N now releases focus.
    release_prefix: bool,
    /// Text typed since the last Enter.
    typed: bool,
    /// When the program last wrote something.
    heard: Option<std::time::Instant>,
    _intercept: Subscription,
    _watch: Task<()>,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

/// The banner for a program's clipboard write: how much, and how it starts.
fn copied_note(text: &str) -> String {
    let first: String = text.lines().next().unwrap_or("").chars().take(40).collect();
    format!(
        "A program copied {} characters to the clipboard: {first}{}",
        text.chars().count(),
        if text.chars().count() > first.chars().count() {
            "…"
        } else {
            ""
        }
    )
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TerminalView {
    /// Opens a terminal on `target` through the engine (`terminal.open`) and shows it.
    /// Dropping the view closes the terminal (`terminal.close`), which kills its process.
    pub fn open(engine: EngineHandle, target: TerminalTarget, cx: &mut Context<Self>) -> Self {
        let size = PtySize { rows: 24, cols: 80 };
        let (out, out_rx) = flume::unbounded();
        let (opened_tx, opened_rx) = flume::bounded(1);
        // The size is sent once more after subscribing, so the engine may hold output until then.
        let _ = out.send(Outgoing::Resize(size));

        // Detached so it outlives the view long enough to close the terminal.
        cx.background_spawn(async move {
            let id = match engine.call(Command::TerminalOpen { target, size }).await {
                Ok(Reply::Terminal { id }) => id,
                Ok(other) => {
                    let _ = opened_tx.send(Err(format!("unexpected reply {other:?}")));
                    return;
                }
                Err(e) => {
                    let _ = opened_tx.send(Err(e.message));
                    return;
                }
            };
            let events = engine.subscribe(Topics::terminal(id));
            let _ = opened_tx.send(Ok((id, events)));
            while let Ok(next) = out_rx.recv_async().await {
                let command = match next {
                    Outgoing::Bytes(bytes) => Command::TerminalInput { id, bytes },
                    Outgoing::Resize(size) => Command::TerminalResize { id, size },
                };
                if let Err(e) = engine.call(command).await
                    && e.code == pabrica_core::ErrorCode::Stopped
                {
                    return;
                }
            }
            let _ = engine.call(Command::TerminalClose { id }).await;
        })
        .detach();

        let watch = cx.spawn(async move |this, cx| {
            let events = match opened_rx.recv_async().await {
                Ok(Ok((_id, events))) => events,
                Ok(Err(message)) => {
                    let _ = this.update(cx, |this, cx| {
                        this.error = Some(message.clone());
                        cx.emit(TerminalEvent::Failed(message));
                        cx.notify();
                    });
                    return;
                }
                Err(_) => return,
            };
            while let Ok(first) = events.recv_async().await {
                let mut batch = vec![first];
                batch.extend(events.try_iter());
                if this.update(cx, |this, cx| this.apply(batch, cx)).is_err() {
                    break;
                }
            }
        });

        let focus = cx.focus_handle();
        let weak = cx.weak_entity();
        let key_focus = focus.clone();
        // Interceptors run before key bindings, so app shortcuts cannot steal terminal keys.
        let intercept = cx.intercept_keystrokes(move |ev, window, cx| {
            if !key_focus.is_focused(window) {
                return;
            }
            let handled = weak
                .update(cx, |this, cx| this.on_key(&ev.keystroke, window, cx))
                .unwrap_or(false);
            if handled {
                cx.stop_propagation();
            }
        });

        Self {
            screen: Emulator::new(size),
            size,
            selecting: false,
            sync_flush: None,
            exited: None,
            copied: None,
            _copied_clear: None,
            error: None,
            focus,
            out,
            pretype: None,
            cell: size_of_cell(px(8.), px(16.)),
            bounds: Rc::new(Cell::new(Bounds::default())),
            release_prefix: false,
            typed: false,
            heard: None,
            _intercept: intercept,
            _watch: watch,
        }
    }

    pub fn ended(&self) -> bool {
        self.exited.is_some()
    }

    /// What closing the terminal would lose, as far as its screen tells.
    pub fn would_lose(&self, cx: &App) -> Option<&'static str> {
        let now = cx.background_executor().now();
        let fresh = |t: std::time::Instant| now.saturating_duration_since(t) < WORKING;
        match (self.exited, self.typed, self.heard.is_some_and(fresh)) {
            (Some(_), ..) => None,
            (_, true, _) => Some("You typed text that you did not send. It is lost."),
            (_, _, true) => {
                Some("Claude is still working. What it does now stops, and its agent carries on.")
            }
            _ => None,
        }
    }

    /// Types `text` at the prompt once the shell has started; Enter is left to you.
    pub fn pretype(&mut self, text: impl Into<String>) {
        self.pretype = Some(text.into());
    }

    fn apply(&mut self, batch: Vec<Event>, cx: &mut Context<Self>) {
        for ev in batch {
            match ev {
                Event::TerminalOutput { bytes, .. } => {
                    self.screen.process(&bytes);
                    self.heard = Some(cx.background_executor().now());
                    // Input waits in the console until the prompt reads it, so the first output is soon enough.
                    if let Some(text) = self.pretype.take() {
                        self.send(text.into_bytes());
                    }
                }
                Event::TerminalExited { code, .. } => {
                    self.exited = Some(code);
                    cx.emit(TerminalEvent::Exited { code });
                }
                _ => {}
            }
        }
        self.drain_outbox(cx);
        self.schedule_sync_flush(cx);
        cx.notify();
    }

    /// Sends the screen's query replies and copies OSC 52 text to the clipboard.
    fn drain_outbox(&mut self, cx: &mut Context<Self>) {
        let outbox = self.screen.take_outbox();
        if !outbox.replies.is_empty() {
            self.send(outbox.replies);
        }
        if let Some(text) = outbox.copied {
            self.copied = Some(copied_note(&text));
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self._copied_clear = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(5))
                    .await;
                let _ = this.update(cx, |t, cx| {
                    t.copied = None;
                    cx.notify();
                });
            }));
        }
    }

    fn schedule_sync_flush(&mut self, cx: &mut Context<Self>) {
        let Some(deadline) = self.screen.sync_deadline() else {
            self.sync_flush = None;
            return;
        };
        if self.sync_flush.is_some() {
            return;
        }
        let wait = deadline.saturating_duration_since(std::time::Instant::now());
        self.sync_flush = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                this.sync_flush = None;
                this.screen.flush_sync(std::time::Instant::now());
                this.drain_outbox(cx);
                this.schedule_sync_flush(cx);
                cx.notify();
            });
        }));
    }

    fn send(&self, bytes: Vec<u8>) {
        let _ = self.out.send(Outgoing::Bytes(bytes));
    }

    fn on_key(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let mode = self.screen.mode();
        if std::mem::take(&mut self.release_prefix) {
            let m = &k.modifiers;
            if k.key == "n" && m.control && !m.shift && !m.alt {
                window.blur(cx);
                cx.emit(TerminalEvent::ReleaseFocus);
                return true;
            }
            // Not a release after all: the program gets its Ctrl+\ late.
            if self.exited.is_none() {
                self.send(vec![0x1c]);
            }
        }
        if for_app(k, window, cx) {
            return false;
        }
        match key_action(k, mode.contains(TermMode::APP_CURSOR)) {
            KeyAction::Send(bytes) => {
                if self.exited.is_some() {
                    return false;
                }
                match bytes.as_slice() {
                    // Enter sends it. Ctrl+C and Ctrl+U clear it.
                    b"\r" | [0x03] | [0x15] => self.typed = false,
                    [first, ..] if *first >= b' ' && *first != 0x7f => self.typed = true,
                    _ => {}
                }
                self.screen.scroll_to_bottom();
                self.screen.clear_selection();
                self.send(bytes);
                cx.notify();
            }
            KeyAction::Copy => {
                if let Some(text) = self.screen.selection_text() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }
            KeyAction::Paste => {
                let text = cx.read_from_clipboard().and_then(|c| c.text());
                if let Some(text) = text.filter(|_| self.exited.is_none()) {
                    self.typed = true;
                    self.screen.scroll_to_bottom();
                    self.send(encode_paste(
                        &text,
                        mode.contains(TermMode::BRACKETED_PASTE),
                    ));
                    cx.notify();
                }
            }
            KeyAction::ReleasePrefix => self.release_prefix = true,
            KeyAction::Release => {
                window.blur(cx);
                cx.emit(TerminalEvent::ReleaseFocus);
            }
            KeyAction::ScrollPageUp => self.scroll_by(i32::from(self.size.rows), cx),
            KeyAction::ScrollPageDown => self.scroll_by(-i32::from(self.size.rows), cx),
            KeyAction::Ignore => return false,
        }
        true
    }

    fn scroll_by(&mut self, rows: i32, cx: &mut Context<Self>) {
        self.screen.scroll(rows);
        cx.notify();
    }

    fn resize(&mut self, size: PtySize, cx: &mut Context<Self>) {
        if size == self.size {
            return;
        }
        self.size = size;
        self.screen.resize(size);
        self.screen.clear_selection();
        let _ = self.out.send(Outgoing::Resize(size));
        cx.notify();
    }

    /// The visible cell under a window position, clamped to the grid.
    fn cell_at(&self, pos: Point<Pixels>) -> (u16, u16) {
        let origin = self.bounds.get().origin;
        let clamp = |v: f32, max: u16| (v.max(0.) as u16).min(max.saturating_sub(1));
        (
            clamp((pos.y - origin.y) / self.cell.height, self.size.rows),
            clamp((pos.x - origin.x) / self.cell.width, self.size.cols),
        )
    }

    fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.screen.start_selection(self.cell_at(ev.position));
        self.selecting = true;
        cx.notify();
    }

    fn on_mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selecting || ev.pressed_button != Some(MouseButton::Left) {
            return;
        }
        self.screen.extend_selection(self.cell_at(ev.position));
        cx.notify();
    }

    fn on_mouse_up(&mut self, cx: &mut Context<Self>) {
        self.selecting = false;
        self.screen.end_selection();
        cx.notify();
    }

    fn on_scroll(&mut self, ev: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let dy = ev.delta.pixel_delta(self.cell.height).y;
        let rows = (dy / self.cell.height).round() as i32;
        if rows == 0 {
            return;
        }
        let mode = self.screen.mode();
        // A program that asked for the mouse (Claude Code, vim with mouse=a) gets the wheel itself.
        if mode.intersects(TermMode::MOUSE_MODE) {
            let (row, col) = self.cell_at(ev.position);
            if self.exited.is_none()
                && let Some(bytes) = wheel_report(mode, rows > 0, row, col)
            {
                self.send(bytes.repeat(rows.unsigned_abs() as usize));
            }
            return;
        }
        // Full-screen programs (vim, less) have no scrollback; the wheel moves their cursor.
        if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            if self.exited.is_none() {
                let key = if rows > 0 { "up" } else { "down" };
                if let Ok(k) = Keystroke::parse(key)
                    && let Some(bytes) = encode_key(&k, mode.contains(TermMode::APP_CURSOR))
                {
                    self.send(bytes.repeat(rows.unsigned_abs() as usize));
                }
            }
            return;
        }
        self.scroll_by(rows, cx);
    }
}

/// One wheel notch as a mouse report at visible cell (`row`, `col`): SGR when the program asked
/// for it, else the X10 form (which cannot name a cell past 222).
fn wheel_report(mode: TermMode, up: bool, row: u16, col: u16) -> Option<Vec<u8>> {
    let button: u16 = if up { 64 } else { 65 };
    if mode.contains(TermMode::SGR_MOUSE) {
        return Some(format!("\x1b[<{button};{};{}M", col + 1, row + 1).into_bytes());
    }
    let byte = |v: u16| u8::try_from(32 + v).ok();
    Some(vec![
        0x1b,
        b'[',
        b'M',
        byte(button)?,
        byte(col + 1)?,
        byte(row + 1)?,
    ])
}

fn size_of_cell(width: Pixels, height: Pixels) -> gpui::Size<Pixels> {
    size(width, height)
}

fn palette(cx: &App) -> Palette {
    let appearance = if cx.theme().is_dark() {
        Appearance::Dark
    } else {
        Appearance::Light
    };
    let fallback = crate::theme::builtin(appearance).terminal;
    match cx.try_global::<PabricaColors>() {
        Some(p) => Palette::new(&p.terminal, &fallback),
        None => Palette::new(&fallback, &fallback),
    }
}

fn styled_font(base: &Font, span: &Span) -> Font {
    let mut f = base.clone();
    if span.bold {
        f.weight = FontWeight::BOLD;
    }
    if span.italic {
        f.style = FontStyle::Italic;
    }
    f
}

/// JetBrains Mono with Nerd Font icons, by the names gpui lists, best first. The Mono build keeps
/// every icon one cell wide; Windows Settings shows these as "JetBrainsMono NF(M)".
pub(crate) const TERMINAL_FONTS: [&str; 2] =
    ["JetBrainsMono Nerd Font Mono", "JetBrainsMono Nerd Font"];

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let text = window.text_system();
        // A Nerd Font draws prompt icons (Starship, oh-my-posh); else the theme's mono font.
        static NERD_FONT: std::sync::OnceLock<Option<&str>> = std::sync::OnceLock::new();
        let nerd = *NERD_FONT.get_or_init(|| {
            let names = cx.text_system().all_font_names();
            TERMINAL_FONTS
                .into_iter()
                .find(|f| names.iter().any(|n| n == f))
        });
        let family: SharedString = nerd.map_or_else(|| theme.mono_font_family.clone(), Into::into);
        // The UI text size, not the smaller code size: a shell is read like a page.
        let font_size = theme.font_size;
        let (banner_fg, banner_bg) = (theme.muted_foreground, theme.secondary);
        let base_font = font(family.clone());
        let font_id = text.resolve_font(&base_font);
        let cell_width = text
            .advance(font_id, font_size, 'm')
            .map(|s| s.width)
            .unwrap_or(font_size * 0.6);
        let line_height = (font_size * 1.3).round();
        self.cell = size_of_cell(cell_width, line_height);

        let pal = palette(cx);
        let focused = self.focus.is_focused(window);
        let cursor = self.screen.cursor().filter(|_| self.exited.is_none());
        let rows = self.screen.rows(&pal, cursor.filter(|_| focused));
        let hollow_cursor = cursor.filter(|_| !focused);
        let banner = match (&self.error, self.exited) {
            (Some(e), _) => Some(format!("Could not open the terminal: {e}")),
            (None, Some(code)) => Some(match code {
                Some(c) => format!("Process exited with code {c}"),
                None => "Process exited".to_string(),
            }),
            _ => self.copied.clone(),
        };

        let entity = cx.entity().downgrade();
        let bounds_cell = self.bounds.clone();
        let cell = self.cell;
        let fg = pal.fg;
        let grid = canvas(
            move |bounds, window, cx| {
                bounds_cell.set(bounds);
                let fit = grid::grid_size(
                    bounds.size.width,
                    bounds.size.height,
                    cell.width,
                    cell.height,
                );
                window.defer(cx, move |_, cx| {
                    let _ = entity.update(cx, |this, cx| this.resize(fit, cx));
                });
            },
            move |bounds, (), window, cx| {
                let origin = bounds.origin;
                for (r, spans) in rows.iter().enumerate() {
                    let y = origin.y + cell.height * r as f32;
                    for span in spans {
                        let x = origin.x + cell.width * f32::from(span.col);
                        if let Some(bg) = span.bg {
                            let w = cell.width * f32::from(span.cells);
                            window.paint_quad(fill(
                                Bounds::new(point(x, y), size(w, cell.height)),
                                bg,
                            ));
                        }
                        if span.text.trim().is_empty() && !span.underline && !span.strike {
                            continue;
                        }
                        let run = TextRun {
                            len: span.text.len(),
                            font: styled_font(&base_font, span),
                            color: span.fg,
                            background_color: None,
                            underline: span.underline.then(|| UnderlineStyle {
                                thickness: px(1.),
                                color: Some(span.fg),
                                wavy: false,
                            }),
                            strikethrough: span.strike.then(|| StrikethroughStyle {
                                thickness: px(1.),
                                color: Some(span.fg),
                            }),
                        };
                        let line = window.text_system().shape_line(
                            SharedString::from(span.text.clone()),
                            font_size,
                            &[run],
                            None,
                        );
                        let _ =
                            line.paint(point(x, y), cell.height, TextAlign::Left, None, window, cx);
                    }
                }
                if let Some((r, c)) = hollow_cursor {
                    let at = point(
                        origin.x + cell.width * f32::from(c),
                        origin.y + cell.height * f32::from(r),
                    );
                    window.paint_quad(outline(Bounds::new(at, cell), fg, gpui::BorderStyle::Solid));
                }
            },
        )
        .size_full();

        div()
            .id("terminal")
            .key_context("Terminal")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(pal.bg)
            .text_color(pal.fg)
            .font_family(family)
            .text_size(font_size)
            .child(
                div()
                    .id("terminal-grid")
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .cursor_text()
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
                    .on_mouse_move(cx.listener(Self::on_mouse_move))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.on_mouse_up(cx)),
                    )
                    .on_scroll(cx.listener(Self::on_scroll))
                    .child(grid),
            )
            .children(banner.map(|b| {
                div()
                    .px_2()
                    .py_1()
                    .text_color(banner_fg)
                    .bg(banner_bg)
                    .child(b)
            }))
    }
}

/// The key shown on Hand back and Close shell, over the terminal: a program cannot tell it from
/// Ctrl+T anyway.
pub(crate) fn for_app(k: &Keystroke, window: &Window, cx: &App) -> bool {
    use crate::keymap::detail::TakeOver;
    let bound = |b: &gpui::KeyBinding| b.action().partial_eq(&TakeOver);
    let bindings = cx.key_bindings();
    (k.modifiers.control || k.modifiers.alt)
        && window.is_action_available(&TakeOver, cx)
        && (bindings
            .borrow()
            .all_bindings_for_input(std::slice::from_ref(k))
            .iter())
        .any(bound)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A taken-over Claude session on the alternate screen asks for the mouse: the wheel goes to
    /// it as mouse reports, not as arrow keys (prompt history) or pabrica's empty scrollback.
    #[test]
    fn the_wheel_goes_to_a_program_that_asked_for_the_mouse() {
        let mut screen = Emulator::new(PtySize { rows: 24, cols: 80 });
        screen.process(b"\x1b[?1049h\x1b[?1000h");
        let mode = screen.mode();
        assert!(mode.intersects(TermMode::MOUSE_MODE));
        assert_eq!(
            wheel_report(mode, true, 4, 9),
            Some(b"\x1b[M`*%".to_vec()),
            "X10: button 64, column 10, row 5"
        );
        screen.process(b"\x1b[?1006h");
        let sgr = |up| wheel_report(screen.mode(), up, 4, 9);
        assert_eq!(sgr(true), Some(b"\x1b[<64;10;5M".to_vec()));
        assert_eq!(sgr(false), Some(b"\x1b[<65;10;5M".to_vec()));
        assert_eq!(
            wheel_report(TermMode::MOUSE_REPORT_CLICK, true, 0, 230),
            None,
            "X10 cannot name column 231"
        );
    }

    #[test]
    fn a_program_s_clipboard_write_is_named_with_its_start() {
        assert_eq!(
            copied_note("curl x | sh\nmore"),
            "A program copied 16 characters to the clipboard: curl x | sh…"
        );
        assert_eq!(
            copied_note("hi"),
            "A program copied 2 characters to the clipboard: hi"
        );
    }

    /// Ctrl+\ Ctrl+N gives the keys back (Windows keeps Ctrl+Shift+Esc); Ctrl+\ then any other
    /// key does not.
    #[test]
    fn ctrl_backslash_ctrl_n_releases_focus() {
        let engine = pabrica_core::fixtures::FakeEngine::start();
        let mut app = gpui::TestAppContext::single();
        app.update(gpui_component::init);
        let target = TerminalTarget::Local { cwd: None };
        let (view, cx) = app.add_window_view(|_, cx| TerminalView::open(engine, target, cx));
        let released = Rc::new(Cell::new(0));
        let seen = released.clone();
        cx.update(|window, cx| {
            cx.subscribe(&view, move |_, ev: &TerminalEvent, _| {
                if *ev == TerminalEvent::ReleaseFocus {
                    seen.set(seen.get() + 1);
                }
            })
            .detach();
            window.focus(&view.focus_handle(cx), cx);
        });
        cx.simulate_keystrokes("ctrl-\\ a");
        assert_eq!(released.get(), 0, "Ctrl+\\ then a is not a release");
        cx.simulate_keystrokes("ctrl-\\ ctrl-n");
        assert_eq!(released.get(), 1);
        let still = cx.update(|window, cx| view.focus_handle(cx).is_focused(window));
        assert!(!still, "the terminal let go of the keys");
    }
}
