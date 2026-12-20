//! "Show me" on Windows: the brain's arrows, circles, boxes and notes drawn
//! over the screen (core `draw.rs` parses them into global coordinates).
//!
//! Like the aim ring (ring.rs): one layered popup that is click-through
//! (WS_EX_TRANSPARENT), never activated, not on the taskbar, above
//! everything and left out of screen captures (WDA_EXCLUDEFROMCAPTURE), so
//! the model never reads its own drawings and the pointer stays the user's.
//! The only things that take a click are the small × buttons, one per
//! mark: their own tiny windows (also left out of captures, never
//! activated). A × removes its mark; `clear` (the model's, the drawer's
//! Clear drawings, or the tray menu) removes all.

use std::sync::OnceLock;

use freefall_client_core::draw::{Board, DrawCmd, Mark, Shape, close_spot};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1RenderTarget,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_READING_DIRECTION_LEFT_TO_RIGHT, DWRITE_READING_DIRECTION_RIGHT_TO_LEFT,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_METRICS, DWRITE_WORD_WRAPPING_WRAP, DWriteCreateFactory, IDWriteFactory,
    IDWriteTextLayout,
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
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetSystemMetrics, GetWindowLongPtrW, HWND_TOPMOST,
    IDC_HAND, LoadCursorW, MA_NOACTIVATE, RegisterClassW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SW_HIDE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetWindowDisplayAffinity,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, ULW_ALPHA, UpdateLayeredWindow, WDA_EXCLUDEFROMCAPTURE, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_SETCURSOR, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{HSTRING, w};
use windows_numerics::Vector2;

/// The accent, #4F8CFF.
const ACCENT: u32 = 0x4F8CFFFF;
/// A note's widest line, in DIPs.
const NOTE_MAX_W: f64 = 320.0;
/// The × button's side, in DIPs.
const CLOSE: f64 = 22.0;

/// Where a × click goes (the app's event loop): the mark's key.
static ON_DISMISS: OnceLock<Box<dyn Fn(u64) + Send + Sync>> = OnceLock::new();

unsafe extern "system" fn canvas_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: the default handling for our own window.
    unsafe { DefWindowProcW(h, m, w, l) }
}

unsafe extern "system" fn close_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        // Clicking × never takes the focus from the user's app.
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_SETCURSOR => {
            // SAFETY: a system cursor.
            if let Ok(c) = unsafe { LoadCursorW(None, IDC_HAND) } {
                unsafe { windows::Win32::UI::WindowsAndMessaging::SetCursor(Some(c)) };
            }
            LRESULT(1)
        }
        WM_LBUTTONUP => {
            // SAFETY: our own window's user data: the mark's key.
            let key = unsafe { GetWindowLongPtrW(h, GWLP_USERDATA) } as u64;
            if let Some(f) = ON_DISMISS.get() {
                f(key);
            }
            LRESULT(0)
        }
        // SAFETY: the default handling for our own window.
        _ => unsafe { DefWindowProcW(h, m, wp, lp) },
    }
}

fn rgba(c: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((c >> 24) & 0xFF) as f32 / 255.0,
        g: ((c >> 16) & 0xFF) as f32 / 255.0,
        b: ((c >> 8) & 0xFF) as f32 / 255.0,
        a: (c & 0xFF) as f32 / 255.0 * a,
    }
}

fn is_rtl(text: &str) -> bool {
    text.chars()
        .find(|c| c.is_alphabetic())
        .is_some_and(|c| ('\u{0600}'..='\u{06ff}').contains(&c))
}

/// A note's laid-out text and its box (global pixels).
struct Laid {
    layout: IDWriteTextLayout,
    rect: [f64; 4],
    card: bool,
}

pub struct Guide {
    canvas: HWND,
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    pub board: Board,
    closes: Vec<(u64, HWND)>,
    scale: f64,
}

/// The monitor's scale (DPI / 96) and work area at a point.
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

