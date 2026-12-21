//! Freefall for Windows, the app: a chat window and a tray icon around the
//! Windows client. The page (ui/index.html) is drawn by WebView2; tasks run
//! through `freefall_windows::run_real` on their own thread, with the screen
//! consent, the Drive yes and every confirmation asked in the window.
//!
//! Everything that decides something is OS-neutral and tested on any OS
//! (`msg`, `settings`, `bridge`, `task`, `controller`). `app` and `keys` only
//! call Windows and are compiled on Windows.

pub mod aim;
pub mod brand;
pub mod bridge;
pub mod build;
pub mod controller;
pub mod engine;
pub mod focus;
pub mod fonts;
pub mod hotkey;
pub mod island;
pub mod island_model;
pub mod ledger;
pub mod live_audio;
pub mod live_ui;
pub mod msg;
pub mod pill;
pub mod presets;
pub mod ptt;
pub mod settings;
pub mod sounds;
pub mod startup;
pub mod task;
pub mod tidy;
pub mod timeline;
pub mod tokens;
pub mod trust;
pub mod voice;

#[cfg(windows)]
pub mod app;
#[cfg(windows)]
pub mod backdrop;
#[cfg(windows)]
pub mod guide_win;
#[cfg(windows)]
pub mod island_uia;
#[cfg(windows)]
pub mod island_win;
#[cfg(windows)]
pub mod keys;
#[cfg(windows)]
pub mod mic;
#[cfg(windows)]
pub mod ring;
#[cfg(windows)]
pub mod talk;

/// The chat page.
pub const INDEX_HTML: &str = include_str!("../ui/index.html");
/// The Island and command bar page (`island.rs`).
pub const ISLAND_HTML: &str = include_str!("../ui/island.html");

#[cfg(test)]
mod page_tests {
    use super::INDEX_HTML;

    /// The page's script (between the last <script> and </script>).
    fn script() -> &'static str {
        let start = INDEX_HTML.rfind("<script>").expect("a script") + "<script>".len();
        &INDEX_HTML[start..INDEX_HTML[start..].find("</script>").unwrap() + start]
    }

    #[test]
    fn the_workbench_question_is_a_full_dialog_in_both_languages_with_deny_first() {
        let js = script();
        assert!(js.contains(r#"const wb = m.kind === "workbench" || web;"#));
        assert_eq!(js.matches("web_title:").count(), 2, "English and Arabic");
        assert_eq!(js.matches("web_body:").count(), 2);
        assert_eq!(js.matches("wb_title:").count(), 2, "English and Arabic");
        assert_eq!(js.matches("wb_body:").count(), 2);
        assert!(
            js.contains(r#"$("askNo").focus(); // Enter on its own never allows"#),
            "Deny is focused"
        );
        assert!(
            js.contains(r#"if (ask.left <= 0) answer("n");"#),
            "the countdown ends in no"
        );
        assert!(js.contains(r#"confirm && !wb && m.task"#), "never 'for this task'");
    }

    #[test]
    fn workbench_steps_and_done_words_are_drawn_as_text() {
        let js = script();
        assert!(js.contains(r#"case "work_step": addWorkStep(m); break;"#));
        for key in [
            "w_run_python",
            "w_read_file",
            "w_write_file",
            "w_list_dir",
            "w_web_open",
            "w_web_read",
            "w_web_click",
            "w_web_type",
            "w_web_select",
            "w_web_back",
            "w_web_scroll",
            "w_fetch",
            "v_done:",
        ] {
            assert_eq!(js.matches(key).count(), 2, "{key} in English and Arabic");
        }
        let work = &js[js.find("function addWorkStep").unwrap()..js.find("function badge(").unwrap()];
        assert!(!work.contains("innerHTML"), "model text is never markup");
    }
}
