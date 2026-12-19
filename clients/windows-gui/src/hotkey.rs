//! The global hotkey that shows or hides Freefall from anywhere. Default
//! Ctrl+Alt+Space (Alt+Space is Windows' own window menu). OS-neutral
//! parsing into RegisterHotKey's modifier flags and virtual-key code.

/// The default, when Settings has none.
pub const DEFAULT: &str = "Ctrl+Alt+Space";

/// Tried in order when Settings has none and the one before is taken by
/// another app: the first that registers is the hotkey.
pub const FALLBACKS: [&str; 3] = [DEFAULT, "Ctrl+Alt+F", "Ctrl+Shift+Space"];

/// The combos to try for the hotkey setting `text`: just that one when the
/// user chose it (their choice is never silently replaced), else FALLBACKS.
pub fn candidates(text: &str) -> Vec<&str> {
    let t = text.trim();
    if t.is_empty() { FALLBACKS.to_vec() } else { vec![t] }
}

/// RegisterHotKey modifiers.
pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_SHIFT: u32 = 0x0004;
pub const MOD_WIN: u32 = 0x0008;
/// Holding the keys down does not repeat the toggle.
pub const MOD_NOREPEAT: u32 = 0x4000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hotkey {
    /// MOD_* flags, MOD_NOREPEAT included.
    pub mods: u32,
    /// Windows virtual-key code.
    pub vk: u32,
}

fn key_code(name: &str) -> Option<u32> {
    let up = name.to_ascii_uppercase();
    let c: Vec<char> = up.chars().collect();
    match up.as_str() {
        "SPACE" => Some(0x20),
        "ENTER" | "RETURN" => Some(0x0D),
        "TAB" => Some(0x09),
        "INSERT" => Some(0x2D),
        "HOME" => Some(0x24),
        "END" => Some(0x23),
        "PAGEUP" => Some(0x21),
        "PAGEDOWN" => Some(0x22),
        _ if c.len() == 1 && (c[0].is_ascii_uppercase() || c[0].is_ascii_digit()) => Some(c[0] as u32),
        _ if up.starts_with('F') => up[1..]
            .parse::<u32>()
            .ok()
            .filter(|n| (1..=24).contains(n))
            .map(|n| 0x6F + n),
        _ => None,
    }
}

/// Parse `Ctrl+Alt+Space`-style text (case and spaces ignored). Needs Ctrl,
/// Alt or Win, so a plain key or Shift+key, which people type all day, is
/// never taken over.
pub fn parse(text: &str) -> Result<Hotkey, String> {
    let text = if text.trim().is_empty() { DEFAULT } else { text };
    let mut mods = MOD_NOREPEAT;
    let mut vk = None;
    for part in text.split('+').map(str::trim) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods |= MOD_CONTROL,
            "alt" => mods |= MOD_ALT,
            "shift" => mods |= MOD_SHIFT,
            "win" | "windows" => mods |= MOD_WIN,
            _ => {
                if vk.is_some() {
                    return Err("a hotkey has one key besides Ctrl, Alt, Shift and Win".into());
                }
                vk = Some(key_code(part).ok_or_else(|| format!("unknown key {part:?}"))?);
            }
        }
    }
    let vk = vk.ok_or("a hotkey needs a key, for example Ctrl+Alt+Space")?;
    if mods & (MOD_CONTROL | MOD_ALT | MOD_WIN) == 0 {
        return Err("a hotkey needs Ctrl, Alt or Win".into());
    }
    if mods & (MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_WIN) == MOD_ALT && vk == 0x20 {
        return Err("Alt+Space is Windows' window menu; try Ctrl+Alt+Space".into());
    }
    Ok(Hotkey { mods, vk })
}

#[cfg(test)]
mod tests {

    #[test]
    fn an_empty_setting_falls_back_in_order_and_a_chosen_one_does_not() {
        assert_eq!(candidates(""), vec!["Ctrl+Alt+Space", "Ctrl+Alt+F", "Ctrl+Shift+Space"]);
        assert_eq!(candidates("  Ctrl+Win+K "), vec!["Ctrl+Win+K"]);
        for c in FALLBACKS {
            assert!(parse(c).is_ok(), "{c}");
        }
    }
    use super::*;

    #[test]
    fn the_default_is_ctrl_alt_space() {
        let k = parse("").unwrap();
        assert_eq!(k, parse(DEFAULT).unwrap());
        assert_eq!(k.vk, 0x20);
        assert_eq!(k.mods, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT);
    }

    #[test]
    fn common_combinations_parse() {
        assert_eq!(parse("ctrl + shift + f").unwrap().vk, b'F' as u32);
        assert_eq!(
            parse("Win+Alt+F12").unwrap(),
            Hotkey {
                mods: MOD_WIN | MOD_ALT | MOD_NOREPEAT,
                vk: 0x7B
            }
        );
        assert_eq!(parse("Ctrl+Alt+1").unwrap().vk, b'1' as u32);
    }

    #[test]
    fn keys_people_type_all_day_are_refused() {
        for bad in [
            "Space",
            "Shift+A",
            "Alt+Space",
            "Ctrl+Alt",
            "Ctrl+A+B",
            "Ctrl+Alt+Nope",
            "Ctrl+F25",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
