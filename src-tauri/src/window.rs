//! The single application window: creation, showing, closing and folder picking.

use tauri::{Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_window_state::{AppHandleExt, StateFlags};

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Historical label. Capabilities and saved state refer to it, so it stays.
pub const MAIN_WINDOW: &str = "popup";

/// Passed by the "start with Windows" entry so login does not throw a window at the user.
pub const START_MINIMIZED_ARG: &str = "--minimized";

const DEFAULT_SIZE: (f64, f64) = (1180.0, 760.0);
const MIN_SIZE: (f64, f64) = (760.0, 480.0);

/// The window is revealed once the UI has painted, or after this delay if it never reports in.
const REVEAL_FALLBACK: Duration = Duration::from_secs(3);

/// How much of the window's top strip must be on a monitor for the user to be able to grab it.
const MIN_GRAB_WIDTH: i64 = 120;
const TITLE_STRIP_HEIGHT: i64 = 32;

pub const fn saved_state_flags() -> StateFlags {
    StateFlags::SIZE
        .union(StateFlags::POSITION)
        .union(StateFlags::MAXIMIZED)
}

pub fn saved_state_filename() -> &'static str {
    if cfg!(debug_assertions) {
        ".window-state-dev.json"
    } else {
        ".window-state.json"
    }
}

#[derive(Default)]
pub struct WindowPrefs {
    keep_in_tray: AtomicBool,
    revealed: AtomicBool,
}

// ── Creation ──────────────────────────────────────────────────────

pub fn create_main_window(app: &tauri::AppHandle) -> tauri::Result<tauri::WebviewWindow> {
    let is_macos = cfg!(target_os = "macos");
    let win = WebviewWindowBuilder::new(app, MAIN_WINDOW, WebviewUrl::App("index.html".into()))
        .title("Code Bar")
        .inner_size(DEFAULT_SIZE.0, DEFAULT_SIZE.1)
        .min_inner_size(MIN_SIZE.0, MIN_SIZE.1)
        .center()
        .decorations(false)
        // macOS draws its own rounded, translucent shell. Elsewhere the native frame is square.
        .transparent(is_macos)
        .shadow(!is_macos)
        .resizable(true)
        .visible(false)
        .build()?;

    #[cfg(target_os = "macos")]
    configure_ns_window(&win);

    let handle = app.clone();
    win.on_window_event(move |event| match event {
        // The title bar button, Alt+F4 and the taskbar menu all arrive here.
        tauri::WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            let keep = handle
                .state::<WindowPrefs>()
                .keep_in_tray
                .load(Ordering::Relaxed);
            if cfg!(target_os = "macos") || keep {
                hide_main(&handle);
            } else {
                crate::quit::request_quit(&handle);
            }
        }
        tauri::WindowEvent::Focused(true) => crate::attention::clear(&handle),
        _ => {}
    });

    Ok(win)
}

#[cfg(target_os = "macos")]
fn configure_ns_window(win: &tauri::WebviewWindow) {
    use cocoa::base::NO;
    use objc::{class, msg_send, sel, sel_impl};
    let Ok(ptr) = win.ns_window() else { return };
    unsafe {
        let ns_window = ptr as cocoa::base::id;
        let _: () = msg_send![ns_window, setOpaque: NO];
        let clear: cocoa::base::id = msg_send![class!(NSColor), clearColor];
        let _: () = msg_send![ns_window, setBackgroundColor: clear];
        let _: () = msg_send![ns_window, setHidesOnDeactivate: NO];
    }
}

/// Creates the window hidden and guarantees that it appears even if the UI never loads.
pub fn open_at_startup(app: &tauri::AppHandle) -> tauri::Result<()> {
    create_main_window(app)?;
    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(REVEAL_FALLBACK);
        reveal_once(&handle);
    });
    Ok(())
}

fn reveal_once(app: &tauri::AppHandle) {
    if app
        .state::<WindowPrefs>()
        .revealed
        .swap(true, Ordering::SeqCst)
    {
        return;
    }
    if std::env::args().any(|arg| arg == START_MINIMIZED_ARG) {
        if let Some(win) = app.get_webview_window(MAIN_WINDOW) {
            // Minimizing a window that was never shown would leave it off the taskbar.
            let _ = win.show();
            let _ = win.minimize();
            return;
        }
    }
    show_main(app);
}

