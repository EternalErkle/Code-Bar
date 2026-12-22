use std::{
    collections::{HashMap, HashSet},
    sync::{Mutex, MutexGuard},
};

use tauri::{AppHandle, Emitter, Manager};

use crate::state::{PtyKillerMap, PtySessionMeta, PtySessionMetaMap};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookSource {
    ClaudeCode,
    Codex,
}

impl HookSource {
    pub const ALL: [Self; 2] = [Self::ClaudeCode, Self::Codex];

    pub fn runner_type(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
        }
    }

    #[cfg(unix)]
    pub fn socket_path(self) -> String {
        match self {
            Self::ClaudeCode => crate::util::hook_socket_path("code-bar-hook-claude.sock"),
            Self::Codex => crate::util::hook_socket_path("code-bar-hook-codex.sock"),
        }
    }

    /// Path written into the CLI config; see `configured_port` for the reasoning.
    #[cfg(unix)]
    pub fn configured_socket_path(self) -> String {
        let name = match self {
            Self::ClaudeCode => "code-bar-hook-claude.sock",
            Self::Codex => "code-bar-hook-codex.sock",
        };
        crate::util::codebar_runtime_dir()
            .join(name)
            .to_string_lossy()
            .to_string()
    }

    /// Port written into the CLI config. Dev and release builds write the same value,
    /// so they do not keep rewriting each other's entry. Sessions started by Code Bar
    /// get the real port through the environment, which takes precedence.
    #[cfg(not(unix))]
    pub fn configured_port(self) -> u16 {
        match self {
            Self::ClaudeCode => 46331,
            Self::Codex => 46332,
        }
    }

    /// Port this build tries to listen on first.
    #[cfg(not(unix))]
    pub fn preferred_port(self) -> u16 {
        self.configured_port() + if cfg!(debug_assertions) { 10 } else { 0 }
    }

    pub fn label(self) -> &'static str {
        self.runner_type()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(Debug, Clone)]
pub struct SessionRoutingHint {
    pub source: HookSource,
    pub code_bar_session_id: Option<String>,
    pub cwd: Option<String>,
}

/// Finds the session an authenticated event belongs to.
///
/// The session id comes from the environment of the PTY that Code Bar started, so it
/// decides on its own. The cwd is not compared: the CLI reports where it currently is,
/// which changes after a `cd`. Only an event without an id falls back to the cwd, and
/// then only if exactly one session runs there.
fn match_session<'a>(
    active: impl Iterator<Item = (&'a str, &'a PtySessionMeta)>,
    routing: &SessionRoutingHint,
) -> Option<&'a str> {
    let mut candidates =
        active.filter(|(_, meta)| meta.runner_type == routing.source.runner_type());

    if let Some(id) = routing
        .code_bar_session_id
        .as_deref()
        .filter(|id| !id.trim().is_empty())
    {
        return candidates.find(|(sid, _)| *sid == id).map(|(sid, _)| sid);
    }

    let cwd = routing.cwd.as_deref().filter(|cwd| !cwd.trim().is_empty())?;
    let cwd = crate::util::normalize_expanded_path(cwd);
    let mut in_cwd = candidates
        .filter(|(_, meta)| crate::util::normalize_expanded_path(&meta.workdir) == cwd)
        .map(|(sid, _)| sid);
    let only = in_cwd.next()?;
    in_cwd.next().is_none().then_some(only)
}

/// What an event says about the conversation it came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConversationPhase {
    /// A conversation opened. `cleared` marks the one that `/clear` starts.
    Started { cleared: bool },
    /// The conversation did work: a prompt was submitted, or Codex finished a turn.
    Active,
    Ended,
    Other,
}

#[derive(Debug, Clone, Default)]
pub struct ConversationEvent {
    pub conversation_id: Option<String>,
    /// Process id of the CLI that ran the hook, when the bridge can tell.
    pub cli_pid: Option<u32>,
}

