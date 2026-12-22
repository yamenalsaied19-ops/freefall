//! The app's model settings: which service plans the task, which model, and
//! its key. The service and model live in `%APPDATA%\Freefall\gui.json`;
//! the key lives in Windows Credential Manager (never in the file, never
//! sent back to the page). The brain gets them as environment variables
//! when the app starts it, so no one edits Windows environment variables.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::msg::ProviderInfo;

/// A model service the app offers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Provider {
    pub id: &'static str,
    pub label: &'static str,
    /// The variable the brain reads the key from (its DEFAULT_KEY_ENVS).
    pub key_env: &'static str,
    /// The app's starting model for the service (its fast preset).
    pub default_model: &'static str,
}

pub const PROVIDERS: [Provider; 6] = [
    Provider {
        id: "openrouter",
        label: "OpenRouter",
        key_env: "OPENROUTER_API_KEY",
        default_model: "anthropic/claude-haiku-5.5",
    },
    Provider {
        id: "gemini",
        label: "Google Gemini",
        key_env: "GEMINI_API_KEY",
        default_model: "gemini-3.5-flash-lite",
    },
    Provider {
        id: "anthropic",
        label: "Anthropic Claude",
        key_env: "ANTHROPIC_API_KEY",
        default_model: "claude-haiku-5-5",
    },
    Provider {
        id: "groq",
        label: "Groq (free tier)",
        key_env: "GROQ_API_KEY",
        default_model: "openai/gpt-oss-120b",
    },
    Provider {
        id: "opencode",
        label: "OpenCode (text only, no screenshots)",
        key_env: "",
        default_model: "opencode",
    },
    // $0: free-tier models of every free key the user stored, switching to
    // the next when one says its quota is used (the brain's `pool:` provider).
    Provider {
        id: "pool",
        label: "Free (auto)",
        key_env: "",
        default_model: "auto",
    },
];

/// A service that never gets the screenshot (its CLI takes text only).
pub const TEXT_ONLY_ID: &str = "opencode";

/// The free pool's service id, and the keys its members use.
pub const POOL_ID: &str = "pool";
pub const POOL_KEY_ENVS: [&str; 3] = ["GEMINI_API_KEY", "OPENROUTER_API_KEY", "GROQ_API_KEY"];

/// The free pool has at least one member key.
pub fn pool_ready(keys: &dyn KeyStore) -> bool {
    POOL_KEY_ENVS
        .iter()
        .any(|e| keys.get(e).is_some() || std::env::var_os(e).is_some())
}

pub fn provider(id: &str) -> Option<&'static Provider> {
    PROVIDERS.iter().find(|p| p.id == id)
}

