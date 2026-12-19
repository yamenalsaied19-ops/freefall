//! What a running task does, as it happens, for a UI to show (the Windows
//! app's timeline), and the app's own Stop.
//!
//! Local only: nothing here is sent to the brain or a model. The session
//! calls the sink when a batch of steps arrives, when the safety gate
//! decides, when each step ran, and on labels, replies, questions, takeovers
//! and stops. The terminal client does not set a sink and prints its lines
//! at the end, as before.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;

use crate::protocol::brain::SafetyOutcome;

/// One step the brain asked for: its id, its line (`press #2`, `click 512 300`)
/// and, for an element line, the element from the client's own table.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Step {
    pub cmd_id: String,
    pub line: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub element: Option<StepElement>,
}

/// The element an element line acts on, as the client listed it (secure
/// fields are never listed, so never named here).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StepElement {
    pub role: String,
    /// Title, else label, else placeholder.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Who stopped the task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopSource {
    /// Esc pressed twice (the keyboard hook).
    Escape,
    /// The app's Stop button (`StopHandle::request_stop`).
    App,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Activity {
    /// A batch of steps arrived, usually one planner turn.
    Batch { steps: Vec<Step> },
    /// The safety gate's verdict on a step: allow, confirm or block.
    Safety {
        cmd_id: String,
        outcome: Option<SafetyOutcome>,
        reason: Option<String>,
    },
    /// A step ran, or did not (refused, interrupted, stopped).
    Result {
        cmd_id: String,
        ok: bool,
        error: Option<String>,
    },
    /// The brain's state: Thinking, Working, Waiting for you, Listening...
    Label { label: String },
    /// The agent's reply.
    Say { text: String },
    /// A confirmation is about to be asked.
    Question { summary: String },
    /// The confirmation's answer (false for anything but an explicit yes).
    Answered { summary: String, approved: bool },
    /// The user moved the mouse or typed while a step ran: the rest of the
    /// batch is cancelled and the brain looks again.
    Takeover,
    /// The task is stopped for good: Esc twice or the app's Stop.
    Stopped { by: StopSource },
    /// The brain reported an error.
    BrainError { code: String, message: String },
    /// The brain's task changed state (running, done, stopped...).
    Task { state: String, title: String },
    /// A finished task's model use (tokens and dollars), for the Budget.
    Spent(crate::protocol::TaskUsage),
    /// A planner turn started: turn N of the run's limit.
    Turn { turn: u32, max_turns: u32 },
    /// The planner's checklist (model text: show as text only).
    Checklist { items: Vec<ChecklistEntry> },
    /// How "done" was checked: verified, unverified or unchecked.
    Verified { status: String, p: Option<f64> },
    /// Which model plans, points or checks.
    Model { role: String, model: String },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChecklistEntry {
    pub text: String,
    /// todo, doing or done.
    pub state: String,
}

/// Receives activity on the session's thread; it must not block.
pub type ActivitySink = Box<dyn FnMut(&Activity)>;

/// Where the agent is about to act, in global screen coordinates: the
/// point the pointer goes to (Drive), or the element it acts on (In one app
/// and element lines).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Aim {
    Point { x: f64, y: f64 },
    Rect { x: f64, y: f64, w: f64, h: f64 },
}

/// Told where the agent is about to act, [`AIM_LEAD`] before it does (the
/// app draws its aim ring there). It must not block. The step then waits
/// out the lead in the queue, so a takeover or Esc twice in that moment
/// cancels it before anything is posted.
pub type AimSink = Box<dyn FnMut(&Aiming)>;

/// What the aim ring shows: where, what the step does there, and the
/// element's name when there is one (`Clicking "Send"`).
#[derive(Debug, Clone, PartialEq)]
pub struct Aiming {
    pub at: Aim,
    /// click, double, right, type, drag, scroll, move, focus.
    pub verb: &'static str,
    pub name: Option<String>,
}

/// How long the aim shows before a pointer or element step acts: long
/// enough to see, and to grab the mouse to stop it. Keys have no aim and
/// never wait.
pub const AIM_LEAD: std::time::Duration = std::time::Duration::from_millis(200);

/// Called on the session's thread just before Drive input goes out, with
/// every point (global coordinates) the pointer will move to. The app moves
/// its own window out of the way here, so a click never lands on it. It
/// may block briefly; it cannot change or refuse the input.
pub type BeforeInput = Box<dyn FnMut(&[(f64, f64)])>;

/// The app's Stop, from any thread. The session checks it before every
/// step, between brain messages and while a question is open, and then
/// stops exactly as Esc twice does: held keys and buttons let go, queued
/// steps cancelled, the brain told (`computer.input.nack`, scope escape).
#[derive(Debug, Clone, Default)]
pub struct StopHandle(Arc<AtomicBool>);

impl StopHandle {
    pub fn new() -> Self {
        Self::default()
    }

    /// Ask the session to stop. Takes effect at its next check (within
    /// about 100 ms while a task runs); asking twice changes nothing.
    pub fn request_stop(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_requested(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_from_another_thread_is_seen() {
        let h = StopHandle::new();
        let other = h.clone();
        assert!(!h.is_requested());
        std::thread::spawn(move || other.request_stop()).join().unwrap();
        assert!(h.is_requested());
    }

    #[test]
    fn activity_serializes_for_the_page() {
        let a = Activity::Stopped { by: StopSource::App };
        assert_eq!(
            serde_json::to_value(&a).unwrap(),
            serde_json::json!({"kind": "stopped", "by": "app"})
        );
        let b = Activity::Batch {
            steps: vec![Step {
                cmd_id: "c1".into(),
                line: "type \"hi\"".into(),
                element: None,
            }],
        };
        assert_eq!(
            serde_json::to_value(&b).unwrap()["steps"][0],
            serde_json::json!({"cmd_id": "c1", "line": "type \"hi\""})
        );
    }
}
