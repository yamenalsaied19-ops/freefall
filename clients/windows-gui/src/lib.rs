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
