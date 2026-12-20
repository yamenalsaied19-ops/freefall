//! The V3 design tokens for the native island: dark, light and high
//! contrast. The pages carry the same values as CSS variables
//! (`ui/index.html`, `ui/island.html`). Colours are 0xRRGGBB with an alpha.

use crate::island_model::Ink;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Theme {
    #[default]
    Dark,
    Light,
    /// Windows high contrast: system colours only, no glass, no shadow.
    Contrast,
}

/// High-contrast system colours (GetSysColor), 0xRRGGBB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct System {
    pub window: u32,
    pub text: u32,
    pub highlight: u32,
    pub highlight_text: u32,
    pub gray_text: u32,
}

/// The drawer page's own background (`--bg` in ui/index.html), 0xRRGGBB.
/// The window and the WebView paint it before the page loads, so the drawer
/// never flashes white.
pub fn page_rgb(theme: Theme, sys: &System) -> u32 {
    match theme {
        Theme::Dark => 0x0D0F13,
        Theme::Light => 0xF3F4F6,
        Theme::Contrast => sys.window,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub surface: (u32, f32),
    pub hairline: (u32, f32),
    pub highlight: (u32, f32),
    pub raised: (u32, f32),
    pub outline: (u32, f32),
    pub track: (u32, f32),
    pub shadow: bool,
    /// Idle may be see-through (85%); never in high contrast.
    pub idle_alpha: bool,
    pub border_width: f32,
    ink: [(u32, f32); 8],
}

impl Palette {
    pub fn ink(&self, i: Ink) -> (u32, f32) {
        self.ink[match i {
            Ink::Primary => 0,
            Ink::Secondary => 1,
            Ink::Accent => 2,
            Ink::Success => 3,
            Ink::Warning => 4,
            Ink::Danger => 5,
            Ink::Recording => 6,
            Ink::OnAccent => 7,
        }]
    }
}

pub fn palette(theme: Theme, sys: Option<System>) -> Palette {
    match (theme, sys) {
        (Theme::Contrast, Some(s)) => Palette {
            surface: (s.window, 1.0),
            hairline: (s.text, 1.0),
            highlight: (s.window, 0.0),
            raised: (s.window, 1.0),
            outline: (s.text, 1.0),
            track: (s.gray_text, 1.0),
            shadow: false,
            idle_alpha: false,
            border_width: 2.0,
            ink: [
                (s.text, 1.0),
                (s.text, 1.0),
                (s.highlight, 1.0),
                (s.highlight, 1.0),
                (s.highlight, 1.0),
                (s.highlight, 1.0),
                (s.highlight, 1.0),
                (s.highlight_text, 1.0),
            ],
        },
        (Theme::Light, _) => Palette {
            surface: (0xFFFFFF, 0.94),
            hairline: (0x000000, 0.08),
            highlight: (0xFFFFFF, 0.9),
            raised: (0x000000, 0.06),
            outline: (0x000000, 0.30),
            track: (0x000000, 0.12),
            shadow: true,
            idle_alpha: true,
            border_width: 1.0,
            ink: [
                (0x0F1218, 1.0),
                (0x4B5563, 1.0),
                (0x2F6BFF, 1.0),
                (0x059669, 1.0),
                (0xB45309, 1.0),
                (0xDC2626, 1.0),
                (0xE5484D, 1.0),
                (0xFFFFFF, 1.0),
            ],
        },
        // Dark, and high contrast before its colours are known.
        _ => Palette {
            surface: (0x121418, 0.96),
            hairline: (0xFFFFFF, 0.08),
            highlight: (0xFFFFFF, 0.06),
            raised: (0xFFFFFF, 0.10),
            outline: (0xFFFFFF, 0.38),
            track: (0xFFFFFF, 0.14),
            shadow: true,
            idle_alpha: true,
            border_width: 1.0,
            ink: [
                (0xF2F4F8, 1.0),
                (0xA3ABB8, 1.0),
                (0x5B8CFF, 1.0),
                (0x34D399, 1.0),
                (0xFBBF24, 1.0),
                (0xF87171, 1.0),
                (0xFF5A5F, 1.0),
                (0x0B0D12, 1.0),
            ],
        },
    }
}

/// WCAG contrast ratio between two 0xRRGGBB colours.
pub fn contrast(a: u32, b: u32) -> f64 {
    fn lum(c: u32) -> f64 {
        let ch = |v: u32| {
            let s = f64::from(v & 0xff) / 255.0;
            if s <= 0.03928 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(c >> 16) + 0.7152 * ch(c >> 8) + 0.0722 * ch(c)
    }
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_meets_contrast_on_its_surface() {
        for theme in [Theme::Dark, Theme::Light] {
            let p = palette(theme, None);
            let surface = p.surface.0;
            assert!(contrast(p.ink(Ink::Primary).0, surface) >= 7.0, "{theme:?} primary");
            assert!(contrast(p.ink(Ink::Secondary).0, surface) >= 4.5, "{theme:?} secondary");
        }
    }

    #[test]
    fn high_contrast_uses_system_colours_only() {
        let sys = System {
            window: 0x000000,
            text: 0xFFFFFF,
            highlight: 0x1AEBFF,
            highlight_text: 0x000000,
            gray_text: 0x3FF23F,
        };
        let p = palette(Theme::Contrast, Some(sys));
        assert_eq!(p.surface, (0x000000, 1.0));
        assert_eq!(p.ink(Ink::Primary), (0xFFFFFF, 1.0));
        assert_eq!(p.ink(Ink::Accent), (0x1AEBFF, 1.0));
        assert!(!p.shadow && !p.idle_alpha);
    }

    #[test]
    fn the_drawer_paints_its_page_colour_never_white_in_dark() {
        let sys = System {
            window: 0x000000,
            text: 0xffffff,
            highlight: 0x1aebff,
            highlight_text: 0,
            gray_text: 0x3ff23f,
        };
        assert_eq!(page_rgb(Theme::Dark, &sys), 0x0D0F13);
        assert_eq!(page_rgb(Theme::Light, &sys), 0xF3F4F6);
        assert_eq!(page_rgb(Theme::Contrast, &sys), 0x000000);
    }
}
