//! What the app does with each message from the page. OS-neutral: the real
//! task runner and key store are passed in, so every rule here is tested on
//! any OS.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use freefall_client_core::activity::{Activity, AimSink, BeforeInput, StopHandle};
use freefall_client_core::confirm;
use freefall_client_core::consent::{self, Gate};
use freefall_client_core::protocol::{Mode, RECENT_TURNS, RecentTurn, TaskUsage};
use freefall_client_core::runner::Args;
use freefall_windows::Ui;

use crate::bridge::{self, Bridge};
use crate::ledger::{History, Ledger, Receipt};
use crate::msg::{self, AppInfo, FromUi, ToUi};
use crate::settings::{self, KeyStore, Settings};
use crate::task;
use crate::tidy;
use crate::timeline::{self, Timeline};

/// Runs one task: `freefall_windows::run_real` in the app.
pub type RunFn = Arc<dyn Fn(&Args, Ui, &mut dyn FnMut(String)) -> Result<(), String> + Send + Sync>;
/// Hands the brain its settings: `freefall_windows::brain::set_extra_env` in the app.
pub type EnvFn = Arc<dyn Fn(Vec<(String, String)>) + Send + Sync>;
/// The apps "In one app" can use now: `freefall_windows::win::open_apps` in the app.
pub type AppsFn = Arc<dyn Fn() -> Vec<AppInfo> + Send + Sync>;
/// Starts an app by program name (ShellExecute "open" in the app).
pub type LaunchFn = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// Makes the Drive pill's before-input hook on the task's thread.
pub type PillFn = Arc<dyn Fn() -> BeforeInput + Send + Sync>;
/// Makes the aim ring's sink on the task's thread (Drive and In one app).
pub type AimFn = Arc<dyn Fn() -> AimSink + Send + Sync>;
/// A fresh sink for the "Show me" overlay, one per task.
pub type DrawFn = Arc<dyn Fn() -> freefall_client_core::draw::DrawSink + Send + Sync>;
/// Runs `freefall check-keys` and returns the lines it printed.
pub type KeyToolFn = Arc<dyn Fn() -> Result<Vec<String>, String> + Send + Sync>;

/// One line of `freefall check-keys`.
#[derive(serde::Deserialize)]
struct KeyState {
    model: String,
    service: String,
    state: String,
}

/// Runs the brain's `speech-model <action> whisper:turbo`, handing each
/// output line to the callback.
pub type SpeechToolFn = Arc<dyn Fn(&str, &mut dyn FnMut(&str)) -> Result<(), String> + Send + Sync>;

/// What one Live session needs from the app (live.rs, live_audio.rs).
pub struct LiveSetup {
    /// "gemini-live:gemini-live-1".
    pub provider: String,
    /// Play the agent's voice.
    pub speak: bool,
    /// What Live may spend today; None: no cap.
    pub budget_usd: Option<f64>,
    /// The island's Mute: microphone samples are dropped while set.
    pub muted: Arc<AtomicBool>,
    /// Arabic notices and voice.
    pub arabic: bool,
    /// A plain notice for the user (a microphone switch).
    pub notice: Arc<dyn Fn(String) + Send + Sync>,
}

/// Runs Live with the real microphone and speaker:
/// `freefall_windows::run_live_on` with live_audio in the app.
pub type LiveFn = Arc<
    dyn Fn(LiveSetup, Ui, &mut dyn FnMut(String)) -> Result<freefall_client_core::live::LiveEnd, String> + Send + Sync,
>;

/// The OS hooks the controller uses, passed in so it stays testable.
pub struct Os {
    pub run: RunFn,
    /// Live (Phase 4); None: this build has no Live.
    pub live: Option<LiveFn>,
    pub set_env: EnvFn,
    pub apps: AppsFn,
    pub launch: LaunchFn,
    /// The pill's hook for Drive tasks; None: no pill.
    pub pill: Option<PillFn>,
    /// The aim ring for tasks that act (Drive, In one app); None: no ring.
    pub aim: Option<AimFn>,
    /// The "Show me" overlay (arrows, circles, notes); None: no drawing.
    pub draw: Option<DrawFn>,
    /// Where a question's keys go (for trust); None: unknown, so only
    /// settings that need no app or site can apply.
    pub here: Option<crate::trust::WhereFn>,
    /// The on-device speech model's status and download; None: unavailable.
    pub speech_tool: Option<SpeechToolFn>,
    /// `freefall check-keys`: one JSON line per model of the chosen service.
    pub key_tool: Option<KeyToolFn>,
}

/// Window preferences the app applies (at start and after a save).
#[derive(Debug, Clone, PartialEq)]
pub struct Prefs {
    pub always_on_top: bool,
    /// The hotkey text; empty is Ctrl+Alt+Space.
    pub hotkey: String,
    pub sounds: bool,
    pub talk_key: String,
    pub island_idle: crate::island_model::IdleMode,
}

/// What the window itself must do after a message.
#[derive(Debug, PartialEq)]
pub enum Effect {
    None,
    Hide,
    Show,
    /// Open the log folder (About › Diagnostics).
    OpenLogs,
    /// Settings were saved: apply always-on-top and the hotkey.
    Prefs(Prefs),
    /// "Clear drawings": every Show me mark goes.
    ClearDrawings,
}

pub struct Controller {
    pub bridge: Arc<Bridge>,
    keys: Arc<dyn KeyStore>,
    settings_path: Option<PathBuf>,
    consent_path: Option<PathBuf>,
    busy: Arc<AtomicBool>,
    /// The user allowed acting for as long as the app runs. Never saved.
    drive_session: AtomicBool,
    /// The running task's Stop, if a task runs.
    stop: Arc<Mutex<Option<StopHandle>>>,
    run: RunFn,
    set_env: EnvFn,
    apps: AppsFn,
    launch: LaunchFn,
    pill: Option<PillFn>,
    aim: Option<AimFn>,
    draw: Option<DrawFn>,
    here: Option<crate::trust::WhereFn>,
    /// How long an app opened for "In one app" may take to show a window.
    open_wait: std::time::Duration,
    /// A push to talk waiting for the page to send it (after the Drive
    /// dialog, in Drive), with when it was recorded.
    speech: Arc<Mutex<Option<HeldSpeech>>>,
    key_tool: Option<KeyToolFn>,
    speech_tool: Option<SpeechToolFn>,
    /// The launch engine check's line (About › Diagnostics).
    engine_line: Arc<Mutex<String>>,
    /// The last few turns, in memory only, for follow-ups (session.create `recent`).
    recent: Recent,
    /// A model problem card's Switch, taken by the next run only.
    model_override: Mutex<Option<(String, String)>>,
    live: Option<LiveFn>,
    /// The page's language is Arabic (Live's notices and voice).
    arabic: AtomicBool,
    /// The running Live session's Mute, None when Live is off.
    live_mute: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    /// A speech-model download is running (one at a time).
    downloading: Arc<AtomicBool>,
}

/// A push to talk and when it was recorded.
type HeldSpeech = (Vec<i16>, std::time::Instant);

/// A recording older than this is not sent: the user has moved on.
pub const SPEECH_KEEP: std::time::Duration = std::time::Duration::from_secs(120);
/// The title a spoken task has until the brain says what it heard.
pub const SPOKEN: &str = "(spoken)";
/// The longest correction sent to a running task (the brain refuses more).
pub const STEER_MAX_CHARS: usize = 2000;

/// The status label while an app opens (the page says it in its language).
pub const OPENING: &str = "Opening app";
const OPEN_POLL: std::time::Duration = std::time::Duration::from_millis(250);

/// The end of a task: one short line, in the user's language when the page
/// knows this failure; the detail (window lists, the brain's output) in the raw log.
/// What a run has shown so far, for its receipt and the recent turns.
#[derive(Clone, Default)]
struct Seen {
    title: Option<String>,
    turns: u32,
    usage: Option<TaskUsage>,
    said: Vec<String>,
    /// The brain's evidence outcome (answered, done_verified, …).
    result: Option<String>,
    /// Another app's reply read after wait_answer: (text, source).
    answer: Option<(String, String)>,
}

/// The model problem card: the brain's sentence, and Switch for this task
/// when another model can help (presets::switch_target), else Settings.
fn model_problem(kind: &str, text: &str, now: &(String, String), keyed: &[&str]) -> ToUi {
    let to = crate::presets::switch_target(kind, &now.0, &now.1, &|p| keyed.contains(&p));
    ToUi::ModelProblem {
        kind: kind.to_string(),
        text: text.to_string(),
        switch_to: to.map(|(p, m)| format!("{p}:{m}")),
        switch_label: to.map(|(p, m)| {
            let label = settings::provider(p).map_or(p, |x| x.label);
            let tier = crate::presets::PRESETS
                .iter()
                .find(|&&(q, _, pm)| q == p && pm == m)
                .map_or("", |&(_, t, _)| t);
            if tier.is_empty() {
                label.to_string()
            } else {
                format!("{label} ({tier})")
            }
        }),
    }
}

/// "provider:model" from a Switch button, for a service the app knows and a
/// plain model name; anything else is ignored (the saved model runs).
fn override_of(spec: &str) -> Option<(String, String)> {
    let (p, m) = spec.split_once(':')?;
    let ok = settings::provider(p).is_some()
        && !m.is_empty()
        && m.len() <= 100
        && m.chars().all(|c| c.is_ascii_alphanumeric() || "-._/:".contains(c));
    ok.then(|| (p.to_string(), m.to_string()))
}

/// What Live may spend now: the cap minus today's spend; None without a cap.
fn live_budget(b: &crate::ledger::Budget) -> Option<f64> {
    (b.cap_usd > 0.0).then(|| (b.cap_usd - b.today_usd).max(0.0))
}

/// Recent turns are context for this long (the brain's own history: 30 min).
const RECENT_TTL: std::time::Duration = std::time::Duration::from_secs(30 * 60);
type Recent = Arc<Mutex<Vec<(std::time::Instant, RecentTurn)>>>;

