//! Push-to-talk on Space: a hold past a threshold talks, a tap stays a normal Space press. In vim
//! style a tap opens the leader menu, so the hold there is longer.

use std::time::{Duration, Instant};

/// How long Space must stay down before it counts as talking, in default style.
pub const HOLD: Duration = Duration::from_millis(300);
/// The same in vim style: a moment longer than a leader press.
pub const HOLD_VIM: Duration = Duration::from_millis(450);

/// A key the tracker cares about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Space,
    Escape,
    Other,
}

/// What the window should do with the key, or after a tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ptt {
    /// Not ours: the key does what it always does.
    Pass,
    /// Ours: drop the key (Space repeating while held, Esc ending a recording).
    Swallow,
    /// Space has been held long enough: open the microphone.
    Start,
    /// Space came up while talking: send what was said.
    Stop,
    /// Throw the recording away.
    Cancel,
}

#[derive(Debug)]
pub struct PushToTalk {
    hold: Duration,
    down_at: Option<Instant>,
    /// Another key went down while Space was held: a leader chord, not talking.
    chord: bool,
    talking: bool,
}

impl PushToTalk {
    pub fn new(vim: bool) -> Self {
        Self {
            hold: if vim { HOLD_VIM } else { HOLD },
            down_at: None,
            chord: false,
            talking: false,
        }
    }

    pub fn talking(&self) -> bool {
        self.talking
    }

    /// When to call [`tick`](Self::tick): the moment a held Space turns into talking.
    pub fn due(&self) -> Option<Instant> {
        match self.down_at {
            Some(at) if !self.chord && !self.talking => Some(at + self.hold),
            _ => None,
        }
    }

    /// A key went down. Call it only when Space would not type a space.
    pub fn key_down(&mut self, key: Key, now: Instant) -> Ptt {
        match key {
            // Key repeat: Space is already down.
            Key::Space if self.down_at.is_some() => Ptt::Swallow,
            Key::Space => {
                self.down_at = Some(now);
                self.chord = false;
                Ptt::Pass
            }
            Key::Escape if self.talking => {
                self.reset();
                Ptt::Cancel
            }
            Key::Escape | Key::Other => {
                if self.down_at.is_some() && !self.talking {
                    self.chord = true;
                }
                Ptt::Pass
            }
        }
    }

    /// Time passed: starts talking once Space has been held long enough on its own.
    pub fn tick(&mut self, now: Instant) -> Ptt {
        match self.due() {
            Some(due) if now >= due => {
                self.talking = true;
                Ptt::Start
            }
            _ => Ptt::Pass,
        }
    }

    /// Space came up.
    pub fn space_up(&mut self, now: Instant) -> Ptt {
        // A tick that was late still counts: the hold was long enough.
        let late = self.tick(now) == Ptt::Start;
        let talking = self.talking;
        self.reset();
        match (talking, late) {
            // The tick never ran: the window saw a tap, so it stays one.
            (true, true) => Ptt::Pass,
            (true, false) => Ptt::Stop,
            _ => Ptt::Pass,
        }
    }

    /// The window lost focus or the feature went off: Space's key-up may never come.
    pub fn cancel(&mut self) -> Ptt {
        let talking = self.talking;
        self.reset();
        if talking { Ptt::Cancel } else { Ptt::Pass }
    }

    fn reset(&mut self) {
        self.down_at = None;
        self.chord = false;
        self.talking = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_leader_tap_stays_a_tap() {
        let t0 = Instant::now();
        let mut p = PushToTalk::new(true);
        assert_eq!(p.key_down(Key::Space, t0), Ptt::Pass);
        assert_eq!(p.tick(t0 + ms(200)), Ptt::Pass);
        assert_eq!(p.space_up(t0 + ms(200)), Ptt::Pass);
        assert!(!p.talking());
    }

    #[test]
    fn a_hold_past_the_threshold_talks_until_release() {
        let t0 = Instant::now();
        let mut p = PushToTalk::new(true);
        p.key_down(Key::Space, t0);
        assert_eq!(p.due(), Some(t0 + HOLD_VIM));
        assert_eq!(p.tick(t0 + ms(449)), Ptt::Pass);
        assert_eq!(p.tick(t0 + ms(450)), Ptt::Start);
        assert!(p.talking());
        assert_eq!(p.due(), None);
        assert_eq!(p.space_up(t0 + ms(2_000)), Ptt::Stop);
        assert!(!p.talking());
    }

    #[test]
    fn vim_style_waits_longer_than_default() {
        let t0 = Instant::now();
        let mut default = PushToTalk::new(false);
        let mut vim = PushToTalk::new(true);
        default.key_down(Key::Space, t0);
        vim.key_down(Key::Space, t0);
        assert_eq!(default.tick(t0 + ms(350)), Ptt::Start);
        assert_eq!(vim.tick(t0 + ms(350)), Ptt::Pass);
    }

    #[test]
    fn key_repeat_while_held_is_swallowed() {
        let t0 = Instant::now();
        let mut p = PushToTalk::new(true);
        p.key_down(Key::Space, t0);
        assert_eq!(p.key_down(Key::Space, t0 + ms(500)), Ptt::Swallow);
        p.tick(t0 + ms(500));
        assert_eq!(p.key_down(Key::Space, t0 + ms(530)), Ptt::Swallow);
    }

    #[test]
    fn another_key_during_the_hold_makes_it_a_leader_chord() {
        let t0 = Instant::now();
        let mut p = PushToTalk::new(true);
        p.key_down(Key::Space, t0);
        assert_eq!(p.key_down(Key::Other, t0 + ms(100)), Ptt::Pass);
        assert_eq!(p.due(), None);
        assert_eq!(p.tick(t0 + ms(1_000)), Ptt::Pass);
        assert_eq!(p.space_up(t0 + ms(1_000)), Ptt::Pass);
        // The next press starts fresh.
        p.key_down(Key::Space, t0 + ms(2_000));
        assert_eq!(p.tick(t0 + ms(2_450)), Ptt::Start);
    }

    #[test]
    fn other_keys_while_talking_do_not_stop_it_but_escape_cancels() {
        let t0 = Instant::now();
        let mut p = PushToTalk::new(false);
        p.key_down(Key::Space, t0);
        p.tick(t0 + ms(300));
        assert_eq!(p.key_down(Key::Other, t0 + ms(400)), Ptt::Pass);
        assert!(p.talking());
        assert_eq!(p.key_down(Key::Escape, t0 + ms(500)), Ptt::Cancel);
        assert!(!p.talking());
        assert_eq!(p.space_up(t0 + ms(600)), Ptt::Pass);
    }

    #[test]
    fn a_release_after_a_missed_tick_stays_a_tap() {
        let t0 = Instant::now();
        let mut p = PushToTalk::new(false);
        p.key_down(Key::Space, t0);
        assert_eq!(p.space_up(t0 + ms(320)), Ptt::Pass);
    }

    #[test]
    fn losing_focus_cancels_a_recording() {
        let t0 = Instant::now();
        let mut p = PushToTalk::new(false);
        p.key_down(Key::Space, t0);
        assert_eq!(p.cancel(), Ptt::Pass);
        p.key_down(Key::Space, t0);
        p.tick(t0 + ms(300));
        assert_eq!(p.cancel(), Ptt::Cancel);
        assert_eq!(p.due(), None);
    }
}
