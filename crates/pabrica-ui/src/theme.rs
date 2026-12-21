//! Maps a pabrica theme onto gpui-component's theme and holds the extra pabrica colours.
//! Owned by stream S10. This is the only file in pabrica-ui that may hold colour literals.

use std::rc::Rc;

use gpui::{App, Global, Hsla, Styled, rgba};
use gpui_component::{ActiveTheme, Theme as KitTheme, ThemeConfig};
use pabrica_core::{
    Appearance, BaseColors, Color, FontSpec, PrColors, RemoteState, RowKind, StatusColors,
    TaskStatus, TerminalColors, Theme,
};
use serde_json::{Map, Value, json};

/// The pabrica colours gpui-component has no slot for.
#[derive(Clone, Debug, PartialEq)]
pub struct PabricaColors {
    pub status: StatusColors,
    pub pr: PrColors,
    pub terminal: TerminalColors,
}

impl Global for PabricaColors {}

impl From<&Theme> for PabricaColors {
    fn from(t: &Theme) -> Self {
        Self {
            status: t.status.clone(),
            pr: t.pr.clone(),
            terminal: t.terminal.clone(),
        }
    }
}

/// Repaints every window with `theme`.
pub fn apply_theme(theme: &Theme, cx: &mut App) {
    let fonts = cx.text_system().all_font_names();
    let config = kit_config(theme, |f| fonts.iter().any(|n| n == f));
    match serde_json::from_value::<ThemeConfig>(config) {
        Ok(config) => {
            let config = Rc::new(config);
            KitTheme::update(cx, |t| {
                t.apply_config(&config);
                // Our theme files carry no syntax colours: use the kit's for the same mode.
                if config.highlight.is_none() {
                    t.highlight_theme = if config.mode.is_dark() {
                        gpui_component::highlighter::HighlightTheme::default_dark()
                    } else {
                        gpui_component::highlighter::HighlightTheme::default_light()
                    };
                }
                // Scrollbars stay hidden until you scroll or point at them.
                t.scrollbar_mode = gpui_component::scroll::ScrollbarMode::Hover;
            });
            // `appearance.font_size` wins over the theme file's `font.size`.
            crate::zoom::apply(cx);
        }
        Err(e) => {
            crate::telemetry::error(cx, "theme.error", &format!("{}: {e}", theme.name));
            eprintln!("pabrica: theme {} could not be mapped: {e}", theme.name)
        }
    }
    cx.set_global(PabricaColors::from(theme));
}

/// Which theme colour paints a task status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusSlot {
    /// One of the pabrica theme's `status` colours.
    Status(TaskStatus),
    /// The UI kit's success green: Answered has no colour of its own in theme files.
    Success,
}

/// How much of the cursor colour shows in a pane without the keys: enough to see where you were.
pub const CURSOR_DIM: f32 = 0.45;

/// The keyboard cursor's fill and edge: the theme's selection colour and its accent, dimmed in a
/// pane that does not have the keys. Every list, card and reading line uses these.
pub fn cursor_colors(focused: bool, cx: &App) -> (Hsla, Hsla) {
    let t = cx.theme();
    let a = if focused { 1.0 } else { CURSOR_DIM };
    (t.list_active.opacity(a), t.primary.opacity(a))
}

/// The row the keyboard is on, with an accent outline. Other rows get a clear outline of the same
/// width, so moving the cursor never shifts the text.
pub fn keyboard_cursor<E: Styled>(el: E, selected: bool, focused: bool, cx: &App) -> E {
    let el = el.border_1();
    if selected {
        let (fill, edge) = cursor_colors(focused, cx);
        el.bg(fill).border_color(edge)
    } else {
        el.border_color(gpui::transparent_black())
    }
}

/// An accent frame drawn over a `relative` pane while it has the keys; it takes no layout space.
pub fn focus_ring(focused: bool, cx: &App) -> gpui::Div {
    let ring = gpui::div().absolute().inset_0();
    if focused {
        ring.border_2()
            .border_color(cx.theme().primary.opacity(0.7))
    } else {
        ring
    }
}

pub fn status_slot(status: TaskStatus) -> StatusSlot {
    match status {
        TaskStatus::Answered => StatusSlot::Success,
        s => StatusSlot::Status(s),
    }
}

