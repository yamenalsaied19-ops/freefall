//! The Island's state, sizes and layout, OS-neutral and tested. The Windows
//! window (`island_win.rs`) only draws the `Scene` this builds and reports
//! clicks, keys and time back.
//!
//! States, in the order they win: a question for the user, listening, an
//! error, working, done, idle. Sizes are in DIP (device-independent pixels,
//! 1/96 inch) from the V3 spec; Arabic mirrors the layout. Every string
//! that comes from a model, an app or the user sits between U+2068 and
//! U+2069 (first-strong isolate), so "Clicking «Send»" never reorders.

use crate::msg::ToUi;

/// What idle looks like (Settings › Appearance).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdleMode {
    /// 108×24 with the mark and a status dot.
    #[default]
    Always,
    /// A 44×5 notch that opens under the pointer.
    Hover,
    /// Nothing while idle.
    Hidden,
}

/// What a click or a key on the island does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Btn {
    Deny,
    Allow,
    AllowTask,
    /// "Waiting for <app>'s answer": one more period (at most twice).
    KeepWaiting,
    /// "Waiting for <app>'s answer": end the task now.
    CancelWait,
    /// Live on (the hover pill): opens the drawer's Drive dialog first.
    Live,
    /// Live's microphone off or on (Live stays on).
    LiveMute,
    /// Live off.
    LiveStop,
    Stop,
    /// The mark: opens the drawer.
    Mark,
}

/// Colours, by meaning (the renderer holds the values).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ink {
    Primary,
    Secondary,
    Accent,
    Success,
    Warning,
    Danger,
    Recording,
    OnAccent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// The safe default (Deny): an outline.
    Outline,
    /// A neutral raised button.
    Raised,
}

/// One thing to draw, in DIP from the island's top-left.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    /// Text in a box `w` wide: one line cut with an ellipsis, or wrapped
    /// (`wrap`) within `h`.
    Text {
        s: String,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        size: f32,
        bold: bool,
        ink: Ink,
        wrap: bool,
        tabular: bool,
    },
    Circle {
        cx: f32,
        cy: f32,
        r: f32,
        ink: Ink,
    },
    /// Freefall's mark: a rounded accent square with an F.
    Mark {
        x: f32,
        y: f32,
        size: f32,
    },
    /// A ring: `progress` 0..1, or None for a turning arc at angle `spin`.
    Ring {
        cx: f32,
        cy: f32,
        r: f32,
        progress: Option<f32>,
        spin: f32,
    },
    Button {
        btn: Btn,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        label: String,
        style: Style,
        focused: bool,
    },
    /// The round Stop button with a square in it.
    Stop {
        cx: f32,
        cy: f32,
        r: f32,
        focused: bool,
    },
    /// A thin bar along an edge, filled `frac` (0..1) from the start side.
    Bar {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        frac: f32,
        ink: Ink,
    },
}

/// What the window shows now.
#[derive(Debug, Clone, PartialEq)]
pub struct Scene {
    pub w: f32,
    pub h: f32,
    pub r: f32,
    /// Opacity of the whole pill (idle is 0.85).
    pub alpha: f32,
    pub items: Vec<Item>,
    /// Clicks pass through to the app below (idle, except the mark once
    /// the pointer rests on it).
    pub click_through: bool,
    /// Redraw on every tick (a turning ring, a countdown).
    pub animated: bool,
    /// Nothing to show (idle Hidden): the window hides.
    pub hidden: bool,
    /// What a screen reader says for the window (its title).
    pub name: String,
}

/// Text measuring: (width, height) in DIP for `s` at `size`, wrapped at
/// `max_w` when given. The window measures with DirectWrite.
pub trait Measure {
    fn text(&self, s: &str, size: f32, bold: bool, max_w: Option<f32>) -> (f32, f32);
}

struct Ask {
    id: u64,
    text: String,
    task: bool,
    asked_at: u64,
    total_ms: u64,
}

/// Live on the island (ToUi::Live).
struct LiveView {
    state: String,
    muted: bool,
    heard: String,
}

/// "Waiting for <app>'s answer" (task.waiting).
struct Waiting {
    app: String,
    since: u64,
    /// When this period ends (ms, the model's clock).
    until: u64,
    total_ms: u64,
    keeps_left: u32,
}

struct Done {
    ok: bool,
    text: String,
    until: u64,
}

/// First-strong isolate around text from outside Freefall.
pub fn isolate(s: &str) -> String {
    format!("\u{2068}{s}\u{2069}")
}

fn has_arabic(s: &str) -> bool {
    s.chars().any(|c| ('\u{0600}'..='\u{06ff}').contains(&c))
}

struct Words {
    live: &'static str,
    live_starting: &'static str,
    live_listening: &'static str,
    live_speaking: &'static str,
    live_acting: &'static str,
    live_waiting: &'static str,
    mute: &'static str,
    unmute: &'static str,
    live_stop: &'static str,
    listening: &'static str,
    thinking: &'static str,
    working: &'static str,
    esc: &'static str,
    ask_title: &'static str,
    deny: &'static str,
    allow: &'static str,
    allow_task: &'static str,
    done: &'static str,
    failed: &'static str,
    waiting_for: &'static str,
    keep_waiting: &'static str,
    cancel: &'static str,
    answered: &'static str,
    needs_you: &'static str,
    verified: &'static str,
    sent: &'static str,
    unconfirmed: &'static str,
    plan_only: &'static str,
}

const EN: Words = Words {
    listening: "Listening… let go to send",
    thinking: "Thinking",
    working: "Working",
    esc: "Esc twice stops",
    ask_title: "Qudra needs your OK",
    deny: "Deny",
    allow: "Allow once",
    allow_task: "Allow for this task",
    done: "Done",
    failed: "Didn't finish",
    waiting_for: "Waiting for {app}'s answer",
    live: "Live",
    live_starting: "Starting Live…",
    live_listening: "Listening",
    live_speaking: "Speaking",
    live_acting: "Acting",
    live_waiting: "Waiting for you",
    mute: "Mute",
    unmute: "Unmute",
    live_stop: "Stop",
    keep_waiting: "Keep waiting",
    cancel: "Cancel",
    answered: "Answered",
    needs_you: "Needs you: see the question",
    verified: "Done ✓ checked",
    sent: "Sent, not confirmed",
    unconfirmed: "Not confirmed: check it",
    plan_only: "Plan only: nothing was done",
};