impl Guide {
    /// None when Windows refuses the window or Direct2D (the app works without drawings).
    /// `on_dismiss` gets the key of a mark whose × was clicked (called on the UI thread).
    pub fn new(on_dismiss: Box<dyn Fn(u64) + Send + Sync>) -> Option<Guide> {
        let _ = ON_DISMISS.set(on_dismiss);
        // SAFETY: registers classes and creates a hidden popup owned by this
        // thread; the factories are plain COM objects used on this thread.
        unsafe {
            let module = GetModuleHandleW(None).ok()?;
            let class = w!("QudraGuideCanvas");
            let _ = RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(canvas_proc),
                hInstance: module.into(),
                lpszClassName: class,
                ..Default::default()
            });
            let _ = RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(close_proc),
                hInstance: module.into(),
                lpszClassName: w!("QudraGuideClose"),
                ..Default::default()
            });
            let canvas = CreateWindowExW(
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
            // Never in a screenshot the model gets: it never reads its own drawings.
            let _ = SetWindowDisplayAffinity(canvas, WDA_EXCLUDEFROMCAPTURE);
            Some(Guide {
                canvas,
                d2d: D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok()?,
                dwrite: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?,
                board: Board::default(),
                closes: Vec::new(),
                scale: 1.0,
            })
        }
    }

    pub fn apply(&mut self, cmd: DrawCmd, now_ms: u64) {
        self.board.apply(cmd, now_ms);
        self.redraw();
    }

    /// A × was clicked: the mark goes. Its id, when it had one (for the brain).
    pub fn dismiss(&mut self, key: u64) -> Option<Option<String>> {
        let id = self.board.dismiss(key);
        if id.is_some() {
            self.redraw();
        }
        id
    }

    pub fn tick(&mut self, now_ms: u64) {
        if self.board.tick(now_ms) {
            self.redraw();
        }
    }

    pub fn has_marks(&self) -> bool {
        !self.board.marks.is_empty()
    }

    fn text_layout(&self, text: &str, size: f64, bold: bool, max_w: f64, center: bool) -> Option<IDWriteTextLayout> {
        let rtl = is_rtl(text);
        // SAFETY: DirectWrite objects owned by this thread.
        unsafe {
            let format = self
                .dwrite
                .CreateTextFormat(
                    &HSTRING::from("Segoe UI Variable Text"),
                    None,
                    if bold {
                        DWRITE_FONT_WEIGHT_SEMI_BOLD
                    } else {
                        DWRITE_FONT_WEIGHT_MEDIUM
                    },
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    (size * self.scale) as f32,
                    &HSTRING::from(if rtl { "ar" } else { "en-us" }),
                )
                .ok()?;
            let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
            let _ = format.SetReadingDirection(if rtl {
                DWRITE_READING_DIRECTION_RIGHT_TO_LEFT
            } else {
                DWRITE_READING_DIRECTION_LEFT_TO_RIGHT
            });
            if center {
                let _ = format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            }
            let wide: Vec<u16> = text.encode_utf16().collect();
            let layout = self
                .dwrite
                .CreateTextLayout(&wide, &format, (max_w * self.scale) as f32, (600.0 * self.scale) as f32)
                .ok()?;
            let mut m = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut m).ok()?;
            if !center {
                let _ = layout.SetMaxWidth(m.widthIncludingTrailingWhitespace.max(1.0));
            }
            Some(layout)
        }
    }

    fn size_of(layout: &IDWriteTextLayout) -> (f64, f64) {
        let mut m = DWRITE_TEXT_METRICS::default();
        // SAFETY: reads metrics of our own layout.
        let _ = unsafe { layout.GetMetrics(&mut m) };
        (f64::from(m.widthIncludingTrailingWhitespace), f64::from(m.height))
    }

    /// Each mark's text, laid out next to its shape (global pixels).
    fn lay_out(&self, mark: &Mark, work: [f64; 4]) -> Option<Laid> {
        let text = mark.text.as_deref()?;
        let k = self.scale;
        let card = matches!(mark.shape, Shape::Note { card: true, .. });
        let layout = self.text_layout(text, if card { 14.0 } else { 13.0 }, !card, NOTE_MAX_W, false)?;
        let (tw, th) = Guide::size_of(&layout);
        let pad = if card { 14.0 * k } else { 9.0 * k };
        let (w, h) = (tw + pad * 2.0, th + pad * 1.4);
        let (x, y) = match &mark.shape {
            Shape::Note { at: Some(p), .. } => *p,
            // An answer card without a place: the top right of the screen.
            Shape::Note { at: None, .. } => (work[2] - w - 24.0 * k, work[1] + 24.0 * k),
            Shape::Circle { x, y, r } => (x - w / 2.0, y + r + 8.0 * k),
            Shape::Box { x, y, w: bw, h: bh } | Shape::Ellipse { x, y, w: bw, h: bh } => {
                (x + bw / 2.0 - w / 2.0, y + bh + 8.0 * k)
            }
            // A pointing arrow's note sits at its tail.
            Shape::Arrow { x1, y1, x2, y2, .. } => {
                let (dx, dy) = (x1 - x2, y1 - y2);
                (
                    if dx >= 0.0 { *x1 + 6.0 * k } else { x1 - w - 6.0 * k },
                    if dy >= 0.0 { *y1 + 4.0 * k } else { y1 - h - 4.0 * k },
                )
            }
            Shape::Step { x, y, .. } | Shape::Point { x, y } => (x + 18.0 * k, y - h / 2.0),
            Shape::Poly { pts, .. } => pts.last().map(|p| (p.0 + 8.0 * k, p.1)).unwrap_or_default(),
        };
        // Kept on the screen.
        let x = x.clamp(work[0] + 4.0, (work[2] - w - 4.0).max(work[0]));
        let y = y.clamp(work[1] + 4.0, (work[3] - h - 4.0).max(work[1]));
        Some(Laid {
            layout,
            rect: [x, y, w, h],
            card,
        })
    }

    /// Bounds of everything drawn (global pixels), with room for glow and ×.
    fn bounds(&self, laid: &[(Option<Laid>, &Mark)]) -> Option<[f64; 4]> {
        let k = self.scale;
        let mut b: Option<[f64; 4]> = None;
        let mut add = |x0: f64, y0: f64, x1: f64, y1: f64| {
            b = Some(match b {
                None => [x0, y0, x1, y1],
                Some(o) => [o[0].min(x0), o[1].min(y0), o[2].max(x1), o[3].max(y1)],
            });
        };
        for (l, m) in laid {
            match &m.shape {
                Shape::Box { x, y, w, h } | Shape::Ellipse { x, y, w, h } => add(*x, *y, x + w, y + h),
                Shape::Circle { x, y, r } => add(x - r, y - r, x + r, y + r),
                Shape::Arrow { x1, y1, x2, y2, .. } => add(x1.min(*x2), y1.min(*y2), x1.max(*x2), y1.max(*y2)),
                Shape::Poly { pts, .. } => {
                    for p in pts {
                        add(p.0, p.1, p.0, p.1);
                    }
                }
                Shape::Step { x, y, .. } | Shape::Point { x, y } => {
                    add(x - 16.0 * k, y - 16.0 * k, x + 16.0 * k, y + 16.0 * k)
                }
                Shape::Note { .. } => {}
            }
            if let Some(l) = l {
                add(l.rect[0], l.rect[1], l.rect[0] + l.rect[2], l.rect[1] + l.rect[3]);
            }
        }
        let m = 24.0 * k;
        b.map(|b| [b[0] - m, b[1] - m, b[2] + m, b[3] + m])
    }

    /// Draw every mark again and put the × buttons next to them.
    fn redraw(&mut self) {
        // Old × buttons go; new ones match the marks now on the board.
        for (_, h) in self.closes.drain(..) {
            // SAFETY: our own windows.
            unsafe {
                let _ = DestroyWindow(h);
            }
        }
        if self.board.marks.is_empty() {
            // SAFETY: our own window.
            unsafe {
                let _ = ShowWindow(self.canvas, SW_HIDE);
            }
            return;
        }
        let first = close_spot(&self.board.marks[0].1.shape);
        let (scale, work) = monitor_at(first.0 as i32, first.1 as i32);
        self.scale = scale;
        let marks: Vec<(u64, Mark)> = self.board.marks.iter().map(|(k, m, _)| (*k, m.clone())).collect();
        let laid: Vec<(Option<Laid>, &Mark)> = marks.iter().map(|(_, m)| (self.lay_out(m, work), m)).collect();
        let Some(b) = self.bounds(&laid) else { return };
        // Clipped to the whole desktop (every monitor).
        // SAFETY: plain queries.
        let (vx, vy, vw, vh) = unsafe {
            (
                f64::from(GetSystemMetrics(SM_XVIRTUALSCREEN)),
                f64::from(GetSystemMetrics(SM_YVIRTUALSCREEN)),
                f64::from(GetSystemMetrics(SM_CXVIRTUALSCREEN)),
                f64::from(GetSystemMetrics(SM_CYVIRTUALSCREEN)),
            )
        };
        let x0 = b[0].max(vx).floor();
        let y0 = b[1].max(vy).floor();
        let x1 = b[2].min(vx + vw).ceil();
        let y1 = b[3].min(vy + vh).ceil();
        let (w, h) = ((x1 - x0) as i32, (y1 - y0) as i32);
        if w <= 0 || h <= 0 {
            return;
        }
        self.blit(x0, y0, w, h, &laid);
        for (i, (key, m)) in marks.iter().enumerate() {
            let spot = match &laid[i].0 {
                // A note's × sits on its own top-right corner.
                Some(l) if matches!(m.shape, Shape::Note { .. }) => (l.rect[0] + l.rect[2], l.rect[1]),
                _ => close_spot(&m.shape),
            };
            self.add_close(*key, spot);
        }
    }

    fn blit(&self, x0: f64, y0: f64, w: i32, h: i32, laid: &[(Option<Laid>, &Mark)]) {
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
            if let Ok(bmp) = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
                && !bits.is_null()
            {
                let old = SelectObject(mem, HGDIOBJ(bmp.0));
                if self.paint(mem, w, h, (x0, y0), laid) {
                    let blend = BLENDFUNCTION {
                        BlendOp: AC_SRC_OVER as u8,
                        BlendFlags: 0,
                        SourceConstantAlpha: 255,
                        AlphaFormat: AC_SRC_ALPHA as u8,
                    };
                    let _ = UpdateLayeredWindow(
                        self.canvas,
                        Some(screen),
                        Some(&POINT {
                            x: x0 as i32,
                            y: y0 as i32,
                        }),
                        Some(&SIZE { cx: w, cy: h }),
                        Some(mem),
                        Some(&POINT { x: 0, y: 0 }),
                        COLORREF(0),
                        Some(&blend),
                        ULW_ALPHA,
                    );
                    let _ = SetWindowPos(
                        self.canvas,
                        Some(HWND_TOPMOST),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                }
                SelectObject(mem, old);
                let _ = DeleteObject(HGDIOBJ(bmp.0));
            }
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
        }
    }

    fn paint(&self, dc: HDC, w: i32, h: i32, origin: (f64, f64), laid: &[(Option<Laid>, &Mark)]) -> bool {
        let k = self.scale as f32;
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
        let p = |x: f64, y: f64| Vector2 {
            X: (x - origin.0) as f32,
            Y: (y - origin.1) as f32,
        };
        // SAFETY: the caller selected a w*h bitmap into `dc`; the render
        // target and brushes live only for this frame.
        unsafe {
            let Ok(rt) = self.d2d.CreateDCRenderTarget(&props) else {
                return false;
            };
            let rt: ID2D1DCRenderTarget = rt;
            if rt
                .BindDC(
                    dc,
                    &RECT {
                        left: 0,
                        top: 0,
                        right: w,
                        bottom: h,
                    },
                )
                .is_err()
            {
                return false;
            }
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            rt.BeginDraw();
            rt.Clear(Some(&rgba(0, 0.0)));
            let base: &ID2D1RenderTarget = &rt;
            for (l, m) in laid {
                let c = m.color.unwrap_or(ACCENT);
                let line = 3.0 * k;
                // Glow, then the line: easy to see on light and dark screens.
                let strokes = [(line + 8.0 * k, 0.12), (line + 4.0 * k, 0.25), (line, 1.0)];
                let brush = |a: f32| base.CreateSolidColorBrush(&rgba(c, a), None).ok();
                match &m.shape {
                    Shape::Circle { x, y, r } => {
                        let e = D2D1_ELLIPSE {
                            point: p(*x, *y),
                            radiusX: *r as f32,
                            radiusY: *r as f32,
                        };
                        for (sw, a) in strokes {
                            if let Some(b) = brush(a) {
                                base.DrawEllipse(&e, &b, sw, None);
                            }
                        }
                    }
                    Shape::Ellipse { x, y, w: ew, h: eh } => {
                        let e = D2D1_ELLIPSE {
                            point: p(x + ew / 2.0, y + eh / 2.0),
                            radiusX: (*ew / 2.0) as f32,
                            radiusY: (*eh / 2.0) as f32,
                        };
                        for (sw, a) in strokes {
                            if let Some(b) = brush(a) {
                                base.DrawEllipse(&e, &b, sw, None);
                            }
                        }
                    }
                    Shape::Box { x, y, w: bw, h: bh } => {
                        let a = p(*x, *y);
                        let rr = D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F {
                                left: a.X,
                                top: a.Y,
                                right: a.X + *bw as f32,
                                bottom: a.Y + *bh as f32,
                            },
                            radiusX: 6.0 * k,
                            radiusY: 6.0 * k,
                        };
                        if let Some(b) = brush(0.08) {
                            base.FillRoundedRectangle(&rr, &b);
                        }
                        for (sw, a) in strokes {
                            if let Some(b) = brush(a) {
                                base.DrawRoundedRectangle(&rr, &b, sw, None);
                            }
                        }
                    }
                    Shape::Arrow { x1, y1, x2, y2, head } => {
                        let (a, b2) = (p(*x1, *y1), p(*x2, *y2));
                        for (sw, al) in strokes {
                            if let Some(b) = brush(al) {
                                base.DrawLine(a, b2, &b, sw, None);
                                if *head {
                                    let (dx, dy) = (b2.X - a.X, b2.Y - a.Y);
                                    let len = (dx * dx + dy * dy).sqrt().max(1.0);
                                    let (ux, uy) = (dx / len, dy / len);
                                    let s = 14.0 * k;
                                    for side in [-1.0f32, 1.0] {
                                        let tip = Vector2 {
                                            X: b2.X - ux * s - side * uy * s * 0.6,
                                            Y: b2.Y - uy * s + side * ux * s * 0.6,
                                        };
                                        base.DrawLine(b2, tip, &b, sw, None);
                                    }
                                }
                            }
                        }
                    }
                    Shape::Poly { pts, wide } => {
                        let (sw, a) = if *wide { (14.0 * k, 0.35) } else { (line, 1.0) };
                        if let Some(b) = brush(a) {
                            for pair in pts.windows(2) {
                                base.DrawLine(p(pair[0].0, pair[0].1), p(pair[1].0, pair[1].1), &b, sw, None);
                            }
                        }
                    }
                    Shape::Step { n, x, y } => {
                        let e = D2D1_ELLIPSE {
                            point: p(*x, *y),
                            radiusX: 13.0 * k,
                            radiusY: 13.0 * k,
                        };
                        if let Some(b) = brush(1.0) {
                            base.FillEllipse(&e, &b);
                        }
                        if let (Some(t), Ok(white)) = (
                            self.text_layout(&n.to_string(), 12.0, true, 26.0, true),
                            base.CreateSolidColorBrush(&rgba(0xFFFFFFFF, 1.0), None),
                        ) {
                            let (_, th) = Guide::size_of(&t);
                            let o = p(*x - 13.0 * f64::from(k), *y - th / 2.0);
                            base.DrawTextLayout(o, &t, &white, D2D1_DRAW_TEXT_OPTIONS_NONE);
                        }
                    }
                    Shape::Point { x, y } => {
                        // A solid dot inside a soft ring: "here".
                        let c0 = p(*x, *y);
                        let ring = D2D1_ELLIPSE {
                            point: c0,
                            radiusX: 14.0 * k,
                            radiusY: 14.0 * k,
                        };
                        if let Some(b) = brush(0.22) {
                            base.FillEllipse(&ring, &b);
                        }
                        if let Some(b) = brush(0.9) {
                            base.DrawEllipse(&ring, &b, 2.0 * k, None);
                        }
                        let dot = D2D1_ELLIPSE {
                            point: c0,
                            radiusX: 5.0 * k,
                            radiusY: 5.0 * k,
                        };
                        if let Some(b) = brush(1.0) {
                            base.FillEllipse(&dot, &b);
                        }
                    }
                    Shape::Note { .. } => {}
                }
                if let Some(l) = l {
                    let a = p(l.rect[0], l.rect[1]);
                    let rr = D2D_RECT_F {
                        left: a.X,
                        top: a.Y,
                        right: a.X + l.rect[2] as f32,
                        bottom: a.Y + l.rect[3] as f32,
                    };
                    let radius = if l.card { 12.0 } else { 8.0 } * k;
                    let r = D2D1_ROUNDED_RECT {
                        rect: rr,
                        radiusX: radius,
                        radiusY: radius,
                    };
                    if let Ok(bg) = base.CreateSolidColorBrush(&rgba(0x16181DFF, 0.94), None) {
                        base.FillRoundedRectangle(&r, &bg);
                    }
                    if let Some(edge) = brush(0.7) {
                        base.DrawRoundedRectangle(&r, &edge, 1.2 * k, None);
                    }
                    if let Ok(ink) = base.CreateSolidColorBrush(&rgba(0xFFFFFFFF, 1.0), None) {
                        let pad = if l.card { 14.0 } else { 9.0 } * k;
                        let o = Vector2 {
                            X: a.X + pad,
                            Y: a.Y + pad * 0.7,
                        };
                        base.DrawTextLayout(o, &l.layout, &ink, D2D1_DRAW_TEXT_OPTIONS_NONE);
                    }
                }
            }
            rt.EndDraw(None, None).is_ok()
        }
    }

    /// One × button for the mark `key`, centred on `spot`.
    fn add_close(&mut self, key: u64, spot: (f64, f64)) {
        let side = (CLOSE * self.scale).round() as i32;
        let (x, y) = (spot.0 as i32 - side / 2, spot.1 as i32 - side / 2);
        // SAFETY: a small popup of our own class; its user data is the key.
        unsafe {
            let Ok(module) = GetModuleHandleW(None) else { return };
            let Ok(h) = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                w!("QudraGuideClose"),
                w!("Dismiss"),
                WS_POPUP,
                x,
                y,
                side,
                side,
                None,
                None,
                Some(module.into()),
                None,
            ) else {
                return;
            };
            let _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
            SetWindowLongPtrW(h, GWLP_USERDATA, key as isize);
            self.paint_close(h, x, y, side);
            self.closes.push((key, h));
        }
    }

    fn paint_close(&self, hwnd: HWND, x: i32, y: i32, side: i32) {
        let k = self.scale as f32;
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
        // SAFETY: as in `blit`, for a side x side bitmap.
        unsafe {
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: side,
                    biHeight: -side,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            if let Ok(bmp) = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
                && !bits.is_null()
            {
                let old = SelectObject(mem, HGDIOBJ(bmp.0));
                if let Ok(rt) = self.d2d.CreateDCRenderTarget(&props) {
                    let rt: ID2D1DCRenderTarget = rt;
                    if rt
                        .BindDC(
                            mem,
                            &RECT {
                                left: 0,
                                top: 0,
                                right: side,
                                bottom: side,
                            },
                        )
                        .is_ok()
                    {
                        rt.BeginDraw();
                        rt.Clear(Some(&rgba(0, 0.0)));
                        let c = side as f32 / 2.0;
                        let e = D2D1_ELLIPSE {
                            point: Vector2 { X: c, Y: c },
                            radiusX: c - 1.0,
                            radiusY: c - 1.0,
                        };
                        if let Ok(bg) = rt.CreateSolidColorBrush(&rgba(0x1C1E24FF, 0.96), None) {
                            rt.FillEllipse(&e, &bg);
                        }
                        if let Ok(edge) = rt.CreateSolidColorBrush(&rgba(0xFFFFFFFF, 0.35), None) {
                            rt.DrawEllipse(&e, &edge, k, None);
                        }
                        if let Ok(ink) = rt.CreateSolidColorBrush(&rgba(0xFFFFFFFF, 1.0), None) {
                            let d = c * 0.42;
                            rt.DrawLine(
                                Vector2 { X: c - d, Y: c - d },
                                Vector2 { X: c + d, Y: c + d },
                                &ink,
                                1.8 * k,
                                None,
                            );
                            rt.DrawLine(
                                Vector2 { X: c + d, Y: c - d },
                                Vector2 { X: c - d, Y: c + d },
                                &ink,
                                1.8 * k,
                                None,
                            );
                        }
                        let _ = rt.EndDraw(None, None);
                    }
                }
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let _ = UpdateLayeredWindow(
                    hwnd,
                    Some(screen),
                    Some(&POINT { x, y }),
                    Some(&SIZE { cx: side, cy: side }),
                    Some(mem),
                    Some(&POINT { x: 0, y: 0 }),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                );
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
                SelectObject(mem, old);
                let _ = DeleteObject(HGDIOBJ(bmp.0));
            }
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
        }
    }
}