/// The turns still fresh, oldest first, at most RECENT_TURNS.
fn recent_now(r: &Recent) -> Vec<RecentTurn> {
    let Ok(mut v) = r.lock() else { return Vec::new() };
    v.retain(|(t, _)| t.elapsed() < RECENT_TTL);
    let skip = v.len().saturating_sub(RECENT_TURNS);
    v.iter().skip(skip).map(|(_, t)| t.clone()).collect()
}

fn remember(r: &Recent, user: &str, assistant: &str) {
    if let Ok(mut v) = r.lock() {
        v.push((
            std::time::Instant::now(),
            RecentTurn {
                user: cap_chars(user, 600),
                assistant: cap_chars(assistant, 1500),
            },
        ));
        let skip = v.len().saturating_sub(RECENT_TURNS);
        v.drain(..skip);
    }
}

fn cap_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Freefall's side of a turn, for the next one: the outcome, then what it
/// said (the answer itself), or why it stopped.
fn assistant_line(seen: &Seen, err: Option<&String>) -> String {
    let head = match seen.result.as_deref() {
        Some("answered") => "Answered",
        Some("done_verified") => "Done (verified)",
        Some("sent_unconfirmed") => "Sent, not confirmed",
        Some("not_confirmed") => "Not confirmed",
        Some("couldnt_finish") => "Couldn't finish",
        Some("needs_you") => "Needs you",
        _ if err.is_none() => "Done",
        _ => "Couldn't finish",
    };
    let said = match &seen.answer {
        Some((text, source)) if seen.said.is_empty() => format!("{text} (read via {source})"),
        _ => seen.said.join(" "),
    };
    let why = err
        .map(|e| e.lines().next().unwrap_or("").to_string())
        .unwrap_or_default();
    [head.to_string(), said, why]
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>()
        .join(": ")
}

/// The receipt's outcome: what the evidence supports, or the user's stop.
fn receipt_outcome(ok: bool, stopped: bool, result: Option<&str>) -> &'static str {
    if stopped {
        return "stopped";
    }
    match result {
        Some("answered") => "answered",
        Some("done_verified") => "done",
        Some("sent_unconfirmed") => "sent",
        Some("not_confirmed") => "unconfirmed",
        Some("couldnt_finish") => "failed",
        Some("needs_you") => "asked",
        _ if ok => "done",
        _ => "failed",
    }
}

/// "YYYY-MM-DD", local time.
fn today() -> String {
    let t = freefall_windows::diag::now();
    format!("{:04}-{:02}-{:02}", t.year, t.month, t.day)
}

/// "YYYY-MM-DD HH:MM", local time.
fn now_text() -> String {
    let t = freefall_windows::diag::now();
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        t.year, t.month, t.day, t.hour, t.minute
    )
}

/// The date `n` days before "YYYY-MM-DD".
fn days_before(date: &str, n: i64) -> String {
    use freefall_windows::diag::{civil_from_days, days_from_civil};
    let p: Vec<i64> = date.split('-').filter_map(|x| x.parse().ok()).collect();
    if p.len() != 3 {
        return date.to_string();
    }
    let (y, m, d) = civil_from_days(days_from_civil(p[0] as i32, p[1] as u32, p[2] as u32) - n);
    format!("{y:04}-{m:02}-{d:02}")
}

/// About › Diagnostics.
fn about(engine: &Mutex<String>) -> ToUi {
    ToUi::About {
        version: env!("CARGO_PKG_VERSION").into(),
        build_id: crate::build::BUILD_ID.into(),
        engine: engine.lock().map(|e| e.clone()).unwrap_or_default(),
        log: freefall_windows::diag::current_file()
            .map(|p| p.display().to_string())
            .unwrap_or_default(),
    }
}

/// Why a task never starts on a text-only service, outside Plan only.
const BLIND: &str = "OpenCode is text only: it gets no screenshots, so it cannot act on this PC. Pick another model.";

/// How the run ended, as shown: Plan only never did anything, so it is never
/// "Done" nor "Not confirmed: check it".
fn shown_result(mode: Mode, ok: bool, result: Option<String>) -> Option<String> {
    let ended = ok || matches!(result.as_deref(), Some("not_confirmed"));
    if mode == Mode::DryRun && ended {
        Some("plan_only".into())
    } else {
        result
    }
}

fn finish(b: &Bridge, run: Result<(), String>, result: Option<String>) {
    match &run {
        Ok(()) => freefall_windows::diag::line("task", "end ok"),
        Err(e) => freefall_windows::diag::line("task", &format!("end error: {}", e.lines().next().unwrap_or(""))),
    }
    // Not confirmed is an ending of its own: neither a success nor an error.
    let unsure = matches!(
        result.as_deref(),
        Some("not_confirmed" | "sent_unconfirmed" | "plan_only")
    );
    if unsure && run.is_err() {
        b.send(ToUi::Done {
            ok: false,
            result,
            error: None,
            code: None,
            arg: None,
        });
        return;
    }
    let Err(e) = run else {
        b.send(ToUi::Done {
            ok: true,
            result,
            error: None,
            code: None,
            arg: None,
        });
        return;
    };
    let t = tidy::tidy(&e);
    if let Some(raw) = t.raw {
        b.send(ToUi::Line {
            kind: "raw".into(),
            text: raw,
        });
    }
    b.send(ToUi::Done {
        ok: false,
        result,
        error: Some(t.short),
        code: t.code,
        arg: t.arg,
    });
}

impl Controller {
    /// At launch: start the engine and check it is this app's build. The
    /// log gets `engine source=… build_id=…`; a mismatch tells the user
    /// at once (the island and the chat window), not on their first task.
    pub fn check_engine(&self) {
        let (run, b, kept) = (self.run.clone(), self.bridge.clone(), self.engine_line.clone());
        (self.set_env)(self.settings().brain_env(self.keys.as_ref()));
        self.check_keys();
        std::thread::spawn(move || {
            let a = Args {
                text: None,
                ..freefall_client_core::runner::parse_args(&[]).unwrap_or_else(|_| unreachable!("no flags"))
            };
            let ui = Ui {
                consent: Gate::new(None, true, Box::new(|_| None)),
                confirmer: None,
                drive_consent: false,
                activity: None,
                stop: None,
                before_input: None,
                aim: None,
                draw: None,
                glide_ms: 0,
                speech: None,
                expect_engine: crate::build::expect(),
            };
            let mut seen = None;
            let r = run(&a, ui, &mut |l: String| {
                if l.starts_with("engine source=") {
                    seen = Some(l);
                }
            });
            let line = seen.unwrap_or_else(|| "engine source=unknown".into());
            if let Ok(mut k) = kept.lock() {
                *k = match &r {
                    Ok(()) => line.clone(),
                    Err(e) => format!("{line} (refused: {e})"),
                };
            }
            b.send(about(&kept));
            match r {
                Ok(()) => {
                    freefall_windows::diag::line(
                        "engine",
                        &format!("{line} ok (app build_id={})", crate::build::BUILD_ID),
                    );
                    b.send(ToUi::Engine { ok: true, text: line });
                }
                Err(e) => {
                    freefall_windows::diag::line("engine", &format!("{line} refused: {e}"));
                    b.send(ToUi::Engine { ok: false, text: e });
                }
            }
        });
    }

    pub fn new(
        bridge: Arc<Bridge>,
        keys: Arc<dyn KeyStore>,
        settings_path: Option<PathBuf>,
        consent_path: Option<PathBuf>,
        os: Os,
    ) -> Self {
        Controller {
            bridge,
            keys,
            settings_path,
            consent_path,
            busy: Arc::new(AtomicBool::new(false)),
            drive_session: AtomicBool::new(false),
            stop: Arc::new(Mutex::new(None)),
            run: os.run,
            set_env: os.set_env,
            apps: os.apps,
            launch: os.launch,
            pill: os.pill,
            aim: os.aim,
            draw: os.draw,
            here: os.here,
            open_wait: task::OPEN_WAIT,
            speech: Arc::new(Mutex::new(None)),
            speech_tool: os.speech_tool,
            key_tool: os.key_tool,
            downloading: Arc::new(AtomicBool::new(false)),
            engine_line: Arc::new(Mutex::new("not checked yet".into())),
            recent: Arc::new(Mutex::new(Vec::new())),
            model_override: Mutex::new(None),
            live: os.live,
            arabic: AtomicBool::new(false),
            live_mute: Arc::new(Mutex::new(None)),
        }
    }

    /// Ask each service of the chosen model whether its key works, at launch
    /// and after a new key: a broken backup shows now, not when a task needs it.
    fn check_keys(&self) {
        let Some(tool) = self.key_tool.clone() else { return };
        let b = self.bridge.clone();
        std::thread::spawn(move || match tool() {
            Ok(lines) => {
                for k in lines.iter().filter_map(|l| serde_json::from_str::<KeyState>(l).ok()) {
                    freefall_windows::diag::line("keys", &format!("{} ({}): {}", k.service, k.model, k.state));
                    if k.state != "ok" {
                        b.send(ToUi::KeyProblem {
                            service: k.service,
                            model: k.model,
                            state: k.state,
                        });
                    }
                }
            }
            Err(e) => freefall_windows::diag::line("keys", &format!("not checked: {e}")),
        });
    }

    /// Check or download the on-device speech model; the page gets
    /// `speech_model` messages as it goes.
    fn speech_model(&self, install: bool) {
        let b = self.bridge.clone();
        let Some(tool) = self.speech_tool.clone() else {
            b.send(ToUi::SpeechModel(crate::voice::State::Unavailable {
                why: "on-device speech is not available in this build".into(),
            }));
            return;
        };
        if install && self.downloading.swap(true, Ordering::SeqCst) {
            return; // already downloading: its progress keeps coming
        }
        let downloading = self.downloading.clone();
        std::thread::spawn(move || {
            let mut last = None;
            let action = if install { "install" } else { "status" };
            let r = tool(action, &mut |line| {
                let s = if install {
                    crate::voice::install_line(line)
                } else {
                    crate::voice::status_line(line)
                };
                if let Some(s) = s {
                    last = Some(s.clone());
                    b.send(ToUi::SpeechModel(s));
                }
            });
            if install {
                downloading.store(false, Ordering::SeqCst);
            }
            match (r, last) {
                (Err(why), _) => b.send(ToUi::SpeechModel(crate::voice::State::Failed { why })),
                (Ok(()), None) => b.send(ToUi::SpeechModel(crate::voice::State::Unknown)),
                _ => {}
            }
        });
    }

