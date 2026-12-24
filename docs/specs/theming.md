# Theming

## What it does

pabrica's look comes from theme files. Each theme is one YAML file in `~/.config/pabrica/themes/`. You pick one in Settings, and a Claude session can write a new one through the API or by saving a file. Changes show immediately.

## Behaviour the user sees

- **Two built-in themes**, `pabrica-dark` and `pabrica-light`, are embedded in the executable and always available.
- **Any `*.yaml` in the themes folder** appears in the theme picker by its `name`.
- **Switch themes** in Settings, from the palette ("Theme: ..."), or with `pabrica api theme.set`.
- **Live reload**: saving a theme file repaints the open window. A new file appears in the picker without a restart.
- **A bad theme does no harm.** Missing colours fall back to the base theme. A file that does not parse is listed with its error and cannot be selected.
- **Follow the system**: set `app.theme` to `{ light: pabrica-light, dark: pabrica-dark }` and the app follows the OS appearance.
- **Text size is yours, not the theme's** (U7): `appearance.font_size` in config (default 16, 12 to 24) sets the UI text size for every theme. A theme file's `font.size` is no longer used for UI text. Code text is 13/16 of it.

## Theme file

```yaml
name: Harbour Night
appearance: dark          # dark | light
extends: pabrica-dark     # optional; any missing key comes from here
font:
  ui: "Inter"
  mono: "JetBrains Mono"
  size: 14
colors:
  background: "#0f1419"
  surface: "#161c24"
  border: "#263040"
  text: "#d6dde6"
  text_muted: "#8a96a6"
  accent: "#4aa8ff"
  selection: "#1d3a5c"
status:
  waiting: "#8a96a6"
  in_progress: "#4aa8ff"
  blocked: "#ff5c5c"      # the red for "needs you"
  closed: "#5fbf7a"
pr:
  draft: "#8a96a6"
  open: "#5fbf7a"
  approved: "#4aa8ff"
  changes_requested: "#ffb454"
  merged: "#b48cff"
  checks_failed: "#ff5c5c"
terminal:
  foreground: "#d6dde6"
  background: "#0f1419"
  ansi: ["#1c2330", "#ff5c5c", "#5fbf7a", "#ffb454", "#4aa8ff", "#b48cff", "#56c8d8", "#d6dde6",
         "#56627a", "#ff8080", "#8fdca4", "#ffd08a", "#86c5ff", "#cfb3ff", "#8ee3ee", "#ffffff"]
```

Colours are `#rrggbb` or `#rrggbbaa`. `docs/api.md` documents every key so an LLM can write a full theme.

## Key types

In `pabrica-config` (file format, loading, watching):

```rust
#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct Theme {
    pub name: String, pub appearance: Appearance, pub extends: Option<String>,
    pub font: FontSpec, pub colors: BaseColors, pub status: StatusColors,
    pub pr: PrColors, pub terminal: TerminalColors,
}

pub struct ThemeInfo { pub name: String, pub appearance: Appearance, pub source: ThemeSource,
    pub error: Option<String> }
pub enum ThemeSource { BuiltIn, File(PathBuf) }

pub trait ThemeApi: Send + Sync {
    fn list(&self) -> Vec<ThemeInfo>;
    fn load(&self, name: &str) -> Result<Theme, ThemeError>;   // resolves `extends`
    fn save(&self, theme: &Theme) -> Result<PathBuf, ThemeError>; // writes <slug>.yaml
    fn watch(&self) -> flume::Receiver<ThemeChange>;
}
```

In `pabrica-ui/src/theme.rs` (applying it):

```rust
/// Maps a pabrica Theme onto gpui-component's theme and stores the extra
/// pabrica colours (status, pr, terminal) as a GPUI global.
pub fn apply_theme(theme: &Theme, cx: &mut App);

pub struct PabricaColors { pub status: StatusColors, pub pr: PrColors, pub terminal: TerminalColors }
impl Global for PabricaColors {}
```

Protocol commands: `ThemeList`, `ThemeGet { name }`, `ThemeSet { name }`, `ThemeSave(Theme)`. The engine sends `Event::ThemeChanged(Theme)` when the active theme changes or its file is saved.

## Rules

- **Views never hard-code a colour.** They read gpui-component's theme or `PabricaColors`.
- **`extends` resolves at load time**, at most four levels deep, and a cycle is an error.
- **The mapping to gpui-component** is one function. The implementer checks the kit's current theme API with context7 and derives hover, active and disabled shades from the base colours when the file does not set them.
- **Saving a built-in name** writes a file that shadows the built-in. Deleting the file restores it.
- **Fonts** that are not installed fall back to the platform default, with a warning in Settings.