/// Where keys are kept: Credential Manager on Windows, memory in tests.
pub trait KeyStore: Send + Sync {
    fn get(&self, key_env: &str) -> Option<String>;
    fn set(&self, key_env: &str, value: &str) -> Result<(), String>;
    fn delete(&self, key_env: &str) -> Result<(), String>;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    pub provider: String,
    #[serde(default)]
    pub model: String,
    /// The planner's turn limit; 0 keeps the brain's default (6, Drive 10).
    #[serde(default)]
    pub max_turns: u32,
    /// The show/hide hotkey; empty is Ctrl+Alt+Space.
    #[serde(default)]
    pub hotkey: String,
    /// Keep the window above other windows.
    #[serde(default)]
    pub always_on_top: bool,
    /// Which confirmations Freefall may answer itself (`trust.rs`).
    #[serde(default)]
    pub trust: crate::trust::Level,
    /// Apps where unknown-focus keys (and Return, outside browsers, mail
    /// and chat apps) run without asking.
    #[serde(default)]
    pub trusted_apps: Vec<String>,
    /// Sites Smart Auto may send to, on top of the AI-chat list.
    #[serde(default)]
    pub send_sites: Vec<String>,
    /// How fast Drive's pointer glides to its target.
    #[serde(default)]
    pub cursor_speed: CursorSpeed,
    /// Four short sounds (listening, heard, needs you, done). Silent anyway
    /// while Focus Assist, a full-screen app or a presentation is on.
    #[serde(default = "yes")]
    pub sounds: bool,
    /// The hold-to-talk key; empty is Right Ctrl (`ptt.rs`).
    #[serde(default)]
    pub talk_key: String,
    /// Transcribe push to talk on this computer only (Whisper, downloaded
    /// in Settings), even when a Gemini key is stored.
    #[serde(default)]
    pub voice_local: bool,
    /// What the idle island shows: always, on hover, or nothing.
    #[serde(default)]
    pub island_idle: crate::island_model::IdleMode,
    /// The daily spend the Budget measures against, in US dollars.
    #[serde(default = "default_cap")]
    pub daily_cap_usd: f64,
    /// Show an approximate dirham figure beside dollars.
    #[serde(default = "yes")]
    pub show_aed: bool,
    /// Debugging: keep the screenshots the model got, on this PC only, for 24 h.
    #[serde(default)]
    pub debug_frames: bool,
    /// Run instant commands ("open Chrome", "افتح كروم") without a model.
    #[serde(default = "yes")]
    pub instant: bool,
    /// Live's model (Phase 4), "service:model".
    #[serde(default = "default_live")]
    pub live_provider: String,
    /// Live speaks its replies (its words always show on screen).
    #[serde(default = "yes")]
    pub live_speak: bool,
    /// Auto model: a complex task (tables, files, code, several apps) starts
    /// on the service's strong model, within the daily cap.
    #[serde(default = "yes")]
    pub auto_model: bool,
}

/// Live's default model: Gemini Live 1 (V3 spec).
pub const DEFAULT_LIVE: &str = "gemini-live:gemini-live-1";

fn default_live() -> String {
    DEFAULT_LIVE.into()
}

/// The daily cap a new install starts with.
pub const DEFAULT_CAP_USD: f64 = 3.0;

fn default_cap() -> f64 {
    DEFAULT_CAP_USD
}

/// Push to talk with a Gemini key: good with Arabic, and inexpensive.
pub const GEMINI_STT: &str = "gemini:gemini-3.5-flash-lite";
/// Push to talk on this computer: nothing leaves it (a one-time download).
pub const LOCAL_STT: &str = "whisper:turbo";

fn yes() -> bool {
    true
}

/// Drive's gliding cursor: Relaxed is easy to follow, Fast barely slows a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CursorSpeed {
    Relaxed,
    #[default]
    Normal,
    Fast,
}

impl CursorSpeed {
    pub fn glide_ms(self) -> u64 {
        match self {
            CursorSpeed::Relaxed => 260,
            CursorSpeed::Normal => 180,
            CursorSpeed::Fast => 90,
        }
    }

    /// The brain's step pacing (FREEFALL_PACE): Fast also waits less.
    pub fn pace(self) -> &'static str {
        if self == CursorSpeed::Fast { "fast" } else { "normal" }
    }
}

impl Settings {
    /// Drive's glide per pointer jump, in ms.
    pub fn glide_ms(&self) -> u64 {
        self.cursor_speed.glide_ms()
    }

    /// The trust settings for a task.
    pub fn trust(&self) -> crate::trust::Trust {
        crate::trust::Trust {
            level: self.trust,
            apps: self.trusted_apps.clone(),
            sites: self.send_sites.clone(),
            drive: false,
        }
    }
}

/// The highest turn limit the app sets. The brain's repeat detector and Esc
/// twice still stop a task that goes nowhere.
pub const MAX_TURNS: u32 = 30;

const GEMINI_KEY_ENV: &str = "GEMINI_API_KEY";

