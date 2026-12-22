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
    /// batch is cancelled and the brain looks again. `by`: what kind of input
    /// it was (key, click, scroll, pointer), never which key.
    Takeover { by: String },
    /// What the next look at the screen shows of a step.
    Checked {
        cmd_id: String,
        ok: bool,
        evidence: crate::protocol::Evidence,
    },
    /// The task is stopped for good: Esc twice or the app's Stop.
    Stopped { by: StopSource },
    /// The brain reported an error.
    BrainError { code: String, message: String },
    /// The brain's task changed state (running, done, stopped...).
    Task { state: String, title: String },
    /// A finished task's model use (tokens and dollars), for the Budget.
    Spent(crate::protocol::TaskUsage),
    /// How a finished task ended, from evidence: answered, done_verified,
    /// sent_unconfirmed, not_confirmed or couldnt_finish.
    Outcome { result: String },
    /// "Waiting for <app>'s answer" (active), or the wait is over.
    Waiting {
        app: String,
        max_wait_s: f64,
        keeps_left: u32,
        active: bool,
    },
    /// Another app's reply, read from the screen (uia, ocr or vision).
    Answer { text: String, source: String },
    /// A workbench step ran in the brain (Python, a file, a fetch): nothing
    /// was posted to the screen. `summary` is one short line; untrusted text.
    Workbench {
        verb: String,
        target: Option<String>,
        ok: bool,
        summary: String,
    },
    /// No first token from the planner for `waited_s` seconds.
    ModelSlow { model: String, waited_s: f64 },
    /// The model is out: the task pauses for `wait_s` seconds (active), or
    /// goes on again.
    ModelWaiting { active: bool, wait_s: f64, reason: String },
    /// Live started (on) or ended, with why: reason "daily_cap", or an error.
    Live {
        on: bool,
        reason: Option<String>,
        error: Option<String>,
    },
    /// What Live heard the user say, or what the agent said (transcript).
    LiveHeard { user: bool, text: String, is_final: bool },
    /// Someone started or stopped talking; `interrupted`: the agent was cut off.
    LiveTalk {
        user: bool,
        active: bool,
        interrupted: bool,
    },
    /// This Live session's cost so far (USD), for the daily ledger.
    LiveSpent { model: String, cost_usd: f64 },
    /// A planner turn started: turn N of the run's limit.
    Turn { turn: u32, max_turns: u32 },
    /// The planner's checklist (model text: show as text only).
    Checklist { items: Vec<ChecklistEntry> },
    /// How "done" was checked: verified, unverified or unchecked, and what the
    /// model says it did (a claim unless verified).
    Verified {
        status: String,
        summary: Option<String>,
        evidence: Option<crate::protocol::Evidence>,
    },
    /// The task's work is over and it waits for the user's words (active), or
    /// they gave more work.
    Standby {
        active: bool,
        result: Option<String>,
        summary: Option<String>,
    },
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
pub struct StopHandle(
    Arc<AtomicBool>,
    Arc<std::sync::atomic::AtomicU8>,
    /// Words typed or said while the run goes on (input.steer), in order.
    Arc<std::sync::Mutex<Vec<String>>>,
    /// The user dismissed (Some(ids)) or cleared (None) drawings: told to
    /// the brain as draw.event.
    Arc<std::sync::Mutex<Vec<Option<Vec<String>>>>>,
);

/// No answer yet on the waiting card; Keep waiting; Cancel.
const WAIT_NONE: u8 = 0;
const WAIT_KEEP: u8 = 1;
const WAIT_CANCEL: u8 = 2;

impl StopHandle {
    pub fn new() -> Self {
        Self::default()
    }

    /// "Waiting for <app>'s answer": Keep waiting (true) or Cancel (false).
    /// The session sends it to the brain at its next check (`task.wait`).
    pub fn request_wait(&self, keep: bool) {
        self.1
            .store(if keep { WAIT_KEEP } else { WAIT_CANCEL }, Ordering::SeqCst);
    }

    /// A correction for the running task, or words for Live: the session
    /// sends it at its next check (`input.steer`), never stopping anything.
    pub fn request_steer(&self, text: &str) {
        if let Ok(mut q) = self.2.lock() {
            q.push(text.to_string());
        }
    }

    /// The user removed drawings: `Some(ids)` dismissed (ids may be empty
    /// for an unnamed one), `None` cleared them all.
    pub fn request_draw_event(&self, dismissed: Option<Vec<String>>) {
        if let Ok(mut q) = self.3.lock() {
            q.push(dismissed);
        }
    }

    pub fn take_draw_events(&self) -> Vec<Option<Vec<String>>> {
        self.3.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default()
    }

    /// The words waiting to be sent, oldest first.
    pub fn take_steer(&self) -> Vec<String> {
        self.2.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default()
    }

    /// The waiting card's answer, once: Some(true) keep, Some(false) cancel.
    pub fn take_wait(&self) -> Option<bool> {
        match self.1.swap(WAIT_NONE, Ordering::SeqCst) {
            WAIT_KEEP => Some(true),
            WAIT_CANCEL => Some(false),
            _ => None,
        }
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

    #[test]
    fn the_waiting_cards_answer_is_taken_once() {
        let h = StopHandle::new();
        let other = h.clone();
        assert_eq!(h.take_wait(), None);
        other.request_wait(true);
        assert_eq!(h.take_wait(), Some(true));
        assert_eq!(h.take_wait(), None, "taken once");
        other.request_wait(false);
        assert_eq!(h.take_wait(), Some(false));
        assert!(!h.is_requested(), "a wait answer is not a stop");
    }
}
