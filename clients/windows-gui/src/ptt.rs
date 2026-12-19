//! Hold-to-talk: hold a key (Right Ctrl by default), speak, let go.
//!
//! The rules, OS-neutral and tested here:
//! - Holding the talk key alone starts listening.
//! - Any other key pressed while it is down cancels: the user was typing a
//!   shortcut (Right Ctrl+C), not talking. Nothing is sent.
//! - Letting go after at least `MIN_HOLD_MS` sends what was heard; a
//!   shorter tap is dropped.
//! - Keys Freefall types itself (tagged SendInput) are ignored, so Drive
//!   can never start or stop listening.
//!
//! On Windows the keys come from a low-level keyboard hook (`app.rs`) and
//! the microphone from WASAPI (`mic.rs`).

/// A tap shorter than this is not a request.
pub const MIN_HOLD_MS: u64 = 300;
/// Listening stops by itself after this long.
pub const MAX_HOLD_MS: u64 = 60_000;

/// The keys that can be the talk key: ones that do nothing alone.
pub const KEYS: [(&str, u32); 7] = [
    ("Right Ctrl", 0xA3),
    ("Right Alt", 0xA5),
    ("Right Shift", 0xA1),
    ("F13", 0x7C),
    ("F14", 0x7D),
    ("Scroll Lock", 0x91),
    ("Pause", 0x13),
];

pub const DEFAULT: &str = "Right Ctrl";

/// The virtual-key code for a talk key name; empty is the default.
pub fn parse(name: &str) -> Result<u32, String> {
    let n = name.trim();
    let n = if n.is_empty() { DEFAULT } else { n };
    KEYS.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(n))
        .map(|(_, vk)| *vk)
        .ok_or_else(|| {
            let names: Vec<&str> = KEYS.iter().map(|(k, _)| *k).collect();
            format!("the talk key must be one of: {}", names.join(", "))
        })
}

/// What the app should do after a key event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Nothing,
    /// Start the microphone.
    Start,
    /// Stop and throw away what was heard.
    Cancel,
    /// Stop and send what was heard.
    Send,
}

/// The hold-to-talk state machine. Times are milliseconds from any clock.
#[derive(Debug, Default)]
pub struct Hold {
    down_at: Option<u64>,
    /// Another key went down during this hold: it ends as Nothing.
    spoiled: bool,
}

impl Hold {
    /// For a `static`.
    pub const fn new_const() -> Hold {
        Hold {
            down_at: None,
            spoiled: false,
        }
    }

    /// A key went down. `ours`: Freefall typed it (tagged SendInput).
    pub fn key_down(&mut self, vk: u32, talk: u32, ours: bool, now: u64) -> Act {
        if ours {
            return Act::Nothing;
        }
        if vk == talk {
            // Auto-repeat while held: already listening.
            if self.down_at.is_some() || self.spoiled {
                return Act::Nothing;
            }
            self.down_at = Some(now);
            return Act::Start;
        }
        if self.down_at.take().is_some() {
            self.spoiled = true;
            return Act::Cancel;
        }
        Act::Nothing
    }

    /// A key went up.
    pub fn key_up(&mut self, vk: u32, talk: u32, ours: bool, now: u64) -> Act {
        if ours || vk != talk {
            return Act::Nothing;
        }
        self.spoiled = false;
        match self.down_at.take() {
            Some(at) if now.saturating_sub(at) >= MIN_HOLD_MS => Act::Send,
            Some(_) => Act::Cancel,
            None => Act::Nothing,
        }
    }

    /// Called now and then: past MAX_HOLD_MS the hold sends by itself.
    pub fn tick(&mut self, now: u64) -> Act {
        match self.down_at {
            Some(at) if now.saturating_sub(at) >= MAX_HOLD_MS => {
                self.down_at = None;
                self.spoiled = true;
                Act::Send
            }
            _ => Act::Nothing,
        }
    }

    pub fn listening(&self) -> bool {
        self.down_at.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RC: u32 = 0xA3;

    #[test]
    fn hold_speak_release_sends() {
        let mut h = Hold::default();
        assert_eq!(h.key_down(RC, RC, false, 0), Act::Start);
        assert_eq!(h.key_down(RC, RC, false, 30), Act::Nothing, "auto-repeat");
        assert!(h.listening());
        assert_eq!(h.key_up(RC, RC, false, 900), Act::Send);
        assert!(!h.listening());
    }

    #[test]
    fn a_quick_tap_is_dropped() {
        let mut h = Hold::default();
        h.key_down(RC, RC, false, 0);
        assert_eq!(h.key_up(RC, RC, false, MIN_HOLD_MS - 1), Act::Cancel);
    }

    #[test]
    fn a_shortcut_with_the_talk_key_cancels_and_stays_cancelled() {
        let mut h = Hold::default();
        h.key_down(RC, RC, false, 0);
        assert_eq!(h.key_down(0x43, RC, false, 100), Act::Cancel, "Right Ctrl+C");
        assert_eq!(h.key_down(RC, RC, false, 150), Act::Nothing, "repeat does not restart");
        assert_eq!(h.key_up(RC, RC, false, 900), Act::Nothing);
        assert_eq!(h.key_down(RC, RC, false, 1000), Act::Start, "the next hold works");
    }

    #[test]
    fn keys_freefall_types_are_ignored() {
        let mut h = Hold::default();
        assert_eq!(h.key_down(RC, RC, true, 0), Act::Nothing);
        h.key_down(RC, RC, false, 0);
        assert_eq!(
            h.key_down(0x41, RC, true, 100),
            Act::Nothing,
            "Drive typing does not cancel"
        );
        assert_eq!(h.key_up(RC, RC, true, 900), Act::Nothing);
        assert_eq!(h.key_up(RC, RC, false, 900), Act::Send);
    }

    #[test]
    fn a_long_hold_sends_by_itself() {
        let mut h = Hold::default();
        h.key_down(RC, RC, false, 0);
        assert_eq!(h.tick(MAX_HOLD_MS - 1), Act::Nothing);
        assert_eq!(h.tick(MAX_HOLD_MS), Act::Send);
        assert_eq!(h.key_up(RC, RC, false, MAX_HOLD_MS + 10), Act::Nothing);
    }

    #[test]
    fn talk_key_names() {
        assert_eq!(parse(""), Ok(0xA3));
        assert_eq!(parse("right alt"), Ok(0xA5));
        assert!(parse("A").is_err());
        assert!(parse("Left Ctrl").is_err());
    }
}