// ── Show / hide ───────────────────────────────────────────────────

/// Brings the window to the front from any state: hidden, minimized or off-screen.
pub fn show_main(app: &tauri::AppHandle) {
    app.state::<WindowPrefs>()
        .revealed
        .store(true, Ordering::SeqCst);

    let win = match app.get_webview_window(MAIN_WINDOW) {
        Some(win) => win,
        None => match create_main_window(app) {
            Ok(win) => win,
            Err(e) => {
                eprintln!("[window] failed to create window: {e}");
                return;
            }
        },
    };

    if win.is_minimized().unwrap_or(false) {
        restore_from_taskbar(&win);
    }
    ensure_on_screen(&win);
    let _ = win.show();
    let _ = win.set_focus();
}

/// `unminimize` in tao 0.34 maximizes and then restores, so a maximized window would come
/// back at normal size. `SW_RESTORE` alone returns to whichever state came before.
fn restore_from_taskbar(win: &tauri::WebviewWindow) {
    #[cfg(windows)]
    if let Ok(hwnd) = win.hwnd() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_RESTORE};
        unsafe { ShowWindow(hwnd.0 as _, SW_RESTORE) };
    }
    #[cfg(not(windows))]
    let _ = win.unminimize();
}

fn hide_main(app: &tauri::AppHandle) {
    let _ = app.save_window_state(saved_state_flags());
    if let Some(win) = app.get_webview_window(MAIN_WINDOW) {
        let _ = win.hide();
    }
}

#[derive(Clone, serde::Serialize)]
struct SessionFocusPayload {
    session_id: String,
}

/// Shows the window and asks the UI to open one session (notification or tray click).
pub fn show_session(app: &tauri::AppHandle, session_id: Option<String>) {
    show_main(app);
    if let Some(session_id) = session_id {
        let _ = app.emit("session-focus-requested", SessionFocusPayload { session_id });
    }
}

type Rect = (PhysicalPosition<i32>, PhysicalSize<u32>);

/// Whether enough of the title strip is on some monitor to drag the window back.
/// Physical pixels throughout: logical coordinates of monitors with different
/// scale factors do not share one space.
fn is_reachable((pos, size): Rect, monitors: &[Rect]) -> bool {
    let (left, top) = (i64::from(pos.x), i64::from(pos.y));
    let right = left + i64::from(size.width);
    let needed = MIN_GRAB_WIDTH.min(i64::from(size.width));
    monitors.iter().any(|(m_pos, m_size)| {
        let (m_left, m_top) = (i64::from(m_pos.x), i64::from(m_pos.y));
        let m_right = m_left + i64::from(m_size.width);
        let m_bottom = m_top + i64::from(m_size.height);
        let visible_width = right.min(m_right) - left.max(m_left);
        visible_width >= needed && top + TITLE_STRIP_HEIGHT > m_top && top + TITLE_STRIP_HEIGHT <= m_bottom
    })
}

/// A monitor may have been unplugged since the position was saved or the window hidden.
fn ensure_on_screen(win: &tauri::WebviewWindow) {
    if win.is_maximized().unwrap_or(false) {
        return;
    }
    let (Ok(pos), Ok(size), Ok(monitors)) =
        (win.outer_position(), win.outer_size(), win.available_monitors())
    else {
        return;
    };
    let rects: Vec<Rect> = monitors.iter().map(|m| (*m.position(), *m.size())).collect();
    if rects.is_empty() || is_reachable((pos, size), &rects) {
        return;
    }

    let target = win
        .primary_monitor()
        .ok()
        .flatten()
        .map(|m| (*m.position(), *m.size()))
        .unwrap_or(rects[0]);
    let _ = win.set_position(centered(size, target));
}

