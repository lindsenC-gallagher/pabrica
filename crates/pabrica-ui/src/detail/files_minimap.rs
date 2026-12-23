//! The strip beside the code: the whole file drawn small, with the part on screen marked. Alt+M
//! hides it, and it makes way by itself when the pane is narrow.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{AnyElement, Bounds, Context, MouseButton, Pixels, canvas, div, fill, point, px, size};
use gpui_component::ActiveTheme as _;
use gpui_component::input::EditorState;

use super::FilesView;

pub(super) const WIDTH: f32 = 64.0;
/// The code beside the strip gets at least this much, or the strip is left out.
const CODE: f32 = 480.0;
/// One line's height in a short file. A long file shares the strip out.
const LINE: f32 = 3.0;
/// Pixels to a character, up to the strip's edge.
const CHAR: f32 = 0.6;

/// Where each line's text starts and ends, in characters.
type Lines = Rc<Vec<(u16, u16)>>;

/// The open file's lines, kept until the next edit.
#[derive(Default)]
pub(super) struct Minimap {
    of: Option<(gpui::EntityId, u64)>,
    lines: Lines,
    /// Where the strip was last drawn, for clicks.
    bounds: Rc<std::cell::Cell<Bounds<Pixels>>>,
}

fn measure(text: &str) -> Vec<(u16, u16)> {
    let of = |line: &str| {
        let (mut from, mut at) = (None, 0u16);
        let mut to = 0;
        // Past the strip's edge nothing is drawn.
        for c in line.chars().take((WIDTH / CHAR) as usize) {
            let width = if c == '\t' { 4 } else { 1 };
            if !c.is_whitespace() {
                from.get_or_insert(at);
                to = at + 1;
            }
            at += width;
        }
        (from.unwrap_or(0), to)
    };
    text.split('\n').map(of).collect()
}

/// How tall a line is drawn, for `n` lines on `h` pixels.
fn line_height(n: usize, h: f32) -> f32 {
    (h / n.max(1) as f32).min(LINE)
}

/// The line drawn at `y`.
fn line_at(y: f32, n: usize, h: f32) -> f32 {
    (y / line_height(n, h).max(f32::EPSILON)).clamp(0.0, n as f32)
}

/// The bars: top, left edge and width. Lines that share a pixel row are drawn as one.
fn bars(lines: &[(u16, u16)], h: f32) -> Vec<(f32, f32, f32)> {
    let each = line_height(lines.len(), h);
    let step = (2.0 / each).ceil().max(1.0) as usize;
    let step = if each >= 2.0 { 1 } else { step };
    let mut out = Vec::new();
    for (i, group) in lines.chunks(step).enumerate() {
        let text = group.iter().filter(|(from, to)| to > from);
        let from = text.clone().map(|l| l.0).min();
        let to = text.map(|l| l.1).max();
        if let (Some(from), Some(to)) = (from, to) {
            let x = (f32::from(from) * CHAR).min(WIDTH);
            let w = (f32::from(to) * CHAR).min(WIDTH) - x;
            out.push(((i * step) as f32 * each, x, w));
        }
    }
    out
}

/// The buffer lines on screen.
fn on_screen(e: &EditorState) -> Option<(usize, usize)> {
    let rows = e.visible_row_range()?;
    let line = |row| e.display_map().display_row_to_buffer_line(row);
    Some((line(rows.start), line(rows.end.saturating_sub(1)) + 1))
}

impl FilesView {
    /// Alt+M: the minimap shows, or not.
    pub(super) fn toggle_minimap(&mut self, cx: &mut Context<Self>) {
        self.minimap_on = !self.minimap_on;
        cx.notify();
    }

