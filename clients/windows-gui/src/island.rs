//! The Island: a small always-on-top pill, top-center on the primary
//! monitor, that shows what Freefall is doing (working, listening, a
//! question, done) and turns into the command bar on the hotkey, on the
//! monitor that holds the cursor. The chat window stays as the drawer
//! (history, settings, the raw log).
//!
//! Its page is `ui/island.html`. It never takes focus except as the command
//! bar, which hands focus back to the app the user was in before a task
//! runs (Drive types there). It is left out of screen captures, so the
//! model never sees it. This file: the page's messages to the app, which
//! the app handles itself (the rest go to the controller), OS-neutral.

use serde::Deserialize;

/// Messages from the island page that the app handles.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum FromIsland {
    /// The pill's size and corner radius in CSS pixels: the window follows it.
    IslandSize {
        w: f64,
        h: f64,
        #[serde(default)]
        r: f64,
    },
    /// Close the command bar; focus goes back to the app it came from.
    BarClose,
    /// Run from the command bar: focus goes back first, then the task runs.
    BarRun {
        text: String,
        mode: String,
        #[serde(default)]
        drive_ok: bool,
    },
    /// Open the chat window (the drawer).
    OpenDrawer,
    /// The chat window's language, for the island too ("ar" or "en").
    Lang { lang: String },
}

/// Sizes the window may take, in CSS pixels: a bad message cannot make a
/// window that covers the screen or vanishes.
pub const MIN: (f64, f64) = (24.0, 6.0);
pub const MAX: (f64, f64) = (720.0, 420.0);

/// The island's message in `body`, or None (a message for the controller).
pub fn parse(body: &str) -> Option<FromIsland> {
    let m: FromIsland = serde_json::from_str(body).ok()?;
    match m {
        FromIsland::IslandSize { w, h, r } if w.is_finite() && h.is_finite() && r.is_finite() => {
            let (w, h) = (w.clamp(MIN.0, MAX.0), h.clamp(MIN.1, MAX.1));
            Some(FromIsland::IslandSize {
                w,
                h,
                r: r.clamp(0.0, w.min(h) / 2.0),
            })
        }
        FromIsland::IslandSize { .. } => None,
        FromIsland::Lang { lang } if lang == "ar" || lang == "en" => Some(FromIsland::Lang { lang }),
        FromIsland::Lang { .. } => None,
        m => Some(m),
    }
}

/// The controller's `run` for a command-bar request (Plan only or Drive;
/// "In one app" needs the app picker in the chat window).
pub fn run_body(text: &str, mode: &str, drive_ok: bool) -> Option<String> {
    let mode = match mode {
        "plan" | "show" | "drive" => mode,
        _ => return None,
    };
    Some(
        serde_json::json!({
            "t": "run",
            "text": text,
            "mode": mode,
            "app": "",
            // Drive runs only after the bar's own Drive question was answered yes.
            "drive_ok": mode == "drive" && drive_ok,
        })
        .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn island_messages_are_the_apps_and_the_rest_go_to_the_controller() {
        assert_eq!(
            parse(r#"{"t":"island_size","w":300.5,"h":44}"#),
            Some(FromIsland::IslandSize {
                w: 300.5,
                h: 44.0,
                r: 0.0
            })
        );
        assert_eq!(parse(r#"{"t":"bar_close"}"#), Some(FromIsland::BarClose));
        assert_eq!(parse(r#"{"t":"open_drawer"}"#), Some(FromIsland::OpenDrawer));
        assert_eq!(
            parse(r#"{"t":"bar_run","text":"افتح كروم","mode":"drive","drive_ok":true}"#),
            Some(FromIsland::BarRun {
                text: "افتح كروم".into(),
                mode: "drive".into(),
                drive_ok: true
            })
        );
        assert_eq!(parse(r#"{"t":"answer","id":1,"text":"y"}"#), None);
        assert_eq!(parse(r#"{"t":"stop"}"#), None);
        assert_eq!(parse("not json"), None);
        assert_eq!(
            parse(r#"{"t":"lang","lang":"ar"}"#),
            Some(FromIsland::Lang { lang: "ar".into() })
        );
        assert_eq!(parse(r#"{"t":"lang","lang":"<script>"}"#), None);
        assert_eq!(
            parse(r#"{"t":"island_size","w":100,"h":30,"r":999}"#),
            Some(FromIsland::IslandSize {
                w: 100.0,
                h: 30.0,
                r: 15.0
            })
        );
    }

    #[test]
    fn sizes_are_kept_sane() {
        assert_eq!(
            parse(r#"{"t":"island_size","w":99999,"h":0}"#),
            Some(FromIsland::IslandSize {
                w: MAX.0,
                h: MIN.1,
                r: 0.0
            })
        );
        assert_eq!(parse(r#"{"t":"island_size","w":1e999,"h":10}"#), None);
    }

    #[test]
    fn the_bar_runs_plan_or_drive_and_drive_only_with_its_yes() {
        let v: serde_json::Value = serde_json::from_str(&run_body("x", "drive", false).unwrap()).unwrap();
        assert_eq!(v["drive_ok"], false);
        let v: serde_json::Value = serde_json::from_str(&run_body("x", "drive", true).unwrap()).unwrap();
        assert_eq!(v["drive_ok"], true);
        let v: serde_json::Value = serde_json::from_str(&run_body("x", "plan", true).unwrap()).unwrap();
        assert_eq!(v["drive_ok"], false, "only Drive carries it");
        assert!(run_body("x", "app", false).is_none());
        let parsed = crate::msg::parse(&run_body("hi", "plan", false).unwrap()).unwrap();
        assert!(
            matches!(parsed, crate::msg::FromUi::Run { .. }),
            "the controller accepts it"
        );
    }
}