/// The colour of a task status. Blocked is the red for "needs you"; Answered is green.
pub fn status_color(status: TaskStatus, cx: &App) -> Hsla {
    let StatusSlot::Status(status) = status_slot(status) else {
        return cx.theme().success;
    };
    if let Some(p) = cx.try_global::<PabricaColors>() {
        let c = match status {
            TaskStatus::Waiting => &p.status.waiting,
            TaskStatus::InProgress => &p.status.in_progress,
            TaskStatus::Blocked => &p.status.blocked,
            TaskStatus::Closed | TaskStatus::Answered => &p.status.closed,
        };
        if let Some(h) = hsla(c) {
            return h;
        }
    }
    let t = cx.theme();
    match status {
        TaskStatus::Waiting => t.muted_foreground,
        TaskStatus::InProgress => t.info,
        TaskStatus::Blocked => t.danger,
        TaskStatus::Closed | TaskStatus::Answered => t.success,
    }
}

/// Which base colour marks a row kind on the board. Red and green stay for blocked and answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KindSlot {
    Blue,
    Yellow,
    Magenta,
    Cyan,
    /// Plain text colour: the theme has no fifth hue that is not red or green.
    Foreground,
    /// Muted text colour: a Prompt row, which is Claude's plan rather than my own kind of work.
    Muted,
    /// The bright red: an incident row. Brighter than the Blocked red, and a row edge, not a card.
    BrightRed,
}

impl KindSlot {
    /// The terminal palette entry the kit's base colour comes from (see `kit_config`).
    #[cfg(test)]
    fn ansi(self) -> Option<usize> {
        match self {
            KindSlot::Yellow => Some(3),
            KindSlot::Blue => Some(4),
            KindSlot::Magenta => Some(5),
            KindSlot::Cyan => Some(6),
            KindSlot::BrightRed => Some(9),
            KindSlot::Foreground | KindSlot::Muted => None,
        }
    }
}

pub fn kind_slot(kind: RowKind) -> KindSlot {
    match kind {
        RowKind::Feature => KindSlot::Blue,
        RowKind::Bug => KindSlot::Yellow,
        RowKind::PrReview => KindSlot::Magenta,
        RowKind::WorkItem => KindSlot::Cyan,
        RowKind::Personal => KindSlot::Foreground,
        RowKind::Prompt => KindSlot::Muted,
        RowKind::Incident => KindSlot::BrightRed,
    }
}

/// The colour of a row kind: its chip and the row header's left edge.
pub fn kind_color(kind: RowKind, cx: &App) -> Hsla {
    let t = cx.theme();
    match kind_slot(kind) {
        KindSlot::Blue => t.blue,
        KindSlot::Yellow => t.yellow,
        KindSlot::Magenta => t.magenta,
        KindSlot::Cyan => t.cyan,
        KindSlot::Foreground => t.foreground,
        KindSlot::Muted => t.muted_foreground,
        KindSlot::BrightRed => t.red_light,
    }
}

/// The colour of a PR or work item state dot.
pub fn remote_state_color(state: RemoteState, cx: &App) -> Hsla {
    let fallback = cx.theme().muted_foreground;
    let Some(p) = cx.try_global::<PabricaColors>() else {
        return fallback;
    };
    let c = match state {
        RemoteState::Draft | RemoteState::Closed => &p.pr.draft,
        RemoteState::Open => &p.pr.open,
        RemoteState::Approved | RemoteState::Queued => &p.pr.approved,
        RemoteState::ChangesRequested => &p.pr.changes_requested,
        RemoteState::Merged => &p.pr.merged,
    };
    hsla(c).unwrap_or(fallback)
}

/// A theme colour as GPUI's colour type.
pub fn hsla(c: &Color) -> Option<Hsla> {
    c.rgba().map(|v| rgba(v).into())
}

