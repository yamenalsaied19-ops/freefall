//! The product's name as users see it: Qudra (قُدرة). Internal names stay
//! (the `freefall` crates, FREEFALL_* settings, %LOCALAPPDATA%\Freefall, the
//! Credential Manager entries "Freefall/…"), so keys and settings carry over.

pub const NAME: &str = "Qudra";
pub const NAME_AR: &str = "قُدرة";

/// A message written by the engine, which calls itself Freefall, with the
/// product's name instead (file names such as freefall-brain.cmd stay).
pub fn rename(text: &str) -> String {
    text.replace("Freefall", NAME)
}

/// The name in the page's language.
pub fn name(arabic: bool) -> &'static str {
    if arabic { NAME_AR } else { NAME }
}