const AR: Words = Words {
    listening: "أستمع… اترك المفتاح للإرسال",
    thinking: "يفكر",
    working: "يعمل",
    esc: "Esc مرتين للإيقاف",
    ask_title: "تحتاج قُدرة إلى موافقتك",
    deny: "رفض",
    allow: "سماح مرة واحدة",
    allow_task: "سماح لهذه المهمة",
    done: "تم",
    failed: "لم تكتمل",
    waiting_for: "بانتظار رد {app}",
    live: "مباشر",
    live_starting: "يبدأ الوضع المباشر…",
    live_listening: "أستمع",
    live_speaking: "أتحدث",
    live_acting: "أنفّذ",
    live_waiting: "بانتظارك",
    mute: "كتم",
    unmute: "إلغاء الكتم",
    live_stop: "إيقاف",
    keep_waiting: "انتظر أكثر",
    cancel: "إلغاء",
    answered: "تمت الإجابة",
    needs_you: "بانتظارك: انظر السؤال",
    verified: "تم ✓ وتحققت",
    sent: "أُرسل، دون تأكيد",
    unconfirmed: "غير مؤكَّد: تحقق منه",
    plan_only: "تخطيط فقط: لم يُنفَّذ شيء",
};

fn verb(v: &str, arabic: bool) -> &'static str {
    let en = match v {
        "click" => ("Clicking", "ينقر"),
        "double_click" => ("Double-clicking", "ينقر مرتين"),
        "right_click" => ("Right-clicking", "ينقر بالزر الأيمن"),
        "type" => ("Typing", "يكتب"),
        "press" | "hold" | "release" => ("Pressing", "يضغط"),
        "scroll" => ("Scrolling", "يمرر"),
        "drag" => ("Dragging", "يسحب"),
        "open" => ("Opening", "يفتح"),
        "wait" => ("Waiting", "ينتظر"),
        "focus" => ("Focusing", "يركز على"),
        "move" => ("Moving", "يحرك"),
        _ => ("Working", "يعمل"),
    };
    if arabic { en.1 } else { en.0 }
}

/// The island's state.
pub struct Model {
    pub arabic: bool,
    pub idle: IdleMode,
    pub hotkey: String,
    /// The pointer rests on the idle mark: idle opens and takes clicks.
    pub hover: bool,
    busy: bool,
    label: String,
    what: String,
    step: u32,
    max: u32,
    listening_since: Option<u64>,
    ask: Option<Ask>,
    waiting: Option<Waiting>,
    /// Live is on: its state ("listening", ...), Mute, and the last words heard.
    live: Option<LiveView>,
    /// The keyboard path: the focused button while the island has focus.
    focus: Option<Btn>,
    done: Option<Done>,
}

impl Model {
    pub fn new(arabic: bool, idle: IdleMode) -> Model {
        Model {
            arabic,
            idle,
            hotkey: crate::hotkey::DEFAULT.into(),
            hover: false,
            busy: false,
            label: String::new(),
            what: String::new(),
            step: 0,
            max: 0,
            listening_since: None,
            ask: None,
            waiting: None,
            live: None,
            focus: None,
            done: None,
        }
    }

