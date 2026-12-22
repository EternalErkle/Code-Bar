//! One way out of the app.
//!
//! Closing the window and tray > Quit both ask the UI first, because only the UI knows
//! about running sessions and unsaved files. If the webview does not answer in time, a
//! native dialog takes over, so a hung UI can never make quitting impossible.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use tauri::{Emitter, Manager};

const UI_ANSWER_TIMEOUT: Duration = Duration::from_millis(2500);

/// Upper bound for ending sessions. After it the process exits anyway, and Windows ends
/// what is left because the job handles close with it.
const SESSION_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(6);

#[derive(Default)]
pub struct QuitState {
    requested: AtomicU64,
    answered: AtomicU64,
    native_prompt_open: AtomicBool,
    finishing: AtomicBool,
    sessions_ended: AtomicBool,
}

impl QuitState {
    fn begin_request(&self) -> u64 {
        self.requested.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn answer(&self, request: u64) {
        self.answered.fetch_max(request, Ordering::SeqCst);
    }

    fn is_answered(&self, request: u64) -> bool {
        self.answered.load(Ordering::SeqCst) >= request || self.finishing.load(Ordering::SeqCst)
    }
}

pub fn request_quit(app: &tauri::AppHandle) {
    let request = app.state::<QuitState>().begin_request();
    let _ = app.emit("quit-requested", request);

    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(UI_ANSWER_TIMEOUT);
        if !app.state::<QuitState>().is_answered(request) {
            prompt_natively(&app);
        }
    });
}

fn prompt_natively(app: &tauri::AppHandle) {
    use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

    let state = app.state::<QuitState>();
    if state.native_prompt_open.swap(true, Ordering::SeqCst) {
        return;
    }
    let locale = crate::i18n::current_locale(&app.state::<crate::i18n::LocaleState>());
    let text = |key: &str| crate::i18n::translate(locale, key, &[]);
    let confirmed = app
        .dialog()
        .message(text("quit.unresponsive"))
        .title("Code Bar")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            text("tray.quit"),
            text("quit.cancel"),
        ))
        .blocking_show();
    state.native_prompt_open.store(false, Ordering::SeqCst);
    if confirmed {
        finish(app);
    }
}

fn finish(app: &tauri::AppHandle) {
    if app
        .state::<QuitState>()
        .finishing
        .swap(true, Ordering::SeqCst)
    {
        return;
    }
    end_all_sessions(app);
    // The window-state plugin saves the window bounds on the way out.
    app.exit(0);
}

/// Ends every session process tree once, within a fixed time. Also called from
/// `RunEvent::Exit`, which covers exits that skip `finish`, such as logging off.
pub fn end_all_sessions(app: &tauri::AppHandle) {
    if app
        .state::<QuitState>()
        .sessions_ended
        .swap(true, Ordering::SeqCst)
    {
        return;
    }
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let app = app.clone();
    std::thread::spawn(move || {
        shutdown_sessions(&app);
        let _ = done_tx.send(());
    });
    if done_rx.recv_timeout(SESSION_SHUTDOWN_TIMEOUT).is_err() {
        eprintln!("[quit] sessions did not end in time, exiting anyway");
    }
}

/// The only call into the PTY layer on exit.
fn shutdown_sessions(app: &tauri::AppHandle) {
    #[cfg(windows)]
    crate::job_object::terminate_all(app.state::<crate::state::JobObjectMap>().inner());
    #[cfg(not(windows))]
    let _ = app;
}

/// The UI received the quit request and is now responsible for it.
#[tauri::command]
pub fn acknowledge_quit(request: u64, state: tauri::State<'_, QuitState>) {
    state.answer(request);
}

/// The UI has saved its state and the user, if asked, agreed to quit.
#[tauri::command]
pub async fn finish_quit(app: tauri::AppHandle) {
    let _ = tauri::async_runtime::spawn_blocking(move || finish(&app)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_answer_does_not_cover_a_newer_request() {
        let state = QuitState::default();
        let first = state.begin_request();
        let second = state.begin_request();
        state.answer(first);
        assert!(state.is_answered(first));
        assert!(!state.is_answered(second));
        state.answer(second);
        assert!(state.is_answered(second));
        // Answers may arrive out of order.
        state.answer(first);
        assert!(state.is_answered(second));
    }

    #[test]
    fn finishing_silences_pending_fallbacks() {
        let state = QuitState::default();
        let request = state.begin_request();
        state.finishing.store(true, Ordering::SeqCst);
        assert!(state.is_answered(request));
    }
}
