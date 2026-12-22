//! The window and the tray icon. Windows only.
//!
//! One window with the chat page (WebView2) and a notification-area icon:
//! left click shows or hides the window, the menu has Open and Quit.
//! Closing the window hides it to the tray; Quit ends Freefall (a running
//! task stops with it and its brain exits with the app).
//!
//! While a task runs the window is left out of screen captures, so the
//! model never sees Freefall itself. The Island (`island.rs`) sits
//! top-center: it shows the work, a confirmation, listening and done, and
//! the global hotkey (Ctrl+Alt+Space, or the first free fallback) turns it
//! into the command bar; the chat window is the drawer. In Drive the window
//! steps aside for the island. Without the island (Windows refused its
//! window) Drive shrinks the window to a pill (`pill.rs`) and the hotkey
//! shows or hides it, as before.

use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::windows::WindowExtWindows;
use tao::window::{Icon as WindowIcon, Window, WindowBuilder};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon as TrayImage, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetForegroundWindow, GetWindowLongPtrW, IsWindow, MB_ICONERROR, MB_OK, MessageBoxW, SW_SHOWNOACTIVATE,
    SetForegroundWindow, SetWindowDisplayAffinity, SetWindowLongPtrW, ShowWindow, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
    WS_EX_NOACTIVATE,
};
use windows::core::PCWSTR;
use wry::{WebContext, WebViewBuilder};

use crate::bridge::Bridge;
use crate::controller::{AimFn, AppsFn, Controller, Effect, EnvFn, LaunchFn, Os, PillFn, Prefs, RunFn};
use crate::engine;
use crate::focus::FocusKeeper;
use crate::hotkey;
use crate::island::{self, FromIsland};
use crate::island_model::Model;
use crate::island_win::{self, Action, BarWin, NativeIsland};
use crate::keys::CredKeys;
use crate::msg::{self, AppInfo, FromUi, ToUi};
use crate::pill::{self, Edge, Layout, Slot};
use crate::ring::Ring;
use crate::startup;
use crate::{INDEX_HTML, ISLAND_HTML};
use freefall_windows::brain::Keeper;

enum Ev {
    Ui(Box<ToUi>),
    Tray(TrayIconEvent),
    Menu(MenuEvent),
    Hide,
    /// Settings were saved.
    Prefs(Prefs),
    /// The hotkey was pressed.
    Hotkey,
    /// Drive is about to point at the pill: move it, then answer.
    PillAway(mpsc::Sender<()>),
    /// A step is about to act there: show the aim ring.
    Aim(freefall_client_core::activity::Aiming),
    /// Draw the ring shown as this generation, this many ms in.
    AimFrame(u64, u32),
    /// Bring the window up and give it the keyboard.
    Show,
    /// The talk key: start, cancel or send a push to talk.
    Talk(crate::ptt::Act),
    /// A message from the command bar's page (or the chat page's language).
    Island(FromIsland),
    /// Every few seconds: hide the idle island during full-screen apps.
    IslandTick,
    /// Input from the native island (clicks, keys, its timer).
    IslandIn(island_win::Input),
    /// Two seconds after launch: is the island really on screen?
    IslandWatch,
    /// Show me: a drawing from the running task.
    Draw(freefall_client_core::draw::DrawCmd),
    /// Show me: the × of this mark was clicked.
    DrawDismiss(u64),
    /// Show me: drop faded marks.
    DrawTick,
    /// Show me: remove every mark (drawer, tray).
    DrawClear,
}

/// Windows' display language is Arabic.
fn arabic_ui() -> bool {
    // SAFETY: a plain query.
    let lang = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    lang & 0x3ff == 0x01
}

/// A message from either page: the island's own go to the app, the rest
/// to the controller.
fn handle_ipc(body: &str, controller: &Controller, send: &dyn Fn(Ev)) {
    if let Some(m) = island::parse(body) {
        send(Ev::Island(m));
        return;
    }
    match controller.handle(body) {
        Effect::Hide => send(Ev::Hide),
        Effect::Show => send(Ev::Show),
        Effect::Prefs(p) => send(Ev::Prefs(p)),
        Effect::OpenLogs => open_logs(),
        Effect::ClearDrawings => send(Ev::DrawClear),
        Effect::None => {}
    }
}

/// How long Drive waits for the pill to move out of the way.
const PILL_MOVE_WAIT: Duration = Duration::from_millis(300);
/// Posted to the hotkey thread: register the hotkey in `HotkeyThread::combo`.
const WM_APP_REREGISTER: u32 = 0x8000 + 1;
const HOTKEY_ID: i32 = 1;

fn hwnd(window: &Window) -> HWND {
    HWND(window.hwnd() as *mut core::ffi::c_void)
}

/// Leave the window out of screen captures (Windows 10 2004 and later), or
/// put it back. On older Windows this fails and the window stays visible
/// to captures, as before.
fn exclude_from_capture(window: &Window, exclude: bool) {
    let affinity = if exclude { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE };
    // SAFETY: our own window's handle.
    let _ = unsafe { SetWindowDisplayAffinity(hwnd(window), affinity) };
}

/// A window with WS_EX_NOACTIVATE is not given focus by a click, so a
/// click on the pill never takes the keyboard from the app Drive types in.
fn set_no_activate(window: &Window, on: bool) {
    let h = hwnd(window);
    // SAFETY: our own window's handle; only the NOACTIVATE bit changes.
    unsafe {
        let style = GetWindowLongPtrW(h, GWL_EXSTYLE);
        let bit = WS_EX_NOACTIVATE.0 as isize;
        let style = if on { style | bit } else { style & !bit };
        SetWindowLongPtrW(h, GWL_EXSTYLE, style);
    }
}

