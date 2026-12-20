//! "Show me": the brain's draw lines (box, circle, arrow, label, card, ...)
//! as marks on the screen, in global coordinates, for the app's overlay.
//!
//! The overlay only draws: it never posts input, never takes the pointer,
//! and is left out of screen captures, so the model never reads its own
//! drawings. Each mark can be dismissed (its ×), and `clear` removes all.
//! The canonical line format is the brain's `draw.format_line`.

use crate::plan::Mapping;

/// Verbs this client draws (everything the brain may send it).
pub const VERBS: [&str; 17] = [
    "box",
    "highlight",
    "circle",
    "ellipse",
    "line",
    "arrow",
    "stroke",
    "step",
    "label",
    "card",
    "text",
    "pen",
    "marker",
    "erase",
    "answer",
    "clear",
    "point",
];
/// Marks on screen at once: the oldest goes first past this.
pub const MAX_MARKS: usize = 24;
/// A mark without `keep` fades after this long.
pub const FADE_MS: u64 = 20_000;
pub const MAX_TEXT: usize = 600;

/// A shape in global screen coordinates.
#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    /// Guide's `point X Y "label"`: where to look or click (a dot and a ring).
    Point {
        x: f64,
        y: f64,
    },
    Box {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    },
    Ellipse {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
    },
    Circle {
        x: f64,
        y: f64,
        r: f64,
    },
    Arrow {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        head: bool,
    },
    Poly {
        pts: Vec<(f64, f64)>,
        wide: bool,
    },
    Step {
        n: u32,
        x: f64,
        y: f64,
    },
    /// A floating note (label, card, text, answer) whose top-left is here;
    /// None: the overlay places it (an answer card without a place).
    Note {
        at: Option<(f64, f64)>,
        card: bool,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Mark {
    pub id: Option<String>,
    pub shape: Shape,
    pub text: Option<String>,
    /// 0xRRGGBBAA; None: the accent.
    pub color: Option<u32>,
    pub keep: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DrawCmd {
    Show(Mark),
    /// Remove the mark with this id, or the marks inside this rectangle.
    Erase {
        id: Option<String>,
        rect: Option<[f64; 4]>,
    },
    Clear,
}

/// Where the app's overlay draws. Called on the session's thread: post to
/// the UI thread.
pub type DrawSink = Box<dyn FnMut(DrawCmd) + Send>;

pub fn is_draw_line(line: &str) -> bool {
    let mut words = line.split_whitespace();
    let verb = words.next().unwrap_or_default();
    if verb == "point" {
        // `point X Y` or `point #N` is drawn; `point "Click Apply"` is the
        // brain's pointer lane and never reaches here as a drawing.
        return words
            .next()
            .is_some_and(|w| w.starts_with('#') || w.parse::<f64>().is_ok());
    }
    VERBS.contains(&verb)
}

/// A note's text as it reads on screen: markdown marks become plain
/// typography (`## Title` -> `Title`, `- item` -> `• item`, `**b**` -> `b`).
pub fn plain_text(text: &str) -> String {
    text.lines()
        .map(|line| {
            let t = line.trim_start();
            let t = t.trim_start_matches('#').trim_start();
            let t = if let Some(rest) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
                format!("• {rest}")
            } else {
                t.to_string()
            };
            t.replace("**", "").replace('`', "").replace("__", "")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn tokens(rest: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' {
            let mut s = String::from('"');
            let mut closed = false;
            while let Some(d) = chars.next() {
                s.push(d);
                if d == '\\' {
                    if let Some(e) = chars.next() {
                        s.push(e);
                    }
                } else if d == '"' {
                    closed = true;
                    break;
                }
            }
            if !closed {
                return Err("unterminated string".into());
            }
            out.push(s);
        } else if c.is_whitespace() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    Ok(out)
}

fn unquote(s: &str) -> String {
    let inner = &s[1..s.len() - 1];
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push(' '),
            Some(c) => out.push(c),
            None => {}
        }
    }
    out.chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .take(MAX_TEXT)
        .collect()
}

const COLORS: [(&str, u32); 9] = [
    ("red", 0xFF4D4FFF),
    ("orange", 0xFF9F0AFF),
    ("yellow", 0xFFD60AFF),
    ("green", 0x30D158FF),
    ("blue", 0x4F8CFFFF),
    ("purple", 0xBF5AF2FF),
    ("pink", 0xFF375FFF),
    ("white", 0xFFFFFFFF),
    ("black", 0x1C1C1EFF),
];

fn color(v: &str) -> Option<u32> {
    if let Some(hex) = v.strip_prefix('#') {
        let n = u32::from_str_radix(hex, 16).ok()?;
        return match hex.len() {
            6 => Some((n << 8) | 0xFF),
            8 => Some(n),
            _ => None,
        };
    }
    COLORS.iter().find(|(name, _)| *name == v).map(|(_, c)| *c)
}

/// A parsed line in frame pixels, before mapping to the screen.
struct Parsed {
    verb: String,
    nums: Vec<f64>,
    element: bool,
    text: Option<String>,
    id: Option<String>,
    color: Option<u32>,
    keep: bool,
}

fn parse_raw(line: &str) -> Result<Parsed, String> {
    let line = line.trim();
    let (verb, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    if !VERBS.contains(&verb) {
        return Err(format!("not a draw line: {verb}"));
    }
    let mut p = Parsed {
        verb: if verb == "highlight" { "box".into() } else { verb.into() },
        nums: Vec::new(),
        element: false,
        text: None,
        id: None,
        color: None,
        keep: false,
    };
    for t in tokens(rest)? {
        if t.starts_with('"') {
            p.text = Some(unquote(&t));
        } else if let Some(n) = t.strip_prefix('#').filter(|n| n.parse::<u32>().is_ok()) {
            let _ = n;
            p.element = true;
        } else if let Some(id) = t.strip_prefix('@').or_else(|| t.strip_prefix("id=")) {
            if id.is_empty() || id.len() > 24 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                return Err("bad drawing id".into());
            }
            p.id = Some(id.into());
        } else if let Some(c) = t.strip_prefix("color=") {
            p.color = color(c);
        } else if t == "keep" {
            p.keep = true;
        } else if t.contains('=') || t == "straight" {
            // width=, speed=, icon=, straight: how the Mac draws; not needed here.
        } else if let Ok(n) = t.parse::<f64>() {
            if !n.is_finite() {
                return Err("bad number".into());
            }
            p.nums.push(n);
        } else if let Some(c) = color(&t) {
            p.color = Some(c);
        } else {
            return Err(format!("unknown draw word {t:?}"));
        }
    }
    Ok(p)
}

/// The draw command for `line`, mapped to the screen with `m`; `element`:
/// the element's frame in global coordinates when the line names one (#N).
pub fn parse(line: &str, m: &Mapping, element: Option<[f64; 4]>) -> Result<DrawCmd, String> {
    let p = parse_raw(line)?;
    if p.verb == "clear" {
        return Ok(DrawCmd::Clear);
    }
    let (sx, sy) = (
        m.region[2] / f64::from(m.frame[0].max(1)),
        m.region[3] / f64::from(m.frame[1].max(1)),
    );
    let pt = |x: f64, y: f64| (m.region[0] + x * sx, m.region[1] + y * sy);
    let n = &p.nums;
    let need = |k: usize| -> Result<(), String> {
        if n.len() < k {
            Err(format!("{} needs {k} numbers", p.verb))
        } else {
            Ok(())
        }
    };
    if p.verb == "erase" {
        if let Some(id) = p.id {
            return Ok(DrawCmd::Erase {
                id: Some(id),
                rect: None,
            });
        }
        need(4)?;
        let (x, y) = pt(n[0], n[1]);
        return Ok(DrawCmd::Erase {
            id: None,
            rect: Some([x, y, n[2] * sx, n[3] * sy]),
        });
    }
    let el = if p.element {
        Some(element.ok_or("no_element: the element is gone; look again and draw by coordinates")?)
    } else {
        None
    };
    let shape = match (p.verb.as_str(), el) {
        ("point", Some(e)) => Shape::Point {
            x: e[0] + e[2] / 2.0,
            y: e[1] + e[3] / 2.0,
        },
        ("point", None) => {
            need(2)?;
            let (x, y) = pt(n[0], n[1]);
            Shape::Point { x, y }
        }
        ("box", Some(e)) => Shape::Box {
            x: e[0],
            y: e[1],
            w: e[2],
            h: e[3],
        },
        ("ellipse", Some(e)) => Shape::Ellipse {
            x: e[0],
            y: e[1],
            w: e[2],
            h: e[3],
        },
        ("circle", Some(e)) => Shape::Circle {
            x: e[0] + e[2] / 2.0,
            y: e[1] + e[3] / 2.0,
            r: (e[2].max(e[3]) / 2.0 + 6.0).max(14.0),
        },
        ("arrow", Some(e)) => {
            // Point at the element from its upper left.
            let (tx, ty) = (e[0] + e[2] / 2.0, e[1]);
            Shape::Arrow {
                x1: tx - 90.0,
                y1: ty - 70.0,
                x2: tx,
                y2: ty - 2.0,
                head: true,
            }
        }
        ("step", Some(e)) => Shape::Step {
            n: n.first().copied().unwrap_or(1.0).clamp(1.0, 99.0) as u32,
            x: e[0],
            y: e[1],
        },
        ("label" | "card" | "text" | "answer", Some(e)) => Shape::Note {
            at: Some((e[0], e[1] + e[3] + 6.0)),
            card: p.verb != "label" && p.verb != "text",
        },
        ("box", None) => {
            need(4)?;
            let (x, y) = pt(n[0], n[1]);
            Shape::Box {
                x,
                y,
                w: n[2] * sx,
                h: n[3] * sy,
            }
        }
        ("ellipse", None) => {
            need(4)?;
            let (x, y) = pt(n[0], n[1]);
            Shape::Ellipse {
                x,
                y,
                w: n[2] * sx,
                h: n[3] * sy,
            }
        }
        ("circle", None) => {
            need(3)?;
            let (x, y) = pt(n[0], n[1]);
            Shape::Circle {
                x,
                y,
                r: n[2] * (sx + sy) / 2.0,
            }
        }
        ("line" | "arrow", None) => {
            need(4)?;
            let (x1, y1) = pt(n[0], n[1]);
            let (x2, y2) = pt(n[2], n[3]);
            Shape::Arrow {
                x1,
                y1,
                x2,
                y2,
                head: p.verb == "arrow",
            }
        }
        ("stroke", None) => {
            need(4)?;
            Shape::Poly {
                pts: n.chunks_exact(2).map(|c| pt(c[0], c[1])).collect(),
                wide: false,
            }
        }
        ("pen" | "marker", None) => {
            need(4)?;
            let (mut x, mut y) = (n[0], n[1]);
            let mut pts = vec![pt(x, y)];
            for c in n[2..].chunks_exact(2) {
                x += c[0];
                y += c[1];
                pts.push(pt(x, y));
            }
            Shape::Poly {
                pts,
                wide: p.verb == "marker",
            }
        }
        ("step", None) => {
            need(3)?;
            let (x, y) = pt(n[1], n[2]);
            Shape::Step {
                n: n[0].clamp(1.0, 99.0) as u32,
                x,
                y,
            }
        }
        ("label" | "card" | "text", None) => {
            need(2)?;
            Shape::Note {
                at: Some(pt(n[0], n[1])),
                card: p.verb == "card",
            }
        }
        ("answer", None) => Shape::Note {
            at: (n.len() >= 2).then(|| pt(n[0], n[1])),
            card: true,
        },
        (v, _) => return Err(format!("{v} cannot be drawn")),
    };
    if matches!(shape, Shape::Note { .. }) && p.text.as_deref().is_none_or(|t| t.trim().is_empty()) {
        return Err(format!("{} needs its text", p.verb));
    }
    let card = matches!(p.verb.as_str(), "card" | "answer");
    Ok(DrawCmd::Show(Mark {
        id: p.id,
        shape,
        text: p
            .text
            .filter(|t| !t.trim().is_empty())
            .map(|t| if card { plain_text(&t) } else { t }),
        color: p.color,
        // A note the user reads stays until dismissed; shapes fade unless kept.
        keep: p.keep || p.verb == "answer" || p.verb == "card",
    }))
}

/// The marks on screen, oldest first, with when each fades (ms since the
/// overlay started; None: kept until dismissed).
#[derive(Debug, Default)]
pub struct Board {
    pub marks: Vec<(u64, Mark, Option<u64>)>,
    next: u64,
}

impl Board {
    /// Apply `cmd` at `now_ms`. Returns the ids of marks the command removed
    /// (for nothing: the board changed anyway).
    pub fn apply(&mut self, cmd: DrawCmd, now_ms: u64) {
        match cmd {
            DrawCmd::Clear => self.marks.clear(),
            DrawCmd::Erase { id: Some(id), .. } => self.marks.retain(|(_, m, _)| m.id.as_deref() != Some(&id)),
            DrawCmd::Erase { rect: Some(r), .. } => self.marks.retain(|(_, m, _)| {
                let (x, y) = anchor(&m.shape);
                !(x >= r[0] && x <= r[0] + r[2] && y >= r[1] && y <= r[1] + r[3])
            }),
            DrawCmd::Erase { .. } => {}
            DrawCmd::Show(m) => {
                if let Some(id) = m.id.as_deref() {
                    self.marks.retain(|(_, o, _)| o.id.as_deref() != Some(id)); // same id: replaced
                }
                let fade = (!m.keep).then_some(now_ms + FADE_MS);
                self.next += 1;
                self.marks.push((self.next, m, fade));
                while self.marks.len() > MAX_MARKS {
                    self.marks.remove(0);
                }
            }
        }
    }

    /// Remove the mark the user dismissed (its ×). Its id, if it had one.
    pub fn dismiss(&mut self, key: u64) -> Option<Option<String>> {
        let i = self.marks.iter().position(|(k, _, _)| *k == key)?;
        Some(self.marks.remove(i).1.id)
    }

    /// Drop faded marks; true when any went.
    pub fn tick(&mut self, now_ms: u64) -> bool {
        let before = self.marks.len();
        self.marks.retain(|(_, _, fade)| fade.is_none_or(|f| now_ms < f));
        self.marks.len() != before
    }
}

/// Where a mark's × goes: its top-right corner (global coordinates).
pub fn close_spot(s: &Shape) -> (f64, f64) {
    match s {
        Shape::Box { x, y, w, .. } | Shape::Ellipse { x, y, w, .. } => (x + w, *y),
        Shape::Circle { x, y, r } => (x + r * 0.71, y - r * 0.71),
        Shape::Arrow { x1, y1, x2, y2, .. } => (x1.max(*x2), y1.min(*y2)),
        Shape::Poly { pts, .. } => (
            pts.iter().map(|p| p.0).fold(f64::MIN, f64::max),
            pts.iter().map(|p| p.1).fold(f64::MAX, f64::min),
        ),
        Shape::Step { x, y, .. } => (x + 14.0, y - 14.0),
        Shape::Point { x, y } => (x + 16.0, y - 16.0),
        Shape::Note { at, .. } => at.unwrap_or((0.0, 0.0)),
    }
}

fn anchor(s: &Shape) -> (f64, f64) {
    match s {
        Shape::Box { x, y, w, h } | Shape::Ellipse { x, y, w, h } => (x + w / 2.0, y + h / 2.0),
        Shape::Circle { x, y, .. } | Shape::Step { x, y, .. } | Shape::Point { x, y } => (*x, *y),
        Shape::Arrow { x2, y2, .. } => (*x2, *y2),
        Shape::Poly { pts, .. } => pts.first().copied().unwrap_or_default(),
        Shape::Note { at, .. } => at.unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m() -> Mapping {
        // A 1000x500 frame of a 2000x1000 screen region at (100, 50).
        Mapping {
            region: [100.0, 50.0, 2000.0, 1000.0],
            frame: [1000, 500],
        }
    }

    fn show(line: &str) -> Mark {
        match parse(line, &m(), None).unwrap() {
            DrawCmd::Show(mark) => mark,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn shapes_land_where_the_model_pointed_on_screen() {
        assert_eq!(
            show("circle 400 200 30 \"Send\" @send").shape,
            Shape::Circle {
                x: 900.0,
                y: 450.0,
                r: 60.0
            }
        );
        let a = show("arrow 10 10 400 200 \"here\" color=red");
        assert_eq!(
            a.shape,
            Shape::Arrow {
                x1: 120.0,
                y1: 70.0,
                x2: 900.0,
                y2: 450.0,
                head: true
            }
        );
        assert_eq!(a.color, Some(0xFF4D4FFF));
        assert_eq!(a.text.as_deref(), Some("here"));
        assert_eq!(
            show("highlight 0 0 50 25 keep").shape,
            Shape::Box {
                x: 100.0,
                y: 50.0,
                w: 100.0,
                h: 50.0
            }
        );
        assert!(show("highlight 0 0 50 25 keep").keep);
        assert_eq!(
            show("pen 10 10 5 0 0 5").shape,
            Shape::Poly {
                pts: vec![(120.0, 70.0), (130.0, 70.0), (130.0, 80.0)],
                wide: false
            }
        );
    }

    #[test]
    fn notes_carry_their_text_and_stay_until_dismissed() {
        let c = show("card 100 100 \"Click \\\"Export\\\"\\nthen PNG\"");
        assert_eq!(c.text.as_deref(), Some("Click \"Export\"\nthen PNG"));
        assert!(c.keep, "a card stays until its × or clear");
        assert!(matches!(
            show("answer \"## Done\"").shape,
            Shape::Note { at: None, card: true }
        ));
        assert!(parse("label 10 10", &m(), None).is_err(), "a note needs its text");
    }

    #[test]
    fn element_marks_use_the_elements_frame() {
        let el = Some([300.0, 200.0, 80.0, 30.0]);
        match parse("box #4 \"Save\"", &m(), el).unwrap() {
            DrawCmd::Show(mark) => assert_eq!(
                mark.shape,
                Shape::Box {
                    x: 300.0,
                    y: 200.0,
                    w: 80.0,
                    h: 30.0
                }
            ),
            other => panic!("{other:?}"),
        }
        assert!(parse("box #4", &m(), None).unwrap_err().starts_with("no_element"));
    }

    #[test]
    fn guide_points_are_drawn_and_answer_cards_read_as_text() {
        assert!(is_draw_line("point 100 50 \"Export\""));
        assert!(is_draw_line("point #3 \"Save\""));
        assert!(!is_draw_line("point \"Click the Apply button\""), "the pointer lane");
        assert_eq!(
            show("point 100 50 \"Export\"").shape,
            Shape::Point { x: 300.0, y: 150.0 }
        );
        let a = show("answer \"## Export a PNG\\n1. Open **File**\\n- Pick `PNG`\"");
        assert_eq!(a.text.as_deref(), Some("Export a PNG\n1. Open File\n• Pick PNG"));
        assert_eq!(
            show("label 1 1 \"**keep**\"").text.as_deref(),
            Some("**keep**"),
            "labels as written"
        );
    }

    #[test]
    fn clear_erase_and_bad_lines() {
        assert_eq!(parse("clear", &m(), None).unwrap(), DrawCmd::Clear);
        assert_eq!(
            parse("erase @send", &m(), None).unwrap(),
            DrawCmd::Erase {
                id: Some("send".into()),
                rect: None
            }
        );
        assert!(parse("circle 1 2", &m(), None).is_err());
        assert!(parse("circle 1 2 3 @bad!id", &m(), None).is_err());
        assert!(parse("click 1 2", &m(), None).is_err());
        assert!(is_draw_line("box 1 2 3 4") && is_draw_line("point 1 2") && !is_draw_line("click 1 2"));
    }

    #[test]
    fn the_board_replaces_fades_dismisses_and_clears() {
        let mut b = Board::default();
        b.apply(parse("circle 1 1 5 @a", &m(), None).unwrap(), 0);
        b.apply(parse("circle 9 9 5 @a", &m(), None).unwrap(), 0);
        assert_eq!(b.marks.len(), 1, "the same id replaces");
        b.apply(parse("card 1 1 \"note\"", &m(), None).unwrap(), 0);
        assert!(!b.tick(FADE_MS - 1));
        assert!(b.tick(FADE_MS), "the circle faded");
        assert_eq!(b.marks.len(), 1, "the card stays");
        let key = b.marks[0].0;
        assert_eq!(b.dismiss(key), Some(None));
        for i in 0..(MAX_MARKS + 5) {
            b.apply(parse(&format!("box {i} 1 2 2 keep"), &m(), None).unwrap(), 0);
        }
        assert_eq!(b.marks.len(), MAX_MARKS);
        b.apply(DrawCmd::Clear, 0);
        assert!(b.marks.is_empty());
    }
}
