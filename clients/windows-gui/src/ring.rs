//! The aim ring's window (Windows only): a layered popup that is
//! click-through (WS_EX_TRANSPARENT), never activated (WS_EX_NOACTIVATE),
//! not on the taskbar (WS_EX_TOOLWINDOW), above everything (TOPMOST) and
//! left out of screen captures (WDA_EXCLUDEFROMCAPTURE), so the model never
//! sees it and it never takes a click or the keyboard.
//!
//! Each frame is drawn with Direct2D into a 32-bit bitmap and handed to
//! UpdateLayeredWindow. The label is DirectWrite text, which shapes Arabic
//! and lays it out right to left; text antialiasing is grayscale (ClearType
//! cannot blend on a transparent window). Geometry and timing: `aim.rs`.

use freefall_client_core::activity::{Aim, Aiming};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_READING_DIRECTION_LEFT_TO_RIGHT, DWRITE_READING_DIRECTION_RIGHT_TO_LEFT, DWRITE_TEXT_METRICS,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWriteCreateFactory, IDWriteFactory, IDWriteTextLayout,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW, HDC, HGDIOBJ,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, ReleaseDC, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, HWND_TOPMOST, RegisterClassW, SPI_GETCLIENTAREAANIMATION, SW_HIDE, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetWindowDisplayAffinity,
    SetWindowPos, ShowWindow, SystemParametersInfoW, ULW_ALPHA, UpdateLayeredWindow, WDA_EXCLUDEFROMCAPTURE, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{HSTRING, w};
use windows_numerics::Vector2;

use crate::aim::{self, LABEL_MAX_W, LINE, Scene, Shape};

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: the default handling for our own window.
    unsafe { DefWindowProcW(h, m, w, l) }
}

/// The accent, #4F8CFF.
const ACCENT: (f32, f32, f32) = (0.31, 0.55, 1.0);

/// What is showing: its scene and its label's laid-out text.
struct Showing {
    scene: Scene,
    text: Option<IDWriteTextLayout>,
}

/// The ring window; created once, redrawn per frame while a ring shows.
pub struct Ring {
    hwnd: HWND,
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    /// Bumped on every show: frames and hides for an older show do nothing.
    generation: u64,
    showing: Option<Showing>,
    reduced_motion: bool,
    arabic_ui: bool,
}