    fn words(&self) -> &'static Words {
        if self.arabic { &AR } else { &EN }
    }

    /// Take in a message the pages get too. `now` in ms.
    pub fn on(&mut self, m: &ToUi, now: u64) {
        match m {
            ToUi::Busy { busy, .. } => {
                self.busy = *busy;
                if *busy {
                    self.done = None;
                    self.what.clear();
                    self.label.clear();
                    self.step = 0;
                    self.max = 0;
                }
            }
            ToUi::Status { label } => self.label = label.clone(),
            ToUi::Progress { step, max } => {
                self.step = *step;
                self.max = *max;
            }
            ToUi::Step { card } => {
                let v = verb(card.verb, self.arabic);
                let on = card
                    .name
                    .as_deref()
                    .or(card.keys.as_deref())
                    .filter(|s| !s.trim().is_empty());
                self.what = match on {
                    Some(n) if self.arabic => format!("{v} «{}»", isolate(n)),
                    Some(n) => format!("{v} “{}”", isolate(n)),
                    None => v.to_string(),
                };
            }
            ToUi::Heard { text } => self.what = format!("“{}”", isolate(text)),
            ToUi::Listening { on } => self.listening_since = on.then_some(now),
            ToUi::Ask {
                id,
                kind,
                text,
                seconds,
                task,
            } if kind == "confirm" => {
                self.ask = Some(Ask {
                    id: *id,
                    text: text.clone(),
                    task: *task,
                    asked_at: now,
                    total_ms: seconds.saturating_mul(1000).max(1),
                });
                self.focus = None;
            }
            ToUi::AskClosed { id } => {
                if self.ask.as_ref().is_some_and(|a| a.id == *id) {
                    self.ask = None;
                    self.focus = None;
                }
            }
            ToUi::Live { state, muted, notice } => {
                if state == "off" {
                    self.live = None;
                    if let Some(n) = notice {
                        // Why Live ended (the daily cap, a microphone problem): shown, not only spoken.
                        self.done = Some(Done {
                            ok: false,
                            text: n.clone(),
                            until: now + 12_000,
                        });
                    }
                } else {
                    let heard = self.live.take().map(|l| l.heard).unwrap_or_default();
                    self.live = Some(LiveView {
                        state: state.clone(),
                        muted: *muted,
                        heard,
                    });
                }
            }
            ToUi::LiveMuted { muted } => {
                if let Some(l) = self.live.as_mut() {
                    l.muted = *muted;
                }
            }
            ToUi::LiveHeard { user: true, text, .. } => {
                if let Some(l) = self.live.as_mut() {
                    l.heard = text
                        .chars()
                        .rev()
                        .take(60)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect();
                }
            }
            ToUi::Waiting {
                app,
                max_wait_s,
                keeps_left,
                active,
            } => {
                if *active {
                    let total_ms = (max_wait_s * 1000.0).max(1.0) as u64;
                    let since = self.waiting.as_ref().map_or(now, |w| w.since);
                    self.waiting = Some(Waiting {
                        app: app.clone(),
                        since,
                        until: now + total_ms,
                        total_ms,
                        keeps_left: *keeps_left,
                    });
                } else {
                    self.waiting = None;
                }
            }
            ToUi::Done { ok, error, result, .. } => {
                self.busy = false;
                self.waiting = None;
                // The evidence decides the words: a promise never shows "Done".
                let ok = *ok && result.as_deref() != Some("couldnt_finish");
                let w = self.words();
                let unsure = match result.as_deref() {
                    Some("not_confirmed") => Some(w.unconfirmed),
                    Some("sent_unconfirmed") => Some(w.sent),
                    Some("plan_only") => Some(w.plan_only),
                    _ => None,
                };
                self.done = Some(Done {
                    ok,
                    text: if let Some(text) = unsure {
                        text.to_string()
                    } else if ok {
                        match result.as_deref() {
                            Some("answered") => w.answered,
                            Some("needs_you") => w.needs_you,
                            Some("done_verified") => w.verified,
                            _ => w.done,
                        }
                        .to_string()
                    } else if result.as_deref() == Some("couldnt_finish") && error.is_none() {
                        w.failed.to_string()
                    } else {
                        error
                            .clone()
                            .map(|e| isolate(&e))
                            .unwrap_or_else(|| self.words().failed.into())
                    },
                    until: now + if ok { 2500 } else { 12_000 },
                });
            }
            ToUi::Engine { ok: false, text } => {
                self.done = Some(Done {
                    ok: false,
                    text: isolate(text),
                    until: now + 12_000,
                });
            }
            ToUi::Hotkey { combo, ok: true, .. } => self.hotkey = combo.clone(),
            _ => {}
        }
    }

    /// The question being asked, if any.
    pub fn asking(&self) -> Option<u64> {
        self.ask.as_ref().map(|a| a.id)
    }

    /// Something other than idle is showing.
    pub fn active(&self, now: u64) -> bool {
        self.ask.is_some()
            || self.listening_since.is_some()
            || self.busy
            || self.done.as_ref().is_some_and(|d| now < d.until)
    }

    /// The keyboard path: focus the question with Deny, the safe default.
    pub fn focus_ask(&mut self) -> bool {
        if self.ask.is_some() {
            self.focus = Some(Btn::Deny);
            true
        } else {
            false
        }
    }

    pub fn focused(&self) -> Option<Btn> {
        self.focus
    }

    /// A UI Automation client moved focus to a button of the question.
    pub fn focus_button(&mut self, b: Btn) {
        if self.ask_buttons().contains(&b) {
            self.focus = Some(b);
        }
    }

    fn ask_buttons(&self) -> Vec<Btn> {
        match &self.ask {
            Some(a) if a.task => vec![Btn::Deny, Btn::Allow, Btn::AllowTask],
            Some(_) => vec![Btn::Deny, Btn::Allow],
            None => Vec::new(),
        }
    }

    /// A key while the island has focus. Returns the answer to send:
    /// (question id, "y" | "n" | "task"), or None.
    pub fn key(&mut self, key: Key) -> Option<(u64, &'static str)> {
        let buttons = self.ask_buttons();
        let current = self.focus?;
        let i = buttons.iter().position(|b| *b == current).unwrap_or(0);
        match key {
            Key::Next => {
                self.focus = buttons.get((i + 1) % buttons.len()).copied();
                None
            }
            Key::Prev => {
                self.focus = buttons.get((i + buttons.len() - 1) % buttons.len()).copied();
                None
            }
            Key::Choose => self.answer(current),
            // Esc is always No.
            Key::Cancel => self.answer(Btn::Deny),
        }
    }

    /// A click or a chosen button: the answer to send for a question.
    pub fn answer(&mut self, b: Btn) -> Option<(u64, &'static str)> {
        let a = self.ask.as_ref()?;
        let text = match b {
            Btn::Deny => "n",
            Btn::Allow => "y",
            Btn::AllowTask if a.task => "task",
            _ => return None,
        };
        let id = a.id;
        self.ask = None;
        self.focus = None;
        Some((id, text))
    }

    /// The scene at `now` (ms); `spin` turns the indeterminate ring.
    pub fn scene(&self, now: u64, spin: f32, m: &dyn Measure) -> Scene {
        let ar = self.arabic;
        let (big, small) = if ar { (14.0, 12.5) } else { (13.0, 11.5) };
        let words = self.words();
        let mut s = if let Some(a) = &self.ask {
            self.ask_scene(a, now, big, m)
        } else if let Some(w) = &self.waiting {
            self.waiting_scene(w, now, big, small, m)
        } else if let Some(l) = &self.live {
            self.live_scene(l, big, small, m)
        } else if let Some(since) = self.listening_since {
            let secs = now.saturating_sub(since) / 1000;
            let timer = format!("{}:{:02}", secs / 60, secs % 60);
            let tw = m.text(&timer, small, false, None).0;
            Scene {
                w: 236.0,
                h: 40.0,
                r: 20.0,
                alpha: 1.0,
                items: vec![
                    Item::Circle {
                        cx: 20.0,
                        cy: 20.0,
                        r: 5.0,
                        ink: Ink::Recording,
                    },
                    text(
                        words.listening,
                        34.0,
                        11.0,
                        236.0 - 34.0 - tw - 24.0,
                        big,
                        true,
                        Ink::Primary,
                        m,
                    ),
                    Item::Text {
                        s: timer,
                        x: 236.0 - 16.0 - tw,
                        y: 12.0,
                        w: tw,
                        h: 18.0,
                        size: small,
                        bold: false,
                        ink: Ink::Secondary,
                        wrap: false,
                        tabular: true,
                    },
                ],
                click_through: false,
                animated: true,
                hidden: false,
                name: words.listening.into(),
            }
        } else if let Some(d) = self.done.as_ref().filter(|d| !d.ok && now < d.until) {
            self.error_scene(&d.text, big, m)
        } else if self.busy {
            self.work_scene(spin, big, small, m)
        } else if let Some(d) = self.done.as_ref().filter(|d| now < d.until) {
            Scene {
                w: 200.0,
                h: 40.0,
                r: 20.0,
                alpha: 1.0,
                items: vec![
                    Item::Circle {
                        cx: 22.0,
                        cy: 20.0,
                        r: 9.0,
                        ink: Ink::Success,
                    },
                    glyph("✓", 22.0, 20.0, Ink::OnAccent),
                    text(&d.text, 40.0, 11.0, 144.0, big, true, Ink::Primary, m),
                ],
                click_through: false,
                animated: false,
                hidden: false,
                name: d.text.clone(),
            }
        } else {
            self.idle_scene(small, m)
        };
        if ar {
            mirror(&mut s);
        }
        s
    }

    fn idle_scene(&self, small: f32, m: &dyn Measure) -> Scene {
        let name = format!("{} · {}", crate::brand::name(self.arabic), self.hotkey);
        if self.hover {
            let tw = m.text(&name, small, false, None).0;
            let live_w = m.text(self.words().live, small, false, None).0 + 20.0;
            let w = (40.0 + tw + 16.0 + live_w).clamp(232.0, 400.0);
            return Scene {
                w,
                h: 32.0,
                r: 16.0,
                alpha: 1.0,
                items: vec![
                    Item::Mark {
                        x: 12.0,
                        y: 8.0,
                        size: 16.0,
                    },
                    // Live on, one click away (the drawer asks Drive's question first).
                    Item::Button {
                        btn: Btn::Live,
                        x: w - 8.0 - live_w,
                        y: 4.0,
                        w: live_w,
                        h: 24.0,
                        label: self.words().live.into(),
                        style: Style::Raised,
                        focused: self.focus == Some(Btn::Live),
                    },
                    Item::Text {
                        s: name.clone(),
                        x: 38.0,
                        y: 8.0,
                        w: w - 38.0 - 12.0 - live_w,
                        h: 16.0,
                        size: small,
                        bold: false,
                        ink: Ink::Secondary,
                        wrap: false,
                        tabular: false,
                    },
                ],
                click_through: false,
                animated: false,
                hidden: false,
                name,
            };
        }
        match self.idle {
            IdleMode::Hidden => Scene {
                w: 44.0,
                h: 5.0,
                r: 2.5,
                alpha: 0.0,
                items: Vec::new(),
                click_through: true,
                animated: false,
                hidden: true,
                name,
            },
            IdleMode::Hover => Scene {
                w: 44.0,
                h: 5.0,
                r: 2.5,
                alpha: 0.85,
                items: Vec::new(),
                click_through: true,
                animated: false,
                hidden: false,
                name,
            },
            IdleMode::Always => Scene {
                w: 108.0,
                h: 24.0,
                r: 12.0,
                alpha: 0.85,
                items: vec![
                    Item::Mark {
                        x: 8.0,
                        y: 5.0,
                        size: 14.0,
                    },
                    Item::Text {
                        s: crate::brand::name(self.arabic).into(),
                        x: 28.0,
                        y: 4.0,
                        w: 60.0,
                        h: 16.0,
                        size: small,
                        bold: true,
                        ink: Ink::Primary,
                        wrap: false,
                        tabular: false,
                    },
                    Item::Circle {
                        cx: 96.0,
                        cy: 12.0,
                        r: 3.0,
                        ink: Ink::Success,
                    },
                ],
                click_through: true,
                animated: false,
                hidden: false,
                name,
            },
        }
    }

    fn work_scene(&self, spin: f32, big: f32, small: f32, m: &dyn Measure) -> Scene {
        let words = self.words();
        let progress = (self.max > 0).then(|| (self.step as f32 / self.max as f32).clamp(0.0, 1.0));
        let step = if self.max > 0 {
            if self.arabic {
                format!("الخطوة {} من {} · {}", self.step, self.max, words.esc)
            } else {
                format!("Step {} of {} · {}", self.step, self.max, words.esc)
            }
        } else {
            words.esc.to_string()
        };
        let label = if !self.what.is_empty() {
            self.what.clone()
        } else if self.label == "Thinking" || self.label.is_empty() && self.max == 0 {
            words.thinking.to_string()
        } else {
            words.working.to_string()
        };
        let (w, h) = (340.0, 44.0);
        Scene {
            w,
            h,
            r: 22.0,
            alpha: 1.0,
            items: vec![
                Item::Ring {
                    cx: 22.0,
                    cy: 22.0,
                    r: 9.0,
                    progress,
                    spin,
                },
                text(&label, 42.0, 5.0, 220.0, big, true, Ink::Primary, m),
                Item::Text {
                    s: step,
                    x: 42.0,
                    y: 24.0,
                    w: 240.0,
                    h: 16.0,
                    size: small,
                    bold: false,
                    ink: Ink::Secondary,
                    wrap: false,
                    tabular: true,
                },
                Item::Stop {
                    cx: w - 24.0,
                    cy: 22.0,
                    r: 14.0,
                    focused: self.focus == Some(Btn::Stop),
                },
            ],
            click_through: false,
            animated: progress.is_none(),
            hidden: false,
            name: label,
        }
    }

    fn error_scene(&self, msg: &str, big: f32, m: &dyn Measure) -> Scene {
        let w = 380.0;
        let tw = w - 44.0 - 16.0;
        let (_, th) = m.text(msg, big, false, Some(tw));
        let th = th.min(big * 1.5 * 4.0);
        let h = (th + 22.0).max(40.0);
        Scene {
            w,
            h,
            r: 22.0f32.min(h / 2.0),
            alpha: 1.0,
            items: vec![
                Item::Circle {
                    cx: 22.0,
                    cy: 20.0,
                    r: 9.0,
                    ink: Ink::Danger,
                },
                glyph("!", 22.0, 20.0, Ink::OnAccent),
                Item::Text {
                    s: msg.to_string(),
                    x: 44.0,
                    y: 11.0,
                    w: tw,
                    h: th,
                    size: big,
                    bold: false,
                    ink: Ink::Primary,
                    wrap: true,
                    tabular: false,
                },
            ],
            click_through: false,
            animated: false,
            hidden: false,
            name: msg.to_string(),
        }
    }

    /// Live: a dot and the state in words (Listening, Speaking, Acting,
    /// Waiting for you), the last words heard, and one-click Mute and Stop.
    fn live_scene(&self, l: &LiveView, big: f32, small: f32, m: &dyn Measure) -> Scene {
        let words = self.words();
        let (width, pad) = (360.0, 14.0);
        let (label, ink) = match l.state.as_str() {
            "starting" => (words.live_starting, Ink::Secondary),
            "speaking" => (words.live_speaking, Ink::Accent),
            "acting" => (words.live_acting, Ink::Warning),
            "waiting" => (words.live_waiting, Ink::Warning),
            _ => (words.live_listening, Ink::Recording),
        };
        let label = if l.muted && l.state != "starting" {
            format!("{label} · {}", words.mute)
        } else {
            label.to_string()
        };
        let buttons = [
            (Btn::LiveStop, words.live_stop, Style::Outline),
            (
                Btn::LiveMute,
                if l.muted { words.unmute } else { words.mute },
                Style::Raised,
            ),
        ];
        let mut x = width - pad;
        let mut items = Vec::new();
        for (btn, text_, style) in buttons {
            let bw = m.text(text_, small, false, None).0 + 22.0;
            x -= bw;
            items.push(Item::Button {
                btn,
                x,
                y: 9.0,
                w: bw,
                h: 26.0,
                label: text_.into(),
                style,
                focused: self.focus == Some(btn),
            });
            x -= 6.0;
        }
        items.push(Item::Circle {
            cx: pad + 6.0,
            cy: 22.0,
            r: 6.0,
            ink: if l.muted { Ink::Secondary } else { ink },
        });
        let text_w = x - (pad + 20.0) - 4.0;
        items.push(text(
            &label,
            pad + 20.0,
            if l.heard.is_empty() { 13.0 } else { 6.0 },
            text_w,
            big,
            true,
            Ink::Primary,
            m,
        ));
        if !l.heard.is_empty() {
            items.push(Item::Text {
                s: isolate(&l.heard),
                x: pad + 20.0,
                y: 24.0,
                w: text_w,
                h: 14.0,
                size: small,
                bold: false,
                ink: Ink::Secondary,
                wrap: false,
                tabular: false,
            });
        }
        Scene {
            w: width,
            h: 44.0,
            r: 22.0,
            alpha: 1.0,
            items,
            click_through: false,
            animated: l.state != "listening",
            hidden: false,
            name: format!("{} · {label}", words.live),
        }
    }

    /// Live's Mute button: the new mute state, when Live is on.
    pub fn live_mute_pressed(&self) -> Option<bool> {
        self.live.as_ref().map(|l| !l.muted)
    }

    /// "Waiting for Gemini's answer  0:42" with Keep waiting (while any are
    /// left) and Cancel; a bar shows the time left in this period.
    fn waiting_scene(&self, w: &Waiting, now: u64, big: f32, small: f32, m: &dyn Measure) -> Scene {
        let words = self.words();
        let (width, pad) = (380.0, 16.0);
        let title = words.waiting_for.replace("{app}", &isolate(&w.app));
        let secs = now.saturating_sub(w.since) / 1000;
        let timer = format!("{}:{:02}", secs / 60, secs % 60);
        let tw = m.text(&timer, small, false, None).0;
        let (title_y, row_y, bh) = (14.0, 46.0, 30.0);
        let h = row_y + bh + 16.0;
        let mut items = vec![
            Item::Circle {
                cx: pad + 4.0,
                cy: title_y + 9.0,
                r: 4.0,
                ink: Ink::Accent,
            },
            text(
                &title,
                pad + 16.0,
                title_y,
                width - 2.0 * pad - 24.0 - tw,
                big,
                true,
                Ink::Primary,
                m,
            ),
            Item::Text {
                s: timer.clone(),
                x: width - pad - tw,
                y: title_y + 1.0,
                w: tw,
                h: 18.0,
                size: small,
                bold: false,
                ink: Ink::Secondary,
                wrap: false,
                tabular: true,
            },
        ];
        let mut x = width - pad;
        for b in self.wait_buttons(w) {
            let label = if b == Btn::KeepWaiting {
                words.keep_waiting
            } else {
                words.cancel
            };
            let bw = m.text(label, big, false, None).0 + 28.0;
            x -= bw;
            items.push(Item::Button {
                btn: b,
                x,
                y: row_y,
                w: bw,
                h: bh,
                label: label.into(),
                style: if b == Btn::CancelWait {
                    Style::Outline
                } else {
                    Style::Raised
                },
                focused: self.focus == Some(b),
            });
            x -= 8.0;
        }
        let left = w.until.saturating_sub(now) as f32 / w.total_ms as f32;
        items.push(Item::Bar {
            x: 0.0,
            y: h - 2.0,
            w: width,
            h: 2.0,
            frac: left.clamp(0.0, 1.0),
            ink: Ink::Accent,
        });
        Scene {
            w: width,
            h,
            r: 22.0,
            alpha: 1.0,
            items,
            click_through: false,
            animated: true,
            hidden: false,
            name: format!("{title}, {timer}"),
        }
    }

    /// Cancel last, nearest the hand; Keep waiting only while one is left.
    fn wait_buttons(&self, w: &Waiting) -> Vec<Btn> {
        if w.keeps_left > 0 {
            vec![Btn::CancelWait, Btn::KeepWaiting]
        } else {
            vec![Btn::CancelWait]
        }
    }

    /// A waiting card's button was pressed: Some(true) keep, Some(false) cancel.
    pub fn wait_pressed(&mut self, b: Btn) -> Option<bool> {
        self.waiting.as_ref()?;
        match b {
            Btn::KeepWaiting if self.waiting.as_ref().is_some_and(|w| w.keeps_left > 0) => Some(true),
            Btn::CancelWait => Some(false),
            _ => None,
        }
    }

    fn ask_scene(&self, a: &Ask, now: u64, big: f32, m: &dyn Measure) -> Scene {
        let words = self.words();
        let (w, pad) = (420.0, 16.0);
        let body = isolate(&a.text);
        let (_, th) = m.text(&body, big, false, Some(w - 2.0 * pad));
        let th = th.min(120.0);
        let title_y = 14.0;
        let body_y = title_y + 26.0;
        let row_y = body_y + th + 14.0;
        let bh = 30.0;
        let h = row_y + bh + 16.0;
        let mut items = vec![
            Item::Circle {
                cx: pad + 4.0,
                cy: title_y + 9.0,
                r: 4.0,
                ink: Ink::Warning,
            },
            text(
                words.ask_title,
                pad + 16.0,
                title_y,
                w - 2.0 * pad - 16.0,
                big,
                true,
                Ink::Primary,
                m,
            ),
            Item::Text {
                s: body,
                x: pad,
                y: body_y,
                w: w - 2.0 * pad,
                h: th,
                size: big,
                bold: false,
                ink: Ink::Primary,
                wrap: true,
                tabular: false,
            },
        ];
        // Buttons from the end side: Deny last, nearest the hand, outlined.
        let mut x = w - pad;
        for b in self.ask_buttons().iter() {
            let label = match b {
                Btn::Deny => words.deny,
                Btn::Allow => words.allow,
                _ => words.allow_task,
            };
            let bw = m.text(label, big, false, None).0 + 28.0;
            x -= bw;
            items.push(Item::Button {
                btn: *b,
                x,
                y: row_y,
                w: bw,
                h: bh,
                label: label.into(),
                style: if *b == Btn::Deny { Style::Outline } else { Style::Raised },
                focused: self.focus == Some(*b),
            });
            x -= 8.0;
        }
        let left = 1.0 - (now.saturating_sub(a.asked_at) as f32 / a.total_ms as f32);
        items.push(Item::Bar {
            x: 0.0,
            y: h - 2.0,
            w,
            h: 2.0,
            frac: left.clamp(0.0, 1.0),
            ink: Ink::Warning,
        });
        let focus_word = match self.focus {
            Some(Btn::Allow) => words.allow,
            Some(Btn::AllowTask) => words.allow_task,
            _ => words.deny,
        };
        Scene {
            w,
            h,
            r: 22.0,
            alpha: 1.0,
            items,
            click_through: false,
            animated: true,
            hidden: false,
            name: format!("{}: {}. {focus_word}.", words.ask_title, a.text),
        }
    }
}

