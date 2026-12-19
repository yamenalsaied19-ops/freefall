//! Answering `confirm.request` in a terminal, and the Drive-mode consent.
//!
//! The brain holds back risky lines (send, delete, pay, Shift+Delete, ...)
//! and asks the client. Under `ConfirmPolicy::Ask` the client asks the user:
//! the summary is shown and only an explicit `y`/`yes` approves. No answer
//! within the request's countdown (60 s from the brain, capped by `LIMIT`),
//! end of input, or anything else denies. Esc twice while the question is
//! open stops the session (the session drains the hooks after the answer).

use std::io::{BufRead, IsTerminal, Write};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crate::protocol::ConfirmRequest;
use crate::session::Confirmer;

/// The longest the client waits for an answer, whatever the brain asks.
pub const LIMIT: Duration = Duration::from_secs(60);

/// How long to wait for `r`: the brain's countdown, at least 1 s, at most `LIMIT`.
pub fn wait_for(r: &ConfirmRequest) -> Duration {
    let s = if r.countdown_s.is_finite() { r.countdown_s } else { 0.0 };
    Duration::from_secs_f64(s.clamp(1.0, LIMIT.as_secs_f64()))
}

/// Only an explicit yes, in English or Arabic, approves.
pub fn is_yes(answer: &str) -> bool {
    matches!(
        answer.trim().to_lowercase().as_str(),
        "y" | "yes" | "نعم" | "ايوه" | "أيوه" | "اي" | "أي"
    )
}

/// The question shown for one request.
pub fn question(r: &ConfirmRequest, wait: Duration) -> String {
    format!(
        "\nFreefall wants to: {}\nAllow this? Type y and Enter to allow; anything else, or no answer in {} s, denies: ",
        r.summary,
        wait.as_secs()
    )
}

/// Lines from stdin, read by one thread for the whole process, so a question
/// that timed out does not leave a reader that eats the next answer.
fn stdin_lines() -> &'static Mutex<Receiver<String>> {
    static LINES: OnceLock<Mutex<Receiver<String>>> = OnceLock::new();
    LINES.get_or_init(|| {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                match line {
                    Ok(l) => {
                        if tx.send(l).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        Mutex::new(rx)
    })
}

/// A confirmer from a source of answers: `answer(question, wait)` returns
/// the user's line, or None for no answer in time.
pub fn with(mut answer: impl FnMut(&str, Duration) -> Option<String> + 'static) -> Confirmer {
    Box::new(move |r: &ConfirmRequest| {
        let wait = wait_for(r);
        answer(&question(r, wait), wait).is_some_and(|a| is_yes(&a))
    })
}

/// The terminal confirmer: the question on stderr, the answer from stdin.
/// None when stdin is not a terminal (no one can answer, so every request
/// stays denied).
pub fn terminal() -> Option<Confirmer> {
    if !std::io::stdin().is_terminal() {
        return None;
    }
    Some(with(|q, wait| {
        let rx = stdin_lines().lock().ok()?;
        // Lines typed before the question was shown answer nothing.
        while rx.try_recv().is_ok() {}
        eprint!("{q}");
        let _ = std::io::stderr().flush();
        match rx.recv_timeout(wait) {
            Ok(line) => Some(line),
            Err(RecvTimeoutError::Timeout) => {
                eprintln!("\nno answer: denied");
                None
            }
            Err(RecvTimeoutError::Disconnected) => None,
        }
    }))
}

/// What Drive mode does, shown before the user allows it.
pub const DRIVE_NOTICE: &str = "Drive mode moves your real mouse and types on your real keyboard.\n\
     - Esc twice stops everything at once.\n\
     - Touching the mouse or keyboard while it works takes over and stops the current step.\n\
     - Sending, deleting, paying and other risky steps still ask you first.";

/// Ask for Drive mode in the terminal. `--yes` does not cover it: the user
/// types `yes` every run. False when stdin is not a terminal.
pub fn drive_consent_terminal() -> bool {
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        return false;
    }
    eprint!("\n{DRIVE_NOTICE}\nType yes to allow Drive mode for this run: ");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    match stdin.lock().read_line(&mut line) {
        Ok(n) if n > 0 => is_yes(&line) && line.trim().chars().count() > 1,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn req(countdown_s: f64) -> ConfirmRequest {
        ConfirmRequest {
            confirm_id: "c1".into(),
            cmd_id: Some("k1".into()),
            summary: "press ctrl+enter (button \"Send\")".into(),
            countdown_s,
            category: None,
        }
    }

    #[test]
    fn only_an_explicit_yes_approves() {
        for a in ["y", "Y", " yes ", "YES", "نعم"] {
            assert!(is_yes(a), "{a:?}");
        }
        for a in ["", "n", "no", "yess", "ok", "sure", "y y", "لا"] {
            assert!(!is_yes(a), "{a:?}");
        }
    }

    #[test]
    fn the_wait_is_the_brains_countdown_capped() {
        assert_eq!(wait_for(&req(60.0)), Duration::from_secs(60));
        assert_eq!(wait_for(&req(600.0)), LIMIT);
        assert_eq!(wait_for(&req(0.0)), Duration::from_secs(1));
        assert_eq!(wait_for(&req(f64::NAN)), Duration::from_secs(1));
        assert_eq!(wait_for(&req(5.0)), Duration::from_secs(5));
    }

    #[test]
    fn the_confirmer_shows_the_summary_and_the_wait() {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let s = seen.clone();
        let mut c = with(move |q, w| {
            s.borrow_mut().push((q.to_string(), w));
            Some("y".into())
        });
        assert!(c(&req(30.0)));
        let (q, w) = &seen.borrow()[0];
        assert!(q.contains("button \"Send\"") && q.contains("30 s"), "{q}");
        assert_eq!(*w, Duration::from_secs(30));
    }

    #[test]
    fn no_answer_or_anything_else_denies() {
        assert!(!with(|_, _| None)(&req(60.0)));
        assert!(!with(|_, _| Some("n".into()))(&req(60.0)));
        assert!(!with(|_, _| Some(String::new()))(&req(60.0)));
    }
}
