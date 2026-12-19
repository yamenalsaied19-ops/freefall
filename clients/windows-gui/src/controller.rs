//! What the app does with each message from the page. OS-neutral: the real
//! task runner and key store are passed in, so every rule here is tested on
//! any OS.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use freefall_client_core::activity::{Activity, AimSink, BeforeInput, StopHandle};
use freefall_client_core::confirm;
use freefall_client_core::consent::{self, Gate};
use freefall_client_core::protocol::{Mode, TaskUsage};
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
/// Runs the brain's `speech-model <action> whisper:turbo`, handing each
/// output line to the callback.
pub type SpeechToolFn = Arc<dyn Fn(&str, &mut dyn FnMut(&str)) -> Result<(), String> + Send + Sync>;

/// The OS hooks the controller uses, passed in so it stays testable.
pub struct Os {
    pub run: RunFn,
    pub set_env: EnvFn,
    pub apps: AppsFn,
    pub launch: LaunchFn,
    /// The pill's hook for Drive tasks; None: no pill.
    pub pill: Option<PillFn>,
    /// The aim ring for tasks that act (Drive, In one app); None: no ring.
    pub aim: Option<AimFn>,
    /// Where a question's keys go (for trust); None: unknown, so only
    /// settings that need no app or site can apply.
    pub here: Option<crate::trust::WhereFn>,
    /// The on-device speech model's status and download; None: unavailable.
    pub speech_tool: Option<SpeechToolFn>,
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
}

pub struct Controller {
    pub bridge: Arc<Bridge>,
    keys: Arc<dyn KeyStore>,
    settings_path: Option<PathBuf>,
    consent_path: Option<PathBuf>,
    busy: Arc<AtomicBool>,
    /// The running task's Stop, if a task runs.
    stop: Arc<Mutex<Option<StopHandle>>>,
    run: RunFn,
    set_env: EnvFn,
    apps: AppsFn,
    launch: LaunchFn,
    pill: Option<PillFn>,
    aim: Option<AimFn>,
    here: Option<crate::trust::WhereFn>,
    /// How long an app opened for "In one app" may take to show a window.
    open_wait: std::time::Duration,
    /// A push to talk waiting for the page to send it (after the Drive
    /// dialog, in Drive), with when it was recorded.
    speech: Arc<Mutex<Option<HeldSpeech>>>,
    speech_tool: Option<SpeechToolFn>,
    /// The launch engine check's line (About › Diagnostics).
    engine_line: Arc<Mutex<String>>,
    /// A speech-model download is running (one at a time).
    downloading: Arc<AtomicBool>,
}

/// A push to talk and when it was recorded.
type HeldSpeech = (Vec<i16>, std::time::Instant);

/// A recording older than this is not sent: the user has moved on.
pub const SPEECH_KEEP: std::time::Duration = std::time::Duration::from_secs(120);
/// The title a spoken task has until the brain says what it heard.
pub const SPOKEN: &str = "(spoken)";

/// The status label while an app opens (the page says it in its language).
pub const OPENING: &str = "Opening app";
const OPEN_POLL: std::time::Duration = std::time::Duration::from_millis(250);

/// The end of a task: one short line, in the user's language when the page
/// knows this failure; the detail (window lists, the brain's output) in the raw log.
/// What a run has shown so far for its receipt: title, turns, spend.
type Seen = (Option<String>, u32, Option<TaskUsage>);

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