    /// Keep a push to talk until the page sends it (`Run` with `spoken`)
    /// or drops it. A newer recording replaces an older one.
    pub fn hold_speech(&self, pcm: Vec<i16>) {
        if let Ok(mut s) = self.speech.lock() {
            *s = Some((pcm, std::time::Instant::now()));
        }
    }

    fn take_speech(&self) -> Option<Vec<i16>> {
        let held = self.speech.lock().ok()?.take()?;
        (held.1.elapsed() < SPEECH_KEEP).then_some(held.0)
    }

    /// The real app's paths: settings in %APPDATA%, consent where the
    /// terminal client keeps it (one yes covers both).
    pub fn default_paths() -> (Option<PathBuf>, Option<PathBuf>) {
        (settings::default_path(), consent::default_path())
    }

    pub fn busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    pub fn handle(&self, body: &str) -> Effect {
        let m = match msg::parse(body) {
            Ok(m) => m,
            Err(e) => {
                self.bridge.send(ToUi::Line {
                    kind: "error".into(),
                    text: e,
                });
                return Effect::None;
            }
        };
        match m {
            FromUi::Ready => {
                self.bridge.send(self.settings_msg());
                self.bridge.send(ToUi::Budget(self.budget()));
                self.bridge.send(ToUi::History {
                    receipts: self
                        .history_path()
                        .map(|p| History::load(&p).receipts)
                        .unwrap_or_default(),
                });
                self.bridge.send(about(&self.engine_line));
                self.bridge.send(ToUi::DriveSession {
                    on: self.drive_session.load(Ordering::SeqCst),
                });
            }
            FromUi::ClearHistory => {
                if let Ok(mut r) = self.recent.lock() {
                    r.clear();
                }
                if let Some(p) = self.history_path() {
                    let _ = History::default().save(&p);
                }
                self.bridge.send(ToUi::History { receipts: Vec::new() });
            }
            FromUi::OpenLogs => return Effect::OpenLogs,
            FromUi::Run {
                text,
                mode,
                app,
                drive_ok,
                spoken,
                model,
            } => {
                if let Ok(mut o) = self.model_override.lock() {
                    *o = model.and_then(|m| override_of(&m));
                }
                if spoken {
                    match self.take_speech() {
                        Some(pcm) => self.run_task(SPOKEN, &mode, &app, drive_ok, Some(pcm)),
                        None => self.fail("That recording is gone. Hold the talk key and say it again.".into()),
                    }
                } else {
                    self.run_task(&text, &mode, &app, drive_ok, None);
                }
            }
            FromUi::DropSpeech => {
                self.take_speech();
            }
            FromUi::Show => return Effect::Show,
            FromUi::SpeechModel { install } => self.speech_model(install),
            FromUi::Answer { id, text } => {
                self.bridge.answer(id, text);
            }
            FromUi::SaveSettings {
                provider,
                model,
                key,
                max_turns,
                hotkey,
                always_on_top,
                trust,
                trusted_apps,
                send_sites,
                cursor_speed,
                sounds,
                talk_key,
                voice_local,
                island_idle,
                daily_cap_usd,
                show_aed,
                debug_frames,
                instant,
                auto_model,
            } => {
                // The trust lists and talk key are checked first: a bad
                // entry saves nothing.
                let lists = crate::trust::clean_apps(&trusted_apps)
                    .and_then(|apps| Ok((apps, crate::trust::clean_sites(&send_sites)?)))
                    .and_then(|l| match &talk_key {
                        Some(k) => crate::ptt::parse(k).map(|_| l),
                        None => Ok(l),
                    });
                let r = lists.and_then(|(apps, sites)| {
                    self.save(&provider, &model, &key, max_turns, &hotkey, always_on_top)?;
                    let mut s = self.settings();
                    s.trust = trust;
                    s.trusted_apps = apps;
                    s.send_sites = sites;
                    if let Some(c) = cursor_speed {
                        s.cursor_speed = c;
                    }
                    if let Some(on) = sounds {
                        s.sounds = on;
                    }
                    if let Some(k) = talk_key {
                        s.talk_key = k.trim().to_string();
                    }
                    if let Some(v) = voice_local {
                        s.voice_local = v;
                    }
                    if let Some(v) = island_idle {
                        s.island_idle = v;
                    }
                    if let Some(v) = daily_cap_usd.filter(|v| v.is_finite() && *v >= 0.0 && *v <= 1000.0) {
                        s.daily_cap_usd = v;
                    }
                    if let Some(v) = show_aed {
                        s.show_aed = v;
                    }
                    if let Some(v) = debug_frames {
                        s.debug_frames = v;
                    }
                    if let Some(v) = instant {
                        s.instant = v;
                    }
                    if let Some(v) = auto_model {
                        s.auto_model = v;
                    }
                    settings::save(self.settings_path.as_deref(), &s)
                });
                let saved = r.is_ok();
                self.bridge.send(ToUi::Saved {
                    ok: saved,
                    error: r.err(),
                });
                self.bridge.send(self.settings_msg());
                self.bridge.send(ToUi::Budget(self.budget()));
                if saved {
                    return Effect::Prefs(self.prefs());
                }
            }
            FromUi::ForgetKey { provider } => {
                let r = settings::provider(&provider)
                    .ok_or_else(|| "unknown model service".to_string())
                    .and_then(|p| self.keys.delete(p.key_env));
                self.bridge.send(ToUi::Saved {
                    ok: r.is_ok(),
                    error: r.err(),
                });
                self.bridge.send(self.settings_msg());
            }
            FromUi::Hide => return Effect::Hide,
            FromUi::Stop => self.stop_task(),
            FromUi::DriveRevoke => {
                self.allow_drive(false);
                self.stop_task();
            }
            FromUi::Wait { keep } => self.wait_answer(keep),
            FromUi::Live { on: true, drive_ok } => self.start_live(drive_ok),
            FromUi::Live { on: false, .. } => self.stop_task(),
            FromUi::LiveMute { muted } => self.mute_live(muted),
            FromUi::Steer { text } => self.steer(&text),
            FromUi::ClearDrawings => {
                self.drawings_removed(None);
                return Effect::ClearDrawings;
            }
            FromUi::ListApps => self.bridge.send(ToUi::Apps { apps: (self.apps)() }),
            FromUi::LaunchApp { name } => {
                let name = name.trim().trim_end_matches(".exe").to_string();
                let r = task::valid_app_name(&name).and_then(|_| (self.launch)(&name));
                self.bridge.send(ToUi::Launched {
                    name,
                    ok: r.is_ok(),
                    error: r.err(),
                });
            }
        }
        Effect::None
    }

    /// The window preferences as saved.
    pub fn prefs(&self) -> Prefs {
        let s = self.settings();
        Prefs {
            always_on_top: s.always_on_top,
            hotkey: s.hotkey,
            sounds: s.sounds,
            talk_key: s.talk_key,
            island_idle: s.island_idle,
        }
    }

    fn settings(&self) -> Settings {
        settings::load(self.settings_path.as_deref())
    }

    fn settings_msg(&self) -> ToUi {
        let s = self.settings();
        ToUi::Settings {
            provider: s.provider().id.into(),
            model: s.model.clone(),
            providers: Settings::providers(self.keys.as_ref()),
            drive_notice: confirm::DRIVE_NOTICE.into(),
            presets: crate::presets::presets(),
            max_turns: s.max_turns,
            max_turns_limit: settings::MAX_TURNS,
            // Empty while the user has chosen none, so a save keeps the
            // fallback list (the page shows the default as a placeholder).
            hotkey: s.hotkey.clone(),
            always_on_top: s.always_on_top,
            trust: s.trust,
            trusted_apps: s.trusted_apps.clone(),
            send_sites: s.send_sites.clone(),
            ai_sites: crate::trust::AI_CHAT_SITES.iter().map(|s| s.to_string()).collect(),
            cursor_speed: s.cursor_speed,
            sounds: s.sounds,
            talk_key: s.talk_key.clone(),
            talk_keys: crate::ptt::KEYS.iter().map(|(k, _)| k.to_string()).collect(),
            voice_local: s.voice_local,
            island_idle: s.island_idle,
            daily_cap_usd: s.daily_cap_usd,
            show_aed: s.show_aed,
            debug_frames: s.debug_frames,
            instant: s.instant,
            auto_model: s.auto_model,
            voice: if s.stt(self.keys.as_ref()).0 == settings::GEMINI_STT {
                "gemini".into()
            } else {
                "local".into()
            },
        }
    }

    fn save(
        &self,
        provider: &str,
        model: &str,
        key: &str,
        max_turns: u32,
        hotkey: &str,
        always_on_top: bool,
    ) -> Result<(), String> {
        let (s, key) = settings::validate_all(provider, model, key, max_turns, hotkey, always_on_top)?;
        if let Some(key) = key {
            self.keys.set(s.provider().key_env, &key)?;
            settings::save(self.settings_path.as_deref(), &s)?;
            if !self.busy() {
                (self.set_env)(self.settings().brain_env(self.keys.as_ref()));
                self.check_keys();
            }
            return Ok(());
        }
        settings::save(self.settings_path.as_deref(), &s)
    }

    /// A file kept beside the settings (spend.json, history.json).
    fn data_file(settings: Option<&std::path::Path>, name: &str) -> Option<PathBuf> {
        settings.and_then(|p| p.parent()).map(|d| d.join(name))
    }

    fn ledger_path(&self) -> Option<PathBuf> {
        Self::data_file(self.settings_path.as_deref(), "spend.json")
    }

    fn history_path(&self) -> Option<PathBuf> {
        Self::data_file(self.settings_path.as_deref(), "history.json")
    }

    /// Today's Budget from the ledger and the settings.
    pub fn budget(&self) -> crate::ledger::Budget {
        let s = self.settings();
        let l = self.ledger_path().map(|p| Ledger::load(&p)).unwrap_or_default();
        crate::ledger::budget(&l, &today(), s.daily_cap_usd, s.show_aed, days_before)
    }

