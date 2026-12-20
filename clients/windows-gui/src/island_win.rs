//! The Island and the command bar's windows (Windows only).
//!
//! The island is drawn natively: a per-pixel-alpha layered window
//! (UpdateLayeredWindow) painted with Direct2D and DirectWrite, so it shows
//! at launch with anti-aliased edges and depends on no web page. It follows
//! the Windows theme (dark, light, high contrast), sets Arabic in IBM Plex
//! Sans Arabic, changes shape on a spring, and exposes a UI Automation tree
//! (`island_uia.rs`). It never takes focus except on the keyboard path for
//! a question (the hotkey while a question is open), it is left out of
//! screen captures, and idle it lets clicks through except on its mark.
//! What it shows comes from `island_model.rs`; this file draws it, places
//! it and reports input.
//!
//! The command bar is a WebView2 page (`ui/island.html`) in an ordinary
//! window with Windows 11's rounded corners and Acrylic behind it, shown on
//! the hotkey on the monitor that holds the cursor.

use std::sync::OnceLock;
use std::time::Instant;

use tao::dpi::LogicalSize;
use tao::event_loop::EventLoop;
use tao::platform::windows::WindowExtWindows;
use tao::window::{Window, WindowBuilder};
use windows::Win32::Foundation::{COLORREF, CloseHandle, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_F, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL,
    D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
    D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE, D2D1CreateFactory, ID2D1DCRenderTarget,
    ID2D1Factory, ID2D1PathGeometry, ID2D1RenderTarget,
};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_CONTAINER_TYPE_WOFF2, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_FEATURE,
    DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL,
    DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_READING_DIRECTION_LEFT_TO_RIGHT, DWRITE_READING_DIRECTION_RIGHT_TO_LEFT,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_METRICS, DWRITE_TEXT_RANGE,
    DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER, DWRITE_UNICODE_RANGE, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWRITE_WORD_WRAPPING_WRAP, DWriteCreateFactory, IDWriteFactory, IDWriteFactory2, IDWriteFactory5,
    IDWriteFontCollection, IDWriteFontFallback, IDWriteTextLayout, IDWriteTextLayout2,
};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW, HDC, HGDIOBJ, HMONITOR,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MONITORINFOEXW, MonitorFromPoint,
    MonitorFromWindow, ReleaseDC, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::{
    QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWL_EXSTYLE, GetCursorPos, GetForegroundWindow, GetWindowLongPtrW,
    GetWindowThreadProcessId, HWND_TOPMOST, IsWindow, IsWindowVisible, IsZoomed, KillTimer, RegisterClassW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetForegroundWindow, SetTimer, SetWindowDisplayAffinity,
    SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, ULW_ALPHA, UpdateLayeredWindow,
    WDA_EXCLUDEFROMCAPTURE, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_GETOBJECT, WM_KEYDOWN, WM_LBUTTONUP, WM_SETTINGCHANGE,
    WM_THEMECHANGED, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{HSTRING, Interface, PCWSTR, PWSTR, w};
use windows_numerics::{Matrix3x2, Vector2};
use wry::{WebContext, WebView, WebViewBuilder};

use crate::backdrop::{self, Kind};
use crate::island_model::{self, Btn, Ink, Item, Key, Measure, Model, Scene, Style};
use crate::island_uia::{self, Part, Snap};
use crate::msg::{self, ToUi};
use crate::pill::{Edge, Slot};
use crate::tokens::{self, Palette, Theme};

/// Room around the pill for its shadow, in DIP (clicks pass through it).
const MARGIN: f32 = 8.0;
/// Gap between the work area's top and the pill, in DIP. On the top edge it
/// is also the window's top margin, so the window never starts above the
/// work area (the shadow needs 4.5 DIP above the pill).
const TOP_GAP: f32 = 6.0;
/// The gap at the bottom edge (Drive moved the island away): clear of the taskbar.
const BOTTOM_GAP: f32 = 24.0;
/// A maximized browser's tab strip: the island sits below it.
const TAB_STRIP: f32 = 44.0;
/// The pointer rests this long on the idle mark before it opens.
const HOVER_MS: u128 = 150;
/// Input ticks (hover, the browser in front, timers, the turning ring).
const TICK_MS: u32 = 100;
/// Animation frames while the shape moves or content fades in.
const FRAME_MS: u32 = 16;
const TICK_TIMER: usize = 1;
const FRAME_TIMER: usize = 2;

/// What the window reports to the app.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Input {
    Tick,
    Frame,
    Click(i32, i32),
    Key(u32),
    /// Monitors, scale, work area or theme changed: look and place again.
    Layout,
    /// A UI Automation client invoked (true) or focused (false) a button.
    Uia(Btn, bool),
}

/// What the app does after input.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Answer(u64, &'static str),
    Stop,
    OpenDrawer,
    /// The waiting card: Keep waiting (true) or Cancel (false).
    Wait(bool),
    /// Live on: the drawer asks Drive's question first.
    LiveStart,
    /// Live's microphone: muted (true) or not.
    LiveMute(bool),
}

static SINK: OnceLock<Box<dyn Fn(Input) + Send + Sync>> = OnceLock::new();

fn send(i: Input) {
    if let Some(s) = SINK.get() {
        s(i);
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_TIMER => send(if wp.0 == FRAME_TIMER { Input::Frame } else { Input::Tick }),
        WM_LBUTTONUP => {
            let x = (lp.0 & 0xffff) as i16 as i32;
            let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
            send(Input::Click(x, y));
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            send(Input::Key(wp.0 as u32));
            return LRESULT(0);
        }
        WM_GETOBJECT => {
            if let Some(r) = island_uia::get_object(h, wp, lp) {
                return r;
            }
        }
        WM_DPICHANGED | WM_DISPLAYCHANGE | WM_SETTINGCHANGE | WM_THEMECHANGED => send(Input::Layout),
        _ => {}
    }
    // SAFETY: the default handling for our own window.
    unsafe { DefWindowProcW(h, m, wp, lp) }
}

fn color((hex, alpha): (u32, f32), a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((hex >> 16) & 0xff) as f32 / 255.0,
        g: ((hex >> 8) & 0xff) as f32 / 255.0,
        b: (hex & 0xff) as f32 / 255.0,
        a: alpha * a,
    }
}

/// DirectWrite text for measuring and drawing, with Arabic in IBM Plex
/// Sans Arabic (a font fallback) and everything else in Segoe UI Variable.
struct Type {
    dwrite: IDWriteFactory,
    family: HSTRING,
    fallback: Option<IDWriteFontFallback>,
}

