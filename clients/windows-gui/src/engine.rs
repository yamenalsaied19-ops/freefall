//! The app's brain ("engine"): one [`Keeper`] for the app's whole session.
//! A task first makes sure the engine runs (starting it, with "Starting
//! engine…" in the window, when it does not), then runs on it. If it died
//! during the task, the task says so in one line, its output goes to the raw
//! log, and it is started again at once (once in a row).

use std::sync::{Arc, Mutex, MutexGuard};

use freefall_client_core::activity::Activity;
use freefall_client_core::runner::Args;
use freefall_windows::Ui;
use freefall_windows::brain::{Keeper, Ready};

use crate::tidy::ENGINE_STOPPED;

/// The status label while the engine starts (the page says it in its language).
pub const STARTING: &str = "Starting engine";

pub type Kept = Arc<Mutex<Keeper>>;

/// Runs a task on a brain the app keeps (`freefall_windows::run_real_on`).
pub type RunOn<'a> = &'a dyn Fn(&Args, Ui, &mut dyn FnMut(String), Option<Ready>) -> Result<(), String>;

fn lock(k: &Kept) -> MutexGuard<'_, Keeper> {
    k.lock().unwrap_or_else(|e| e.into_inner())
}

/// The kept engine, started if it is not running (Live, Phase 4).
pub fn ready(keeper: &Kept) -> Result<Ready, String> {
    lock(keeper).ensure(&mut || {})
}

/// One task on the kept engine.
pub fn run(keeper: &Kept, a: &Args, mut ui: Ui, out: &mut dyn FnMut(String), run_on: RunOn) -> Result<(), String> {
    let ready = {
        let sink = &mut ui.activity;
        lock(keeper).ensure(&mut || {
            if let Some(s) = sink.as_mut() {
                s(&Activity::Label { label: STARTING.into() });
            }
        })?
    };
    let result = run_on(a, ui, out, Some(ready));
    let died = lock(keeper).after_task();
    let Some(why) = died else { return result };
    if let Err(e) = result {
        out(e);
    }
    for line in why.lines() {
        out(line.to_string());
    }
    if lock(keeper).should_restart() {
        let k = keeper.clone();
        std::thread::spawn(move || {
            let _ = lock(&k).ensure(&mut || {});
        });
    }
    Err(ENGINE_STOPPED.into())
}

/// Quit: stop the engine the app started.
pub fn shutdown(keeper: &Kept) {
    lock(keeper).stop();
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use freefall_client_core::consent::Gate;
    use freefall_client_core::owner;
    use std::net::TcpListener;
    use std::process::Command;
    use std::time::Duration;

    fn ui(labels: Arc<Mutex<Vec<String>>>) -> Ui {
        Ui {
            consent: Gate::new(None, true, Box::new(|_| None)),
            confirmer: None,
            drive_consent: false,
            activity: Some(Box::new(move |a: &Activity| {
                if let Activity::Label { label } = a {
                    labels.lock().unwrap().push(label.clone());
                }
            })),
            stop: None,
            before_input: None,
            aim: None,
            draw: None,
            glide_ms: 0,
            speech: None,
            expect_engine: None,
        }
    }

    fn keeper() -> (Kept, std::net::SocketAddr) {
        let addr = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let spawn = Box::new(|addr: std::net::SocketAddr, _: &str| {
            let mut c = Command::new("sh");
            c.args(["-c", &format!(
                "exec python3 -c 'import socket, time; s = socket.socket(); \
                 s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); s.bind((\"127.0.0.1\", {})); s.listen(); time.sleep(60)'",
                addr.port()
            )]);
            Some(c)
        });
        (
            Arc::new(Mutex::new(Keeper::new(
                &owner::url(addr),
                spawn,
                Duration::from_secs(20),
            ))),
            addr,
        )
    }

    #[test]
    fn the_first_task_starts_the_engine_and_says_so_the_next_does_not() {
        let (k, addr) = keeper();
        let a = freefall_client_core::runner::parse_args(&["--fake".into()]).unwrap();
        let labels = Arc::new(Mutex::new(Vec::new()));
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        let on = move |_: &Args, _: Ui, _: &mut dyn FnMut(String), r: Option<Ready>| {
            g.lock().unwrap().push(r);
            Ok(())
        };
        run(&k, &a, ui(labels.clone()), &mut |_| {}, &on).unwrap();
        run(&k, &a, ui(labels.clone()), &mut |_| {}, &on).unwrap();
        assert_eq!(*labels.lock().unwrap(), [STARTING]);
        let got = got.lock().unwrap();
        assert!(got[0].as_ref().unwrap().owner_token.is_some());
        assert_eq!(got[0], got[1], "the same engine");
        shutdown(&k);
        assert!(!freefall_windows::brain::listening(addr));
    }

    #[test]
    fn a_task_after_the_engine_went_away_starts_it_again() {
        let (k, addr) = keeper();
        let a = freefall_client_core::runner::parse_args(&["--fake".into()]).unwrap();
        let killer = k.clone();
        let on = move |_: &Args, _: Ui, _: &mut dyn FnMut(String), _: Option<Ready>| {
            // The engine goes away mid-task.
            lock(&killer).stop();
            Err("cannot reach the brain: connection reset".to_string())
        };
        let mut raw = Vec::new();
        let r = run(&k, &a, ui(Arc::new(Mutex::new(Vec::new()))), &mut |l| raw.push(l), &on);
        // Not a crash of a brain it holds (crashes: brain.rs tests): the error passes through.
        assert_eq!(r.unwrap_err(), "cannot reach the brain: connection reset");
        assert!(!freefall_windows::brain::listening(addr));
        // The next task starts it again.
        let ok = |_: &Args, _: Ui, _: &mut dyn FnMut(String), r: Option<Ready>| {
            assert!(r.is_some());
            Ok(())
        };
        run(&k, &a, ui(Arc::new(Mutex::new(Vec::new()))), &mut |_| {}, &ok).unwrap();
        assert!(freefall_windows::brain::listening(addr));
        shutdown(&k);
    }
}
