//! The aim ring: a soft glowing ring where Drive is about to click, or an
//! outline around the element "In one app" is about to act on, shown
//! `AIM_LEAD` before the step runs. OS-neutral geometry and pixels; the
//! Windows window that shows them (click-through, never activated, left out
//! of screen captures) is in `app.rs`.

use freefall_client_core::activity::Aim;

/// The ring's outer diameter around a point, in physical pixels at 100%
/// scale (scaled by the monitor's DPI).
pub const RING: f64 = 46.0;
/// Space between an element's edge and its outline.
const PAD: f64 = 4.0;
/// The glow beyond the line, each side.
const GLOW: f64 = 6.0;
/// The line's width.
const LINE: f64 = 2.5;
/// Largest window drawn (an element as big as a 4K screen, with margin).
const MAX_SIDE: i32 = 4400;
/// How long the ring stays up after it appears.
pub const SHOW_MS: u64 = 750;

/// The accent: #4F8CFF.
const RGB: (f64, f64, f64) = (79.0, 140.0, 255.0);

/// What to draw, in window pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shape {
    /// A ring of radius `r` centered in the window.
    Ring { r: f64 },
    /// A rounded rectangle outline inset `GLOW` from the window's edges.
    Outline { radius: f64 },
}

/// Where the ring window goes: its top-left, its size, and what it draws.
pub type Placed = ((i32, i32), (i32, i32), Shape);

/// The layered window for `aim` at `scale` (the monitor's DPI / 96): its
/// top-left, size and shape. None when there is nothing sensible to draw.
pub fn layout(aim: &Aim, scale: f64) -> Option<Placed> {
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    match *aim {
        Aim::Point { x, y } if x.is_finite() && y.is_finite() => {
            let side = ((RING + 2.0 * GLOW) * scale).round() as i32;
            let r = (RING / 2.0 - LINE) * scale;
            let left = (x - f64::from(side) / 2.0).round() as i32;
            let top = (y - f64::from(side) / 2.0).round() as i32;
            Some(((left, top), (side, side), Shape::Ring { r }))
        }
        Aim::Rect { x, y, w, h } if [x, y, w, h].iter().all(|v| v.is_finite()) && w >= 1.0 && h >= 1.0 => {
            let m = (PAD + GLOW) * scale;
            let ww = ((w + 2.0 * m).round() as i32).min(MAX_SIDE);
            let hh = ((h + 2.0 * m).round() as i32).min(MAX_SIDE);
            let radius = (6.0 * scale).min(f64::from(ww.min(hh)) / 4.0);
            Some((
                ((x - m).round() as i32, (y - m).round() as i32),
                (ww, hh),
                Shape::Outline { radius },
            ))
        }
        _ => None,
    }
}