    /// Stop the running task as Esc twice does, and deny the question it
    /// waits on, if any. Nothing to stop: nothing happens.
    /// The page's language (the app forwards the page's "lang").
    pub fn set_arabic(&self, arabic: bool) {
        self.arabic.store(arabic, Ordering::SeqCst);
    }

    /// Live's Mute (island or drawer): Live stays on, the microphone is not sent.
    pub fn mute_live(&self, muted: bool) {
        if let Some(m) = self.live_mute.lock().ok().and_then(|m| m.clone()) {
            m.store(muted, Ordering::SeqCst);
            freefall_windows::diag::line("live", if muted { "muted" } else { "unmuted" });
            self.bridge.send(ToUi::LiveMuted { muted });
        }
    }

    /// Live on (Phase 4): Drive's rules (the Drive dialog, a confirmer that
    /// denies by default), the daily cap, and one session at a time.
    pub fn start_live(&self, drive_ok: bool) {
        let s = self.settings();
        let arabic = self.arabic.load(Ordering::SeqCst);
        let Some(live) = self.live.clone() else {
            return self.fail("Live is not available in this build.".into());
        };
        if !drive_ok {
            return self.fail("Live runs only after you allow it in the Drive dialog.".into());
        }
        let vendor = s.live_provider.split(':').next().unwrap_or_default();
        let gemini = settings::provider("gemini")
            .map(|p| p.key_env)
            .unwrap_or("GEMINI_API_KEY");
        if vendor.starts_with("gemini") && self.keys.get(gemini).is_none() && std::env::var_os(gemini).is_none() {
            return self.fail("Live uses Google Gemini Live: add your Google Gemini key in Settings first.".into());
        }
        let b = self.budget();
        if b.cap_usd > 0.0 && b.today_usd >= b.cap_usd {
            self.bridge.send(ToUi::Live {
                state: "off".into(),
                muted: false,
                notice: Some(crate::live_audio::cap_notice(arabic).into()),
            });
            return;
        }
        // What the consent screen names: the whole screen, as in Drive.
        let a = match task::args("Live", "drive", "", 0) {
            Ok(a) => a,
            Err(e) => return self.fail(e),
        };
        if self.busy.swap(true, Ordering::SeqCst) {
            return self.fail("A task is already running. Press Esc twice to stop it.".into());
        }
        (self.set_env)(s.brain_env(self.keys.as_ref()));
        freefall_windows::diag::line(
            "live",
            &format!("start {} cap_left={:?}", s.live_provider, live_budget(&b)),
        );
        let muted = Arc::new(AtomicBool::new(false));
        if let Ok(mut m) = self.live_mute.lock() {
            *m = Some(muted.clone());
        }
        let stop = StopHandle::new();
        if let Ok(mut slot) = self.stop.lock() {
            *slot = Some(stop.clone());
        }
        self.bridge.send(ToUi::Busy {
            busy: true,
            drive: true,
        });
        self.bridge.send(ToUi::Live {
            state: "starting".into(),
            muted: false,
            notice: None,
        });
        let trust_cfg = crate::trust::Trust {
            drive: true,
            ..s.trust()
        };
        let here: crate::trust::WhereFn = match self.here.clone() {
            Some(h) => h,
            None => Arc::new(crate::trust::Where::default),
        };
        let (b2, busy, consent_path, stop_slot, mute_slot) = (
            self.bridge.clone(),
            self.busy.clone(),
            self.consent_path.clone(),
            self.stop.clone(),
            self.live_mute.clone(),
        );
        let (pill, aim, draw) = (self.pill.clone(), self.aim.clone(), self.draw.clone());
        let (ledger, history, cap, aed) = (self.ledger_path(), self.history_path(), s.daily_cap_usd, s.show_aed);
        let setup = LiveSetup {
            provider: s.live_provider.clone(),
            speak: s.live_speak,
            budget_usd: live_budget(&b),
            muted,
            arabic,
            notice: {
                let b = self.bridge.clone();
                Arc::new(move |text: String| {
                    b.send(ToUi::Line {
                        kind: "log".into(),
                        text,
                    })
                })
            },
        };
        let glide = s.glide_ms();
        std::thread::spawn(move || {
            let started = (now_text(), std::time::Instant::now());
            let mut tl = Timeline::new(timeline::default_max_turns(Mode::Drive));
            let mut status = crate::live_ui::LiveStatus::default();
            let spent: Arc<Mutex<(String, f64)>> = Arc::new(Mutex::new((String::new(), 0.0)));
            let spent_in = spent.clone();
            let tb = b2.clone();
            let ui = Ui {
                consent: Gate::new(consent_path, false, bridge::consent_ask(b2.clone()))
                    .sharing(freefall_windows::disclosure(&a)),
                confirmer: Some(crate::trust::confirmer(b2.clone(), trust_cfg, here)),
                drive_consent: true,
                activity: Some(Box::new(move |act: &Activity| {
                    if let Some(st) = status.on(act) {
                        tb.send(ToUi::Live {
                            state: st.as_str().into(),
                            muted: false,
                            notice: None,
                        });
                    }
                    match act {
                        Activity::LiveHeard { user, text, is_final } => tb.send(ToUi::LiveHeard {
                            user: *user,
                            text: text.clone(),
                            is_final: *is_final,
                        }),
                        // The spend so far: the new part goes into today's ledger.
                        Activity::LiveSpent { model, cost_usd } => {
                            let delta = spent_in.lock().map_or(0.0, |mut s| {
                                let d = (cost_usd - s.1).max(0.0);
                                *s = (model.clone(), s.1.max(*cost_usd));
                                d
                            });
                            if let Some(p) = &ledger {
                                let mut l = Ledger::load(p);
                                l.add_cost(&today(), model, delta);
                                let _ = l.save(p);
                                tb.send(ToUi::Budget(crate::ledger::budget(&l, &today(), cap, aed, days_before)));
                            }
                        }
                        _ => {}
                    }
                    for m in tl.on(act) {
                        tb.send(m);
                    }
                })),
                stop: Some(stop),
                before_input: pill.map(|p| p()),
                aim: aim.map(|a| a()),
                draw: draw.map(|d| d()),
                glide_ms: glide,
                speech: None,
                expect_engine: crate::build::expect(),
            };
            let mut out = |l: String| freefall_windows::diag::line("live", &l);
            let arabic = setup.arabic;
            let end = live(setup, ui, &mut out);
            let notice = match &end {
                Ok(e) if e.reason.as_deref() == Some("daily_cap") => {
                    Some(crate::live_audio::cap_notice(arabic).to_string())
                }
                Ok(e) => e.error.clone().filter(|e| !e.is_empty()),
                Err(e) => Some(tidy::tidy(e).short),
            };
            freefall_windows::diag::line("live", &format!("ended: {notice:?}"));
            // The receipt: one per Live session, with what it spent.
            let (model, cost) = spent.lock().map(|s| s.clone()).unwrap_or_default();
            if let Some(p) = &history {
                let mut h = History::load(p);
                h.push(Receipt {
                    at: started.0,
                    mode: "live".into(),
                    title: "Live".into(),
                    outcome: if end.is_ok() { "done" } else { "failed" }.into(),
                    detail: notice.clone(),
                    turns: 0,
                    seconds: started.1.elapsed().as_secs() as u32,
                    usage: (cost > 0.0).then_some(TaskUsage {
                        model,
                        calls: 0,
                        input_tokens: 0,
                        output_tokens: 0,
                        cost_usd: Some(cost),
                        estimated: true,
                    }),
                });
                let _ = h.save(p);
                b2.send(ToUi::History { receipts: h.receipts });
            }
            if let Ok(mut m) = mute_slot.lock() {
                *m = None;
            }
            if let Ok(mut slot) = stop_slot.lock() {
                *slot = None;
            }
            busy.store(false, Ordering::SeqCst);
            b2.send(ToUi::Live {
                state: "off".into(),
                muted: false,
                notice,
            });
            b2.send(ToUi::Busy {
                busy: false,
                drive: false,
            });
        });
    }

    /// The waiting card's Keep waiting or Cancel, from the island or the drawer.
    pub fn wait_answer(&self, keep: bool) {
        if let Some(h) = self.stop.lock().ok().and_then(|s| s.clone()) {
            h.request_wait(keep);
        }
    }

    /// The user removed Show me drawings (× on one: Some(ids); Clear: None).
    /// A running task's model is told, so it does not draw them again.
    pub fn drawings_removed(&self, dismissed: Option<Vec<String>>) {
        if let Some(h) = self.stop.lock().ok().and_then(|s| s.clone()) {
            h.request_draw_event(dismissed);
        }
    }

    /// Words typed while a task or Live runs: queued for the session, which
    /// sends them as input.steer at its next check. Nothing stops.
    pub fn steer(&self, text: &str) {
        let text: String = text.trim().chars().take(STEER_MAX_CHARS).collect();
        if text.is_empty() {
            return;
        }
        let running = self.busy.load(Ordering::SeqCst);
        let handle = self.stop.lock().ok().and_then(|s| s.clone());
        let accepted = match handle {
            Some(h) if running && !h.is_requested() => {
                h.request_steer(&text);
                freefall_windows::diag::line("steer", &format!("{} chars", text.chars().count()));
                true
            }
            _ => false,
        };
        self.bridge.send(ToUi::Steered { accepted, text });
    }

    pub fn stop_task(&self) {
        if let Some(h) = self.stop.lock().ok().and_then(|s| s.clone()) {
            h.request_stop();
            self.bridge.deny_all();
        }
    }

    /// The user's yes to acting holds until they take it back or the app
    /// closes. It covers only that acting may start: every send, payment,
    /// deletion and the like still asks, and still denies by itself.
    fn allow_drive(&self, on: bool) {
        if self.drive_session.swap(on, Ordering::SeqCst) != on {
            freefall_windows::diag::line("consent", if on { "act: allowed" } else { "act: taken back" });
        }
        self.bridge.send(ToUi::DriveSession { on });
    }

