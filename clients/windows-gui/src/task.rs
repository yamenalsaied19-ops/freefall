//! One task from the window: the client arguments it runs with.

use freefall_client_core::protocol::Mode;
use freefall_client_core::runner::{self, Args};

/// How long one task may run with the brain's default turn limit.
pub const SECONDS: u64 = 300;

/// How long a task may run with `max_turns` (0: the default): about 30 s
/// a turn, never less than the default nor more than 15 minutes.
pub fn seconds_for(max_turns: u32) -> u64 {
    (u64::from(max_turns) * 30).clamp(SECONDS, 900)
}

/// The window's three modes and what each means for the client.
pub fn client_mode(mode: &str) -> Result<Mode, String> {
    match mode {
        // Plan only: shows what it would do, touches nothing.
        "plan" => Ok(Mode::DryRun),
        // Acts inside one app through UI Automation; the pointer never moves.
        "app" => Ok(Mode::Background),
        // Real mouse and keyboard, after the Drive dialog.
        "drive" => Ok(Mode::Drive),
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
        return Err("type what Freefall should do".into());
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
        seconds_for(max_turns).to_string(),
    ];
    if !app.is_empty() {
        v.push("--private".into());
        v.push(app.into());
    }
    runner::parse_args(&v)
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
        assert_eq!(a.seconds, SECONDS);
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
}
