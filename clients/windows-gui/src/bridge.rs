//! Questions from a running task to the window, and their answers.
//!
//! The task runs on its own thread. When it needs the user (share the
//! screen? allow this send?), it shows the question in the window and waits
//! for the answer, at most until the question's own deadline. No answer is
//! a no. Esc twice still works while a question is open: the session reads
//! the hooks right after the answer and denies.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use freefall_client_core::confirm;
use freefall_client_core::consent;
use freefall_client_core::protocol::ConfirmRequest;
use freefall_client_core::session::Confirmer;

use crate::msg::ToUi;

/// How long the screen-sharing question stays open.
pub const CONSENT_WAIT: Duration = Duration::from_secs(300);

pub type ToUiFn = Arc<dyn Fn(ToUi) + Send + Sync>;

pub struct Bridge {
    to_ui: ToUiFn,
    next: AtomicU64,
    waiting: Mutex<HashMap<u64, Sender<String>>>,
}

impl Bridge {
    pub fn new(to_ui: ToUiFn) -> Arc<Self> {
        Arc::new(Bridge {
            to_ui,
            next: AtomicU64::new(1),
            waiting: Mutex::new(HashMap::new()),
        })
    }

    pub fn send(&self, m: ToUi) {
        (self.to_ui)(m)
    }

    /// Show a question and wait up to `wait` for the answer.
    pub fn ask(&self, kind: &str, text: &str, wait: Duration) -> Option<String> {
        self.ask_offering_task(kind, text, wait, false)
    }

    /// `ask`, with "Allow for this task" offered when `task` (answered `task`).
    pub fn ask_offering_task(&self, kind: &str, text: &str, wait: Duration, task: bool) -> Option<String> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = channel();
        self.waiting.lock().ok()?.insert(id, tx);
        self.send(ToUi::Ask {
            id,
            kind: kind.into(),
            text: text.into(),
            seconds: wait.as_secs().max(1),
            task,
        });
        let answer = rx.recv_timeout(wait).ok();
        if let Ok(mut w) = self.waiting.lock() {
            w.remove(&id);
        }
        self.send(ToUi::AskClosed { id });
        answer
    }

    /// The page answered question `id`. False when it is no longer open.
    pub fn answer(&self, id: u64, text: String) -> bool {
        let tx = self.waiting.lock().ok().and_then(|mut w| w.remove(&id));
        tx.is_some_and(|tx| tx.send(text).is_ok())
    }

    /// Deny every open question (the window is closing).
    pub fn deny_all(&self) {
        if let Ok(mut w) = self.waiting.lock() {
            for (_, tx) in w.drain() {
                let _ = tx.send("n".into());
            }
        }
    }
}

/// Confirmations (send, delete, pay, ...) in the window: the summary, Allow
/// or Deny, denied by itself at the brain's countdown.
pub fn confirmer(b: Arc<Bridge>) -> Confirmer {
    Box::new(move |r: &ConfirmRequest| {
        let wait = confirm::wait_for(r);
        b.ask("confirm", &r.summary, wait).is_some_and(|a| confirm::is_yes(&a))
    })
}

/// The screen-sharing question in the window. The page answers `y` to
/// accept and `n` to refuse (the gate reads an empty answer as yes, so the
/// page never sends one).
pub fn consent_ask(b: Arc<Bridge>) -> consent::Ask {
    Box::new(move |question: &str| {
        b.ask("consent", question, CONSENT_WAIT)
            .map(|a| if a.trim().is_empty() { "n".into() } else { a })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bridge() -> (Arc<Bridge>, Arc<Mutex<Vec<ToUi>>>) {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let s = sent.clone();
        (Bridge::new(Arc::new(move |m| s.lock().unwrap().push(m))), sent)
    }

    fn req(countdown_s: f64) -> ConfirmRequest {
        ConfirmRequest {
            confirm_id: "k".into(),
            cmd_id: None,
            summary: "press return (button \"Send\")".into(),
            countdown_s,
            category: None,
        }
    }

    /// Answer the first question the page gets with `text`.
    fn answer_with(b: &Arc<Bridge>, sent: &Arc<Mutex<Vec<ToUi>>>, text: &'static str) -> std::thread::JoinHandle<()> {
        let (b, sent) = (b.clone(), sent.clone());
        std::thread::spawn(move || {
            for _ in 0..200 {
                let id = sent.lock().unwrap().iter().find_map(|m| match m {
                    ToUi::Ask { id, .. } => Some(*id),
                    _ => None,
                });
                if let Some(id) = id {
                    assert!(b.answer(id, text.into()));
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            panic!("no question");
        })
    }

    #[test]
    fn allow_in_the_window_approves_and_the_question_closes() {
        let (b, sent) = bridge();
        let t = answer_with(&b, &sent, "y");
        assert!(confirmer(b.clone())(&req(60.0)));
        t.join().unwrap();
        let sent = sent.lock().unwrap();
        assert!(
            matches!(&sent[0], ToUi::Ask { kind, text, seconds: 60, .. } if kind == "confirm" && text.contains("Send"))
        );
        assert!(matches!(sent.last(), Some(ToUi::AskClosed { .. })));
    }

    #[test]
    fn deny_or_no_answer_denies() {
        let (b, sent) = bridge();
        let t = answer_with(&b, &sent, "n");
        assert!(!confirmer(b.clone())(&req(60.0)));
        t.join().unwrap();
        let (b, _) = bridge();
        let start = std::time::Instant::now();
        assert!(!confirmer(b)(&req(1.0)), "nobody answered within the countdown");
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn a_late_answer_answers_nothing() {
        let (b, _) = bridge();
        assert!(!b.answer(99, "y".into()));
    }

    #[test]
    fn consent_never_reads_an_empty_answer_as_yes() {
        let (b, sent) = bridge();
        let t = answer_with(&b, &sent, "");
        assert_eq!(consent_ask(b.clone())("share?").as_deref(), Some("n"));
        t.join().unwrap();
    }
}
