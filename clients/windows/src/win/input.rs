//! Input. Background mode: window messages posted to the bound target only
//! (the window under the point, or the target's focused window), checked
//! against the target's pid and start time; the pointer never moves.
//! Drive mode: SendInput records tagged with EVENT_TAG in dwExtraInfo,
//! refused while the user holds a modifier (keys the agent holds aside), kept
//! on the target's window in Private mode; what the agent holds is tracked
//! and released (`keys::drive`, `Input::release_all`).

use std::time::Duration;

use freefall_client_core::backend::Input;
use freefall_client_core::plan::{Held, PlannedEvent};
use freefall_client_core::privacy::TargetBinding;
use freefall_client_core::protocol::Mode;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS,
    KEYBDINPUT, MAPVK_VK_TO_VSC, MOUSE_EVENT_FLAGS, MOUSEINPUT, MapVirtualKeyW, SendInput, VIRTUAL_KEY, VkKeyScanExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GUITHREADINFO, GetCursorPos, GetForegroundWindow, GetGUIThreadInfo, GetSystemMetrics, GetWindowThreadProcessId,
    PostMessageW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WindowFromPoint,
};

use super::{monitor, probe};
use crate::background::{self, Msg};
use crate::keys::{self, EXTRA_INFO, Record};
use crate::winlist;

/// Holds what the agent holds down in drive mode, so the modifier guard
/// skips it and `release_all` lets go of it.
#[derive(Default)]
pub struct WinInput {
    held: Held,
    /// The layout the keys in `held` went down with (public #1561).
    held_layout: keys::HeldLayout<HKL>,
}

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("input: {what}: {e}")
}

/// The window is the bound instance's (same pid, same start time).
fn owned_by(h: HWND, target: TargetBinding) -> bool {
    !h.0.is_null() && probe::pid_of(h) == target.pid && probe::start_time(target.pid) == Some(target.start_time)
}

/// The target's control that takes keys: the thread's focus window; when
/// that is null (the app is in the background, so Windows reports no
/// focus), the caret's window, then the thread's active window, then the
/// topmost window. Each candidate must belong to the target.
fn focus_window(target: TargetBinding) -> Result<HWND, String> {
    let windows = probe::windows();
    let top = winlist::paint_order(&windows, target)
        .last()
        .map(|(h, _)| probe::hwnd(*h))
        .ok_or("off_target_window")?;
    // A Store app's input thread is its CoreWindow's, not the frame host's.
    let top = probe::hwnd(probe::owner_of(top).1);
    // SAFETY: plain queries on a window of the target.
    unsafe {
        let thread = GetWindowThreadProcessId(top, None);
        let mut gui = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let candidates = if GetGUIThreadInfo(thread, &mut gui).is_ok() {
            [gui.hwndFocus, gui.hwndCaret, gui.hwndActive].map(|h| h.0 as isize)
        } else {
            [0; 3]
        };
        let h = probe::hwnd(winlist::first_window(&candidates, top.0 as isize));
        if !owned_by(h, target) {
            return Err("off_target_window".into());
        }
        Ok(h)
    }
}

fn post(h: HWND, msg: u32, wparam: usize, lparam: isize) -> Result<(), String> {
    // SAFETY: PostMessageW copies the values; the window was checked to be the target's.
    unsafe { PostMessageW(Some(h), msg, WPARAM(wparam), LPARAM(lparam)) }.map_err(err("post"))
}

