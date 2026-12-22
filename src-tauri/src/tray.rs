//! Tray icon and its menu.

use std::sync::Mutex;

use tauri::{
    image::Image,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Emitter, Manager,
};

use crate::attention::WaitingSession;
use crate::i18n::{current_locale, translate, LocaleState};

const TRAY_ID: &str = "main";
const SESSION_PREFIX: &str = "session:";
const MAX_LISTED_SESSIONS: usize = 10;

#[derive(Default)]
pub struct TraySessions(Mutex<Vec<WaitingSession>>);

#[derive(Debug, PartialEq)]
enum MenuAction<'a> {
    Show,
    NewSession,
    Quit,
    OpenSession(&'a str),
}

fn parse_menu_id(id: &str) -> Option<MenuAction<'_>> {
    match id {
        "show" => Some(MenuAction::Show),
        "new-session" => Some(MenuAction::NewSession),
        "quit" => Some(MenuAction::Quit),
        _ => id.strip_prefix(SESSION_PREFIX).map(MenuAction::OpenSession),
    }
}

fn build_menu(app: &tauri::AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let locale = current_locale(&app.state::<LocaleState>());
    let item = |id: &str, text: String, enabled: bool| {
        MenuItem::with_id(app, id, text, enabled, None::<&str>)
    };
    let label = |key: &str| translate(locale, key, &[]);

    let menu = Menu::new(app)?;
    menu.append(&item("show", label("tray.show"), true)?)?;
    menu.append(&item("new-session", label("tray.new_session"), true)?)?;

    let sessions = app
        .state::<TraySessions>()
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if !sessions.is_empty() {
        menu.append(&PredefinedMenuItem::separator(app)?)?;
        menu.append(&item("waiting-header", label("tray.waiting"), false)?)?;
        for session in sessions.iter().take(MAX_LISTED_SESSIONS) {
            menu.append(&item(
                &format!("{SESSION_PREFIX}{}", session.id),
                // A lone ampersand marks a keyboard mnemonic in native menus.
                session.name.replace('&', "&&"),
                true,
            )?)?;
        }
    }

    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&item("quit", label("tray.quit"), true)?)?;
    Ok(menu)
}

/// Rebuilds the menu after the language or the waiting sessions changed.
pub fn refresh(app: &tauri::AppHandle) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    match build_menu(app) {
        Ok(menu) => {
            let _ = tray.set_menu(Some(menu));
        }
        Err(e) => eprintln!("[tray] menu rebuild failed: {e}"),
    }
}

pub fn set_waiting_sessions(app: &tauri::AppHandle, sessions: Vec<WaitingSession>) {
    {
        let state = app.state::<TraySessions>();
        let mut current = state.0.lock().unwrap_or_else(|e| e.into_inner());
        if *current == sessions {
            return;
        }
        *current = sessions;
    }
    refresh(app);
}

pub fn create(app: &tauri::AppHandle) -> tauri::Result<()> {
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(Image::from_bytes(include_bytes!("../icons/tray-icon.png"))?)
        .icon_as_template(false)
        .tooltip("Code Bar")
        .menu(&build_menu(app)?)
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                crate::window::show_main(tray.app_handle());
            }
        })
        .on_menu_event(|app, event| match parse_menu_id(event.id().as_ref()) {
            Some(MenuAction::Show) => crate::window::show_main(app),
            Some(MenuAction::NewSession) => {
                crate::window::show_main(app);
                let _ = app.emit("new-session-requested", ());
            }
            Some(MenuAction::Quit) => crate::quit::request_quit(app),
            Some(MenuAction::OpenSession(id)) => {
                crate::window::show_session(app, Some(id.to_string()));
            }
            None => {}
        })
        .build(app)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_ids_map_to_actions() {
        assert_eq!(parse_menu_id("show"), Some(MenuAction::Show));
        assert_eq!(parse_menu_id("quit"), Some(MenuAction::Quit));
        assert_eq!(parse_menu_id("new-session"), Some(MenuAction::NewSession));
        assert_eq!(parse_menu_id("session:42"), Some(MenuAction::OpenSession("42")));
        assert_eq!(parse_menu_id("waiting-header"), None);
    }

    /// A session id can never be mistaken for a fixed command.
    #[test]
    fn session_named_quit_does_not_quit() {
        assert_eq!(parse_menu_id("session:quit"), Some(MenuAction::OpenSession("quit")));
    }
}
