//! For the app's trust settings: which app has the keyboard, and the text
//! of a browser's address bar.
//!
//! The address bar is found by structure, not by name (its name is
//! translated): a bounded walk of the browser window's own interface that
//! never enters web content (a Document element and everything under it),
//! so a page cannot plant a field that looks like an address bar. The first
//! edit field there with a value is the address bar in Chrome, Edge, Brave
//! and Firefox. Any doubt (a slow app, nothing found) is None, and the app
//! then asks as usual. Values are read only from that walk, never from a
//! password field.

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomation2, IUIAutomationElement, IUIAutomationValuePattern,
    UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_ValuePatternId,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
use windows::core::Interface;

use super::probe;

/// Most interface elements looked at, and how deep.
const MAX_NODES: usize = 250;
const MAX_DEPTH: usize = 12;

/// The program name (`chrome`, lowercase, no `.exe`) of the app with the
/// keyboard, and its window.
pub fn keyboard_app() -> Option<(String, isize)> {
    // SAFETY: plain queries about the foreground window.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let path = probe::image_path(pid)?;
        let file = path.rsplit(['\\', '/']).next()?.to_lowercase();
        let stem = file.strip_suffix(".exe").unwrap_or(&file).to_string();
        (!stem.is_empty()).then_some((stem, hwnd.0 as isize))
    }
}

/// The address bar's text in browser window `hwnd`, read within 500 ms.
pub fn address_text(hwnd: isize) -> Option<String> {
    // SAFETY: a UI Automation client of its own with short timeouts; reads
    // on this thread (COM is initialized by win::init for the run).
    unsafe {
        let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
        let u2 = uia.cast::<IUIAutomation2>().ok()?;
        u2.SetConnectionTimeout(500).ok()?;
        u2.SetTransactionTimeout(500).ok()?;
        let root = uia.ElementFromHandle(HWND(hwnd as *mut core::ffi::c_void)).ok()?;
        let walker = uia.ControlViewWalker().ok()?;
        let mut queue: std::collections::VecDeque<(IUIAutomationElement, usize)> = [(root, 0)].into();
        let mut seen = 0;
        while let Some((e, depth)) = queue.pop_front() {
            seen += 1;
            if seen > MAX_NODES {
                return None;
            }
            let ct = e.CurrentControlType().map(|c| c.0).unwrap_or(0);
            if ct == UIA_DocumentControlTypeId.0 {
                continue; // web content: never looked into
            }
            if ct == UIA_EditControlTypeId.0 && !e.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(true) {
                if let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    && let Ok(v) = p.CurrentValue()
                {
                    let v = v.to_string();
                    if !v.trim().is_empty() {
                        return Some(v.chars().take(2048).collect());
                    }
                }
                continue;
            }
            if depth >= MAX_DEPTH {
                continue;
            }
            let mut child = walker.GetFirstChildElement(&e).ok();
            while let Some(c) = child {
                child = walker.GetNextSiblingElement(&c).ok();
                queue.push_back((c, depth + 1));
            }
        }
        None
    }
}