fn finish(b: &Bridge, result: Result<(), String>) {
    match &result {
        Ok(()) => freefall_windows::diag::line("task", "end ok"),
        Err(e) => freefall_windows::diag::line("task", &format!("end error: {}", e.lines().next().unwrap_or(""))),
    }
    let Err(e) = result else {
        b.send(ToUi::Done {
            ok: true,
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
            stop: Arc::new(Mutex::new(None)),
            run: os.run,
            set_env: os.set_env,
            apps: os.apps,
            launch: os.launch,
            pill: os.pill,
            aim: os.aim,
            here: os.here,
            open_wait: task::OPEN_WAIT,
            speech: Arc::new(Mutex::new(None)),
            speech_tool: os.speech_tool,
            downloading: Arc::new(AtomicBool::new(false)),
            engine_line: Arc::new(Mutex::new("not checked yet".into())),
        }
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
            }
            FromUi::ClearHistory => {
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
            } => {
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
                instant,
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
                    if let Some(v) = instant {
                        s.instant = v;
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
            instant: s.instant,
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
    pub fn stop_task(&self) {
        if let Some(h) = self.stop.lock().ok().and_then(|s| s.clone()) {
            h.request_stop();
            self.bridge.deny_all();
        }
    }

    fn fail(&self, why: String) {
        finish(&self.bridge, Err(why));
    }

    fn run_task(&self, text: &str, mode: &str, app: &str, drive_ok: bool, speech: Option<Vec<i16>>) {
        let s = self.settings();
        let a = match task::args(text, mode, app, s.max_turns) {
            Ok(a) => a,
            Err(e) => return self.fail(e),
        };
        let p = s.provider();
        if self.keys.get(p.key_env).is_none() && std::env::var_os(p.key_env).is_none() {
            return self.fail(format!("Add your {} API key in Settings first.", p.label));
        }
        if a.mode == Mode::Drive && !drive_ok {
            return self.fail("Drive mode runs only after you allow it in the Drive dialog.".into());
        }
        if self.busy.swap(true, Ordering::SeqCst) {
            return self.fail("A task is already running. Press Esc twice to stop it.".into());
        }
        (self.set_env)(s.brain_env(self.keys.as_ref()));
        let drive = a.mode == Mode::Drive;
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
        let max_turns = s.max_turns.min(settings::MAX_TURNS);
        let (ledger_path, history_path) = (self.ledger_path(), self.history_path());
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
        let trust_cfg = s.trust();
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
            if spoken {
                tl.await_words();
            }
            let tb = b.clone();
            // The receipt: what the brain called the task, how many turns
            // it took, and what it spent (also added to today's ledger).
            let started = (now_text(), std::time::Instant::now());
            let seen: Arc<Mutex<Seen>> = Arc::new(Mutex::new((None, 0, None)));
            let seen_in = seen.clone();
            let (ledger, cap, aed) = (ledger_path.clone(), s.daily_cap_usd, s.show_aed);
            let stopped = stop.clone();
            let ui = Ui {
                consent: Gate::new(consent_path, false, bridge::consent_ask(b.clone()))
                    .sharing(freefall_windows::disclosure(&a)),
                // The user's trust settings answer what they cover; the rest asks.
                confirmer: Some(crate::trust::confirmer(b.clone(), trust_cfg, here)),
                drive_consent: a.mode == Mode::Drive && drive_ok,
                activity: Some(Box::new(move |act: &Activity| {
                    match act {
                        Activity::Task { title, .. } if !title.trim().is_empty() => {
                            if let Ok(mut s) = seen_in.lock() {
                                s.0.get_or_insert_with(|| title.clone());
                            }
                        }
                        Activity::Turn { turn, .. } => {
                            if let Ok(mut s) = seen_in.lock() {
                                s.1 = s.1.max(*turn);
                            }
                        }
                        Activity::Spent(u) => {
                            if let Ok(mut s) = seen_in.lock() {
                                s.2 = Some(u.clone());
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
                    for m in tl.on(act) {
                        tb.send(m);
                    }
                })),
                stop: Some(stop),
                // Drive only: the pill moves out of the pointer's way.
                before_input: pill.map(|make| make()),
                aim: aim.map(|make| make()),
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
            let (title, turns, usage) = seen.lock().map(|s| s.clone()).unwrap_or_default();
            let receipt = Receipt {
                at: started.0,
                mode: a.mode.as_str().to_string(),
                title: title.unwrap_or_else(|| typed.clone()),
                outcome: match &result {
                    Ok(()) => "done",
                    Err(_) if stopped.is_requested() => "stopped",
                    Err(_) => "failed",
                }
                .into(),
                detail: result
                    .as_ref()
                    .err()
                    .map(|e| e.lines().next().unwrap_or("").to_string()),
                turns,
                seconds: started.1.elapsed().as_secs() as u32,
                usage,
            };
            if let Some(p) = &history_path {
                let mut h = History::load(p);
                h.push(receipt.clone());
                let _ = h.save(p);
            }
            finish(&b, result);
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
                pill: None,
                aim: None,
                here: None,
                speech_tool: None,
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