/// The V3 spring for shape changes: stiffness 380, damping 32, mass 1.
pub const STIFFNESS: f32 = 380.0;
pub const DAMPING: f32 = 32.0;

/// One value on the spring, moved toward `target` over `dt` seconds
/// (small steps, so a late frame does not blow up). Returns (x, v).
pub fn spring(mut x: f32, mut v: f32, target: f32, dt: f32) -> (f32, f32) {
    let mut left = dt.clamp(0.0, 0.1);
    while left > 0.0 {
        let h = left.min(0.002);
        let a = -STIFFNESS * (x - target) - DAMPING * v;
        v += a * h;
        x += v * h;
        left -= h;
    }
    (x, v)
}

/// Close enough to stop animating.
pub fn settled(x: f32, v: f32, target: f32) -> bool {
    (x - target).abs() < 0.3 && v.abs() < 3.0
}

/// The new content's opacity `ms` after it appeared: in over 180 ms after a
/// 40 ms pause; with Windows' animation effects off, 120 ms, no pause.
pub fn content_alpha(ms: u64, reduced: bool) -> f32 {
    let t = if reduced {
        ms as f32 / 120.0
    } else {
        (ms.saturating_sub(40)) as f32 / 180.0
    };
    let t = t.clamp(0.0, 1.0);
    // cubic-bezier(.2, 0, 0, 1), close enough: an ease-out.
    1.0 - (1.0 - t).powi(3)
}

