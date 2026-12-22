//! Tracks which sessions sit idle, so they can be suspended without losing anything.
//!
//! A session only counts as idle when its CLI said so. Codex and older Claude versions
//! do not report background work, so their sessions never become idle here.

use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};

/// Silence required before a session counts as idle.
const MIN_QUIET: Duration = Duration::from_secs(30);

#[derive(Debug, Default)]
struct Activity {
    generation: u64,
    turn_started: bool,
    idle_since: Option<Instant>,
    /// The input box may hold text that was never submitted.
    typed: bool,
    /// Something was typed after the last Enter, so it is not part of the submitted prompt.
    typed_since_enter: bool,
    /// A CLI that works redraws its screen all the time. Hooks can keep a turn going after
    /// it was reported as ended.
    last_output: Option<Instant>,
    /// A prompt is on screen, so the next key answers it.
    awaiting_answer: bool,
}

impl Activity {
    /// The conversation opened. A CLI that has not been given work yet is idle.
    fn opened(&mut self, now: Instant) {
        if !self.turn_started && self.idle_since.is_none() {
            self.idle_since = Some(now);
        }
    }

    fn prompt_submitted(&mut self) {
        self.turn_started = true;
        self.idle_since = None;
        self.typed = self.typed_since_enter;
        self.awaiting_answer = false;
    }

    /// `background_work` is `None` when the CLI did not say.
    fn turn_ended(&mut self, background_work: Option<bool>, now: Instant) {
        self.awaiting_answer = false;
        self.idle_since = (background_work == Some(false)).then_some(now);
    }

    fn input(&mut self, bytes: &[u8]) {
        // Mouse, focus and arrow-key sequences start with ESC. A paste does too.
        if bytes.is_empty() || (bytes[0] == 0x1b && !bytes.starts_with(b"\x1b[200~")) {
            return;
        }
        if !std::mem::take(&mut self.awaiting_answer) {
            self.typed = true;
            self.typed_since_enter = !bytes.ends_with(b"\r");
        }
    }

    fn is_idle(&self, min_idle: Duration, now: Instant) -> bool {
        !self.typed
            && !self.awaiting_answer
            && self
                .last_output
                .is_none_or(|at| now.saturating_duration_since(at) >= MIN_QUIET)
            && self
                .idle_since
                .is_some_and(|since| now.saturating_duration_since(since) >= min_idle)
    }
}

static SESSIONS: Mutex<Option<HashMap<String, Activity>>> = Mutex::new(None);

fn sessions() -> MutexGuard<'static, Option<HashMap<String, Activity>>> {
    SESSIONS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn update(session_id: &str, change: impl FnOnce(&mut Activity)) {
    if let Some(activity) = sessions().as_mut().and_then(|map| map.get_mut(session_id)) {
        change(activity);
    }
}

pub fn launched(session_id: &str, generation: u64) {
    sessions().get_or_insert_with(HashMap::new).insert(
        session_id.to_string(),
        Activity {
            generation,
            ..Default::default()
        },
    );
}

/// Ignored when a newer launch already took over the id.
pub fn exited(session_id: &str, generation: u64) {
    if let Some(map) = sessions().as_mut() {
        if map.get(session_id).is_some_and(|a| a.generation == generation) {
            map.remove(session_id);
        }
    }
}

pub fn opened(session_id: &str) {
    update(session_id, |a| a.opened(Instant::now()));
}

pub fn prompt_submitted(session_id: &str) {
    update(session_id, Activity::prompt_submitted);
}

pub fn turn_ended(session_id: &str, background_work: Option<bool>) {
    update(session_id, |a| a.turn_ended(background_work, Instant::now()));
}

pub fn awaiting_answer(session_id: &str) {
    update(session_id, |a| a.awaiting_answer = true);
}

pub fn output(session_id: &str) {
    update(session_id, |a| a.last_output = Some(Instant::now()));
}