    fn fail(&self, why: String) {
        finish(&self.bridge, Err(why), None);
    }

    fn run_task(&self, text: &str, mode: &str, app: &str, drive_ok: bool, speech: Option<Vec<i16>>) {
        let mut s = self.settings();
        // A model problem card's Switch: this run only, never saved.
        if let Some((provider, model)) = self.model_override.lock().ok().and_then(|mut o| o.take()) {
            freefall_windows::diag::line("task", &format!("this run uses {provider}:{model}"));
            s.provider = provider;
            s.model = model;
        }
        let mut a = match task::args(text, mode, app, s.max_turns) {
            Ok(a) => a,
            Err(e) => return self.fail(e),
        };
        // Follow-ups ("yes, do it") read in context: the last few turns.
        a.recent = recent_now(&self.recent);
        // Stuck on a Fast model: one switch to the Strong one of the same
        // service, only while today's spend is under the daily cap.
        a.escalate_to = crate::presets::stronger(&s.provider, s.model())
            .filter(|_| {
                let b = self.budget();
                b.cap_usd <= 0.0 || b.today_usd < b.cap_usd
            })
            .map(|m| format!("{}:{m}", s.provider));
        // wait_answer may ask the model to read a reply from the screenshot
        // (it already sees the screen with the user's consent) while today's
        // spend is under the cap; otherwise only UI Automation and OCR read.
        a.vision_read = {
            let b = self.budget();
            b.cap_usd <= 0.0 || b.today_usd < b.cap_usd
        };
        // Extra turns to finish an open checklist: only within today's cap.
        a.budget_usd = live_budget(&self.budget());
        let p = s.provider();
        if p.id == settings::POOL_ID && !settings::pool_ready(&*self.keys) {
            return self.fail(
                "Free (auto) needs at least one free key: Gemini (aistudio.google.com), OpenRouter or Groq. \
                 Pick that service in Settings, paste its key, then pick Free (auto) again."
                    .to_string(),
            );
        }
        if !p.key_env.is_empty() && self.keys.get(p.key_env).is_none() && std::env::var_os(p.key_env).is_none() {
            return self.fail(format!("Add your {} API key in Settings first.", p.label));
        }
        // Acting needs eyes: this service never gets the screenshot.
        if p.id == settings::TEXT_ONLY_ID && a.mode != Mode::DryRun {
            let keyed: Vec<&str> = settings::PROVIDERS
                .iter()
                .filter(|p| self.keys.get(p.key_env).is_some())
                .map(|p| p.id)
                .collect();
            let now = (s.provider.clone(), s.model().to_string());
            self.bridge.send(model_problem("blind", BLIND, &now, &keyed));
            return self.fail(BLIND.into());
        }
        let drive_ok = drive_ok || self.drive_session.load(Ordering::SeqCst);
        if a.mode == Mode::Drive && !drive_ok {
            return self.fail("Drive mode runs only after you allow it in the Drive dialog.".into());
        }
        if self.busy.swap(true, Ordering::SeqCst) {
            return self.fail("A task is already running. Press Esc twice to stop it.".into());
        }
        (self.set_env)(s.brain_env(self.keys.as_ref()));
        let drive = a.mode == Mode::Drive;
        if drive {
            self.allow_drive(true);
        }
        let spoken = speech.is_some();
        freefall_windows::diag::line("task", &format!("start mode={} spoken={spoken}", a.mode.as_str()));
        self.bridge.send(ToUi::Busy { busy: true, drive });
        let pill = if drive { self.pill.clone() } else { None };
        // Plan only never acts, so it never aims.
        let aim = if matches!(a.mode, Mode::Drive | Mode::Background) {
            self.aim.clone()
        } else {
            None
        };
        // Every mode may draw: Show me (Guide) is for it, and a Drive task may point too.
        let draw = self.draw.clone();
        let max_turns = s.max_turns.min(settings::MAX_TURNS);
        let (ledger_path, history_path) = (self.ledger_path(), self.history_path());
        // For a model problem card's Switch: the model of this run, and the
        // services a key is stored for.
        let now_model = (s.provider.clone(), s.model().to_string());
        let keyed: Vec<&'static str> = settings::PROVIDERS
            .iter()
            .filter(|p| self.keys.get(p.key_env).is_some() || std::env::var_os(p.key_env).is_some())
            .map(|p| p.id)
            .collect();
        let recent = self.recent.clone();
        let typed = text.to_string();
        let stop = StopHandle::new();
        if let Ok(mut s) = self.stop.lock() {
            *s = Some(stop.clone());
        }
        let (b, run, busy, consent_path, stop_slot, apps, launch) = (
            self.bridge.clone(),
            self.run.clone(),
            self.busy.clone(),
            self.consent_path.clone(),
            self.stop.clone(),
            self.apps.clone(),
            self.launch.clone(),
        );
        let open_wait = self.open_wait;
        // Where a question's keys go: in "In one app" always the bound app
        // (its address bar only when it is the app in front); else the app
        // with the keyboard.
        let trust_cfg = crate::trust::Trust {
            drive: a.mode == Mode::Drive,
            ..s.trust()
        };
        let os_here = self.here.clone();
        let bound = if a.mode == Mode::Background {
            a.private.as_deref().map(crate::trust::app_key)
        } else {
            None
        };
        let here: crate::trust::WhereFn = Arc::new(move || {
            let w = os_here.as_ref().map(|f| f()).unwrap_or_default();
            match &bound {
                Some(t) => crate::trust::Where {
                    app: Some(t.clone()),
                    host: w.host.filter(|_| w.app.as_deref() == Some(t.as_str())),
                },
                None => w,
            }
        });
        std::thread::spawn(move || {
            // The live timeline: one card per step, as the task runs.
            let max = if max_turns > 0 {
                max_turns
            } else {
                timeline::default_max_turns(a.mode)
            };
            let mut tl = Timeline::new(max);
            let plan_only = a.mode == Mode::DryRun;
            if spoken {
                tl.await_words();
            }
            let tb = b.clone();
            // The receipt: what the brain called the task, how many turns
            // it took, and what it spent (also added to today's ledger).
            let started = (now_text(), std::time::Instant::now());
            let seen: Arc<Mutex<Seen>> = Arc::new(Mutex::new(Seen::default()));
            let seen_in = seen.clone();
            let (ledger, cap, aed) = (ledger_path.clone(), s.daily_cap_usd, s.show_aed);
            let (now_model, keyed) = (now_model.clone(), keyed.clone());
            let stopped = stop.clone();
            let ui = Ui {
                consent: Gate::new(consent_path, false, bridge::consent_ask(b.clone()))
                    .sharing(freefall_windows::disclosure(&a)),
                // The user's trust settings answer what they cover; the rest asks.
                confirmer: Some(crate::trust::confirmer(b.clone(), trust_cfg, here)),
                drive_consent: a.mode == Mode::Drive && drive_ok,
                activity: Some(Box::new(move |act: &Activity| {
                    match act {
                        Activity::Takeover { by } => {
                            freefall_windows::diag::line("takeover", &format!("interrupted by: {by}"));
                        }
                        Activity::Task { title, .. } if !title.trim().is_empty() => {
                            if let Ok(mut s) = seen_in.lock() {
                                s.title.get_or_insert_with(|| title.clone());
                            }
                        }
                        Activity::Turn { turn, .. } => {
                            if let Ok(mut s) = seen_in.lock() {
                                s.turns = s.turns.max(*turn);
                            }
                        }
                        Activity::Say { text } => {
                            if let Ok(mut s) = seen_in.lock() {
                                s.said.push(text.clone());
                            }
                        }
                        Activity::Outcome { result } => {
                            if let Ok(mut s) = seen_in.lock() {
                                s.result = Some(result.clone());
                            }
                        }
                        Activity::Waiting {
                            app,
                            max_wait_s,
                            keeps_left,
                            active,
                        } => tb.send(ToUi::Waiting {
                            app: app.clone(),
                            max_wait_s: *max_wait_s,
                            keeps_left: *keeps_left,
                            active: *active,
                        }),
                        Activity::Answer { text, source } => {
                            if let Ok(mut s) = seen_in.lock() {
                                s.answer = Some((text.clone(), source.clone()));
                            }
                            tb.send(ToUi::Answer {
                                text: text.clone(),
                                source: source.clone(),
                            });
                        }
                        Activity::ModelSlow { .. } => {
                            tb.send(model_problem("slow", "The model is slow today.", &now_model, &keyed));
                        }
                        Activity::ModelWaiting { active, wait_s, reason } => {
                            freefall_windows::diag::line(
                                "task",
                                &if *active {
                                    format!("waiting for a model ({reason}), asking again in {wait_s:.0} s")
                                } else {
                                    "asking the model again".to_string()
                                },
                            );
                            tb.send(ToUi::ModelWaiting {
                                active: *active,
                                wait_s: *wait_s,
                                reason: reason.clone(),
                            });
                            let label = if *active { "Waiting for the model" } else { "Thinking" };
                            tb.send(ToUi::Status { label: label.into() });
                        }
                        Activity::BrainError { code, message } if code.starts_with("model_") => {
                            tb.send(model_problem(&code["model_".len()..], message, &now_model, &keyed));
                        }
                        Activity::Spent(u) => {
                            if let Ok(mut s) = seen_in.lock() {
                                s.usage = Some(u.clone());
                            }
                            if let Some(p) = &ledger {
                                let mut l = Ledger::load(p);
                                l.add(&today(), u);
                                let _ = l.save(p);
                                tb.send(ToUi::Budget(crate::ledger::budget(&l, &today(), cap, aed, days_before)));
                            }
                        }
                        _ => {}
                    }
                    for mut m in tl.on(act) {
                        if let ToUi::WorkStep { planned, .. } = &mut m {
                            *planned = plan_only;
                        }
                        tb.send(m);
                    }
                })),
                stop: Some(stop),
                // Drive only: the pill moves out of the pointer's way.
                before_input: pill.map(|make| make()),
                aim: aim.map(|make| make()),
                draw: draw.map(|make| make()),
                glide_ms: s.glide_ms(),
                speech,
                expect_engine: crate::build::expect(),
            };
            // The end-of-run lines (ids, results, released keys) go to the raw log.
            let lb = b.clone();
            let mut out = move |line: String| {
                lb.send(ToUi::Line {
                    kind: "raw".into(),
                    text: line,
                });
            };
            // "In one app" with the app closed: open it, then run.
            let opened = match (a.mode, a.private.as_deref()) {
                (Mode::Background, Some(name)) => {
                    task::open_if_closed(name, apps.as_ref(), launch.as_ref(), open_wait, OPEN_POLL, &mut || {
                        b.send(ToUi::Status { label: OPENING.into() })
                    })
                    .map(|_| ())
                }
                _ => Ok(()),
            };
            let result = opened.and_then(|()| run(&a, ui, &mut out));
            let seen = seen.lock().map(|s| s.clone()).unwrap_or_default();
            let title = seen.title.clone().unwrap_or_else(|| typed.clone());
            let receipt = Receipt {
                at: started.0,
                mode: a.mode.as_str().to_string(),
                title: title.clone(),
                outcome: receipt_outcome(result.is_ok(), stopped.is_requested(), seen.result.as_deref()).into(),
                // The answer read from the other app stays in the receipt,
                // with its source; otherwise why it did not finish.
                detail: match &seen.answer {
                    Some((text, source)) => Some(format!("[{source}] {}", cap_chars(text, 2000))),
                    None => result
                        .as_ref()
                        .err()
                        .map(|e| e.lines().next().unwrap_or("").to_string()),
                },
                turns: seen.turns,
                seconds: started.1.elapsed().as_secs() as u32,
                usage: seen.usage.clone(),
            };
            if !title.trim().is_empty() {
                remember(&recent, &title, &assistant_line(&seen, result.as_ref().err()));
            }
            if let Some(p) = &history_path {
                let mut h = History::load(p);
                h.push(receipt.clone());
                let _ = h.save(p);
            }
            let shown = shown_result(a.mode, result.is_ok(), seen.result.clone());
            finish(&b, result, shown);
            b.send(ToUi::Receipt(receipt));
            if let Ok(mut s) = stop_slot.lock() {
                *s = None;
            }
            busy.store(false, Ordering::SeqCst);
            b.send(ToUi::Busy { busy: false, drive });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_switch_names_a_known_service_and_a_plain_model_only() {
        assert_eq!(
            override_of("gemini:gemini-3.5-flash-lite"),
            Some(("gemini".into(), "gemini-3.5-flash-lite".into()))
        );
        assert_eq!(override_of("evil:x"), None);
        assert_eq!(override_of("openrouter:"), None);
        assert_eq!(override_of("openrouter:a b"), None);
    }

    #[test]
    fn model_problem_cards_offer_a_switch_or_settings() {
        let now = ("openrouter".to_string(), "anthropic/claude-haiku-5.5".to_string());
        match model_problem(
            "credits",
            "Your OpenRouter credits ran out.",
            &now,
            &["openrouter", "gemini"],
        ) {
            ToUi::ModelProblem {
                switch_to,
                switch_label,
                ..
            } => {
                assert_eq!(switch_to.as_deref(), Some("gemini:gemini-3.5-flash-lite"));
                assert_eq!(switch_label.as_deref(), Some("Google Gemini (fast)"));
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            model_problem(
                "key",
                "Your OpenRouter key was refused.",
                &now,
                &["openrouter", "gemini"]
            ),
            ToUi::ModelProblem { switch_to: None, .. }
        ));
    }

    #[test]
    fn recent_turns_keep_the_last_five_capped_and_oldest_first() {
        let r: Recent = Arc::new(Mutex::new(Vec::new()));
        for i in 0..8 {
            remember(&r, &format!("q{i}"), &"a".repeat(3000));
        }
        let v = recent_now(&r);
        assert_eq!(
            v.iter().map(|t| t.user.as_str()).collect::<Vec<_>>(),
            ["q3", "q4", "q5", "q6", "q7"]
        );
        assert_eq!(v[0].assistant.chars().count(), 1500);
    }

    #[test]
    fn the_next_turn_sees_the_answer_itself_and_how_it_ended() {
        let seen = Seen {
            said: vec!["Freefall: your PC, done for you.".into()],
            result: Some("answered".into()),
            ..Seen::default()
        };
        assert_eq!(
            assistant_line(&seen, None),
            "Answered: Freefall: your PC, done for you."
        );
        let failed = Seen {
            result: Some("couldnt_finish".into()),
            ..Seen::default()
        };
        assert_eq!(
            assistant_line(&failed, Some(&"no window\nraw".to_string())),
            "Couldn't finish: no window"
        );
    }

    #[test]
    fn receipts_say_what_the_evidence_supports() {
        assert_eq!(receipt_outcome(true, false, Some("answered")), "answered");
        assert_eq!(
            receipt_outcome(true, false, Some("couldnt_finish")),
            "failed",
            "a promise is never done"
        );
        assert_eq!(receipt_outcome(true, false, Some("sent_unconfirmed")), "sent");
        assert_eq!(receipt_outcome(false, false, Some("not_confirmed")), "unconfirmed");
        assert_eq!(receipt_outcome(false, true, Some("done_verified")), "stopped");
        assert_eq!(receipt_outcome(true, false, None), "done", "an older brain");
    }

    #[test]
    fn days_before_crosses_months_years_and_leap_days() {
        assert_eq!(days_before("2026-03-01", 1), "2026-02-28");
        assert_eq!(days_before("2028-03-01", 1), "2028-02-29");
        assert_eq!(days_before("2027-01-03", 6), "2026-12-28");
        assert_eq!(days_before("2026-12-19", 0), "2026-12-19");
        assert_eq!(days_before("not a date", 3), "not a date");
    }
    use crate::settings::MemKeys;
    use freefall_client_core::protocol::ConfirmRequest;
    use std::sync::Mutex;
    use std::time::Duration;

    struct H {
        c: Controller,
        sent: Arc<Mutex<Vec<ToUi>>>,
        env: Arc<Mutex<Vec<(String, String)>>>,
        keys: Arc<MemKeys>,
        dir: PathBuf,
    }

    fn harness(name: &str, run: RunFn) -> H {
        let dir = std::env::temp_dir().join(format!("freefall-gui-ctl-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sent = Arc::new(Mutex::new(Vec::new()));
        let s = sent.clone();
        let env = Arc::new(Mutex::new(Vec::new()));
        let e = env.clone();
        let keys = Arc::new(MemKeys::default());
        let c = Controller::new(
            Bridge::new(Arc::new(move |m| s.lock().unwrap().push(m))),
            keys.clone(),
            Some(dir.join("gui.json")),
            Some(dir.join("consent.json")),
            Os {
                live: None,
                pill: None,
                aim: None,
                draw: None,
                here: None,
                speech_tool: None,
                key_tool: None,
                run,
                set_env: Arc::new(move |v| *e.lock().unwrap() = v),
                apps: Arc::new(|| {
                    vec![AppInfo {
                        name: "notepad".into(),
                        title: "Untitled - Notepad".into(),
                        windows: 1,
                    }]
                }),
                launch: Arc::new(|name| {
                    if name == "notepad" {
                        Ok(())
                    } else {
                        Err(format!("cannot open {name}"))
                    }
                }),
            },
        );
        H {
            c,
            sent,
            env,
            keys,
            dir,
        }
    }

    fn wait_done(h: &H) -> ToUi {
        for _ in 0..400 {
            if let Some(d) = h
                .sent
                .lock()
                .unwrap()
                .iter()
                .find(|m| matches!(m, ToUi::Done { .. }))
                .cloned()
            {
                for _ in 0..100 {
                    if !h.c.busy() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                return d;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("no Done");
    }

    fn never_runs() -> RunFn {
        Arc::new(|_, _, _| panic!("must not run"))
    }

    fn wait_engine(h: &H) -> ToUi {
        for _ in 0..400 {
            if let Some(m) = h
                .sent
                .lock()
                .unwrap()
                .iter()
                .find(|m| matches!(m, ToUi::Engine { .. }))
                .cloned()
            {
                return m;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("no engine check result");
    }

    #[test]
    fn the_key_check_tells_the_user_about_a_refused_backup_only() {
        let mut h = harness("keys", never_runs());
        h.c.key_tool = Some(Arc::new(|| {
            Ok(vec![
                r#"{"model": "gemini:a", "service": "Google Gemini", "state": "ok", "status": 200}"#.into(),
                r#"{"model": "openrouter:b", "service": "OpenRouter", "state": "refused", "status": 401}"#.into(),
                "not json".into(),
            ])
        }));
        h.c.check_keys();
        for _ in 0..400 {
            if !h.sent.lock().unwrap().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(
            *h.sent.lock().unwrap(),
            [ToUi::KeyProblem {
                service: "OpenRouter".into(),
                model: "openrouter:b".into(),
                state: "refused".into()
            }]
        );
    }

    #[test]
    fn the_launch_check_runs_without_a_task_and_reports_a_mismatch() {
        let run: RunFn = Arc::new(|a: &Args, ui: Ui, out: &mut dyn FnMut(String)| {
            assert!(a.text.is_none(), "a connection check only: no task, no frame");
            assert!(ui.expect_engine.is_some(), "this build knows its build id");
            out("engine source=installed build_id=0123456789ab version=0.2.0".into());
            Err("Freefall's engine (build 0123456789ab) does not match this app.".into())
        });
        let h = harness("engine-bad", run);
        h.c.check_engine();
        match wait_engine(&h) {
            ToUi::Engine { ok: false, text } => assert!(text.contains("does not match"), "{text}"),
            m => panic!("{m:?}"),
        }
        let ok: RunFn = Arc::new(|_, _, out: &mut dyn FnMut(String)| {
            out("engine source=dev build_id=e032ac2d18c8 version=0.3.0".into());
            Ok(())
        });
        let h = harness("engine-ok", ok);
        h.c.check_engine();
        assert_eq!(
            wait_engine(&h),
            ToUi::Engine {
                ok: true,
                text: "engine source=dev build_id=e032ac2d18c8 version=0.3.0".into()
            }
        );
    }

    #[test]
    fn saving_a_key_stores_it_and_hands_it_only_to_the_brain() {
        let h = harness("save", never_runs());
        h.c.handle(r#"{"t":"save_settings","provider":"gemini","model":"","key":"FAKE_KEY_GEMINI"}"#);
        assert_eq!(h.keys.get("GEMINI_API_KEY").as_deref(), Some("FAKE_KEY_GEMINI"));
        let sent = h.sent.lock().unwrap();
        assert!(matches!(sent[0], ToUi::Saved { ok: true, .. }));
        let json = serde_json::to_string(&*sent).unwrap();
        assert!(!json.contains("FAKE_KEY"), "the key never goes back to the page");
        let _ = std::fs::remove_dir_all(&h.dir);
    }

    #[test]
    fn no_key_no_run_and_drive_needs_the_dialog() {
        let h = harness("refuse", never_runs());
        h.c.handle(r#"{"t":"run","text":"hi","mode":"plan"}"#);
        assert!(matches!(wait_done(&h), ToUi::Done { ok: false, error: Some(e), .. } if e.contains("API key")));
        h.keys.set("OPENROUTER_API_KEY", "FAKE_KEY_OPENROUTER").unwrap();
        h.sent.lock().unwrap().clear();
        h.c.handle(r#"{"t":"run","text":"hi","mode":"drive"}"#);
        assert!(matches!(wait_done(&h), ToUi::Done { ok: false, error: Some(e), .. } if e.contains("Drive dialog")));
        let _ = std::fs::remove_dir_all(&h.dir);
    }

    #[test]
    fn one_yes_lets_it_act_until_the_user_takes_it_back() {
        let run: RunFn = Arc::new(|_: &Args, ui: Ui, _: &mut dyn FnMut(String)| {
            assert!(ui.drive_consent && ui.confirmer.is_some(), "risky steps still ask");
            Ok(())
        });
        let h = harness("session-consent", run);
        h.keys.set("OPENROUTER_API_KEY", "FAKE_KEY_OPENROUTER").unwrap();
        let go = |json: &str| {
            h.sent.lock().unwrap().clear();
            for _ in 0..400 {
                if !h.c.busy.load(Ordering::SeqCst) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            h.c.handle(json);
            matches!(wait_done(&h), ToUi::Done { ok: true, .. })
        };
        let plain = r#"{"t":"run","text":"hi","mode":"drive"}"#;
        assert!(!go(plain), "never without a yes");
        assert!(go(r#"{"t":"run","text":"hi","mode":"drive","drive_ok":true}"#));
        assert!(h.sent.lock().unwrap().contains(&ToUi::DriveSession { on: true }));
        assert!(go(plain), "the session remembers it");
        h.c.handle(r#"{"t":"drive_revoke"}"#);
        assert!(h.sent.lock().unwrap().contains(&ToUi::DriveSession { on: false }));
        assert!(!go(plain));
        let _ = std::fs::remove_dir_all(&h.dir);
    }

    #[test]
    fn a_text_only_service_never_acts_and_a_model_that_sees_is_offered() {
        let h = harness("blind", never_runs());
        h.keys.set("GEMINI_API_KEY", "FAKE_KEY_GEMINI").unwrap();
        h.c.handle(r#"{"t":"run","text":"hi","mode":"drive","drive_ok":true,"model":"opencode:opencode"}"#);
        assert!(matches!(wait_done(&h), ToUi::Done { ok: false, error: Some(e), .. } if e.contains("text only")));
        let sent = h.sent.lock().unwrap();
        assert!(sent.iter().any(
            |m| matches!(m, ToUi::ModelProblem { kind, switch_to: Some(to), .. } if kind == "blind" && to.starts_with("gemini:"))
        ));
        let _ = std::fs::remove_dir_all(&h.dir);
    }

    #[test]
    fn plan_only_says_nothing_was_done() {
        let run: RunFn = Arc::new(|_: &Args, _: Ui, _: &mut dyn FnMut(String)| Ok(()));
        let h = harness("plan-only", run);
        h.keys.set("OPENROUTER_API_KEY", "FAKE_KEY_OPENROUTER").unwrap();
        h.c.handle(r#"{"t":"run","text":"hi","mode":"plan"}"#);
        assert!(matches!(wait_done(&h), ToUi::Done { result: Some(r), .. } if r == "plan_only"));
        let stuck = Some("couldnt_finish".to_string());
        assert_eq!(shown_result(Mode::DryRun, false, stuck.clone()), stuck);
        let checked = Some("done_verified".to_string());
        assert_eq!(shown_result(Mode::Drive, true, checked.clone()), checked);
        let _ = std::fs::remove_dir_all(&h.dir);
    }

    #[test]
    fn a_run_gets_the_settings_asks_in_the_window_and_reports() {
        let run: RunFn = Arc::new(|a: &Args, mut ui: Ui, out: &mut dyn FnMut(String)| {
            assert_eq!(a.mode, Mode::Drive);
            assert!(ui.drive_consent);
            let ask = ui.confirmer.as_mut().expect("the window confirms");
            let yes = ask(&ConfirmRequest {
                confirm_id: "k".into(),
                cmd_id: None,
                summary: "press return (button \"Send\")".into(),
                countdown_s: 60.0,
                category: None,
            });
            out(format!("say: {}", if yes { "sent" } else { "not sent" }));
            Ok(())
        });
        let h = harness("run", run);
        h.keys.set("OPENROUTER_API_KEY", "FAKE_KEY_OPENROUTER").unwrap();
        // The page answers the confirmation it is shown with Allow.
        let (b, sent) = (h.c.bridge.clone(), h.sent.clone());
        let answerer = std::thread::spawn(move || {
            for _ in 0..400 {
                let id = sent.lock().unwrap().iter().find_map(|m| match m {
                    ToUi::Ask { id, kind, .. } if kind == "confirm" => Some(*id),
                    _ => None,
                });
                if let Some(id) = id {
                    b.answer(id, "y".into());
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        h.c.handle(r#"{"t":"run","text":"send it","mode":"drive","drive_ok":true}"#);
        assert!(matches!(wait_done(&h), ToUi::Done { ok: true, .. }));
        answerer.join().unwrap();
        assert!(h.sent.lock().unwrap().contains(&ToUi::Line {
            kind: "raw".into(),
            text: "say: sent".into()
        }));
        let env = h.env.lock().unwrap();
        assert!(env.contains(&(
            "FREEFALL_PROVIDER".into(),
            "openrouter:anthropic/claude-haiku-5.5".into()
        )));
        assert!(env.contains(&("OPENROUTER_API_KEY".into(), "FAKE_KEY_OPENROUTER".into())));
        assert!(!h.c.busy());
        let _ = std::fs::remove_dir_all(&h.dir);
    }

    #[test]
    fn one_task_at_a_time() {
        let gate = Arc::new(Mutex::new(()));
        let held = gate.lock().unwrap();
        let g = gate.clone();
        let run: RunFn = Arc::new(move |_, _, _| {
            let _wait = g.lock().unwrap();
            Ok(())
        });
        let h = harness("busy", run);
        h.keys.set("OPENROUTER_API_KEY", "FAKE_KEY_OPENROUTER").unwrap();
        h.c.handle(r#"{"t":"run","text":"one","mode":"plan"}"#);
        assert!(h.c.busy());
        h.c.handle(r#"{"t":"run","text":"two","mode":"plan"}"#);
        assert!(matches!(wait_done(&h), ToUi::Done { ok: false, error: Some(e), .. } if e.contains("already running")));
        drop(held);
        let _ = std::fs::remove_dir_all(&h.dir);
    }

    #[test]
    fn hide_and_bad_messages() {
        let h = harness("hide", never_runs());
        assert_eq!(h.c.handle(r#"{"t":"hide"}"#), Effect::Hide);
        assert_eq!(h.c.handle("{"), Effect::None);
        assert!(matches!(&h.sent.lock().unwrap()[0], ToUi::Line { kind, .. } if kind == "error"));
    }

    #[test]
    fn the_pages_stop_reaches_the_task_and_the_timeline_reaches_the_page() {
        use freefall_client_core::activity::Step;
        let run: RunFn = Arc::new(|_a: &Args, mut ui: Ui, _out: &mut dyn FnMut(String)| {
            let sink = ui.activity.as_mut().expect("the app gets activity");
            sink(&Activity::Batch {
                steps: vec![Step {
                    cmd_id: "c1".into(),
                    line: "press ctrl+s".into(),
                    element: None,
                }],
            });
            let stop = ui.stop.clone().expect("the app can stop the task");
            for _ in 0..400 {
                if stop.is_requested() {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err("Stop never arrived".into())
        });
        let h = harness("stop", run);
        h.keys.set("OPENROUTER_API_KEY", "FAKE_KEY_OPENROUTER").unwrap();
        h.c.handle(r#"{"t":"run","text":"save","mode":"plan"}"#);
        for _ in 0..400 {
            if h.sent.lock().unwrap().iter().any(|m| matches!(m, ToUi::Step { .. })) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        {
            let sent = h.sent.lock().unwrap();
            assert!(sent.contains(&ToUi::Progress { step: 1, max: 6 }), "{sent:?}");
            assert!(
                sent.iter()
                    .any(|m| matches!(m, ToUi::Step { card } if card.verb == "press"))
            );
        }
        h.c.handle(r#"{"t":"stop"}"#);
        assert!(
            matches!(wait_done(&h), ToUi::Done { ok: true, .. }),
            "the task saw the Stop"
        );
        // After the task, Stop has nothing to stop.
        h.c.handle(r#"{"t":"stop"}"#);
        let _ = std::fs::remove_dir_all(&h.dir);
    }

    #[test]
    fn a_saved_turn_limit_reaches_the_brain_the_counter_and_the_timeout() {
        use freefall_client_core::activity::Step;
        let run: RunFn = Arc::new(|a: &Args, mut ui: Ui, _out: &mut dyn FnMut(String)| {
            assert_eq!(a.seconds, 600, "20 turns get 10 minutes");
            let sink = ui.activity.as_mut().unwrap();
            sink(&Activity::Batch {
                steps: vec![Step {
                    cmd_id: "c1".into(),
                    line: "wait 10".into(),
                    element: None,
                }],
            });
            Ok(())
        });
        let h = harness("turns", run);
        h.c.handle(
            r#"{"t":"save_settings","provider":"openrouter","model":"","key":"FAKE_KEY_OPENROUTER","max_turns":20}"#,
        );
        h.c.handle(r#"{"t":"run","text":"long task","mode":"drive","drive_ok":true}"#);
        assert!(matches!(wait_done(&h), ToUi::Done { ok: true, .. }));
        assert!(
            h.env
                .lock()
                .unwrap()
                .contains(&("FREEFALL_MAX_TURNS".into(), "20".into()))
        );
        assert!(h.sent.lock().unwrap().contains(&ToUi::Progress { step: 1, max: 20 }));
        h.c.handle(r#"{"t":"save_settings","provider":"openrouter","model":"","max_turns":99}"#);
        assert!(
            h.sent
                .lock()
                .unwrap()
                .iter()
                .any(|m| matches!(m, ToUi::Saved { ok: false, .. }))
        );
        let _ = std::fs::remove_dir_all(&h.dir);
    }

    #[test]
    fn the_picker_lists_apps_and_launches_only_program_names() {
        let h = harness("apps", never_runs());
        h.c.handle(r#"{"t":"list_apps"}"#);
        h.c.handle(r#"{"t":"launch_app","name":"notepad.exe"}"#);
        h.c.handle(r#"{"t":"launch_app","name":"cmd /c del *"}"#);
        let sent = h.sent.lock().unwrap();
        assert!(matches!(&sent[0], ToUi::Apps { apps } if apps[0].name == "notepad"));
        assert_eq!(
            sent[1],
            ToUi::Launched {
                name: "notepad".into(),
                ok: true,
                error: None
            }
        );
        assert!(matches!(&sent[2], ToUi::Launched { ok: false, error: Some(e), .. } if e.contains("program name")));
        let _ = std::fs::remove_dir_all(&h.dir);
    }

    #[test]
    fn saved_window_preferences_come_back_to_the_window() {
        let h = harness("prefs", never_runs());
        let e = h.c.handle(
            r#"{"t":"save_settings","provider":"openrouter","model":"","hotkey":"Ctrl+Shift+F","always_on_top":true}"#,
        );
        assert_eq!(
            e,
            Effect::Prefs(Prefs {
                always_on_top: true,
                hotkey: "Ctrl+Shift+F".into(),
                sounds: true,
                talk_key: String::new(),
                island_idle: crate::island_model::IdleMode::Always,
            })
        );
        let e =
            h.c.handle(r#"{"t":"save_settings","provider":"openrouter","model":"","hotkey":"Alt+Space"}"#);
        assert_eq!(e, Effect::None, "a refused hotkey changes nothing");
        assert!(
            h.sent
                .lock()
                .unwrap()
                .iter()
                .any(|m| matches!(m, ToUi::Saved { ok: false, error: Some(e) } if e.contains("window menu")))
        );
        assert_eq!(h.c.prefs().hotkey, "Ctrl+Shift+F");
        let _ = std::fs::remove_dir_all(&h.dir);
    }

    #[test]
    fn only_drive_tasks_get_the_pill() {
        use std::sync::atomic::AtomicU32;
        let run: RunFn = Arc::new(|a: &Args, ui: Ui, _out: &mut dyn FnMut(String)| {
            assert_eq!(ui.before_input.is_some(), a.mode == Mode::Drive);
            Ok(())
        });
        let made = Arc::new(AtomicU32::new(0));
        let m = made.clone();
        let mut h = harness("pill", run);
        h.c.pill = Some(Arc::new(move || {
            m.fetch_add(1, Ordering::SeqCst);
            Box::new(|_: &[(f64, f64)]| {})
        }));
        h.keys.set("OPENROUTER_API_KEY", "FAKE_KEY_OPENROUTER").unwrap();
        h.c.handle(r#"{"t":"run","text":"x","mode":"plan"}"#);
        assert!(matches!(wait_done(&h), ToUi::Done { ok: true, .. }));
        assert!(h.sent.lock().unwrap().contains(&ToUi::Busy {
            busy: true,
            drive: false
        }));
        h.sent.lock().unwrap().clear();
        h.c.handle(r#"{"t":"run","text":"x","mode":"drive","drive_ok":true}"#);
        assert!(matches!(wait_done(&h), ToUi::Done { ok: true, .. }));
        assert!(h.sent.lock().unwrap().contains(&ToUi::Busy {
            busy: true,
            drive: true
        }));
        assert_eq!(made.load(Ordering::SeqCst), 1);
        let _ = std::fs::remove_dir_all(&h.dir);
    }

    #[test]
    fn in_one_app_a_closed_app_is_opened_and_the_task_runs() {
        use std::sync::atomic::AtomicBool;
        let ran = Arc::new(AtomicBool::new(false));
        let r = ran.clone();
        let run: RunFn = Arc::new(move |a: &Args, _ui: Ui, _out: &mut dyn FnMut(String)| {
            assert_eq!(a.private.as_deref(), Some("notepad"));
            r.store(true, Ordering::SeqCst);
            Ok(())
        });
        let mut h = harness("open-closed", run);
        let launched = Arc::new(AtomicBool::new(false));
        let (l1, l2) = (launched.clone(), launched.clone());
        h.c.apps = Arc::new(move || {
            if l1.load(Ordering::SeqCst) {
                vec![AppInfo {
                    name: "Notepad".into(),
                    title: String::new(),
                    windows: 1,
                }]
            } else {
                Vec::new()
            }
        });
        h.c.launch = Arc::new(move |_| {
            l2.store(true, Ordering::SeqCst);
            Ok(())
        });
        h.keys.set("OPENROUTER_API_KEY", "FAKE_KEY_OPENROUTER").unwrap();
        h.c.handle(r#"{"t":"run","text":"كتوب مرحبا","mode":"app","app":"notepad"}"#);
        assert!(matches!(wait_done(&h), ToUi::Done { ok: true, .. }));
        assert!(launched.load(Ordering::SeqCst) && ran.load(Ordering::SeqCst));
        assert!(h.sent.lock().unwrap().contains(&ToUi::Status { label: OPENING.into() }));
        let _ = std::fs::remove_dir_all(&h.dir);
    }

    #[test]
    fn an_app_that_never_opens_is_one_clean_line() {
        let mut h = harness("never-opens", never_runs());
        h.c.apps = Arc::new(Vec::new);
        h.c.open_wait = Duration::from_millis(30);
        h.keys.set("OPENROUTER_API_KEY", "FAKE_KEY_OPENROUTER").unwrap();
        h.c.handle(r#"{"t":"run","text":"x","mode":"app","app":"notepad"}"#);
        match wait_done(&h) {
            ToUi::Done {
                ok: false,
                error: Some(e),
                code: Some("app_not_started"),
                arg: Some(a),
                ..
            } => {
                assert_eq!(a, "notepad");
                assert!(!e.contains('\n'), "{e}");
            }
            other => panic!("{other:?}"),
        }
        let _ = std::fs::remove_dir_all(&h.dir);
    }

    #[test]
    fn a_window_dump_goes_to_the_raw_log_not_the_chat() {
        let run: RunFn = Arc::new(|_: &Args, _: Ui, _: &mut dyn FnMut(String)| {
            Err("no visible window of an app named \"notepad\"; start it first. Windows considered (titles can name your files; edit them before sharing this):\n  a explorer.exe\n  b explorer.exe".into())
        });
        let h = harness("dump", run);
        h.keys.set("OPENROUTER_API_KEY", "FAKE_KEY_OPENROUTER").unwrap();
        h.c.handle(r#"{"t":"run","text":"x","mode":"app","app":"notepad"}"#);
        match wait_done(&h) {
            ToUi::Done {
                ok: false,
                error: Some(e),
                code: Some("app_missing"),
                ..
            } => assert!(!e.contains("explorer"), "{e}"),
            other => panic!("{other:?}"),
        }
        assert!(
            h.sent
                .lock()
                .unwrap()
                .iter()
                .any(|m| matches!(m, ToUi::Line { kind, text } if kind == "raw" && text.contains("b explorer.exe")))
        );
        let _ = std::fs::remove_dir_all(&h.dir);
    }

    #[test]
    fn a_correction_reaches_the_running_task_and_nothing_stops() {
        let h = harness("steer", never_runs());
        h.c.handle(r#"{"t":"steer","text":"ignored"}"#);
        let stop = StopHandle::new();
        *h.c.stop.lock().unwrap() = Some(stop.clone());
        h.c.busy.store(true, Ordering::SeqCst);
        h.c.handle(r#"{"t":"steer","text":"  use the blue one  "}"#);
        assert_eq!(stop.take_steer(), vec!["use the blue one".to_string()]);
        assert!(!stop.is_requested(), "a correction never stops the task");
        let sent = h.sent.lock().unwrap();
        let steered: Vec<_> = sent
            .iter()
            .filter_map(|m| match m {
                ToUi::Steered { accepted, text } => Some((*accepted, text.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            steered,
            vec![(false, "ignored".into()), (true, "use the blue one".into())],
            "with nothing running the page sends it as a new task"
        );
        drop(sent);
        let _ = std::fs::remove_dir_all(&h.dir);
    }

    #[test]
    fn drive_gets_more_turns_and_time_by_default() {
        let h = harness("drive-turns", never_runs());
        h.keys.set("OPENROUTER_API_KEY", "FAKE_KEY_OPENROUTER").unwrap();
        let env = Settings::default().brain_env(h.keys.as_ref());
        assert!(env.contains(&("FREEFALL_DRIVE_MAX_TURNS".into(), task::DRIVE_TURNS.to_string())));
        assert!(env.contains(&(
            "FREEFALL_MAX_SECONDS".into(),
            (task::seconds_for(task::DRIVE_TURNS) - 15).to_string()
        )));
        const { assert!(task::DRIVE_TURNS >= 20) };
        let _ = std::fs::remove_dir_all(&h.dir);
    }
}