/// Keys the island understands while it has focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Next,
    Prev,
    Choose,
    Cancel,
}

#[allow(clippy::too_many_arguments)]
fn text(s: &str, x: f32, y: f32, w: f32, size: f32, bold: bool, ink: Ink, m: &dyn Measure) -> Item {
    let h = m.text(s, size, bold, None).1.max(size * 1.35);
    Item::Text {
        s: s.to_string(),
        x,
        y,
        w,
        h,
        size,
        bold,
        ink,
        wrap: false,
        tabular: false,
    }
}

/// A one-character label centred on (cx, cy).
fn glyph(g: &str, cx: f32, cy: f32, ink: Ink) -> Item {
    Item::Text {
        s: g.into(),
        x: cx - 8.0,
        y: cy - 8.0,
        w: 16.0,
        h: 16.0,
        size: 11.0,
        bold: true,
        ink,
        wrap: false,
        tabular: false,
    }
}

/// Right to left: every item moves to the mirrored place.
fn mirror(s: &mut Scene) {
    let w = s.w;
    for it in &mut s.items {
        match it {
            Item::Text { x, w: tw, .. } | Item::Button { x, w: tw, .. } | Item::Bar { x, w: tw, .. } => {
                *x = w - *x - *tw;
            }
            Item::Mark { x, size, .. } => *x = w - *x - *size,
            Item::Circle { cx, .. } | Item::Ring { cx, .. } | Item::Stop { cx, .. } => *cx = w - *cx,
        }
    }
}

