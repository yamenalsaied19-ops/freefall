//! One task from the window: the client arguments it runs with.

use freefall_client_core::protocol::Mode;
use freefall_client_core::runner::{self, Args};
use freefall_windows::winlist::{self, exe_matches};

use crate::msg::AppInfo;
use crate::tidy::APP_NOT_STARTED;

/// The shortest time a task may run.
pub const SECONDS: u64 = 300;

/// Drive's turn limit when the user has not set one (the brain's own is
/// 10: real Drive tasks such as "open Chrome and message Gemini" need more).
pub const DRIVE_TURNS: u32 = 24;

/// The turns a task's time budget is sized for: the user's limit, else
/// Drive's default (the largest), so no mode times out before its turns end.
pub fn budget_turns(max_turns: u32) -> u32 {
    if max_turns > 0 { max_turns } else { DRIVE_TURNS }
}

/// How long the app waits for an app it opened to show its window.
pub const OPEN_WAIT: std::time::Duration = std::time::Duration::from_secs(8);

/// How long a task may run with `max_turns` (0: the default): about 30 s
/// a turn, never less than the default nor more than 15 minutes.
pub fn seconds_for(max_turns: u32) -> u64 {
    (u64::from(max_turns) * 30).clamp(SECONDS, 900)
}

/// The window's modes and what each means for the client.
pub fn client_mode(mode: &str) -> Result<Mode, String> {
    match mode {
        // Plan only: shows what it would do, touches nothing.
        "plan" => Ok(Mode::DryRun),
        // Acts inside one app through UI Automation; the pointer never moves.
        "app" => Ok(Mode::Background),
        // Real mouse and keyboard, after the Drive dialog.
        "drive" => Ok(Mode::Drive),
        // Show me: arrows, circles and notes on screen; the pointer and
        // keyboard stay the user's (Guide: nothing is ever posted).
        "show" => Ok(Mode::Guide),
        _ => Err("unknown mode".into()),
    }
}

/// An app name as `--private` and the launcher take it: a program name
/// (`notepad`, `msedge`, `CalculatorApp`), never a path or a command line.
pub fn valid_app_name(app: &str) -> Result<(), String> {
    let ok = !app.is_empty()
        && app.chars().count() <= 64
        && app
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | ' '))
        && !app.starts_with('.')
        && !app.contains("..");
    if ok {
        Ok(())
    } else {
        Err("the app name is its program name, for example notepad or msedge".into())
    }
}

/// The client arguments for one task.
pub fn args(text: &str, mode: &str, app: &str, max_turns: u32) -> Result<Args, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("type what Qudra should do".into());
    }
    let mode = client_mode(mode)?;
    let app = app.trim().trim_end_matches(".exe").trim();
    if mode == Mode::Background && app.is_empty() {
        return Err("\"In one app\" needs the app's name, for example notepad".into());
    }
    if !app.is_empty() {
        valid_app_name(app)?;
    }
    let mut v = vec![
        "--text".to_string(),
        text.to_string(),
        "--mode".into(),
        mode.as_str().into(),
        "--seconds".into(),
        seconds_for(budget_turns(max_turns)).to_string(),
    ];
    if !app.is_empty() {
        v.push("--private".into());
        v.push(app.into());
    }
    runner::parse_args(&v)
}

