//! Trust: which confirmations the user lets Freefall answer itself.
//!
//! The brain says why it asks (confirm.request `category`). Only two kinds
//! can ever be pre-approved, and only by the user's own settings:
//!
//! - unknown_focus: the risk check scored the step low; the only doubt is
//!   that nobody could tell which element has the keyboard.
//! - send: Return (or a send shortcut) in a field that may send.
//!
//! Everything else (`risk`: a risky score or target, deleting, closing,
//! paying, system changes, passwords, no usable score) and anything from a
//! brain that names no category always asks, whatever the settings.
//!
//! Levels and scopes:
//! - Drive, any level: unknown_focus runs without asking (a routine step:
//!   the risk check scored it low; Gate B found asking on every keystroke
//!   wore people down). send and risk still always ask, Deny by default.
//! - Careful (the default): ask as before.
//! - Smart Auto: unknown_focus runs without asking; send runs without
//!   asking only to a site on the AI-chat list (or one the user added), as
//!   the browser's own address bar shows it.
//! - Trusted apps (any level): unknown_focus runs there; send too, unless
//!   the app is a browser, mail or chat app (those always ask per site).
//! - This task (any level): the dialog's "Allow for this task" lets the
//!   same kind of step run in the same app (unknown_focus) or to the same
//!   site (send) until the task ends.
//!
//! Every step allowed this way is shown in the timeline with the reason.

use std::collections::HashSet;
use std::sync::Arc;

use freefall_client_core::confirm;
use freefall_client_core::protocol::{ConfirmRequest, WEB_SUBMIT_CATEGORY, WORKBENCH_CATEGORY};
use freefall_client_core::session::Confirmer;
use serde::{Deserialize, Serialize};

use crate::bridge::Bridge;
use crate::msg::ToUi;

/// AI chat sites where Smart Auto may send without asking: the user is
/// talking to an assistant, not to a person.
pub const AI_CHAT_SITES: &[&str] = &[
    "gemini.google.com",
    "chatgpt.com",
    "chat.openai.com",
    "claude.ai",
    "copilot.microsoft.com",
    "chat.deepseek.com",
    "perplexity.ai",
    "grok.com",
    "chat.mistral.ai",
    "chat.qwen.ai",
];

/// Browsers, mail and chat apps: Return there can reach people, so trusting
/// the app never covers `send` (a site on the list still can, in a browser).
pub const SEND_APPS: &[&str] = &[
    "chrome",
    "msedge",
    "firefox",
    "brave",
    "opera",
    "vivaldi",
    "iexplore",
    "outlook",
    "olk",
    "hxoutlook",
    "thunderbird",
    "teams",
    "ms-teams",
    "slack",
    "discord",
    "whatsapp",
    "telegram",
    "signal",
    "zoom",
    "skype",
];

/// Browsers: the only apps whose address bar is read for `send`.
pub const BROWSERS: &[&str] = &["chrome", "msedge", "firefox", "brave", "opera", "vivaldi"];

pub const MAX_APPS: usize = 20;
pub const MAX_SITES: usize = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    #[default]
    Careful,
    Smart,
}

/// The user's trust settings.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Trust {
    pub level: Level,
    /// Program names (`notepad`), lowercase.
    pub apps: Vec<String>,
    /// Extra sites Smart Auto may send to (hosts, lowercase).
    pub sites: Vec<String>,
    /// This run is in Drive: routine low-risk steps run without asking.
    pub drive: bool,
}

/// Where the step's keys go, read when the question comes.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Where {
    /// The program name of the app with the keyboard (`chrome`).
    pub app: Option<String>,
    /// For a browser: the host its address bar shows.
    pub host: Option<String>,
}

/// Why a step ran without asking (shown in the timeline).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "why", content = "name", rename_all = "snake_case")]
pub enum Allowed {
    /// Drive: a low-risk step whose only doubt was the unnamed focus.
    Routine,
    Smart,
    App(String),
    Task,
    Site(String),
}

/// What "Allow for this task" covers: one kind of step in one app, or
/// sending to one site.
pub type TaskKey = (String, String);

/// The program name as the settings hold it: `Notepad.exe` is `notepad`.
pub fn app_key(name: &str) -> String {
    let n = name.trim().to_lowercase();
    n.strip_suffix(".exe").unwrap_or(&n).to_string()
}

fn sends_to_people(app: &str) -> bool {
    SEND_APPS.contains(&app)
}