fn background(events: &[PlannedEvent], target: TargetBinding) -> Result<&'static str, String> {
    let msgs = background::messages(events)?;
    let mut focus: Option<HWND> = None;
    for m in msgs {
        match m {
            Msg::Mouse { msg, x, y, wparam } => {
                let screen = POINT {
                    x: x.floor() as i32,
                    y: y.floor() as i32,
                };
                // SAFETY: plain queries; the result is checked before use.
                let h = unsafe { WindowFromPoint(screen) };
                if !owned_by(h, target) {
                    return Err("off_target_window".into());
                }
                let mut client = screen;
                // SAFETY: valid window and out pointer.
                unsafe {
                    let _ = ScreenToClient(h, &mut client);
                }
                post(h, msg, wparam, background::point_lparam(client.x, client.y))?;
            }
            Msg::Wheel { msg, x, y, delta } => {
                let screen = POINT {
                    x: x.floor() as i32,
                    y: y.floor() as i32,
                };
                // SAFETY: as above.
                let h = unsafe { WindowFromPoint(screen) };
                if !owned_by(h, target) {
                    return Err("off_target_window".into());
                }
                post(
                    h,
                    msg,
                    ((delta as u16) as usize) << 16,
                    background::point_lparam(screen.x, screen.y),
                )?;
            }
            Msg::Key { msg, vk } => {
                let h = match focus {
                    Some(h) => h,
                    None => *focus.insert(focus_window(target)?),
                };
                // SAFETY: a pure mapping call.
                let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) };
                let extended = keys::EXTENDED_VKS.contains(&vk);
                post(h, msg, vk as usize, background::key_lparam(msg, scan, extended))?;
            }
            Msg::Char { unit } => {
                let h = match focus {
                    Some(h) => h,
                    None => *focus.insert(focus_window(target)?),
                };
                post(h, background::WM_CHAR, unit as usize, 1)?;
            }
            Msg::Sleep { ms } => std::thread::sleep(Duration::from_millis(ms)),
        }
    }
    Ok("pid-events")
}

fn input(r: &Record) -> Option<INPUT> {
    Some(match *r {
        Record::Mouse { dx, dy, data, flags } => INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: data as u32,
                    dwFlags: MOUSE_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: EXTRA_INFO,
                },
            },
        },
        Record::Key { vk, scan, flags } => INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: scan,
                    dwFlags: KEYBD_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: EXTRA_INFO,
                },
            },
        },
        Record::Sleep { .. } => return None,
    })
}

/// One SendInput call; returns how many records Windows accepted.
fn send(records: &[Record]) -> usize {
    let inputs: Vec<INPUT> = records.iter().filter_map(input).collect();
    if inputs.is_empty() {
        return records.len();
    }
    // SAFETY: a slice of fully initialized INPUT records.
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) as usize }
}

/// The virtual screen and the foreground thread's keyboard layout.
fn screen_and_layout() -> (keys::VirtualScreen, HKL) {
    // SAFETY: system metrics and the foreground thread's layout are plain reads.
    unsafe {
        let screen = [
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        ];
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        (screen, GetKeyboardLayout(thread))
    }
}

fn layout_fn(layout: HKL) -> impl Fn(char) -> Option<i16> {
    move |c| {
        let mut units = [0u16; 2];
        // SAFETY: VkKeyScanExW is a pure lookup in the layout.
        (c.encode_utf16(&mut units).len() == 1).then(|| unsafe { VkKeyScanExW(units[0], layout) })
    }
}

impl WinInput {
    fn drive(&mut self, events: &[PlannedEvent], target: Option<TargetBinding>) -> Result<&'static str, String> {
        // SAFETY: GetAsyncKeyState only reads key state.
        keys::modifier_guard(
            &|vk| unsafe { GetAsyncKeyState(vk as i32) } < 0,
            &keys::held_vks(&self.held),
        )?;
        if let Some(target) = target {
            // Private mode: the pointer and the keys stay on the bound app,
            // as in background mode. Checked before anything is sent.
            let mut cursor = POINT::default();
            // SAFETY: plain reads; results are checked before use.
            let (cursor, front) = unsafe {
                let _ = GetCursorPos(&mut cursor);
                (cursor, GetForegroundWindow())
            };
            let on_target = |x: f64, y: f64| {
                // SAFETY: a plain query; the window is checked against the target.
                owned_by(
                    unsafe {
                        WindowFromPoint(POINT {
                            x: x.floor() as i32,
                            y: y.floor() as i32,
                        })
                    },
                    target,
                )
            };
            keys::require_on_target(
                events,
                (cursor.x as f64, cursor.y as f64),
                &on_target,
                owned_by(front, target),
            )?;
        }
        let (screen, front_layout) = screen_and_layout();
        let layout = self.held_layout.for_batch(front_layout);
        // Checked again before each typed character after the first (#939
        // review): Esc, a takeover, a held modifier or another window in
        // front stops the line within one pause.
        let user_input = monitor::user_input_count;
        // SAFETY: GetAsyncKeyState only reads key state.
        let modifiers =
            |held: &Held| keys::modifier_guard(&|vk| unsafe { GetAsyncKeyState(vk as i32) } < 0, &keys::held_vks(held));
        // SAFETY: a plain read.
        let front = || unsafe { GetForegroundWindow() }.0 as isize;
        let on_target = |w: isize| target.is_none_or(|t| owned_by(HWND(w as *mut _), t));
        let mut watch = keys::TypingWatch::new(&user_input, &modifiers, &front, &on_target);
        let driven = keys::drive(
            events,
            screen,
            &layout_fn(layout),
            &mut self.held,
            &mut send,
            &mut |ms| std::thread::sleep(Duration::from_millis(ms)),
            &mut |ms, held| {
                std::thread::sleep(Duration::from_millis(ms));
                watch.check(held)
            },
        );
        self.held_layout.after_batch(&self.held, layout);
        driven?;
        Ok("hid-events")
    }
}

