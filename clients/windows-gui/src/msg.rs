//! Messages between the chat page and the app. The page posts JSON with
//! `window.ipc.postMessage`; the app calls `window.ff(message)` in the page.

use serde::{Deserialize, Serialize};

use crate::timeline::Card;

/// From the page.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum FromUi {
    /// The page loaded: send it the settings.
    Ready,
    /// Run one task. `mode` is plan, app or drive; `app` names the program
    /// (required for app, optional for drive); `drive_ok` is the user's
    /// answer to the Drive dialog for this run.
    Run {
        text: String,
        mode: String,
        #[serde(default)]
        app: String,
        #[serde(default)]
        drive_ok: bool,
        /// Send the push to talk the app holds instead of `text`.
        #[serde(default)]
        spoken: bool,
        /// "provider:model" for this run only (a model problem card's
        /// Switch); never saved. None: the saved model.
        #[serde(default)]
        model: Option<String>,
    },
    /// The waiting card: Keep waiting (true) or Cancel (false).
    Wait { keep: bool },
    /// Live on (after the Drive dialog: drive_ok) or off.
    Live {
        on: bool,
        #[serde(default)]
        drive_ok: bool,
    },
    /// Live's microphone muted or not (Live stays on).
    LiveMute { muted: bool },
    /// Remove every Show me drawing from the screen.
    ClearDrawings,
    /// Typed while a task or Live runs: a correction the task follows
    /// without starting over, or words for the same Live session.
    Steer { text: String },
    /// Throw away the push to talk the app holds (the Drive dialog said no).
    DropSpeech,
    /// Bring the window up (a spoken Drive task needs the Drive dialog).
    Show,
    /// Check (false) or download (true) the on-device speech model.
    SpeechModel {
        #[serde(default)]
        install: bool,
    },
    /// The user's answer to an open question.
    Answer { id: u64, text: String },
    /// Save the model settings. An empty `key` keeps the stored key.
    SaveSettings {
        provider: String,
        model: String,
        #[serde(default)]
        key: String,
        /// 0 keeps the brain's default.
        #[serde(default)]
        max_turns: u32,
        /// Empty is Ctrl+Alt+Space.
        #[serde(default)]
        hotkey: String,
        #[serde(default)]
        always_on_top: bool,
        #[serde(default)]
        trust: crate::trust::Level,
        #[serde(default)]
        trusted_apps: Vec<String>,
        #[serde(default)]
        send_sites: Vec<String>,
        /// None (an older page) keeps what is saved.
        #[serde(default)]
        cursor_speed: Option<crate::settings::CursorSpeed>,
        #[serde(default)]
        sounds: Option<bool>,
        #[serde(default)]
        talk_key: Option<String>,
        #[serde(default)]
        voice_local: Option<bool>,
        #[serde(default)]
        island_idle: Option<crate::island_model::IdleMode>,
        #[serde(default)]
        daily_cap_usd: Option<f64>,
        #[serde(default)]
        show_aed: Option<bool>,
        #[serde(default)]
        debug_frames: Option<bool>,
        #[serde(default)]
        instant: Option<bool>,
        #[serde(default)]
        auto_model: Option<bool>,
    },
    /// Forget every receipt (History › Clear).
    ClearHistory,
    /// Open the log folder in Explorer (About › Diagnostics).
    OpenLogs,
    /// Remove the stored key of `provider`.
    ForgetKey { provider: String },
    /// Hide the window to the tray.
    Hide,
    /// Take back the session's leave to act: the next task asks again, and
    /// one that acts now stops.
    DriveRevoke,
    /// The Stop button: stop the running task as Esc twice does.
    Stop,
    /// List the apps "In one app" can use now.
    ListApps,
    /// Start an app by its program name (the picker's Open button).
    LaunchApp { name: String },
}

/// One app the picker offers.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AppInfo {
    pub name: String,
    pub title: String,
    pub windows: u32,
}

/// One model service the page offers.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProviderInfo {
    pub id: String,
    pub label: String,
    pub default_model: String,
    pub has_key: bool,
}