fn centered(size: PhysicalSize<u32>, (m_pos, m_size): Rect) -> PhysicalPosition<i32> {
    let offset = |outer: u32, inner: u32| (outer.saturating_sub(inner) / 2) as i32;
    PhysicalPosition::new(
        m_pos.x + offset(m_size.width, size.width),
        m_pos.y + offset(m_size.height, size.height),
    )
}

// ── Commands ──────────────────────────────────────────────────────

/// The UI has painted its first frame.
#[tauri::command]
pub fn window_ready(app: tauri::AppHandle) {
    reveal_once(&app);
}

#[tauri::command]
pub fn show_main_window(app: tauri::AppHandle) {
    show_main(&app);
}

#[tauri::command]
pub fn set_keep_in_tray(enabled: bool, prefs: tauri::State<'_, WindowPrefs>) {
    prefs.keep_in_tray.store(enabled, Ordering::Relaxed);
}

#[tauri::command]
pub async fn get_start_with_system(app: tauri::AppHandle) -> Result<bool, String> {
    use tauri_plugin_autostart::ManagerExt;
    app.autolaunch().is_enabled().map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn set_start_with_system(app: tauri::AppHandle, enabled: bool) -> Result<bool, String> {
    use tauri_plugin_autostart::ManagerExt;
    let manager = app.autolaunch();
    // Disabling an entry that does not exist is an error in the underlying crate.
    if enabled != manager.is_enabled().map_err(|e| e.to_string())? {
        if enabled {
            manager.enable()
        } else {
            manager.disable()
        }
        .map_err(|e| e.to_string())?;
    }
    manager.is_enabled().map_err(|e| e.to_string())
}

/// Native folder dialog. Returns an empty string when the user cancels.
#[tauri::command]
pub async fn pick_folder(app: tauri::AppHandle, window: tauri::WebviewWindow) -> String {
    use tauri_plugin_dialog::DialogExt;

    let title = crate::i18n::translate(
        crate::i18n::current_locale(&app.state::<crate::i18n::LocaleState>()),
        "dialog.pick_folder",
        &[],
    );
    let dialog = app.dialog().file().set_parent(&window).set_title(title);
    tauri::async_runtime::spawn_blocking(move || dialog.blocking_pick_folder())
        .await
        .ok()
        .flatten()
        .and_then(|picked| picked.into_path().ok())
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, w: u32, h: u32) -> Rect {
        (PhysicalPosition::new(x, y), PhysicalSize::new(w, h))
    }

    #[test]
    fn window_on_a_monitor_is_reachable() {
        let monitors = [rect(0, 0, 1920, 1080), rect(1920, 0, 2560, 1440)];
        assert!(is_reachable(rect(100, 100, 1000, 700), &monitors));
        assert!(is_reachable(rect(2500, 200, 1000, 700), &monitors));
        // Spanning both monitors.
        assert!(is_reachable(rect(1500, 100, 1000, 700), &monitors));
    }

    #[test]
    fn window_left_on_an_unplugged_monitor_is_not_reachable() {
        let monitors = [rect(0, 0, 1920, 1080)];
        assert!(!is_reachable(rect(2500, 200, 1000, 700), &monitors));
        assert!(!is_reachable(rect(-1500, 200, 1000, 700), &monitors));
    }

    #[test]
    fn hidden_title_strip_is_not_reachable() {
        let monitors = [rect(0, 0, 1920, 1080)];
        // Only the bottom of the window is visible.
        assert!(!is_reachable(rect(100, -600, 1000, 700), &monitors));
        // Title strip below the bottom edge.
        assert!(!is_reachable(rect(100, 1070, 1000, 700), &monitors));
        // Only a sliver at the right edge.
        assert!(!is_reachable(rect(1880, 100, 1000, 700), &monitors));
    }

    #[test]
    fn centering_never_starts_above_an_undersized_monitor() {
        assert_eq!(
            centered(PhysicalSize::new(800, 600), rect(100, 50, 1000, 800)),
            PhysicalPosition::new(200, 150)
        );
        assert_eq!(
            centered(PhysicalSize::new(3000, 2000), rect(100, 50, 1000, 800)),
            PhysicalPosition::new(100, 50)
        );
    }
}
