//! Taskbar flash and badge for sessions that start waiting while the user is elsewhere.

use std::collections::HashSet;
use std::sync::Mutex;

use tauri::Manager;

use crate::window::MAIN_WINDOW;

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct WaitingSession {
    pub id: String,
    pub name: String,
}

#[derive(Default)]
pub struct AttentionState(Mutex<Tracker>);

#[derive(Default)]
struct Tracker {
    waiting: HashSet<String>,
    /// Number currently shown on the taskbar button; 0 means no badge.
    badge: usize,
}

#[derive(Debug, PartialEq)]
struct Update {
    flash: bool,
    badge: Option<usize>,
}

impl Tracker {
    fn update(&mut self, waiting: HashSet<String>, focused: bool) -> Update {
        let grew = waiting.iter().any(|id| !self.waiting.contains(id));
        self.waiting = waiting;
        let next = if focused {
            0
        } else if grew || self.badge > 0 {
            self.waiting.len()
        } else {
            0
        };
        let badge = (next != self.badge).then_some(next);
        self.badge = next;
        Update {
            flash: grew && !focused,
            badge,
        }
    }

    fn clear(&mut self) -> Option<usize> {
        (std::mem::take(&mut self.badge) != 0).then_some(0)
    }
}

fn show_badge(win: &tauri::WebviewWindow, count: usize) {
    #[cfg(windows)]
    {
        let pixels = (count > 0).then(|| badge_pixels(count));
        let icon = pixels
            .as_deref()
            .map(|rgba| tauri::image::Image::new(rgba, BADGE_SIZE as u32, BADGE_SIZE as u32));
        let _ = win.set_overlay_icon(icon);
    }
    #[cfg(not(windows))]
    let _ = win.set_badge_count((count > 0).then_some(count as i64));
}

/// The window has focus: the user has seen it.
pub fn clear(app: &tauri::AppHandle) {
    let state = app.state::<AttentionState>();
    let change = state.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
    if let (Some(count), Some(win)) = (change, app.get_webview_window(MAIN_WINDOW)) {
        show_badge(&win, count);
    }
}

/// The UI reports the full list of waiting sessions whenever it changes.
#[tauri::command]
pub fn set_waiting_sessions(app: tauri::AppHandle, sessions: Vec<WaitingSession>) {
    if let Some(win) = app.get_webview_window(MAIN_WINDOW) {
        let ids = sessions.iter().map(|s| s.id.clone()).collect();
        let focused = win.is_focused().unwrap_or(false);
        let update = app
            .state::<AttentionState>()
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .update(ids, focused);
        if let Some(count) = update.badge {
            show_badge(&win, count);
        }
        if update.flash {
            let _ = win.request_user_attention(Some(tauri::UserAttentionType::Informational));
        }
    }
    crate::tray::set_waiting_sessions(&app, sessions);
}

// ── Badge image ───────────────────────────────────────────────────

#[cfg(any(windows, test))]
const BADGE_SIZE: usize = 32;

/// 3x5 glyphs, one row per entry, for 1-9 followed by "+".
#[cfg(any(windows, test))]
const GLYPHS: [[u8; 5]; 10] = [
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b010, 0b010, 0b010],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
    [0b000, 0b010, 0b111, 0b010, 0b000],
];

/// White digit on an orange disc, as RGBA.
#[cfg(any(windows, test))]
fn badge_pixels(count: usize) -> Vec<u8> {
    const SCALE: usize = 4;
    let glyph = &GLYPHS[count.clamp(1, GLYPHS.len()) - 1];
    let (left, top) = ((BADGE_SIZE - 3 * SCALE) / 2, (BADGE_SIZE - 5 * SCALE) / 2);
    let center = (BADGE_SIZE as f32 - 1.0) / 2.0;
    let radius = BADGE_SIZE as f32 / 2.0;

    let mut rgba = Vec::with_capacity(BADGE_SIZE * BADGE_SIZE * 4);
    for y in 0..BADGE_SIZE {
        for x in 0..BADGE_SIZE {
            let on_glyph = x >= left
                && y >= top
                && (x - left) / SCALE < 3
                && (y - top) / SCALE < 5
                && glyph[(y - top) / SCALE] & (0b100 >> ((x - left) / SCALE)) != 0;
            let distance = (x as f32 - center).hypot(y as f32 - center);
            let alpha = ((radius - distance).clamp(0.0, 1.0) * 255.0) as u8;
            let [r, g, b] = if on_glyph { [255, 255, 255] } else { [201, 84, 0] };
            rgba.extend_from_slice(&[r, g, b, alpha]);
        }
    }
    rgba
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(list: &[&str]) -> HashSet<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn flashes_only_for_new_sessions_while_unfocused() {
        let mut t = Tracker::default();
        assert_eq!(t.update(ids(&["1"]), true), Update { flash: false, badge: None });
        // Already waiting when the user left: nothing new happened.
        assert_eq!(t.update(ids(&["1"]), false), Update { flash: false, badge: None });
        assert_eq!(t.update(ids(&["1", "2"]), false), Update { flash: true, badge: Some(2) });
        // One resolved, badge follows without a flash.
        assert_eq!(t.update(ids(&["2"]), false), Update { flash: false, badge: Some(1) });
        assert_eq!(t.update(ids(&[]), false), Update { flash: false, badge: Some(0) });
    }

    /// Same count, different session: still news.
    #[test]
    fn swapping_one_waiting_session_for_another_flashes() {
        let mut t = Tracker::default();
        t.update(ids(&["1"]), false);
        assert_eq!(t.update(ids(&["2"]), false), Update { flash: true, badge: None });
    }

    #[test]
    fn focus_clears_the_badge_once() {
        let mut t = Tracker::default();
        t.update(ids(&["1"]), false);
        assert_eq!(t.clear(), Some(0));
        assert_eq!(t.clear(), None);
        // Still waiting after the user looked and left again: stays quiet.
        assert_eq!(t.update(ids(&["1"]), false), Update { flash: false, badge: None });
    }

    #[test]
    fn badge_image_is_a_disc_and_large_counts_share_the_plus_glyph() {
        let one = badge_pixels(1);
        assert_eq!(one.len(), BADGE_SIZE * BADGE_SIZE * 4);
        assert_eq!(one[3], 0, "corner is transparent");
        assert_ne!(one, badge_pixels(2));
        assert_eq!(badge_pixels(10), badge_pixels(250));
    }
}