/// To the page.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ToUi {
    Settings {
        provider: String,
        model: String,
        providers: Vec<ProviderInfo>,
        drive_notice: String,
        /// Fast and Strong per service, with benchmark scores.
        presets: Vec<crate::presets::Preset>,
        max_turns: u32,
        max_turns_limit: u32,
        hotkey: String,
        always_on_top: bool,
        trust: crate::trust::Level,
        trusted_apps: Vec<String>,
        send_sites: Vec<String>,
        /// The built-in AI-chat sites Smart Auto may send to.
        ai_sites: Vec<String>,
        cursor_speed: crate::settings::CursorSpeed,
        sounds: bool,
        talk_key: String,
        /// The talk-key choices, in order.
        talk_keys: Vec<String>,
        voice_local: bool,
        island_idle: crate::island_model::IdleMode,
        daily_cap_usd: f64,
        show_aed: bool,
        debug_frames: bool,
        instant: bool,
        auto_model: bool,
        /// What push to talk uses now: "gemini" or "local".
        voice: String,
    },
    /// A line of the run. `kind`: say (the agent's reply), error, or raw
    /// (the end-of-run lines, shown only in the raw log).
    Line {
        kind: String,
        text: String,
    },
    /// A new planner turn: step `step` of at most `max`.
    Progress {
        step: u32,
        max: u32,
    },
    /// The planner's checklist (model text: the page shows it as text only).
    Checklist {
        items: Vec<freefall_client_core::activity::ChecklistEntry>,
    },
    /// How the end of the task was checked: verified, unverified, unchecked.
    Verified {
        status: String,
        /// What the model says it did: a claim unless verified.
        summary: Option<String>,
        /// What on the screen proves it, or what is missing.
        #[serde(skip_serializing_if = "Option::is_none")]
        evidence: Option<freefall_client_core::protocol::Evidence>,
    },
    /// What the next look at the screen shows of a step.
    StepChecked {
        cmd_id: String,
        ok: bool,
        evidence: freefall_client_core::protocol::Evidence,
    },
    /// The user allowed acting until the app closes (on), or took it back.
    DriveSession {
        on: bool,
    },
    /// The task's work is over and it waits for the user's words (active).
    Standby {
        active: bool,
        result: Option<String>,
        summary: Option<String>,
    },
    /// Which model plans, points or checks this task.
    Model {
        role: String,
        model: String,
    },
    /// One step of the task, as a card.
    Step {
        card: Card,
    },
    /// The safety gate's verdict on a step: allow, confirm or block.
    StepSafety {
        cmd_id: String,
        outcome: Option<String>,
        reason: Option<String>,
    },
    /// A step ran (ok) or did not (error says why).
    StepResult {
        cmd_id: String,
        ok: bool,
        error: Option<String>,
    },
    /// The brain's state (Thinking, Working, Waiting for you...).
    Status {
        label: String,
    },
    /// Something the page words itself: takeover, stopped_app, stopped_escape.
    Notice {
        kind: String,
    },
    /// The apps "In one app" can use now, topmost first.
    Apps {
        apps: Vec<AppInfo>,
    },
    /// The result of starting an app.
    Launched {
        name: String,
        ok: bool,
        error: Option<String>,
    },
    /// A question the run waits on. `kind`: confirm (a risky step) or
    /// consent (sharing the screen). `seconds`: when it denies by itself.
    Ask {
        id: u64,
        kind: String,
        text: String,
        seconds: u64,
        /// Offer "Allow for this task" (answered as `task`).
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        task: bool,
    },
    /// A confirmation the user's trust settings answered yes to, and why.
    AutoAllowed {
        summary: String,
        allowed: crate::trust::Allowed,
    },
    /// The question is over (answered, timed out or the run ended).
    AskClosed {
        id: u64,
    },
    /// A task started or ended; `drive`: it runs in Drive mode (the pill).
    Busy {
        busy: bool,
        drive: bool,
    },
    /// The window became the Drive pill, or full again.
    Layout {
        pill: bool,
    },
    /// Whether the hotkey is registered; the error says why not.
    Hotkey {
        combo: String,
        ok: bool,
        error: Option<String>,
        /// The default was taken, so this is a fallback: tell the user once.
        taken: Option<String>,
    },
    /// Hold-to-talk is recording (true) or stopped (false).
    Listening {
        on: bool,
    },
    /// A push to talk is ready: send it like a typed request, with `spoken`.
    Spoken,
    /// What the brain heard in a push to talk (the user's words).
    Heard {
        text: String,
    },
    /// The on-device speech model's state.
    SpeechModel(crate::voice::State),
    /// The engine check at start (`engine.rs` in core): ok, or the
    /// sentence that says what does not match and how to fix it.
    Engine {
        ok: bool,
        text: String,
    },
    /// Today's spend against the cap (ledger.rs).
    Budget(crate::ledger::Budget),
    /// A task just ended: its receipt (newest first in History).
    Receipt(crate::ledger::Receipt),
    /// Every kept receipt, newest first.
    History {
        receipts: Vec<crate::ledger::Receipt>,
    },
    /// The model is out: the task pauses and asks again in `wait_s` seconds
    /// (active), or goes on. `reason`: busy, down or network.
    ModelWaiting {
        active: bool,
        wait_s: f64,
        reason: String,
    },
    /// A stored key or a model that does not work (the check at start).
    /// `state`: refused, no_model, limited or unreachable.
    KeyProblem {
        service: String,
        model: String,
        state: String,
    },
    /// "Waiting for <app>'s answer" (active), or the wait is over.
    Waiting {
        app: String,
        max_wait_s: f64,
        keeps_left: u32,
        active: bool,
    },
    /// Another app's reply as read: uia, ocr or vision.
    Answer {
        text: String,
        source: String,
    },
    /// A workbench step ran in the brain (Python, a file, a folder, a fetch):
    /// drawn as a card with ok or failed and one short line. Untrusted text.
    WorkStep {
        verb: String,
        target: Option<String>,
        ok: bool,
        summary: String,
        /// Plan only: a step that was written down and never run.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        planned: bool,
    },
    /// A model problem in one sentence, and the one action: switch to
    /// `switch_to` ("provider:model", `switch_label`) for this task, or
    /// open Settings › Models when there is none.
    ModelProblem {
        kind: String,
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        switch_to: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        switch_label: Option<String>,
    },
    /// Live's state: off, starting, listening, speaking, acting or waiting
    /// (a confirmation is up); `notice`: why it ended, or a device change.
    Live {
        state: String,
        muted: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        notice: Option<String>,
    },
    /// How many Show me drawings are on screen (the drawer's Clear button).
    Drawings {
        count: usize,
    },
    /// A Steer reached the running task or Live (accepted), or nothing
    /// was running (the page then sends it as a new task).
    Steered {
        accepted: bool,
        text: String,
    },
    /// Live's microphone muted or unmuted.
    LiveMuted {
        muted: bool,
    },
    /// What Live heard the user say, or what the agent said.
    LiveHeard {
        user: bool,
        text: String,
        is_final: bool,
    },
    /// About › Diagnostics.
    About {
        version: String,
        build_id: String,
        engine: String,
        log: String,
    },
    Done {
        ok: bool,
        /// How it ended, from the brain's evidence: answered, done_verified,
        /// sent_unconfirmed, not_confirmed or couldnt_finish. None from an older brain.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<String>,
        /// One short line (English); the page prefers its own words for `code`.
        error: Option<String>,
        /// The page's sentence for this failure (`e_<code>`), if it has one.
        #[serde(skip_serializing_if = "Option::is_none")]
        code: Option<&'static str>,
        /// The app the sentence names.
        #[serde(skip_serializing_if = "Option::is_none")]
        arg: Option<String>,
    },
    Saved {
        ok: bool,
        error: Option<String>,
    },
}