    pub(super) fn render_minimap(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let editor = self.editor.clone().filter(|_| self.minimap_on)?;
        let e = editor.read(cx);
        // The strip's own width counts, or it would come and go with every frame.
        let shown = self.minimap.of.is_some();
        let wide = f32::from(e.input_bounds().size.width) + if shown { WIDTH } else { 0.0 };
        if wide < CODE + WIDTH {
            self.minimap.of = None;
            return None;
        }
        let of = Some((editor.entity_id(), self.edits));
        if self.minimap.of != of {
            self.minimap.lines = Rc::new(measure(&e.value()));
            self.minimap.of = of;
        }
        let lines = self.minimap.lines.clone();
        let view = on_screen(e);
        let theme = cx.theme();
        let (text, name, box_) = (
            theme.muted_foreground.opacity(0.45),
            theme.primary.opacity(0.8),
            theme.foreground.opacity(0.12),
        );
        let heads: Vec<usize> = self.symbols.iter().map(|s| s.line as usize).collect();
        let bounds = self.minimap.bounds.clone();
        let paint = canvas(
            move |b, _, _| bounds.set(b),
            move |b, _, window, _| {
                let h = f32::from(b.size.height);
                let each = line_height(lines.len(), h);
                let mut bar = |y: f32, x: f32, w: f32, color| {
                    let at = point(b.origin.x + px(x), b.origin.y + px(y));
                    let high = px((each - 1.0).clamp(1.0, 2.0));
                    window.paint_quad(fill(Bounds::new(at, size(px(w), high)), color));
                };
                for (y, x, w) in bars(&lines, h) {
                    bar(y, x, w, text);
                }
                // Functions and classes stand out, to find the way by.
                for line in heads {
                    if let Some(&(from, to)) = lines.get(line) {
                        let x = (f32::from(from) * CHAR).min(WIDTH);
                        let w = (f32::from(to) * CHAR).min(WIDTH) - x;
                        bar(line as f32 * each, x, w, name);
                    }
                }
                if let Some((from, to)) = view {
                    let at = point(b.origin.x, b.origin.y + px(from as f32 * each));
                    let high = px(((to - from) as f32 * each).max(4.0));
                    window.paint_quad(fill(Bounds::new(at, size(b.size.width, high)), box_));
                }
            },
        )
        .size_full();
        Some(
            div()
                .id("files-minimap")
                .debug_selector(|| "files-minimap".into())
                .w(px(WIDTH))
                .h_full()
                .flex_none()
                .border_l_1()
                .border_color(theme.border)
                .cursor_pointer()
                .child(paint)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|v, ev: &gpui::MouseDownEvent, _, cx| {
                        v.minimap_to(ev.position.y, cx)
                    }),
                )
                .on_mouse_move(cx.listener(|v, ev: &gpui::MouseMoveEvent, _, cx| {
                    if ev.pressed_button == Some(MouseButton::Left) {
                        v.minimap_to(ev.position.y, cx)
                    }
                }))
                .into_any_element(),
        )
    }

    /// Scrolls so the line drawn at `y` is in the middle. The cursor does not move.
    fn minimap_to(&mut self, y: Pixels, cx: &mut Context<Self>) {
        let Some(editor) = &self.editor else {
            return;
        };
        let b = self.minimap.bounds.get();
        let n = self.minimap.lines.len();
        let line = line_at(f32::from(y - b.origin.y), n, f32::from(b.size.height));
        editor.update(cx, |e, cx| {
            let half = f64::from(f32::from(e.input_bounds().size.height)) / 2.0;
            let all = e.content_height_f64();
            let to = all * f64::from(line) / n.max(1) as f64 - half;
            e.set_scroll_y_f64(-to.clamp(0.0, (all - half * 2.0).max(0.0)), cx);
        });
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_line_is_a_bar_from_its_indent_to_its_end() {
        let lines = measure("fn a() {\n    b();\n\n\tc\n}");
        assert_eq!(lines, [(0, 8), (4, 8), (0, 0), (4, 5), (0, 1)]);
        let drawn = bars(&lines, 300.0);
        assert_eq!(drawn.len(), 4, "an empty line draws nothing");
        assert_eq!(drawn[1], (LINE, 4.0 * CHAR, 8.0 * CHAR - 4.0 * CHAR));
    }

    #[test]
    fn a_long_file_fits_the_strip_and_a_click_finds_its_line() {
        let lines = vec![(0, 500); 10_000];
        let drawn = bars(&lines, 300.0);
        assert!(drawn.len() <= 150, "{}", drawn.len());
        assert!(drawn.iter().all(|(y, x, w)| *y < 300.0 && x + w <= WIDTH));
        assert_eq!(line_at(150.0, 10_000, 300.0).round(), 5_000.0);
        // A short one is not stretched.
        assert_eq!(line_at(30.0, 20, 300.0), 10.0);
        assert_eq!(line_at(299.0, 20, 300.0), 20.0);
    }
}