/// The built-in themes, used until the engine answers `theme.get` or when it cannot.
pub fn builtin(appearance: Appearance) -> Theme {
    let c = |s: &str| Color::from(s);
    let ansi = |list: [&str; 16]| list.iter().map(|s| c(s)).collect();
    match appearance {
        Appearance::Dark => Theme {
            name: "pabrica-dark".into(),
            appearance,
            extends: None,
            font: default_font(),
            colors: BaseColors {
                background: c("#0f1419"),
                surface: c("#161c24"),
                border: c("#263040"),
                text: c("#d6dde6"),
                text_muted: c("#8a96a6"),
                accent: c("#4aa8ff"),
                selection: c("#1d3a5c"),
            },
            status: StatusColors {
                waiting: c("#8a96a6"),
                in_progress: c("#4aa8ff"),
                blocked: c("#ff5c5c"),
                closed: c("#5fbf7a"),
            },
            pr: PrColors {
                draft: c("#8a96a6"),
                open: c("#5fbf7a"),
                approved: c("#4aa8ff"),
                changes_requested: c("#ffb454"),
                merged: c("#b48cff"),
                checks_failed: c("#ff5c5c"),
            },
            terminal: TerminalColors {
                foreground: c("#d6dde6"),
                background: c("#0f1419"),
                ansi: ansi([
                    "#1c2330", "#ff5c5c", "#5fbf7a", "#ffb454", "#4aa8ff", "#b48cff", "#56c8d8",
                    "#d6dde6", "#56627a", "#ff8080", "#8fdca4", "#ffd08a", "#86c5ff", "#cfb3ff",
                    "#8ee3ee", "#ffffff",
                ]),
            },
        },
        Appearance::Light => Theme {
            name: "pabrica-light".into(),
            appearance,
            extends: None,
            font: default_font(),
            colors: BaseColors {
                background: c("#f7f8fa"),
                surface: c("#ffffff"),
                border: c("#d6dbe3"),
                text: c("#1b2330"),
                text_muted: c("#5b6676"),
                accent: c("#1f6fd1"),
                selection: c("#d7e6fa"),
            },
            status: StatusColors {
                waiting: c("#6b7684"),
                in_progress: c("#1f6fd1"),
                blocked: c("#d62f2f"),
                closed: c("#2e8b4a"),
            },
            pr: PrColors {
                draft: c("#6b7684"),
                open: c("#2e8b4a"),
                approved: c("#1f6fd1"),
                changes_requested: c("#b86e00"),
                merged: c("#7c4dcc"),
                checks_failed: c("#d62f2f"),
            },
            terminal: TerminalColors {
                foreground: c("#1b2330"),
                background: c("#f7f8fa"),
                ansi: ansi([
                    "#1b2330", "#d62f2f", "#2e8b4a", "#b86e00", "#1f6fd1", "#7c4dcc", "#13808f",
                    "#d6dbe3", "#5b6676", "#e05555", "#3fa862", "#d08a1a", "#4a8fe0", "#9673dd",
                    "#2aa0b0", "#ffffff",
                ]),
            },
        },
    }
}

fn default_font() -> FontSpec {
    FontSpec {
        ui: String::new(),
        mono: String::new(),
        size: 14.0,
    }
}

type Rgb = [f32; 4];

fn parts(c: &Color) -> Option<Rgb> {
    let v = c.rgba()?;
    Some([24, 16, 8, 0].map(|s| ((v >> s) & 0xff) as f32 / 255.0))
}

fn hex(c: Rgb) -> String {
    let [r, g, b, a] = c.map(|x| (x.clamp(0.0, 1.0) * 255.0).round() as u8);
    format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    [0, 1, 2, 3].map(|i| a[i] + (b[i] - a[i]) * t)
}

/// WCAG relative luminance.
fn luminance(c: Rgb) -> f32 {
    let lin = |x: f32| {
        if x <= 0.039_28 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2])
}

