//! Client <-> brain wire contract, v1, shared by the Rust clients and the
//! Rust brain. The source of truth is `protocol/freefall-protocol.v1.json`;
//! `clients/core/tests/spec.rs` checks the client side of this file against
//! it and `clients/protocol/tests/spec.rs` the brain side ([`brain`]).
//!
//! The client payload types below are what the Windows and Linux clients
//! send (a subset of each schema). [`brain`] holds what the brain receives:
//! every field of every client-to-brain payload.

pub mod brain;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SESSION_PATH: &str = "/v1/session";
pub const DEFAULT_BRAIN_URL: &str = "ws://127.0.0.1:8765/v1/session";

pub mod ev {
    // client -> brain
    pub const SESSION_CREATE: &str = "session.create";
    pub const INPUT_TEXT_APPEND: &str = "input.text.append";
    pub const INPUT_AUDIO_END: &str = "input.audio.end";
    pub const COMMAND_RESULTS: &str = "computer.command.results";
    pub const INPUT_NACK: &str = "computer.input.nack";
    pub const TASK_ACTIVATE: &str = "task.activate";
    pub const TASK_DISMISS: &str = "task.dismiss";
    pub const TASK_FINISH: &str = "task.finish";
    pub const CONFIRM_REPLY: &str = "confirm.reply";
    pub const CLIENT_STATE: &str = "client.state";
    pub const FRAME_META: &str = "media.frame.meta";
    pub const LIVE_START: &str = "live.start";
    pub const LIVE_STOP: &str = "live.stop";
    pub const AX_RESULT: &str = "ax.result";
    pub const AX_ELEMENTS: &str = "ax.elements";
    /// macOS app companion events; this skeleton does not send them yet.
    pub const MEMORY_SET: &str = "memory.set";
    pub const ROUTINES_SET: &str = "routines.set";
    pub const ANSWER_INSERT: &str = "answer.insert";
    /// TODO(draw): drawing feedback (docs/draw.md); sent only by clients with
    /// the `draw` capability, which this client does not have yet.
    pub const DRAW_EVENT: &str = "draw.event";
    // brain -> client
    pub const SESSION_CREATED: &str = "session.created";
    pub const LABEL_UPDATED: &str = "computer.label.updated";
    pub const COMMANDS: &str = "computer.commands";
    pub const SAFETY_STARTED: &str = "computer.safety.started";
    pub const SAFETY_FINISHED: &str = "computer.safety.finished";
    pub const CONFIRM_REQUEST: &str = "confirm.request";
    pub const INK_DRAW: &str = "ink.draw";
    pub const SAY: &str = "say";
    pub const TASK_UPDATED: &str = "task.updated";
    pub const CLOCK_REPORT: &str = "clock.report";
    pub const ERROR: &str = "error";
    pub const LIVE_STATE: &str = "live.state";
    pub const LIVE_TRANSCRIPT: &str = "live.transcript";
    pub const LIVE_ACTIVITY: &str = "live.activity";
    pub const LIVE_USAGE: &str = "live.usage";
    pub const AX_QUERY: &str = "ax.query";
    /// Sent only to clients with the `progress` capability.
    pub const TASK_PROGRESS: &str = "task.progress";
    pub const TASK_CHECKLIST: &str = "task.checklist";
    pub const TASK_VERIFIED: &str = "task.verified";
    pub const MODEL_ACTIVE: &str = "model.active";
    pub const MODEL_SLOW: &str = "model.slow";
    /// The task pauses until its model is back (only with `MODEL_WAITING_CAPABILITY`).
    pub const MODEL_WAITING: &str = "model.waiting";
    /// The task waits for the user's next words (only with `STANDBY_CAPABILITY`).
    pub const TASK_STANDBY: &str = "task.standby";
    /// What the screen shows of a step (only with `CHECKED_CAPABILITY`).
    pub const STEP_CHECKED: &str = "step.checked";
    pub const TASK_WAITING: &str = "task.waiting";
    pub const TASK_ANSWER: &str = "task.answer";
    pub const OCR_REQUEST: &str = "ocr.request";
    /// One workbench step ran in the brain (only with `WORKBENCH_CAPABILITY`).
    pub const WORKBENCH_STEP: &str = "workbench.step";
    // client to brain (Pass C)
    pub const TASK_WAIT: &str = "task.wait";
    pub const INPUT_STEER: &str = "input.steer";
    pub const OCR_RESULT: &str = "ocr.result";
}

