//! One client session with the brain: send frames and element tables, run the
//! brain's commands through the mode gate, answer confirmations and queries.
//!
//! Defaults are the safe ones: dry-run mode (plan, post nothing), full-screen
//! capture unless the user picks Private mode, confirmations denied by a
//! client without UI, Esc twice stops everything.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};

use crate::activity::{
    AIM_LEAD, Activity, ActivitySink, Aim, AimSink, Aiming, BeforeInput, ChecklistEntry, Step, StepElement, StopHandle,
    StopSource,
};
use crate::backend::{AxAction, Backends, FrontWindow};
use crate::lines::{self, Line};
use crate::media::{self, MediaKind};

/// Samples per audio frame of a push to talk: 100 ms at 24 kHz.
pub const SPEECH_CHUNK: usize = 2400;
use crate::owner;
use crate::plan::{self, Mapping};
use crate::privacy::{self, CaptureScope, FrameGuard, TargetBinding};
use crate::protocol::*;
use crate::safety::{self, ConfirmPolicy, Decision, InputArbiter, UserEvent};
use crate::transport::{Incoming, Transport};

/// How often the focus is read for client.state.
const STATE_EVERY: Duration = Duration::from_millis(500);
/// An unchanged client.state is still sent this often (the brain trusts a
/// focus report only once it arrived a moment after the last focus move).
const STATE_HEARTBEAT: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// `client` in session.create, e.g. "freefall-windows/0.2".
    pub client_name: String,
    pub mode: Mode,
    pub scope: CaptureScope,
    pub drive_consent: bool,
    pub confirm: ConfirmPolicy,
    /// `platform` in session.create (macos, windows, linux): the brain plans
    /// ctrl shortcuts on Windows and Linux. From the client name by default.
    pub platform: Option<String>,
    /// The token the launcher started the brain with. Set: `start` sends
    /// the owner proof and fails unless the brain proves the same token, so
    /// nothing is captured for a program that only holds the port.
    pub owner_token: Option<String>,
    /// Earlier turns for follow-ups (`recent` in session.create).
    pub recent: Vec<crate::protocol::RecentTurn>,
    /// A stronger planner the brain may switch to once (`escalate_to`).
    pub escalate_to: Option<String>,
    /// wait_answer may ask the model to read a reply (`vision_read`).
    pub vision_read: bool,
    /// What is left of today's cap (`budget_usd`); None: no cap.
    pub budget_usd: Option<f64>,
    /// A Live session: capabilities `live` and `voice.out` (live.rs).
    pub live: bool,
}

impl ClientConfig {
    pub fn new(client_name: &str) -> Self {
        ClientConfig {
            client_name: client_name.to_string(),
            mode: Mode::DryRun,
            scope: CaptureScope::FullScreen { display: 1 },
            drive_consent: false,
            confirm: ConfirmPolicy::Deny,
            platform: platform_of(client_name).map(str::to_string),
            owner_token: None,
            recent: Vec::new(),
            escalate_to: None,
            vision_read: false,
            budget_usd: None,
            live: false,
        }
    }
}

/// `start` with an owner token, when the brain did not prove it holds it.
pub const NOT_OURS: &str = "brain not verified: the program at the brain's address did not prove it is the brain \
     this launch started, so nothing was sent. Another program may hold the port; close Freefall and start it again";

/// The brain's close reason when it serves only the app that started it
/// (in the brain's server/__init__.py).
const OWNER_ONLY_REASON: &str = "serves only the app that started it";

/// Said instead of a bare close when another Freefall's brain holds the port.
pub const ANOTHER_FREEFALL: &str = "another Freefall is running, and its brain serves only the Freefall that started it, \
     so this run sent nothing. Close that Freefall first (on Windows, the \"Freefall brain\" window on the taskbar), \
     then start Freefall again";

fn closed(reason: Option<String>) -> String {
    match reason {
        Some(r) => format!("brain closed the session: {r}"),
        None => "brain closed the session".into(),
    }
}

/// A session refused because another Freefall started the brain gets the
/// plain words; any other error stays as it is.
fn another_freefall(error: String) -> String {
    if error.contains(OWNER_ONLY_REASON) {
        ANOTHER_FREEFALL.into()
    } else {
        error
    }
}

/// Drains the user's input since the last call (the OS monitor).
pub type UserMonitor = Box<dyn FnMut() -> Vec<UserEvent>>;

/// Asks the user about one `confirm.request` (send, delete, pay, ...) and
/// returns true only for an explicit yes. It must give up (false) by the
/// request's `countdown_s`, because the brain denies on its own after that.
pub type Confirmer = Box<dyn FnMut(&ConfirmRequest) -> bool>;

const KEEP_FRAMES: usize = 16;
const KEEP_TABLES: usize = 8;

const POINTER_REFUSAL_HINT: &str =
    "Background pointer input refused. Check that the requested point is inside the target window and unobstructed.";
const KEYBOARD_REFUSAL_HINT: &str = "Background keyboard/text input refused. Check that the target window is still open and the intended field is selected.";

struct InputRefusal {
    cmd_id: String,
    hint: &'static str,
}

/// Only attribute refusals when the plan identifies exactly one input family.
fn refusal_hint(events: &[plan::PlannedEvent]) -> Option<&'static str> {
    let (mut pointer, mut keys) = (false, false);
    for e in events {
        match e {
            plan::PlannedEvent::MouseMove { .. }
            | plan::PlannedEvent::MouseDown { .. }
            | plan::PlannedEvent::MouseUp { .. }
            | plan::PlannedEvent::Scroll { .. } => pointer = true,
            plan::PlannedEvent::KeyDown { .. }
            | plan::PlannedEvent::KeyUp { .. }
            | plan::PlannedEvent::Unicode { .. } => keys = true,
            plan::PlannedEvent::Sleep { .. } => {}
        }
    }
    match (pointer, keys) {
        (true, false) => Some(POINTER_REFUSAL_HINT),
        (false, true) => Some(KEYBOARD_REFUSAL_HINT),
        _ => None,
    }
}

/// A page of Windows Settings (`ms-settings:display`): its name only, and
/// never one of the few that start something (`...-action`).
pub fn is_settings_page(target: &str) -> bool {
    target.trim().strip_prefix("ms-settings:").is_some_and(|page| {
        page.len() <= 64
            && !page.ends_with("-action")
            && page
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    })
}

/// A folder by its full path on a drive (`C:\\Users\\me\\Reports`), with either
/// slash. Never a network path, a relative part, or a shell object's name. The
/// client still checks that it is a folder before it opens it.
pub fn is_folder_path(target: &str) -> bool {
    let t = target.trim();
    let b = t.as_bytes();
    // The name of something that runs is refused even before the disk is asked.
    const RUNS: [&str; 12] = [
        ".exe", ".com", ".bat", ".cmd", ".ps1", ".vbs", ".js", ".msi", ".scr", ".lnk", ".url", ".cpl",
    ];
    let name = t.trim_end_matches(['\\', '/', '.', ' ']).to_ascii_lowercase();
    b.len() >= 3
        && !RUNS.iter().any(|ext| name.ends_with(ext))
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && matches!(b[2], b'\\' | b'/')
        && t.chars().count() <= 200
        && !t.split(['\\', '/']).any(|part| part == ".." || part == ".")
        && !t[2..].chars().any(|c| c.is_control() || ":*?\"<>|{}%".contains(c))
        && !t[3..].starts_with(['\\', '/'])
}

/// The user's own folders by name, in English and Arabic.
pub fn known_folder(target: &str) -> Option<&'static str> {
    Some(match target.trim().to_lowercase().as_str() {
        "downloads" | "التنزيلات" => "downloads",
        "documents" | "المستندات" => "documents",
        "desktop" | "سطح المكتب" => "desktop",
        "pictures" | "الصور" => "pictures",
        "music" | "الموسيقى" => "music",
        "videos" | "الفيديو" | "الفيديوهات" => "videos",
        _ => return None,
    })
}

