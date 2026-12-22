//! The live action timeline: each step the brain asks for becomes a card
//! (what kind of action, on what, with what text or keys), with its safety
//! verdict and result as they arrive, and a step counter. OS-neutral and
//! tested on any OS; the page draws and localizes the cards.
//!
//! Typed text is shown shortened, and as dots when it goes into a field
//! named like a password, PIN or code (the client never lists secure
//! fields, so the name of the field just clicked or the step's own element
//! is what is known). Nothing here is written to disk.

use freefall_client_core::activity::{Activity, Step, StopSource};
use freefall_client_core::lines::{self, Button, Line};
use freefall_client_core::protocol::Mode;
use serde::Serialize;

use crate::msg::ToUi;

/// Typed text longer than this is cut, with an ellipsis.
pub const TEXT_CHARS: usize = 60;
/// A done or note card shows its words up to this long (the answer itself).
pub const SAID_CHARS: usize = 400;

/// One step, ready to draw. `verb` is a key the page translates.
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct Card {
    pub cmd_id: String,
    pub verb: &'static str,
    /// The element's role (button, edit...), for element steps.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// The element's name, for element steps.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Typed text, shortened; dots when masked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Keys, joined with + (`ctrl+s`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keys: Option<String>,
    /// Scroll direction: up, down, left or right.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dir: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ms: Option<u64>,
    /// Screen point in frame pixels, for steps without an element.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<[i64; 2]>,
    /// App or folder for `open`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open: Option<String>,
    pub masked: bool,
    /// Steps that act on nothing (note, done...): shown small.
    pub quiet: bool,
    /// The line as the brain sent it, for the raw view.
    pub raw: String,
}

/// Names that mark a field whose text is a secret.
pub fn is_secret_name(name: &str) -> bool {
    let n = name.to_lowercase();
    [
        "password",
        "passcode",
        "passwort",
        "mot de passe",
        "contraseña",
        "pin",
        "otp",
        "one-time",
        "verification code",
        "security code",
        "cvv",
        "cvc",
        "كلمة المرور",
        "كلمة السر",
        "رمز التحقق",
        "الرمز السري",
    ]
    .iter()
    .any(|w| {
        if w.len() <= 3 {
            // Short words only as whole words: "pin" but not "spinner".
            n.split(|c: char| !c.is_alphanumeric()).any(|part| part == *w)
        } else {
            n.contains(w)
        }
    })
}

fn shorten(text: &str) -> String {
    shorten_to(text, TEXT_CHARS)
}

fn shorten_to(text: &str, n: usize) -> String {
    let mut out: String = text.chars().take(n).collect();
    if text.chars().count() > n {
        out.push('…');
    }
    out
}

fn dots(text: &str) -> String {
    "•".repeat(text.chars().count().clamp(4, 12))
}