/// Load the embedded Plex WOFF2 files into a font collection and build a
/// fallback that sends Arabic to it and the rest to the system's choice.
fn plex_fallback(dwrite: &IDWriteFactory) -> Result<IDWriteFontFallback, String> {
    // SAFETY: COM calls on factories owned by this thread; each unpacked
    // stream is read whole and copied (owner None) before it is released.
    unsafe {
        let f5: IDWriteFactory5 = dwrite.cast().map_err(|e| format!("IDWriteFactory5: {}", e.message()))?;
        let loader = f5.CreateInMemoryFontFileLoader().map_err(|e| e.message())?;
        f5.RegisterFontFileLoader(&loader).map_err(|e| e.message())?;
        let builder = f5.CreateFontSetBuilder().map_err(|e| e.message())?;
        for (_, woff2) in crate::fonts::FILES {
            let stream = f5
                .UnpackFontFile(DWRITE_CONTAINER_TYPE_WOFF2, woff2.as_ptr().cast(), woff2.len() as u32)
                .map_err(|e| format!("unpack WOFF2: {}", e.message()))?;
            let size = stream.GetFileSize().map_err(|e| e.message())?;
            let mut start: *mut core::ffi::c_void = std::ptr::null_mut();
            let mut ctx: *mut core::ffi::c_void = std::ptr::null_mut();
            stream
                .ReadFileFragment(&mut start, 0, size, &mut ctx)
                .map_err(|e| e.message())?;
            let file = loader.CreateInMemoryFontFileReference(&f5, start, size as u32, None);
            stream.ReleaseFileFragment(ctx);
            builder
                .AddFontFile(&file.map_err(|e| e.message())?)
                .map_err(|e| e.message())?;
        }
        let set = builder.CreateFontSet().map_err(|e| e.message())?;
        let collection: IDWriteFontCollection = f5
            .CreateFontCollectionFromFontSet(&set)
            .map_err(|e| e.message())?
            .cast()
            .map_err(|e| e.message())?;
        let f2: IDWriteFactory2 = dwrite.cast().map_err(|e| e.message())?;
        let fb = f2.CreateFontFallbackBuilder().map_err(|e| e.message())?;
        let ranges: Vec<DWRITE_UNICODE_RANGE> = crate::fonts::ARABIC
            .iter()
            .map(|(first, last)| DWRITE_UNICODE_RANGE {
                first: *first,
                last: *last,
            })
            .collect();
        let name = HSTRING::from(crate::fonts::FAMILY);
        let names = [name.as_ptr()];
        fb.AddMapping(&ranges, &names, &collection, PCWSTR::null(), PCWSTR::null(), 1.0)
            .map_err(|e| e.message())?;
        if let Ok(system) = f2.GetSystemFontFallback() {
            let _ = fb.AddMappings(&system);
        }
        fb.CreateFontFallback().map_err(|e| e.message())
    }
}

impl Type {
    #[allow(clippy::too_many_arguments)]
    fn layout(
        &self,
        s: &str,
        size: f32,
        bold: bool,
        max_w: f32,
        max_h: f32,
        wrap: bool,
        center: bool,
    ) -> Option<IDWriteTextLayout> {
        // SAFETY: DirectWrite objects owned by this thread.
        unsafe {
            let rtl = island_model::rtl(s);
            let format = self
                .dwrite
                .CreateTextFormat(
                    &self.family,
                    None,
                    if bold {
                        DWRITE_FONT_WEIGHT_MEDIUM
                    } else {
                        DWRITE_FONT_WEIGHT_NORMAL
                    },
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    &HSTRING::from(if rtl { "ar" } else { "en-us" }),
                )
                .ok()?;
            let _ = format.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            });
            let _ = format.SetReadingDirection(if rtl {
                DWRITE_READING_DIRECTION_RIGHT_TO_LEFT
            } else {
                DWRITE_READING_DIRECTION_LEFT_TO_RIGHT
            });
            let _ = format.SetTextAlignment(if center {
                DWRITE_TEXT_ALIGNMENT_CENTER
            } else {
                DWRITE_TEXT_ALIGNMENT_LEADING
            });
            let _ = format.SetParagraphAlignment(if center {
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER
            } else {
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR
            });
            if let Ok(sign) = self.dwrite.CreateEllipsisTrimmingSign(&format) {
                let trim = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    delimiter: 0,
                    delimiterCount: 0,
                };
                let _ = format.SetTrimming(&trim, &sign);
            }
            let wide: Vec<u16> = s.encode_utf16().collect();
            let layout = self.dwrite.CreateTextLayout(&wide, &format, max_w, max_h).ok()?;
            if let Some(fb) = &self.fallback
                && let Ok(l2) = layout.cast::<IDWriteTextLayout2>()
            {
                let _ = l2.SetFontFallback(fb);
            }
            Some(layout)
        }
    }
}

impl Measure for Type {
    fn text(&self, s: &str, size: f32, bold: bool, max_w: Option<f32>) -> (f32, f32) {
        let Some(l) = self.layout(s, size, bold, max_w.unwrap_or(4096.0), 4096.0, max_w.is_some(), false) else {
            return (s.chars().count() as f32 * size * 0.55, size * 1.4);
        };
        let mut m = DWRITE_TEXT_METRICS::default();
        // SAFETY: fills the metrics of a live layout.
        if unsafe { l.GetMetrics(&mut m) }.is_err() {
            return (s.chars().count() as f32 * size * 0.55, size * 1.4);
        }
        (m.widthIncludingTrailingWhitespace.ceil(), m.height.ceil())
    }
}

/// The family to draw with: Segoe UI Variable on Windows 11, else Segoe UI.
fn family(dwrite: &IDWriteFactory) -> HSTRING {
    // SAFETY: a lookup in the system font collection.
    unsafe {
        let mut fonts = None;
        if dwrite.GetSystemFontCollection(&mut fonts, false).is_ok()
            && let Some(fonts) = fonts
        {
            let mut index = 0u32;
            let mut found = windows::core::BOOL(0);
            if fonts
                .FindFamilyName(w!("Segoe UI Variable Text"), &mut index, &mut found)
                .is_ok()
                && found.as_bool()
            {
                return HSTRING::from("Segoe UI Variable Text");
            }
        }
    }
    HSTRING::from("Segoe UI")
}

/// Where the island stands on screen.
#[derive(Debug, Clone, PartialEq)]
struct Placed {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    scale: f32,
    monitor: String,
    /// The window's margin above the pill, in DIP.
    top: f32,
}

