//! The OS seams. Each client implements these for its platform; `fakes`
//! implements them for tests on any OS.

use crate::plan::PlannedEvent;
use crate::privacy::{AxNode, CapturePlan, ProcessProbe, TargetBinding, WindowInfo};
use crate::protocol::{AxElement, DisplayInfo, Mode, OpenApp};

/// One encoded frame.
#[derive(Debug, Clone)]
pub struct Frame {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// The process the pixels came from: Some(binding) for a Private-mode
    /// frame built only from that process's windows, None for full screen.
    pub owner: Option<TargetBinding>,
}

pub trait Capture {
    /// Re-read the display layout before bounds are used for a frame
    /// (#748). Default: no-op for backends that already read live
    /// coordinates (X11) or cannot change (portal snapshots). The session
    /// calls this at the top of every capture cycle.
    fn refresh(&mut self) {}
    fn displays(&self) -> Vec<DisplayInfo>;
    /// `[x, y, w, h]` of a display in global points.
    fn display_bounds(&self, display: u32) -> Option<[f64; 4]>;
    /// Top-level windows with their owning process (for Private mode).
    fn windows(&self) -> Vec<WindowInfo>;
    /// Capture what `plan` allows: its region, masked to `plan.keep` when set.
    /// Windows: Windows.Graphics.Capture (per window in Private mode).
    /// Linux: X11 per-window capture, or the ScreenCast portal on Wayland.
    fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String>;
}

#[derive(Debug, Clone, PartialEq)]
pub enum AxAction {
    Press,
    Focus,
    Insert(String),
}

/// The focused element as the OS reports it, for `client.state.ax_focus`:
/// a role and a name, never a value, and the app instance it belongs to.
#[derive(Debug, Clone, PartialEq)]
pub struct FocusRead {
    pub role: String,
    pub title: String,
    pub owner: TargetBinding,
}

/// The window in front, for Drive's element tables on the whole screen.
#[derive(Debug, Clone, PartialEq)]
pub struct FrontWindow {
    /// The OS window handle: the same window, not only the same app.
    pub id: i64,
    pub owner: TargetBinding,
    /// The app's name as `open "Name"` takes it.
    pub app: String,
    pub title: String,
}

pub trait Accessibility {
    /// This backend can read the window in front (`front_window`,
    /// `front_tree`, `open_apps`): capability `ax.front` in Drive.
    fn reads_front(&self) -> bool {
        false
    }
    /// The window in front now; None when it is the desktop or the taskbar.
    fn front_window(&mut self) -> Option<FrontWindow> {
        None
    }
    /// The tree of that one window, every node owned by `w.owner` (a web
    /// view inside it runs in a process of its own but is part of it), with
    /// `offscreen` set on what the window does not show. `act` then acts on
    /// this tree.
    fn front_tree(&mut self, _w: &FrontWindow, _region: [f64; 4], _frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
        Err("uia: not available".into())
    }
    /// The apps with an open window, topmost first: names only.
    fn open_apps(&mut self) -> Vec<OpenApp> {
        Vec::new()
    }
    /// The keyboard focus, read quickly (a hung app must not stall the
    /// session). None when unknown. Backends that cannot read it say None,
    /// and the brain then asks before Space or Return as it always has.
    fn focus(&mut self) -> Option<FocusRead> {
        None
    }
    /// The bound target's accessibility tree, rects in pixels of the frame
    /// that shows `region` at `frame` size. Reads only that process.
    /// Windows: UI Automation. Linux: AT-SPI.
    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String>;
    /// Act on an element without the pointer (invoke, focus, set value).
    /// Returns the `observed.via` value: ax-press, ax-focus, ax-insert, ax-value.
    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String>;
    /// The OS's own OCR on the PC (Windows.Media.Ocr), for reading another
    /// app's reply when its accessibility text is missing. `lang`: ar, en,
    /// or "" for the user's languages. Capability `ocr` only when true.
    fn has_ocr(&self) -> bool {
        false
    }
    fn ocr(&mut self, _jpeg: &[u8], _lang: &str) -> Result<String, String> {
        Err("ocr_unavailable".into())
    }
}

pub trait Input {
    /// `input_backend` in session.create.
    fn name(&self) -> &'static str;
    /// Where the pointer is, in global points. A backend that cannot tell
    /// returns None, and the client then sends no client.state at all.
    fn pointer(&self) -> Option<(f64, f64)> {
        None
    }
    /// `open "target"`: start an app by its program name, or open an
    /// https address in the default browser. The session checks the target
    /// first (`session::open_target_ok`). No input events.
    fn open(&mut self, _target: &str) -> Result<(), String> {
        Err("bad_command: this client cannot open apps or folders yet".into())
    }
    /// Drive's `open "Name"` when the app already runs: bring its window to
    /// the front (restoring it from the taskbar) and check it is in front.
    /// Ok(false): no window of that app, so `open` starts it. Err: a window
    /// exists but Windows kept it behind.
    fn focus_app(&mut self, _name: &str) -> Result<bool, String> {
        Ok(false)
    }
    /// Post events. Background mode delivers to `target` only (no pointer
    /// takeover); drive mode posts system input. Returns `observed.via`.
    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String>;
    /// Keys and buttons the agent holds down now (`plan::Held::names`). A
    /// backend that posts system input tracks them, leaves them out of its
    /// "user holds a modifier" check, and lets go of them in `release_all`.
    fn held(&self) -> Vec<String> {
        Vec::new()
    }
    /// Let go of everything the agent holds; returns what was released. The
    /// session calls it on Esc twice, user takeover, a failed post, `release
    /// all` and exit. A backend whose post fails part way through also
    /// releases before returning the error.
    fn release_all(&mut self) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    /// Let go as a stop does (Esc twice, takeover, a failed post, exit): a
    /// held mouse button first goes back to where it went down
    /// (`Held::let_go_events`), so the control it was dragged onto does not
    /// fire. Backends that hold a button override it.
    fn let_go(&mut self) -> Result<Vec<String>, String> {
        self.release_all()
    }
}

/// Every OS seam a client needs, boxed so the session is OS-neutral.
pub struct Backends {
    pub capture: Box<dyn Capture>,
    pub ax: Box<dyn Accessibility>,
    pub input: Box<dyn Input>,
    pub probe: Box<dyn ProcessProbe>,
}
