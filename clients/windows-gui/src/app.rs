//! The window and the tray icon. Windows only.
//!
//! One window with the chat page (WebView2) and a notification-area icon:
//! left click shows or hides the window, the menu has Open and Quit.
//! Closing the window hides it to the tray; Quit ends Freefall (a running
//! task stops with it and its brain exits with the app).

use std::sync::{Arc, Mutex};

use tao::dpi::LogicalSize;
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::windows::WindowExtWindows;
use tao::window::{Icon as WindowIcon, WindowBuilder};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon as TrayImage, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, IsWindow, MB_ICONERROR, MB_OK, MessageBoxW, SetForegroundWindow,
};
use windows::core::PCWSTR;
use wry::{WebContext, WebViewBuilder};

use crate::INDEX_HTML;
use crate::bridge::Bridge;
use crate::controller::{AppsFn, Controller, Effect, EnvFn, LaunchFn, Os, RunFn};
use crate::focus::FocusKeeper;
use crate::keys::CredKeys;
use crate::msg::{self, AppInfo, ToUi};
use crate::startup;

enum Ev {
    Ui(ToUi),
    Tray(TrayIconEvent),
    Menu(MenuEvent),
    Hide,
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
    let title: Vec<u16> = "Freefall".encode_utf16().chain(std::iter::once(0)).collect();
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

/// Start an app by program name, as the Run dialog would (App Paths, PATH):
/// ShellExecute "open" with no arguments. The name is checked by the
/// controller to be a program name, never a path or a command line.
fn launch_app(name: &str) -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let file: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let verb: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: NUL-terminated strings that outlive the call; no arguments.
    let r = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecute returns a value above 32 on success.
    if r.0 as isize > 32 {
        Ok(())
    } else {
        Err(format!("Windows could not start {name:?} (code {})", r.0 as isize))
    }
}

pub fn run() -> ! {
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
        .with_title("Freefall")
        .with_inner_size(LogicalSize::new(440.0, 680.0))
        .with_min_inner_size(LogicalSize::new(360.0, 460.0))
        .with_window_icon(WindowIcon::from_rgba(rgba.clone(), w, h).ok())
        .build(&event_loop)
        .unwrap_or_else(|e| fail(&format!("Freefall cannot open its window: {e}")));

    let to_ui = {
        let send = send.clone();
        Arc::new(move |m: ToUi| send(Ev::Ui(m)))
    };
    let bridge = Bridge::new(to_ui);
    let run: RunFn = Arc::new(
        |a: &freefall_client_core::runner::Args, ui: freefall_windows::Ui, out: &mut dyn FnMut(String)| {
            freefall_windows::run_real(a, ui, out)
        },
    );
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
    let (settings_path, consent_path) = Controller::default_paths();
    let controller = Arc::new(Controller::new(
        bridge.clone(),
        Arc::new(CredKeys),
        settings_path,
        consent_path,
        Os {
            run,
            set_env,
            apps,
            launch,
        },
    ));

    // WebView2's user data folder in the user's profile, not next to the
    // executable in Program Files (not writable: "Access is denied").
    let data_dir = startup::webview_data_dir(std::env::var_os("LOCALAPPDATA"));
    if let Err(e) = std::fs::create_dir_all(&data_dir) {
        fail(&startup::data_dir_failure(&e.to_string(), &data_dir));
    }
    // Lives as long as the window: moved into the event loop below.
    let mut web_context = WebContext::new(Some(data_dir.clone()));

    let webview = {
        let controller = controller.clone();
        let send = send.clone();
        WebViewBuilder::new_with_web_context(&mut web_context)
            .with_html(INDEX_HTML)
            .with_ipc_handler(move |req: wry::http::Request<String>| {
                if controller.handle(req.body()) == Effect::Hide {
                    send(Ev::Hide);
                }
            })
            .build(&window)
            .unwrap_or_else(|e| {
                let runtime_installed = webview2_runtime_installed();
                fail(&startup::webview_failure(runtime_installed, &e.to_string(), &data_dir))
            })
    };

    {
        let send = send.clone();
        TrayIconEvent::set_event_handler(Some(move |e| send(Ev::Tray(e))));
    }
    {
        let send = send.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |e| send(Ev::Menu(e)))));
    }

    let open = MenuItem::new("Open Freefall", true, None);
    let quit = MenuItem::new("Quit Freefall", true, None);
    let (open_id, quit_id) = (open.id().clone(), quit.id().clone());
    let mut tray: Option<TrayIcon> = None;
    let mut focus = FocusKeeper::default();

    event_loop.run(move |event, _, control_flow| {
        let _ = &web_context;
        *control_flow = ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::Init) => {
                let menu = Menu::new();
                let _ = menu.append(&open);
                let _ = menu.append(&PredefinedMenuItem::separator());
                let _ = menu.append(&quit);
                let (rgba, w, h) = icon_rgba();
                tray = TrayImage::from_rgba(rgba, w, h).ok().and_then(|icon| {
                    TrayIconBuilder::new()
                        .with_tooltip("Freefall (Esc twice stops a task)")
                        .with_icon(icon)
                        .with_menu(Box::new(menu))
                        .with_menu_on_left_click(false)
                        .build()
                        .ok()
                });
            }
            Event::UserEvent(Ev::Ui(m)) => {
                let _ = webview.evaluate_script(&msg::script(&m));
                match m {
                    // A question needs the user: bring the window up, and
                    // remember which app had focus (Drive types into it).
                    ToUi::Ask { .. } => {
                        // SAFETY: reads the foreground window's handle only.
                        let fg = unsafe { GetForegroundWindow() };
                        focus.before_question(fg.0 as isize, window.hwnd());
                        window.set_visible(true);
                        window.set_minimized(false);
                        window.set_focus();
                    }
                    // Answered or timed out: that app gets focus back, so
                    // the next key does not land in Freefall's window.
                    ToUi::AskClosed { .. } => {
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
            Event::UserEvent(Ev::Menu(e)) => {
                if e.id == open_id {
                    window.set_visible(true);
                    window.set_minimized(false);
                    window.set_focus();
                } else if e.id == quit_id {
                    bridge.deny_all();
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