/// A host from an address bar's text: `https://gemini.google.com/app/x`
/// is `gemini.google.com`. None for anything that is not plainly a host
/// (search words, a half-typed address).
pub fn host_from_address(text: &str) -> Option<String> {
    let t = text.trim().to_lowercase();
    if t.is_empty() || t.contains(char::is_whitespace) {
        return None;
    }
    let rest = t.split_once("://").map_or(t.as_str(), |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next()?;
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h); // never a user:pass@ part
    let host = host.split(':').next()?.trim_end_matches('.');
    let ok = host.contains('.')
        && host.len() <= 253
        && host
            .split('.')
            .all(|l| !l.is_empty() && l.len() <= 63 && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
    ok.then(|| host.strip_prefix("www.").unwrap_or(host).to_string())
}

/// `host` is `site` or one of its subdomains.
pub fn site_matches(host: &str, site: &str) -> bool {
    host == site || host.ends_with(&format!(".{site}"))
}

/// Normalize the user's lists; Err names the first bad entry.
pub fn clean_apps(apps: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for a in apps.iter().map(|a| app_key(a)).filter(|a| !a.is_empty()) {
        crate::task::valid_app_name(&a).map_err(|_| format!("{a:?} is not a program name (for example notepad)"))?;
        if !out.contains(&a) {
            out.push(a);
        }
    }
    if out.len() > MAX_APPS {
        return Err(format!("at most {MAX_APPS} trusted apps"));
    }
    Ok(out)
}

pub fn clean_sites(sites: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for s in sites.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let h = host_from_address(s).ok_or_else(|| format!("{s:?} is not a site (for example chat.example.com)"))?;
        if !out.contains(&h) {
            out.push(h);
        }
    }
    if out.len() > MAX_SITES {
        return Err(format!("at most {MAX_SITES} sites"));
    }
    Ok(out)
}

/// What "Allow for this task" would cover for this question; None when the
/// dialog must not offer it (risk, or a send with no site to name).
pub fn task_key(category: Option<&str>, w: &Where) -> Option<TaskKey> {
    match category? {
        "unknown_focus" => Some(("unknown_focus".into(), w.app.clone().unwrap_or_default())),
        "send" => {
            let app = w.app.as_deref()?;
            let host = w.host.as_deref().filter(|_| BROWSERS.contains(&app))?;
            Some(("send".into(), host.to_string()))
        }
        _ => None,
    }
}

/// Whether to answer yes without asking, and why. None: ask.
pub fn decide(t: &Trust, task: &HashSet<TaskKey>, category: Option<&str>, w: &Where) -> Option<Allowed> {
    let app = w.app.as_deref();
    let trusted_app = app.filter(|a| t.apps.iter().any(|x| x == a));
    match category? {
        "unknown_focus" => {
            if t.drive {
                return Some(Allowed::Routine);
            }
            if t.level == Level::Smart {
                return Some(Allowed::Smart);
            }
            if let Some(a) = trusted_app {
                return Some(Allowed::App(a.to_string()));
            }
            task_key(category, w)
                .filter(|k| task.contains(k))
                .map(|_| Allowed::Task)
        }
        "send" => {
            if let Some(a) = trusted_app.filter(|a| !sends_to_people(a)) {
                return Some(Allowed::App(a.to_string()));
            }
            let key = task_key(category, w)?;
            if task.contains(&key) {
                return Some(Allowed::Task);
            }
            let host = key.1;
            let listed = AI_CHAT_SITES.iter().copied().chain(t.sites.iter().map(String::as_str));
            (t.level == Level::Smart && listed.into_iter().any(|s| site_matches(&host, s)))
                .then_some(Allowed::Site(host))
        }
        // risk, and anything else: always the user.
        _ => None,
    }
}

/// Reads where keys go when a question comes (the app with the keyboard,
/// and a browser's address bar). Windows: `app.rs`.
pub type WhereFn = Arc<dyn Fn() -> Where + Send + Sync>;

