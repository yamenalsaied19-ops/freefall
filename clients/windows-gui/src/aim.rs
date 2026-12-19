//! The aim ring: a glowing ring where Drive is about to click, or an outline
//! around the element "In one app" is about to act on, with a small label
//! (`Clicking "Send"`, `ينقر على «إرسال»`), shown `AIM_LEAD` before the step
//! runs. It springs in, holds, and fades out.
//!
//! OS-neutral: geometry, timing and words, all tested here. `ring.rs` draws
//! them on Windows with Direct2D and DirectWrite (which shapes Arabic and
//! lays it out right to left) in a click-through window left out of screen
//! captures.

use freefall_client_core::activity::{Aim, Aiming};

/// The ring's diameter around a point at 100% scale.
pub const RING: f64 = 46.0;
/// Space between an element's edge and its outline.
pub const PAD: f64 = 4.0;
/// The glow beyond the line, each side.
pub const GLOW: f64 = 6.0;
/// The line's width.
pub const LINE: f64 = 2.5;
/// The spring starts this much larger; the window leaves room for it.
pub const SPRING_FROM: f64 = 1.55;
/// Gap between the ring and its label.
pub const LABEL_GAP: f64 = 10.0;
/// The widest label before its words are cut.
pub const LABEL_MAX_W: f64 = 360.0;
/// Largest window drawn (an element as big as a 4K screen, with margin).
const MAX_SIDE: f64 = 4400.0;

/// Timing, in ms after the ring appears.
pub const IN_MS: u32 = 300;
pub const HOLD_MS: u32 = 750;
pub const OUT_MS: u32 = 160;
/// One frame.
pub const FRAME_MS: u32 = 16;

/// What the ring draws around.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shape {
    /// A ring of radius `r` around (cx, cy).
    Ring { cx: f64, cy: f64, r: f64 },
    /// A rounded outline around the rectangle (x, y, w, h).
    Outline {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        radius: f64,
    },
}

/// One ring and its label, in the window's own pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Scene {
    /// The window's top-left on screen, and its size.
    pub origin: (i32, i32),
    pub size: (i32, i32),
    pub shape: Shape,
    /// The label's box (x, y, w, h), when there are words.
    pub label: Option<(f64, f64, f64, f64)>,
    pub scale: f64,
}

/// Lay out `aim` at `scale` (monitor DPI / 96) with a label of
/// `label_size` (already measured, in pixels), on a monitor whose work area
/// is `screen` (left, top, right, bottom). The window has room for the
/// spring and the glow. None when there is nothing sensible to draw.
pub fn scene(aim: &Aim, scale: f64, label_size: Option<(f64, f64)>, screen: [f64; 4]) -> Option<Scene> {
    let k = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    // The ring's own box in screen pixels, before the spring.
    let (bx, by, bw, bh, outline) = match *aim {
        Aim::Point { x, y } if x.is_finite() && y.is_finite() => {
            let r = RING / 2.0 * k;
            (x - r, y - r, 2.0 * r, 2.0 * r, false)
        }
        Aim::Rect { x, y, w, h } if [x, y, w, h].iter().all(|v| v.is_finite()) && w >= 1.0 && h >= 1.0 => {
            let p = PAD * k;
            (
                x - p,
                y - p,
                (w + 2.0 * p).min(MAX_SIDE),
                (h + 2.0 * p).min(MAX_SIDE),
                true,
            )
        }
        _ => return None,
    };
    // Room around it for the spring's overshoot and the glow.
    let grow = |v: f64| if outline { 0.0 } else { v * (SPRING_FROM - 1.0) / 2.0 };
    let m = GLOW * k + 2.0;
    let (rx0, ry0) = (bx - grow(bw) - m, by - grow(bh) - m);
    let (rx1, ry1) = (bx + bw + grow(bw) + m, by + bh + grow(bh) + m);
    // The label: right of the ring, centred on it; left when it would leave the screen.
    let label = label_size.filter(|(w, h)| *w > 0.0 && *h > 0.0).map(|(w, h)| {
        let gap = LABEL_GAP * k;
        let mut lx = bx + bw + gap;
        if lx + w > screen[2] && bx - gap - w >= screen[0] {
            lx = bx - gap - w;
        }
        let ly = (by + bh / 2.0 - h / 2.0).clamp(screen[1], (screen[3] - h).max(screen[1]));
        (lx, ly, w, h)
    });
    let (mut x0, mut y0, mut x1, mut y1) = (rx0, ry0, rx1, ry1);
    if let Some((lx, ly, lw, lh)) = label {
        x0 = x0.min(lx - 2.0);
        y0 = y0.min(ly - 2.0);
        x1 = x1.max(lx + lw + 2.0);
        y1 = y1.max(ly + lh + 2.0);
    }
    let (ox, oy) = (x0.floor(), y0.floor());
    let size = (
        (x1 - ox).ceil().min(MAX_SIDE + 800.0) as i32,
        (y1 - oy).ceil().min(MAX_SIDE + 200.0) as i32,
    );
    let shape = if outline {
        Shape::Outline {
            x: bx - ox,
            y: by - oy,
            w: bw,
            h: bh,
            radius: (6.0 * k).min(bw.min(bh) / 4.0),
        }
    } else {
        Shape::Ring {
            cx: bx + bw / 2.0 - ox,
            cy: by + bh / 2.0 - oy,
            r: bw / 2.0 - LINE * k,
        }
    };
    Some(Scene {
        origin: (ox as i32, oy as i32),
        size,
        shape,
        label: label.map(|(lx, ly, lw, lh)| (lx - ox, ly - oy, lw, lh)),
        scale: k,
    })
}

