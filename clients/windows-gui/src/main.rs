// No console window behind the app.
#![cfg_attr(windows, windows_subsystem = "windows")]

/// `freefall-gui.exe --build-id` prints the engine build this app needs
/// (scripts\\dev-windows.ps1 compares it with the engine's) and exits.
fn build_id_asked() -> bool {
    std::env::args().nth(1).as_deref() == Some("--build-id")
}

#[cfg(windows)]
fn main() {
    if build_id_asked() {
        println!("{}", freefall_gui::build::BUILD_ID);
        return;
    }
    freefall_gui::app::run();
}

#[cfg(not(windows))]
fn main() {
    if build_id_asked() {
        println!("{}", freefall_gui::build::BUILD_ID);
        return;
    }
    eprintln!("freefall-gui runs on Windows only");
    std::process::exit(2);
}