## Acceptance criteria

1. Both built-in themes load with no file on disk.
2. A theme file with only `name`, `appearance` and one colour loads, with the rest from the base theme.
3. Saving a theme file repaints the open window within one second.
4. A file that does not parse is listed with an error and cannot be selected.
5. An `extends` cycle is reported as an error.
6. `theme.save` followed by `theme.set` from the CLI changes the running app.
7. Blocked cards use `status.blocked` in every theme, and both built-in themes meet a 4.5:1 contrast ratio for text on background.
8. A search of `pabrica-ui` finds no colour literal outside `theme.rs`.

## Status

- **Keyboard cursor (2026-12-21):** `theme::keyboard_cursor` marks the row the keyboard is on with the list's active colour and a primary outline (a clear outline on other rows, so nothing shifts). Used by Settings sections, History, Todo, the notifications feed and PagerDuty incidents.
- **One cursor look, dimmed out of focus (2026-12-21, K8):** `theme::cursor_colors(focused)` gives the fill (the theme.s selection colour, `list.active`) and edge (the accent, `primary`) at full strength in the pane with the keys and at `CURSOR_DIM` (0.45) elsewhere, so you see where you were. The board.s row headers and cards, the sidebar (pages, pins, recent, agent lines), feed, Todo, History, Settings (section list and repo heads), DevOps incidents, the Files tree and the reading-cursor band all use it; the palette, the `g x` picker and the pod table are kit lists that paint their own selected row. `theme::focus_ring(focused)` draws a 2 px accent frame over the pane with the keys (board, detail pane, sidebar, feed, Ask Claude, Todo, History, DevOps, Settings) as an absolute overlay, so nothing moves. Test: `the_cursor_shows_full_in_the_pane_with_the_keys_and_dimmed_in_the_one_left`.
**Done (S2, file side):** `ThemeStore::open(dir)` implements `ThemeApi`. Built-ins `pabrica-dark` and `pabrica-light` are embedded and also written to the themes folder on first run. `extends` resolves up to 4 levels, cycles and bad colours are errors, a partial file fills from its base (its `extends`, else the built-in of its `appearance`). `watch_dir()` sends `ThemeChange` within a second. Tests cover criteria 1, 2, 4, 5 and the 4.5:1 text contrast of both built-ins.

- **Fonts**: built-ins use `ui: .SystemUIFont` and `mono: default`. S10 should map `default` to gpui-component's own monospace default, because GPUI panics on a missing font family.

**Done (S10, apply side):** `apply_theme` maps a `Theme` onto gpui-component in one function (`kit_config`), deriving hover, active and on-fill text shades, and sets `PabricaColors` (status, PR, terminal) as a global. `status_color` and `remote_state_color` read it. A font family is set only when installed, so `.SystemUIFont` and `default` fall back to gpui-component defaults. The shell applies the built-in dark theme at start, then `theme.get`, and re-applies on `Event::ThemeChanged`. Palette "Theme: X" calls `theme.set`. Tests cover the mapping, bad colours and on-fill contrast.

**Left:** `theme.set` wiring (S8), criteria 3, 6 and 8.

**Done (U7, 2026-12-17):** `zoom::apply` runs after every `apply_theme`, so `appearance.font_size` wins over a theme's `font.size`. The kit's rem is that size, so every rem-based size scales.
- **Catppuccin Mocha (2026-12-18):** a third built-in, `pabrica-catppuccin-mocha` (`BUILTIN_MOCHA`), on the Catppuccin Mocha palette (MIT): base background, surface0 cards, mauve accent. It passes the contrast test. A themes folder made before it existed lists it from the embedded copy.
- **Scroll bars (2026-12-18):** `apply_theme` sets the UI kit's `scrollbar_mode` to `Always`. Every vertical list (chat, history, todo, detail pane, settings, sidebar, notifications, demo window) shows a scroll bar you can drag: `overflow_y_scrollbar()`, or `vertical_scrollbar(handle)` where the list tracks its own scroll handle.
- **App icon (2026-12-18):** the exe, window and taskbar icon is the sidebar's factory mark in mauve (`#cba6f7`) on a dark rounded square (`#1e1e2e`). Source `assets/pabrica.svg`, rendered to `assets/pabrica.ico` at 16 to 256 px. `build.rs` embeds it as icon resource 1 through `embed-resource`, which is the resource GPUI loads for the window on Windows.