/// The window's size and place before it became the pill.
struct Saved {
    position: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    /// With the island, Drive hides the window instead: was it showing?
    visible: bool,
}

/// The window's pill state on the main thread.
struct PillState {
    layout: Layout,
    saved: Option<Saved>,
    edge: Edge,
    slot: Slot,
    always_on_top: bool,
    /// The island shows Drive's progress: the window steps aside instead
    /// of becoming the pill.
    island: bool,
}

impl PillState {
    /// Put the pill on `self.edge` of its monitor and share its rectangle.
    fn place(&self, window: &Window) {
        let Some(monitor) = window.current_monitor().or_else(|| window.primary_monitor()) else {
            return;
        };
        let (p, s) = (monitor.position(), monitor.size());
        let screen = [p.x, p.y, p.x + s.width as i32, p.y + s.height as i32];
        let k = window.scale_factor();
        let size = ((pill::PILL_W * k).round() as i32, (pill::PILL_H * k).round() as i32);
        let (x, y) = pill::place(screen, size, self.edge);
        window.set_outer_position(PhysicalPosition::new(x, y));
        self.slot.set(Some([x, y, x + size.0, y + size.1]));
    }

    /// Make the window match the layout: the pill, or the full window.
    fn apply(&mut self, window: &Window, webview: &wry::WebView) {
        let want = self.layout.pill();
        if want == self.saved.is_some() {
            return;
        }
        if self.island {
            if want {
                self.saved = Some(Saved {
                    position: window.outer_position().unwrap_or_default(),
                    size: window.inner_size(),
                    visible: window.is_visible() && !window.is_minimized(),
                });
                window.set_visible(false);
            } else if let Some(saved) = self.saved.take()
                && saved.visible
            {
                // Back as it was, without taking focus from the app in front.
                // SAFETY: our own window's handle.
                unsafe {
                    let _ = ShowWindow(hwnd(window), SW_SHOWNOACTIVATE);
                }
            }
            return;
        }
        if want {
            self.saved = Some(Saved {
                position: window.outer_position().unwrap_or_default(),
                size: window.inner_size(),
                visible: true,
            });
            self.edge = Edge::Top;
            window.set_decorations(false);
            window.set_resizable(false);
            window.set_min_inner_size(None::<LogicalSize<f64>>);
            window.set_inner_size(LogicalSize::new(pill::PILL_W, pill::PILL_H));
            window.set_always_on_top(true);
            set_no_activate(window, true);
            self.place(window);
            // Shown without taking focus from the app Drive works in.
            // SAFETY: our own window's handle.
            unsafe {
                let _ = ShowWindow(hwnd(window), SW_SHOWNOACTIVATE);
            }
        } else if let Some(saved) = self.saved.take() {
            self.slot.set(None);
            set_no_activate(window, false);
            window.set_decorations(true);
            window.set_resizable(true);
            window.set_min_inner_size(Some(LogicalSize::new(360.0, 460.0)));
            window.set_inner_size(saved.size);
            window.set_outer_position(saved.position);
            window.set_always_on_top(self.always_on_top);
        }
        let _ = webview.evaluate_script(&msg::script(&ToUi::Layout { pill: want }));
    }
}

/// The thread that owns the global hotkey: RegisterHotKey delivers
/// WM_HOTKEY to the registering thread's queue, so it runs its own loop.
struct HotkeyThread {
    id: u32,
    combo: Arc<Mutex<String>>,
}

impl HotkeyThread {
    fn start(combo: String, send: impl Fn(Ev) + Send + 'static) -> Option<HotkeyThread> {
        use windows::Win32::System::Threading::GetCurrentThreadId;
        use windows::Win32::UI::Input::KeyboardAndMouse::{HOT_KEY_MODIFIERS, RegisterHotKey, UnregisterHotKey};
        use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, WM_HOTKEY};

        let combo = Arc::new(Mutex::new(combo));
        let shared = combo.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("freefall-hotkey".into())
            .spawn(move || {
                let mut m = MSG::default();
                // SAFETY: creates this thread's message queue so posted
                // messages are not lost, then reads its id.
                let id = unsafe {
                    let _ = PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE);
                    GetCurrentThreadId()
                };
                let _ = tx.send(id);
                let register = |text: &str| {
                    // SAFETY: thread-level hotkey (no window); unregistering
                    // one that is not registered fails harmlessly.
                    unsafe {
                        let _ = UnregisterHotKey(None, HOTKEY_ID);
                    }
                    // The first candidate that registers wins; when none do,
                    // report the first (the one the user expects).
                    let tries = hotkey::candidates(text);
                    let mut result = None;
                    for (i, combo) in tries.iter().enumerate() {
                        let outcome = match hotkey::parse(combo) {
                            // SAFETY: as above.
                            Ok(k) => unsafe { RegisterHotKey(None, HOTKEY_ID, HOT_KEY_MODIFIERS(k.mods), k.vk) }
                                .map_err(|e| e.message()),
                            Err(e) => Err(e),
                        };
                        match outcome {
                            Ok(()) => {
                                result = Some((i, *combo, true, None));
                                break;
                            }
                            Err(e) if result.is_none() => result = Some((i, *combo, false, Some(e))),
                            Err(_) => {}
                        }
                    }
                    let (i, combo, ok, error) = result.unwrap_or((0, hotkey::DEFAULT, false, None));
                    freefall_windows::diag::line(
                        "hotkey",
                        &match (&error, ok) {
                            (_, true) if i > 0 => format!("{combo} active ({} was taken)", tries[0]),
                            (_, true) => format!("{combo} active"),
                            (e, false) => format!("{combo} not active: {}", e.as_deref().unwrap_or("unknown")),
                        },
                    );
                    send(Ev::Ui(Box::new(ToUi::Hotkey {
                        combo: combo.into(),
                        ok,
                        error,
                        taken: (ok && i > 0).then(|| tries[0].to_string()),
                    })));
                };
                register(&shared.lock().map(|c| c.clone()).unwrap_or_default());
                // SAFETY: a plain message loop on this thread's queue.
                while unsafe { GetMessageW(&mut m, None, 0, 0) }.as_bool() {
                    if m.message == WM_HOTKEY && m.wParam.0 == HOTKEY_ID as usize {
                        send(Ev::Hotkey);
                    } else if m.message == WM_APP_REREGISTER {
                        register(&shared.lock().map(|c| c.clone()).unwrap_or_default());
                    }
                }
            })
            .ok()?;
        let id = rx.recv_timeout(Duration::from_secs(2)).ok()?;
        Some(HotkeyThread { id, combo })
    }

    fn set(&self, text: &str) {
        use windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW;
        if let Ok(mut c) = self.combo.lock() {
            if *c == text {
                return;
            }
            *c = text.into();
        }
        // SAFETY: posts to the hotkey thread's queue.
        let _ = unsafe { PostThreadMessageW(self.id, WM_APP_REREGISTER, WPARAM(0), LPARAM(0)) };
    }
}