/// The button (or the mark) under (x, y), in DIP from the top-left.
pub fn hit(s: &Scene, x: f32, y: f32) -> Option<Btn> {
    s.items.iter().find_map(|it| match it {
        Item::Button {
            btn,
            x: bx,
            y: by,
            w,
            h,
            ..
        } => (x >= *bx && x < bx + w && y >= *by && y < by + h).then_some(*btn),
        Item::Stop { cx, cy, r, .. } => ((x - cx).powi(2) + (y - cy).powi(2) <= (r + 4.0).powi(2)).then_some(Btn::Stop),
        Item::Mark { x: mx, y: my, size } => {
            (x >= mx - 6.0 && x < mx + size + 6.0 && y >= my - 6.0 && y < my + size + 6.0).then_some(Btn::Mark)
        }
        _ => None,
    })
}

/// Whether the text reads right to left (its first strong letter).
pub fn rtl(s: &str) -> bool {
    s.chars()
        .find(|c| c.is_alphabetic())
        .is_some_and(|c| ('\u{0590}'..='\u{08ff}').contains(&c))
        || (!s.chars().any(|c| c.is_ascii_alphabetic()) && has_arabic(s))
}

#[cfg(test)]
mod tests {

    #[test]
    fn the_spring_settles_in_about_280_ms_with_little_overshoot() {
        let (mut x, mut v) = (100.0f32, 0.0f32);
        let mut peak = x;
        let mut t = 0.0f32;
        // The last moment it was outside 2% of the move (the spec's settle).
        let mut band = 0.0f32;
        while !settled(x, v, 200.0) && t < 2.0 {
            (x, v) = spring(x, v, 200.0, 1.0 / 60.0);
            peak = peak.max(x);
            t += 1.0 / 60.0;
            if (x - 200.0).abs() > 2.0 {
                band = t;
            }
        }
        assert!((0.2..=0.34).contains(&band), "within 2% after {band} s");
        assert!(t <= 0.5, "the animation stops after {t} s");
        assert!(peak - 200.0 <= 3.0, "overshoot {} of 100", peak - 200.0);
        // A huge late frame stays finite.
        let (x2, v2) = spring(0.0, 0.0, 300.0, 5.0);
        assert!(x2.is_finite() && v2.is_finite());
    }