/// The card for one step. `secret_focus`: the field that has focus was
/// named like a password field.
pub fn card(step: &Step, secret_focus: bool) -> Card {
    let mut c = Card {
        cmd_id: step.cmd_id.clone(),
        verb: "other",
        role: step.element.as_ref().map(|e| e.role.clone()),
        name: step.element.as_ref().and_then(|e| e.name.clone()),
        text: None,
        keys: None,
        dir: None,
        ms: None,
        at: None,
        open: None,
        masked: false,
        quiet: false,
        raw: step.line.clone(),
    };
    let element_secret = c.name.as_deref().is_some_and(is_secret_name);
    let typed = |c: &mut Card, text: &str, secret: bool| {
        c.masked = secret;
        c.text = Some(if secret { dots(text) } else { shorten(text) });
    };
    match lines::parse(&step.line) {
        Ok(Line::Move { x, y }) => {
            c.verb = "move";
            c.at = Some([x, y]);
        }
        Ok(Line::Click { x, y, button, count }) => {
            c.verb = match (button, count) {
                (Button::Right, _) => "right_click",
                (_, n) if n >= 2 => "double_click",
                _ => "click",
            };
            c.at = Some([x, y]);
        }
        Ok(Line::Double { x, y }) => {
            c.verb = "double_click";
            c.at = Some([x, y]);
        }
        Ok(Line::Drag { x1, y1, .. }) => {
            c.verb = "drag";
            c.at = Some([x1, y1]);
        }
        Ok(Line::Scroll { x, y, dx, dy }) => {
            c.verb = "scroll";
            c.at = Some([x, y]);
            c.dir = Some(match (dx.signum(), dy.signum()) {
                (_, 1) => "down",
                (_, -1) => "up",
                (1, _) => "right",
                _ => "left",
            });
        }
        Ok(Line::Type { text }) => {
            c.verb = "type";
            typed(&mut c, &text, secret_focus);
        }
        Ok(Line::TypeElement { text, .. }) => {
            c.verb = "type";
            typed(&mut c, &text, element_secret || secret_focus);
        }
        Ok(Line::Press { keys }) => {
            c.verb = "press";
            c.keys = Some(keys.join("+"));
        }
        Ok(Line::PressElement { .. }) => c.verb = "click",
        Ok(Line::FocusElement { .. }) => c.verb = "focus",
        Ok(Line::Hold { key }) => {
            c.verb = "hold";
            c.keys = Some(key);
        }
        Ok(Line::Release { key }) => {
            c.verb = "release";
            c.keys = Some(key);
        }
        Ok(Line::Wait { ms }) => {
            c.verb = "wait";
            c.ms = Some(ms);
            c.quiet = true;
        }
        Ok(Line::Open { target }) => {
            c.verb = "open";
            c.open = Some(target);
        }
        Ok(Line::NoInput { verb }) => {
            // The card says what kind of line it was, with its words: a done
            // shows the summary (the answer), not an empty "Note".
            c.verb = match verb.as_str() {
                "done" => "done",
                "say" => "say",
                "task" => "task",
                "inspect" => "inspect",
                "point" => "point",
                _ => "note",
            };
            c.quiet = true;
            if matches!(c.verb, "done" | "note") {
                // (a say is already its own chat bubble: its card stays short)
                c.text = lines::said_text(&step.line)
                    .filter(|t| !t.trim().is_empty())
                    .map(|t| shorten_to(&t, SAID_CHARS));
            }
        }
        Err(_) => {}
    }
    c
}

/// The turn limits when the user set none: Drive's as the app sets it
/// (FREEFALL_DRIVE_MAX_TURNS), the others the brain's DEFAULT_MAX_TURNS.
pub fn default_max_turns(mode: Mode) -> u32 {
    if mode == Mode::Drive {
        crate::task::DRIVE_TURNS
    } else {
        6
    }
}

/// One task's timeline: the step count and which field has focus.
pub struct Timeline {
    step: u32,
    max: u32,
    /// The brain sends its own turn count (task.progress): batches no longer count.
    brain_counts: bool,
    /// The field last clicked or focused was named like a password field.
    secret_focus: bool,
    /// A push to talk: the first task title is what the brain heard.
    awaiting_words: bool,
    /// A done is the model's claim: its card waits here for the verdict
    /// (task.verified shows the words with it, once).
    held_done: Option<Card>,
    /// Steps whose text is hidden: what the screen shows of them stays hidden too.
    masked: std::collections::HashSet<String>,
}

impl Timeline {
    pub fn new(max_turns: u32) -> Self {
        Timeline {
            brain_counts: false,
            step: 0,
            max: max_turns,
            secret_focus: false,
            awaiting_words: false,
            held_done: None,
            masked: Default::default(),
        }
    }

    /// This task was spoken: say what the brain heard once it starts.
    pub fn await_words(&mut self) {
        self.awaiting_words = true;
    }