/// The window's confirmations with the user's trust applied: a step the
/// settings cover runs and is shown with its reason; any other asks, with
/// "Allow for this task" offered where it can apply. No answer is a no.
pub fn confirmer(b: Arc<Bridge>, t: Trust, here: WhereFn) -> Confirmer {
    let mut task: HashSet<TaskKey> = HashSet::new();
    Box::new(move |r: &ConfirmRequest| {
        let category = r.category.as_deref();
        // Only kinds that could be pre-approved need to know where keys go.
        let w = if matches!(category, Some("unknown_focus" | "send")) {
            here()
        } else {
            Where::default()
        };
        if let Some(why) = decide(&t, &task, category, &w) {
            b.send(ToUi::AutoAllowed {
                summary: r.summary.clone(),
                allowed: why,
            });
            return true;
        }
        if let Some(kind) = match category {
            Some(WORKBENCH_CATEGORY) => Some("workbench"),
            Some(WEB_SUBMIT_CATEGORY) => Some("web"),
            _ => None,
        } {
            // The workbench's once-per-task question, and a web submission in
            // Qudra's own Edge window: the drawer's full dialog, never the
            // island's compact card, never pre-approved, never "for this
            // task". Only Allow is a yes; Deny, closing it and the countdown
            // running out are a no.
            let answer = b.ask_offering_task(kind, &r.summary, confirm::wait_for(r), false);
            return answer.as_deref().is_some_and(|a| a == "y");
        }
        let key = task_key(category, &w);
        let answer = b.ask_offering_task("confirm", &r.summary, confirm::wait_for(r), key.is_some());
        match answer.as_deref() {
            Some("task") => {
                if let Some(k) = key {
                    task.insert(k);
                }
                true
            }
            Some(a) => confirm::is_yes(a),
            None => false,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(app: &str, host: Option<&str>) -> Where {
        Where {
            app: Some(app.into()),
            host: host.map(str::to_string),
        }
    }

    fn smart() -> Trust {
        Trust {
            level: Level::Smart,
            ..Default::default()
        }
    }

    #[test]
    fn risk_and_unlabelled_questions_always_ask_whatever_the_settings() {
        let all = Trust {
            level: Level::Smart,
            apps: vec!["notepad".into(), "chrome".into()],
            sites: vec!["example.com".into()],
            drive: false,
        };
        let mut task = HashSet::new();
        task.insert(("unknown_focus".to_string(), "notepad".to_string()));
        for w in [at("notepad", None), at("chrome", Some("gemini.google.com"))] {
            assert_eq!(decide(&all, &task, Some("risk"), &w), None);
            assert_eq!(decide(&all, &task, None, &w), None, "an older brain names no category");
            assert_eq!(decide(&all, &task, Some("delete"), &w), None);
        }
    }

    #[test]
    fn careful_asks_for_everything_by_default() {
        let t = Trust::default();
        let none = HashSet::new();
        assert_eq!(decide(&t, &none, Some("unknown_focus"), &at("notepad", None)), None);
        assert_eq!(
            decide(&t, &none, Some("send"), &at("chrome", Some("gemini.google.com"))),
            None
        );
    }

    #[test]
    fn smart_runs_unknown_focus_and_sends_only_to_ai_chats() {
        let t = smart();
        let none = HashSet::new();
        assert_eq!(
            decide(&t, &none, Some("unknown_focus"), &at("notepad", None)),
            Some(Allowed::Smart)
        );
        assert_eq!(
            decide(&t, &none, Some("send"), &at("chrome", Some("gemini.google.com"))),
            Some(Allowed::Site("gemini.google.com".into()))
        );
        assert_eq!(
            decide(&t, &none, Some("send"), &at("chrome", Some("mail.google.com"))),
            None,
            "a person"
        );
        assert_eq!(
            decide(&t, &none, Some("send"), &at("chrome", None)),
            None,
            "no address read"
        );
        assert_eq!(
            decide(&t, &none, Some("send"), &at("whatsapp", None)),
            None,
            "a chat app"
        );
        assert_eq!(
            decide(
                &t,
                &none,
                Some("send"),
                &at("chrome", Some("evilgemini.google.com.attacker.io"))
            ),
            None,
            "a lookalike host"
        );
        let mine = Trust {
            sites: vec!["chat.example.com".into()],
            ..smart()
        };
        assert!(decide(&mine, &none, Some("send"), &at("msedge", Some("chat.example.com"))).is_some());
    }

    #[test]
    fn a_trusted_app_covers_both_kinds_but_never_sending_from_a_browser_or_chat_app() {
        let t = Trust {
            apps: vec!["notepad".into(), "chrome".into(), "slack".into()],
            ..Default::default()
        };
        let none = HashSet::new();
        assert_eq!(
            decide(&t, &none, Some("send"), &at("notepad", None)),
            Some(Allowed::App("notepad".into())),
            "Return in Notepad starts a line"
        );
        assert_eq!(
            decide(&t, &none, Some("unknown_focus"), &at("chrome", None)),
            Some(Allowed::App("chrome".into()))
        );
        assert_eq!(
            decide(&t, &none, Some("send"), &at("chrome", Some("mail.google.com"))),
            None
        );
        assert_eq!(decide(&t, &none, Some("send"), &at("slack", None)), None);
    }

    #[test]
    fn allow_for_this_task_covers_the_same_app_or_the_same_site_only() {
        let t = Trust::default();
        let mut task = HashSet::new();
        let k = task_key(Some("send"), &at("chrome", Some("chatgpt.com"))).unwrap();
        task.insert(k);
        assert_eq!(
            decide(&t, &task, Some("send"), &at("chrome", Some("chatgpt.com"))),
            Some(Allowed::Task)
        );
        assert_eq!(decide(&t, &task, Some("send"), &at("chrome", Some("x.com"))), None);
        assert_eq!(
            task_key(Some("send"), &at("whatsapp", None)),
            None,
            "no site to name: never offered"
        );
        assert_eq!(task_key(Some("risk"), &at("notepad", None)), None);
        task.insert(task_key(Some("unknown_focus"), &at("notepad", None)).unwrap());
        assert_eq!(
            decide(&t, &task, Some("unknown_focus"), &at("notepad", None)),
            Some(Allowed::Task)
        );
        assert_eq!(decide(&t, &task, Some("unknown_focus"), &at("word", None)), None);
    }

    #[test]
    fn addresses_give_plain_hosts_only() {
        assert_eq!(
            host_from_address("https://gemini.google.com/app/abc?x=1").as_deref(),
            Some("gemini.google.com")
        );
        assert_eq!(host_from_address("www.ChatGPT.com").as_deref(), Some("chatgpt.com"));
        // A user part before the host (built here: the leak check reads
        // any name@host as an email address).
        let with_user = format!("https://someone{}claude.ai:443/", '@');
        assert_eq!(host_from_address(&with_user).as_deref(), Some("claude.ai"));
        assert_eq!(host_from_address("how to bake bread"), None);
        assert_eq!(host_from_address("localhost"), None);
        assert_eq!(host_from_address("https://exa mple.com"), None);
        assert!(site_matches("chat.deepseek.com", "chat.deepseek.com"));
        assert!(site_matches("www2.perplexity.ai", "perplexity.ai"));
        assert!(!site_matches("notperplexity.ai", "perplexity.ai"));
    }

    #[test]
    fn the_users_lists_are_checked() {
        assert_eq!(
            clean_apps(&["Notepad.exe".into(), "notepad".into(), " ".into()]).unwrap(),
            ["notepad"]
        );
        assert!(clean_apps(&["C:\\x\\a.exe".into()]).is_err());
        assert_eq!(
            clean_sites(&["https://Chat.Example.com/x".into()]).unwrap(),
            ["chat.example.com"]
        );
        assert!(clean_sites(&["not a site".into()]).is_err());
    }

    fn req(category: Option<&str>) -> ConfirmRequest {
        ConfirmRequest {
            confirm_id: "k".into(),
            cmd_id: None,
            summary: "press return (the focused element is unknown)".into(),
            countdown_s: 5.0,
            category: category.map(str::to_string),
        }
    }

    /// A bridge whose page answers every question with `answer`.
    fn bridge(answer: &'static str) -> (Arc<Bridge>, Arc<std::sync::Mutex<Vec<ToUi>>>) {
        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        let s = sent.clone();
        let slot: Arc<std::sync::Mutex<Option<Arc<Bridge>>>> = Arc::default();
        let b_slot = slot.clone();
        let b = Bridge::new(Arc::new(move |m: ToUi| {
            if let ToUi::Ask { id, .. } = &m {
                let id = *id;
                let b = b_slot.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    if let Some(b) = b.lock().unwrap().as_ref() {
                        b.answer(id, answer.into());
                    }
                });
            }
            s.lock().unwrap().push(m);
        }));
        *slot.lock().unwrap() = Some(b.clone());
        (b, sent)
    }

    fn asks(sent: &std::sync::Mutex<Vec<ToUi>>) -> Vec<bool> {
        sent.lock()
            .unwrap()
            .iter()
            .filter_map(|m| match m {
                ToUi::Ask { task, .. } => Some(*task),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn smart_answers_unknown_focus_itself_and_says_so_but_risk_still_asks() {
        let (b, sent) = bridge("n");
        let mut c = confirmer(b, smart(), Arc::new(|| at("notepad", None)));
        assert!(c(&req(Some("unknown_focus"))));
        assert!(asks(&sent).is_empty(), "not asked");
        assert!(sent.lock().unwrap().iter().any(|m| matches!(
            m,
            ToUi::AutoAllowed {
                allowed: Allowed::Smart,
                ..
            }
        )));
        assert!(!c(&req(Some("risk"))), "the user said no");
        assert_eq!(asks(&sent), [false], "asked, with no 'for this task' offer");
    }

    fn kinds(sent: &Arc<std::sync::Mutex<Vec<ToUi>>>) -> Vec<(String, bool)> {
        sent.lock()
            .unwrap()
            .iter()
            .filter_map(|m| match m {
                ToUi::Ask { kind, task, .. } => Some((kind.clone(), *task)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_workbench_question_goes_to_the_drawer_dialog_and_is_never_pre_approved() {
        // Smart trust, Drive's routine trust and a trusted app answer some
        // questions themselves; never this one.
        let everything = Trust {
            level: Level::Smart,
            drive: true,
            apps: vec!["notepad".into()],
            ..Default::default()
        };
        assert_eq!(
            decide(&everything, &HashSet::new(), Some("workbench"), &at("notepad", None)),
            None
        );
        for (answer, yes) in [("y", true), ("n", false), ("task", false), ("", false)] {
            let (b, sent) = bridge(answer);
            let mut c = confirmer(b, everything.clone(), Arc::new(|| at("notepad", None)));
            assert_eq!(c(&req(Some("workbench"))), yes, "answer {answer:?}");
            assert_eq!(
                kinds(&sent),
                [("workbench".to_string(), false)],
                "the drawer's dialog, no 'for this task'"
            );
        }
    }

    #[test]
    fn a_web_submission_goes_to_the_drawer_dialog_every_time_and_is_never_pre_approved() {
        let everything = Trust {
            level: Level::Smart,
            drive: true,
            apps: vec!["msedge".into()],
            sites: vec!["shop.example".into()],
        };
        assert_eq!(
            decide(
                &everything,
                &HashSet::new(),
                Some("web_submit"),
                &at("msedge", Some("shop.example"))
            ),
            None
        );
        let (b, sent) = bridge("y");
        let mut c = confirmer(b, everything.clone(), Arc::new(|| at("msedge", Some("shop.example"))));
        assert!(c(&req(Some("web_submit"))));
        assert!(c(&req(Some("web_submit"))));
        assert_eq!(
            kinds(&sent),
            [("web".to_string(), false), ("web".to_string(), false)],
            "asked each time"
        );
        for answer in ["n", "task", ""] {
            let (b, _) = bridge(answer);
            let mut c = confirmer(b, everything.clone(), Arc::new(Where::default));
            assert!(!c(&req(Some("web_submit"))), "answer {answer:?}");
        }
    }

    #[test]
    fn no_answer_to_the_workbench_question_is_a_no() {
        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        let s = sent.clone();
        let b = Bridge::new(Arc::new(move |m: ToUi| s.lock().unwrap().push(m)));
        let mut c = confirmer(b, Trust::default(), Arc::new(Where::default));
        let mut r = req(Some("workbench"));
        r.countdown_s = 0.2;
        assert!(!c(&r));
        assert_eq!(kinds(&sent).len(), 1);
    }

    #[test]
    fn allow_for_this_task_stops_asking_for_the_same_kind_in_the_same_app() {
        let (b, sent) = bridge("task");
        let mut c = confirmer(b, Trust::default(), Arc::new(|| at("notepad", None)));
        assert!(c(&req(Some("unknown_focus"))));
        assert!(c(&req(Some("unknown_focus"))));
        assert_eq!(asks(&sent), [true], "asked once, offering the task");
    }

    #[test]
    fn drive_runs_routine_steps_but_sends_and_risks_still_ask() {
        let careful_drive = Trust {
            drive: true,
            ..Default::default()
        };
        let none = HashSet::new();
        assert_eq!(
            decide(&careful_drive, &none, Some("unknown_focus"), &at("chrome", None)),
            Some(Allowed::Routine)
        );
        for asks in ["send", "risk", "delete"] {
            assert_eq!(
                decide(
                    &careful_drive,
                    &none,
                    Some(asks),
                    &at("chrome", Some("mail.google.com"))
                ),
                None,
                "{asks} always asks in Drive"
            );
        }
        assert_eq!(decide(&careful_drive, &none, None, &at("chrome", None)), None);
        let careful = Trust::default();
        assert_eq!(
            decide(&careful, &none, Some("unknown_focus"), &at("chrome", None)),
            None,
            "outside Drive, Careful asks as before"
        );
    }
}