fn color(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

/// Windows' "Animation effects" setting (Accessibility > Visual effects).
fn animations_on() -> bool {
    let mut on = windows::core::BOOL(1);
    // SAFETY: writes one BOOL.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut on as *mut windows::core::BOOL).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    ok.is_err() || on.as_bool()
}

/// Whether the user's Windows display language is Arabic.
fn arabic_ui() -> bool {
    // SAFETY: a plain query.
    let lang = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    lang & 0x3ff == 0x01
}

impl Ring {
    /// None when Windows refuses the window or Direct2D (the app works without a ring).
    pub fn new() -> Option<Ring> {
        // SAFETY: registers a class and creates a hidden popup owned by this
        // thread; the factories are plain COM objects used on this thread.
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
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok()?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
            Some(Ring {
                hwnd,
                d2d,
                dwrite,
                generation: 0,
                showing: None,
                reduced_motion: !animations_on(),
                arabic_ui: arabic_ui(),
            })
        }
    }

    /// The monitor's scale (DPI / 96) and work area at a screen point.
    fn monitor_at(x: i32, y: i32) -> (f64, [f64; 4]) {
        // SAFETY: plain queries.
        unsafe {
            let m = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
            let (mut dx, mut dy) = (96u32, 96u32);
            let scale = if GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dx > 0 {
                f64::from(dx) / 96.0
            } else {
                1.0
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
            (
                scale,
                [
                    f64::from(r.left),
                    f64::from(r.top),
                    f64::from(r.right),
                    f64::from(r.bottom),
                ],
            )
        }
    }

    /// The label's text laid out by DirectWrite, and its size with padding.
    fn layout_label(&self, text: &str, scale: f64) -> Option<(IDWriteTextLayout, (f64, f64))> {
        if text.is_empty() {
            return None;
        }
        let rtl = text
            .chars()
            .find(|c| c.is_alphabetic())
            .is_some_and(|c| ('\u{0600}'..='\u{06ff}').contains(&c));
        // SAFETY: DirectWrite objects owned by this thread.
        unsafe {
            let format = self
                .dwrite
                .CreateTextFormat(
                    &HSTRING::from("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    (12.5 * scale) as f32,
                    &HSTRING::from(if rtl { "ar" } else { "en-us" }),
                )
                .ok()?;
            let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            let _ = format.SetReadingDirection(if rtl {
                DWRITE_READING_DIRECTION_RIGHT_TO_LEFT
            } else {
                DWRITE_READING_DIRECTION_LEFT_TO_RIGHT
            });
            let wide: Vec<u16> = text.encode_utf16().collect();
            let max = (LABEL_MAX_W * scale) as f32;
            let layout = self
                .dwrite
                .CreateTextLayout(&wide, &format, max, (40.0 * scale) as f32)
                .ok()?;
            let mut m = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut m).ok()?;
            let w = f64::from(m.widthIncludingTrailingWhitespace).min(LABEL_MAX_W * scale);
            // As wide as the text, so right-to-left text starts at the box's left edge.
            let _ = layout.SetMaxWidth(w as f32);
            Some((layout, (w + 20.0 * scale, f64::from(m.height) + 10.0 * scale)))
        }
    }

    /// Show the ring for `a` (frame 0) without taking focus. Returns the
    /// generation to pass to `frame` and `hide`; None when nothing was drawn.
    pub fn show(&mut self, a: &Aiming) -> Option<u64> {
        let (cx, cy) = match a.at {
            Aim::Point { x, y } => (x, y),
            Aim::Rect { x, y, w, h } => (x + w / 2.0, y + h / 2.0),
        };
        let (scale, screen) = Ring::monitor_at(cx as i32, cy as i32);
        let words = aim::label(a, self.arabic_ui);
        let (text, size) = match self.layout_label(&words, scale) {
            Some((t, s)) => (Some(t), Some(s)),
            None => (None, None),
        };
        let scene = aim::scene(&a.at, scale, size, screen)?;
        self.generation += 1;
        self.showing = Some(Showing { scene, text });
        if !self.draw(0) {
            self.showing = None;
            return None;
        }
        // SAFETY: our own window.
        unsafe {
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
        Some(self.generation)
    }

    /// Draw frame `t` ms after `generation` appeared. False when it is over
    /// (faded out, or a newer ring replaced it): stop sending frames.
    pub fn frame(&mut self, generation: u64, t: u32) -> bool {
        if generation != self.generation || self.showing.is_none() {
            return false;
        }
        if aim::frame(t, self.reduced_motion).is_none() {
            self.hide(Some(generation));
            return false;
        }
        self.draw(t)
    }

    /// Hide the ring if `generation` is still the one showing (None: always).
    pub fn hide(&mut self, generation: Option<u64>) {
        if generation.is_none_or(|g| g == self.generation) {
            self.showing = None;
            // SAFETY: our own window.
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    /// Render the current scene at time `t` into the layered window.
    fn draw(&self, t: u32) -> bool {
        let Some(s) = self.showing.as_ref() else { return false };
        let Some((grow, alpha)) = aim::frame(t, self.reduced_motion) else {
            return false;
        };
        let (w, h) = s.scene.size;
        if w <= 0 || h <= 0 {
            return false;
        }
        // SAFETY: a DIB section of w*h 32-bit pixels and a DC render target
        // bound to it for this frame only; every GDI object made is released.
        unsafe {
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let mut shown = false;
            if let Ok(bmp) = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
                && !bits.is_null()
            {
                let old = SelectObject(mem, HGDIOBJ(bmp.0));
                if self.paint(mem, s, w, h, grow as f32, alpha as f32) {
                    let blend = BLENDFUNCTION {
                        BlendOp: AC_SRC_OVER as u8,
                        BlendFlags: 0,
                        SourceConstantAlpha: 255,
                        AlphaFormat: AC_SRC_ALPHA as u8,
                    };
                    shown = UpdateLayeredWindow(
                        self.hwnd,
                        Some(screen),
                        Some(&POINT {
                            x: s.scene.origin.0,
                            y: s.scene.origin.1,
                        }),
                        Some(&SIZE { cx: w, cy: h }),
                        Some(mem),
                        Some(&POINT { x: 0, y: 0 }),
                        COLORREF(0),
                        Some(&blend),
                        ULW_ALPHA,
                    )
                    .is_ok();
                }
                SelectObject(mem, old);
                let _ = DeleteObject(HGDIOBJ(bmp.0));
            }
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            shown
        }
    }

    /// One frame with Direct2D into the w x h bitmap selected in `dc`.
    fn paint(&self, dc: HDC, s: &Showing, w: i32, h: i32, grow: f32, alpha: f32) -> bool {
        let k = s.scene.scale as f32;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        // SAFETY: the caller selected a w*h bitmap into `dc`; the render
        // target and brushes live only for this frame.
        unsafe {
            let Ok(rt) = self.d2d.CreateDCRenderTarget(&props) else {
                return false;
            };
            let rt: ID2D1DCRenderTarget = rt;
            let rect = RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            };
            if rt.BindDC(dc, &rect).is_err() {
                return false;
            }
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            rt.BeginDraw();
            rt.Clear(Some(&color(0.0, 0.0, 0.0, 0.0)));
            let (r, g, b) = ACCENT;
            let brush =
                |a: f32| -> Option<ID2D1SolidColorBrush> { rt.CreateSolidColorBrush(&color(r, g, b, a), None).ok() };
            let line = LINE as f32 * k;
            // The glow: two wide soft strokes under the line, then the line.
            let strokes = [(line + 9.0 * k, 0.10), (line + 4.5 * k, 0.22), (line, 1.0)];
            match s.scene.shape {
                Shape::Ring { cx, cy, r: radius } => {
                    let e = D2D1_ELLIPSE {
                        point: Vector2 {
                            X: cx as f32,
                            Y: cy as f32,
                        },
                        radiusX: radius as f32 * grow,
                        radiusY: radius as f32 * grow,
                    };
                    for (width, a) in strokes {
                        if let Some(b) = brush(a * alpha) {
                            rt.DrawEllipse(&e, &b, width, None);
                        }
                    }
                    if let Some(b) = brush(alpha) {
                        let dot = D2D1_ELLIPSE {
                            point: e.point,
                            radiusX: 2.5 * k,
                            radiusY: 2.5 * k,
                        };
                        rt.FillEllipse(&dot, &b);
                    }
                }
                Shape::Outline {
                    x,
                    y,
                    w: ow,
                    h: oh,
                    radius,
                } => {
                    let rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: x as f32,
                            top: y as f32,
                            right: (x + ow) as f32,
                            bottom: (y + oh) as f32,
                        },
                        radiusX: radius as f32,
                        radiusY: radius as f32,
                    };
                    for (width, a) in strokes {
                        if let Some(b) = brush(a * alpha) {
                            rt.DrawRoundedRectangle(&rr, &b, width, None);
                        }
                    }
                }
            }
            if let (Some((lx, ly, lw, lh)), Some(text)) = (s.scene.label, s.text.as_ref()) {
                let pill = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: lx as f32,
                        top: ly as f32,
                        right: (lx + lw) as f32,
                        bottom: (ly + lh) as f32,
                    },
                    radiusX: 8.0 * k,
                    radiusY: 8.0 * k,
                };
                if let Ok(bg) = rt.CreateSolidColorBrush(&color(0.07, 0.08, 0.10, 0.88 * alpha), None) {
                    rt.FillRoundedRectangle(&pill, &bg);
                }
                if let Some(edge) = brush(0.55 * alpha) {
                    rt.DrawRoundedRectangle(&pill, &edge, k, None);
                }
                if let Ok(ink) = rt.CreateSolidColorBrush(&color(1.0, 1.0, 1.0, alpha), None) {
                    let origin = Vector2 {
                        X: lx as f32 + 10.0 * k,
                        Y: ly as f32 + 5.0 * k,
                    };
                    rt.DrawTextLayout(origin, text, &ink, D2D1_DRAW_TEXT_OPTIONS_NONE);
                }
            }
            rt.EndDraw(None, None).is_ok()
        }
    }
}