pub const CLIENT_TO_BRAIN: [&str; 22] = [
    ev::SESSION_CREATE,
    ev::INPUT_TEXT_APPEND,
    ev::INPUT_AUDIO_END,
    ev::COMMAND_RESULTS,
    ev::INPUT_NACK,
    ev::TASK_ACTIVATE,
    ev::TASK_DISMISS,
    ev::TASK_FINISH,
    ev::CONFIRM_REPLY,
    ev::CLIENT_STATE,
    ev::FRAME_META,
    ev::LIVE_START,
    ev::LIVE_STOP,
    ev::AX_RESULT,
    ev::AX_ELEMENTS,
    ev::MEMORY_SET,
    ev::ROUTINES_SET,
    ev::ANSWER_INSERT,
    ev::DRAW_EVENT,
    ev::TASK_WAIT,
    ev::OCR_RESULT,
    ev::INPUT_STEER,
];
pub const BRAIN_TO_CLIENT: [&str; 28] = [
    ev::SESSION_CREATED,
    ev::LABEL_UPDATED,
    ev::COMMANDS,
    ev::SAFETY_STARTED,
    ev::SAFETY_FINISHED,
    ev::CONFIRM_REQUEST,
    ev::INK_DRAW,
    ev::SAY,
    ev::TASK_UPDATED,
    ev::CLOCK_REPORT,
    ev::ERROR,
    ev::LIVE_STATE,
    ev::LIVE_TRANSCRIPT,
    ev::LIVE_ACTIVITY,
    ev::AX_QUERY,
    ev::TASK_PROGRESS,
    ev::TASK_CHECKLIST,
    ev::TASK_VERIFIED,
    ev::MODEL_ACTIVE,
    ev::MODEL_SLOW,
    ev::MODEL_WAITING,
    ev::TASK_STANDBY,
    ev::STEP_CHECKED,
    ev::TASK_WAITING,
    ev::TASK_ANSWER,
    ev::OCR_REQUEST,
    ev::LIVE_USAGE,
    ev::WORKBENCH_STEP,
];

/// Capabilities every client session sends; a Live session adds LIVE_CAPABILITIES.
pub const CAPABILITIES: [&str; 2] = ["ax.query", "ax.elements"];
/// A Live session: the brain may run Live (`live`) and send the agent's
/// voice as media kind 3 (`voice.out`).
pub const LIVE_CAPABILITIES: [&str; 2] = ["live", "voice.out"];

/// The client shows the brain's progress events (task.progress,
/// task.checklist, task.verified, model.active); a brain sends them only
/// to clients that say so.
pub const PROGRESS_CAPABILITY: &str = "progress";
/// The client shows that a task waits for its model (`model.waiting`) and
/// gives the task that time back.
pub const MODEL_WAITING_CAPABILITY: &str = "model.waiting";
/// The client can hold a task open until the user speaks (`task.standby`).
pub const STANDBY_CAPABILITY: &str = "task.standby";
/// The client shows what proves a step or the end of a task (`step.checked`).
pub const CHECKED_CAPABILITY: &str = "step.checked";
/// Drive on the whole screen: the client sends element tables of the window
/// in front (its control names and values, never a password field, nothing
/// off screen) and the names of the open apps.
pub const FRONT_CAPABILITY: &str = "ax.front";
/// The client draws workbench steps (`workbench.step`) and shows the
/// workbench question (confirm category `workbench`) in full.
pub const WORKBENCH_CAPABILITY: &str = "workbench";
/// The confirm.request category of the workbench's once-per-task question.
pub const WORKBENCH_CATEGORY: &str = "workbench";
/// The confirm.request category of a web action in Qudra's own Edge window
/// that submits, sends, pays or deletes (asked every time).
pub const WEB_SUBMIT_CATEGORY: &str = "web_submit";

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// Plan every event, post nothing. The default.
    #[default]
    DryRun,
    /// Act on the bound target app only, without the user's pointer.
    Background,
    /// Post real input; needs explicit drive consent.
    Drive,
    /// Explain, point and draw; never act. The client refuses every
    /// input-posting command itself, whatever the brain sends.
    Guide,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::DryRun => "dry-run",
            Mode::Background => "background",
            Mode::Drive => "drive",
            Mode::Guide => "guide",
        }
    }
    pub fn parse(s: &str) -> Option<Mode> {
        match s {
            "dry-run" => Some(Mode::DryRun),
            "background" => Some(Mode::Background),
            "drive" => Some(Mode::Drive),
            "guide" => Some(Mode::Guide),
            _ => None,
        }
    }
    /// Modes where nothing is ever posted to an app.
    pub fn posts_nothing(self) -> bool {
        matches!(self, Mode::DryRun | Mode::Guide)
    }
}