/// The script that hands `m` to the page.
pub fn script(m: &ToUi) -> String {
    let json = serde_json::to_string(m).expect("UI messages serialize");
    format!("window.ff && window.ff({json});")
}

/// The page's message, or an error for anything else.
pub fn parse(body: &str) -> Result<FromUi, String> {
    serde_json::from_str(body).map_err(|e| format!("bad message from the page: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_messages_parse() {
        assert_eq!(parse(r#"{"t":"ready"}"#).unwrap(), FromUi::Ready);
        assert_eq!(
            parse(r#"{"t":"run","text":"افتح المفكرة","mode":"app","app":"notepad"}"#).unwrap(),
            FromUi::Run {
                text: "افتح المفكرة".into(),
                mode: "app".into(),
                app: "notepad".into(),
                drive_ok: false,
                spoken: false,
                model: None
            }
        );
        assert_eq!(
            parse(r#"{"t":"wait","keep":false}"#).unwrap(),
            FromUi::Wait { keep: false }
        );
        assert!(matches!(
            parse(r#"{"t":"run","text":"x","mode":"plan","model":"gemini:gemini-3.1-flash-lite"}"#).unwrap(),
            FromUi::Run { model: Some(m), .. } if m == "gemini:gemini-3.1-flash-lite"
        ));
        assert_eq!(
            parse(r#"{"t":"answer","id":7,"text":"y"}"#).unwrap(),
            FromUi::Answer {
                id: 7,
                text: "y".into()
            }
        );
        assert_eq!(parse(r#"{"t":"stop"}"#).unwrap(), FromUi::Stop);
        assert_eq!(parse(r#"{"t":"clear_drawings"}"#).unwrap(), FromUi::ClearDrawings);
        assert_eq!(
            parse(r#"{"t":"steer","text":"use the blue one"}"#).unwrap(),
            FromUi::Steer {
                text: "use the blue one".into()
            }
        );
        assert!(parse(r#"{"t":"rm -rf"}"#).is_err());
        assert!(parse("not json").is_err());
    }

    #[test]
    fn scripts_carry_arabic_and_quotes_as_data() {
        let s = script(&ToUi::Line {
            kind: "say".into(),
            text: "تم \"الحفظ\" </script> \u{2028}".into(),
        });
        assert!(s.starts_with("window.ff && window.ff({"));
        assert!(s.contains(r#"\"الحفظ\""#), "{s}");
        let json = s.trim_start_matches("window.ff && window.ff(").trim_end_matches(");");
        let v: serde_json::Value = serde_json::from_str(json).unwrap();
        assert_eq!(v["t"], "line");
    }
}
