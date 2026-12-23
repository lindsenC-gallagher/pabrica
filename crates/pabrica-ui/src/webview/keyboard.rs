//! Proof that a key was pressed in a page, as any page can post the message its key sends.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How long a press waits for the page's message about it.
const KEPT: Duration = Duration::from_secs(10);

/// A key code with the modifiers held with it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Chord {
    pub key: u16,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl Chord {
    /// From a key as the page script spells it, such as `ctrl-alt-r`.
    pub fn parse(text: &str) -> Option<Self> {
        let mut key = text;
        let mut has = |prefix| match key.strip_prefix(prefix) {
            Some(rest) => {
                key = rest;
                true
            }
            None => false,
        };
        let (ctrl, alt, shift) = (has("ctrl-"), has("alt-"), has("shift-"));
        let key = super::pane::key_code(key)?;
        Some(Self {
            key,
            ctrl,
            alt,
            shift,
        })
    }

    /// Whether the key codes `held` down are this chord. `Ctrl+X` is not `x`.
    pub fn held(self, held: &[u16]) -> bool {
        let down = |code| held.contains(&code);
        down(self.key)
            && self.ctrl == down(0x11)
            && self.alt == down(0x12)
            && (!self.shift || down(0x10))
    }
}

/// What one web view told the app about its keys.
pub struct Keyboard {
    /// Pressed in the page with Ctrl or Alt, and no message for it yet.
    presses: RefCell<Vec<(Chord, Instant)>>,
    /// Whether the page has the keys. A new web view takes them.
    focused: Cell<bool>,
}

pub type Shared = Rc<Keyboard>;

impl Default for Keyboard {
    fn default() -> Self {
        Self {
            presses: RefCell::default(),
            focused: Cell::new(true),
        }
    }
}

impl Keyboard {
    // Only Windows tells the app about keys in a page.
    #[cfg(windows)]
    pub fn press(&self, chord: Chord) {
        let mut all = self.presses.borrow_mut();
        all.retain(|(_, at)| at.elapsed() < KEPT);
        all.push((chord, Instant::now()));
    }

    /// Whether `chord` was pressed. Each press counts once, however late the app gets to it.
    pub fn used(&self, chord: Chord) -> bool {
        let mut all = self.presses.borrow_mut();
        all.retain(|(_, at)| at.elapsed() < KEPT);
        let found = all.iter().position(|(c, _)| *c == chord);
        found.map(|i| all.remove(i)).is_some()
    }

    #[cfg(windows)]
    pub fn focus(&self, on: bool) {
        self.focused.set(on);
    }

    /// The keys `read` finds, if the page has the keys: others were not typed in it.
    pub fn held(&self, read: impl FnOnce() -> Vec<u16>) -> Vec<u16> {
        if self.focused.get() {
            read()
        } else {
            Vec::new()
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn a_press_counts_once_and_only_for_the_whole_chord() {
        let chord = |t| Chord::parse(t).unwrap();
        let kb = Keyboard::default();
        for other in ["alt-j", "ctrl-shift-j", "ctrl-alt-j", "ctrl-x", "ctrl-y"] {
            kb.press(chord(other));
        }
        for asked in ["ctrl-j", "x", "y"] {
            assert!(!kb.used(chord(asked)), "{asked}");
        }
        kb.press(chord("ctrl-j"));
        assert!(kb.used(chord("ctrl-j")));
        assert!(!kb.used(chord("ctrl-j")));
        assert!(chord("x").held(&[0x58]) && chord("ctrl-x").held(&[0x58, 0x11]));
        assert!(!chord("x").held(&[0x58, 0x11]) && !chord("ctrl-x").held(&[0x58]));
        assert!(!chord("ctrl-x").held(&[0x58, 0x11, 0x12]));
    }

    #[test]
    fn a_key_typed_outside_the_page_does_not_count_for_it() {
        let kb = Keyboard::default();
        assert_eq!(kb.held(|| vec![0x58]), [0x58], "a new page has the keys");
        kb.focus(false);
        assert!(kb.held(|| vec![0x58]).is_empty());
        kb.focus(true);
        assert_eq!(kb.held(|| vec![0x58]), [0x58]);
    }
}
