//! The system's look (Windows only): light or dark, high contrast and its
//! colours, whether transparency effects are on, and Acrylic or Mica
//! behind a window.
//!
//! A backdrop is applied only where it renders: Windows 11 22H2 (build
//! 22621) or later, transparency effects on, not high contrast. Everywhere
//! else the pages draw their solid surface, so nothing turns black or
//! fully clear. `FREEFALL_NO_BACKDROP=1` turns backdrops off entirely.

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DWM_SYSTEMBACKDROP_TYPE, DWMSBT_MAINWINDOW, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    COLOR_GRAYTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_WINDOW, COLOR_WINDOWTEXT, GetSysColor,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::WindowsAndMessaging::{
    SPI_GETCLIENTAREAANIMATION, SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};
use windows::core::{BOOL, HSTRING};

use crate::tokens::{System, Theme};

/// Turns every backdrop off (for a PC where Acrylic or Mica misbehaves).
pub const OFF_ENV: &str = "FREEFALL_NO_BACKDROP";

/// Mica behind the drawer: off unless this is "1". On Windows 11 a WebView2
/// over Mica left a white rectangle the size of the first window (Gate B);
/// the drawer is solid by default and Mica is an experiment you turn on.
pub const DRAWER_MICA_ENV: &str = "FREEFALL_DRAWER_MICA";

pub fn drawer_mica() -> bool {
    allowed() && std::env::var(DRAWER_MICA_ENV).is_ok_and(|v| v == "1")
}

/// The title bar in the theme's light or dark, with no backdrop.
pub fn title_bar(h: HWND, theme: Theme) {
    let dark = BOOL::from(theme == Theme::Dark);
    // SAFETY: an attribute of our own window; fails harmlessly where unsupported.
    unsafe {
        let _ = DwmSetWindowAttribute(
            h,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const BOOL).cast(),
            std::mem::size_of::<BOOL>() as u32,
        );
    }
}

/// (r, g, b, a) for wry, from 0xRRGGBB.
pub fn rgba(rgb: u32) -> (u8, u8, u8, u8) {
    ((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8, 255)
}

pub fn allowed() -> bool {
    std::env::var(OFF_ENV).map_or(true, |v| v != "1")
}

fn reg_dword(root: HKEY, key: &str, value: &str) -> Option<u32> {
    let mut data = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: reads one DWORD into a local.
    let r = unsafe {
        RegGetValueW(
            root,
            &HSTRING::from(key),
            &HSTRING::from(value),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut data as *mut u32).cast()),
            Some(&mut size),
        )
    };
    r.is_ok().then_some(data)
}

fn reg_string(root: HKEY, key: &str, value: &str) -> Option<String> {
    let mut buf = [0u16; 64];
    let mut size = (buf.len() * 2) as u32;
    // SAFETY: reads a short string into a local buffer of `size` bytes.
    let r = unsafe {
        RegGetValueW(
            root,
            &HSTRING::from(key),
            &HSTRING::from(value),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if r.is_err() {
        return None;
    }
    let len = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

const PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";

pub fn high_contrast() -> bool {
    let mut hc = HIGHCONTRASTW {
        cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    // SAFETY: fills a HIGHCONTRASTW of the size it states.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            hc.cbSize,
            Some((&mut hc as *mut HIGHCONTRASTW).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    ok.is_ok() && (hc.dwFlags.0 & HCF_HIGHCONTRASTON.0) != 0
}

/// The theme apps should follow now.
pub fn theme() -> Theme {
    if high_contrast() {
        Theme::Contrast
    } else if reg_dword(HKEY_CURRENT_USER, PERSONALIZE, "AppsUseLightTheme") == Some(1) {
        Theme::Light
    } else {
        Theme::Dark
    }
}

/// The high-contrast colours, as 0xRRGGBB.
pub fn system() -> System {
    // GetSysColor gives 0x00BBGGRR.
    let rgb = |i| {
        // SAFETY: a plain query.
        let c = unsafe { GetSysColor(i) };
        ((c & 0xff) << 16) | (c & 0xff00) | ((c >> 16) & 0xff)
    };
    System {
        window: rgb(COLOR_WINDOW),
        text: rgb(COLOR_WINDOWTEXT),
        highlight: rgb(COLOR_HIGHLIGHT),
        highlight_text: rgb(COLOR_HIGHLIGHTTEXT),
        gray_text: rgb(COLOR_GRAYTEXT),
    }
}

/// Settings › Personalization › Colors › Transparency effects.
pub fn transparency_on() -> bool {
    reg_dword(HKEY_CURRENT_USER, PERSONALIZE, "EnableTransparency") != Some(0)
}

/// Windows' build number (22621 is Windows 11 22H2).
pub fn build() -> u32 {
    reg_string(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        "CurrentBuildNumber",
    )
    .and_then(|s| s.trim().parse().ok())
    .unwrap_or(0)
}

/// Windows' "Animation effects" setting.
pub fn animations_on() -> bool {
    let mut on = BOOL(1);
    // SAFETY: writes one BOOL.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut on as *mut BOOL).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    ok.is_err() || on.as_bool()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The command bar.
    Acrylic,
    /// The drawer.
    Mica,
}

/// Dark title bar and frame to match the theme, then the backdrop where it
/// renders. True when the backdrop is on (the page may then be see-through).
pub fn apply(h: HWND, kind: Kind, theme: Theme) -> bool {
    let dark = BOOL::from(theme == Theme::Dark);
    // SAFETY: attributes of our own window; each fails harmlessly where unsupported.
    unsafe {
        let _ = DwmSetWindowAttribute(
            h,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const BOOL).cast(),
            std::mem::size_of::<BOOL>() as u32,
        );
    }
    if !allowed() || theme == Theme::Contrast || !transparency_on() || build() < 22621 {
        return false;
    }
    let backdrop: DWM_SYSTEMBACKDROP_TYPE = match kind {
        Kind::Acrylic => DWMSBT_TRANSIENTWINDOW,
        Kind::Mica => DWMSBT_MAINWINDOW,
    };
    // SAFETY: as above.
    unsafe {
        let m = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        if DwmExtendFrameIntoClientArea(h, &m).is_err() {
            return false;
        }
        DwmSetWindowAttribute(
            h,
            DWMWA_SYSTEMBACKDROP_TYPE,
            (&backdrop as *const DWM_SYSTEMBACKDROP_TYPE).cast(),
            std::mem::size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
        )
        .is_ok()
    }
}

/// The same, set before the page's own script runs (an initialization
/// script): the page reads `window.__ffLook` when it starts.
pub fn look_init(theme: Theme, glass: bool) -> String {
    let t = match theme {
        Theme::Dark => "dark",
        Theme::Light => "light",
        Theme::Contrast => "contrast",
    };
    format!(r#"window.__ffLook={{"t":"look","theme":"{t}","glass":{glass}}};"#)
}

/// What the pages need to know: {"t":"look","theme":…,"glass":…}.
pub fn look_script(theme: Theme, glass: bool) -> String {
    let t = match theme {
        Theme::Dark => "dark",
        Theme::Light => "light",
        Theme::Contrast => "contrast",
    };
    format!(r#"window.ff({{"t":"look","theme":"{t}","glass":{glass}}})"#)
}