/// A 32x32 round icon: a blue disc with a white ring, drawn here so the app
/// ships no image file.
fn icon_rgba() -> (Vec<u8>, u32, u32) {
    const N: u32 = 32;
    let mut px = Vec::with_capacity((N * N * 4) as usize);
    let c = (N as f32 - 1.0) / 2.0;
    for y in 0..N {
        for x in 0..N {
            let d = ((x as f32 - c).powi(2) + (y as f32 - c).powi(2)).sqrt();
            let alpha = ((15.5 - d).clamp(0.0, 1.0) * 255.0) as u8;
            let ring = (8.0..=10.5).contains(&d);
            let (r, g, b) = if ring { (255, 255, 255) } else { (37, 99, 235) };
            px.extend_from_slice(&[r, g, b, alpha]);
        }
    }
    (px, N, N)
}

/// Shown when the app cannot start (no WebView2 runtime, for one).
fn fail(message: &str) -> ! {
    let text: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    let title: Vec<u16> = crate::brand::NAME.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: NUL-terminated strings that outlive the call.
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
    std::process::exit(1);
}

/// Whether the WebView2 runtime is installed: Windows answers with its
/// version, or an error when there is none. Asked only after the window failed.
fn webview2_runtime_installed() -> bool {
    use webview2_com::Microsoft::Web::WebView2::Win32::GetAvailableCoreWebView2BrowserVersionString;
    use windows::core::PWSTR;
    let mut version = PWSTR::null();
    // SAFETY: Windows writes a string it allocates into `version`; the app
    // exits right after this check, so the few bytes are not freed.
    let found = unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version) };
    found.is_ok() && !version.is_null()
}

/// About › Diagnostics: show the log folder in File Explorer.
fn open_logs() {
    let Some(dir) = freefall_windows::diag::current_file().and_then(|f| f.parent().map(std::path::Path::to_path_buf))
    else {
        return freefall_windows::diag::line("about", "no log folder to open");
    };
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (verb, path) = (wide("explore"), wide(&dir.display().to_string()));
    // SAFETY: NUL-terminated strings that outlive the call; our own folder.
    let r = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (r.0 as isize) <= 32 {
        freefall_windows::diag::line(
            "about",
            &format!("could not open the log folder (code {})", r.0 as isize),
        );
    }
}

/// Start an app by program name, as the Run dialog would (App Paths, PATH):
/// ShellExecute "open" with no arguments. The name is checked by the
/// controller to be a program name, never a path or a command line.
fn launch_app(name: &str) -> Result<(), String> {
    // App Paths and PATH first, then the Start menu's Store apps (Clipchamp,
    // Photos, WhatsApp). Never an error dialog from Windows.
    freefall_windows::win::start_apps::open_by_name(name).map(|_| ())
}