/// `platform` in session.create: which keyboard the planner writes for
/// (ctrl shortcuts on Windows and Linux, cmd on macOS).
pub const PLATFORMS: [&str; 3] = ["macos", "windows", "linux"];

/// The platform a client binary declares, from its name: "freefall-windows/…"
/// is windows, "freefall-linux/…" linux. Other names (tests) declare none and
/// the brain assumes macOS.
pub fn platform_of(client_name: &str) -> Option<&'static str> {
    let base = client_name.split('/').next().unwrap_or_default();
    match base {
        "freefall-windows" => Some("windows"),
        "freefall-linux" => Some("linux"),
        _ => None,
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Envelope {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default)]
    pub ts: f64,
    pub data: Value,
}

// ------------------------------------------------------------------ client -> brain

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct DisplayInfo {
    pub id: u32,
    pub width_pt: f64,
    pub height_pt: f64,
    pub scale: f64,
    pub origin: [f64; 2],
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct SessionCreate {
    pub client: String,
    pub displays: Vec<DisplayInfo>,
    pub modes: Vec<Mode>,
    pub mode: Mode,
    pub input_backend: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_app: Option<String>,
    pub capabilities: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drive_consent: Option<bool>,
    /// macos, windows or linux; absent: the brain assumes its own OS.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    /// The owner proof of a client whose launcher started the brain: a
    /// fresh nonce and HMAC-SHA256(token, "freefall owner app\n" + nonce).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_nonce: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_proof: Option<String>,
    /// The app's last few turns, oldest first (at most 5), for follow-ups.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent: Vec<RecentTurn>,
    /// A stronger planner (same service) allowed for this run, within the
    /// user's daily cap. None: never escalate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub escalate_to: Option<String>,
    /// wait_answer may ask the model to read a reply (consent, under the cap).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub vision_read: bool,
    /// What is left of today's cap (USD): the brain may add turns to finish
    /// an unfinished checklist only within it. None: no cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_usd: Option<f64>,
}

/// One earlier turn: what the user asked, and what Freefall answered or how
/// the task ended. Untrusted context for the planner.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct RecentTurn {
    pub user: String,
    pub assistant: String,
}

