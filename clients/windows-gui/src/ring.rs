//! The aim ring's window (Windows only): a layered popup that is
//! click-through (WS_EX_TRANSPARENT), never activated (WS_EX_NOACTIVATE),
//! not on the taskbar (WS_EX_TOOLWINDOW), above everything (TOPMOST) and
//! left out of screen captures (WDA_EXCLUDEFROMCAPTURE), so the model never
//! sees it and it never takes a click or the keyboard. Drawn with
//! UpdateLayeredWindow from `aim::pixels`; no WebView.

use freefall_client_core::activity::Aim;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HGDIOBJ, MONITOR_DEFAULTTONEAREST,
    MonitorFromPoint, ReleaseDC, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, HWND_TOPMOST, RegisterClassW, SW_HIDE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_SHOWWINDOW, SetWindowDisplayAffinity, SetWindowPos, ShowWindow, ULW_ALPHA, UpdateLayeredWindow,
    WDA_EXCLUDEFROMCAPTURE, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

use crate::aim::{layout, pixels};

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: the default handling for our own window.
    unsafe { DefWindowProcW(h, m, w, l) }
}

/// The ring window; created once, shown and hidden as steps aim.
pub struct Ring {
    hwnd: HWND,
    /// Bumped on every show: a hide meant for an older show does nothing.
    generation: u64,
}

impl Ring {
    /// None when Windows refuses the window (the app works without a ring).
    pub fn new() -> Option<Ring> {
        // SAFETY: registers a class and creates a hidden popup owned by this thread.
        unsafe {
            let module = GetModuleHandleW(None).ok()?;
            let class = w!("FreefallAimRing");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: module.into(),
                lpszClassName: class,
                ..Default::default()
            };
            // 0 when already registered: creating the window still works.
            let _ = RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                class,
                w!(""),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(module.into()),
                None,
            )
            .ok()?;
            // Never in a screenshot the model gets (Windows 10 2004 and later).
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            Some(Ring { hwnd, generation: 0 })
        }
    }

    /// The monitor's scale (DPI / 96) at a screen point.
    fn scale_at(x: i32, y: i32) -> f64 {
        // SAFETY: plain queries.
        unsafe {
            let m = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
            let (mut dx, mut dy) = (96u32, 96u32);
            if GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dx > 0 {
                f64::from(dx) / 96.0
            } else {
                1.0
            }
        }
    }

    /// Draw the ring for `aim` and show it without taking focus. Returns the
    /// generation to pass to `hide`; None when nothing was drawn.
    pub fn show(&mut self, aim: &Aim) -> Option<u64> {
        let (cx, cy) = match *aim {
            Aim::Point { x, y } => (x, y),
            Aim::Rect { x, y, w, h } => (x + w / 2.0, y + h / 2.0),
        };
        let scale = Ring::scale_at(cx as i32, cy as i32);
        let ((left, top), (w, h), shape) = layout(aim, scale)?;
        let px = pixels(shape, w, h);
        // SAFETY: a DIB section of exactly w*h 32-bit pixels receives `px`;
        // every GDI object made here is released before returning.
        unsafe {
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down rows
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let shown = match CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(bmp) if !bits.is_null() => {
                    std::ptr::copy_nonoverlapping(px.as_ptr(), bits.cast::<u32>(), px.len());
                    let old = SelectObject(mem, HGDIOBJ(bmp.0));
                    let blend = BLENDFUNCTION {
                        BlendOp: AC_SRC_OVER as u8,
                        BlendFlags: 0,
                        SourceConstantAlpha: 255,
                        AlphaFormat: AC_SRC_ALPHA as u8,
                    };
                    let ok = UpdateLayeredWindow(
                        self.hwnd,
                        Some(screen),
                        Some(&POINT { x: left, y: top }),
                        Some(&SIZE { cx: w, cy: h }),
                        Some(mem),
                        Some(&POINT { x: 0, y: 0 }),
                        COLORREF(0),
                        Some(&blend),
                        ULW_ALPHA,
                    )
                    .is_ok();
                    SelectObject(mem, old);
                    let _ = DeleteObject(HGDIOBJ(bmp.0));
                    ok
                }
                _ => false,
            };
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            if !shown {
                return None;
            }
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
        self.generation += 1;
        Some(self.generation)
    }

    /// Hide the ring if `generation` is still the one showing (None: always).
    pub fn hide(&mut self, generation: Option<u64>) {
        if generation.is_none_or(|g| g == self.generation) {
            // SAFETY: our own window.
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }
}