    #[test]
    fn new_content_fades_in_after_a_pause() {
        assert_eq!(content_alpha(0, false), 0.0);
        assert_eq!(content_alpha(40, false), 0.0);
        assert!(content_alpha(130, false) > 0.5);
        assert_eq!(content_alpha(220, false), 1.0);
        assert_eq!(content_alpha(120, true), 1.0);
    }
    use super::*;
    use crate::timeline::Card;

    /// 7 DIP a character, lines of 1.4 × size, wrapping at max_w.
    struct Fake;
    impl Measure for Fake {
        fn text(&self, s: &str, size: f32, _bold: bool, max_w: Option<f32>) -> (f32, f32) {
            let w = s.chars().count() as f32 * 7.0;
            match max_w {
                Some(mw) if w > mw => (mw, (w / mw).ceil() * size * 1.4),
                _ => (w, size * 1.4),
            }
        }
    }

    fn ask(id: u64, task: bool) -> ToUi {
        ToUi::Ask {
            id,
            kind: "confirm".into(),
            text: "press return (sends the message)".into(),
            seconds: 60,
            task,
        }
    }

    #[test]
    fn live_shows_its_state_heard_words_mute_and_stop_then_why_it_ended() {
        let mut m = Model::new(false, IdleMode::Always);
        m.hover = true;
        let b: Vec<Btn> = buttons(&m.scene(0, 0.0, &Fake)).into_iter().map(|(b, _)| b).collect();
        assert!(b.contains(&Btn::Live), "the hover pill offers Live");
        m.hover = false;
        let live = |state: &str, muted| ToUi::Live {
            state: state.into(),
            muted,
            notice: None,
        };
        m.on(&live("listening", false), 1000);
        m.on(
            &ToUi::LiveHeard {
                user: true,
                text: "افتح كروم".into(),
                is_final: false,
            },
            1100,
        );
        let s = m.scene(1200, 0.0, &Fake);
        assert!(s.name.contains("Listening"), "{}", s.name);
        let b: Vec<Btn> = buttons(&s).into_iter().map(|(b, _)| b).collect();
        assert!(b.contains(&Btn::LiveMute) && b.contains(&Btn::LiveStop));
        assert_eq!(m.live_mute_pressed(), Some(true));
        m.on(&ToUi::LiveMuted { muted: true }, 1300);
        assert_eq!(m.live_mute_pressed(), Some(false));
        m.on(&live("acting", true), 1400);
        assert!(m.scene(1500, 0.0, &Fake).name.contains("Acting"));
        m.on(&live("waiting", true), 1600);
        assert!(m.scene(1700, 0.0, &Fake).name.contains("Waiting for you"));
        m.on(
            &ToUi::Live {
                state: "off".into(),
                muted: false,
                notice: Some("Today's budget is used up, so Live has stopped.".into()),
            },
            2000,
        );
        assert_eq!(m.live_mute_pressed(), None);
        assert!(
            m.scene(2100, 0.0, &Fake).name.contains("budget"),
            "why Live ended is shown"
        );
    }

    #[test]
    fn the_waiting_card_counts_up_offers_keep_twice_then_only_cancel() {
        let mut m = Model::new(false, IdleMode::Always);
        let wait = |keeps_left, active| ToUi::Waiting {
            app: "Gemini".into(),
            max_wait_s: 90.0,
            keeps_left,
            active,
        };
        m.on(&wait(2, true), 1000);
        let s = m.scene(43_000, 0.0, &Fake);
        assert!(
            s.name.contains("Waiting for") && s.name.contains("Gemini") && s.name.ends_with("0:42"),
            "{}",
            s.name
        );
        let b: Vec<Btn> = buttons(&s).into_iter().map(|(b, _)| b).collect();
        assert!(b.contains(&Btn::KeepWaiting) && b.contains(&Btn::CancelWait));
        assert_eq!(m.wait_pressed(Btn::KeepWaiting), Some(true));
        m.on(&wait(0, true), 91_000);
        let b: Vec<Btn> = buttons(&m.scene(91_000, 0.0, &Fake))
            .into_iter()
            .map(|(b, _)| b)
            .collect();
        assert_eq!(b, [Btn::CancelWait], "no keeps left: only Cancel");
        assert_eq!(m.wait_pressed(Btn::KeepWaiting), None);
        assert_eq!(m.wait_pressed(Btn::CancelWait), Some(false));
        m.on(&wait(0, false), 92_000);
        assert_eq!(m.wait_pressed(Btn::CancelWait), None, "the wait is over");
    }

