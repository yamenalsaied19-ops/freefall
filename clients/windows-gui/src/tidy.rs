//! Errors as the window shows them: one short line the page says in the
//! user's language, with the technical detail (window lists, the brain's
//! output) kept for the collapsible raw log.

/// What the page shows for a failed task.
#[derive(Debug, Clone, PartialEq)]
pub struct Tidy {
    /// One line, in English, for when the page has no words of its own.
    pub short: String,
    /// The page's own sentence for this failure (`e_<code>` in the page).
    pub code: Option<&'static str>,
    /// The app name the sentence names.
    pub arg: Option<String>,
    /// The whole error, for the raw log, when it says more than `short`.
    pub raw: Option<String>,
}

/// Said when the brain died during a task.
pub const ENGINE_STOPPED: &str = "the engine stopped during the task; Qudra is starting it again";
/// Said when an app did not open in time.
pub const APP_NOT_STARTED: &str = "did not open";

fn quoted(s: &str) -> Option<String> {
    let start = s.find('"')? + 1;
    let end = start + s[start..].find('"')?;
    Some(s[start..end].to_string())
}

pub fn tidy(error: &str) -> Tidy {
    let first = error.lines().next().unwrap_or("").trim().to_string();
    let (code, arg) = if first.starts_with("no visible window of an app named") {
        (Some("app_missing"), quoted(&first))
    } else if first.contains(APP_NOT_STARTED) && first.starts_with("the app ") {
        (Some("app_not_started"), quoted(&first))
    } else if first.starts_with(ENGINE_STOPPED) {
        (Some("engine_stopped"), None)
    } else if first.starts_with("cannot reach the brain") {
        (Some("engine_unreachable"), None)
    } else if first.starts_with("the brain exited")
        || first.starts_with("the brain did not listen")
        || first.starts_with("cannot start the bundled brain")
    {
        (Some("engine_failed"), None)
    } else {
        (None, None)
    };
    // The no-window report lists every window after a period; keep its first sentence.
    let short = match code {
        Some("app_missing") => first.split(". ").next().unwrap_or(&first).to_string(),
        Some(_) => first
            .split(". ")
            .next()
            .unwrap_or(&first)
            .trim_end_matches('.')
            .to_string(),
        None => first.clone(),
    };
    let raw = (error.trim() != short).then(|| error.to_string());
    let short = crate::brand::rename(&short);
    Tidy { short, code, arg, raw }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_app_is_one_line_and_the_window_list_goes_to_the_raw_log() {
        let mut e = String::from(
            "no visible window of an app named \"Notepad\"; start it first. Windows considered (titles can name your files; edit them before sharing this):",
        );
        for i in 0..25 {
            e.push_str(&format!(
                "\n  \"\" explorer.exe pid {i}: cloaked (another desktop, or a suspended Store app)"
            ));
        }
        let t = tidy(&e);
        assert_eq!(t.code, Some("app_missing"));
        assert_eq!(t.arg.as_deref(), Some("Notepad"));
        assert!(!t.short.contains('\n') && !t.short.contains("explorer"), "{}", t.short);
        assert!(t.raw.unwrap().contains("explorer.exe pid 24"));
    }

    #[test]
    fn engine_failures_are_named_and_the_brains_output_is_kept() {
        let t = tidy("cannot reach the brain: connection refused (os error 10061)\nStart the brain first: …");
        assert_eq!(t.code, Some("engine_unreachable"));
        let t = tidy("the brain exited (exit code 1) before it listened on 127.0.0.1:8765. Its output:\nbrain: boom");
        assert_eq!(t.code, Some("engine_failed"));
        assert!(t.raw.unwrap().contains("brain: boom"));
        assert_eq!(tidy(ENGINE_STOPPED).code, Some("engine_stopped"));
        let t = tidy("the app \"CalculatorApp\" did not open within 8 s");
        assert_eq!(
            (t.code, t.arg.as_deref()),
            (Some("app_not_started"), Some("CalculatorApp"))
        );
    }

    #[test]
    fn other_errors_pass_through() {
        let t = tidy("Add your OpenRouter API key in Settings first.");
        assert_eq!(t.code, None);
        assert_eq!(t.short, "Add your OpenRouter API key in Settings first.");
        assert_eq!(t.raw, None);
    }
}
