//! Vim style's Space leader: a which-key menu in the bottom-right corner. The next key runs a
//! command or opens a group; Esc or any other key closes it.

use gpui::Keystroke;

use crate::keymap::SHORTCUTS;

/// What a leader key does.
#[derive(PartialEq)]
pub enum Do {
    /// Runs the action with this name, e.g. `pabrica::ShowBoard`.
    Run(&'static str),
    /// Opens a nested menu.
    Group(&'static [Entry]),
}

#[derive(PartialEq)]
pub struct Entry {
    pub key: &'static str,
    /// Shown in the menu; `None` takes the help text from `SHORTCUTS`.
    label: Option<&'static str>,
    pub does: Do,
}

impl Entry {
    /// A group's name, a set label, or the shortcut table's help for the action.
    pub fn label(&self) -> &'static str {
        match (&self.does, self.label) {
            (_, Some(l)) => l,
            (Do::Run(name), None) => SHORTCUTS
                .iter()
                .find(|s| (s.action)().name() == *name)
                .map_or(name, |s| s.help),
            (Do::Group(_), None) => "",
        }
    }

    pub fn is_group(&self) -> bool {
        matches!(self.does, Do::Group(_))
    }
}

const fn run(key: &'static str, action: &'static str) -> Entry {
    Entry {
        key,
        label: None,
        does: Do::Run(action),
    }
}

const fn named(key: &'static str, label: &'static str, action: &'static str) -> Entry {
    Entry {
        key,
        label: Some(label),
        does: Do::Run(action),
    }
}

const fn group(key: &'static str, label: &'static str, entries: &'static [Entry]) -> Entry {
    Entry {
        key,
        label: Some(label),
        does: Do::Group(entries),
    }
}

/// The menu Space opens.
pub static ROOT: &[Entry] = &[
    run("/", "pabrica::OpenPalette"),
    run("a", "pabrica::AskClaude"),
    run("c", "pabrica::NewChat"),
    run("b", "pabrica::ShowBoard"),
    run("t", "pabrica::ShowTodo"),
    run("h", "pabrica::ShowHistory"),
    run("s", "pabrica::ShowSettings"),
    run("n", "pabrica::OpenFeed"),
    run("q", "pabrica::ToggleQueue"),
    run("e", "pabrica::ToggleSidebar"),
    run("p", "pabrica::TogglePinDetail"),
    run("?", "pabrica::ToggleKeyHints"),
    group("r", "Recent", RECENT),
    group("w", "Board", BOARD),
    group("z", "Zoom", ZOOM),
];

static RECENT: &[Entry] = &[
    run("1", "pabrica::OpenRecent1"),
    run("2", "pabrica::OpenRecent2"),
    run("3", "pabrica::OpenRecent3"),
    run("4", "pabrica::OpenRecent4"),
    run("5", "pabrica::OpenRecent5"),
    run("6", "pabrica::OpenRecent6"),
    run("7", "pabrica::OpenRecent7"),
    run("8", "pabrica::OpenRecent8"),
    run("9", "pabrica::OpenRecent9"),
];

/// Board actions go to the focused board, so they work while the board grid has focus.
static BOARD: &[Entry] = &[
    // Shift+H is pane left in vim style, so hold lives here.
    named("h", "Hold or release the row", "board::ToggleHold"),
    named("n", "New row", "board::NewRow"),
    named("s", "Split the row", "board::SplitRow"),
    named("x", "Show or hide closed tasks", "board::ToggleClosed"),
    named("g", "Show or hide the graveyard", "board::ToggleGraveyard"),
];

static ZOOM: &[Entry] = &[
    run("=", "pabrica::ZoomIn"),
    run("-", "pabrica::ZoomOut"),
    run("0", "pabrica::ZoomReset"),
];

/// What a key in an open menu does.
#[derive(Debug, PartialEq)]
pub enum Step {
    Run(&'static str),
    Open(&'static str, &'static [Entry]),
    Close,
}

impl std::fmt::Debug for Entry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.key)
    }
}

/// The step `key` takes in `menu`; a key not listed closes it.
pub fn step(menu: &'static [Entry], key: &str) -> Step {
    match menu.iter().find(|e| e.key == key) {
        Some(
            e @ Entry {
                does: Do::Group(g), ..
            },
        ) => Step::Open(e.label(), g),
        Some(Entry {
            does: Do::Run(name),
            ..
        }) => Step::Run(name),
        None => Step::Close,
    }
}

/// The key as the menu lists it: the typed character, so Shift+/ is `?`. `None` for a lone
/// modifier, which leaves the menu open.
pub fn typed(ks: &Keystroke) -> Option<String> {
    if matches!(
        ks.key.as_str(),
        "shift" | "control" | "alt" | "platform" | "function"
    ) {
        return None;
    }
    let m = &ks.modifiers;
    if m.control || m.alt || m.platform || ks.key == "escape" {
        return Some(String::new());
    }
    Some(ks.key_char.clone().unwrap_or_else(|| ks.key.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(menu: &'static [Entry]) -> Vec<&'static str> {
        menu.iter()
            .flat_map(|e| match e.does {
                Do::Run(n) => vec![n],
                Do::Group(g) => names(g),
            })
            .collect()
    }

    #[test]
    fn keys_are_unique_in_each_menu() {
        fn check(menu: &'static [Entry]) {
            let mut seen = std::collections::HashSet::new();
            for e in menu {
                assert!(seen.insert(e.key), "{} twice", e.key);
                if let Do::Group(g) = e.does {
                    check(g);
                }
            }
        }
        check(ROOT);
    }

    #[test]
    fn every_app_command_comes_from_the_shortcut_table() {
        for n in names(ROOT)
            .into_iter()
            .filter(|n| n.starts_with("pabrica::"))
        {
            assert!(
                SHORTCUTS.iter().any(|s| (s.action)().name() == n),
                "{n} has no shortcut"
            );
        }
        assert_eq!(ROOT[1].label(), "Ask Claude");
    }

    #[test]
    fn a_key_runs_opens_or_closes() {
        assert_eq!(step(ROOT, "b"), Step::Run("pabrica::ShowBoard"));
        let Step::Open(title, zoom) = step(ROOT, "z") else {
            panic!("z is a group");
        };
        assert_eq!(title, "Zoom");
        assert_eq!(step(zoom, "0"), Step::Run("pabrica::ZoomReset"));
        assert_eq!(step(ROOT, "%"), Step::Close);
        assert_eq!(step(ROOT, ""), Step::Close);
    }

    #[test]
    fn moved_keys_point_at_their_leader_entry() {
        for m in crate::keymap::VIM_MOVED {
            let mut menu = ROOT;
            let mut last = Step::Close;
            for k in m.leader.split(' ').skip(1) {
                last = step(menu, k);
                if let Step::Open(_, g) = last {
                    menu = g;
                }
            }
            assert_eq!(last, Step::Run(m.action), "{}", m.leader);
        }
    }

    #[test]
    fn typed_keys_use_the_character() {
        let ks = |s: &'static str| Keystroke::parse(s).unwrap();
        assert_eq!(typed(&ks("b")).as_deref(), Some("b"));
        assert_eq!(typed(&ks("shift")), None);
        assert_eq!(typed(&ks("escape")).as_deref(), Some(""));
        assert_eq!(typed(&ks("ctrl-b")).as_deref(), Some(""));
        let question = Keystroke {
            key_char: Some("?".into()),
            ..ks("shift-/")
        };
        assert_eq!(typed(&question).as_deref(), Some("?"));
    }
}
