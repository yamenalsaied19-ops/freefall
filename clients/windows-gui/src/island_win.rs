//! The Island's window (Windows only; see `island.rs`). A borderless,
//! transparent, topmost tool window with its own WebView2 page. It never
//! takes focus (WS_EX_NOACTIVATE) except while it is the command bar, and
//! it is always left out of screen captures.
//!
//! The page reports its pill's size and corner radius; the window takes
//! exactly that size, cut to the rounded shape (SetWindowRgn), so the
//! corners and everything around the pill stay clickable for other apps.
//! Idle and working it sits top-center on the primary monitor; the command
//! bar opens on the monitor that holds the cursor.

use tao::dpi::LogicalSize;
use tao::event_loop::EventLoop;
use tao::platform::windows::WindowExtWindows;
use tao::window::{Window, WindowBuilder};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Dwm::{
    DWM_SYSTEMBACKDROP_TYPE, DWM_WINDOW_CORNER_PREFERENCE, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    CreateRoundRectRgn, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO,
    MonitorFromPoint, SetWindowRgn,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::{
    QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetCursorPos, GetForegroundWindow, GetWindowLongPtrW, HWND_TOPMOST, IsWindow, SW_HIDE, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SetForegroundWindow, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    WDA_EXCLUDEFROMCAPTURE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
};
use wry::{WebContext, WebView, WebViewBuilder};

use crate::msg::{self, ToUi};
use crate::pill::{self, Edge, Slot};

pub struct IslandWin {
    pub window: Window,
    pub webview: WebView,
    /// The pill in CSS pixels, and its corner radius.
    size: (f64, f64, f64),
    pub edge: Edge,
    /// The command bar is open (it has the keyboard).
    pub bar: bool,
    /// The window that had the keyboard before the bar opened.
    back_to: Option<isize>,
    /// Hidden for a full-screen app or presentation (idle only).
    quiet: bool,
}

fn hwnd(w: &Window) -> HWND {
    HWND(w.hwnd() as *mut core::ffi::c_void)
}

fn set_ex(h: HWND, bits: isize, on: bool) {
    // SAFETY: our own window; only these extended-style bits change.
    unsafe {
        let style = GetWindowLongPtrW(h, GWL_EXSTYLE);
        SetWindowLongPtrW(h, GWL_EXSTYLE, if on { style | bits } else { style & !bits });
    }
}

/// The work area (physical pixels) and scale of the primary monitor, or of
/// the one under the cursor.
fn monitor(under_cursor: bool) -> ([i32; 4], f64) {
    // SAFETY: plain queries.
    unsafe {
        let m = if under_cursor {
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST)
        } else {
            // The primary monitor holds (0, 0).
            MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
        };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let r = if GetMonitorInfoW(m, &mut info).as_bool() {
            info.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            }
        };
        let (mut dx, mut dy) = (96u32, 96u32);
        let scale = if GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dx > 0 {
            f64::from(dx) / 96.0
        } else {
            1.0
        };
        ([r.left, r.top, r.right, r.bottom], scale)
    }
}

/// Windows asks for quiet: a full-screen game or video, a presentation, or
/// "busy" (Focus Assist and the like).
pub fn quiet_time() -> bool {
    // SAFETY: a plain query.
    match unsafe { SHQueryUserNotificationState() } {
        Ok(s) => s == QUNS_BUSY || s == QUNS_RUNNING_D3D_FULL_SCREEN || s == QUNS_PRESENTATION_MODE,
        Err(_) => false,
    }
}