    /// What the page gets for one activity.
    pub fn on(&mut self, a: &Activity) -> Vec<ToUi> {
        match a {
            Activity::Batch { steps } => {
                // One batch per planner turn: the step counter, unless the
                // brain counts its turns itself (task.progress).
                let mut out = Vec::new();
                if !self.brain_counts {
                    self.step += 1;
                    out.push(ToUi::Progress {
                        step: self.step,
                        max: self.max.max(self.step),
                    });
                }
                for s in steps {
                    let card = card(s, self.secret_focus);
                    if card.masked {
                        self.masked.insert(card.cmd_id.clone());
                    }
                    if matches!(card.verb, "click" | "double_click" | "focus") {
                        // A new field may have focus now.
                        self.secret_focus = card.name.as_deref().is_some_and(is_secret_name);
                    }
                    if card.verb == "done" {
                        self.held_done = Some(card);
                    } else {
                        self.held_done = None; // it went on: that done was refused
                        out.push(ToUi::Step { card });
                    }
                }
                out
            }
            Activity::Safety {
                cmd_id,
                outcome,
                reason,
            } => vec![ToUi::StepSafety {
                cmd_id: cmd_id.clone(),
                outcome: outcome.map(|o| {
                    serde_json::to_value(o)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_string))
                        .unwrap_or_default()
                }),
                reason: reason.clone(),
            }],
            Activity::Result { cmd_id, ok, error } => vec![ToUi::StepResult {
                cmd_id: cmd_id.clone(),
                ok: *ok,
                error: error.clone(),
            }],
            Activity::Label { label } => vec![ToUi::Status { label: label.clone() }],
            Activity::Say { text } => vec![ToUi::Line {
                kind: "say".into(),
                text: text.clone(),
            }],
            Activity::Takeover { .. } => vec![ToUi::Notice {
                kind: "takeover".into(),
            }],
            Activity::Stopped { by } => vec![ToUi::Notice {
                kind: match by {
                    StopSource::App => "stopped_app",
                    StopSource::Escape => "stopped_escape",
                }
                .into(),
            }],
            // The verdict says it, not an error line.
            Activity::BrainError { code, .. } if code == "unverified" => Vec::new(),
            Activity::BrainError { message, .. } => vec![ToUi::Line {
                kind: "error".into(),
                text: crate::brand::rename(message),
            }],
            // Questions are shown by the window's dialog; task states are not news.
            Activity::Turn { turn, max_turns } => {
                self.brain_counts = true;
                self.step = *turn;
                self.max = (*max_turns).max(*turn);
                vec![ToUi::Progress {
                    step: self.step,
                    max: self.max,
                }]
            }
            Activity::Checklist { items } => vec![ToUi::Checklist { items: items.clone() }],
            Activity::Workbench {
                verb,
                target,
                ok,
                summary,
            } => vec![ToUi::WorkStep {
                verb: verb.clone(),
                target: target.clone(),
                ok: *ok,
                summary: summary.clone(),
                planned: false, // the controller knows the mode
            }],
            Activity::Checked { cmd_id, ok, evidence } => {
                let mut evidence = evidence.clone();
                if self.masked.contains(cmd_id) {
                    evidence.value = None; // a secret stays hidden here too
                }
                vec![ToUi::StepChecked {
                    cmd_id: cmd_id.clone(),
                    ok: *ok,
                    evidence,
                }]
            }
            Activity::Verified {
                status,
                summary,
                evidence,
            } => {
                let held = self.held_done.take().and_then(|c| c.text);
                vec![ToUi::Verified {
                    status: status.clone(),
                    summary: summary.clone().filter(|s| !s.trim().is_empty() && s != "done").or(held),
                    evidence: evidence.clone(),
                }]
            }
            Activity::Standby {
                active,
                result,
                summary,
            } => {
                self.held_done = None;
                vec![ToUi::Standby {
                    active: *active,
                    result: result.clone(),
                    summary: summary.clone(),
                }]
            }
            // No verdict came (Guide, or an older brain): the words as they were.
            Activity::Outcome { result } if result != "couldnt_finish" => {
                self.held_done.take().map(|card| ToUi::Step { card }).into_iter().collect()
            }
            Activity::Model { role, model } => vec![ToUi::Model {
                role: role.clone(),
                model: model.clone(),
            }],
            Activity::Task { title, .. } if self.awaiting_words && !title.trim().is_empty() => {
                self.awaiting_words = false;
                vec![ToUi::Heard { text: title.clone() }]
            }
            // Spend goes to the ledger (the controller), not to a card.
            Activity::Question { .. }
            | Activity::Answered { .. }
            | Activity::Task { .. }
            | Activity::Spent(_)
            | Activity::Outcome { .. }
            // The controller sends these (they need the settings and keys).
            | Activity::Waiting { .. }
            | Activity::Answer { .. }
            | Activity::ModelSlow { .. }
            | Activity::ModelWaiting { .. }
            // Live: the controller sends these to the island and the drawer.
            | Activity::Live { .. }
            | Activity::LiveHeard { .. }
            | Activity::LiveTalk { .. }
            | Activity::LiveSpent { .. } => {
                Vec::new()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use freefall_client_core::activity::StepElement;
    use freefall_client_core::protocol::brain::SafetyOutcome;

    fn step(id: &str, line: &str, el: Option<(&str, &str)>) -> Step {
        Step {
            cmd_id: id.into(),
            line: line.into(),
            element: el.map(|(role, name)| StepElement {
                role: role.into(),
                name: Some(name.into()),
            }),
        }
    }

    #[test]
    fn a_done_card_shows_its_words_not_an_empty_note() {
        let c = card(&step("c1", r#"done "Saved result.txt (49.75)""#, None), false);
        assert_eq!((c.verb, c.text.as_deref()), ("done", Some("Saved result.txt (49.75)")));
        let n = card(&step("c2", r#"note "total 49.75""#, None), false);
        assert_eq!((n.verb, n.text.as_deref()), ("note", Some("total 49.75")));
        let s = card(&step("c3", r#"say "hi""#, None), false);
        assert_eq!((s.verb, s.text), ("say", None), "a say is its own chat bubble");
        let arabic = "تم حساب المجموع (49.75) وحفظ النتيجة في ملف result.txt";
        let a = card(&step("c4", &format!("done \"{arabic}\""), None), false);
        assert_eq!(a.text.as_deref(), Some(arabic));
        let long = "x".repeat(SAID_CHARS + 50);
        let l = card(&step("c5", &format!("done \"{long}\""), None), false);
        assert_eq!(l.text.unwrap().chars().count(), SAID_CHARS + 1, "cut, with an ellipsis");
    }

    #[test]
    fn a_workbench_step_becomes_a_work_card() {
        let mut t = Timeline::new(10);
        let out = t.on(&Activity::Workbench {
            verb: "write_file".into(),
            target: Some("result.txt".into()),
            ok: true,
            summary: "wrote result.txt (5 bytes)".into(),
        });
        assert_eq!(
            out,
            [ToUi::WorkStep {
                verb: "write_file".into(),
                target: Some("result.txt".into()),
                ok: true,
                summary: "wrote result.txt (5 bytes)".into(),
                planned: false,
            }]
        );
    }

    #[test]
    fn a_spoken_task_says_what_was_heard_once() {
        let mut t = Timeline::new(10);
        let task = |title: &str| Activity::Task {
            state: "running".into(),
            title: title.into(),
        };
        assert!(
            t.on(&task("فتح كروم")).is_empty(),
            "typed: the user's words are already shown"
        );
        t.await_words();
        assert!(t.on(&task("  ")).is_empty());
        assert_eq!(
            t.on(&task("افتح كروم")),
            vec![ToUi::Heard {
                text: "افتح كروم".into()
            }]
        );
        assert!(t.on(&task("افتح كروم")).is_empty(), "once");
    }

    #[test]
    fn cards_say_what_each_step_does() {
        let c = card(&step("c1", "press #2", Some(("button", "Send"))), false);
        assert_eq!(
            (c.verb, c.role.as_deref(), c.name.as_deref()),
            ("click", Some("button"), Some("Send"))
        );
        let c = card(&step("c2", "click 512 300", None), false);
        assert_eq!((c.verb, c.at), ("click", Some([512, 300])));
        let c = card(&step("c3", "press ctrl+s", None), false);
        assert_eq!((c.verb, c.keys.as_deref()), ("press", Some("ctrl+s")));
        let c = card(&step("c4", "type \"Hello from Freefall\"", None), false);
        assert_eq!(
            (c.verb, c.text.as_deref(), c.masked),
            ("type", Some("Hello from Freefall"), false)
        );
        let c = card(&step("c5", "scroll 10 10 0 3", None), false);
        assert_eq!((c.verb, c.dir), ("scroll", Some("down")));
        let c = card(&step("c6", "wait 500", None), false);
        assert!(c.quiet && c.ms == Some(500));
        let c = card(&step("c7", "open \"notepad\"", None), false);
        assert_eq!((c.verb, c.open.as_deref()), ("open", Some("notepad")));
        let c = card(&step("c8", "not a line", None), false);
        assert_eq!((c.verb, c.raw.as_str()), ("other", "not a line"));
    }

    #[test]
    fn long_text_is_cut_and_secrets_are_dots() {
        let long = "x".repeat(100);
        let c = card(&step("c1", &format!("type \"{long}\""), None), false);
        assert_eq!(c.text.as_deref().unwrap().chars().count(), TEXT_CHARS + 1);
        let c = card(&step("c2", "type #3 \"hunter2\"", Some(("edit", "Password"))), false);
        assert!(c.masked);
        assert_eq!(c.text.as_deref(), Some("•••••••"));
        assert!(!c.raw.is_empty(), "the raw view is the user's own toggle");
        let c = card(&step("c3", "type \"1234\"", None), true);
        assert!(c.masked, "typed into a field that was named like a PIN field");
    }

    #[test]
    fn secret_names_in_english_and_arabic_but_not_lookalikes() {
        for n in [
            "Password",
            "Enter PIN",
            "One-time code",
            "كلمة المرور",
            "Security code (CVV)",
        ] {
            assert!(is_secret_name(n), "{n}");
        }
        for n in ["Spinner", "Pinned tabs", "Search", "Subject"] {
            assert!(!is_secret_name(n), "{n}");
        }
    }

    #[test]
    fn the_timeline_counts_turns_and_follows_focus() {
        let mut t = Timeline::new(10);
        let out = t.on(&Activity::Batch {
            steps: vec![
                step("c1", "press #1", Some(("edit", "Password"))),
                step("c2", "type \"hunter2\"", None),
            ],
        });
        assert_eq!(out[0], ToUi::Progress { step: 1, max: 10 });
        let ToUi::Step { card } = &out[2] else { panic!() };
        assert!(card.masked, "typing after clicking the password field");
        let out = t.on(&Activity::Batch {
            steps: vec![
                step("c3", "press #2", Some(("edit", "Subject"))),
                step("c4", "type \"hi\"", None),
            ],
        });
        assert_eq!(out[0], ToUi::Progress { step: 2, max: 10 });
        let ToUi::Step { card } = &out[2] else { panic!() };
        assert!(!card.masked && card.text.as_deref() == Some("hi"));
    }

    #[test]
    fn a_count_past_the_limit_raises_the_shown_limit() {
        let mut t = Timeline::new(1);
        t.on(&Activity::Batch { steps: vec![] });
        let out = t.on(&Activity::Batch { steps: vec![] });
        assert_eq!(out[0], ToUi::Progress { step: 2, max: 2 });
    }

    #[test]
    fn results_verdicts_and_stops_reach_the_page() {
        let mut t = Timeline::new(6);
        assert_eq!(
            t.on(&Activity::Safety {
                cmd_id: "c1".into(),
                outcome: Some(SafetyOutcome::Confirm),
                reason: Some("the focused element is unknown".into()),
            }),
            [ToUi::StepSafety {
                cmd_id: "c1".into(),
                outcome: Some("confirm".into()),
                reason: Some("the focused element is unknown".into()),
            }]
        );
        assert_eq!(
            t.on(&Activity::Stopped { by: StopSource::App }),
            [ToUi::Notice {
                kind: "stopped_app".into()
            }]
        );
        assert!(
            t.on(&Activity::Answered {
                summary: "x".into(),
                approved: false
            })
            .is_empty()
        );
    }

    #[test]
    fn the_brains_turn_count_wins_over_counting_batches() {
        let mut t = Timeline::new(10);
        assert_eq!(
            t.on(&Activity::Turn { turn: 1, max_turns: 24 }),
            [ToUi::Progress { step: 1, max: 24 }]
        );
        let out = t.on(&Activity::Batch { steps: vec![] });
        assert!(out.is_empty(), "no second count for the same turn: {out:?}");
        assert_eq!(
            t.on(&Activity::Turn { turn: 2, max_turns: 24 }),
            [ToUi::Progress { step: 2, max: 24 }]
        );
    }

    #[test]
    fn a_done_waits_for_its_verdict_and_is_told_once() {
        let done = |text: &str| Activity::Batch {
            steps: vec![Step {
                cmd_id: "c1".into(),
                line: format!("done \"{text}\""),
                element: None,
            }],
        };
        let shown = |v: &[ToUi]| v.iter().filter(|m| matches!(m, ToUi::Step { .. })).count();
        let mut t = Timeline::new(6);
        assert_eq!(shown(&t.on(&done("I opened the chat"))), 0, "a claim is not news");
        assert_eq!(
            t.on(&Activity::Verified {
                status: "unverified".into(),
                summary: None,
                evidence: None,
            }),
            [ToUi::Verified {
                status: "unverified".into(),
                summary: Some("I opened the chat".into()),
                evidence: None,
            }]
        );
        let end = |r: &str| Activity::Outcome { result: r.into() };
        assert_eq!(shown(&t.on(&end("not_confirmed"))), 0, "once");
        // No verdict (Guide): the words as they were. A failure never shows them.
        t.on(&done("It is blue"));
        assert_eq!(shown(&t.on(&end("answered"))), 1);
        t.on(&done("I opened it"));
        assert_eq!(shown(&t.on(&end("couldnt_finish"))), 0);
        let unverified = Activity::BrainError {
            code: "unverified".into(),
            message: "Not confirmed".into(),
        };
        assert!(t.on(&unverified).is_empty(), "no red error for it");
    }

    #[test]
    fn checklist_verification_and_model_reach_the_page() {
        use freefall_client_core::activity::ChecklistEntry;
        let mut t = Timeline::new(6);
        let items = vec![ChecklistEntry {
            text: "Open Chrome".into(),
            state: "done".into(),
        }];
        assert_eq!(
            t.on(&Activity::Checklist { items: items.clone() }),
            [ToUi::Checklist { items }]
        );
        assert_eq!(
            t.on(&Activity::Verified {
                status: "verified".into(),
                summary: Some("Opened Chrome".into()),
                evidence: None,
            }),
            [ToUi::Verified {
                status: "verified".into(),
                summary: Some("Opened Chrome".into()),
                evidence: None,
            }]
        );
        assert_eq!(
            t.on(&Activity::Model {
                role: "planner".into(),
                model: "x".into()
            }),
            [ToUi::Model {
                role: "planner".into(),
                model: "x".into()
            }]
        );
    }
}
