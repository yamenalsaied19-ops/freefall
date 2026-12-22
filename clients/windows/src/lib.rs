//! Freefall client for Windows.
//!
//! The session, protocol, safety and privacy rules come from
//! `freefall-client-core`. This crate adds the Windows backends:
//!
//! - capture: Windows.Graphics.Capture. Full screen (the default): one
//!   monitor item. Private mode (opt-in): one item per top-level window of
//!   the bound process (pid plus creation time), composited on black; no
//!   window, no frame ([`frame`], [`winlist`], `win::capture`).
//! - accessibility: UI Automation, one cache request on the target's own
//!   windows; password fields are never read ([`uia`], `win::ax`).
//! - input: UIA patterns (Invoke, Toggle, Select, Value, SetFocus) for
//!   element lines and posted window messages for raw lines in background
//!   mode, never moving the pointer ([`background`]); SendInput tagged with
//!   EVENT_TAG only in drive mode, refused while a modifier is held ([`keys`]).
//! - user monitor: low-level keyboard and mouse hooks; Esc twice stops
//!   everything, user input takes over ([`hooks`], `win::monitor`).
//!
//! Everything that decides something is OS-neutral and tested on any OS.
//! The `win` module only calls the Windows APIs and is compiled on Windows
//! (checked from a Mac with `make check-windows`).

pub mod background;
pub mod brain;
pub mod diag;
pub mod frame;
pub mod hooks;
pub mod keys;
pub mod start_apps;
pub mod uia;
pub mod winlist;

#[cfg(windows)]
pub mod win;

use freefall_client_core::activity::{ActivitySink, AimSink, BeforeInput, StopHandle};
use freefall_client_core::confirm;
use freefall_client_core::consent::Gate;
use freefall_client_core::fakes;
use freefall_client_core::protocol::Mode;
use freefall_client_core::runner::{self, Args, FAKE_TARGET, RunHooks};
use freefall_client_core::session::Confirmer;

pub const CLIENT_NAME: &str = concat!(
    "freefall-windows/",
    env!("CARGO_PKG_VERSION_MAJOR"),
    ".",
    env!("CARGO_PKG_VERSION_MINOR")
);

/// Shown before the first frame: what is shared, with whom, and how to stop.
pub fn disclosure(a: &Args) -> String {
    let what = match &a.private {
        Some(name) => format!("only the windows of {name} (Private mode)"),
        None if a.mode == Mode::Drive => "your full screen (display 1), the names and values of the controls in the \
             window in front (never a password) and the names of your open apps"
            .into(),
        None => "your full screen (display 1)".into(),
    };
    format!(
        "Freefall is sharing {what} with the brain at {} until this run ends. \
         Windows draws a yellow border around what is shared. Press Esc twice to stop everything. \
         Esc twice may not reach Freefall while a window running as administrator has focus; \
         click another window first, or close this terminal to stop.",
        a.brain
    )
}

/// The binary: `--fake` runs the fake backends on any OS; otherwise the real
/// Windows backends (Windows only).
pub fn main() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a = match runner::parse_args(&args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let print = |line: String| println!("{line}");
    let result = if a.fake {
        // --fake never starts a brain: it is the Start menu entry's check
        // for one that already answers.
        let backends = fakes::backends(a.private.as_ref().map(|_| FAKE_TARGET)).0;
        runner::run_with_output(CLIENT_NAME, &a, backends, RunHooks::fake(), print).map_err(explain)
    } else {
        run_real(&a, Ui::terminal(&a), print)
    };
    runner::exit_code(result)
}

/// Who answers the user-facing questions of a real run: the consent to share
/// the screen, the Drive-mode yes, and each confirmation (send, delete, pay).
/// The terminal binary asks in the console; `freefall-gui` asks in its window.
pub struct Ui {
    pub consent: Gate,
    pub confirmer: Option<Confirmer>,
    pub drive_consent: bool,
    /// Live activity for the app's timeline; None in the terminal.
    pub activity: Option<ActivitySink>,
    /// The app's Stop button (acts as Esc twice); None in the terminal.
    pub stop: Option<StopHandle>,
    /// Told where Drive input will point (the app's pill moves away); None in the terminal.
    pub before_input: Option<BeforeInput>,
    /// Where the agent is about to act, shortly before it does (the app's aim ring); None in the terminal.
    pub aim: Option<AimSink>,
    /// "Show me": the overlay for the brain's draw lines; None in the terminal.
    pub draw: Option<freefall_client_core::draw::DrawSink>,
    /// Drive's gliding cursor in ms (0: off).
    pub glide_ms: u64,
    /// A push to talk to send instead of the text (PCM16, 24 kHz, mono).
    pub speech: Option<Vec<i16>>,
    /// The engine this app needs; any other is refused (`engine.rs`).
    pub expect_engine: Option<freefall_client_core::engine::Expect>,
}