/// The ring's size (as a multiple) and opacity `t` ms after it appeared;
/// None once it has faded out. With `reduced_motion` (Windows' animation
/// effects off) it fades in and out without the spring.
pub fn frame(t: u32, reduced_motion: bool) -> Option<(f64, f64)> {
    let x = f64::from(t);
    if t < IN_MS {
        let alpha = (x / 80.0).min(1.0);
        if reduced_motion {
            return Some((1.0, alpha));
        }
        // A damped spring from SPRING_FROM to 1, one soft overshoot.
        let s = 1.0 + (SPRING_FROM - 1.0) * (-x / 70.0).exp() * (x / 45.0).cos();
        return Some((s, alpha));
    }
    if t < HOLD_MS {
        return Some((1.0, 1.0));
    }
    if t < HOLD_MS + OUT_MS {
        return Some((1.0, 1.0 - f64::from(t - HOLD_MS) / f64::from(OUT_MS)));
    }
    None
}

fn has_arabic(s: &str) -> bool {
    s.chars().any(|c| ('\u{0600}'..='\u{06ff}').contains(&c))
}

/// The label's words: what the step does, and the element's name when known.
/// Arabic when the name is Arabic or the user's Windows is Arabic.
pub fn label(a: &Aiming, arabic_ui: bool) -> String {
    let name = a.name.as_deref().map(str::trim).filter(|n| !n.is_empty());
    let arabic = arabic_ui || name.is_some_and(has_arabic);
    let (verb, on) = if arabic {
        match a.verb {
            "click" => ("ينقر", " على"),
            "double" => ("نقرتان", " على"),
            "right" => ("نقرة يمين", " على"),
            "type" => ("يكتب", " في"),
            "drag" => ("يسحب", ""),
            "scroll" => ("يمرّر", " في"),
            "focus" => ("يحدد", ""),
            _ => ("يشير", " إلى"),
        }
    } else {
        match a.verb {
            "click" => ("Clicking", ""),
            "double" => ("Double-clicking", ""),
            "right" => ("Right-clicking", ""),
            "type" => ("Typing in", ""),
            "drag" => ("Dragging", ""),
            "scroll" => ("Scrolling", ""),
            "focus" => ("Selecting", ""),
            _ => ("Pointing at", ""),
        }
    };
    match name {
        Some(n) => {
            let n: String = n.chars().take(48).collect();
            if arabic {
                format!("{verb}{on} «{n}»")
            } else {
                format!("{verb} \u{201c}{n}\u{201d}")
            }
        }
        None if arabic => verb.to_string(),
        None => verb.trim_end_matches(" in").trim_end_matches(" at").to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: [f64; 4] = [0.0, 0.0, 1920.0, 1080.0];

    fn aiming(verb: &'static str, name: Option<&str>) -> Aiming {
        Aiming {
            at: Aim::Point { x: 0.0, y: 0.0 },
            verb,
            name: name.map(str::to_string),
        }
    }

    #[test]
    fn a_point_gets_a_ring_centred_on_it_with_room_for_the_spring() {
        let s = scene(&Aim::Point { x: 500.0, y: 300.0 }, 1.0, None, SCREEN).unwrap();
        let Shape::Ring { cx, cy, r } = s.shape else { panic!() };
        assert_eq!((f64::from(s.origin.0) + cx, f64::from(s.origin.1) + cy), (500.0, 300.0));
        // The largest spring frame still fits in the window.
        assert!(cx - r * SPRING_FROM >= 0.0 && cx + r * SPRING_FROM <= f64::from(s.size.0));
        assert!(s.label.is_none());
    }

    #[test]
    fn the_label_sits_beside_the_ring_and_flips_near_the_right_edge() {
        let s = scene(&Aim::Point { x: 500.0, y: 300.0 }, 1.0, Some((120.0, 24.0)), SCREEN).unwrap();
        let (lx, ly, _, _) = s.label.unwrap();
        let Shape::Ring { cx, cy, .. } = s.shape else { panic!() };
        assert!(lx > cx, "right of the ring");
        assert!((ly + 12.0 - cy).abs() < 1.0, "centred on it");
        let s = scene(&Aim::Point { x: 1900.0, y: 300.0 }, 1.0, Some((120.0, 24.0)), SCREEN).unwrap();
        let (lx, _, lw, _) = s.label.unwrap();
        let Shape::Ring { cx, .. } = s.shape else { panic!() };
        assert!(lx + lw < cx, "left of the ring at the screen's edge");
        assert!(f64::from(s.origin.0) + lx >= 0.0);
    }

    #[test]
    fn an_element_gets_an_outline_around_it_never_over_it() {
        let s = scene(
            &Aim::Rect {
                x: 100.0,
                y: 200.0,
                w: 80.0,
                h: 30.0,
            },
            1.0,
            None,
            SCREEN,
        )
        .unwrap();
        let Shape::Outline { x, y, w, h, .. } = s.shape else {
            panic!()
        };
        assert_eq!(
            (f64::from(s.origin.0) + x, f64::from(s.origin.1) + y, w, h),
            (96.0, 196.0, 88.0, 38.0)
        );
        let huge = Aim::Rect {
            x: 0.0,
            y: 0.0,
            w: 1e6,
            h: 1e6,
        };
        let big = scene(&huge, 1.0, None, SCREEN).unwrap();
        assert!(big.size.0 <= 5200 && big.size.1 <= 4600);
    }

    #[test]
    fn nonsense_aims_draw_nothing_and_scale_follows_the_monitor() {
        assert!(scene(&Aim::Point { x: f64::NAN, y: 0.0 }, 1.0, None, SCREEN).is_none());
        let empty = Aim::Rect {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 5.0,
        };
        assert!(scene(&empty, 1.0, None, SCREEN).is_none());
        let a = scene(&Aim::Point { x: 0.0, y: 0.0 }, 1.0, None, SCREEN).unwrap();
        let b = scene(&Aim::Point { x: 0.0, y: 0.0 }, 1.5, None, SCREEN).unwrap();
        assert!(b.size.0 > a.size.0);
    }

    #[test]
    fn the_ring_springs_in_holds_and_fades_out() {
        let (s0, a0) = frame(0, false).unwrap();
        assert!((s0 - SPRING_FROM).abs() < 1e-9 && a0 == 0.0);
        assert!(frame(60, false).unwrap().0 > 1.0, "still settling");
        let (s, a) = frame(IN_MS + 10, false).unwrap();
        assert_eq!((s, a), (1.0, 1.0));
        let fading = frame(HOLD_MS + OUT_MS / 2, false).unwrap().1;
        assert!(fading > 0.0 && fading < 1.0);
        assert!(frame(HOLD_MS + OUT_MS, false).is_none());
        assert_eq!(frame(40, true).unwrap().0, 1.0, "no spring with reduced motion");
    }

    #[test]
    fn labels_speak_the_users_language() {
        assert_eq!(
            label(&aiming("click", Some("Send")), false),
            "Clicking \u{201c}Send\u{201d}"
        );
        assert_eq!(label(&aiming("click", Some("إرسال")), false), "ينقر على «إرسال»");
        assert_eq!(label(&aiming("type", Some("Search")), true), "يكتب في «Search»");
        assert_eq!(label(&aiming("type", None), false), "Typing");
        assert_eq!(label(&aiming("click", None), true), "ينقر");
        let long = "x".repeat(200);
        assert!(label(&aiming("click", Some(&long)), false).chars().count() < 70);
    }
}
