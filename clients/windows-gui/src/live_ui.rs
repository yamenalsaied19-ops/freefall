//! What the island shows while Live is on (Phase 4): Listening, Speaking,
//! Acting or Waiting for you, from the Live session's activity. Pure, so it
//! is tested here; the controller sends each change as ToUi::Live.

use freefall_client_core::activity::Activity;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveState {
    Off,
    /// On, starting (the brain is connecting to the live model).
    Starting,
    Listening,
    Speaking,
    Acting,
    /// A confirmation is on screen (send, delete, pay, ...): Deny by default.
    Waiting,
}

impl LiveState {
    pub fn as_str(self) -> &'static str {
        match self {
            LiveState::Off => "off",
            LiveState::Starting => "starting",
            LiveState::Listening => "listening",
            LiveState::Speaking => "speaking",
            LiveState::Acting => "acting",
            LiveState::Waiting => "waiting",
        }
    }
}

/// Follows a Live session's activity.
#[derive(Debug)]
pub struct LiveStatus {
    pub state: LiveState,
}

impl Default for LiveStatus {
    fn default() -> Self {
        LiveStatus {
            state: LiveState::Starting,
        }
    }
}

impl LiveStatus {
    /// The new state, when `a` changes it.
    pub fn on(&mut self, a: &Activity) -> Option<LiveState> {
        let next = match a {
            Activity::Live { on: true, .. } => LiveState::Listening,
            Activity::Live { on: false, .. } => LiveState::Off,
            _ if self.state == LiveState::Off => return None,
            Activity::Question { .. } => LiveState::Waiting,
            Activity::Answered { .. } => LiveState::Acting,
            Activity::Batch { .. } | Activity::Safety { .. } => LiveState::Acting,
            // The user talking (or the agent cut off) means listening again.
            Activity::LiveTalk {
                user: true,
                active: true,
                ..
            } => LiveState::Listening,
            Activity::LiveTalk { interrupted: true, .. } => LiveState::Listening,
            Activity::LiveHeard {
                user: false,
                is_final: false,
                ..
            } if self.state != LiveState::Waiting => LiveState::Speaking,
            Activity::LiveHeard {
                user: false,
                is_final: true,
                ..
            } => LiveState::Listening,
            Activity::Label { label } if label == "Listening" && self.state != LiveState::Waiting => {
                LiveState::Listening
            }
            _ => return None,
        };
        (next != self.state).then(|| {
            self.state = next;
            next
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listening_speaking_acting_waiting_and_off() {
        let mut s = LiveStatus::default();
        assert_eq!(s.state, LiveState::Starting);
        let live = |on| Activity::Live {
            on,
            reason: None,
            error: None,
        };
        assert_eq!(s.on(&live(true)), Some(LiveState::Listening));
        let agent = |is_final| Activity::LiveHeard {
            user: false,
            text: "Opening".into(),
            is_final,
        };
        assert_eq!(s.on(&agent(false)), Some(LiveState::Speaking));
        assert_eq!(s.on(&agent(false)), None, "no repeat");
        assert_eq!(s.on(&Activity::Batch { steps: vec![] }), Some(LiveState::Acting));
        assert_eq!(
            s.on(&Activity::Question {
                summary: "Send the message?".into()
            }),
            Some(LiveState::Waiting)
        );
        assert_eq!(
            s.on(&agent(false)),
            None,
            "a question stays on screen while the agent talks"
        );
        assert_eq!(
            s.on(&Activity::Answered {
                summary: "x".into(),
                approved: false
            }),
            Some(LiveState::Acting)
        );
        let barge = Activity::LiveTalk {
            user: true,
            active: true,
            interrupted: false,
        };
        assert_eq!(s.on(&barge), Some(LiveState::Listening));
        assert_eq!(s.on(&live(false)), Some(LiveState::Off));
        assert_eq!(s.on(&agent(false)), None, "nothing after off");
    }
}
