//! System tray with the program icon.
//!
//! The tray icon is created on its own thread, so that thread must pump Win32
//! messages — without a message loop the icon's hidden window never receives
//! clicks and the context menu cannot open.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

static TRAY_RUNNING: AtomicBool = AtomicBool::new(false);
static TRAY_CMD: OnceLock<Mutex<Sender<TrayCmd>>> = OnceLock::new();

/// Updates pushed to the tray thread (menu items live on that thread).
pub enum TrayCmd {
    WidgetChecked(bool),
}

pub struct TrayActions {
    /// Left-click / "Show / Hide": toggle the main window.
    pub toggle_main: Arc<dyn Fn() + Send + Sync>,
    /// "Open FastDownloader": always show + focus.
    pub show_main: Arc<dyn Fn() + Send + Sync>,
    /// Floating drop-target widget checkbox.
    pub set_widget: Arc<dyn Fn(bool) + Send + Sync>,
    pub quit: Arc<dyn Fn() + Send + Sync>,
}

/// Keep the tray's "Floating widget" check mark in sync with Settings.
pub fn set_widget_checked(on: bool) {
    if let Some(tx) = TRAY_CMD.get() {
        let _ = tx.lock().unwrap().send(TrayCmd::WidgetChecked(on));
    }
}

pub fn start_tray(actions: TrayActions, widget_on: bool) {
    if TRAY_RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = TRAY_CMD.set(Mutex::new(tx));
    thread::spawn(move || {
        if let Err(e) = run_tray(actions, widget_on, rx) {
            crate::logutil::log_error(&format!("tray error: {e}"));
        }
        TRAY_RUNNING.store(false, Ordering::SeqCst);
    });
}

fn load_icon() -> Result<tray_icon::Icon, String> {
    // Embedded so the icon works from any install folder (the old build only
    // found it next to the source tree).
    const ICON: &[u8] = include_bytes!("../assets/app32.png");
    let img = image::load_from_memory(ICON).map_err(|e| e.to_string())?;
    let rgba = img.into_rgba8();
    let (w, h) = rgba.dimensions();
    tray_icon::Icon::from_rgba(rgba.into_raw(), w, h).map_err(|e| e.to_string())
}

#[cfg(windows)]
fn pump_messages() {
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
    };
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(not(windows))]
fn pump_messages() {}

fn run_tray(actions: TrayActions, widget_on: bool, rx: Receiver<TrayCmd>) -> Result<(), String> {
    use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    let icon = load_icon()?;
    let menu = Menu::new();
    let open_i = MenuItem::new("Open FastDownloader", true, None);
    let toggle_i = MenuItem::new("Show / Hide window", true, None);
    let widget_i = CheckMenuItem::new("Floating drop widget", true, widget_on, None);
    let quit_i = MenuItem::new("Quit", true, None);
    for item in [&open_i as &dyn tray_icon::menu::IsMenuItem, &toggle_i, &widget_i] {
        menu.append(item).map_err(|e| e.to_string())?;
    }
    menu.append(&PredefinedMenuItem::separator()).map_err(|e| e.to_string())?;
    menu.append(&quit_i).map_err(|e| e.to_string())?;

    let (open_id, toggle_id, widget_id, quit_id) =
        (open_i.id().clone(), toggle_i.id().clone(), widget_i.id().clone(), quit_i.id().clone());

    let _tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        // Right-click opens the menu; left-click toggles the window.
        .with_menu_on_left_click(false)
        .with_tooltip("FastDownloader")
        .with_icon(icon)
        .build()
        .map_err(|e| e.to_string())?;

    let menu_channel = MenuEvent::receiver();
    let tray_channel = TrayIconEvent::receiver();

    loop {
        pump_messages();
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                TrayCmd::WidgetChecked(on) => widget_i.set_checked(on),
            }
        }
        while let Ok(event) = menu_channel.try_recv() {
            if event.id == open_id {
                (actions.show_main)();
            } else if event.id == toggle_id {
                (actions.toggle_main)();
            } else if event.id == widget_id {
                // CheckMenuItem flips itself before the event is delivered.
                (actions.set_widget)(widget_i.is_checked());
            } else if event.id == quit_id {
                (actions.quit)();
                return Ok(());
            }
        }
        while let Ok(event) = tray_channel.try_recv() {
            // Only the button-up of a single click: a double-click also sends two
            // clicks, which previously toggled the window twice.
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                (actions.toggle_main)();
            }
        }
        thread::sleep(std::time::Duration::from_millis(30));
    }
}