/// At most this many recent turns go with session.create.
pub const RECENT_TURNS: usize = 5;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct FrameMeta {
    pub seq: u32,
    pub width: u32,
    pub height: u32,
    pub display: u32,
    pub scale: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed_rect: Option<Vec<i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<[f64; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub windows: Option<u32>,
    /// When the pixels were captured (session clock, never after the frame's
    /// ts). The brain counts a frame captured after a command's `at` as
    /// showing it, even when the frame arrives before the acknowledgement.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub captured: Option<f64>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct CommandResult {
    pub cmd_id: String,
    pub ok: bool,
    pub at: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed: Option<Value>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct CommandResults {
    pub results: Vec<CommandResult>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum NackScope {
    UserInput,
    Escape,
    Permission,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct InputNack {
    pub scope: NackScope,
    pub cmd_ids: Vec<String>,
    pub released: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ConfirmReply {
    pub confirm_id: String,
    pub approved: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ClientState {
    pub held: Vec<String>,
    /// The target's name when it is frontmost, else null: never another app's name.
    pub frontmost_app: Option<String>,
    pub pointer: Point,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drive_consent: Option<bool>,
    /// The focused element (what Space or Return would press), for the
    /// brain's safety gate only: a name, never a value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ax_focus: Option<brain::AxFocus>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct AxElement {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub n: Option<u32>,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// `Some(false)` for a disabled element; omitted when enabled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Title and text of the dialog, sheet or alert the element sits in
    /// (`Delete "Report 12"? This cannot be undone.`), for the brain's
    /// safety gate; omitted outside a dialog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dialog: Option<String>,
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct AxElements {
    pub table: String,
    pub frame_seq: u32,
    pub frame: [u32; 2],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elements: Option<Vec<AxElement>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unchanged: Option<bool>,
    /// The window in front these elements belong to (`ax.front` only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<AxWindow>,
    /// The apps with an open window, topmost first (`ax.front` only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_apps: Option<Vec<OpenApp>>,
    /// Why the table is empty (`ax.front` only): a code and counts, no names.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

/// The window in front: its app and its title, both visible on the screen.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct AxWindow {
    pub app: String,
    pub title: String,
}

/// An app with an open window, by name only: a window that is not in front
/// never sends its title.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct OpenApp {
    pub app: String,
    pub front: bool,
    pub minimized: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct AxResult {
    pub query_id: String,
    pub app: Option<String>,
    pub elements: Vec<AxElement>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame: Option<[u32; 2]>,
}

// ------------------------------------------------------------------ brain -> client

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct SessionCreated {
    pub session: String,
    pub brain: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub decider: Option<String>,
    /// The brain's speech-to-text spec. Absent from older brains.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stt: Option<String>,
    /// Speech-to-text runs on this computer. Absent from older brains.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_local: Option<bool>,
    /// The brain's answer to the owner proof: HMAC-SHA256(token,
    /// "freefall owner brain\n" + nonce). Absent when no proof was asked or
    /// the brain holds no token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_proof: Option<String>,
    /// The engine's package version. Absent from older brains.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_version: Option<String>,
    /// Hash of the engine's Python package (`build_id.rs`): equal ids mean
    /// the same source. Absent from older brains.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_id: Option<String>,
    /// What this engine can do (`instant.ar`, `progress`, ...). Absent from older brains.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Vec<String>>,
    /// "dev" (the repo, installed in editable mode) or "installed".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_source: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct LabelUpdated {
    pub label: String,
    #[serde(default)]
    pub detail: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct Target {
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub display: Option<u32>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ElementRef {
    pub table: String,
    pub n: u32,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct WireCommand {
    pub cmd_id: String,
    pub line: String,
    #[serde(default)]
    pub seq: Option<u32>,
    #[serde(default)]
    pub frame_seq: Option<u32>,
    #[serde(default)]
    pub mode: Option<Mode>,
    #[serde(default)]
    pub target: Option<Target>,
    #[serde(default)]
    pub element: Option<ElementRef>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Commands {
    pub cmds: Vec<WireCommand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_seq: Option<u32>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ConfirmRequest {
    pub confirm_id: String,
    #[serde(default)]
    pub cmd_id: Option<String>,
    pub summary: String,
    pub countdown_s: f64,
    /// Why the brain asks: `unknown_focus`, `send` or `risk` (absent: risk).
    /// The app may pre-approve the first two at the user's choice, never risk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
}

/// `task.progress`: planner turn N of the run's limit.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct TaskProgress {
    pub turn: u32,
    pub max_turns: u32,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ChecklistItem {
    pub text: String,
    /// todo, doing or done.
    pub state: String,
}

/// `task.checklist`: the planner's living checklist, replaced whole.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct TaskChecklist {
    pub items: Vec<ChecklistItem>,
}

/// `task.verified`: how the end of a task was checked.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct TaskVerified {
    /// verified, unverified or unchecked.
    pub status: String,
    #[serde(default)]
    pub p: Option<f64>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<Evidence>,
}

/// What on the screen proves a step or a task, or what is missing. The client
/// words `code`; `name` and `value` are untrusted app text.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct Evidence {
    /// field, window, now, same, shows, page, seen or missing.
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

/// `step.checked`: what the next look at the screen shows of a step.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct StepChecked {
    pub cmd_id: String,
    pub ok: bool,
    pub evidence: Evidence,
}

/// `model.active`: which model plans, points or checks.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ModelActive {
    /// planner, pointer or checker.
    pub role: String,
    pub model: String,
}

/// `model.slow`: no first token from the planner for `waited_s` seconds.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ModelSlow {
    pub model: String,
    pub waited_s: f64,
}

/// `model.waiting`: the planner's model is out and the task pauses for
/// `wait_s` seconds (active), or the pause is over. `lost_s`: what the failed
/// call had already taken.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ModelWaiting {
    pub active: bool,
    pub wait_s: f64,
    /// busy, down or network.
    pub reason: String,
    pub lost_s: f64,
}

/// `task.standby`: the user ends this task, not the model. Its work is over
/// and it waits for their words (active), or they gave more work.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct TaskStandby {
    pub active: bool,
    #[serde(default)]
    pub result: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
}

/// `task.waiting`: "Waiting for <app>'s answer" (active), or the wait is over.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct TaskWaiting {
    pub app: String,
    pub max_wait_s: f64,
    pub keeps_left: u32,
    pub active: bool,
}

/// `task.answer`: another app's reply as read (uia, ocr or vision).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct TaskAnswer {
    pub text: String,
    pub source: String,
}

/// `workbench.step`: one workbench step ran in the brain (Python, a file, a
/// folder, a web fetch). Nothing was posted to the screen. Untrusted text.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct WorkbenchStep {
    pub verb: String,
    #[serde(default)]
    pub target: Option<String>,
    pub ok: bool,
    pub summary: String,
}

/// `ocr.request`: read the text in this JPEG with the OS's own OCR.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct OcrRequest {
    pub request_id: String,
    pub jpeg_b64: String,
    pub lang: String,
}

/// `input.steer`: words while something runs (a correction, or Live input).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct InputSteer {
    pub text: String,
}