/// What `open` may start: an https address (the brain checked it), a page of
/// Windows Settings, a folder, or a plain program name (`chrome`, `notepad`): letters, digits, spaces, dot,
/// dash, underscore; at most 64; no path, no leading dot, no `..`. Never a
/// path, a file, a command line or another scheme.
pub fn open_target_ok(target: &str) -> bool {
    let t = target.trim();
    if let Some(rest) = t.strip_prefix("https://") {
        return !rest.is_empty()
            && t.len() <= 2048
            && !t.chars().any(|c| c.is_whitespace() || c.is_control() || c == '"');
    }
    if is_settings_page(t) || is_folder_path(t) {
        return true;
    }
    !t.is_empty()
        && t.len() <= 64
        && !t.starts_with('.')
        && !t.contains("..")
        && t.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '.' | '-' | '_' | '+' | '(' | ')' | '&' | '\''))
}

type Table = (String, Vec<AxElement>, Option<FrontWindow>);
/// What a table is compared with to say `unchanged`.
type TableKey = (Vec<AxElement>, [u32; 2], Option<FrontWindow>, Vec<OpenApp>);

/// A window that failed to answer this often in a row (a hung app) is not
/// read for a while: every try holds up the screen and the stop keys.
const FRONT_TRIES: u32 = 2;
const FRONT_REST: Duration = Duration::from_secs(30);
/// How long a field gets to take the focus before text is typed into it.
const FOCUS_SETTLE: Duration = Duration::from_millis(60);

pub struct Client<T: Transport> {
    pub cfg: ClientConfig,
    t: T,
    b: Backends,
    started: Instant,
    ids: u64,
    /// Sequence of Live microphone frames (media kind 2).
    audio_seq: u32,
    pub session: Option<String>,
    seq: u32,
    frames: VecDeque<(u32, Mapping)>,
    guard: FrameGuard,
    /// The tables sent, each with the window it was read from (Drive on the
    /// whole screen) or None (the bound target).
    tables: VecDeque<Table>,
    last_table: Option<TableKey>,
    /// Reads of a window that failed in a row, and when to read it again.
    front_failed: (i64, u32),
    front_after: Option<Instant>,
    /// Why the window in front gave no controls last time (logged on change).
    last_why: Option<String>,
    table_serial: u32,
    arbiter: InputArbiter,
    /// Commands not finished yet, the running one first.
    queue: VecDeque<WireCommand>,
    /// When the `wait` at the front of the queue is over.
    wake: Option<Instant>,
    /// Results not sent yet.
    finished: Vec<CommandResult>,
    stopped: bool,
    /// Who stopped the task, once it is stopped.
    stopped_by: Option<StopSource>,
    /// What kind of user input made the last interrupt, for the log.
    taken_by: String,
    /// The app's Stop: checked with the user's input, acted on as Esc twice.
    stop: StopHandle,
    /// Live activity for a UI (the Windows app's timeline); local only.
    activity: Option<ActivitySink>,
    /// Told where Drive input will point, just before it goes out.
    before_input: Option<BeforeInput>,
    /// The app's aim ring, and the step whose aim is showing.
    aim: Option<AimSink>,
    /// "Show me": the app's overlay for draw lines (capability `draw`).
    draw: Option<crate::draw::DrawSink>,
    /// Plays the Live agent's voice (media kind 3) and drops it on barge-in.
    voice: Option<crate::live::VoiceSink>,
    /// live.state off: why Live ended (live.rs ends its loop on it).
    pub live_end: Option<crate::live::LiveEnd>,
    aimed: Option<String>,
    /// Drive's gliding cursor, in ms (0: the pointer jumps, as before).
    glide_ms: u64,
    /// The last command that ran (client.state `ax_focus.after_cmd`).
    last_ran: Option<String>,
    /// When focus was last read, and the last client.state sent.
    state_checked: Option<Instant>,
    state_sent: Option<(String, Instant)>,
    /// The OS user-input monitor (low-level hooks on Windows), polled between
    /// brain messages and before every command, so takeover and Esc twice
    /// fire while a batch runs.
    monitor: Option<UserMonitor>,
    /// Answers confirmations under `ConfirmPolicy::Ask`.
    confirmer: Option<Confirmer>,
    /// Local-only notes (never sent to the brain or a model).
    pub log: Vec<String>,
    pub said: Vec<String>,
    pub labels: Vec<String>,
    pub results: Vec<CommandResult>,
    /// Local Windows diagnostics, kept separate from the session log and wire results.
    refusals: Vec<InputRefusal>,
}

impl<T: Transport> Client<T> {
    pub fn new(cfg: ClientConfig, t: T, b: Backends) -> Self {
        let guard = FrameGuard::new(&cfg.scope);
        Client {
            cfg,
            t,
            b,
            started: Instant::now(),
            ids: 0,
            session: None,
            seq: 0,
            frames: VecDeque::new(),
            guard,
            tables: VecDeque::new(),
            last_table: None,
            front_failed: (0, 0),
            front_after: None,
            last_why: None,
            table_serial: 0,
            arbiter: InputArbiter::new(),
            queue: VecDeque::new(),
            wake: None,
            finished: Vec::new(),
            stopped: false,
            stopped_by: None,
            taken_by: String::new(),
            stop: StopHandle::new(),
            activity: None,
            before_input: None,
            aim: None,
            draw: None,
            audio_seq: 0,
            voice: None,
            live_end: None,
            aimed: None,
            last_ran: None,
            glide_ms: 0,
            state_checked: None,
            state_sent: None,
            monitor: None,
            confirmer: None,
            log: Vec::new(),
            said: Vec::new(),
            labels: Vec::new(),
            results: Vec::new(),
            refusals: Vec::new(),
        }
    }

    pub fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    pub fn stopped(&self) -> bool {
        self.stopped
    }

    /// Who stopped the task (Esc twice or the app), once it is stopped.
    pub fn stopped_by(&self) -> Option<StopSource> {
        self.stopped_by
    }

    /// Stop the task as Esc twice does. Thread-safe through `stop_handle`;
    /// takes effect at the session's next check.
    pub fn request_stop(&self) {
        self.stop.request_stop();
    }

    /// A handle another thread (the app's Stop button) can stop this session with.
    pub fn stop_handle(&self) -> StopHandle {
        self.stop.clone()
    }

    /// Use `stop` as this session's Stop (the app makes it before the run).
    pub fn set_stop_handle(&mut self, stop: StopHandle) {
        self.stop = stop;
    }

    /// Where live activity goes; without a sink nothing is reported.
    pub fn set_activity(&mut self, sink: ActivitySink) {
        self.activity = Some(sink);
    }

    /// The overlay that shows the brain's draw lines (arrows, circles,
    /// notes). With it the session says it draws (capability `draw`).
    pub fn set_draw(&mut self, sink: crate::draw::DrawSink) {
        self.draw = Some(sink);
    }

    /// Who is told where Drive input will point before it goes out.
    /// Show where each pointer or element step acts, [`AIM_LEAD`] before it does.
    pub fn set_aim(&mut self, sink: AimSink) {
        self.aim = Some(sink);
    }

    /// Where `c` will act, in global coordinates: the element's frame for an
    /// element line, else the last point the pointer moves to. None for keys,
    /// waits, dry-run and Guide (nothing acts), and anything that would fail
    /// anyway (running it reports why).
    fn aim_for(&self, c: &WireCommand) -> Option<Aiming> {
        let at = self.aim_point(c)?;
        let line = lines::parse(&c.line).ok()?;
        let verb = match &line {
            Line::Click {
                button: lines::Button::Right,
                ..
            } => "right",
            Line::Click { count: 2.., .. } => "double",
            Line::Click { .. } | Line::PressElement { .. } => "click",
            Line::Double { .. } => "double",
            Line::Drag { .. } => "drag",
            Line::Scroll { .. } => "scroll",
            Line::TypeElement { .. } | Line::Type { .. } => "type",
            Line::FocusElement { .. } => "focus",
            _ => "move",
        };
        let name = c
            .element
            .as_ref()
            .and_then(|r| self.step_element(r))
            .and_then(|e| e.name)
            .map(|n| n.chars().take(60).collect());
        Some(Aiming { at, verb, name })
    }