impl IslandWin {
    /// None when Windows refuses the window or its page: the app then works
    /// as before (the chat window and its Drive pill).
    pub fn new<T: 'static>(
        event_loop: &EventLoop<T>,
        web_context: &mut WebContext,
        html: &str,
        ipc: impl Fn(wry::http::Request<String>) + 'static,
    ) -> Option<IslandWin> {
        let window = WindowBuilder::new()
            .with_title("Freefall Island")
            .with_decorations(false)
            .with_resizable(false)
            .with_transparent(true)
            .with_always_on_top(true)
            .with_visible(false)
            .with_inner_size(LogicalSize::new(112.0, 8.0))
            .build(event_loop)
            .ok()?;
        let h = hwnd(&window);
        set_ex(h, (WS_EX_NOACTIVATE.0 | WS_EX_TOOLWINDOW.0) as isize, true);
        // SAFETY: our own window; each call fails harmlessly on older Windows.
        unsafe {
            let _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
            // The page draws the rounded shape; the region cuts it.
            let corner: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_DONOTROUND;
            let _ = DwmSetWindowAttribute(
                h,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&corner as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
                std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
            );
            // Acrylic behind the page's glass (Windows 11 22H2 and later).
            let backdrop: DWM_SYSTEMBACKDROP_TYPE = DWMSBT_TRANSIENTWINDOW;
            let _ = DwmSetWindowAttribute(
                h,
                DWMWA_SYSTEMBACKDROP_TYPE,
                (&backdrop as *const DWM_SYSTEMBACKDROP_TYPE).cast(),
                std::mem::size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
            );
        }
        let webview = WebViewBuilder::new_with_web_context(web_context)
            .with_html(html)
            .with_transparent(true)
            .with_ipc_handler(ipc)
            .build(&window)
            .ok()?;
        Some(IslandWin {
            window,
            webview,
            size: (112.0, 8.0, 6.0),
            edge: Edge::Top,
            bar: false,
            back_to: None,
            quiet: false,
        })
    }

    pub fn script(&self, m: &ToUi) {
        let _ = self.webview.evaluate_script(&msg::script(m));
    }

    pub fn raw(&self, js: &str) {
        let _ = self.webview.evaluate_script(js);
    }

    /// The page's new size: resize, cut to shape and place.
    pub fn resize(&mut self, w: f64, h: f64, r: f64, slot: &Slot) {
        self.size = (w, h, r);
        self.place(slot);
    }

    /// Put the window where it belongs at its size, shown, never activated.
    pub fn place(&self, slot: &Slot) {
        let (work, scale) = monitor(self.bar);
        let (w, h, r) = self.size;
        let size = ((w * scale).ceil() as i32, (h * scale).ceil() as i32);
        let (x, y) = pill::place(work, size, if self.bar { Edge::Top } else { self.edge });
        // The bar sits a little lower, like a search box.
        let y = if self.bar {
            y + ((work[3] - work[1]) / 6).min(160)
        } else {
            y
        };
        let win = hwnd(&self.window);
        let shown = !self.quiet;
        // SAFETY: our own window. The region belongs to the window after
        // SetWindowRgn (Windows frees it).
        unsafe {
            let rad = ((r * scale) * 2.0).round() as i32;
            let rgn = CreateRoundRectRgn(0, 0, size.0 + 1, size.1 + 1, rad, rad);
            let _ = SetWindowRgn(win, Some(rgn), true);
            let _ = SetWindowPos(
                win,
                Some(HWND_TOPMOST),
                x,
                y,
                size.0,
                size.1,
                SWP_NOACTIVATE | if shown { SWP_SHOWWINDOW } else { Default::default() },
            );
        }
        // Drive's pointer keeps clear of it.
        slot.set(shown.then_some([x, y, x + size.0, y + size.1]));
    }

    /// Open the command bar with the keyboard (the hotkey gives this app
    /// the right to take the foreground).
    pub fn open_bar(&mut self, own: &[HWND], slot: &Slot) {
        let win = hwnd(&self.window);
        // SAFETY: reads the foreground window's handle only.
        let fg = unsafe { GetForegroundWindow() };
        if !fg.0.is_null() && fg != win && !own.contains(&fg) {
            self.back_to = Some(fg.0 as isize);
        }
        self.bar = true;
        self.quiet = false;
        set_ex(win, WS_EX_NOACTIVATE.0 as isize, false);
        self.place(slot);
        // SAFETY: our own window.
        unsafe {
            let _ = SetForegroundWindow(win);
        }
        self.window.set_focus();
        self.raw(r#"window.ff({"t":"bar","on":true})"#);
    }

    /// The bar closed (Esc, a run, or a question): no more keyboard, and
    /// the app the user was in gets it back.
    pub fn close_bar(&mut self, slot: &Slot) {
        if !self.bar {
            return;
        }
        self.bar = false;
        set_ex(hwnd(&self.window), WS_EX_NOACTIVATE.0 as isize, true);
        if let Some(h) = self.back_to.take() {
            let h = HWND(h as *mut core::ffi::c_void);
            // SAFETY: the handle is checked to still be a window.
            unsafe {
                if IsWindow(Some(h)).as_bool() {
                    let _ = SetForegroundWindow(h);
                }
            }
        }
        self.place(slot);
    }

    /// Hide while Windows asks for quiet and the island has nothing to say.
    pub fn set_quiet(&mut self, quiet: bool, slot: &Slot) {
        if quiet == self.quiet {
            return;
        }
        self.quiet = quiet;
        if quiet {
            // SAFETY: our own window.
            unsafe {
                let _ = ShowWindow(hwnd(&self.window), SW_HIDE);
            }
            slot.set(None);
        } else {
            self.place(slot);
        }
    }

    pub fn hwnd(&self) -> HWND {
        hwnd(&self.window)
    }
}