/// The conversation currently shown in one PTY.
///
/// A CLI started by the agent inside a session inherits the session id and token, so
/// its events look like the session's own. They are told apart by conversation id:
/// the PTY follows one conversation and only moves on when the CLI that owns it says so.
#[derive(Debug, Default)]
struct LiveConversation {
    generation: u64,
    id: Option<String>,
    owner_pid: Option<u32>,
}

impl LiveConversation {
    /// Returns whether the event belongs to the session itself.
    fn accept(
        &mut self,
        event: &ConversationEvent,
        phase: ConversationPhase,
        is_alive: impl Fn(u32) -> bool,
    ) -> bool {
        let Some(id) = event.conversation_id.as_deref() else {
            return true;
        };
        let opens = matches!(
            phase,
            ConversationPhase::Started { .. } | ConversationPhase::Active
        );

        if self.id.as_deref() == Some(id) {
            if phase == ConversationPhase::Ended {
                self.id = None;
            }
            self.owner_pid = self.owner_pid.or(event.cli_pid);
            return true;
        }

        let owner = self.owner_pid;
        let same_process = owner.is_some() && owner == event.cli_pid;
        // The session's own CLI lives as long as the PTY does. If the process we
        // followed is gone, it was a nested one.
        let owner_gone = owner.is_some_and(|pid| !is_alive(pid));
        let cleared = phase == ConversationPhase::Started { cleared: true };
        let vacant = self.id.is_none() && (owner.is_none() || event.cli_pid.is_none());

        if opens && (vacant || same_process || owner_gone || cleared) {
            self.id = Some(id.to_string());
            self.owner_pid = event.cli_pid;
            return true;
        }
        // Late events of a conversation that already ended do no harm.
        self.id.is_none() && vacant
    }
}

static LIVE_CONVERSATIONS: Mutex<Option<HashMap<String, LiveConversation>>> = Mutex::new(None);

#[cfg(windows)]
fn process_is_alive(pid: u32) -> bool {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, WAIT_TIMEOUT},
        System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE},
    };
    // SAFETY: the handle is checked before use and closed exactly once.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return false;
        }
        let alive = WaitForSingleObject(handle, 0) == WAIT_TIMEOUT;
        CloseHandle(handle);
        alive
    }
}

/// Only the Windows bridge reports a pid, so there is never one to check here.
#[cfg(not(windows))]
fn process_is_alive(_pid: u32) -> bool {
    true
}

/// Resolves an event to its session, dropping events of nested CLIs.
pub fn resolve_session(
    app: &AppHandle,
    routing: &SessionRoutingHint,
    event: &ConversationEvent,
    phase: ConversationPhase,
) -> Option<String> {
    let active: HashSet<String> = lock(app.state::<PtyKillerMap>().inner())
        .keys()
        .cloned()
        .collect();
    let (session_id, generation) = {
        let meta_map = app.state::<PtySessionMetaMap>();
        let meta = lock(meta_map.inner());
        let running = meta
            .iter()
            .filter(|(sid, _)| active.contains(*sid))
            .map(|(sid, info)| (sid.as_str(), info));
        let sid = match_session(running, routing)?.to_string();
        let generation = meta.get(&sid)?.generation;
        (sid, generation)
    };

    // Claude announces every change of conversation, so only Codex needs the process check.
    let is_alive = |pid| routing.source == HookSource::ClaudeCode || process_is_alive(pid);

    let mut live = lock(&LIVE_CONVERSATIONS);
    let live = live.get_or_insert_with(HashMap::new);
    live.retain(|sid, _| active.contains(sid));
    let conversation = live.entry(session_id.clone()).or_default();
    if conversation.generation != generation {
        *conversation = LiveConversation {
            generation,
            ..Default::default()
        };
    }
    conversation
        .accept(event, phase, is_alive)
        .then_some(session_id)
}