impl Ui {
    /// The console: questions on stderr, answers from stdin. Drive mode asks
    /// for a typed yes before anything connects.
    pub fn terminal(a: &Args) -> Self {
        let confirmer = confirm::terminal();
        let drive_consent = a.mode == Mode::Drive && confirmer.is_some() && confirm::drive_consent_terminal();
        Ui {
            consent: Gate::terminal(a.yes).sharing(disclosure(a)),
            confirmer,
            drive_consent,
            activity: None,
            stop: None,
            before_input: None,
            aim: None,
            draw: None,
            glide_ms: 0,
            speech: None,
            expect_engine: None,
        }
    }
}

/// A real run, with the bundled brain started first when none listens
/// (public #1213), before anything is shared.
pub fn run_real(a: &Args, ui: Ui, print: impl FnMut(String)) -> Result<(), String> {
    run_real_on(a, ui, print, None)
}

/// [`run_real`] on a brain the app keeps ([`brain::Keeper`]): its URL and
/// token. If that brain has gone by now, the run starts its own as usual.
pub fn run_real_on(a: &Args, ui: Ui, print: impl FnMut(String), kept: Option<brain::Ready>) -> Result<(), String> {
    // Refuse Drive before starting a brain or touching anything.
    if a.mode == Mode::Drive && !(ui.drive_consent && ui.confirmer.is_some()) {
        return Err(runner::DRIVE_REFUSED.into());
    }
    let exe = std::env::current_exe().unwrap_or_default();
    let (url, launcher) = match kept {
        Some(r) => (r.url, r.owner_token),
        None => (a.brain.clone(), freefall_client_core::owner::from_env(&a.brain)),
    };
    let a = &Args {
        brain: url,
        ..a.clone()
    };
    let ensured = brain::ensure_with(&a.brain, &exe, brain::START_WAIT, launcher)?;
    let mut started = ensured.started;
    if let Some(b) = &started {
        for note in b.notes() {
            eprintln!("brain: {note}");
        }
    }
    // The brain may listen on the next free port (another program held the asked one).
    let a = &Args {
        brain: ensured.url,
        ..a.clone()
    };
    let owner_token = ensured.owner_token;
    // A run without --text only checks the connection: no capture backend,
    // no input hooks; the fake ones stand in and no frame is sent. It still
    // proves the token of the brain this run started.
    let result = if a.text.is_none() {
        let backends = fakes::backends(None).0;
        let hooks = RunHooks {
            owner_token,
            expect_engine: ui.expect_engine,
            ..RunHooks::fake()
        };
        runner::run_with_output(CLIENT_NAME, a, backends, hooks, print)
    } else {
        real(a, owner_token, ui, print)
    };
    match &mut started {
        // The brain this run started: if it died, its own output says why.
        Some(b) => result.map_err(|e| match b.exited() {
            Some(why) => format!("{e}\n{why}"),
            None => e,
        }),
        None => result.map_err(explain),
    }
}

/// Live (Phase 4) on the brain the app keeps: the same brain check, consent,
/// confirmer and Drive rules as a task, on the whole screen.
pub fn run_live_on(
    brain_url: &str,
    ui: Ui,
    io: freefall_client_core::live::LiveIo,
    print: impl FnMut(String),
    kept: Option<brain::Ready>,
) -> Result<freefall_client_core::live::LiveEnd, String> {
    if !(ui.drive_consent && ui.confirmer.is_some()) {
        return Err(runner::DRIVE_REFUSED.into());
    }
    let exe = std::env::current_exe().unwrap_or_default();
    let (url, launcher) = match kept {
        Some(r) => (r.url, r.owner_token),
        None => (brain_url.to_string(), freefall_client_core::owner::from_env(brain_url)),
    };
    let ensured = brain::ensure_with(&url, &exe, brain::START_WAIT, launcher)?;
    real_live(&ensured.url, ensured.owner_token, ui, io, print).map_err(explain)
}

#[cfg(windows)]
fn real_live(
    url: &str,
    owner_token: Option<String>,
    ui: Ui,
    io: freefall_client_core::live::LiveIo,
    output: impl FnMut(String),
) -> Result<freefall_client_core::live::LiveEnd, String> {
    win::init()?;
    let backends = win::backends(None, false)?;
    let monitor = win::monitor::Monitor::start()?;
    let hooks = RunHooks {
        target: FAKE_TARGET,
        user_events: Box::new(move || monitor.drain()),
        consent: Some(ui.consent),
        owner_token,
        confirmer: ui.confirmer,
        drive_consent: ui.drive_consent,
        activity: ui.activity,
        stop: ui.stop,
        before_input: ui.before_input,
        aim: ui.aim,
        draw: ui.draw,
        glide_ms: ui.glide_ms,
        speech: None,
        expect_engine: ui.expect_engine,
    };
    runner::run_live(CLIENT_NAME, url, backends, hooks, io, output)
}