impl Default for Settings {
    fn default() -> Self {
        Settings {
            provider: PROVIDERS[0].id.into(),
            model: String::new(),
            max_turns: 0,
            hotkey: String::new(),
            always_on_top: false,
            trust: crate::trust::Level::Careful,
            trusted_apps: Vec::new(),
            send_sites: Vec::new(),
            cursor_speed: CursorSpeed::Normal,
            sounds: true,
            talk_key: String::new(),
            voice_local: false,
            island_idle: crate::island_model::IdleMode::Always,
            daily_cap_usd: DEFAULT_CAP_USD,
            show_aed: true,
            debug_frames: false,
            instant: true,
            live_provider: DEFAULT_LIVE.into(),
            live_speak: true,
            auto_model: true,
        }
    }
}

impl Settings {
    /// The chosen service; OpenRouter when the file names an unknown one.
    pub fn provider(&self) -> &'static Provider {
        provider(&self.provider).unwrap_or(&PROVIDERS[0])
    }

    /// The model: the one chosen, else the service's default.
    pub fn model(&self) -> &str {
        let m = self.model.trim();
        if m.is_empty() { self.provider().default_model } else { m }
    }

    /// `FREEFALL_PROVIDER` for the brain, e.g. `gemini:gemini-3.5-flash-lite`.
    pub fn spec(&self) -> String {
        format!("{}:{}", self.provider().id, self.model())
    }

    /// What the brain the app starts gets on top of its environment.
    pub fn brain_env(&self, keys: &dyn KeyStore) -> Vec<(String, String)> {
        let p = self.provider();
        let mut env = vec![
            ("FREEFALL_PROVIDER".to_string(), self.spec()),
            // The models introduce themselves as the product the user sees.
            ("FREEFALL_BRAND".to_string(), crate::brand::NAME.to_string()),
            // Normal or Fast: how long each step waits for the screen.
            ("FREEFALL_PACE".to_string(), self.cursor_speed.pace().to_string()),
            // Auto model: complex tasks start on the strong model.
            (
                "FREEFALL_ROUTE".to_string(),
                if self.auto_model { "on" } else { "off" }.to_string(),
            ),
        ];
        if self.max_turns > 0 {
            env.push((
                "FREEFALL_MAX_TURNS".to_string(),
                self.max_turns.min(MAX_TURNS).to_string(),
            ));
        } else {
            env.push((
                "FREEFALL_DRIVE_MAX_TURNS".to_string(),
                crate::task::DRIVE_TURNS.to_string(),
            ));
        }
        // The brain's own time limit (120 s by default) ends a run a little
        // before the app's, so a long Drive task ends cleanly, not "timed out".
        let seconds = crate::task::seconds_for(crate::task::budget_turns(self.max_turns.min(MAX_TURNS)));
        env.push(("FREEFALL_MAX_SECONDS".to_string(), (seconds - 15).to_string()));
        // One local trace per session with a task: steps, results, model
        // failures and why it ended; typed text by its length, never a key.
        if let Some(d) = std::env::var_os("LOCALAPPDATA").filter(|d| !d.is_empty()) {
            let runs = std::path::Path::new(&d).join("Freefall").join("runs");
            env.push(("FREEFALL_LOG_SESSIONS".to_string(), "on".to_string()));
            let frames = if self.debug_frames { "on" } else { "off" };
            env.push(("FREEFALL_DEBUG_FRAMES".to_string(), frames.to_string()));
            env.push(("FREEFALL_RUNS_DIR".to_string(), runs.display().to_string()));
        }
        if p.id == POOL_ID {
            // The free pool uses every free key the user stored.
            for env_name in POOL_KEY_ENVS {
                if env_name != GEMINI_KEY_ENV
                    && let Some(key) = keys.get(env_name)
                {
                    env.push((env_name.to_string(), key));
                }
            }
            if let Some(key) = keys.get(GEMINI_KEY_ENV) {
                env.push((GEMINI_KEY_ENV.to_string(), key));
            }
        } else if let Some(key) = keys.get(p.key_env) {
            env.push((p.key_env.to_string(), key));
        }
        // Speech to text is always named (the brain runs with
        // --only-named-hosted): Gemini only when the user stored a Gemini
        // key and did not ask to keep their voice on this computer.
        let (stt, key) = self.stt(keys);
        env.push(("FREEFALL_STT".to_string(), stt.to_string()));
        if !self.instant {
            env.push(("FREEFALL_INSTANT".to_string(), "off".to_string()));
        }
        if let Some(key) = key
            && p.key_env != GEMINI_KEY_ENV
            && p.id != POOL_ID
        {
            env.push((GEMINI_KEY_ENV.to_string(), key));
        }
        env
    }

    /// The speech-to-text the brain uses, and the Gemini key it needs.
    pub fn stt(&self, keys: &dyn KeyStore) -> (&'static str, Option<String>) {
        match keys.get(GEMINI_KEY_ENV).filter(|_| !self.voice_local) {
            Some(key) => (GEMINI_STT, Some(key)),
            None => (LOCAL_STT, None),
        }
    }

    /// The services for the page, with whether each has a key (never the key).
    pub fn providers(keys: &dyn KeyStore) -> Vec<ProviderInfo> {
        PROVIDERS
            .iter()
            .map(|p| ProviderInfo {
                id: p.id.into(),
                label: p.label.into(),
                default_model: p.default_model.into(),
                has_key: keys.get(p.key_env).is_some(),
            })
            .collect()
    }
}