/// Sessions whose permission prompt has not been noticed by the PTY reader yet.
static PERMISSION_PROMPTS: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// True once after a permission prompt appeared in this session.
///
/// No hook fires when the user answers the prompt. The PTY reader recognises the
/// resumed turn by its on-screen text, but only reports a change of state, so it has to
/// forget what it saw before the prompt.
pub fn take_permission_prompt(session_id: &str) -> bool {
    lock(&PERMISSION_PROMPTS)
        .as_mut()
        .is_some_and(|sessions| sessions.remove(session_id))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitingReason {
    Permission,
    Done,
}

impl WaitingReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Permission => "permission",
            Self::Done => "done",
        }
    }
}

#[derive(Debug, Clone)]
pub enum SessionStatusChange {
    Running,
    /// `notified`: the user already got a desktop notification for this.
    Waiting {
        reason: WaitingReason,
        notified: bool,
    },
    Error {
        message: String,
    },
}

pub fn emit_session_status(app: &AppHandle, session_id: &str, change: SessionStatusChange) {
    let (event, payload) = match change {
        SessionStatusChange::Running => (
            "pty-running",
            serde_json::json!({ "session_id": session_id }),
        ),
        SessionStatusChange::Waiting { reason, notified } => {
            if reason == WaitingReason::Permission {
                crate::session_activity::awaiting_answer(session_id);
                lock(&PERMISSION_PROMPTS)
                    .get_or_insert_with(HashSet::new)
                    .insert(session_id.to_string());
            }
            (
                "pty-waiting",
                serde_json::json!({
                    "session_id": session_id,
                    "reason": reason.as_str(),
                    "notified": notified,
                }),
            )
        }
        SessionStatusChange::Error { message } => (
            "pty-error",
            serde_json::json!({ "session_id": session_id, "error": message }),
        ),
    };
    let _ = app.emit(event, payload);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(runner_type: &str, workdir: &str) -> PtySessionMeta {
        PtySessionMeta {
            runner_type: runner_type.into(),
            workdir: workdir.into(),
            generation: 1,
        }
    }

    fn routing(id: Option<&str>, cwd: Option<&str>) -> SessionRoutingHint {
        SessionRoutingHint {
            source: HookSource::ClaudeCode,
            code_bar_session_id: id.map(Into::into),
            cwd: cwd.map(Into::into),
        }
    }

    fn find<'a>(
        sessions: &'a [(&'a str, PtySessionMeta)],
        routing: &SessionRoutingHint,
    ) -> Option<&'a str> {
        match_session(sessions.iter().map(|(sid, meta)| (*sid, meta)), routing)
    }

    #[test]
    fn session_id_routes_regardless_of_cwd() {
        let sessions = [
            ("1", meta("claude-code", "/repo")),
            ("2", meta("claude-code", "/repo")),
        ];
        assert_eq!(find(&sessions, &routing(Some("2"), Some("/repo/src"))), Some("2"));
        assert_eq!(find(&sessions, &routing(Some("1"), None)), Some("1"));
    }

    #[test]
    fn unknown_id_or_other_runner_never_falls_back_to_cwd() {
        let sessions = [("1", meta("claude-code", "/repo")), ("2", meta("codex", "/x"))];
        assert_eq!(find(&sessions, &routing(Some("9"), Some("/repo"))), None);
        assert_eq!(find(&sessions, &routing(Some("2"), Some("/x"))), None);
    }

    #[test]
    fn cwd_routes_only_when_unambiguous() {
        let shared = [
            ("1", meta("claude-code", "/repo")),
            ("2", meta("claude-code", "/repo/")),
        ];
        assert_eq!(find(&shared, &routing(None, Some("/repo"))), None);
        assert_eq!(find(&shared[..1], &routing(None, Some("/repo/"))), Some("1"));
        assert_eq!(find(&shared[..1], &routing(Some(" "), None)), None);
    }

    const STARTED: ConversationPhase = ConversationPhase::Started { cleared: false };
    const CLEARED: ConversationPhase = ConversationPhase::Started { cleared: true };
    const ACTIVE: ConversationPhase = ConversationPhase::Active;
    const ENDED: ConversationPhase = ConversationPhase::Ended;
    const OTHER: ConversationPhase = ConversationPhase::Other;

    fn step(
        live: &mut LiveConversation,
        id: &str,
        pid: Option<u32>,
        phase: ConversationPhase,
        alive: bool,
    ) -> bool {
        let event = ConversationEvent {
            conversation_id: Some(id.into()),
            cli_pid: pid,
        };
        live.accept(&event, phase, |_| alive)
    }

    #[test]
    fn nested_cli_is_ignored_with_and_without_pids() {
        for (outer, nested) in [(Some(10), Some(20)), (None, None)] {
            let mut live = LiveConversation::default();
            assert!(step(&mut live, "outer", outer, STARTED, true));
            assert!(step(&mut live, "outer", outer, ACTIVE, true));
            for phase in [STARTED, ACTIVE, OTHER, ENDED] {
                assert!(!step(&mut live, "nested", nested, phase, true));
            }
            assert!(step(&mut live, "outer", outer, OTHER, true));
        }
    }

    #[test]
    fn clear_moves_on_in_either_event_order() {
        for order in [[("a", ENDED), ("b", CLEARED)], [("b", CLEARED), ("a", ENDED)]] {
            for pid in [Some(10), None] {
                let mut live = LiveConversation::default();
                assert!(step(&mut live, "a", pid, ACTIVE, true));
                for (id, phase) in order {
                    step(&mut live, id, pid, phase, true);
                }
                assert!(step(&mut live, "b", pid, ACTIVE, true));
                assert_eq!(live.id.as_deref(), Some("b"));
                // A delayed Stop of the old conversation must not switch back.
                assert!(!step(&mut live, "a", pid, OTHER, true));
                assert_eq!(live.id.as_deref(), Some("b"));
            }
        }
    }

    #[test]
    fn interactive_resume_moves_on() {
        for pid in [Some(10), None] {
            let mut live = LiveConversation::default();
            step(&mut live, "a", pid, ACTIVE, true);
            step(&mut live, "a", pid, ENDED, true);
            assert!(step(&mut live, "b", pid, STARTED, true));
        }
    }

    #[test]
    fn a_nested_cli_cannot_take_over_between_conversations() {
        let mut live = LiveConversation::default();
        step(&mut live, "a", Some(10), ACTIVE, true);
        step(&mut live, "a", Some(10), ENDED, true);
        assert!(!step(&mut live, "nested", Some(20), ACTIVE, true));
        assert!(step(&mut live, "b", Some(10), ACTIVE, true));
    }

    #[test]
    fn a_finished_nested_cli_gives_way_to_the_real_one() {
        // Codex reports only finished turns, so a nested run can be heard first.
        let mut live = LiveConversation::default();
        assert!(step(&mut live, "nested", Some(20), ACTIVE, true));
        assert!(!step(&mut live, "outer", Some(10), ACTIVE, true));
        assert!(step(&mut live, "outer", Some(10), ACTIVE, false));
        assert_eq!(live.id.as_deref(), Some("outer"));
    }

    #[test]
    fn events_without_a_conversation_id_pass() {
        let mut live = LiveConversation::default();
        step(&mut live, "a", None, ACTIVE, true);
        assert!(live.accept(&ConversationEvent::default(), OTHER, |_| true));
    }

    #[test]
    fn permission_prompt_is_taken_once() {
        lock(&PERMISSION_PROMPTS)
            .get_or_insert_with(HashSet::new)
            .insert("perm-test".into());
        assert!(take_permission_prompt("perm-test"));
        assert!(!take_permission_prompt("perm-test"));
    }
}