/// "In one app" with an app that is not open: open it (by program name,
/// as the Run dialog would) and wait up to `wait` for its window, so the task
/// runs instead of failing. Ok(true): opened now; Ok(false): already open.
/// Names the app never binds are left alone (the run says why).
pub fn open_if_closed(
    name: &str,
    apps: &dyn Fn() -> Vec<AppInfo>,
    launch: &dyn Fn(&str) -> Result<(), String>,
    wait: std::time::Duration,
    poll: std::time::Duration,
    opening: &mut dyn FnMut(),
) -> Result<bool, String> {
    let open = || apps().iter().any(|a| exe_matches(&a.name, name));
    if open() || winlist::refusal(name).is_some() {
        return Ok(false);
    }
    opening();
    launch(name).map_err(|e| format!("the app {name:?} {APP_NOT_STARTED}: {e}"))?;
    let start = std::time::Instant::now();
    loop {
        if open() {
            // Its window is there; give it a moment to draw its controls.
            std::thread::sleep(poll * 3);
            return Ok(true);
        }
        if start.elapsed() >= wait {
            return Err(format!(
                "the app {name:?} {APP_NOT_STARTED} within {} s",
                wait.as_secs()
            ));
        }
        std::thread::sleep(poll);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_map_to_the_client() {
        let a = args("اكتب مرحبا", "app", "notepad.exe", 0).unwrap();
        assert_eq!(
            (a.mode, a.private.as_deref(), a.text.as_deref()),
            (Mode::Background, Some("notepad"), Some("اكتب مرحبا"))
        );
        assert_eq!(a.seconds, seconds_for(DRIVE_TURNS), "sized for Drive's default turns");
        assert!(!a.yes, "the window asks; nothing is pre-accepted");
        assert_eq!(args("hi", "plan", "", 0).unwrap().mode, Mode::DryRun);
        assert_eq!(args("hi", "drive", "", 0).unwrap().mode, Mode::Drive);
        assert_eq!(
            args("hi", "drive", "msedge", 0).unwrap().private.as_deref(),
            Some("msedge")
        );
    }

    #[test]
    fn bad_input_is_refused_with_a_reason() {
        assert!(args("  ", "plan", "", 0).is_err());
        assert!(args("hi", "app", "", 0).unwrap_err().contains("app's name"));
        assert!(args("hi", "bogus", "", 0).is_err());
        assert!(args("hi", "app", "note&pad", 0).is_err());
    }

    #[test]
    fn more_turns_get_more_time_within_bounds() {
        assert_eq!(seconds_for(0), SECONDS);
        assert_eq!(seconds_for(6), SECONDS);
        assert_eq!(seconds_for(20), 600);
        assert_eq!(seconds_for(30), 900);
        assert_eq!(args("hi", "drive", "", 20).unwrap().seconds, 600);
    }

    #[test]
    fn app_names_are_program_names_only() {
        for ok in ["notepad", "msedge", "CalculatorApp", "WINWORD", "my-app_2"] {
            assert!(valid_app_name(ok).is_ok(), "{ok}");
        }
        let long = "x".repeat(65);
        for bad in [
            "",
            "..\\evil",
            "C:\\x.exe",
            "cmd /c del",
            "a&b",
            long.as_str(),
            ".hidden",
        ] {
            assert!(valid_app_name(bad).is_err(), "{bad}");
        }
    }

    fn app(name: &str) -> AppInfo {
        AppInfo {
            name: name.into(),
            title: String::new(),
            windows: 1,
        }
    }

    #[test]
    fn a_closed_app_is_opened_and_waited_for() {
        use std::cell::RefCell;
        use std::time::Duration;
        let launched = RefCell::new(Vec::new());
        let calls = RefCell::new(0);
        let apps = || {
            *calls.borrow_mut() += 1;
            if launched.borrow().is_empty() || *calls.borrow() < 4 {
                vec![app("explorer")]
            } else {
                vec![app("Notepad")]
            }
        };
        let launch = |n: &str| {
            launched.borrow_mut().push(n.to_string());
            Ok(())
        };
        let mut said = 0;
        let r = open_if_closed(
            "notepad",
            &apps,
            &launch,
            Duration::from_secs(5),
            Duration::from_millis(1),
            &mut || said += 1,
        );
        assert_eq!(r, Ok(true));
        assert_eq!((launched.borrow().as_slice(), said), (&["notepad".to_string()][..], 1));
    }

    #[test]
    fn an_open_app_is_used_as_it_is_and_a_slow_one_says_so() {
        use std::time::Duration;
        let never = |_: &str| -> Result<(), String> { panic!("already open") };
        let r = open_if_closed(
            "notepad.exe",
            &|| vec![app("notepad")],
            &never,
            Duration::ZERO,
            Duration::ZERO,
            &mut || {},
        );
        assert_eq!(r, Ok(false));
        let r = open_if_closed(
            "slowapp",
            &Vec::new,
            &|_| Ok(()),
            Duration::from_millis(20),
            Duration::from_millis(1),
            &mut || {},
        );
        let e = r.unwrap_err();
        assert!(e.starts_with("the app \"slowapp\" did not open"), "{e}");
        let r = open_if_closed(
            "nope",
            &Vec::new,
            &|n| Err(format!("Windows could not start {n:?}")),
            Duration::ZERO,
            Duration::ZERO,
            &mut || {},
        );
        assert!(r.unwrap_err().contains("Windows could not start"));
    }
}
