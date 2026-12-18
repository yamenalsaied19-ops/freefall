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
use tao::window::{Icon as WindowIcon, WindowBuilder};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon as TrayImage, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
use windows::core::PCWSTR;
use wry::WebViewBuilder;

use crate::INDEX_HTML;
use crate::bridge::Bridge;
use crate::controller::{Controller, Effect, EnvFn, RunFn};
use crate::keys::CredKeys;
use crate::msg::{self, ToUi};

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
    let (settings_path, consent_path) = Controller::default_paths();
    let controller = Arc::new(Controller::new(
        bridge.clone(),
        Arc::new(CredKeys),
        settings_path,
        consent_path,
        run,
        set_env,
    ));

    let webview = {
        let controller = controller.clone();
        let send = send.clone();
        WebViewBuilder::new()
            .with_html(INDEX_HTML)
            .with_ipc_handler(move |req: wry::http::Request<String>| {
                if controller.handle(req.body()) == Effect::Hide {
                    send(Ev::Hide);
                }
            })
            .build(&window)
            .unwrap_or_else(|e| {
                fail(&format!(
                    "Freefall needs the Microsoft Edge WebView2 Runtime, which Windows 11 includes. \
                     Install it from Microsoft and start Freefall again.\n\n{e}"
                ))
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

    event_loop.run(move |event, _, control_flow| {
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
                // A question needs the user: bring the window up.
                if matches!(m, ToUi::Ask { .. }) {
                    window.set_visible(true);
                    window.set_minimized(false);
                    window.set_focus();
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