pub fn run() -> ! {
    use freefall_windows::diag;
    if let Some(dir) = diag::default_dir(std::env::var_os("LOCALAPPDATA")) {
        diag::init(&dir);
    }
    diag::line(
        "app",
        &format!(
            "start version={} build_id={} exe={}",
            env!("CARGO_PKG_VERSION"),
            crate::build::BUILD_ID,
            std::env::current_exe().unwrap_or_default().display()
        ),
    );
    let event_loop = EventLoopBuilder::<Ev>::with_user_event().build();
    let proxy: Arc<Mutex<EventLoopProxy<Ev>>> = Arc::new(Mutex::new(event_loop.create_proxy()));
    let send = {
        let proxy = proxy.clone();
        move |e: Ev| {
            if let Ok(p) = proxy.lock() {
                let _ = p.send_event(e);
            }
        }
    };

    let (rgba, w, h) = icon_rgba();
    let window = WindowBuilder::new()
        .with_title(crate::brand::NAME)
        .with_inner_size(LogicalSize::new(440.0, 680.0))
        .with_min_inner_size(LogicalSize::new(360.0, 460.0))
        .with_window_icon(WindowIcon::from_rgba(rgba.clone(), w, h).ok())
        // The drawer: hidden at launch (the tray and the island open it),
        // except on first run.
        .with_visible(false)
        // Never a transparent (blur-behind) window: its first-size surface
        // stayed white under Mica on Windows 11 (Gate B). Solid by default.
        .with_transparent(false)
        .build(&event_loop)
        .unwrap_or_else(|e| fail(&format!("{} cannot open its window: {e}", crate::brand::NAME)));
    let mut drawer_theme = crate::backdrop::theme();
    let drawer_mica = crate::backdrop::drawer_mica();
    crate::backdrop::title_bar(hwnd(&window), drawer_theme);
    let drawer_glass = drawer_mica && crate::backdrop::apply(hwnd(&window), crate::backdrop::Kind::Mica, drawer_theme);
    diag::line(
        "drawer",
        &format!(
            "Mica {}",
            if drawer_glass {
                "on (FREEFALL_DRAWER_MICA=1)"
            } else {
                "off (solid theme surface)"
            }
        ),
    );
    let page_rgba = |t| crate::backdrop::rgba(crate::tokens::page_rgb(t, &crate::backdrop::system()));

    let to_ui = {
        let send = send.clone();
        Arc::new(move |m: ToUi| send(Ev::Ui(Box::new(m))))
    };
    let bridge = Bridge::new(to_ui);
    // The engine (brain): started on the first task, kept for the next
    // ones, restarted when Settings change or it crashed, stopped on Quit.
    // Found next to the app or in %ProgramFiles%\Freefall when the app runs
    // from a build folder.
    let exe = std::env::current_exe().unwrap_or_default();
    let keeper: engine::Kept = Arc::new(Mutex::new(Keeper::installed(
        freefall_client_core::protocol::DEFAULT_BRAIN_URL,
        &exe,
    )));
    let run: RunFn = {
        let keeper = keeper.clone();
        Arc::new(
            move |a: &freefall_client_core::runner::Args, ui: freefall_windows::Ui, out: &mut dyn FnMut(String)| {
                engine::run(&keeper, a, ui, out, &|a, ui, out, kept| {
                    freefall_windows::run_real_on(a, ui, out, kept)
                })
            },
        )
    };
    // Live (Phase 4): the microphone and speaker (live_audio) for one Live
    // session on the brain the app keeps; the cap notice is spoken with
    // Windows' own offline voice before the speaker closes.
    let live: crate::controller::LiveFn = {
        let keeper = keeper.clone();
        Arc::new(
            move |setup: crate::controller::LiveSetup, ui: freefall_windows::Ui, out: &mut dyn FnMut(String)| {
                let ready = engine::ready(&keeper)?;
                let notice = setup.notice.clone();
                let audio = crate::live_audio::LiveAudio::start(setup.arabic, move |t| notice(t));
                let io = freefall_client_core::live::LiveIo {
                    mic: audio.mic_source(),
                    voice: audio.voice_sink(),
                    muted: setup.muted.clone(),
                    provider: Some(setup.provider.clone()),
                    speak: setup.speak,
                    budget_usd: setup.budget_usd,
                };
                let end = freefall_windows::run_live_on(
                    freefall_client_core::protocol::DEFAULT_BRAIN_URL,
                    ui,
                    io,
                    &mut *out,
                    Some(ready),
                );
                if matches!(&end, Ok(e) if e.reason.as_deref() == Some("daily_cap")) {
                    audio.say(crate::live_audio::cap_notice(setup.arabic), setup.arabic);
                }
                audio.stop();
                end
            },
        )
    };
    let set_env: EnvFn = Arc::new(freefall_windows::brain::set_extra_env);
    let apps: AppsFn = Arc::new(|| {
        freefall_windows::win::open_apps()
            .into_iter()
            .map(|c| AppInfo {
                name: c.name,
                title: c.title,
                windows: c.windows,
            })
            .collect()
    });
    let launch: LaunchFn = Arc::new(launch_app);
    // The pill's hook: Drive asks the window to move the pill out of the
    // pointer's way, and waits (briefly) for it to have moved.
    let slot = Slot::default();
    let pill_hook: PillFn = {
        let slot = slot.clone();
        let send = send.clone();
        Arc::new(move || {
            let send = send.clone();
            pill::avoider(
                slot.clone(),
                Arc::new(move || {
                    let (tx, rx) = mpsc::channel();
                    send(Ev::PillAway(tx));
                    let _ = rx.recv_timeout(PILL_MOVE_WAIT);
                }),
            )
        })
    };
    // The aim ring: the task's thread tells the window where the next step
    // acts; the ring shows on this thread (never blocking the task).
    let aim_hook: AimFn = {
        let send = send.clone();
        Arc::new(move || {
            let send = send.clone();
            Box::new(move |a: &freefall_client_core::activity::Aiming| send(Ev::Aim(a.clone())))
        })
    };
    // Show me: the task's thread hands each drawing to this thread's overlay.
    let draw_hook: crate::controller::DrawFn = {
        let send = send.clone();
        Arc::new(move || {
            let send = send.clone();
            Box::new(move |c: freefall_client_core::draw::DrawCmd| send(Ev::Draw(c)))
        })
    };
    // Where a confirmation's keys go, for the trust settings: the app with
    // the keyboard and, for a browser, the host its own address bar shows.
    let here: crate::trust::WhereFn = Arc::new(|| {
        let Some((app, hwnd)) = freefall_windows::win::browser::keyboard_app() else {
            return crate::trust::Where::default();
        };
        let host = crate::trust::BROWSERS
            .contains(&app.as_str())
            .then(|| freefall_windows::win::browser::address_text(hwnd))
            .flatten()
            .and_then(|t| crate::trust::host_from_address(&t));
        crate::trust::Where { app: Some(app), host }
    });
    let (settings_path, consent_path) = Controller::default_paths();
    let first_run = settings_path.as_ref().is_none_or(|p| !p.exists());
    let controller = Arc::new(Controller::new(
        bridge.clone(),
        Arc::new(CredKeys),
        settings_path,
        consent_path,
        Os {
            live: Some(live),
            speech_tool: Some(Arc::new(|action: &str, line: &mut dyn FnMut(&str)| {
                use std::io::BufRead;
                let exe = std::env::current_exe().map_err(|e| e.to_string())?;
                let python = freefall_windows::brain::find_python(&exe)
                    .ok_or("the engine's Python is not installed with this copy of Qudra")?;
                let mut child = freefall_windows::brain::tool(&python, &["speech-model", action, crate::voice::MODEL])
                    .spawn()
                    .map_err(|e| format!("speech model: {e}"))?;
                freefall_windows::brain::contain(&child);
                if let Some(out) = child.stdout.take() {
                    for l in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                        line(&l);
                    }
                }
                child.wait().map_err(|e| e.to_string())?;
                Ok(())
            })),
            key_tool: Some(Arc::new(|| {
                let exe = std::env::current_exe().map_err(|e| e.to_string())?;
                let python = freefall_windows::brain::find_python(&exe)
                    .ok_or("the engine's Python is not installed with this copy of Qudra")?;
                let mut cmd = freefall_windows::brain::tool(&python, &["check-keys"]);
                // The keys go in its environment, as the engine gets them.
                cmd.envs(freefall_windows::brain::extra_env());
                let child = cmd.spawn().map_err(|e| e.to_string())?;
                freefall_windows::brain::contain(&child);
                let out = child.wait_with_output().map_err(|e| e.to_string())?;
                Ok(String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .map(str::to_string)
                    .collect())
            })),
            run,
            set_env,
            apps,
            launch,
            pill: Some(pill_hook),
            aim: Some(aim_hook),
            draw: Some(draw_hook),
            here: Some(here),
        },
    ));
    let prefs = controller.prefs();
    window.set_always_on_top(prefs.always_on_top);
    // The hotkey's state is re-sent to the page whenever it loads.
    // Show me: the × and Clear drawings tell a running task's model.
    let control_for_draw = controller.clone();
    let hotkey_status: Arc<Mutex<Option<ToUi>>> = Arc::new(Mutex::new(None));

    // WebView2's user data folder in the user's profile, not next to the
    // executable in Program Files (not writable: "Access is denied").
    let data_dir = startup::webview_data_dir(std::env::var_os("LOCALAPPDATA"));
    if let Err(e) = std::fs::create_dir_all(&data_dir) {
        fail(&startup::data_dir_failure(&e.to_string(), &data_dir));
    }
    // Lives as long as the window: moved into the event loop below.
    let mut web_context = WebContext::new(Some(data_dir.clone()));

    // Both pages talk to the app the same way; a page that loads gets the
    // hotkey's state again.
    let make_ipc = || {
        let controller = controller.clone();
        let send = send.clone();
        let hotkey_status = hotkey_status.clone();
        move |req: wry::http::Request<String>| {
            let ready = matches!(msg::parse(req.body()), Ok(FromUi::Ready));
            handle_ipc(req.body(), &controller, &send);
            if ready && let Some(m) = hotkey_status.lock().ok().and_then(|s| s.clone()) {
                send(Ev::Ui(Box::new(m)));
            }
        }
    };
    let webview = {
        WebViewBuilder::new_with_web_context(&mut web_context)
            .with_html(INDEX_HTML)
            // Transparent only over Mica; otherwise the page's own colour from
            // the first frame (WebView2 paints white before the page loads).
            .with_transparent(drawer_glass)
            .with_background_color(page_rgba(drawer_theme))
            .with_initialization_script(crate::fonts::init_script())
            .with_initialization_script(crate::backdrop::look_init(drawer_theme, drawer_glass))
            .with_ipc_handler(make_ipc())
            .build(&window)
            .unwrap_or_else(|e| {
                let runtime_installed = webview2_runtime_installed();
                fail(&startup::webview_failure(runtime_installed, &e.to_string(), &data_dir))
            })
    };

    // The island: drawn natively, shown now. Without it (Windows refused
    // the window or Direct2D) the chat window opens and works as before.
    let mut island = match NativeIsland::new(Model::new(arabic_ui(), prefs.island_idle), {
        let send = send.clone();
        move |i| send(Ev::IslandIn(i))
    }) {
        Ok(i) => Some(i),
        Err(e) => {
            diag::line("island", &format!("not created: {e}; the chat window opens instead"));
            None
        }
    };
    if let Some(i) = island.as_mut() {
        i.refresh(&slot);
    }
    // The command bar: its own page and window, opened by the hotkey.
    let theme = island.as_ref().map_or_else(crate::backdrop::theme, |i| i.theme());
    let mut bar = match BarWin::new(&event_loop, &mut web_context, ISLAND_HTML, theme, make_ipc()) {
        Ok(b) => Some(b),
        Err(e) => {
            diag::line("bar", &format!("not created: {e}"));
            None
        }
    };
    if island.is_none() || first_run {
        window.set_visible(true);
    }
    {
        let send = send.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(2));
            send(Ev::IslandWatch);
            loop {
                std::thread::sleep(Duration::from_secs(2));
                send(Ev::IslandTick);
            }
        });
    }
    // Start the engine and check it is this app's build.
    controller.check_engine();
    {
        let send = send.clone();
        TrayIconEvent::set_event_handler(Some(move |e| send(Ev::Tray(e))));
    }
    {
        let send = send.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |e| send(Ev::Menu(e)))));
    }

    let open = MenuItem::new(format!("Open {}", crate::brand::NAME), true, None);
    let quit = MenuItem::new(format!("Quit {}", crate::brand::NAME), true, None);
    let (open_id, quit_id) = (open.id().clone(), quit.id().clone());
    let mut tray: Option<TrayIcon> = None;
    let mut focus = FocusKeeper::default();
    let mut pill_state = PillState {
        layout: Layout::default(),
        saved: None,
        edge: Edge::Top,
        slot: slot.clone(),
        always_on_top: prefs.always_on_top,
        island: island.is_some(),
    };
    let hotkeys = HotkeyThread::start(prefs.hotkey.clone(), send.clone());
    let mut ring = Ring::new();
    let started = std::time::Instant::now();
    let now_ms = move || started.elapsed().as_millis() as u64;
    let mut guide = {
        let send = send.clone();
        crate::guide_win::Guide::new(Box::new(move |key| send(Ev::DrawDismiss(key))))
    };
    let clear_drawings = MenuItem::new("Clear drawings", true, None);
    let clear_id = clear_drawings.id().clone();
    let mut sounds_on = prefs.sounds;
    let mut busy = false;
    let mut recording: Option<crate::mic::Recording> = None;
    let talk_vk = |name: &str| crate::ptt::parse(name).unwrap_or(0xA3);
    {
        let send = send.clone();
        match crate::talk::start(talk_vk(&prefs.talk_key), move |a| send(Ev::Talk(a))) {
            Ok(()) => diag::line(
                "talk",
                &format!(
                    "hold-to-talk key ready ({})",
                    if prefs.talk_key.is_empty() {
                        crate::ptt::DEFAULT
                    } else {
                        &prefs.talk_key
                    }
                ),
            ),
            Err(e) => diag::line("talk", &e),
        }
    }
    let chime = move |on: bool, s: crate::sounds::Sound| {
        if on {
            crate::sounds::play(s);
        }
    };
    if hotkeys.is_none()
        && let Ok(mut s) = hotkey_status.lock()
    {
        *s = Some(ToUi::Hotkey {
            combo: prefs.hotkey.clone(),
            ok: false,
            error: Some("the hotkey thread did not start".into()),
            taken: None,
        });
    }

    event_loop.run(move |event, _, control_flow| {
        let _ = &web_context;
        *control_flow = ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::Init) => {
                let menu = Menu::new();
                let _ = menu.append(&open);
                let _ = menu.append(&clear_drawings);
                let _ = menu.append(&PredefinedMenuItem::separator());
                let _ = menu.append(&quit);
                let (rgba, w, h) = icon_rgba();
                tray = TrayImage::from_rgba(rgba, w, h).ok().and_then(|icon| {
                    TrayIconBuilder::new()
                        .with_tooltip(format!("{} (Esc twice stops a task)", crate::brand::NAME))
                        .with_icon(icon)
                        .with_menu(Box::new(menu))
                        .with_menu_on_left_click(false)
                        .build()
                        .ok()
                });
            }
            Event::UserEvent(Ev::Ui(m)) => {
                let m = *m;
                let _ = webview.evaluate_script(&msg::script(&m));
                if let Some(b) = &bar {
                    b.script(&m);
                }
                if let Some(i) = island.as_mut() {
                    i.on(&m, &pill_state.slot);
                }
                match m {
                    // Left out of captures while a task runs; the pill in Drive.
                    ToUi::Busy { busy: b, drive } => {
                        busy = b;
                        let busy = b;
                        exclude_from_capture(&window, busy);
                        if !busy && let Some(r) = ring.as_mut() {
                            r.hide(None);
                        }
                        pill_state.layout.drive_running = busy && drive;
                        if !busy {
                            pill_state.layout.asking = false;
                        }
                        pill_state.apply(&window, &webview);
                    }
                    ToUi::Done { ok: true, .. } => chime(sounds_on, crate::sounds::Sound::Done),
                    ToUi::Hotkey { .. } => {
                        if let Ok(mut s) = hotkey_status.lock() {
                            *s = Some(m);
                        }
                    }
                    // A question needs the user: bring the window up, and
                    // remember which app had focus (Drive types into it).
                    // A confirmation: the island asks, on top, without taking
                    // the keyboard from the app Drive works in.
                    // The hotkey focuses it with Deny selected (the keyboard path).
                    ToUi::Ask { ref kind, .. } if island.is_some() && kind == "confirm" => {
                        chime(sounds_on, crate::sounds::Sound::NeedsYou);
                        if let Some(b) = bar.as_mut() {
                            b.hide();
                        }
                    }
                    ToUi::Ask { .. } => {
                        chime(sounds_on, crate::sounds::Sound::NeedsYou);
                        // SAFETY: reads the foreground window's handle only.
                        let fg = unsafe { GetForegroundWindow() };
                        focus.before_question(fg.0 as isize, window.hwnd());
                        pill_state.layout.asking = true;
                        pill_state.apply(&window, &webview);
                        window.set_visible(true);
                        window.set_minimized(false);
                        window.set_focus();
                    }
                    // Answered or timed out: that app gets focus back, so
                    // the next key does not land in Freefall's window.
                    ToUi::AskClosed { .. } => {
                        pill_state.layout.asking = false;
                        pill_state.apply(&window, &webview);
                        if let Some(h) = focus.after_question() {
                            let h = HWND(h as *mut core::ffi::c_void);
                            // SAFETY: the handle is checked to still be a window.
                            unsafe {
                                if IsWindow(Some(h)).as_bool() {
                                    let _ = SetForegroundWindow(h);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            Event::UserEvent(Ev::Hide) => window.set_visible(false),
            Event::UserEvent(Ev::Show) => {
                window.set_visible(true);
                window.set_minimized(false);
                window.set_focus();
            }
            // Hold-to-talk. Not while a task runs: one task at a time, and
            // Esc twice (not a voice) stops a running one.
            Event::UserEvent(Ev::Talk(act)) => {
                use crate::ptt::Act;
                let mut say = |on: bool| {
                    let m = ToUi::Listening { on };
                    let _ = webview.evaluate_script(&msg::script(&m));
                    if let Some(i) = island.as_mut() {
                        i.on(&m, &pill_state.slot);
                    }
                };
                match act {
                    Act::Start if !busy && recording.is_none() => {
                        recording = Some(crate::mic::start());
                        chime(sounds_on, crate::sounds::Sound::Listening);
                        say(true);
                        // The cap: a hold that never ends sends after 60 s.
                        std::thread::spawn(|| {
                            std::thread::sleep(crate::talk::max_hold());
                            crate::talk::time_up();
                        });
                    }
                    Act::Cancel => {
                        if let Some(r) = recording.take() {
                            r.cancel();
                            say(false);
                        }
                    }
                    Act::Send => {
                        if let Some(r) = recording.take() {
                            say(false);
                            match r.finish() {
                                Ok(pcm) if pcm.len() >= crate::mic::RATE as usize / 4 => {
                                    chime(sounds_on, crate::sounds::Sound::Heard);
                                    controller.hold_speech(pcm);
                                    let _ = webview.evaluate_script(&msg::script(&ToUi::Spoken));
                                }
                                Ok(_) => {}
                                Err(e) => {
                                    let _ = webview.evaluate_script(&msg::script(&ToUi::Line {
                                        kind: "error".into(),
                                        text: e,
                                    }));
                                    window.set_visible(true);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            Event::UserEvent(Ev::Aim(a)) => {
                if let Some(generation) = ring.as_mut().and_then(|r| r.show(&a)) {
                    // Frames for the spring, then the fade: about 60 a second
                    // while it moves, none while it holds still.
                    let send = send.clone();
                    std::thread::spawn(move || {
                        use crate::aim::{FRAME_MS, HOLD_MS, IN_MS, OUT_MS};
                        let mut t = FRAME_MS;
                        while t <= HOLD_MS + OUT_MS {
                            let wait = if (IN_MS..HOLD_MS).contains(&t) {
                                HOLD_MS - t
                            } else {
                                FRAME_MS
                            };
                            std::thread::sleep(Duration::from_millis(u64::from(wait)));
                            t += wait;
                            send(Ev::AimFrame(generation, t));
                        }
                    });
                }
            }
            Event::UserEvent(Ev::AimFrame(generation, t)) => {
                if let Some(r) = ring.as_mut() {
                    r.frame(generation, t);
                }
            }
            Event::UserEvent(Ev::PillAway(done)) => {
                if let Some(i) = island.as_mut() {
                    i.edge = i.edge.other();
                    i.refresh(&pill_state.slot);
                } else if pill_state.saved.is_some() {
                    pill_state.edge = pill_state.edge.other();
                    pill_state.place(&window);
                }
                let _ = done.send(());
            }
            Event::UserEvent(Ev::Prefs(p)) => {
                pill_state.always_on_top = p.always_on_top;
                sounds_on = p.sounds;
                crate::talk::set_key(talk_vk(&p.talk_key));
                if pill_state.saved.is_none() {
                    window.set_always_on_top(p.always_on_top);
                }
                if let Some(h) = &hotkeys {
                    h.set(&p.hotkey);
                }
                if let Some(i) = island.as_mut() {
                    i.model.idle = p.island_idle;
                    i.refresh(&pill_state.slot);
                }
            }
            // The pill stays as it is: showing or hiding the full window
            // in the middle of Drive would cover what the agent works on.
            // With the island, the hotkey opens or closes the command bar
            // (not while Drive works: the bar would take its keyboard).
            // With the island: a question open → the keyboard path (Deny
            // selected); otherwise the hotkey opens or closes the command
            // bar (not while Drive works: the bar would take its keyboard).
            Event::UserEvent(Ev::Hotkey) if island.is_some() => {
                let asking = island.as_ref().is_some_and(|i| i.model.asking().is_some());
                if asking {
                    if let Some(i) = island.as_mut() {
                        i.focus_ask(&pill_state.slot);
                    }
                } else if let Some(b) = bar.as_mut() {
                    if b.open {
                        b.raw(r#"window.ff({"t":"bar","on":false})"#);
                        b.hide();
                    } else if !(busy && pill_state.layout.drive_running) {
                        b.show(&[hwnd(&window)]);
                    }
                } else if window.is_visible() && !window.is_minimized() {
                    window.set_visible(false);
                } else {
                    window.set_visible(true);
                    window.set_minimized(false);
                    window.set_focus();
                }
            }
            Event::UserEvent(Ev::Island(m)) => match m {
                FromIsland::IslandSize { w, h, .. } => {
                    if let Some(b) = bar.as_mut() {
                        b.resize(w, h);
                    }
                }
                FromIsland::BarClose => {
                    if let Some(b) = bar.as_mut() {
                        b.hide();
                    }
                }
                // Focus goes back to the app the user was in first: Drive
                // and "type here" act there.
                FromIsland::BarRun { text, mode, drive_ok } => {
                    if let Some(b) = bar.as_mut() {
                        b.hide();
                    }
                    if let Some(body) = island::run_body(&text, &mode, drive_ok) {
                        handle_ipc(&body, &controller, &send);
                    }
                }
                FromIsland::OpenDrawer => {
                    window.set_visible(true);
                    window.set_minimized(false);
                    window.set_focus();
                }
                // Checked by island::parse: "ar" or "en" only.
                FromIsland::Lang { lang } => {
                    controller.set_arabic(lang == "ar");
                    if let Some(i) = island.as_mut() {
                        i.set_arabic(lang == "ar", &pill_state.slot);
                    }
                    if let Some(b) = &bar {
                        b.raw(&format!(r#"window.ff({{"t":"lang","lang":"{lang}"}})"#));
                    }
                }
            },
            Event::UserEvent(Ev::IslandIn(input)) => {
                let action = island.as_mut().and_then(|i| i.input(input, &pill_state.slot));
                // Light, dark or high contrast changed: the island has redrawn;
                // the drawer and the bar follow.
                if let Some(t) = island.as_ref().map(|i| i.theme()).filter(|t| *t != drawer_theme) {
                    drawer_theme = t;
                    crate::backdrop::title_bar(hwnd(&window), t);
                    let glass =
                        drawer_glass && crate::backdrop::apply(hwnd(&window), crate::backdrop::Kind::Mica, t);
                    if !drawer_glass {
                        let _ = webview.set_background_color(page_rgba(t));
                    }
                    let _ = webview.evaluate_script(&crate::backdrop::look_script(t, glass));
                    if let Some(b) = bar.as_mut() {
                        b.set_theme(t);
                    }
                }
                match action {
                    Some(Action::Answer(id, text)) => {
                        let body = serde_json::json!({"t": "answer", "id": id, "text": text}).to_string();
                        handle_ipc(&body, &controller, &send);
                    }
                    Some(Action::Stop) => handle_ipc(r#"{"t":"stop"}"#, &controller, &send),
                    Some(Action::Wait(keep)) => controller.wait_answer(keep),
                    Some(Action::LiveMute(m)) => controller.mute_live(m),
                    Some(Action::LiveStart) => {
                        // Live acts on the screen: the drawer asks Drive's question first.
                        window.set_visible(true);
                        window.set_minimized(false);
                        window.set_focus();
                        let _ = webview.evaluate_script(r#"window.ff({"t":"live_ask"})"#);
                    }
                    Some(Action::OpenDrawer) => {
                        window.set_visible(true);
                        window.set_minimized(false);
                        window.set_focus();
                    }
                    None => {}
                }
            }
            Event::UserEvent(Ev::IslandTick) => {
                if let Some(i) = island.as_mut() {
                    let now_idle = !busy && i.model.asking().is_none() && recording.is_none();
                    i.set_quiet(now_idle && island_win::quiet_time(), &pill_state.slot);
                }
            }
            // The watchdog: the island must really be on screen. One retry
            // with a new window; then the chat window opens and says why.
            Event::UserEvent(Ev::IslandWatch) => {
                if let Some(i) = island.as_mut() {
                    match i.check() {
                        None => diag::line("watchdog", if i.quiet() { "island hidden on purpose (quiet time)" } else { "island on screen" }),
                        Some(why) => {
                            diag::line("watchdog", &format!("island not on screen: {why}; making a new window"));
                            let retry = i.recreate(&pill_state.slot).err().or_else(|| i.check());
                            if let Some(why) = retry {
                                diag::line("watchdog", &format!("island still not on screen: {why}; opening the chat window"));
                                let m = ToUi::Line {
                                    kind: "error".into(),
                                    text: format!("Qudra's island could not appear ({why}). The chat window stays open. Details are in the log."),
                                };
                                let _ = webview.evaluate_script(&msg::script(&m));
                                window.set_visible(true);
                            } else {
                                diag::line("watchdog", "island on screen after the retry");
                            }
                        }
                    }
                }
            }
            Event::UserEvent(Ev::Hotkey) if pill_state.saved.is_none() => {
                if window.is_visible() && !window.is_minimized() {
                    window.set_visible(false);
                } else {
                    window.set_visible(true);
                    window.set_minimized(false);
                    window.set_focus();
                }
            }
            Event::UserEvent(Ev::Tray(TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            })) => {
                if window.is_visible() {
                    window.set_visible(false);
                } else {
                    window.set_visible(true);
                    window.set_focus();
                }
            }
            Event::UserEvent(Ev::Draw(cmd)) => {
                if let Some(g) = guide.as_mut() {
                    g.apply(cmd, now_ms());
                    bridge.send(ToUi::Drawings { count: g.board.marks.len() });
                    // Marks without `keep` fade: look again once they are due.
                    let send = send.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(freefall_client_core::draw::FADE_MS + 100));
                        send(Ev::DrawTick);
                    });
                }
            }
            Event::UserEvent(Ev::DrawTick) => {
                if let Some(g) = guide.as_mut() {
                    g.tick(now_ms());
                    bridge.send(ToUi::Drawings { count: g.board.marks.len() });
                }
            }
            Event::UserEvent(Ev::DrawDismiss(key)) => {
                if let Some(g) = guide.as_mut()
                    && let Some(id) = g.dismiss(key)
                {
                    freefall_windows::diag::line("draw", "a drawing was dismissed");
                    control_for_draw.drawings_removed(Some(id.into_iter().collect()));
                    bridge.send(ToUi::Drawings { count: g.board.marks.len() });
                }
            }
            Event::UserEvent(Ev::DrawClear) => {
                if let Some(g) = guide.as_mut()
                    && g.has_marks()
                {
                    g.apply(freefall_client_core::draw::DrawCmd::Clear, now_ms());
                    bridge.send(ToUi::Drawings { count: 0 });
                }
            }
            Event::UserEvent(Ev::Menu(e)) => {
                if e.id == clear_id {
                    control_for_draw.drawings_removed(None);
                    send(Ev::DrawClear);
                } else if e.id == open_id {
                    window.set_visible(true);
                    window.set_minimized(false);
                    window.set_focus();
                } else if e.id == quit_id {
                    bridge.deny_all();
                    engine::shutdown(&keeper);
                    tray.take();
                    *control_flow = ControlFlow::Exit;
                }
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => window.set_visible(false),
            _ => {}
        }
    })
}