fn monitor_info(m: HMONITOR) -> (RECT, f32, String) {
    // SAFETY: plain queries into local structs.
    unsafe {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        let ok = GetMonitorInfoW(m, (&mut info as *mut MONITORINFOEXW).cast::<MONITORINFO>()).as_bool();
        let work = if ok {
            info.monitorInfo.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            }
        };
        let end = info
            .szDevice
            .iter()
            .position(|c| *c == 0)
            .unwrap_or(info.szDevice.len());
        let name = String::from_utf16_lossy(&info.szDevice[..end]);
        let (mut dx, mut dy) = (96u32, 96u32);
        let scale = if GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dx > 0 {
            dx as f32 / 96.0
        } else {
            1.0
        };
        (work, scale, name)
    }
}

fn primary() -> HMONITOR {
    // SAFETY: a plain query; the primary monitor holds (0, 0).
    unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) }
}

/// Windows asks for quiet: a full-screen game or video, a presentation, or
/// "busy" (a full-screen app in front).
pub fn quiet_time() -> bool {
    // SAFETY: a plain query.
    match unsafe { SHQueryUserNotificationState() } {
        Ok(s) => s == QUNS_BUSY || s == QUNS_RUNNING_D3D_FULL_SCREEN || s == QUNS_PRESENTATION_MODE,
        Err(_) => false,
    }
}

/// The lowercase program name of the window's process ("chrome").
fn process_name(h: HWND) -> Option<String> {
    // SAFETY: reads the process id, opens it for a name query only, closes it.
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(p);
        if !ok {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        let file = path.rsplit(['\\', '/']).next()?.to_lowercase();
        Some(file.trim_end_matches(".exe").to_string())
    }
}

fn set_ex(h: HWND, bits: isize, on: bool) {
    // SAFETY: our own window; only these extended-style bits change.
    unsafe {
        let style = GetWindowLongPtrW(h, GWL_EXSTYLE);
        let next = if on { style | bits } else { style & !bits };
        if next != style {
            SetWindowLongPtrW(h, GWL_EXSTYLE, next);
        }
    }
}

/// The shape on its spring: width, height and radius, with velocities.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Shape {
    w: (f32, f32),
    h: (f32, f32),
    r: (f32, f32),
}

impl Shape {
    fn at(w: f32, h: f32, r: f32) -> Shape {
        Shape {
            w: (w, 0.0),
            h: (h, 0.0),
            r: (r, 0.0),
        }
    }

    fn step(&mut self, s: &Scene, dt: f32) {
        self.w = island_model::spring(self.w.0, self.w.1, s.w, dt);
        self.h = island_model::spring(self.h.0, self.h.1, s.h, dt);
        self.r = island_model::spring(self.r.0, self.r.1, s.r, dt);
    }

    fn settled(&self, s: &Scene) -> bool {
        island_model::settled(self.w.0, self.w.1, s.w)
            && island_model::settled(self.h.0, self.h.1, s.h)
            && island_model::settled(self.r.0, self.r.1, s.r)
    }
}

/// The native island.
pub struct NativeIsland {
    hwnd: HWND,
    d2d: ID2D1Factory,
    ty: Type,
    pub model: Model,
    pub edge: Edge,
    started: Instant,
    quiet: bool,
    nudge: bool,
    fg: (isize, bool),
    hover_since: Option<Instant>,
    /// The keyboard path is on: the window that had the keyboard before.
    focus_from: Option<isize>,
    focused: bool,
    placed: Option<Placed>,
    /// The scene being shown (the spring's target).
    target: Option<Scene>,
    /// What was last drawn: (scene, shape, content alpha).
    drawn: Option<(Scene, Shape, f32)>,
    shape: Option<Shape>,
    /// When the content last changed (for its fade-in).
    content_at: Instant,
    last_frame: Instant,
    animating: bool,
    logged: Option<Placed>,
    spin: f32,
    theme: Theme,
    palette: Palette,
    motion: bool,
}

fn create_window() -> Result<HWND, String> {
    // SAFETY: registers a class (once) and creates a hidden popup owned by
    // this thread, with a 100 ms timer.
    unsafe {
        let module = GetModuleHandleW(None).map_err(|e| e.message())?;
        let class = w!("FreefallIslandNative");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: module.into(),
            lpszClassName: class,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            class,
            w!("Freefall"),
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
        .map_err(|e| e.message())?;
        // Never in a screenshot the model gets.
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        SetTimer(Some(hwnd), TICK_TIMER, TICK_MS, None);
        Ok(hwnd)
    }
}

fn look() -> (Theme, Palette) {
    let theme = backdrop::theme();
    let sys = (theme == Theme::Contrast).then(backdrop::system);
    (theme, tokens::palette(theme, sys))
}

/// Same kind of content (so a changed step fades in, a ticking timer does not).
fn content_key(s: &Scene) -> (usize, Vec<std::mem::Discriminant<Item>>) {
    (s.items.len(), s.items.iter().map(std::mem::discriminant).collect())
}