/// WCAG contrast ratio between two colours.
pub(crate) fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// gpui-component's theme file (as JSON) for a pabrica theme. Shades it needs and pabrica does
/// not define (hover, active, foregrounds on coloured fills) are derived from the base colours.
pub(crate) fn kit_config(theme: &Theme, font_installed: impl Fn(&str) -> bool) -> Value {
    let base = builtin(theme.appearance);
    // A malformed colour falls back to the built-in theme's colour of the same role.
    let get =
        |c: &Color, fallback: &Color| parts(c).or_else(|| parts(fallback)).unwrap_or_default();
    let b = &theme.colors;
    let d = &base.colors;
    let bg = get(&b.background, &d.background);
    let surface = get(&b.surface, &d.surface);
    let border = get(&b.border, &d.border);
    let text = get(&b.text, &d.text);
    let muted = get(&b.text_muted, &d.text_muted);
    let accent = get(&b.accent, &d.accent);
    let selection = get(&b.selection, &d.selection);
    let danger = get(&theme.status.blocked, &base.status.blocked);
    let success = get(&theme.status.closed, &base.status.closed);
    let info = get(&theme.status.in_progress, &base.status.in_progress);
    let warning = get(&theme.pr.changes_requested, &base.pr.changes_requested);

    // Text on a coloured fill: whichever of background or text reads better.
    let on = |fill: Rgb| {
        if contrast(fill, bg) >= contrast(fill, text) {
            bg
        } else {
            text
        }
    };
    let hover = |c: Rgb| mix(c, text, 0.08);
    let active = |c: Rgb| mix(c, text, 0.16);
    let fill_hover = |c: Rgb| mix(c, bg, 0.15);
    let fill_active = |c: Rgb| mix(c, bg, 0.3);
    let row_hover = mix(bg, text, 0.05);

    let mut colors = Map::new();
    let mut set = |keys: &[&str], c: Rgb| {
        for k in keys {
            colors.insert((*k).into(), Value::String(hex(c)));
        }
    };
    set(
        &[
            "background",
            "list.background",
            "list.even.background",
            "table.background",
        ],
        bg,
    );
    set(&["table.even.background", "tab.active.background"], bg);
    set(
        &[
            "foreground",
            "accent.foreground",
            "popover.foreground",
            "secondary.foreground",
        ],
        text,
    );
    set(
        &[
            "sidebar.foreground",
            "sidebar.accent.foreground",
            "button.foreground",
        ],
        text,
    );
    set(
        &[
            "tab.active.foreground",
            "table.head.foreground",
            "table.foot.foreground",
        ],
        text,
    );
    set(&["caret", "group_box.foreground"], text);
    set(
        &[
            "border",
            "input.border",
            "sidebar.border",
            "title_bar.border",
        ],
        border,
    );
    set(
        &[
            "status_bar.border",
            "window.border",
            "table.row.border",
            "switch.background",
        ],
        border,
    );
    set(
        &[
            "muted.background",
            "secondary.background",
            "popover.background",
        ],
        surface,
    );
    set(
        &[
            "sidebar.background",
            "title_bar.background",
            "status_bar.background",
        ],
        surface,
    );
    set(
        &[
            "list.head.background",
            "table.head.background",
            "table.foot.background",
        ],
        surface,
    );
    set(
        &[
            "tab_bar.background",
            "tab.background",
            "skeleton.background",
        ],
        surface,
    );
    set(
        &[
            "button.background",
            "accordion.background",
            "group_box.background",
        ],
        surface,
    );
    set(&["description_list.label.background"], surface);
    set(
        &[
            "muted.foreground",
            "tab.foreground",
            "description_list.label.foreground",
        ],
        muted,
    );
    set(
        &["secondary.hover.background", "button.hover.background"],
        hover(surface),
    );
    set(
        &["secondary.active.background", "button.active.background"],
        active(surface),
    );
    set(&["tab_bar.segmented.background"], active(surface));
    set(
        &[
            "accent.background",
            "sidebar.accent.background",
            "selection.background",
        ],
        selection,
    );
    set(
        &["list.active.background", "table.active.background"],
        selection,
    );
    set(
        &["list.hover.background", "table.hover.background"],
        row_hover,
    );
    set(
        &[
            "primary.background",
            "ring",
            "link",
            "sidebar.primary.background",
        ],
        accent,
    );
    set(
        &[
            "list.active.border",
            "table.active.border",
            "drag.border",
            "progress.bar.background",
        ],
        accent,
    );
    set(
        &["slider.background", "slider.thumb.background", "chart.1"],
        accent,
    );
    set(&["list.highlight.foreground"], accent);
    set(
        &["primary.hover.background", "link.hover"],
        fill_hover(accent),
    );
    set(
        &["primary.active.background", "link.active"],
        fill_active(accent),
    );
    set(
        &["primary.foreground", "sidebar.primary.foreground"],
        on(accent),
    );
    set(&["switch.thumb.background"], bg);
    set(&["scrollbar.thumb.background"], mix(bg, text, 0.25));
    set(&["scrollbar.thumb.hover.background"], mix(bg, text, 0.4));
    let roles = [
        ("danger", danger),
        ("success", success),
        ("info", info),
        ("warning", warning),
    ];
    for (name, c) in roles {
        set(&[&format!("{name}.background")], c);
        set(&[&format!("{name}.hover.background")], fill_hover(c));
        set(&[&format!("{name}.active.background")], fill_active(c));
        set(&[&format!("{name}.foreground")], on(c));
    }
    set(&["chart.bearish"], danger);
    set(&["chart.bullish", "chart.2"], success);
    set(&["chart.3"], warning);
    set(&["chart.grid"], border);
    set(&["drop_target.background"], mix(bg, accent, 0.2));
    let ansi = &theme.terminal.ansi;
    let names = ["red", "green", "yellow", "blue", "magenta", "cyan"];
    for (i, name) in names.iter().enumerate() {
        if let Some(c) = ansi.get(i + 1).and_then(parts) {
            set(&[&format!("base.{name}")], c);
        }
        if let Some(c) = ansi.get(i + 9).and_then(parts) {
            set(&[&format!("base.{name}.light")], c);
        }
    }

    let mut config = json!({
        "name": theme.name,
        "mode": match theme.appearance {
            Appearance::Dark => "dark",
            Appearance::Light => "light",
        },
        "colors": colors,
    });
    let font = &theme.font;
    if font.size > 0.0 {
        config["font.size"] = json!(font.size);
    }
    if !font.ui.is_empty() && font_installed(&font.ui) {
        config["font.family"] = json!(font.ui);
    }
    if !font.mono.is_empty() && font_installed(&font.mono) {
        config["mono_font.family"] = json!(font.mono);
    }
    config
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(theme: &Theme) -> ThemeConfig {
        serde_json::from_value(kit_config(theme, |_| true)).expect("kit config parses")
    }

    #[test]
    fn answered_is_the_success_green_and_blocked_keeps_its_red() {
        assert_eq!(status_slot(TaskStatus::Answered), StatusSlot::Success);
        assert_eq!(
            status_slot(TaskStatus::Blocked),
            StatusSlot::Status(TaskStatus::Blocked)
        );
        assert_eq!(
            status_slot(TaskStatus::InProgress),
            StatusSlot::Status(TaskStatus::InProgress)
        );
    }

    #[test]
    fn every_row_kind_has_its_own_readable_colour_apart_from_red_and_green() {
        let slots: std::collections::HashSet<KindSlot> =
            RowKind::ALL.into_iter().map(kind_slot).collect();
        assert_eq!(slots.len(), RowKind::ALL.len(), "one colour per kind");
        for appearance in [Appearance::Dark, Appearance::Light] {
            let t = builtin(appearance);
            let bg = parts(&t.colors.background).unwrap();
            for kind in RowKind::ALL {
                let c = match (kind_slot(kind), kind_slot(kind).ansi()) {
                    (_, Some(i)) => &t.terminal.ansi[i],
                    (KindSlot::Muted, None) => &t.colors.text_muted,
                    (_, None) => &t.colors.text,
                };
                let ratio = contrast(parts(c).unwrap(), bg);
                assert!(ratio >= 3.0, "{} {kind:?} is {ratio}", t.name);
                for status in [&t.status.blocked, &t.status.closed] {
                    assert_ne!(c, status, "{kind:?} looks like a status");
                }
            }
        }
    }

    #[test]
    fn builtins_map_onto_kit_theme() {
        for appearance in [Appearance::Dark, Appearance::Light] {
            let theme = builtin(appearance);
            let config = parsed(&theme);
            assert_eq!(config.name.as_ref(), theme.name);
            assert_eq!(config.mode.is_dark(), appearance == Appearance::Dark);
            let c = &config.colors;
            assert_eq!(
                c.background.as_deref(),
                Some(&*format!("{}ff", theme.colors.background.0))
            );
            assert_eq!(
                c.danger.as_deref(),
                Some(&*format!("{}ff", theme.status.blocked.0))
            );
            assert!(c.primary_hover.is_some() && c.primary_foreground.is_some());
            assert!(c.sidebar.is_some() && c.list_hover.is_some());
        }
    }

    #[test]
    fn builtins_meet_text_contrast() {
        for appearance in [Appearance::Dark, Appearance::Light] {
            let t = builtin(appearance);
            let bg = parts(&t.colors.background).unwrap();
            for c in [&t.colors.text, &t.colors.text_muted] {
                let ratio = contrast(parts(c).unwrap(), bg);
                assert!(ratio >= 4.5, "{} {} is {ratio}", t.name, c.0);
            }
            assert_eq!(t.terminal.ansi.len(), 16);
        }
    }

    #[test]
    fn malformed_colour_falls_back_to_builtin() {
        let mut t = builtin(Appearance::Dark);
        t.colors.background = Color::from("not a colour");
        let config = parsed(&t);
        assert_eq!(config.colors.background.as_deref(), Some("#0f1419ff"));
    }

    #[test]
    fn fonts_only_when_installed() {
        let mut t = builtin(Appearance::Light);
        t.font.ui = "Inter".into();
        t.font.mono = "Nope Mono".into();
        let v = kit_config(&t, |f| f == "Inter");
        assert_eq!(v["font.family"], "Inter");
        assert!(v.get("mono_font.family").is_none());
    }

    #[test]
    fn foreground_on_fill_is_readable() {
        let t = builtin(Appearance::Dark);
        let config = parsed(&t);
        let fill = parts(&Color::from(config.colors.primary.as_deref().unwrap())).unwrap();
        let fg = parts(&Color::from(
            config.colors.primary_foreground.as_deref().unwrap(),
        ))
        .unwrap();
        assert!(contrast(fill, fg) >= 4.5);
    }
}
