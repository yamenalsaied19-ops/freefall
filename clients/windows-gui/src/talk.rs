//! The hold-to-talk key (Windows only): a low-level keyboard hook on its own
//! thread feeds `ptt::Hold`, and each Start, Cancel or Send goes to the app.
//! The hook only watches: every key still reaches the app in front, so
//! Right Ctrl keeps working as Ctrl. Keys Freefall types itself (tagged
//! SendInput) never start or stop listening.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, MSG, SetWindowsHookExW, WH_KEYBOARD_LL, WM_KEYDOWN,
    WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

use crate::ptt::{Act, Hold, MAX_HOLD_MS};

type Sink = Box<dyn Fn(Act) + Send + Sync>;

static TALK_VK: AtomicU32 = AtomicU32::new(0xA3);
static HOLD: Mutex<Hold> = Mutex::new(Hold::new_const());
static SINK: OnceLock<Sink> = OnceLock::new();
static CLOCK: OnceLock<Instant> = OnceLock::new();

fn now() -> u64 {
    CLOCK.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn emit(act: Act) {
    if act != Act::Nothing
        && let Some(s) = SINK.get()
    {
        s(act);
    }
}

unsafe extern "system" fn keyboard(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for WH_KEYBOARD_LL with HC_ACTION, lparam points to a
        // KBDLLHOOKSTRUCT valid for this call.
        let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let ours = k.dwExtraInfo == freefall_windows::keys::EXTRA_INFO;
        let talk = TALK_VK.load(Ordering::Relaxed);
        let t = now();
        let act = match HOLD.lock() {
            Ok(mut h) => match wparam.0 as u32 {
                WM_KEYDOWN | WM_SYSKEYDOWN => h.key_down(k.vkCode, talk, ours, t),
                WM_KEYUP | WM_SYSKEYUP => h.key_up(k.vkCode, talk, ours, t),
                _ => Act::Nothing,
            },
            Err(_) => Act::Nothing,
        };
        emit(act);
    }
    // SAFETY: passes the event on unchanged.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Change the talk key (a virtual-key code from `ptt::parse`).
pub fn set_key(vk: u32) {
    TALK_VK.store(vk, Ordering::Relaxed);
}

/// End a hold that ran past MAX_HOLD_MS (call after that long).
pub fn time_up() {
    let act = HOLD.lock().map(|mut h| h.tick(now())).unwrap_or(Act::Nothing);
    emit(act);
}

/// How long a hold may last before `time_up` ends it.
pub const fn max_hold() -> std::time::Duration {
    std::time::Duration::from_millis(MAX_HOLD_MS)
}

/// Install the hook on its own thread. Err when Windows refuses it.
pub fn start(vk: u32, sink: impl Fn(Act) + Send + Sync + 'static) -> Result<(), String> {
    set_key(vk);
    if SINK.set(Box::new(sink)).is_err() {
        return Err("the talk key is already set up".into());
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("freefall-talk".into())
        .spawn(move || {
            // SAFETY: a hook owned by this thread, which runs the message
            // loop low-level hooks need, for the life of the app.
            unsafe {
                let module = GetModuleHandleW(None).ok().map(|m| HINSTANCE(m.0));
                match SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), module, 0) {
                    Ok(_) => {
                        let _ = tx.send(Ok(()));
                    }
                    Err(e) => {
                        let _ = tx.send(Err(format!("talk key: {}", e.message())));
                        return;
                    }
                }
                let mut m = MSG::default();
                while GetMessageW(&mut m, None, 0, 0).0 > 0 {}
            }
        })
        .map_err(|e| e.to_string())?;
    rx.recv_timeout(std::time::Duration::from_secs(2))
        .map_err(|_| "the talk key did not start".to_string())?
}
