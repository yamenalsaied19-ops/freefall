//! The on-device speech model (Whisper turbo) for push to talk: what the
//! brain's `freefall speech-model status|install whisper:turbo` prints,
//! read into what Settings shows. Nothing is bundled: the user downloads it
//! with one click, once, and after that their voice never leaves the PC.

use serde::Serialize;

/// The model Settings offers.
pub const MODEL: &str = crate::settings::LOCAL_STT;

/// The model's state for the page.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum State {
    /// Not checked yet, or the check failed.
    Unknown,
    Missing,
    /// Downloading: 0.0 to 1.0.
    Downloading {
        progress: f64,
    },
    Ready,
    /// This brain cannot run it (its Python or speech runtime).
    Unavailable {
        why: String,
    },
    Failed {
        why: String,
    },
}

/// One line of `speech-model status`, for MODEL. None: a line about
/// another model, or nothing to change.
pub fn status_line(line: &str) -> Option<State> {
    let line = line.trim();
    match line {
        "unavailable" => {
            return Some(State::Unavailable {
                why: "this Freefall's speech runtime cannot run here".into(),
            });
        }
        "needs-runtime" => {
            return Some(State::Unavailable {
                why: "the on-device speech runtime is missing from this install".into(),
            });
        }
        _ => {}
    }
    let (spec, state) = line.split_once(' ')?;
    if spec != MODEL {
        return None;
    }
    match state.trim() {
        "ready" => Some(State::Ready),
        "missing" => Some(State::Missing),
        _ => None,
    }
}

/// One line of `speech-model install`.
pub fn install_line(line: &str) -> Option<State> {
    let line = line.trim();
    if let Some(p) = line.strip_prefix("progress ") {
        let progress = p.trim().parse::<f64>().ok()?.clamp(0.0, 1.0);
        return Some(State::Downloading { progress });
    }
    if line == "ready" {
        return Some(State::Ready);
    }
    line.strip_prefix("error ").map(|why| State::Failed {
        why: why.trim().chars().take(300).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_lines() {
        assert_eq!(status_line("whisper:turbo ready"), Some(State::Ready));
        assert_eq!(status_line("whisper:turbo missing\n"), Some(State::Missing));
        assert_eq!(status_line("parakeet:v3 ready"), None, "another model");
        assert!(matches!(status_line("needs-runtime"), Some(State::Unavailable { .. })));
        assert_eq!(status_line("garbage"), None);
    }

    #[test]
    fn install_lines() {
        assert_eq!(
            install_line("progress 0.42"),
            Some(State::Downloading { progress: 0.42 })
        );
        assert_eq!(install_line("progress 7"), Some(State::Downloading { progress: 1.0 }));
        assert_eq!(install_line("ready"), Some(State::Ready));
        assert_eq!(
            install_line("error no space left"),
            Some(State::Failed {
                why: "no space left".into()
            })
        );
        assert_eq!(install_line("progress x"), None);
    }

    #[test]
    fn the_page_gets_a_tagged_state() {
        let j = serde_json::to_string(&State::Downloading { progress: 0.5 }).unwrap();
        assert_eq!(j, r#"{"state":"downloading","progress":0.5}"#);
    }
}