/// Distance from (px, py) to the shape's line, in pixels.
fn distance(shape: Shape, w: f64, h: f64, px: f64, py: f64) -> f64 {
    match shape {
        Shape::Ring { r } => {
            let (cx, cy) = (w / 2.0, h / 2.0);
            (((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r).abs()
        }
        Shape::Outline { radius } => {
            // Signed distance to a rounded rectangle inset by GLOW, then to its border.
            let inset = GLOW + LINE / 2.0;
            let (hw, hh) = (w / 2.0 - inset, h / 2.0 - inset);
            let (qx, qy) = ((px - w / 2.0).abs() - hw + radius, (py - h / 2.0).abs() - hh + radius);
            let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
            let inside = qx.max(qy).min(0.0);
            (outside + inside - radius).abs()
        }
    }
}

/// Premultiplied BGRA pixels (top-down rows) for `UpdateLayeredWindow`:
/// a crisp line with a soft glow, transparent everywhere else, so the
/// window lets every click through visually too. A dot marks a point's
/// centre.
pub fn pixels(shape: Shape, w: i32, h: i32) -> Vec<u32> {
    let (fw, fh) = (f64::from(w), f64::from(h));
    let mut out = Vec::with_capacity((w.max(0) * h.max(0)) as usize);
    for y in 0..h {
        for x in 0..w {
            let (px, py) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
            let d = distance(shape, fw, fh, px, py);
            // The line: full strength within LINE/2, antialiased one pixel.
            let line = (LINE / 2.0 + 0.5 - d).clamp(0.0, 1.0);
            // The glow: fades over GLOW pixels.
            let glow = (1.0 - (d - LINE / 2.0) / GLOW).clamp(0.0, 1.0).powi(2) * 0.45;
            let mut a = line.max(glow);
            if let Shape::Ring { .. } = shape {
                let c = ((px - fw / 2.0).powi(2) + (py - fh / 2.0).powi(2)).sqrt();
                a = a.max((3.0 - c).clamp(0.0, 1.0)); // the centre dot
            }
            let a8 = (a * 255.0).round() as u32;
            let p = |c: f64| ((c * a).round() as u32).min(a8);
            out.push((a8 << 24) | (p(RGB.0) << 16) | (p(RGB.1) << 8) | p(RGB.2));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_point_gets_a_ring_centered_on_it() {
        let ((x, y), (w, h), shape) = layout(&Aim::Point { x: 500.0, y: 300.0 }, 1.0).unwrap();
        assert_eq!((w, h), (58, 58));
        assert_eq!((x + w / 2, y + h / 2), (500, 300));
        assert!(matches!(shape, Shape::Ring { .. }));
        let ((_, _), (w2, _), _) = layout(&Aim::Point { x: 0.0, y: 0.0 }, 1.5).unwrap();
        assert_eq!(w2, 87, "scaled with the monitor");
    }

    #[test]
    fn an_element_gets_an_outline_around_it_never_over_it() {
        let ((x, y), (w, h), shape) = layout(
            &Aim::Rect {
                x: 100.0,
                y: 200.0,
                w: 80.0,
                h: 30.0,
            },
            1.0,
        )
        .unwrap();
        assert_eq!((x, y, w, h), (90, 190, 100, 50));
        assert!(matches!(shape, Shape::Outline { .. }));
        let big = Aim::Rect {
            x: 0.0,
            y: 0.0,
            w: 1e6,
            h: 1e6,
        };
        let (_, (bw, bh), _) = layout(&big, 1.0).unwrap();
        assert!(bw <= MAX_SIDE && bh <= MAX_SIDE);
    }

    #[test]
    fn nonsense_aims_draw_nothing() {
        assert!(layout(&Aim::Point { x: f64::NAN, y: 0.0 }, 1.0).is_none());
        let empty = Aim::Rect {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 5.0,
        };
        assert!(layout(&empty, 1.0).is_none());
    }

    #[test]
    fn the_ring_is_bright_on_its_line_and_clear_inside_and_outside() {
        let ((_, _), (w, h), shape) = layout(&Aim::Point { x: 0.0, y: 0.0 }, 1.0).unwrap();
        let px = pixels(shape, w, h);
        assert_eq!(px.len(), (w * h) as usize);
        let alpha = |x: i32, y: i32| px[(y * w + x) as usize] >> 24;
        let Shape::Ring { r } = shape else { unreachable!() };
        let c = w / 2;
        assert!(alpha(c + r.floor() as i32, c) > 200, "on the line");
        assert!(alpha(c + 10, c) < 10, "clear between the dot and the line");
        assert_eq!(alpha(0, 0), 0, "clear in the corner");
        assert!(alpha(c, c) > 200, "the centre dot");
        // Premultiplied: no channel above alpha.
        assert!(px.iter().all(|p| {
            let a = p >> 24;
            (p >> 16 & 0xff) <= a && (p >> 8 & 0xff) <= a && (p & 0xff) <= a
        }));
    }

    #[test]
    fn the_outline_leaves_the_element_itself_clear() {
        let aim = Aim::Rect {
            x: 0.0,
            y: 0.0,
            w: 120.0,
            h: 40.0,
        };
        let (_, (w, h), shape) = layout(&aim, 1.0).unwrap();
        let px = pixels(shape, w, h);
        let alpha = |x: i32, y: i32| px[(y * w + x) as usize] >> 24;
        assert!(alpha(w / 2, h / 2) < 5, "the element is not covered");
        assert!(alpha(w / 2, (GLOW + LINE / 2.0) as i32) > 150, "the top edge is drawn");
    }
}
