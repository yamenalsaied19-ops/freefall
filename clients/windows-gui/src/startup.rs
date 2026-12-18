//! Where the window keeps its browser data, and what to say when it cannot
//! open. OS-neutral, so it is tested on any OS.

use std::ffi::OsString;
use std::path::PathBuf;

/// WebView2 keeps its profile (cache, local storage) in a user data folder.
/// By default that is next to the executable, which is under Program Files
/// and not writable by a normal user (E_ACCESSDENIED, 0x80070005). The app
/// uses `%LOCALAPPDATA%\Freefall\WebView2` instead; without LOCALAPPDATA,
/// the temp folder.
pub fn webview_data_dir(local_app_data: Option<OsString>) -> PathBuf {
    local_app_data
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Freefall")
        .join("WebView2")
}

/// The message when the window cannot be created. Only a missing runtime is
/// blamed on WebView2's installation; any other failure shows its real reason.
pub fn webview_failure(runtime_installed: bool, error: &str, data_dir: &std::path::Path) -> String {
    if runtime_installed {
        format!(
            "Freefall could not open its window.\n\nReason: {error}\n\nBrowser data folder: {}",
            data_dir.display()
        )
    } else {
        format!(
            "Freefall needs the Microsoft Edge WebView2 Runtime, which Windows 11 normally includes. \
             It was not found on this PC: install it from Microsoft and start Freefall again.\n\nDetails: {error}"
        )
    }
}

/// The message when the browser data folder cannot be created.
pub fn data_dir_failure(error: &str, data_dir: &std::path::Path) -> String {
    format!(
        "Freefall could not create its browser data folder:\n{}\n\nReason: {error}",
        data_dir.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_data_folder_is_under_local_app_data_not_program_files() {
        let d = webview_data_dir(Some(r"C:\Users\Yamen\AppData\Local".into()));
        assert_eq!(
            d,
            PathBuf::from(r"C:\Users\Yamen\AppData\Local")
                .join("Freefall")
                .join("WebView2")
        );
        assert!(!d.to_string_lossy().contains("Program Files"));
    }

    #[test]
    fn without_local_app_data_the_temp_folder() {
        for v in [None, Some(OsString::new())] {
            assert_eq!(
                webview_data_dir(v),
                std::env::temp_dir().join("Freefall").join("WebView2")
            );
        }
    }

    #[test]
    fn only_a_missing_runtime_blames_the_installation() {
        let dir = PathBuf::from(r"C:\Users\Y\AppData\Local\Freefall\WebView2");
        let denied =
            r#"WebView2 error: WindowsError(Error { code: HRESULT(0x80070005), message: "Access is denied." })"#;
        let m = webview_failure(true, denied, &dir);
        assert!(
            m.contains("Access is denied") && m.contains("Browser data folder") && !m.contains("install"),
            "{m}"
        );
        let m = webview_failure(false, "not found", &dir);
        assert!(m.contains("WebView2 Runtime") && m.contains("install"), "{m}");
        assert!(data_dir_failure("denied", &dir).contains(r"Freefall\WebView2"));
    }
}