    fn buttons(s: &Scene) -> Vec<(Btn, f32)> {
        s.items
            .iter()
            .filter_map(|i| match i {
                Item::Button { btn, x, .. } => Some((*btn, *x)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn idle_is_the_spec_pill_click_through_except_the_mark() {
        let mut m = Model::new(false, IdleMode::Always);
        let s = m.scene(0, 0.0, &Fake);
        assert_eq!((s.w, s.h, s.r, s.alpha), (108.0, 24.0, 12.0, 0.85));
        assert!(s.click_through && !s.hidden);
        assert_eq!(hit(&s, 12.0, 12.0), Some(Btn::Mark));
        m.hover = true;
        let s = m.scene(0, 0.0, &Fake);
        assert!(!s.click_through && s.w >= 232.0 && s.h == 32.0);
        m.hover = false;
        m.idle = IdleMode::Hover;
        let s = m.scene(0, 0.0, &Fake);
        assert_eq!((s.w, s.h), (44.0, 5.0));
        m.idle = IdleMode::Hidden;
        assert!(m.scene(0, 0.0, &Fake).hidden);
    }

    #[test]
    fn work_shows_the_step_with_names_isolated_and_a_stop_button() {
        let mut m = Model::new(false, IdleMode::Always);
        m.on(
            &ToUi::Busy {
                busy: true,
                drive: true,
            },
            0,
        );
        let s = m.scene(0, 0.0, &Fake);
        assert!(s.animated, "no step count yet: the ring turns");
        assert_eq!(s.name, "Thinking");
        m.on(&ToUi::Progress { step: 2, max: 24 }, 0);
        let card = Card {
            verb: "click",
            name: Some("Send".into()),
            ..Card::default()
        };
        m.on(&ToUi::Step { card }, 0);
        let s = m.scene(0, 0.0, &Fake);
        assert_eq!((s.w, s.h, s.r), (340.0, 44.0, 22.0));
        assert_eq!(s.name, "Clicking “\u{2068}Send\u{2069}”");
        assert!(!s.animated, "a step count: the ring shows progress");
        assert_eq!(hit(&s, 340.0 - 24.0, 22.0), Some(Btn::Stop));
        m.on(
            &ToUi::Done {
                ok: true,
                result: None,
                error: None,
                code: None,
                arg: None,
            },
            1000,
        );
        assert_eq!(m.scene(1000, 0.0, &Fake).w, 200.0);
        assert_eq!(m.scene(3600, 0.0, &Fake).w, 108.0, "done for 2.5 s, then idle");
    }

    #[test]
    fn a_question_wins_and_answers_deny_by_default() {
        let mut m = Model::new(false, IdleMode::Always);
        m.on(
            &ToUi::Busy {
                busy: true,
                drive: true,
            },
            0,
        );
        m.on(&ToUi::Listening { on: true }, 0);
        m.on(&ask(7, true), 0);
        let s = m.scene(30_000, 0.0, &Fake);
        assert_eq!(s.w, 420.0);
        let b = buttons(&s);
        assert_eq!(
            b.iter().map(|x| x.0).collect::<Vec<_>>(),
            [Btn::Deny, Btn::Allow, Btn::AllowTask]
        );
        assert!(
            b[0].1 > b[1].1 && b[1].1 > b[2].1,
            "Deny sits at the end, nearest the hand"
        );
        let bar = s.items.iter().find_map(|i| match i {
            Item::Bar { frac, .. } => Some(*frac),
            _ => None,
        });
        assert!((bar.unwrap() - 0.5).abs() < 0.01, "half the time left");
        // Keyboard path: Deny first; Esc is always No.
        assert!(m.focus_ask());
        assert_eq!(m.focused(), Some(Btn::Deny));
        assert!(m.scene(0, 0.0, &Fake).name.ends_with("Deny."));
        assert_eq!(m.key(Key::Next), None);
        assert_eq!(m.focused(), Some(Btn::Allow));
        assert_eq!(m.key(Key::Cancel), Some((7, "n")));
        assert_eq!(m.asking(), None);
        // A click on Allow for this task, on another question.
        m.on(&ask(8, true), 0);
        let s = m.scene(0, 0.0, &Fake);
        let (_, x) = buttons(&s).into_iter().find(|b| b.0 == Btn::AllowTask).unwrap();
        let btn = hit(&s, x + 2.0, s.h - 30.0).unwrap();
        assert_eq!(m.answer(btn), Some((8, "task")));
        // No task-wide allow unless offered.
        m.on(&ask(9, false), 0);
        assert_eq!(m.answer(Btn::AllowTask), None);
        m.on(&ToUi::AskClosed { id: 9 }, 0);
        assert_eq!(m.asking(), None);
        // A consent question stays in the chat window.
        m.on(
            &ToUi::Ask {
                id: 10,
                kind: "consent".into(),
                text: "x".into(),
                seconds: 60,
                task: false,
            },
            0,
        );
        assert_eq!(m.asking(), None);
    }

    #[test]
    fn arabic_mirrors_and_keeps_names_isolated() {
        let mut m = Model::new(true, IdleMode::Always);
        let s = m.scene(0, 0.0, &Fake);
        assert_eq!(
            hit(&s, 108.0 - 12.0, 12.0),
            Some(Btn::Mark),
            "the mark moves to the right"
        );
        m.on(&ask(1, false), 0);
        let s = m.scene(0, 0.0, &Fake);
        let b = buttons(&s);
        let deny = b.iter().find(|x| x.0 == Btn::Deny).unwrap().1;
        let allow = b.iter().find(|x| x.0 == Btn::Allow).unwrap().1;
        assert!(deny < allow, "Deny at the end side, which is the left in Arabic");
        m.on(&ToUi::AskClosed { id: 1 }, 0);
        m.on(
            &ToUi::Busy {
                busy: true,
                drive: false,
            },
            0,
        );
        let card = Card {
            verb: "click",
            name: Some("إرسال".into()),
            ..Card::default()
        };
        m.on(&ToUi::Step { card }, 0);
        assert_eq!(m.scene(0, 0.0, &Fake).name, "ينقر «\u{2068}إرسال\u{2069}»");
        assert!(rtl("ينقر «Send»") && !rtl("Qudra · Ctrl+Alt+Space"));
    }

    #[test]
    fn an_engine_refusal_shows_as_an_error_until_it_expires() {
        let mut m = Model::new(false, IdleMode::Always);
        m.on(
            &ToUi::Engine {
                ok: false,
                text: "Freefall's engine is older than this app.".into(),
            },
            0,
        );
        let s = m.scene(1000, 0.0, &Fake);
        assert_eq!(s.w, 380.0);
        assert!(s.name.contains("older than this app"));
        assert!(m.active(1000));
        assert_eq!(m.scene(13_000, 0.0, &Fake).w, 108.0);
        assert!(!m.active(13_000));
    }
}