impl Input for WinInput {
    fn name(&self) -> &'static str {
        "win32"
    }

    /// `open "chrome"` or `open "https://…"`: the shell's own "open" verb,
    /// which finds programs through App Paths and sends addresses to the
    /// default browser. The session allowed only a plain program name or an
    /// https address (session::open_target_ok); nothing else reaches here.
    fn open(&mut self, target: &str) -> Result<(), String> {
        use windows::core::w;
        if !freefall_client_core::session::open_target_ok(target) {
            return Err("bad_command: open takes a program name or an https address".into());
        }
        let target = target.trim();
        if freefall_client_core::session::is_settings_page(target) {
            shell(w!("open"), target)?;
            // Settings has one window, in every language of Windows.
            return wait_for_window(&["SystemSettings".to_string()], target);
        }
        if let Some(path) = folder(target)? {
            // "explore" works on folders only: a file could never start here.
            shell(w!("explore"), &path)?;
            return wait_for_folder(&path);
        }
        if !target.starts_with("https://") {
            // A program name: App Paths and PATH first, then the Start menu
            // (Store apps such as Clipchamp, Photos, WhatsApp). Then wait for
            // its window and bring it forward, so the next turn sees the app
            // and not the screen from before it opened (Gate E).
            let how = super::start_apps::open_by_name(target)?;
            let mut names = vec![target.to_string()];
            if let Some(app) = how.strip_prefix("start_app:") {
                names.push(app.to_string());
            }
            names.extend(crate::start_apps::aliases(&super::start_apps::list(), target));
            return wait_for_window(&names, target);
        }
        shell(w!("open"), target)
    }

    /// Drive's `open "Claude"` with Claude running: restore and raise its
    /// window, then check Windows really put it in front.
    fn focus_app(&mut self, name: &str) -> Result<bool, String> {
        use super::probe;
        let raws = probe::raw_windows();
        // The names the model sees in the open apps come first.
        let found = crate::winlist::window_of_app(&raws, name, &probe::image_path, &probe::app_name)
            .or_else(|| crate::winlist::focus_candidate(&raws, name, &probe::image_path, &probe::title))
            .or_else(|| {
                // What the user calls it may not be its program or title
                // ("WPS Excel" runs as et.exe): the Start menu's names for it.
                crate::start_apps::aliases(&super::start_apps::list(), name)
                    .iter()
                    .find_map(|a| crate::winlist::focus_candidate(&raws, a, &probe::image_path, &probe::title))
            });
        let Some(h) = found else {
            return Ok(false);
        };
        bring_to_front(probe::hwnd(h));
        // A window minimized for a while is paged back in first: up to 2.5 s,
        // asking Windows once more on the way.
        let started = std::time::Instant::now();
        let deadline = started + std::time::Duration::from_millis(2500);
        let mut again = true;
        loop {
            if in_front(probe::hwnd(h)) {
                crate::diag::line("focus", &format!("{name:?} brought to the front"));
                return Ok(true);
            }
            if std::time::Instant::now() >= deadline {
                crate::diag::line("focus", &format!("{name:?} stayed behind"));
                return Err(format!(
                    "focus_failed: Windows kept {name:?} behind another window; click its taskbar button once"
                ));
            }
            if again && started.elapsed() >= std::time::Duration::from_millis(800) {
                again = false;
                bring_to_front(probe::hwnd(h));
            }
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
    }

    /// The pointer in global (physical) pixels, for client.state.
    fn pointer(&self) -> Option<(f64, f64)> {
        let mut p = POINT::default();
        // SAFETY: writes the cursor position into `p`.
        unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p) }.ok()?;
        Some((f64::from(p.x), f64::from(p.y)))
    }

    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        match mode {
            Mode::Background => background(events, target.ok_or("no_target_app")?),
            Mode::Drive => self.drive(events, target),
            Mode::DryRun | Mode::Guide => Err("bad_command: nothing is posted in this mode".into()),
        }
    }

    fn held(&self) -> Vec<String> {
        self.held.names()
    }

    fn release_all(&mut self) -> Result<Vec<String>, String> {
        self.release_with(keys::release_records)
    }

    fn let_go(&mut self) -> Result<Vec<String>, String> {
        self.release_with(keys::let_go_records)
    }
}