#[cfg(not(windows))]
fn real_live(
    _: &str,
    _: Option<String>,
    _: Ui,
    _: freefall_client_core::live::LiveIo,
    _: impl FnMut(String),
) -> Result<freefall_client_core::live::LiveEnd, String> {
    Err("the real Windows backends run on Windows only".into())
}

/// "cannot reach the brain" alone does not say what to do: add how to start
/// one. Only for a brain this run did not start.
pub fn explain(error: String) -> String {
    if error.starts_with("cannot reach the brain:") {
        format!("{error}\n{}", brain::START_HINT)
    } else {
        error
    }
}

#[cfg(windows)]
fn real(a: &Args, owner_token: Option<String>, ui: Ui, output: impl FnMut(String)) -> Result<(), String> {
    win::init()?;
    let target = a.private.as_deref().map(win::find_target).transpose()?;
    let backends = win::backends(target, a.mode == Mode::Background)?;
    let monitor = win::monitor::Monitor::start()?;
    let hooks = RunHooks {
        // Unused without --private (full screen binds nothing).
        target: target.unwrap_or(FAKE_TARGET),
        // The session owns the monitor; the hooks come off when it ends.
        user_events: Box::new(move || monitor.drain()),
        // What is shared, printed once the user said yes.
        consent: Some(ui.consent),
        owner_token,
        confirmer: ui.confirmer,
        drive_consent: ui.drive_consent,
        activity: ui.activity,
        stop: ui.stop,
        before_input: ui.before_input,
        aim: ui.aim,
        draw: ui.draw,
        glide_ms: ui.glide_ms,
        speech: ui.speech,
        expect_engine: ui.expect_engine,
    };
    runner::run_with_output(CLIENT_NAME, a, backends, hooks, output)
}

#[cfg(not(windows))]
fn real(_: &Args, owner_token: Option<String>, ui: Ui, _: impl FnMut(String)) -> Result<(), String> {
    let _ = RunHooks {
        target: FAKE_TARGET,
        user_events: Box::new(Vec::new),
        consent: Some(ui.consent),
        owner_token,
        confirmer: ui.confirmer,
        drive_consent: ui.drive_consent,
        activity: ui.activity,
        stop: ui.stop,
        before_input: ui.before_input,
        aim: ui.aim,
        draw: ui.draw,
        glide_ms: ui.glide_ms,
        speech: ui.speech,
        expect_engine: ui.expect_engine,
    };
    Err("the real Windows backends run on Windows only; use --fake here".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_name_reports_the_package_release() {
        let release = CLIENT_NAME.strip_prefix("freefall-windows/").unwrap();
        assert!(release.split('.').eq(env!("CARGO_PKG_VERSION").split('.').take(2)));
    }

    #[test]
    fn the_disclosure_names_what_is_shared() {
        let full = runner::parse_args(&["--fake".to_string()]).unwrap();
        assert!(disclosure(&full).contains("full screen"));
        assert!(disclosure(&full).contains("Esc twice"));
        assert!(
            disclosure(&full).contains("running as administrator has focus"),
            "the hooks' known gap is said"
        );
        let private = runner::parse_args(&["--private".to_string(), "notepad".to_string()]).unwrap();
        assert!(disclosure(&private).contains("only the windows of notepad"));
    }

    #[test]
    fn a_refused_brain_says_how_to_start_one() {
        let refused = "cannot reach the brain: connection refused (os error 10061)".to_string();
        let explained = explain(refused.clone());
        assert!(explained.starts_with(&refused));
        assert!(explained.contains("freefall-brain.cmd"), "{explained}");
        assert!(explained.contains("--port"), "{explained}");
        let other = "handshake failed: bad response".to_string();
        assert_eq!(explain(other.clone()), other);
    }

    #[test]
    fn real_backends_say_where_they_run() {
        #[cfg(not(windows))]
        assert!(
            real(
                &runner::parse_args(&[]).unwrap(),
                None,
                Ui {
                    consent: Gate::terminal(false),
                    confirmer: None,
                    drive_consent: false,
                    activity: None,
                    stop: None,
                    before_input: None,
                    aim: None,
                    draw: None,
                    glide_ms: 0,
                    speech: None,
                    expect_engine: None,
                },
                |_| {}
            )
            .unwrap_err()
            .contains("Windows only")
        );
    }
}