/// Check what the page asks to save. Returns the settings and the key to
/// store (None: keep the stored one).
pub fn validate(
    provider_id: &str,
    model: &str,
    key: &str,
    max_turns: u32,
) -> Result<(Settings, Option<String>), String> {
    validate_all(provider_id, model, key, max_turns, "", false)
}

/// [`validate`] with the window preferences.
pub fn validate_all(
    provider_id: &str,
    model: &str,
    key: &str,
    max_turns: u32,
    hotkey: &str,
    always_on_top: bool,
) -> Result<(Settings, Option<String>), String> {
    crate::hotkey::parse(hotkey)?;
    if max_turns > MAX_TURNS {
        return Err(format!("the turn limit is at most {MAX_TURNS} (0 keeps the default)"));
    }
    let p = provider(provider_id).ok_or("unknown model service")?;
    let model = model.trim();
    if model.chars().count() > 120
        || !model
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | ':' | '-' | '@'))
    {
        return Err("the model name may use letters, digits and . _ / : - @ only".into());
    }
    let key = key.trim();
    let key = if key.is_empty() {
        None
    } else if key.len() < 10 || key.len() > 400 || key.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("that does not look like an API key (no spaces, 10 to 400 characters)".into());
    } else {
        Some(key.to_string())
    };
    Ok((
        Settings {
            provider: p.id.into(),
            model: model.into(),
            max_turns,
            hotkey: hotkey.trim().into(),
            always_on_top,
            ..Default::default()
        },
        key,
    ))
}

/// `%APPDATA%\Freefall\gui.json`; None without APPDATA (or HOME elsewhere).
pub fn default_path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)?;
    Some(base.join("Freefall").join("gui.json"))
}