type Records = fn(&Held, keys::VirtualScreen, &dyn Fn(char) -> Option<i16>) -> Vec<keys::Record>;

impl WinInput {
    fn release_with(&mut self, records_for: Records) -> Result<Vec<String>, String> {
        if self.held.is_empty() {
            return Ok(Vec::new());
        }
        let names = self.held.names();
        let (screen, front_layout) = screen_and_layout();
        let layout = self.held_layout.for_release(front_layout);
        let records = records_for(&self.held, screen, &layout_fn(layout));
        // Forget them either way: retrying a blocked release would only repeat.
        self.held.clear();
        if send(&records) < records.len() {
            return Err(format!("input: Windows blocked releasing {}", names.join(", ")));
        }
        Ok(names)
    }
}

/// Restore a minimized window and make it the foreground window. Windows
/// lets a process set the foreground only while it shares input with the
/// current foreground thread, so the calls run attached to that thread.
/// The one record it sends is empty and tagged like all of ours.
/// How long a started app gets to show a window.
const OPEN_WINDOW_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// After a start: wait for a window of the app (by any of `names`), raise
/// it and check it is in front. A slow app is an error the model reads,
/// never a reason to start it a second time.
fn wait_for_window(names: &[String], target: &str) -> Result<(), String> {
    use super::probe;
    let deadline = std::time::Instant::now() + OPEN_WINDOW_WAIT;
    loop {
        let raws = probe::raw_windows();
        if let Some(h) = names
            .iter()
            .find_map(|n| crate::winlist::focus_candidate(&raws, n, &probe::image_path, &probe::title))
        {
            bring_to_front(probe::hwnd(h));
            std::thread::sleep(std::time::Duration::from_millis(150));
            if in_front(probe::hwnd(h)) {
                crate::diag::line("open", &format!("{target:?} is open and in front"));
            } else {
                crate::diag::line("open", &format!("{target:?} opened behind another window"));
            }
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            crate::diag::line("open", &format!("{target:?} started, no window within 10 s"));
            return Err(format!(
                "app_window_missing: Windows started {target:?} but no window appeared within 10 s. \
                 Wait and look at the next screenshot; do not open it again"
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}

/// Hand `target` to the Windows shell with `verb`: no arguments, ever.
fn shell(verb: windows::core::PCWSTR, target: &str) -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    // SAFETY: plain strings that outlive the call.
    let r = unsafe {
        ShellExecuteW(
            None,
            verb,
            &windows::core::HSTRING::from(target),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW returns a value above 32 on success.
    if r.0 as isize > 32 {
        Ok(())
    } else {
        Err(format!("Windows could not open {target:?}"))
    }
}

/// The folder `target` means: one of the user's own by name, or a full path
/// to a folder that is there. None: not a folder's name at all.
fn folder(target: &str) -> Result<Option<String>, String> {
    use freefall_client_core::session::{is_folder_path, known_folder};
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{
        FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Videos,
        KF_FLAG_DEFAULT, SHGetKnownFolderPath,
    };
    if is_folder_path(target) {
        let path = target.replace('/', "\\");
        return if std::path::Path::new(&path).is_dir() {
            Ok(Some(path))
        } else {
            Err("open_not_found: there is no such folder".into())
        };
    }
    let id = match known_folder(target) {
        Some("downloads") => FOLDERID_Downloads,
        Some("documents") => FOLDERID_Documents,
        Some("desktop") => FOLDERID_Desktop,
        Some("pictures") => FOLDERID_Pictures,
        Some("music") => FOLDERID_Music,
        Some("videos") => FOLDERID_Videos,
        _ => return Ok(None),
    };
    // SAFETY: the shell allocates the path; it is copied, then freed once.
    unsafe {
        let p = SHGetKnownFolderPath(&id, KF_FLAG_DEFAULT, None).map_err(|e| format!("open_not_found: {e}"))?;
        let path = p.to_string();
        CoTaskMemFree(Some(p.0 as *const _));
        path.map(Some).map_err(|e| format!("open_not_found: {e}"))
    }
}

/// Wait for the File Explorer window of `path` and raise it. Its title is the
/// folder's display name, which Windows may translate: then the newest
/// Explorer window, the topmost one, is it.
fn wait_for_folder(path: &str) -> Result<(), String> {
    use super::probe;
    let name = path
        .trim_end_matches('\\')
        .rsplit('\\')
        .next()
        .unwrap_or(path)
        .to_lowercase();
    let started = std::time::Instant::now();
    loop {
        std::thread::sleep(std::time::Duration::from_millis(200));
        let raws = probe::raw_windows();
        let explorers: Vec<_> = raws
            .iter()
            .filter(|w| w.class == "CabinetWClass" && w.visible && !w.cloaked)
            .collect();
        let named = explorers
            .iter()
            .find(|w| probe::title(w.hwnd).to_lowercase().contains(&name));
        let waited = started.elapsed();
        let any = explorers.first().filter(|_| waited > std::time::Duration::from_secs(2));
        if let Some(w) = named.or(any) {
            bring_to_front(probe::hwnd(w.hwnd));
            crate::diag::line("open", "a folder is open");
            return Ok(());
        }
        if waited > std::time::Duration::from_secs(8) {
            return Err("app_window_missing: the folder was opened but shows no window yet".into());
        }
    }
}

fn bring_to_front(h: windows::Win32::Foundation::HWND) {
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, IsIconic, SW_RESTORE, SetForegroundWindow,
        ShowWindow,
    };
    // SAFETY: plain window-manager calls on a window handle from EnumWindows;
    // each fails harmlessly when the window is gone. Attach and detach pair up.
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        let fg = GetForegroundWindow();
        let fg_thread = GetWindowThreadProcessId(fg, None);
        let me = GetCurrentThreadId();
        let attached = fg_thread != 0 && fg_thread != me && AttachThreadInput(me, fg_thread, true).as_bool();
        // Windows lets only the process of the last input raise a window. An
        // empty, tagged mouse record (no move, no button) makes that us.
        send(&[Record::Mouse {
            dx: 0,
            dy: 0,
            data: 0,
            flags: 0,
        }]);
        let _ = BringWindowToTop(h);
        let _ = SetForegroundWindow(h);
        let _ = SetFocus(Some(h));
        if attached {
            let _ = AttachThreadInput(me, fg_thread, false);
        }
    }
}

/// `h` (or a window it owns, such as a dialog) is the foreground window.
fn in_front(h: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOTOWNER, GetAncestor, GetForegroundWindow};
    // SAFETY: plain queries.
    unsafe {
        let fg = GetForegroundWindow();
        !fg.is_invalid() && (fg == h || GetAncestor(fg, GA_ROOTOWNER) == GetAncestor(h, GA_ROOTOWNER))
    }
}
