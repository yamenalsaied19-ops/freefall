// No console window behind the app.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() {
    freefall_gui::app::run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("freefall-gui runs on Windows only");
    std::process::exit(2);
}