    fn aim_point(&self, c: &WireCommand) -> Option<Aim> {
        if !matches!(self.cfg.mode, Mode::Drive | Mode::Background) || self.stopped {
            return None;
        }
        let line = lines::parse(&c.line).ok()?;
        if !line.posts_input() || matches!(line, Line::Open { .. } | Line::Release { .. }) {
            return None;
        }
        if line.is_element() {
            let r = c.element.as_ref()?;
            let (_, table, _) = self.tables.iter().find(|(t, ..)| *t == r.table)?;
            let el = table.iter().find(|e| e.n == Some(r.n))?;
            let m = self.frames.back()?.1;
            let (sx, sy) = (m.region[2] / f64::from(m.frame[0]), m.region[3] / f64::from(m.frame[1]));
            return Some(Aim::Rect {
                x: m.region[0] + el.x as f64 * sx,
                y: m.region[1] + el.y as f64 * sy,
                w: el.w as f64 * sx,
                h: el.h as f64 * sy,
            });
        }
        let seq = c.frame_seq.or(c.seq)?;
        let mapping = self.frames.iter().find(|(s, _)| *s == seq)?.1;
        plan::plan(&line, &mapping).ok()?.iter().rev().find_map(|e| match e {
            plan::PlannedEvent::MouseMove { x, y } => Some(Aim::Point { x: *x, y: *y }),
            _ => None,
        })
    }

    /// Drive's gliding cursor: about `ms` per pointer jump (capped at plan::MAX_GLIDE_MS).
    pub fn set_glide_ms(&mut self, ms: u64) {
        self.glide_ms = ms;
    }

    pub fn set_before_input(&mut self, hook: BeforeInput) {
        self.before_input = Some(hook);
    }

    fn report(&mut self, a: Activity) {
        if let Some(sink) = self.activity.as_mut() {
            sink(&a);
        }
    }

    /// The element a step refers to, from a table this client sent (for the
    /// timeline only; running the step re-reads it).
    fn step_element(&self, r: &ElementRef) -> Option<StepElement> {
        let (_, table, _) = self.tables.iter().find(|(t, ..)| *t == r.table)?;
        let el = table.iter().find(|e| e.n == Some(r.n))?;
        let name = [&el.title, &el.label, &el.placeholder]
            .into_iter()
            .flatten()
            .find(|s| !s.trim().is_empty())
            .cloned();
        Some(StepElement {
            role: el.role.clone(),
            name,
        })
    }

    /// The app asked to stop: act as Esc twice, once. True when it did.
    fn app_stop(&mut self) -> Result<bool, String> {
        if self.stopped || !self.stop.is_requested() {
            return Ok(false);
        }
        self.stopped_by = Some(StopSource::App);
        self.apply_decision(Decision::KillAll)?;
        Ok(true)
    }

    fn send(&mut self, kind: &str, data: &impl Serialize) -> Result<(), String> {
        self.ids += 1;
        let text = encode(kind, self.session.as_deref(), self.now(), self.ids, data);
        self.t.send_text(text)
    }

    fn binding(&self) -> Option<TargetBinding> {
        self.cfg.scope.binding()
    }

    /// Drive on the whole screen (a task, not Live), with the user's Drive
    /// consent: element tables of the window in front.
    fn front_tables(&self) -> bool {
        self.cfg.mode == Mode::Drive
            && self.cfg.drive_consent
            && !self.cfg.live
            && matches!(self.cfg.scope, CaptureScope::FullScreen { .. })
            && self.b.ax.reads_front()
    }

    /// Send `session.create` and wait for `session.created`.
    pub fn start(&mut self, timeout: Duration) -> Result<SessionCreated, String> {
        let mut modes = vec![Mode::DryRun];
        if self.cfg.mode != Mode::DryRun {
            modes.push(self.cfg.mode);
        }
        let target_app = match &self.cfg.scope {
            CaptureScope::Private { name, .. } => Some(name.clone()),
            CaptureScope::FullScreen { .. } => None,
        };
        let mut capabilities = vec![
            CAPABILITIES[0].to_string(),
            PROGRESS_CAPABILITY.to_string(),
            WORKBENCH_CAPABILITY.to_string(), // workbench.step and the workbench question
            MODEL_WAITING_CAPABILITY.to_string(),
            STANDBY_CAPABILITY.to_string(),
            CHECKED_CAPABILITY.to_string(),
        ];
        if target_app.is_some() {
            capabilities.push(CAPABILITIES[1].to_string()); // element tables need a bound target
        }
        if self.front_tables() {
            capabilities.push(CAPABILITIES[1].to_string());
            capabilities.push(FRONT_CAPABILITY.to_string());
        }
        if self.b.ax.has_ocr() {
            capabilities.push("ocr".to_string()); // wait_answer reads a reply with Windows OCR
        }
        if self.cfg.live {
            capabilities.extend(LIVE_CAPABILITIES.iter().map(|c| c.to_string()));
        }
        if self.draw.is_some() {
            capabilities.push("draw".to_string()); // never draw.visible: the overlay is not captured
        }
        // The brain uses the first display until the frame metadata arrives.
        let mut displays = self.b.capture.displays();
        if self.cfg.platform.as_deref() == Some("windows")
            && let CaptureScope::Private { display, .. } = self.cfg.scope
            && let Some(index) = displays.iter().position(|d| d.id == display)
        {
            displays[..=index].rotate_right(1);
        }
        let mut create = SessionCreate {
            client: self.cfg.client_name.clone(),
            displays,
            modes,
            mode: self.cfg.mode,
            input_backend: if self.cfg.mode.posts_nothing() {
                "dry-run".into()
            } else {
                self.b.input.name().into()
            },
            target_app,
            capabilities,
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
            platform: self.cfg.platform.clone(),
            owner_nonce: None,
            owner_proof: None,
            recent: self
                .cfg
                .recent
                .iter()
                .rev()
                .take(crate::protocol::RECENT_TURNS)
                .rev()
                .cloned()
                .collect(),
            escalate_to: self.cfg.escalate_to.clone(),
            vision_read: self.cfg.vision_read,
            budget_usd: self.cfg.budget_usd.map(|b| b.max(0.0)),
        };
        let mut expected = None;
        if let Some(token) = &self.cfg.owner_token {
            let nonce = owner::random_hex()?;
            create.owner_proof = Some(owner::proof(token, owner::Role::App, &nonce));
            expected = Some(owner::proof(token, owner::Role::Brain, &nonce));
            create.owner_nonce = Some(nonce);
        }
        self.send(ev::SESSION_CREATE, &create)?;
        let deadline = Instant::now() + timeout;
        let Some(expected) = expected else {
            while Instant::now() < deadline {
                let event = self.pump(deadline - Instant::now()).map_err(another_freefall)?;
                if let Some(BrainEvent::SessionCreated(c)) = event {
                    return Ok(c);
                }
            }
            return Err("no session.created from the brain".into());
        };
        // Until the brain proves the token, nothing it sends is acted on:
        // only session.created is read and every other event is dropped (no
        // command runs, no element table or confirmation reply goes out), as
        // in the Mac app. A brain started with a token closes a session that
        // does not prove it; one that does not answer is no more ours.
        while Instant::now() < deadline {
            let text = match self.t.recv(deadline - Instant::now()) {
                Ok(None) | Ok(Some(Incoming::Binary(_))) => continue,
                Ok(Some(Incoming::Text(t))) => t,
                Ok(Some(Incoming::Closed)) => {
                    let why = closed(self.t.close_reason());
                    return Err(another_freefall(format!("{NOT_OURS} ({why})")));
                }
                Err(e) => return Err(format!("{NOT_OURS} ({e})")),
            };
            let Ok(BrainEvent::SessionCreated(c)) = BrainEvent::parse(&text) else {
                continue;
            };
            if !c.owner_proof.as_deref().is_some_and(|p| owner::matches(p, &expected)) {
                return Err(NOT_OURS.into());
            }
            self.handle(&BrainEvent::SessionCreated(c.clone()))?;
            return Ok(c);
        }
        Err(format!("{NOT_OURS} (no session.created from the brain)"))
    }

