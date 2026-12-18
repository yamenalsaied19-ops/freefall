//! One task from the window: the client arguments it runs with, and how each
//! output line of the run is shown.

use freefall_client_core::protocol::Mode;
use freefall_client_core::runner::{self, Args};

/// How long one task may run.
pub const SECONDS: u64 = 300;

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

/// The client arguments for one task.
pub fn args(text: &str, mode: &str, app: &str) -> Result<Args, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("type what Freefall should do".into());
    }
    let mode = client_mode(mode)?;
    let app = app.trim().trim_end_matches(".exe").trim();
    if mode == Mode::Background && app.is_empty() {
        return Err("\"In one app\" needs the app's name, for example notepad".into());
    }
    if !app.is_empty()
        && !app
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | ' '))
    {
        return Err("the app name is its program name, for example notepad or msedge".into());
    }
    let mut v = vec![
        "--text".to_string(),
        text.to_string(),
        "--mode".into(),
        mode.as_str().into(),
        "--seconds".into(),
        SECONDS.to_string(),
    ];
    if !app.is_empty() {
        v.push("--private".into());
        v.push(app.into());
    }
    runner::parse_args(&v)
}

/// How a line of the run is shown: the agent's replies as chat bubbles,
/// everything else as small status lines.
pub fn line_kind(line: &str) -> (&'static str, String) {
    if let Some(rest) = line.strip_prefix("say: ") {
        return ("say", rest.to_string());
    }
    if line.starts_with("stopped") {
        return ("stop", line.to_string());
    }
    if line.contains(" ok=true") || line.contains(" ok=false") {
        return ("result", line.to_string());
    }
    ("log", line.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_map_to_the_client() {
        let a = args("اكتب مرحبا", "app", "notepad.exe").unwrap();
        assert_eq!(
            (a.mode, a.private.as_deref(), a.text.as_deref()),
            (Mode::Background, Some("notepad"), Some("اكتب مرحبا"))
        );
        assert_eq!(a.seconds, SECONDS);
        assert!(!a.yes, "the window asks; nothing is pre-accepted");
        assert_eq!(args("hi", "plan", "").unwrap().mode, Mode::DryRun);
        assert_eq!(args("hi", "drive", "").unwrap().mode, Mode::Drive);
        assert_eq!(
            args("hi", "drive", "msedge").unwrap().private.as_deref(),
            Some("msedge")
        );
    }

    #[test]
    fn bad_input_is_refused_with_a_reason() {
        assert!(args("  ", "plan", "").is_err());
        assert!(args("hi", "app", "").unwrap_err().contains("app's name"));
        assert!(args("hi", "bogus", "").is_err());
        assert!(args("hi", "app", "note&pad").is_err());
    }

    #[test]
    fn lines_are_sorted_for_the_chat() {
        assert_eq!(line_kind("say: تم"), ("say", "تم".to_string()));
        assert_eq!(line_kind("stopped: Esc pressed twice").0, "stop");
        assert_eq!(line_kind("c1 ok=true ").0, "result");
        assert_eq!(line_kind("session s_1 with freefall/0.3").0, "log");
    }
}