pub fn load(path: Option<&Path>) -> Settings {
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn save(path: Option<&Path>, s: &Settings) -> Result<(), String> {
    let path = path.ok_or("no folder for the settings (APPDATA is not set)")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let text = serde_json::to_string_pretty(s).expect("settings serialize");
    std::fs::write(path, text).map_err(|e| format!("cannot save {}: {e}", path.display()))
}

/// Keys in memory, for tests.
#[derive(Default)]
pub struct MemKeys(pub std::sync::Mutex<std::collections::HashMap<String, String>>);

impl KeyStore for MemKeys {
    fn get(&self, key_env: &str) -> Option<String> {
        self.0.lock().ok()?.get(key_env).cloned()
    }
    fn set(&self, key_env: &str, value: &str) -> Result<(), String> {
        self.0.lock().map_err(|_| "lock")?.insert(key_env.into(), value.into());
        Ok(())
    }
    fn delete(&self, key_env: &str) -> Result<(), String> {
        self.0.lock().map_err(|_| "lock")?.remove(key_env);
        Ok(())
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn the_free_pool_gets_every_free_key_and_needs_one() {
        let keys = MemKeys::default();
        let s = Settings {
            provider: POOL_ID.into(),
            ..Settings::default()
        };
        assert!(!pool_ready(&keys) || std::env::var_os("GEMINI_API_KEY").is_some());
        keys.set("GROQ_API_KEY", "q-key").unwrap();
        keys.set("GEMINI_API_KEY", "g-key").unwrap();
        keys.set("ANTHROPIC_API_KEY", "a-key").unwrap();
        assert!(pool_ready(&keys));
        let env = s.brain_env(&keys);
        assert!(env.contains(&("FREEFALL_PROVIDER".into(), "pool:auto".into())));
        assert!(env.contains(&("GROQ_API_KEY".into(), "q-key".into())));
        assert_eq!(env.iter().filter(|(k, _)| k == "GEMINI_API_KEY").count(), 1, "once");
        assert!(!env.iter().any(|(k, _)| k == "ANTHROPIC_API_KEY"), "only free keys");
    }

    #[test]
    fn push_to_talk_uses_gemini_only_with_its_key_and_never_when_kept_local() {
        let keys = MemKeys::default();
        let mut s = Settings::default();
        assert_eq!(s.stt(&keys), (LOCAL_STT, None));
        let env = s.brain_env(&keys);
        assert!(env.contains(&("FREEFALL_STT".into(), LOCAL_STT.into())));
        assert!(!env.iter().any(|(k, _)| k == "GEMINI_API_KEY"));

        keys.set("GEMINI_API_KEY", "g-key").unwrap();
        let env = s.brain_env(&keys);
        assert!(env.contains(&("FREEFALL_STT".into(), GEMINI_STT.into())));
        assert!(
            env.contains(&("GEMINI_API_KEY".into(), "g-key".into())),
            "the planner is OpenRouter, so the key is added"
        );

        s.voice_local = true;
        let env = s.brain_env(&keys);
        assert!(env.contains(&("FREEFALL_STT".into(), LOCAL_STT.into())));
        assert!(
            !env.iter().any(|(k, _)| k == "GEMINI_API_KEY"),
            "kept local: no Gemini key, nothing sent"
        );

        s.voice_local = false;
        s.provider = "gemini".into();
        let env = s.brain_env(&keys);
        assert_eq!(
            env.iter().filter(|(k, _)| k == "GEMINI_API_KEY").count(),
            1,
            "not twice"
        );
    }
    use super::*;

    #[test]
    fn the_brain_gets_the_service_model_and_key() {
        let keys = MemKeys::default();
        let s = Settings {
            provider: "gemini".into(),
            model: String::new(),
            max_turns: 0,
            ..Default::default()
        };
        // The traces of the app's own engine stay in the local app data.
        let traces = |env: &(String, String)| {
            ["FREEFALL_LOG_SESSIONS", "FREEFALL_RUNS_DIR", "FREEFALL_DEBUG_FRAMES"].contains(&env.0.as_str())
        };
        let frames = |s: &Settings| {
            s.brain_env(&keys)
                .into_iter()
                .find(|(k, _)| k == "FREEFALL_DEBUG_FRAMES")
                .map(|(_, v)| v)
        };
        assert_eq!(
            frames(&s).as_deref(),
            Some("off"),
            "debug screenshots only when asked for"
        );
        let on = Settings {
            debug_frames: true,
            ..s.clone()
        };
        assert_eq!(frames(&on).as_deref(), Some("on"));
        assert!(
            s.brain_env(&keys)
                .iter()
                .any(|(k, v)| k == "FREEFALL_RUNS_DIR" && v.ends_with(r"\Freefall\runs"))
        );
        assert_eq!(
            s.brain_env(&keys)
                .into_iter()
                .filter(|e| !traces(e))
                .collect::<Vec<_>>(),
            [
                ("FREEFALL_PROVIDER".into(), "gemini:gemini-3.5-flash-lite".into()),
                ("FREEFALL_BRAND".into(), "Qudra".into()),
                ("FREEFALL_PACE".into(), "normal".into()),
                ("FREEFALL_ROUTE".into(), "on".into()),
                ("FREEFALL_DRIVE_MAX_TURNS".into(), "24".into()),
                ("FREEFALL_MAX_SECONDS".into(), "705".into()),
                ("FREEFALL_STT".into(), LOCAL_STT.into()),
            ]
        );
        keys.set("GEMINI_API_KEY", "FAKE_KEY_GEMINI").unwrap();
        let env = s.brain_env(&keys);
        assert!(env.contains(&("GEMINI_API_KEY".into(), "FAKE_KEY_GEMINI".into())));
        let custom = Settings {
            provider: "openrouter".into(),
            model: "google/gemini-3-pro".into(),
            max_turns: 0,
            ..Default::default()
        };
        assert_eq!(custom.spec(), "openrouter:google/gemini-3-pro");
    }

    #[test]
    fn the_page_never_sees_a_key() {
        let keys = MemKeys::default();
        keys.set("ANTHROPIC_API_KEY", "FAKE_KEY_secret").unwrap();
        let json = serde_json::to_string(&Settings::providers(&keys)).unwrap();
        assert!(!json.contains("secret"), "{json}");
        assert!(json.contains(
            r#""id":"anthropic","label":"Anthropic Claude","default_model":"claude-haiku-5-5","has_key":true"#
        ));
    }

    #[test]
    fn saving_checks_service_model_and_key() {
        assert!(validate("openai-evil", "", "", 0).is_err());
        assert!(validate("gemini", "model; rm -rf", "", 0).is_err());
        assert!(validate("gemini", "", "short", 0).is_err());
        assert!(validate("gemini", "", "has space inside-key", 0).is_err());
        let (s, key) = validate(
            "openrouter",
            " anthropic/claude-haiku-5.5 ",
            "  FAKE_KEY_OPENROUTER  ",
            0,
        )
        .unwrap();
        assert_eq!(s.model, "anthropic/claude-haiku-5.5");
        assert_eq!(key.as_deref(), Some("FAKE_KEY_OPENROUTER"));
        assert_eq!(
            validate("gemini", "", "", 0).unwrap().1,
            None,
            "an empty key keeps the stored one"
        );
    }

    #[test]
    fn settings_round_trip_and_fall_back() {
        let dir = std::env::temp_dir().join(format!("freefall-gui-{}", std::process::id()));
        let path = dir.join("gui.json");
        assert_eq!(load(Some(&path)), Settings::default());
        let s = Settings {
            provider: "anthropic".into(),
            model: "claude-haiku-5-5".into(),
            max_turns: 0,
            ..Default::default()
        };
        save(Some(&path), &s).unwrap();
        assert_eq!(load(Some(&path)), s);
        assert!(!std::fs::read_to_string(&path).unwrap().contains("KEY"));
        std::fs::write(&path, r#"{"provider":"nope"}"#).unwrap();
        assert_eq!(load(Some(&path)).provider().id, "openrouter");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_turn_limit_reaches_the_brain_only_when_set_and_is_capped() {
        let keys = MemKeys::default();
        let mut s = Settings::default();
        assert!(!s.brain_env(&keys).iter().any(|(k, _)| k == "FREEFALL_MAX_TURNS"));
        s.max_turns = 25;
        assert!(s.brain_env(&keys).contains(&("FREEFALL_MAX_TURNS".into(), "25".into())));
        assert!(validate("openrouter", "", "", MAX_TURNS + 1).is_err());
        assert_eq!(validate("openrouter", "", "", 12).unwrap().0.max_turns, 12);
        // An older gui.json without the field keeps the default.
        let old: Settings = serde_json::from_str(r#"{"provider":"gemini","model":""}"#).unwrap();
        assert_eq!(old.max_turns, 0);
    }
}