impl NativeIsland {
    /// The island, created and not shown yet (`refresh` shows it).
    pub fn new(model: Model, sink: impl Fn(Input) + Send + Sync + 'static) -> Result<NativeIsland, String> {
        let _ = SINK.set(Box::new(sink));
        island_uia::set_sink(|b, invoke| send(Input::Uia(b, invoke)));
        // SAFETY: plain COM factories used on this thread.
        let (d2d, dwrite) = unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                .map_err(|e| format!("Direct2D: {}", e.message()))?;
            let dwrite: IDWriteFactory =
                DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).map_err(|e| format!("DirectWrite: {}", e.message()))?;
            (d2d, dwrite)
        };
        let family = family(&dwrite);
        let fallback = match plex_fallback(&dwrite) {
            Ok(f) => Some(f),
            Err(e) => {
                freefall_windows::diag::line(
                    "island",
                    &format!("IBM Plex Sans Arabic not loaded ({e}); Arabic uses Segoe UI"),
                );
                None
            }
        };
        let (theme, palette) = look();
        let motion = backdrop::animations_on();
        freefall_windows::diag::line(
            "island",
            &format!(
                "font {family}{}, theme {theme:?}, motion {}",
                if fallback.is_some() {
                    " + IBM Plex Sans Arabic"
                } else {
                    ""
                },
                if motion { "on" } else { "reduced" }
            ),
        );
        let hwnd = create_window()?;
        Ok(NativeIsland {
            hwnd,
            d2d,
            ty: Type {
                dwrite,
                family,
                fallback,
            },
            model,
            edge: Edge::Top,
            started: Instant::now(),
            quiet: false,
            nudge: false,
            fg: (0, false),
            hover_since: None,
            focus_from: None,
            focused: false,
            placed: None,
            target: None,
            drawn: None,
            shape: None,
            content_at: Instant::now(),
            last_frame: Instant::now(),
            animating: false,
            logged: None,
            spin: 0.0,
            theme,
            palette,
            motion,
        })
    }

    fn now(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn theme(&self) -> Theme {
        self.theme
    }

    /// The watchdog's question: is the island on screen as it should be?
    /// None: yes, or hidden on purpose; Some(why) when it is not.
    pub fn check(&self) -> Option<String> {
        let scene = self.model.scene(self.now(), self.spin, &self.ty);
        if scene.hidden || self.quiet {
            return None;
        }
        // SAFETY: plain queries on our own handle.
        let (alive, visible) = unsafe {
            (
                IsWindow(Some(self.hwnd)).as_bool(),
                IsWindowVisible(self.hwnd).as_bool(),
            )
        };
        match (&self.placed, alive, visible) {
            (_, false, _) => Some("the window is gone".into()),
            (None, _, _) => Some("never placed".into()),
            (_, _, false) => Some("not visible".into()),
            (Some(p), _, _) if p.w <= 0 || p.h <= 0 => Some(format!("empty size {}x{}", p.w, p.h)),
            _ => None,
        }
    }

    /// Make a new window (the watchdog's one retry).
    pub fn recreate(&mut self, slot: &Slot) -> Result<(), String> {
        // SAFETY: our own window.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
        self.hwnd = create_window()?;
        self.placed = None;
        self.drawn = None;
        self.logged = None;
        self.animating = false;
        self.refresh(slot);
        Ok(())
    }

    /// A message the pages get too.
    pub fn on(&mut self, m: &ToUi, slot: &Slot) {
        let asking = self.model.asking();
        let now = self.now();
        self.model.on(m, now);
        if asking.is_some() && self.model.asking().is_none() {
            self.release_focus();
        }
        if self.model.asking().is_some() {
            self.set_quiet(false, slot);
        }
        self.refresh(slot);
    }

    pub fn set_arabic(&mut self, arabic: bool, slot: &Slot) {
        self.model.arabic = arabic;
        self.refresh(slot);
    }

    /// Hide while Windows asks for quiet and the island has nothing to say.
    pub fn set_quiet(&mut self, quiet: bool, slot: &Slot) {
        if quiet != self.quiet {
            self.quiet = quiet;
            freefall_windows::diag::line(
                "island",
                if quiet {
                    "hidden: a full-screen app or presentation"
                } else {
                    "back after quiet time"
                },
            );
            self.placed = None;
            self.refresh(slot);
        }
    }

    pub fn quiet(&self) -> bool {
        self.quiet
    }

    /// The keyboard path for a question: focus with Deny selected.
    pub fn focus_ask(&mut self, slot: &Slot) -> bool {
        if !self.model.focus_ask() {
            return false;
        }
        // SAFETY: reads the foreground window, then gives ours the keyboard
        // (the hotkey grants this app the right to).
        unsafe {
            let fg = GetForegroundWindow();
            if fg != self.hwnd {
                self.focus_from = Some(fg.0 as isize);
            }
            set_ex(self.hwnd, (WS_EX_NOACTIVATE.0 | WS_EX_TRANSPARENT.0) as isize, false);
            let _ = SetForegroundWindow(self.hwnd);
        }
        self.focused = true;
        freefall_windows::diag::line("island", "question focused by the hotkey (Deny selected)");
        self.refresh(slot);
        true
    }

    fn release_focus(&mut self) {
        if !self.focused {
            return;
        }
        self.focused = false;
        set_ex(self.hwnd, WS_EX_NOACTIVATE.0 as isize, true);
        if let Some(h) = self.focus_from.take() {
            let h = HWND(h as *mut core::ffi::c_void);
            // SAFETY: the handle is checked to still be a window.
            unsafe {
                if IsWindow(Some(h)).as_bool() {
                    let _ = SetForegroundWindow(h);
                }
            }
        }
    }

    /// Input from the window.
    pub fn input(&mut self, i: Input, slot: &Slot) -> Option<Action> {
        match i {
            Input::Tick => {
                self.tick(slot);
                None
            }
            Input::Frame => {
                self.frame(slot);
                None
            }
            Input::Layout => {
                let (theme, palette) = look();
                if theme != self.theme {
                    freefall_windows::diag::line("island", &format!("theme {theme:?}"));
                }
                self.theme = theme;
                self.palette = palette;
                self.motion = backdrop::animations_on();
                self.placed = None;
                self.drawn = None;
                self.refresh(slot);
                None
            }
            Input::Click(x, y) => {
                let p = self.placed.as_ref()?;
                let scene = self.target.as_ref()?;
                let (lx, ly) = (x as f32 / p.scale - MARGIN, y as f32 / p.scale - p.top);
                let btn = island_model::hit(scene, lx, ly)?;
                let a = self.press(btn);
                self.refresh(slot);
                a
            }
            Input::Uia(btn, invoke) => {
                let a = if invoke {
                    self.press(btn)
                } else {
                    self.model.focus_button(btn);
                    None
                };
                self.refresh(slot);
                a
            }
            Input::Key(vk) => {
                let key = match vk {
                    0x09 | 0x27 => Key::Next,   // Tab, Right
                    0x25 => Key::Prev,          // Left
                    0x0D | 0x20 => Key::Choose, // Enter, Space
                    0x1B => Key::Cancel,        // Esc
                    _ => return None,
                };
                // Arrows follow the layout: mirrored in Arabic.
                let key = match (key, self.model.arabic) {
                    (Key::Next, true) if vk == 0x27 => Key::Prev,
                    (Key::Prev, true) => Key::Next,
                    (k, _) => k,
                };
                let a = self.model.key(key).map(|(id, t)| Action::Answer(id, t));
                if a.is_some() {
                    self.release_focus();
                }
                self.refresh(slot);
                a
            }
        }
    }

    fn press(&mut self, b: Btn) -> Option<Action> {
        match b {
            Btn::Stop => Some(Action::Stop),
            Btn::Mark => Some(Action::OpenDrawer),
            Btn::Live => Some(Action::LiveStart),
            Btn::LiveStop => Some(Action::Stop),
            Btn::LiveMute => self.model.live_mute_pressed().map(Action::LiveMute),
            Btn::KeepWaiting | Btn::CancelWait => {
                let keep = self.model.wait_pressed(b)?;
                self.release_focus();
                Some(Action::Wait(keep))
            }
            _ => {
                let a = self.model.answer(b).map(|(id, t)| Action::Answer(id, t));
                if a.is_some() {
                    self.release_focus();
                }
                a
            }
        }
    }

    fn tick(&mut self, slot: &Slot) {
        // A maximized browser in front: sit below its tab strip.
        // SAFETY: plain queries.
        let nudge = unsafe {
            let fg = GetForegroundWindow();
            let key = fg.0 as isize;
            if key != self.fg.0 {
                let browser = process_name(fg).is_some_and(|n| crate::trust::BROWSERS.contains(&n.as_str()));
                self.fg = (key, browser);
            }
            self.fg.1 && IsZoomed(fg).as_bool() && MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) == primary()
        };
        if nudge != self.nudge {
            self.nudge = nudge;
            freefall_windows::diag::line(
                "island",
                if nudge {
                    "below the tab strip (maximized browser)"
                } else {
                    "back to the top"
                },
            );
            self.placed = None;
        }
        // Idle opens when the pointer rests on its mark (or the notch).
        let now = self.now();
        if !self.model.active(now) && !self.quiet {
            if let (Some(p), Some(scene)) = (&self.placed, &self.target) {
                let mut c = POINT::default();
                // SAFETY: reads the cursor position.
                let _ = unsafe { GetCursorPos(&mut c) };
                let (lx, ly) = (
                    (c.x - p.x) as f32 / p.scale - MARGIN,
                    (c.y - p.y) as f32 / p.scale - p.top,
                );
                let over_window = c.x >= p.x && c.x < p.x + p.w && c.y >= p.y && c.y < p.y + p.h;
                if self.model.hover {
                    if !over_window {
                        self.model.hover = false;
                        self.hover_since = None;
                    }
                } else {
                    let on_mark = island_model::hit(scene, lx, ly) == Some(Btn::Mark)
                        || (scene.items.is_empty()
                            && lx >= -6.0
                            && lx < scene.w + 6.0
                            && ly >= -6.0
                            && ly < scene.h + 10.0);
                    match (on_mark, self.hover_since) {
                        (true, None) => self.hover_since = Some(Instant::now()),
                        (true, Some(t)) if t.elapsed().as_millis() >= HOVER_MS => self.model.hover = true,
                        (false, _) => self.hover_since = None,
                        _ => {}
                    }
                }
            }
        } else {
            self.model.hover = false;
        }
        self.spin = (self.spin + 36.0) % 360.0;
        self.refresh(slot);
    }

    /// Where a pill of `w` × `h` DIP goes, window margins included.
    fn placement(&self, w: f32, h: f32) -> Placed {
        let (work, k, monitor) = monitor_info(primary());
        let top = match self.edge {
            Edge::Top => TOP_GAP,
            Edge::Bottom => MARGIN,
        };
        let pw = ((w + 2.0 * MARGIN) * k).ceil() as i32;
        let ph = ((h + top + MARGIN) * k).ceil() as i32;
        let x = work.left + ((work.right - work.left) - pw) / 2;
        let y = match self.edge {
            // The window starts at the work area's top (or below the tab strip).
            Edge::Top => work.top + (if self.nudge { TAB_STRIP } else { 0.0 } * k).round() as i32,
            Edge::Bottom => work.bottom - ph - ((BOTTOM_GAP - MARGIN) * k).round() as i32,
        };
        Placed {
            x,
            y,
            w: pw,
            h: ph,
            scale: k,
            monitor,
            top,
        }
    }

    /// Show the current scene: start the spring when the shape changes, or
    /// draw at once (only when something changed).
    pub fn refresh(&mut self, slot: &Slot) {
        let now = self.now();
        let mut scene = self.model.scene(now, self.spin, &self.ty);
        if self.focused {
            scene.click_through = false;
        }
        if !self.palette.idle_alpha && !scene.hidden {
            scene.alpha = 1.0;
        }
        if scene.hidden || self.quiet {
            if self.drawn.is_some() || self.placed.is_some() {
                // SAFETY: our own window.
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
                self.drawn = None;
                self.placed = None;
                self.shape = None;
                self.target = None;
                self.stop_frames();
                slot.set(None);
                island_uia::update(Snap::default());
            }
            return;
        }
        if self.target.as_ref().map(content_key) != Some(content_key(&scene)) {
            self.content_at = Instant::now();
        }
        let shape = match self.shape {
            Some(s) if self.motion => s,
            _ => Shape::at(scene.w, scene.h, scene.r),
        };
        self.shape = Some(shape);
        let moving = !shape.settled(&scene) || self.fade() < 1.0;
        self.target = Some(scene);
        if moving {
            self.start_frames();
        }
        self.draw_now(slot);
    }

    fn fade(&self) -> f32 {
        island_model::content_alpha(self.content_at.elapsed().as_millis() as u64, !self.motion)
    }

    fn start_frames(&mut self) {
        if !self.animating {
            self.animating = true;
            self.last_frame = Instant::now();
            // SAFETY: a timer on our own window.
            unsafe {
                SetTimer(Some(self.hwnd), FRAME_TIMER, FRAME_MS, None);
            }
        }
    }

    fn stop_frames(&mut self) {
        if self.animating {
            self.animating = false;
            // SAFETY: our own timer.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), FRAME_TIMER);
            }
        }
    }

    fn frame(&mut self, slot: &Slot) {
        let dt = self.last_frame.elapsed().as_secs_f32();
        self.last_frame = Instant::now();
        if let (Some(scene), Some(shape)) = (self.target.clone(), self.shape.as_mut()) {
            shape.step(&scene, dt);
            if shape.settled(&scene) {
                *shape = Shape::at(scene.w, scene.h, scene.r);
            }
        }
        self.draw_now(slot);
        let done = match (&self.target, &self.shape) {
            (Some(s), Some(sh)) => sh.settled(s) && self.fade() >= 1.0,
            _ => true,
        };
        if done {
            self.stop_frames();
        }
    }

    /// Draw the target scene at the current shape and fade.
    fn draw_now(&mut self, slot: &Slot) {
        let (Some(scene), Some(shape)) = (self.target.clone(), self.shape) else {
            return;
        };
        let fade = self.fade();
        let place = self.placement(shape.w.0, shape.h.0);
        if self.drawn.as_ref() == Some(&(scene.clone(), shape, fade)) && self.placed.as_ref() == Some(&place) {
            return;
        }
        set_ex(self.hwnd, WS_EX_TRANSPARENT.0 as isize, scene.click_through);
        if !self.draw(&scene, &shape, fade, &place) {
            freefall_windows::diag::line("island", "drawing failed (Direct2D)");
            return;
        }
        // SAFETY: our own window: shown without activation, on top.
        unsafe {
            if !IsWindowVisible(self.hwnd).as_bool() {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            if self.drawn.as_ref().map(|d| &d.0.name) != Some(&scene.name) {
                let _ = SetWindowTextW(self.hwnd, &HSTRING::from(scene.name.as_str()));
            }
        }
        let settled = shape.settled(&scene);
        if settled && self.logged.as_ref() != Some(&place) {
            freefall_windows::diag::line(
                "island",
                &format!(
                    "shown at ({}, {}, {}, {}, {:.2}, {})",
                    place.x, place.y, place.w, place.h, place.scale, place.monitor
                ),
            );
            self.logged = Some(place.clone());
        }
        slot.set(Some([place.x, place.y, place.x + place.w, place.y + place.h]));
        if settled {
            self.publish_uia(&scene, &place);
        }
        self.placed = Some(place);
        self.drawn = Some((scene, shape, fade));
    }

    /// The UI Automation snapshot: the text and buttons in screen pixels.
    fn publish_uia(&self, s: &Scene, p: &Placed) {
        let k = f64::from(p.scale);
        let (ox, oy) = (
            f64::from(p.x) + f64::from(MARGIN) * k,
            f64::from(p.y) + f64::from(p.top) * k,
        );
        let r = |x: f32, y: f32, w: f32, h: f32| {
            [
                ox + f64::from(x) * k,
                oy + f64::from(y) * k,
                f64::from(w) * k,
                f64::from(h) * k,
            ]
        };
        let ar = self.model.arabic;
        let mut parts = Vec::new();
        let mut focus = None;
        for it in &s.items {
            match it {
                Item::Text { s: t, x, y, w, h, .. } if t.chars().count() > 1 => parts.push(Part {
                    id: "text",
                    name: t.replace(['\u{2068}', '\u{2069}'], ""),
                    button: None,
                    rect: r(*x, *y, *w, *h),
                }),
                Item::Button {
                    btn,
                    x,
                    y,
                    w,
                    h,
                    label,
                    focused,
                    ..
                } => {
                    if *focused {
                        focus = Some(parts.len());
                    }
                    parts.push(Part {
                        id: match btn {
                            Btn::Deny => "deny",
                            Btn::Allow => "allow",
                            Btn::KeepWaiting => "keep_waiting",
                            Btn::Live => "live",
                            Btn::LiveMute => "live_mute",
                            Btn::LiveStop => "live_stop",
                            Btn::CancelWait => "cancel_wait",
                            _ => "allow_task",
                        },
                        name: label.clone(),
                        button: Some(*btn),
                        rect: r(*x, *y, *w, *h),
                    });
                }
                Item::Stop { cx, cy, r: rr, focused } => {
                    if *focused {
                        focus = Some(parts.len());
                    }
                    parts.push(Part {
                        id: "stop",
                        name: if ar { "إيقاف".into() } else { "Stop".into() },
                        button: Some(Btn::Stop),
                        rect: r(cx - rr, cy - rr, rr * 2.0, rr * 2.0),
                    });
                }
                Item::Mark { x, y, size } => parts.push(Part {
                    id: "mark",
                    name: if ar {
                        "فتح Freefall".into()
                    } else {
                        "Open Freefall".into()
                    },
                    button: Some(Btn::Mark),
                    rect: r(*x, *y, *size, *size),
                }),
                _ => {}
            }
        }
        island_uia::update(Snap {
            hwnd: self.hwnd.0 as isize,
            name: s.name.replace(['\u{2068}', '\u{2069}'], ""),
            parts,
            focus,
            asking: self.model.asking(),
        });
    }

    fn draw(&self, scene: &Scene, shape: &Shape, fade: f32, p: &Placed) -> bool {
        // SAFETY: a DIB section of w*h 32-bit pixels and a DC render target
        // bound to it for this frame only; every GDI object made is released.
        unsafe {
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: p.w,
                    biHeight: -p.h,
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
                if self.paint(mem, scene, shape, fade, p) {
                    let blend = BLENDFUNCTION {
                        BlendOp: AC_SRC_OVER as u8,
                        BlendFlags: 0,
                        SourceConstantAlpha: 255,
                        AlphaFormat: AC_SRC_ALPHA as u8,
                    };
                    shown = UpdateLayeredWindow(
                        self.hwnd,
                        Some(screen),
                        Some(&POINT { x: p.x, y: p.y }),
                        Some(&SIZE { cx: p.w, cy: p.h }),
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

    fn paint(&self, dc: HDC, s: &Scene, shape: &Shape, fade: f32, p: &Placed) -> bool {
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            // DIP in, pixels out: the target scales everything by the monitor's scale.
            dpiX: 96.0 * p.scale,
            dpiY: 96.0 * p.scale,
            usage: D2D1_RENDER_TARGET_USAGE_NONE,
            minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
        };
        let pal = &self.palette;
        let (w, h, radius) = (
            shape.w.0,
            shape.h.0,
            shape.r.0.clamp(0.0, shape.h.0.min(shape.w.0) / 2.0),
        );
        // SAFETY: the caller selected a p.w × p.h bitmap into `dc`; the
        // target, brushes and geometry live for this frame only.
        unsafe {
            let Ok(dcrt) = self.d2d.CreateDCRenderTarget(&props) else {
                return false;
            };
            let dcrt: ID2D1DCRenderTarget = dcrt;
            let rect = RECT {
                left: 0,
                top: 0,
                right: p.w,
                bottom: p.h,
            };
            if dcrt.BindDC(dc, &rect).is_err() {
                return false;
            }
            let rt: &ID2D1RenderTarget = &dcrt;
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            rt.BeginDraw();
            rt.Clear(Some(&color((0, 0.0), 1.0)));
            rt.SetTransform(&Matrix3x2::translation(MARGIN, p.top));
            let a = s.alpha;
            let pill = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: w,
                    bottom: h,
                },
                radiusX: radius,
                radiusY: radius,
            };
            if pal.shadow {
                for (grow, alpha) in [(4.5f32, 0.05f32), (3.0, 0.08), (1.0, 0.12)] {
                    let sh = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: -grow,
                            top: -grow + 1.5,
                            right: w + grow,
                            bottom: h + grow + 1.5,
                        },
                        radiusX: radius + grow,
                        radiusY: radius + grow,
                    };
                    if let Ok(b) = rt.CreateSolidColorBrush(&color((0, alpha), a), None) {
                        rt.FillRoundedRectangle(&sh, &b);
                    }
                }
            }
            if let Ok(b) = rt.CreateSolidColorBrush(&color(pal.surface, a), None) {
                rt.FillRoundedRectangle(&pill, &b);
            }
            if let Ok(b) = rt.CreateSolidColorBrush(&color(pal.hairline, a), None) {
                rt.DrawRoundedRectangle(&pill, &b, pal.border_width, None);
            }
            // The content of the target scene, centred in the moving pill,
            // clipped to it, fading in after a change.
            let ox = (w - s.w) / 2.0;
            rt.PushAxisAlignedClip(
                &D2D_RECT_F {
                    left: 1.0,
                    top: 1.0,
                    right: w - 1.0,
                    bottom: h - 1.0,
                },
                D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            );
            rt.SetTransform(&Matrix3x2::translation(MARGIN + ox, p.top));
            for it in &s.items {
                self.item(rt, it, a * fade);
            }
            rt.SetTransform(&Matrix3x2::translation(MARGIN, p.top));
            rt.PopAxisAlignedClip();
            rt.EndDraw(None, None).is_ok()
        }
    }

    /// One item, in DIP.
    unsafe fn item(&self, rt: &ID2D1RenderTarget, it: &Item, a: f32) {
        let pal = &self.palette;
        // SAFETY (whole body): drawing calls on a live target between
        // BeginDraw and EndDraw.
        unsafe {
            let brush = |c: (u32, f32)| rt.CreateSolidColorBrush(&color(c, a), None).ok();
            match it {
                Item::Text {
                    s,
                    x,
                    y,
                    w,
                    h,
                    size,
                    bold,
                    ink,
                    wrap,
                    tabular,
                } => {
                    let Some(l) =
                        self.ty
                            .layout(s, *size, *bold, w.max(1.0), h.max(1.0), *wrap, s.chars().count() <= 1)
                    else {
                        return;
                    };
                    if *tabular && let Ok(t) = self.ty.dwrite.CreateTypography() {
                        let _ = t.AddFontFeature(DWRITE_FONT_FEATURE {
                            nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                            parameter: 1,
                        });
                        let _ = l.SetTypography(
                            &t,
                            DWRITE_TEXT_RANGE {
                                startPosition: 0,
                                length: u32::MAX,
                            },
                        );
                    }
                    if let Some(b) = brush(pal.ink(*ink)) {
                        rt.DrawTextLayout(Vector2 { X: *x, Y: *y }, &l, &b, D2D1_DRAW_TEXT_OPTIONS_NONE);
                    }
                }
                Item::Circle { cx, cy, r, ink } => {
                    if let Some(b) = brush(pal.ink(*ink)) {
                        rt.FillEllipse(&ellipse(*cx, *cy, *r), &b);
                    }
                }
                Item::Mark { x, y, size } => {
                    let rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: *x,
                            top: *y,
                            right: x + size,
                            bottom: y + size,
                        },
                        radiusX: size * 0.28,
                        radiusY: size * 0.28,
                    };
                    if let Some(b) = brush(pal.ink(Ink::Accent)) {
                        rt.FillRoundedRectangle(&rr, &b);
                    }
                    if let Some(l) = self.ty.layout("F", size * 0.7, true, *size, *size, false, true)
                        && let Some(b) = brush(pal.ink(Ink::OnAccent))
                    {
                        rt.DrawTextLayout(Vector2 { X: *x, Y: *y }, &l, &b, D2D1_DRAW_TEXT_OPTIONS_NONE);
                    }
                }
                Item::Ring {
                    cx,
                    cy,
                    r,
                    progress,
                    spin,
                } => {
                    if let Some(b) = brush(pal.track) {
                        rt.DrawEllipse(&ellipse(*cx, *cy, *r), &b, 2.5, None);
                    }
                    let (from, sweep) = match progress {
                        Some(p) => (-90.0, 360.0 * p),
                        None => (*spin - 90.0, 100.0),
                    };
                    if let Some(b) = brush(pal.ink(Ink::Accent)) {
                        if sweep >= 359.9 {
                            rt.DrawEllipse(&ellipse(*cx, *cy, *r), &b, 2.5, None);
                        } else if sweep > 0.5
                            && let Some(g) = self.arc(*cx, *cy, *r, from, sweep)
                        {
                            rt.DrawGeometry(&g, &b, 2.5, None);
                        }
                    }
                }
                Item::Button {
                    x,
                    y,
                    w,
                    h,
                    label,
                    style,
                    focused,
                    ..
                } => {
                    let rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: *x,
                            top: *y,
                            right: x + w,
                            bottom: y + h,
                        },
                        radiusX: h / 2.0,
                        radiusY: h / 2.0,
                    };
                    match style {
                        Style::Outline => {
                            if let Some(b) = brush(pal.outline) {
                                rt.DrawRoundedRectangle(&rr, &b, pal.border_width, None);
                            }
                        }
                        Style::Raised => {
                            if let Some(b) = brush(pal.raised) {
                                rt.FillRoundedRectangle(&rr, &b);
                            }
                        }
                    }
                    if *focused {
                        self.focus_ring(rt, &rr, a);
                    }
                    let size = if self.model.arabic { 14.0 } else { 13.0 };
                    if let Some(l) = self.ty.layout(label, size, false, *w, *h, false, true)
                        && let Some(b) = brush(pal.ink(Ink::Primary))
                    {
                        rt.DrawTextLayout(Vector2 { X: *x, Y: *y }, &l, &b, D2D1_DRAW_TEXT_OPTIONS_NONE);
                    }
                }
                Item::Stop { cx, cy, r, focused } => {
                    if let Some(b) = brush(pal.raised) {
                        rt.FillEllipse(&ellipse(*cx, *cy, *r), &b);
                    }
                    let sq = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: cx - 4.5,
                            top: cy - 4.5,
                            right: cx + 4.5,
                            bottom: cy + 4.5,
                        },
                        radiusX: 1.5,
                        radiusY: 1.5,
                    };
                    if let Some(b) = brush(pal.ink(Ink::Primary)) {
                        rt.FillRoundedRectangle(&sq, &b);
                    }
                    if *focused {
                        let rr = D2D1_ROUNDED_RECT {
                            rect: D2D_RECT_F {
                                left: cx - r,
                                top: cy - r,
                                right: cx + r,
                                bottom: cy + r,
                            },
                            radiusX: *r,
                            radiusY: *r,
                        };
                        self.focus_ring(rt, &rr, a);
                    }
                }
                Item::Bar { x, y, w, h, frac, ink } => {
                    let fw = w * frac;
                    // From the start side: the right in Arabic.
                    let left = if self.model.arabic { x + w - fw } else { *x };
                    let r = D2D_RECT_F {
                        left,
                        top: *y,
                        right: left + fw,
                        bottom: y + h,
                    };
                    if let Some(b) = brush(pal.ink(*ink)) {
                        rt.FillRectangle(&r, &b);
                    }
                }
            }
        }
    }

    /// The 2 px accent ring 3 px outside a focused control.
    fn focus_ring(&self, rt: &ID2D1RenderTarget, rr: &D2D1_ROUNDED_RECT, a: f32) {
        let out = D2D1_ROUNDED_RECT {
            rect: D2D_RECT_F {
                left: rr.rect.left - 3.0,
                top: rr.rect.top - 3.0,
                right: rr.rect.right + 3.0,
                bottom: rr.rect.bottom + 3.0,
            },
            radiusX: rr.radiusX + 3.0,
            radiusY: rr.radiusY + 3.0,
        };
        // SAFETY: a drawing call on a live target.
        unsafe {
            if let Ok(b) = rt.CreateSolidColorBrush(&color(self.palette.ink(Ink::Accent), a), None) {
                rt.DrawRoundedRectangle(&out, &b, 2.0, None);
            }
        }
    }

    fn arc(&self, cx: f32, cy: f32, r: f32, from_deg: f32, sweep_deg: f32) -> Option<ID2D1PathGeometry> {
        let at = |deg: f32| {
            let t = deg.to_radians();
            Vector2 {
                X: cx + r * t.cos(),
                Y: cy + r * t.sin(),
            }
        };
        // SAFETY: a geometry built and closed here.
        unsafe {
            let g = self.d2d.CreatePathGeometry().ok()?;
            let sink = g.Open().ok()?;
            sink.BeginFigure(at(from_deg), D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: at(from_deg + sweep_deg),
                size: D2D_SIZE_F { width: r, height: r },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: if sweep_deg > 180.0 {
                    D2D1_ARC_SIZE_LARGE
                } else {
                    D2D1_ARC_SIZE_SMALL
                },
            });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            sink.Close().ok()?;
            Some(g)
        }
    }
}

