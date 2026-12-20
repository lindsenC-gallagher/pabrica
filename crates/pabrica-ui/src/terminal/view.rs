//! `TerminalView`: a terminal on the engine's PTY, drawn from a vt100 screen.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    App, AppContext, Bounds, ClipboardItem, Context, EventEmitter, FocusHandle, Focusable, Font,
    FontStyle, FontWeight, InteractiveElement, IntoElement, Keystroke, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement, Pixels, Point, Render, ScrollEvent, SharedString, Styled,
    Subscription, Task, TextAlign, TextRun, UnderlineStyle, Window, canvas, div, fill, font,
    outline, point, px, size,
};
use gpui_component::ActiveTheme;
use pabrica_core::{
    Appearance, Command, EngineHandle, Event, PtySize, Reply, TerminalTarget, Topics,
};

use super::grid::{self, Palette, Replies, Selection, Span};
use super::keys::{KeyAction, encode_paste, key_action};
use crate::theme::PabricaColors;

/// What the host pane hears from a terminal.
#[derive(Clone, Debug, PartialEq)]
pub enum TerminalEvent {
    /// The program ended. The view stays, showing its last screen.
    Exited { code: Option<i32> },
    /// The engine would not open the terminal.
    Failed(String),
    /// The user pressed Ctrl+Shift+Esc: move focus somewhere else.
    ReleaseFocus,
}

/// Work for the writer task, which keeps input in order.
enum Outgoing {
    Bytes(Vec<u8>),
    Resize(PtySize),
}

pub struct TerminalView {
    parser: vt100::Parser<Replies>,
    size: PtySize,
    /// Rows scrolled back from the live screen.
    scroll: usize,
    selection: Option<Selection>,
    selecting: bool,
    exited: Option<Option<i32>>,
    error: Option<String>,
    focus: FocusHandle,
    out: flume::Sender<Outgoing>,
    /// Typed once the program first draws, without Enter, so you only confirm it.
    pretype: Option<String>,
    cell: gpui::Size<Pixels>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    _intercept: Subscription,
    _watch: Task<()>,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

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
            parser: grid::new_parser(size),
            size,
            scroll: 0,
            selection: None,
            selecting: false,
            exited: None,
            error: None,
            focus,
            out,
            pretype: None,
            cell: size_of_cell(px(8.), px(16.)),
            bounds: Rc::new(Cell::new(Bounds::default())),
            _intercept: intercept,
            _watch: watch,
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
                    self.parser.process(&bytes);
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
        let replies = std::mem::take(&mut self.parser.callbacks_mut().0);
        if !replies.is_empty() {
            self.send(replies);
        }
        cx.notify();
    }

    fn send(&self, bytes: Vec<u8>) {
        let _ = self.out.send(Outgoing::Bytes(bytes));
    }

    fn on_key(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let screen = self.parser.screen();
        match key_action(k, screen.application_cursor()) {
            KeyAction::Send(bytes) => {
                if self.exited.is_some() {
                    return false;
                }
                self.scroll = 0;
                self.selection = None;
                self.send(bytes);
                cx.notify();
            }
            KeyAction::Copy => {
                if let Some(sel) = &self.selection {
                    cx.write_to_clipboard(ClipboardItem::new_string(sel.text(screen)));
                }
            }
            KeyAction::Paste => {
                let text = cx.read_from_clipboard().and_then(|c| c.text());
                if let Some(text) = text.filter(|_| self.exited.is_none()) {
                    self.scroll = 0;
                    self.send(encode_paste(&text, screen.bracketed_paste()));
                    cx.notify();
                }
            }
            KeyAction::Release => {
                window.blur(cx);
                cx.emit(TerminalEvent::ReleaseFocus);
            }
            KeyAction::ScrollPageUp => self.scroll_by(self.size.rows as isize, cx),
            KeyAction::ScrollPageDown => self.scroll_by(-(self.size.rows as isize), cx),
            KeyAction::Ignore => return false,
        }
        true
    }

    fn scroll_by(&mut self, rows: isize, cx: &mut Context<Self>) {
        self.scroll = self.scroll.saturating_add_signed(rows);
        cx.notify();
    }

    fn resize(&mut self, size: PtySize, cx: &mut Context<Self>) {
        if size == self.size {
            return;
        }
        self.size = size;
        self.parser
            .set_size(grid::nz(size.rows), grid::nz(size.cols));
        self.selection = None;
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
        let at = self.cell_at(ev.position);
        self.selection = Some(Selection {
            anchor: at,
            head: at,
        });
        self.selecting = true;
        cx.notify();
    }

    fn on_mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selecting || ev.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let head = self.cell_at(ev.position);
        if let Some(sel) = &mut self.selection {
            sel.head = head;
            cx.notify();
        }
    }

    fn on_mouse_up(&mut self, cx: &mut Context<Self>) {
        self.selecting = false;
        // A click without a drag selects nothing.
        if self.selection.is_some_and(|s| s.anchor == s.head) {
            self.selection = None;
        }
        cx.notify();
    }

    fn on_scroll(&mut self, ev: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let dy = ev.delta.pixel_delta(self.cell.height).y;
        let rows = (dy / self.cell.height).round() as isize;
        if rows != 0 {
            self.scroll_by(rows, cx);
        }
    }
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
const TERMINAL_FONTS: [&str; 2] = ["JetBrainsMono Nerd Font Mono", "JetBrainsMono Nerd Font"];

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
        let screen = self.parser.screen_mut();
        screen.set_scrollback(self.scroll);
        self.scroll = screen.scrollback();
        let screen = self.parser.screen();
        let live = self.scroll == 0 && self.exited.is_none() && !screen.hide_cursor();
        let cursor = live.then(|| screen.cursor_position());
        let rows = grid::rows(
            screen,
            &pal,
            cursor.filter(|_| focused),
            self.selection.as_ref(),
        );
        let hollow_cursor = cursor.filter(|_| !focused);
        let banner = match (&self.error, self.exited) {
            (Some(e), _) => Some(format!("Could not open the terminal: {e}")),
            (None, Some(code)) => Some(match code {
                Some(c) => format!("Process exited with code {c}"),
                None => "Process exited".to_string(),
            }),
            _ => None,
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
                        if span.text.trim().is_empty() && !span.underline {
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
                            strikethrough: None,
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