/// `task.wait`: keep (one more period) or cancel, from the waiting card.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct TaskWait {
    pub action: String,
}

/// `ocr.result`: the text found, or why there is none.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct OcrResult {
    pub request_id: String,
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Say {
    pub text: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ErrorEvent {
    pub code: String,
    pub message: String,
    /// Push to talk only: the brain could not transcribe the recording, so a
    /// client may transcribe its own copy on device (the Mac app does).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speech_fallback: Option<bool>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct AxQuery {
    pub query_id: String,
    #[serde(default)]
    pub app: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct TaskUpdated {
    pub task_id: Value,
    pub state: String,
    pub title: String,
    /// Only on a finished task that called a model: what it spent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<TaskUsage>,
    /// Only on a finished task: answered | done_verified | sent_unconfirmed | not_confirmed |
    /// couldnt_finish (the brain's evidence.py).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
}

/// A task's model use (src/freefall/spend.py).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct TaskUsage {
    pub model: String,
    pub calls: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Reported by the service or estimated from a price list; None when no
    /// price is known (tokens only).
    pub cost_usd: Option<f64>,
    pub estimated: bool,
}

/// A decoded brain event. Events this skeleton does not act on stay `Other`.
#[derive(Debug, Clone, PartialEq)]
pub enum BrainEvent {
    SessionCreated(SessionCreated),
    Label(LabelUpdated),
    Commands(Commands),
    ConfirmRequest(ConfirmRequest),
    Say(Say),
    Error(ErrorEvent),
    AxQuery(AxQuery),
    TaskUpdated(TaskUpdated),
    TaskProgress(TaskProgress),
    TaskChecklist(TaskChecklist),
    TaskVerified(TaskVerified),
    ModelActive(ModelActive),
    ModelSlow(ModelSlow),
    ModelWaiting(ModelWaiting),
    TaskStandby(TaskStandby),
    StepChecked(StepChecked),
    LiveState(brain::LiveState),
    LiveTranscript(brain::LiveTranscript),
    LiveActivity(brain::LiveActivity),
    LiveUsage(brain::LiveUsage),
    TaskWaiting(TaskWaiting),
    TaskAnswer(TaskAnswer),
    OcrRequest(OcrRequest),
    WorkbenchStep(WorkbenchStep),
    /// The safety gate's verdict on one line (`computer.safety.finished`).
    SafetyFinished(brain::SafetyEvent),
    Other(String),
}

impl BrainEvent {
    pub fn parse(text: &str) -> Result<BrainEvent, String> {
        let env: Envelope = serde_json::from_str(text).map_err(|e| format!("bad envelope: {e}"))?;
        fn data<T: serde::de::DeserializeOwned>(env: &Envelope) -> Result<T, String> {
            serde_json::from_value(env.data.clone()).map_err(|e| format!("bad {} data: {e}", env.kind))
        }
        Ok(match env.kind.as_str() {
            ev::SESSION_CREATED => BrainEvent::SessionCreated(data(&env)?),
            ev::LABEL_UPDATED => BrainEvent::Label(data(&env)?),
            ev::COMMANDS => {
                let mut batch: Commands = data(&env)?;
                // As on Swift, the batch supplies only missing frame references.
                // The session still handles legacy seq and validates the mapping.
                if let Some(seq) = batch.frame_seq {
                    for cmd in &mut batch.cmds {
                        cmd.frame_seq.get_or_insert(seq);
                    }
                }
                BrainEvent::Commands(batch)
            }
            ev::CONFIRM_REQUEST => BrainEvent::ConfirmRequest(data(&env)?),
            ev::SAY => BrainEvent::Say(data(&env)?),
            ev::ERROR => BrainEvent::Error(data(&env)?),
            ev::AX_QUERY => BrainEvent::AxQuery(data(&env)?),
            ev::TASK_UPDATED => BrainEvent::TaskUpdated(data(&env)?),
            // Feedback only: a verdict this crate cannot read is ignored, never fatal.
            ev::SAFETY_FINISHED => match data(&env) {
                Ok(v) => BrainEvent::SafetyFinished(v),
                Err(_) => BrainEvent::Other(env.kind.clone()),
            },
            // Progress feedback: one this crate cannot read is ignored, never fatal.
            ev::TASK_PROGRESS => {
                data(&env).map_or_else(|_| BrainEvent::Other(env.kind.clone()), BrainEvent::TaskProgress)
            }
            ev::TASK_CHECKLIST => {
                data(&env).map_or_else(|_| BrainEvent::Other(env.kind.clone()), BrainEvent::TaskChecklist)
            }
            ev::TASK_VERIFIED => {
                data(&env).map_or_else(|_| BrainEvent::Other(env.kind.clone()), BrainEvent::TaskVerified)
            }
            ev::STEP_CHECKED => {
                data(&env).map_or_else(|_| BrainEvent::Other(env.kind.clone()), BrainEvent::StepChecked)
            }
            ev::MODEL_ACTIVE => {
                data(&env).map_or_else(|_| BrainEvent::Other(env.kind.clone()), BrainEvent::ModelActive)
            }
            // Pass C feedback: one this crate cannot read is ignored, never fatal.
            ev::MODEL_SLOW => data(&env).map_or_else(|_| BrainEvent::Other(env.kind.clone()), BrainEvent::ModelSlow),
            ev::MODEL_WAITING => {
                data(&env).map_or_else(|_| BrainEvent::Other(env.kind.clone()), BrainEvent::ModelWaiting)
            }
            ev::TASK_STANDBY => {
                data(&env).map_or_else(|_| BrainEvent::Other(env.kind.clone()), BrainEvent::TaskStandby)
            }
            ev::LIVE_STATE => data(&env).map_or_else(|_| BrainEvent::Other(env.kind.clone()), BrainEvent::LiveState),
            ev::LIVE_TRANSCRIPT => {
                data(&env).map_or_else(|_| BrainEvent::Other(env.kind.clone()), BrainEvent::LiveTranscript)
            }
            ev::LIVE_ACTIVITY => {
                data(&env).map_or_else(|_| BrainEvent::Other(env.kind.clone()), BrainEvent::LiveActivity)
            }
            ev::LIVE_USAGE => data(&env).map_or_else(|_| BrainEvent::Other(env.kind.clone()), BrainEvent::LiveUsage),
            ev::TASK_WAITING => {
                data(&env).map_or_else(|_| BrainEvent::Other(env.kind.clone()), BrainEvent::TaskWaiting)
            }
            ev::TASK_ANSWER => data(&env).map_or_else(|_| BrainEvent::Other(env.kind.clone()), BrainEvent::TaskAnswer),
            ev::OCR_REQUEST => data(&env).map_or_else(|_| BrainEvent::Other(env.kind.clone()), BrainEvent::OcrRequest),
            // Feedback only: one this crate cannot read is ignored, never fatal.
            ev::WORKBENCH_STEP => {
                data(&env).map_or_else(|_| BrainEvent::Other(env.kind.clone()), BrainEvent::WorkbenchStep)
            }
            other if BRAIN_TO_CLIENT.contains(&other) => BrainEvent::Other(other.to_string()),
            other => return Err(format!("unknown event {other}")),
        })
    }
}

/// One client envelope as JSON text.
pub fn encode(kind: &str, session: Option<&str>, ts: f64, id: u64, data: &impl Serialize) -> String {
    let env = Envelope {
        kind: kind.to_string(),
        id: Some(format!("evt_{id:016x}")),
        session: session.map(str::to_string),
        ts,
        data: serde_json::to_value(data).expect("payload serializes"),
    };
    serde_json::to_string(&env).expect("envelope serializes")
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_workbench_step_parses_and_a_bad_one_is_ignored() {
        let ok = r#"{"type":"workbench.step","id":"e","session":"s","ts":1,"data":{"verb":"run_python","target":null,"ok":true,"summary":"49.75"}}"#;
        match BrainEvent::parse(ok).unwrap() {
            BrainEvent::WorkbenchStep(w) => assert!(w.ok && w.verb == "run_python" && w.target.is_none()),
            e => panic!("{e:?}"),
        }
        let bad = r#"{"type":"workbench.step","id":"e","session":"s","ts":1,"data":{"verb":1}}"#;
        assert_eq!(
            BrainEvent::parse(bad).unwrap(),
            BrainEvent::Other("workbench.step".into())
        );
    }

    use super::*;

    #[test]
    fn modes_use_wire_names() {
        assert_eq!(serde_json::to_string(&Mode::DryRun).unwrap(), "\"dry-run\"");
        assert_eq!(Mode::parse("drive"), Some(Mode::Drive));
        assert_eq!(Mode::default(), Mode::DryRun);
        assert_eq!(serde_json::to_string(&Mode::Guide).unwrap(), "\"guide\"");
        assert_eq!(Mode::parse("guide"), Some(Mode::Guide));
        assert!(Mode::Guide.posts_nothing() && Mode::DryRun.posts_nothing() && !Mode::Background.posts_nothing());
    }

    #[test]
    fn platform_comes_from_the_client_binary() {
        assert_eq!(platform_of("freefall-windows/0.1"), Some("windows"));
        assert_eq!(platform_of("freefall-linux/0.1"), Some("linux"));
        assert_eq!(platform_of("freefall-test/0.1"), None);
        assert_eq!(platform_of("freefall-windows-evil/0.1"), None);
        assert!(PLATFORMS.contains(&"windows"));
    }

    #[test]
    fn parses_commands_and_rejects_unknown_events() {
        let text = r#"{"type":"computer.commands","id":"e","session":"s","ts":1,
            "data":{"cmds":[{"cmd_id":"c1","line":"click 10 20","seq":3,"frame_seq":3,"mode":"dry-run",
            "target":{"x":10,"y":20,"display":1}}]}}"#;
        match BrainEvent::parse(text).unwrap() {
            BrainEvent::Commands(c) => {
                assert_eq!(c.cmds[0].mode, Some(Mode::DryRun));
                assert_eq!(c.cmds[0].target.unwrap().display, Some(1));
            }
            other => panic!("{other:?}"),
        }
        assert!(BrainEvent::parse(r#"{"type":"nope","data":{}}"#).is_err());
        assert_eq!(
            BrainEvent::parse(r#"{"type":"clock.report","data":{"cmd_id":"c"}}"#).unwrap(),
            BrainEvent::Other("clock.report".into())
        );
    }
}
