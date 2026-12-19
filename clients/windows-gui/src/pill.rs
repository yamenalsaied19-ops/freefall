//! The Drive pill: while Drive runs, the window shrinks to a small bar at
//! the top (or bottom) of the screen with the current action and Stop, so
//! it never covers what the agent clicks. OS-neutral geometry and rules;
//! `app.rs` moves the window.
//!
//! The pill is excluded from screen capture, so the model never sees it,
//! which means it may decide to click where the pill is. Before Drive input
//! goes out, the session reports every point the pointer will move to; if
//! one is on the pill, the pill moves to the other edge first.

use std::sync::{Arc, Mutex};

use freefall_client_core::activity::BeforeInput;

/// Window rectangle in physical pixels: left, top, right, bottom.
pub type Rect = [i32; 4];

/// The pill's size in logical pixels.
pub const PILL_W: f64 = 420.0;
pub const PILL_H: f64 = 58.0;
/// Clearance kept around the pill when deciding whether a point is on it.
pub const MARGIN: i32 = 12;
/// Gap from the screen edge; the bottom gap keeps clear of the taskbar.
const TOP_GAP: i32 = 8;
const BOTTOM_GAP: i32 = 56;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Top,
    Bottom,
}

impl Edge {
    pub fn other(self) -> Edge {
        match self {
            Edge::Top => Edge::Bottom,
            Edge::Bottom => Edge::Top,
        }
    }
}

/// Is any of `points` on `rect` (with `MARGIN` around it)?
pub fn hits(rect: Rect, points: &[(f64, f64)]) -> bool {
    let [l, t, r, b] = rect;
    points.iter().any(|&(x, y)| {
        x >= f64::from(l - MARGIN)
            && x < f64::from(r + MARGIN)
            && y >= f64::from(t - MARGIN)
            && y < f64::from(b + MARGIN)
    })
}

/// Where the pill's top-left goes on `monitor` (physical rect) for `size`
/// (physical width, height) at `edge`: centered horizontally.
pub fn place(monitor: Rect, size: (i32, i32), edge: Edge) -> (i32, i32) {
    let [l, t, r, b] = monitor;
    let x = l + ((r - l) - size.0).max(0) / 2;
    let y = match edge {
        Edge::Top => t + TOP_GAP,
        Edge::Bottom => (b - size.1 - BOTTOM_GAP).max(t),
    };
    (x, y)
}

/// When the window is a pill: Drive runs and no question is open (a
/// question needs the full window, then the pill comes back).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub drive_running: bool,
    pub asking: bool,
}

impl Layout {
    pub fn pill(&self) -> bool {
        self.drive_running && !self.asking
    }
}

/// The pill's current rectangle, shared with the task's thread; None when
/// the window is not a pill.
#[derive(Clone, Default)]
pub struct Slot(Arc<Mutex<Option<Rect>>>);

impl Slot {
    pub fn set(&self, rect: Option<Rect>) {
        if let Ok(mut s) = self.0.lock() {
            *s = rect;
        }
    }
    pub fn get(&self) -> Option<Rect> {
        self.0.lock().ok().and_then(|s| *s)
    }
}

/// The session's before-input hook: when Drive is about to point at the
/// pill, `move_away` moves it (and returns once it has moved, or gave up).
pub fn avoider(slot: Slot, move_away: Arc<dyn Fn() + Send + Sync>) -> BeforeInput {
    Box::new(move |points: &[(f64, f64)]| {
        if slot.get().is_some_and(|r| hits(r, points)) {
            move_away();
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    const SCREEN: Rect = [0, 0, 1920, 1080];

    #[test]
    fn the_pill_is_centered_at_the_top_or_above_the_taskbar() {
        assert_eq!(place(SCREEN, (420, 58), Edge::Top), (750, 8));
        assert_eq!(place(SCREEN, (420, 58), Edge::Bottom), (750, 1080 - 58 - 56));
        // A second monitor to the left.
        assert_eq!(place([-1280, 0, 0, 1024], (420, 58), Edge::Top), (-1280 + 430, 8));
    }

    #[test]
    fn points_on_or_next_to_the_pill_hit_it() {
        let pill = [750, 8, 1170, 66];
        assert!(hits(pill, &[(800.0, 30.0)]));
        assert!(hits(pill, &[(745.0, 70.0)]), "within the margin");
        assert!(!hits(pill, &[(700.0, 30.0), (800.0, 200.0)]));
        assert!(!hits(pill, &[]));
    }

    #[test]
    fn a_question_brings_the_full_window_back() {
        let mut l = Layout::default();
        assert!(!l.pill());
        l.drive_running = true;
        assert!(l.pill());
        l.asking = true;
        assert!(!l.pill());
        l.asking = false;
        assert!(l.pill());
    }

    #[test]
    fn the_hook_moves_the_pill_only_when_a_point_is_on_it() {
        let slot = Slot::default();
        let moves = Arc::new(AtomicU32::new(0));
        let m = moves.clone();
        let mut hook = avoider(
            slot.clone(),
            Arc::new(move || {
                m.fetch_add(1, Ordering::SeqCst);
            }),
        );
        hook(&[(800.0, 30.0)]);
        assert_eq!(moves.load(Ordering::SeqCst), 0, "no pill, nothing to move");
        slot.set(Some([750, 8, 1170, 66]));
        hook(&[(100.0, 500.0)]);
        assert_eq!(moves.load(Ordering::SeqCst), 0);
        hook(&[(100.0, 500.0), (800.0, 30.0)]);
        assert_eq!(moves.load(Ordering::SeqCst), 1);
    }
}
