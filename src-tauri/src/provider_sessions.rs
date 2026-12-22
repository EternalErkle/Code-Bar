use std::path::Path;

use serde_json::Value;
use tauri::{AppHandle, Emitter};

use crate::session_lifecycle::HookSource;

fn extract_non_empty_string(value: Option<&Value>) -> Option<String> {
    value
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn extract_string_by_paths<'a>(json: &'a Value, paths: &[&[&str]]) -> Option<String> {
    for path in paths {
        let mut node = json;
        let mut ok = true;
        for key in *path {
            let Some(next) = node.get(*key) else {
                ok = false;
                break;
            };
            node = next;
        }
        if ok {
            if let Some(value) = extract_non_empty_string(Some(node)) {
                return Some(value);
            }
        }
    }
    None
}

fn extract_claude_session_id(json: &Value) -> Option<String> {
    let direct = extract_string_by_paths(
        json,
        &[
            &["session_id"],
            &["sessionId"],
            &["session", "id"],
            &["payload", "session_id"],
            &["payload", "sessionId"],
            &["payload", "session", "id"],
        ],
    );
    if direct.is_some() {
        return direct;
    }

    let transcript_path = extract_string_by_paths(
        json,
        &[
            &["transcript_path"],
            &["transcriptPath"],
            &["payload", "transcript_path"],
            &["payload", "transcriptPath"],
        ],
    )?;
    Path::new(&transcript_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn extract_codex_session_id(json: &Value) -> Option<String> {
    // Codex 的 cwd 只能定位到“目录”，不能唯一定位到“当前新建的 session”。
    // 新建多个会话或重复进入同目录时，按 cwd 回扫历史记录会把旧 session 误绑到新会话上。
    //
    // On Windows, Codex hooks are disabled, so the only structured signal we get is the
    // `notify` payload. That payload identifies the conversation with a thread id rather
    // than a session id. We could not verify the exact spelling against a live Codex
    // install (no Codex CLI on the build machine), so every plausible spelling is accepted
    // defensively; the first one present wins.
    extract_string_by_paths(
        json,
        &[
            &["session_id"],
            &["sessionId"],
            &["session", "id"],
            &["payload", "session_id"],
            &["payload", "sessionId"],
            &["payload", "session", "id"],
            // Unverified: Codex notify thread identifiers.
            &["thread_id"],
            &["threadId"],
            &["thread-id"],
            &["thread", "id"],
            &["conversation_id"],
            &["conversationId"],
            &["payload", "thread_id"],
            &["payload", "threadId"],
            &["payload", "thread-id"],
            &["payload", "thread", "id"],
            &["payload", "conversation_id"],
            &["payload", "conversationId"],
        ],
    )
}

/// The provider's own id of the conversation an event came from.
///
/// It later becomes `--resume <id>` on a command line, so anything outside a
/// conservative character set is treated as missing.
pub fn conversation_id(source: HookSource, json: &Value) -> Option<String> {
    let id = match source {
        HookSource::ClaudeCode => extract_claude_session_id(json),
        HookSource::Codex => extract_codex_session_id(json),
    }?;
    let valid = id
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_');
    if !valid {
        eprintln!("[provider-session] ignored an id with unexpected characters");
    }
    valid.then_some(id)
}

/// Tells the UI which conversation to resume next time.
///
/// Only called once a conversation has done work: a fresh one, for example right after
/// `/clear`, has no transcript yet and could not be resumed.
pub fn emit_provider_session_bound(
    app: &AppHandle,
    source: HookSource,
    session_id: &str,
    provider_session_id: &str,
) {
    let _ = app.emit(
        "provider-session-bound",
        serde_json::json!({
            "session_id": session_id,
            "runner_type": source.runner_type(),
            "provider_session_id": provider_session_id,
        }),
    );
}