fn ellipse(cx: f32, cy: f32, r: f32) -> D2D1_ELLIPSE {
    D2D1_ELLIPSE {
        point: Vector2 { X: cx, Y: cy },
        radiusX: r,
        radiusY: r,
    }
}

/// The command bar: `ui/island.html` in its own window, Acrylic behind it.
pub struct BarWin {
    pub window: Window,
    pub webview: WebView,
    size: (f64, f64),
    pub open: bool,
    back_to: Option<isize>,
    /// The page may be see-through (Acrylic renders).
    pub glass: bool,
}

impl BarWin {
    pub fn new<T: 'static>(
        event_loop: &EventLoop<T>,
        web_context: &mut WebContext,
        html: &str,
        theme: Theme,
        ipc: impl Fn(wry::http::Request<String>) + 'static,
    ) -> Result<BarWin, String> {
        let see_through = backdrop::allowed();
        let window = WindowBuilder::new()
            .with_title("Freefall")
            .with_decorations(false)
            .with_resizable(false)
            .with_always_on_top(true)
            .with_visible(false)
            .with_transparent(see_through)
            .with_inner_size(LogicalSize::new(640.0, 96.0))
            .build(event_loop)
            .map_err(|e| e.to_string())?;
        let h = HWND(window.hwnd() as *mut core::ffi::c_void);
        set_ex(h, WS_EX_TOOLWINDOW.0 as isize, true);
        // SAFETY: our own window; each call fails harmlessly on older Windows.
        unsafe {
            let _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
            let corner: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                h,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&corner as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
                std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
            );
        }
        let glass = see_through && backdrop::apply(h, Kind::Acrylic, theme);
        let webview = WebViewBuilder::new_with_web_context(web_context)
            .with_html(html)
            .with_transparent(see_through)
            .with_initialization_script(crate::fonts::init_script())
            .with_initialization_script(backdrop::look_init(theme, glass))
            .with_ipc_handler(ipc)
            .build(&window)
            .map_err(|e| e.to_string())?;
        freefall_windows::diag::line("bar", &format!("ready (Acrylic {})", if glass { "on" } else { "off" }));
        Ok(BarWin {
            window,
            webview,
            size: (640.0, 96.0),
            open: false,
            back_to: None,
            glass,
        })
    }

    fn hwnd(&self) -> HWND {
        HWND(self.window.hwnd() as *mut core::ffi::c_void)
    }

    /// The theme changed: dark frame and backdrop again; tell the page.
    pub fn set_theme(&mut self, theme: Theme) {
        self.glass = backdrop::allowed() && backdrop::apply(self.hwnd(), Kind::Acrylic, theme);
        self.raw(&backdrop::look_script(theme, self.glass));
    }

    pub fn script(&self, m: &ToUi) {
        let _ = self.webview.evaluate_script(&msg::script(m));
    }

    pub fn raw(&self, js: &str) {
        let _ = self.webview.evaluate_script(js);
    }

    /// Size and place on the monitor that holds the cursor, 22% down.
    fn place(&self) {
        // SAFETY: plain queries and a move of our own window.
        unsafe {
            let mut c = POINT::default();
            let _ = GetCursorPos(&mut c);
            let (work, k, _) = monitor_info(MonitorFromPoint(c, MONITOR_DEFAULTTONEAREST));
            let w = (self.size.0 * f64::from(k)).ceil() as i32;
            let h = (self.size.1 * f64::from(k)).ceil() as i32;
            let x = work.left + ((work.right - work.left) - w) / 2;
            let y = work.top + ((work.bottom - work.top) as f64 * 0.22) as i32;
            let _ = SetWindowPos(self.hwnd(), Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE);
        }
    }

    /// The page's size while open.
    pub fn resize(&mut self, w: f64, h: f64) {
        self.size = (w, h);
        if self.open {
            self.place();
        }
    }

    /// Open with the keyboard (the hotkey lets this app take the foreground).
    pub fn show(&mut self, own: &[HWND]) {
        // SAFETY: reads the foreground window's handle only.
        let fg = unsafe { GetForegroundWindow() };
        if !fg.0.is_null() && fg != self.hwnd() && !own.contains(&fg) {
            self.back_to = Some(fg.0 as isize);
        }
        self.open = true;
        self.place();
        self.window.set_visible(true);
        // SAFETY: our own window.
        unsafe {
            let _ = SetForegroundWindow(self.hwnd());
        }
        self.window.set_focus();
        let _ = self.webview.focus();
        self.raw(r#"window.ff({"t":"bar","on":true})"#);
        freefall_windows::diag::line("bar", "opened");
    }

    /// Close; the app the user was in gets the keyboard back.
    pub fn hide(&mut self) {
        if !self.open {
            return;
        }
        self.open = false;
        self.window.set_visible(false);
        if let Some(h) = self.back_to.take() {
            let h = HWND(h as *mut core::ffi::c_void);
            // SAFETY: the handle is checked to still be a window.
            unsafe {
                if IsWindow(Some(h)).as_bool() {
                    let _ = SetForegroundWindow(h);
                }
            }
        }
    }
}