pub fn input(session_id: &str, bytes: &[u8]) {
    update(session_id, |a| a.input(bytes));
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IdleSession {
    session_id: String,
    /// Pass to `stop_pty_session` so a newer launch is never stopped by mistake.
    generation: u64,
}

/// Running sessions that finished their work at least `min_idle_secs` ago.
#[tauri::command]
pub fn list_idle_sessions(min_idle_secs: u64) -> Vec<IdleSession> {
    let now = Instant::now();
    let min_idle = Duration::from_secs(min_idle_secs);
    sessions()
        .iter()
        .flatten()
        .filter(|(_, activity)| activity.is_idle(min_idle, now))
        .map(|(id, activity)| IdleSession {
            session_id: id.clone(),
            generation: activity.generation,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Duration = Duration::from_secs(3600);

    fn idle_after_an_hour(activity: &Activity, start: Instant) -> bool {
        activity.is_idle(HOUR, start + HOUR)
    }

    #[test]
    fn a_finished_turn_becomes_idle_after_the_delay() {
        let start = Instant::now();
        let mut activity = Activity::default();
        activity.input(b"fix it\r");
        activity.prompt_submitted();
        assert!(!idle_after_an_hour(&activity, start));
        activity.turn_ended(Some(false), start);
        assert!(!activity.is_idle(HOUR, start + HOUR / 2));
        assert!(idle_after_an_hour(&activity, start));
    }

    #[test]
    fn a_draft_typed_before_the_prompt_was_reported_is_kept() {
        let start = Instant::now();
        let mut activity = Activity::default();
        activity.input(b"fix it");
        activity.input(b"\r");
        activity.input(b"and then");
        activity.prompt_submitted();
        activity.turn_ended(Some(false), start);
        assert!(!idle_after_an_hour(&activity, start));
    }

    #[test]
    fn a_session_that_still_prints_is_not_idle() {
        let start = Instant::now();
        let mut activity = Activity::default();
        activity.prompt_submitted();
        activity.turn_ended(Some(false), start);
        activity.last_output = Some(start + HOUR - Duration::from_secs(5));
        assert!(!idle_after_an_hour(&activity, start));
        activity.last_output = Some(start + HOUR / 2);
        assert!(idle_after_an_hour(&activity, start));
    }

    #[test]
    fn background_work_or_no_report_is_never_idle() {
        let start = Instant::now();
        for report in [Some(true), None] {
            let mut activity = Activity::default();
            activity.prompt_submitted();
            activity.turn_ended(report, start);
            assert!(!idle_after_an_hour(&activity, start));
        }
    }

    #[test]
    fn unsent_text_keeps_the_session_alive() {
        let start = Instant::now();
        // Typed while the turn was still running
        let mut activity = Activity::default();
        activity.prompt_submitted();
        activity.input(b"next");
        activity.turn_ended(Some(false), start);
        assert!(!idle_after_an_hour(&activity, start));
        // Pasted afterwards
        activity.prompt_submitted();
        activity.turn_ended(Some(false), start);
        activity.input(b"\x1b[200~draft\x1b[201~");
        assert!(!idle_after_an_hour(&activity, start));
    }

    #[test]
    fn looking_around_and_answering_prompts_is_not_typing() {
        let start = Instant::now();
        let mut activity = Activity::default();
        activity.prompt_submitted();
        activity.awaiting_answer = true;
        activity.input(b"1");
        activity.turn_ended(Some(false), start);
        activity.input(b"\x1b[I");
        activity.input(b"\x1b[<64;10;10M");
        assert!(idle_after_an_hour(&activity, start));
    }

    #[test]
    fn an_opened_conversation_is_idle_until_it_gets_work() {
        let start = Instant::now();
        let mut activity = Activity::default();
        assert!(!idle_after_an_hour(&activity, start));
        activity.opened(start);
        assert!(idle_after_an_hour(&activity, start));
        activity.prompt_submitted();
        // Compacting a running conversation reports it as opened again
        activity.opened(start);
        assert!(!idle_after_an_hour(&activity, start));
    }

    #[test]
    fn a_late_exit_does_not_forget_the_next_launch() {
        launched("activity-test", 2);
        exited("activity-test", 1);
        opened("activity-test");
        let listed = |id: &str| list_idle_sessions(0).iter().any(|s| s.session_id == id);
        assert!(listed("activity-test"));
        exited("activity-test", 2);
        assert!(!listed("activity-test"));
    }
}