    /// Live: the agent's voice goes to `sink` (media kind 3).
    pub fn set_voice(&mut self, sink: crate::live::VoiceSink) {
        self.voice = Some(sink);
    }

    /// Live: microphone audio (PCM16, 24 kHz, mono) as audio media frames,
    /// with no input.audio.end: the live model hears it as it comes.
    pub fn send_audio(&mut self, pcm: &[i16]) -> Result<(), String> {
        for chunk in pcm.chunks(SPEECH_CHUNK) {
            let bytes: Vec<u8> = chunk.iter().flat_map(|s| s.to_le_bytes()).collect();
            self.audio_seq = self.audio_seq.wrapping_add(1);
            self.t
                .send_binary(media::encode(MediaKind::AudioIn, self.now(), self.audio_seq, &bytes))?;
        }
        Ok(())
    }

    pub fn send_event(&mut self, kind: &str, data: &impl Serialize) -> Result<(), String> {
        self.send(kind, data)
    }

    pub fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.send(ev::INPUT_TEXT_APPEND, &json!({ "text": text }))
    }

    /// A push to talk: the recording (PCM16, 24 kHz, mono) as audio media
    /// frames of 100 ms, then input.audio.end. The brain transcribes it and
    /// starts the task itself, as if the words had been typed.
    pub fn send_speech(&mut self, pcm: &[i16]) -> Result<(), String> {
        for (seq, chunk) in pcm.chunks(SPEECH_CHUNK).enumerate() {
            let bytes: Vec<u8> = chunk.iter().flat_map(|s| s.to_le_bytes()).collect();
            self.t
                .send_binary(media::encode(MediaKind::AudioIn, self.now(), seq as u32, &bytes))?;
        }
        self.send(ev::INPUT_AUDIO_END, &json!({}))
    }

    /// Capture and send one frame if the scope allows it, then the target's
    /// element table (Private mode). Returns whether a frame was sent.
    pub fn capture_once(&mut self) -> Result<bool, String> {
        if self.stopped || self.guard.tripped().is_some() {
            return Ok(false);
        }
        // Live layout first (#748): bounds, windows and input must agree
        // with the OS right now, not with startup coordinates.
        self.b.capture.refresh();
        let display = self.cfg.scope.display();
        let bounds = self.b.capture.display_bounds(display).ok_or("unknown display")?;
        let windows = self.b.capture.windows();
        let plan = match privacy::plan_capture(&self.cfg.scope, bounds, &windows) {
            Ok(p) => p,
            Err(why) => {
                self.log.push(format!("no frame: {why:?}"));
                return Ok(false);
            }
        };
        // Commands run in this same loop, so every input acknowledged so far
        // was posted before this instant and none during the grab.
        let captured = self.now();
        let frame = self.b.capture.grab(display, &plan)?;
        if !self.guard.allow(frame.owner, self.b.probe.as_ref()) {
            self.log
                .push(format!("capture stopped: {}", self.guard.tripped().unwrap_or("guard")));
            return Ok(false);
        }
        self.seq += 1;
        let seq = self.seq;
        let size = [frame.width, frame.height];
        self.t
            .send_binary(media::encode(MediaKind::ScreenFrame, self.now(), seq, &frame.jpeg))?;
        let private = plan.keep.is_some();
        let meta = FrameMeta {
            seq,
            width: frame.width,
            height: frame.height,
            display,
            scale: frame.width as f64 / plan.region[2],
            changed_rect: None,
            region: private.then_some(plan.region),
            windows: plan.windows,
            captured: Some(captured),
        };
        self.send(ev::FRAME_META, &meta)?;
        self.frames.push_back((
            seq,
            Mapping {
                region: plan.region,
                frame: size,
            },
        ));
        while self.frames.len() > KEEP_FRAMES {
            self.frames.pop_front();
        }
        if let Some(target) = self.binding() {
            let tree = self.b.ax.tree(target, plan.region, size)?;
            let (elements, truncated) = privacy::element_table(&tree, target, size);
            self.send_table((elements, size, None, Vec::new()), truncated, None, seq)?;
        } else if self.front_tables() {
            let (key, truncated, why) = self.read_front(plan.region, size);
            self.send_table(key, truncated, why, seq)?;
        }
        Ok(true)
    }

    /// The window in front, its elements and the open apps. A window that
    /// cannot be read gives an empty table (never the one before it), and
    /// the run goes on with the screenshot alone.
    fn read_front(&mut self, region: [f64; 4], size: [u32; 2]) -> (TableKey, bool, Option<String>) {
        let window = self.b.ax.front_window();
        let open = self.b.ax.open_apps();
        let resting =
            |c: &Self, w: &FrontWindow| c.front_failed.0 == w.id && c.front_after.is_some_and(|t| Instant::now() < t);
        let (mut elements, mut truncated) = (Vec::new(), false);
        let mut why = match &window {
            None => "no_window".to_string(),
            Some(_) => "resting: its last reads failed".to_string(),
        };
        if let Some(w) = window.as_ref().filter(|w| !resting(self, w)) {
            match self.b.ax.front_tree(w, region, size) {
                // The window in front changed while it was read: its rects no
                // longer say what the screen shows.
                Ok(tree) if self.b.ax.front_window().is_some_and(|now| now.id == w.id) => {
                    (elements, truncated) = privacy::element_table(&tree, w.owner, size);
                    self.front_failed = (0, 0);
                    if elements.is_empty() {
                        why = privacy::why_empty(&tree, w.owner, size);
                    }
                }
                Ok(_) => why = "changed: another window came to the front while it was read".into(),
                Err(e) => {
                    let n = if self.front_failed.0 == w.id {
                        self.front_failed.1 + 1
                    } else {
                        1
                    };
                    self.front_failed = (w.id, n);
                    if n >= FRONT_TRIES {
                        self.front_after = Some(Instant::now() + FRONT_REST);
                    }
                    self.log.push(format!("no elements of the window in front: {e}"));
                    why = format!("read_failed: {}", e.chars().take(150).collect::<String>());
                }
            }
        }
        let why = elements.is_empty().then_some(why);
        if let Some(w) = why.as_ref().filter(|_| self.last_why != why) {
            self.log.push(format!("window in front: no controls ({w})"));
        }
        self.last_why = why.clone();
        ((elements, size, window, open), truncated, why)
    }

    fn send_table(&mut self, key: TableKey, truncated: bool, why: Option<String>, seq: u32) -> Result<(), String> {
        let (elements, size, front, open) = key.clone();
        if self.last_table.as_ref() == Some(&key)
            && let Some((table, ..)) = self.tables.back()
        {
            let table = table.clone();
            return self.send(
                ev::AX_ELEMENTS,
                &AxElements {
                    table,
                    frame_seq: seq,
                    frame: size,
                    elements: None,
                    truncated: None,
                    unchanged: Some(true),
                    window: None,
                    open_apps: None,
                    why: None,
                },
            );
        }
        self.table_serial += 1;
        let table = format!("t{}", self.table_serial);
        self.tables.push_back((table.clone(), elements.clone(), front.clone()));
        while self.tables.len() > KEEP_TABLES {
            self.tables.pop_front();
        }
        self.last_table = Some(key);
        self.send(
            ev::AX_ELEMENTS,
            &AxElements {
                table,
                frame_seq: seq,
                frame: size,
                elements: Some(elements),
                truncated: truncated.then_some(true),
                unchanged: None,
                why,
                open_apps: self.front_tables().then_some(open),
                window: front.map(|w| AxWindow {
                    app: w.app,
                    title: w.title,
                }),
            },
        )
    }

    /// Receive and handle at most one message, and carry on after a `wait`
    /// that is over. Returns early when a `wait` ends before `timeout`.
    pub fn pump(&mut self, timeout: Duration) -> Result<Option<BrainEvent>, String> {
        let left = |t: Instant| t.saturating_duration_since(Instant::now());
        let timeout = self.wake.map_or(timeout, |t| timeout.min(left(t)));
        let text = match self.t.recv(timeout)? {
            // Only when nothing has arrived: a stop already sent comes first.
            None => return self.run_queue().map(|_| None),
            Some(Incoming::Binary(b)) => {
                // The Live agent's voice: to the player (Live sessions only).
                if let (Some(sink), Ok((MediaKind::VoiceOut, _, _, pcm))) = (self.voice.as_mut(), media::decode(&b)) {
                    let samples: Vec<i16> = pcm.chunks_exact(2).map(|p| i16::from_le_bytes([p[0], p[1]])).collect();
                    sink(crate::live::Voice::Play(samples));
                }
                return Ok(None);
            }
            Some(Incoming::Closed) => return Err(closed(self.t.close_reason())),
            Some(Incoming::Text(t)) => t,
        };
        let event = BrainEvent::parse(&text)?;
        self.handle(&event)?;
        Ok(Some(event))
    }

    fn handle(&mut self, event: &BrainEvent) -> Result<(), String> {
        match event {
            BrainEvent::SessionCreated(c) => self.session = Some(c.session.clone()),
            BrainEvent::Label(l) => {
                if matches!(l.label.as_str(), "Paused" | "Listening") {
                    // The task ended. As on macOS, what is left never runs and
                    // nothing stays held; the brain forgets its holds here too.
                    self.queue.clear();
                    self.wake = None;
                    self.release_input();
                }
                self.labels.push(l.label.clone());
                self.report(Activity::Label { label: l.label.clone() });
            }
            BrainEvent::Say(s) => {
                self.said.push(s.text.clone());
                self.report(Activity::Say { text: s.text.clone() });
            }
            BrainEvent::Error(e) => {
                self.log.push(format!("brain error {}: {}", e.code, e.message));
                self.report(Activity::BrainError {
                    code: e.code.clone(),
                    message: e.message.clone(),
                });
            }
            BrainEvent::Commands(c) => {
                let steps = c
                    .cmds
                    .iter()
                    .map(|c| Step {
                        cmd_id: c.cmd_id.clone(),
                        line: c.line.clone(),
                        element: c.element.as_ref().and_then(|r| self.step_element(r)),
                    })
                    .collect();
                self.report(Activity::Batch { steps });
                self.queue.extend(c.cmds.iter().cloned());
                self.run_queue()?;
            }
            BrainEvent::ConfirmRequest(r) => {
                self.report(Activity::Question {
                    summary: r.summary.clone(),
                });
                let approved = self.answer_confirm(r)?;
                self.report(Activity::Answered {
                    summary: r.summary.clone(),
                    approved,
                });
                self.log.push(format!("confirm {:?}: {}", approved, r.summary));
                self.send(
                    ev::CONFIRM_REPLY,
                    &ConfirmReply {
                        confirm_id: r.confirm_id.clone(),
                        approved,
                    },
                )?;
            }
            BrainEvent::AxQuery(q) => {
                // Only the bound target's elements; without one, nothing (no other app is read).
                let (elements, frame) = match (self.binding(), self.frames.back().map(|(_, m)| *m)) {
                    (Some(target), Some(m)) => {
                        let tree = self.b.ax.tree(target, m.region, m.frame)?;
                        (privacy::element_table(&tree, target, m.frame).0, Some(m.frame))
                    }
                    _ => (Vec::new(), None),
                };
                let app = match &self.cfg.scope {
                    CaptureScope::Private { name, .. } => Some(name.clone()),
                    CaptureScope::FullScreen { .. } => None,
                };
                self.send(
                    ev::AX_RESULT,
                    &AxResult {
                        query_id: q.query_id.clone(),
                        app,
                        elements,
                        frame,
                    },
                )?;
            }
            BrainEvent::TaskUpdated(t) => {
                self.report(Activity::Task {
                    state: t.state.clone(),
                    title: t.title.clone(),
                });
                if let Some(u) = &t.usage {
                    self.report(Activity::Spent(u.clone()));
                }
                if let Some(r) = &t.result {
                    self.report(Activity::Outcome { result: r.clone() });
                }
            }
            BrainEvent::LiveState(l) => {
                if !l.on {
                    self.live_end = Some(crate::live::LiveEnd {
                        reason: l.reason.clone(),
                        error: l.error.clone(),
                    });
                }
                self.report(Activity::Live {
                    on: l.on,
                    reason: l.reason.clone(),
                    error: l.error.clone(),
                });
            }
            BrainEvent::LiveTranscript(t) => self.report(Activity::LiveHeard {
                user: t.role == crate::protocol::brain::Speaker::User,
                text: t.text.clone(),
                is_final: t.is_final == Some(true),
            }),
            BrainEvent::LiveActivity(a) => {
                let user = a.who == crate::protocol::brain::Speaker::User;
                // Barge-in: the user starts talking, or the server cut the
                // agent off: drop the agent's voice still queued or playing.
                if (user && a.active) || (!user && a.interrupted == Some(true)) {
                    if let Some(sink) = self.voice.as_mut() {
                        sink(crate::live::Voice::Cancel);
                    }
                }
                self.report(Activity::LiveTalk {
                    user,
                    active: a.active,
                    interrupted: a.interrupted == Some(true),
                });
            }
            BrainEvent::LiveUsage(u) => self.report(Activity::LiveSpent {
                model: u.model.clone(),
                cost_usd: u.cost_usd,
            }),
            BrainEvent::ModelWaiting(w) => self.report(Activity::ModelWaiting {
                active: w.active,
                wait_s: w.wait_s,
                reason: w.reason.clone(),
            }),
            BrainEvent::TaskStandby(s) => self.report(Activity::Standby {
                active: s.active,
                result: s.result.clone(),
                summary: s.summary.clone(),
            }),
            BrainEvent::TaskWaiting(w) => self.report(Activity::Waiting {
                app: w.app.clone(),
                max_wait_s: w.max_wait_s,
                keeps_left: w.keeps_left,
                active: w.active,
            }),
            BrainEvent::TaskAnswer(a) => self.report(Activity::Answer {
                text: a.text.clone(),
                source: a.source.clone(),
            }),
            BrainEvent::WorkbenchStep(w) => self.report(Activity::Workbench {
                verb: w.verb.clone(),
                target: w.target.clone(),
                ok: w.ok,
                summary: w.summary.clone(),
            }),
            BrainEvent::ModelSlow(m) => self.report(Activity::ModelSlow {
                model: m.model.clone(),
                waited_s: m.waited_s,
            }),
            BrainEvent::OcrRequest(r) => {
                // A frame this client sent, read by the OS's OCR on this PC.
                let (text, error) = match crate::media::b64_decode(&r.jpeg_b64) {
                    Some(jpeg) => match self.b.ax.ocr(&jpeg, &r.lang) {
                        Ok(t) => (Some(t), None),
                        Err(e) => (None, Some(e.chars().take(300).collect::<String>())),
                    },
                    None => (None, Some("bad image".to_string())),
                };
                self.log.push(format!(
                    "ocr {} chars, error {:?}",
                    text.as_ref().map_or(0, |t| t.chars().count()),
                    error
                ));
                self.send(
                    ev::OCR_RESULT,
                    &OcrResult {
                        request_id: r.request_id.clone(),
                        text,
                        error,
                    },
                )?;
            }
            BrainEvent::TaskProgress(p) => self.report(Activity::Turn {
                turn: p.turn,
                max_turns: p.max_turns,
            }),
            BrainEvent::TaskChecklist(c) => self.report(Activity::Checklist {
                items: c
                    .items
                    .iter()
                    .map(|i| ChecklistEntry {
                        text: i.text.clone(),
                        state: i.state.clone(),
                    })
                    .collect(),
            }),
            BrainEvent::TaskVerified(v) => self.report(Activity::Verified {
                status: v.status.clone(),
                summary: v.summary.clone(),
                evidence: v.evidence.clone(),
            }),
            BrainEvent::StepChecked(c) => self.report(Activity::Checked {
                cmd_id: c.cmd_id.clone(),
                ok: c.ok,
                evidence: c.evidence.clone(),
            }),
            BrainEvent::ModelActive(m) => self.report(Activity::Model {
                role: m.role.clone(),
                model: m.model.clone(),
            }),
            BrainEvent::SafetyFinished(v) => self.report(Activity::Safety {
                cmd_id: v.cmd_id.clone(),
                outcome: v.outcome,
                reason: v.reason.clone(),
            }),
            BrainEvent::Other(_) => {}
        }
        Ok(())
    }

    /// Run queued commands up to a `wait` that is not over, and send their
    /// results. It never sleeps: frames, queries and stop go on meanwhile.
    fn run_queue(&mut self) -> Result<(), String> {
        while let Some(c) = self.queue.front().cloned() {
            // The user moves first: a takeover or Esc twice since the last
            // command NACKs the rest, which then never run.
            if self.poll_user()? != Decision::Ignore {
                break;
            }
            if let Ok(Line::Wait { ms }) = lines::parse(&c.line)
                && !self.stopped
            {
                let now = Instant::now();
                if now < *self.wake.get_or_insert(now + Duration::from_millis(ms)) {
                    break;
                }
                self.wake = None;
            }
            // The aim ring: shown first, then the step waits AIM_LEAD in the
            // queue (as a wait does), so the user's takeover or Esc twice in
            // that moment cancels it before anything is posted.
            if self.aim.is_some() && self.aimed.as_deref() != Some(c.cmd_id.as_str()) {
                if let Some(aim) = self.aim_for(&c) {
                    if let Some(show) = self.aim.as_mut() {
                        show(&aim);
                    }
                    self.aimed = Some(c.cmd_id.clone());
                    self.wake = Some(Instant::now() + AIM_LEAD);
                    break;
                }
            } else if self.aimed.as_deref() == Some(c.cmd_id.as_str())
                && let Some(w) = self.wake
            {
                if Instant::now() < w {
                    break;
                }
                self.wake = None;
            }
            let result = self.execute(&c);
            self.finished.push(result);
            self.last_ran = Some(c.cmd_id.clone());
            self.queue.pop_front();
        }
        self.send_results()
    }

    fn send_results(&mut self) -> Result<(), String> {
        if self.finished.is_empty() {
            return Ok(());
        }
        let results = std::mem::take(&mut self.finished);
        for r in &results {
            self.report(Activity::Result {
                cmd_id: r.cmd_id.clone(),
                ok: r.ok,
                error: r.error.clone(),
            });
        }
        self.results.extend(results.iter().cloned());
        self.send(ev::COMMAND_RESULTS, &CommandResults { results })
    }

    fn execute(&mut self, c: &WireCommand) -> CommandResult {
        let outcome = self.run(c);
        let at = self.now();
        match outcome {
            Ok(observed) => CommandResult {
                cmd_id: c.cmd_id.clone(),
                ok: true,
                at,
                error: None,
                observed: Some(observed),
            },
            Err(error) => CommandResult {
                cmd_id: c.cmd_id.clone(),
                ok: false,
                at,
                error: Some(error),
                observed: None,
            },
        }
    }

    /// A draw line: shown on the overlay, never input (any mode, Guide too).
    fn run_draw(&mut self, c: &WireCommand) -> Result<Value, String> {
        if self.draw.is_none() {
            return Err("bad_command: this client does not draw".into());
        }
        let mapping = match c.frame_seq.or(c.seq) {
            Some(seq) => self.frames.iter().find(|(s, _)| *s == seq).map(|(_, m)| *m),
            None => None,
        }
        .or_else(|| self.frames.back().map(|(_, m)| *m))
        .ok_or("no_frame_mapping")?;
        let element = c.element.as_ref().and_then(|r| {
            let (_, table, _) = self.tables.iter().find(|(t, ..)| *t == r.table)?;
            let el = table.iter().find(|e| e.n == Some(r.n))?;
            let m = self.frames.back()?.1;
            let (sx, sy) = (m.region[2] / f64::from(m.frame[0]), m.region[3] / f64::from(m.frame[1]));
            Some([
                m.region[0] + el.x as f64 * sx,
                m.region[1] + el.y as f64 * sy,
                el.w as f64 * sx,
                el.h as f64 * sy,
            ])
        });
        let cmd = crate::draw::parse(&c.line, &mapping, element).map_err(|e| {
            if e.starts_with("no_element") {
                e
            } else {
                format!("bad_command: {e}")
            }
        })?;
        if let Some(sink) = self.draw.as_mut() {
            sink(cmd);
        }
        self.log
            .push(format!("draw {}", c.line.split_whitespace().next().unwrap_or_default()));
        Ok(json!({ "via": "overlay" }))
    }

    fn run(&mut self, c: &WireCommand) -> Result<Value, String> {
        if self.stopped {
            return Err("bad_command: stopped by the user".into());
        }
        if crate::draw::is_draw_line(&c.line) {
            return self.run_draw(c);
        }
        let line = lines::parse(&c.line).map_err(|e| format!("bad_command: {e}"))?;
        if !line.posts_input() {
            return Ok(json!({ "via": "noop" }));
        }
        let target = self.binding();
        safety::check_mode(self.cfg.mode, c.mode, self.cfg.drive_consent, target.is_some())?;
        if line.is_element() {
            return self.run_element(c, &line);
        }
        if matches!(&line, Line::Release { key } if key == "all") {
            if self.cfg.mode == Mode::DryRun {
                return Ok(json!({ "via": "dry-run", "planned": ["release all"] }));
            }
            // The brain's own `release all` ends a drag where the pointer is.
            let released = self.release(false);
            return Ok(json!({ "via": "hid-events", "released": released }));
        }
        if let Line::Open { target } = &line {
            return self.open(target);
        }
        let seq = c.frame_seq.or(c.seq).ok_or("no_frame_mapping")?;
        let mapping = self
            .frames
            .iter()
            .find(|(s, _)| *s == seq)
            .map(|(_, m)| *m)
            .ok_or("no_frame_mapping")?;
        let events = plan::plan(&line, &mapping)?;
        if self.cfg.mode == Mode::DryRun {
            let planned: Vec<String> = events.iter().map(ToString::to_string).collect();
            return Ok(json!({ "via": "dry-run", "planned": planned }));
        }
        if self.cfg.mode == Mode::Drive
            && let Some(hook) = self.before_input.as_mut()
        {
            let points: Vec<(f64, f64)> = events
                .iter()
                .filter_map(|e| match e {
                    plan::PlannedEvent::MouseMove { x, y } => Some((*x, *y)),
                    _ => None,
                })
                .collect();
            if !points.is_empty() {
                hook(&points);
            }
        }
        // Drive's gliding cursor: people see where the pointer goes. Only the
        // real pointer glides (In one app never moves it).
        let events = match (self.cfg.mode, self.glide_ms, self.b.input.pointer()) {
            (Mode::Drive, ms, Some(from)) if ms > 0 => plan::glide(from, &events, ms),
            _ => events,
        };
        match self.b.input.post(&events, self.cfg.mode, target) {
            Ok(via) => Ok(json!({ "via": via })),
            Err(e) => {
                // Part of the events may have gone out: let go of anything
                // the agent still holds before reporting the failure.
                let released = self.release_input();
                if !released.is_empty() {
                    self.log.push(format!("released after a failed post: {released:?}"));
                }
                if self.cfg.platform.as_deref() == Some("windows")
                    && self.cfg.mode == Mode::Background
                    && e == "off_target_window"
                    && let Some(hint) = refusal_hint(&events)
                {
                    self.refusals.push(InputRefusal {
                        cmd_id: c.cmd_id.clone(),
                        hint,
                    });
                }
                Err(e)
            }
        }
    }

    /// Let go of every key and button the agent holds (drive mode), as a stop
    /// does: a held mouse button goes back to where it went down first.
    /// Returns the names released; a failure is logged, never fatal.
    pub fn release_input(&mut self) -> Vec<String> {
        self.release(true)
    }

    fn release(&mut self, back: bool) -> Vec<String> {
        if self.cfg.mode.posts_nothing() {
            return Vec::new();
        }
        let res = if back {
            self.b.input.let_go()
        } else {
            self.b.input.release_all()
        };
        match res {
            Ok(names) => names,
            Err(e) => {
                self.log.push(format!("release failed: {e}"));
                Vec::new()
            }
        }
    }

    /// Who answers confirmations under `ConfirmPolicy::Ask`.
    pub fn set_confirmer(&mut self, confirmer: Confirmer) {
        self.confirmer = Some(confirmer);
    }

    /// The answer to one confirmation. Anything but an explicit yes denies:
    /// Deny, no confirmer, no answer or a timeout (the confirmer's job), and
    /// Esc twice before or while the question was open. Keys the user typed
    /// to answer never count as a takeover, only Esc twice does.
    fn answer_confirm(&mut self, r: &ConfirmRequest) -> Result<bool, String> {
        if self.stopped {
            return Ok(false);
        }
        let yes = match self.cfg.confirm {
            ConfirmPolicy::Deny => false,
            ConfirmPolicy::Approve => true,
            ConfirmPolicy::Ask => match self.confirmer.as_mut() {
                Some(ask) => ask(r),
                None => false,
            },
        };
        if self.cfg.confirm == ConfirmPolicy::Ask {
            self.escape_only()?;
        }
        Ok(yes && !self.stopped)
    }

    /// Drain the user-input monitor, acting only on Esc twice. Used after a
    /// question the user answered by typing or clicking.
    fn escape_only(&mut self) -> Result<(), String> {
        if self.app_stop()? {
            return Ok(());
        }
        let events = match self.monitor.as_mut() {
            Some(m) => m(),
            None => return Ok(()),
        };
        for e in events {
            if self.arbiter.observe(e, false) == Decision::KillAll {
                self.apply_decision(Decision::KillAll)?;
            }
        }
        Ok(())
    }

    /// The OS user-input monitor, polled between brain messages and before
    /// every command.
    pub fn set_user_monitor(&mut self, monitor: UserMonitor) {
        self.monitor = Some(monitor);
    }

    /// Feed everything the user did since the last poll to the session.
    /// Returns the strongest decision (KillAll over Interrupt over Ignore).
    pub fn poll_user(&mut self) -> Result<Decision, String> {
        if self.app_stop()? {
            return Ok(Decision::KillAll);
        }
        // Drawings the user dismissed (×) or cleared: the model is told.
        for ev in self.stop.take_draw_events() {
            let (kind, ids) = match ev {
                None => (crate::protocol::brain::DrawKind::Cleared, None),
                Some(ids) => (
                    crate::protocol::brain::DrawKind::Dismissed,
                    Some(ids).filter(|i| !i.is_empty()),
                ),
            };
            self.send(
                ev::DRAW_EVENT,
                &crate::protocol::brain::DrawEvent {
                    kind,
                    ids,
                    by: Some(crate::protocol::brain::DrawBy::User),
                },
            )?;
        }
        // Words while the run goes on: a correction, or typing into Live.
        for text in self.stop.take_steer() {
            self.log.push(format!("steer {} chars", text.chars().count()));
            self.send(ev::INPUT_STEER, &InputSteer { text })?;
        }
        // The waiting card's Keep waiting or Cancel (never a re-send).
        if let Some(keep) = self.stop.take_wait() {
            let action = if keep { "keep" } else { "cancel" };
            self.log.push(format!("wait {action}"));
            self.send(ev::TASK_WAIT, &TaskWait { action: action.into() })?;
        }
        let events = match self.monitor.as_mut() {
            Some(m) => m(),
            None => return Ok(Decision::Ignore),
        };
        let mut strongest = Decision::Ignore;
        for e in events {
            match self.on_user_event(e)? {
                Decision::KillAll => strongest = Decision::KillAll,
                Decision::Interrupt if strongest == Decision::Ignore => strongest = Decision::Interrupt,
                _ => {}
            }
        }
        Ok(strongest)
    }

    /// `open "name"`: no input events. A session with a target app opens only
    /// that app (`Notepad` is `notepad.exe`). Dry-run plans it; the clients
    /// have no launcher yet, so acting says so instead of acknowledging it.
    fn open(&mut self, name: &str) -> Result<Value, String> {
        let app = |s: &str| s.trim().to_lowercase().trim_end_matches(".exe").to_string();
        if let CaptureScope::Private { name: target, .. } = &self.cfg.scope
            && app(name) != app(target)
        {
            return Err("off_target_app".into());
        }
        if self.cfg.mode == Mode::DryRun {
            return Ok(json!({ "via": "dry-run", "planned": ["open"] }));
        }
        if !open_target_ok(name) {
            return Err("bad_command: open takes a program name or an https address".into());
        }
        // Drive: an app that already runs is brought to the front and
        // checked, never reached by cycling Alt+Tab. Background never
        // changes the user's front window.
        let folder = is_folder_path(name) || known_folder(name).is_some();
        if self.cfg.mode == Mode::Drive
            && !folder
            && !name.contains("://")
            && !is_settings_page(name)
            && self.b.input.focus_app(name.trim())?
        {
            return Ok(json!({ "via": "focus" }));
        }
        self.b.input.open(name.trim())?;
        if folder {
            return Ok(json!({ "via": "open", "open": "folder" }));
        }
        Ok(json!({ "via": "open" }))
    }

    fn run_element(&mut self, c: &WireCommand, line: &Line) -> Result<Value, String> {
        let bound = self.binding();
        if bound.is_none() && !self.front_tables() {
            return Err("no_target_app".into());
        }
        let r = c.element.as_ref().ok_or("bad_command: element line without a table")?;
        let n = match line {
            Line::PressElement { n } | Line::TypeElement { n, .. } | Line::FocusElement { n } => *n,
            _ => unreachable!(),
        };
        if n != r.n {
            return Err("bad_command: element id differs from the table reference".into());
        }
        let (_, table, window) = self.tables.iter().find(|(t, ..)| *t == r.table).ok_or("stale_target")?;
        let window = window.clone();
        let target = match (bound, &window) {
            (Some(b), _) => b,
            (None, Some(w)) => w.owner,
            (None, None) => return Err("no_target_app".into()),
        };
        let el = table.iter().find(|e| e.n == Some(n)).cloned().ok_or("stale_target")?;
        // Re-read: the element must still be there with the same role, name and frame.
        let m = self.frames.back().map(|(_, m)| *m).ok_or("no_frame_mapping")?;
        let tree = match &window {
            // Only while the window the table came from is still in front.
            Some(w) => {
                self.still_in_front(w)?;
                self.b.ax.front_tree(w, m.region, m.frame)?
            }
            None => self.b.ax.tree(target, m.region, m.frame)?,
        };
        let (now, _) = privacy::element_table(&tree, target, m.frame);
        let same = |e: &AxElement| {
            e.role == el.role
                && (
                    e.title.as_ref(),
                    e.label.as_ref(),
                    e.placeholder.as_ref(),
                    e.id.as_ref(),
                ) == (
                    el.title.as_ref(),
                    el.label.as_ref(),
                    el.placeholder.as_ref(),
                    el.id.as_ref(),
                )
                && (e.x - el.x).abs() <= 1
                && (e.y - el.y).abs() <= 1
                && (e.w - el.w).abs() <= 1
                && (e.h - el.h).abs() <= 1
        };
        let current = now.into_iter().find(same).ok_or("stale_target")?;
        let action = match line {
            Line::PressElement { .. } => AxAction::Press,
            Line::FocusElement { .. } => AxAction::Focus,
            Line::TypeElement { text, .. } => AxAction::Insert(text.clone()),
            _ => unreachable!(),
        };
        if current.enabled == Some(false) && action != AxAction::Focus {
            return Err("element_disabled".into());
        }
        // Background mode must not steal foreground focus (#747): a Focus
        // action (or Press on a text field, which focuses) is refused
        // recoverably so the planner can use coordinates or ask for Drive.
        // Dry-run above already planned it without posting anything.
        if self.cfg.mode == Mode::Background
            && (matches!(action, AxAction::Focus)
                || (matches!(action, AxAction::Press)
                    && matches!(current.role.as_str(), "field" | "combobox" | "document")))
        {
            return Err(
                "background_focus: focusing would steal the foreground in Background mode; use coordinates or Drive mode"
                    .into(),
            );
        }
        let read_back = json!({ "role": current.role, "title": current.title, "label": current.label });
        if self.cfg.mode == Mode::DryRun {
            let verb = match action {
                AxAction::Press => "press",
                AxAction::Focus => "focus",
                AxAction::Insert(_) => "insert",
            };
            return Ok(json!({ "via": "dry-run", "planned": [format!("ax {verb} #{n}")], "element": read_back }));
        }
        if let (Some(w), AxAction::Insert(text)) = (&window, &action) {
            // Drive: focus the field, then type with the keyboard. Web and
            // Store fields often take no text through UI Automation.
            self.b.ax.act(target, &current, &AxAction::Focus)?;
            std::thread::sleep(FOCUS_SETTLE);
            self.still_in_front(w)?;
            if let Some(f) = self.b.ax.focus()
                && !matches!(f.role.as_str(), "field" | "combobox" | "document")
                && f.role != current.role
            {
                return Err("focus_failed: the field did not take the focus, nothing was typed".into());
            }
            let events = plan::plan(&Line::Type { text: text.clone() }, &m)?;
            return match self.b.input.post(&events, self.cfg.mode, None) {
                Ok(_) => Ok(json!({ "via": "ax-focus+keys", "element": read_back })),
                Err(e) => {
                    self.release_input();
                    Err(e)
                }
            };
        }
        let via = self.b.ax.act(target, &current, &action)?;
        Ok(json!({ "via": via, "element": read_back }))
    }

    fn still_in_front(&mut self, w: &FrontWindow) -> Result<(), String> {
        let now = self.b.ax.front_window();
        if now.is_some_and(|n| n.id == w.id && n.owner == w.owner) {
            Ok(())
        } else {
            Err("stale_target".into())
        }
    }

    /// Feed one user input event from the OS monitor. Esc twice stops the
    /// session for good; other user input NACKs what is in flight.
    ///
    /// Takeover follows the macOS client: it applies while commands are in
    /// flight or the agent holds a key or button, and not in background or
    /// guide mode (the user keeps working elsewhere there). Esc twice applies
    /// in every mode. Both let go of whatever the agent holds.
    pub fn on_user_event(&mut self, e: UserEvent) -> Result<Decision, String> {
        let interrupts = !matches!(self.cfg.mode, Mode::Background | Mode::Guide);
        let busy = interrupts && (!self.queue.is_empty() || !self.b.input.held().is_empty());
        let d = self.arbiter.observe(e, busy);
        if d == Decision::Interrupt {
            self.taken_by = e.describe();
        }
        self.apply_decision(d)
    }

    /// Carry out a takeover or Esc twice: let go of held input, cancel the
    /// queued commands and tell the brain.
    fn apply_decision(&mut self, d: Decision) -> Result<Decision, String> {
        let scope = match d {
            Decision::Ignore => return Ok(d),
            Decision::Interrupt => NackScope::UserInput,
            Decision::KillAll => {
                self.stopped = true;
                self.stopped_by.get_or_insert(StopSource::Escape);
                NackScope::Escape
            }
        };
        let released = self.release_input();
        self.wake = None;
        let cmd_ids: Vec<String> = self.queue.drain(..).map(|c| c.cmd_id).collect();
        let at = self.now();
        self.finished.extend(cmd_ids.iter().map(|id| CommandResult {
            cmd_id: id.clone(),
            ok: false,
            at,
            error: Some("bad_command: interrupted by the user".into()),
            observed: None,
        }));
        let nack = InputNack {
            scope,
            cmd_ids,
            released,
        };
        self.send(ev::INPUT_NACK, &nack)?;
        self.send_results()?;
        match d {
            Decision::KillAll => self.report(Activity::Stopped {
                by: self.stopped_by.unwrap_or(StopSource::Escape),
            }),
            _ => {
                let by = std::mem::take(&mut self.taken_by);
                self.log.push(format!("interrupted by the user: {by}"));
                self.report(Activity::Takeover { by });
            }
        }
        Ok(d)
    }

    /// `client.state` with the pointer and held keys. `frontmost` is the
    /// frontmost app instance; only the target's name is ever sent.
    pub fn send_state(
        &mut self,
        held: Vec<String>,
        pointer: Point,
        frontmost: Option<TargetBinding>,
    ) -> Result<(), String> {
        let state = ClientState {
            held,
            frontmost_app: privacy::frontmost_for_wire(frontmost, &self.cfg.scope),
            pointer,
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
            ax_focus: None,
        };
        self.send(ev::CLIENT_STATE, &state)
    }

    /// `client.state` with the keyboard focus, for the brain's safety gate:
    /// a known focus lets Space and Return run where they cannot send (a
    /// search or address bar, a plain button the risk check passes) instead
    /// of asking. Called often by the runner; reads at most every
    /// STATE_EVERY, never while a batch runs, and sends on change or at
    /// least every STATE_HEARTBEAT (the brain trusts a report only once it
    /// arrived a moment after the last line that moved focus).
    ///
    /// Privacy: with a target app, only the target's focus is ever read or
    /// named; full screen reads the app in front, as macOS does. A name,
    /// never a value. A backend that cannot tell the pointer sends nothing.
    pub fn publish_state(&mut self) -> Result<(), String> {
        if self.stopped || !self.queue.is_empty() || self.state_checked.is_some_and(|t| t.elapsed() < STATE_EVERY) {
            return Ok(());
        }
        self.state_checked = Some(Instant::now());
        let Some((x, y)) = self.b.input.pointer() else {
            return Ok(());
        };
        let after_cmd = self.last_ran.clone();
        let read = self.b.ax.focus().filter(|f| match &self.cfg.scope {
            CaptureScope::Private { binding, .. } => f.owner == *binding,
            CaptureScope::FullScreen { .. } => true,
        });
        let front = read.as_ref().map(|f| f.owner);
        let ax_focus = read.and_then(|f| {
            let title = privacy::clean_focus_title(&f.title);
            (!f.role.is_empty()).then_some(crate::protocol::brain::AxFocus {
                role: f.role,
                title,
                context: None,
                after_cmd,
            })
        });
        let state = ClientState {
            held: self.b.input.held(),
            frontmost_app: privacy::frontmost_for_wire(front, &self.cfg.scope),
            pointer: Point {
                x: x.round(),
                y: y.round(),
            },
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
            ax_focus,
        };
        let key = serde_json::to_string(&state).unwrap_or_default();
        if let Some((last, at)) = &self.state_sent
            && *last == key
            && at.elapsed() < STATE_HEARTBEAT
        {
            return Ok(());
        }
        self.send(ev::CLIENT_STATE, &state)?;
        self.state_sent = Some((key, Instant::now()));
        Ok(())
    }

    /// The CLI prints these once at exit, after releasing input.
    pub fn refusal_hints(&self) -> impl Iterator<Item = String> + '_ {
        self.refusals.iter().map(|r| format!("{}: {}", r.cmd_id, r.hint))
    }
}

/// Exit, an error or a panic: never leave a key or button down.
impl<T: Transport> Drop for Client<T> {
    fn drop(&mut self) {
        let _ = self.release_input();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_hint_needs_one_unambiguous_input_family() {
        use crate::lines::parse;
        use crate::plan::plan;
        let m = Mapping {
            region: [0.0, 0.0, 10.0, 10.0],
            frame: [10, 10],
        };
        let planned = |l: &str| plan(&parse(l).unwrap(), &m).unwrap();
        assert_eq!(refusal_hint(&planned("click 1 1")), Some(POINTER_REFUSAL_HINT));
        assert_eq!(refusal_hint(&planned(r#"type "x""#)), Some(KEYBOARD_REFUSAL_HINT));
        assert_eq!(refusal_hint(&planned("press a")), Some(KEYBOARD_REFUSAL_HINT));
        assert_eq!(refusal_hint(&planned("wait 10")), None, "sleeps only");
        assert_eq!(refusal_hint(&[]), None, "nothing to post");
        let mixed = [planned("click 1 1"), planned("press a")].concat();
        assert_eq!(refusal_hint(&mixed), None, "both families: no guess");
    }
}
