//! Give focus back after a question. In Drive mode the agent types into
//! whatever has focus; the window comes forward for a confirmation, so
//! after the answer the app that had focus must get it back, or the next
//! key would land in Freefall's own window. OS-neutral: window handles are
//! integers here; `app.rs` asks Windows and restores.

/// The window to give focus back to after the open question.
#[derive(Debug, Default)]
pub struct FocusKeeper {
    saved: Option<isize>,
}

impl FocusKeeper {
    /// A question is about to bring our window forward. `foreground`: the
    /// window that has focus now (0: none); `ours`: Freefall's window.
    pub fn before_question(&mut self, foreground: isize, ours: isize) {
        // Keep the first: a second question before the first closed must
        // not save Freefall's own window.
        if self.saved.is_none() && foreground != 0 && foreground != ours {
            self.saved = Some(foreground);
        }
    }

    /// The question closed: the window to restore, once.
    pub fn after_question(&mut self) -> Option<isize> {
        self.saved.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_goes_back_to_the_app_that_had_it() {
        let mut k = FocusKeeper::default();
        k.before_question(0x1234, 0x99);
        assert_eq!(k.after_question(), Some(0x1234));
        assert_eq!(k.after_question(), None, "once");
    }

    #[test]
    fn nothing_to_restore_when_freefall_or_nothing_had_focus() {
        let mut k = FocusKeeper::default();
        k.before_question(0x99, 0x99);
        assert_eq!(k.after_question(), None);
        k.before_question(0, 0x99);
        assert_eq!(k.after_question(), None);
    }

    #[test]
    fn a_second_question_keeps_the_first_app() {
        let mut k = FocusKeeper::default();
        k.before_question(0x1234, 0x99);
        k.before_question(0x99, 0x99);
        assert_eq!(k.after_question(), Some(0x1234));
    }
}
