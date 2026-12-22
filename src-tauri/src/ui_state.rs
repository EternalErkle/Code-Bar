use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use tauri::Manager;

use crate::git::worktree::{current_branch, default_base_branch, is_linked_worktree_of};
use crate::runtime_scope::{known_worktree_dirs, ui_state_namespace_dir};
use crate::util::normalize_expanded_path;

const UI_STATE_DIR: &str = "ui-state";
const DELETED_UI_STATE_KEY: &str = "code-bar-deleted-items";
const RECOVERY_BINDINGS_KEY: &str = "code-bar-recovery-bindings";
const SESSION_ID_STATE_KEY: &str = "code-bar-session-id-state";
/// Held by every command that reads a state file and writes it back, and by plain writes.
static STATE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
/// Damaged state files set aside since launch, until the UI collects them.
static STATE_NOTICES: std::sync::Mutex<Vec<StateNotice>> = std::sync::Mutex::new(Vec::new());

/// Added to the session id floor after a state file was lost: ids it recorded are unknown,
/// and reusing one would attach a new session to an old conversation.
const LOST_STATE_ID_MARGIN: u64 = 1000;

fn lock_state() -> std::sync::MutexGuard<'static, ()> {
    STATE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StateNotice {
    key: String,
    /// Where the damaged file was kept.
    path: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RecoveredRunnerConfig {
    r#type: String,
    cli_path: String,
    cli_args: String,
    api_base_url: String,
    api_key_override: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveredSession {
    id: String,
    name: String,
    /// 目录名来自用户自定义名称时为 true，首条消息不应覆盖它
    name_is_custom: bool,
    workspace_id: String,
    workdir: String,
    status: String,
    current_task: String,
    created_at: u64,
    diff_files: Vec<serde_json::Value>,
    output: Vec<String>,
    runner: RecoveredRunnerConfig,
    branch_name: Option<String>,
    base_branch: Option<String>,
    worktree_path: Option<String>,
    provider_session_id: Option<String>,
    repo_path: Option<String>,
    #[serde(flatten)]
    isolation: IsolationRecord,
}

/// How a session is separated from the main checkout, and what Code Bar may delete with it.
/// Empty fields mean "not recorded"; the frontend then derives them from the paths.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IsolationRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    isolation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owns_worktree: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owns_branch: Option<bool>,
}

#[derive(Debug, Clone)]
struct RecoveryHint {
    runner_type: String,
    provider_session_id: String,
    current_task: String,
    modified_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub struct DeletedSessionRef {
    session_id: String,
    #[serde(default)]
    workspace_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub struct DeletedWorkspaceRef {
    workspace_id: String,
    #[serde(default)]
    path: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeletedUiState {
    #[serde(default)]
    session_ids: Vec<String>,
    #[serde(default)]
    workspace_ids: Vec<String>,
    #[serde(default)]
    sessions: Vec<DeletedSessionRef>,
    #[serde(default)]
    workspaces: Vec<DeletedWorkspaceRef>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteSessionInput {
    session_id: String,
    #[serde(default)]
    workspace_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteWorkspaceInput {
    workspace_id: String,
    #[serde(default)]
    path: Option<String>,
}

/// Everything needed to rebuild a session when the UI state is lost.
/// Writers may know only part of it; `merged_over` keeps the rest.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryBinding {
    session_id: String,
    runner_type: String,
    /// Empty until the CLI reports its conversation.
    #[serde(default)]
    provider_session_id: String,
    #[serde(default)]
    worktree_path: Option<String>,
    #[serde(default)]
    updated_at_ms: u64,
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    repo_path: Option<String>,
    #[serde(default)]
    workdir: Option<String>,
    #[serde(default)]
    base_branch: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    name_is_custom: bool,
    #[serde(flatten)]
    isolation: IsolationRecord,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionIdState {
    #[serde(default = "default_next_session_id")]
    next_session_id: u64,
}

fn default_next_session_id() -> u64 {
    1
}

fn normalize_optional_string(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn normalize_path(value: Option<String>) -> Option<String> {
    normalize_optional_string(value).map(|path| normalize_expanded_path(&path))
}

impl RecoveryBinding {
    fn normalized(self) -> Option<Self> {
        let session_id = self.session_id.trim().to_string();
        let runner_type = self.runner_type.trim().to_string();
        let provider_session_id = self.provider_session_id.trim().to_string();
        if session_id.is_empty() || runner_type.is_empty() {
            return None;
        }

        Some(Self {
            session_id,
            runner_type,
            provider_session_id,
            worktree_path: normalize_path(self.worktree_path),
            updated_at_ms: if self.updated_at_ms == 0 {
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .ok()
                    .map(|duration| duration.as_millis() as u64)
                    .unwrap_or(0)
            } else {
                self.updated_at_ms
            },
            workspace_id: normalize_optional_string(self.workspace_id),
            repo_path: normalize_optional_string(self.repo_path),
            workdir: normalize_optional_string(self.workdir),
            base_branch: normalize_optional_string(self.base_branch),
            name: normalize_optional_string(self.name),
            ..self
        })
    }

    /// Fill fields this writer did not know from the stored binding.
    fn merged_over(mut self, stored: RecoveryBinding) -> Self {
        // A conversation id is meaningless to another runner.
        if self.provider_session_id.is_empty() && self.runner_type == stored.runner_type {
            self.provider_session_id = stored.provider_session_id;
        }
        if self.name.is_none() {
            self.name = stored.name;
            self.name_is_custom = stored.name_is_custom;
        }
        self.worktree_path = self.worktree_path.or(stored.worktree_path);
        self.workspace_id = self.workspace_id.or(stored.workspace_id);
        self.repo_path = self.repo_path.or(stored.repo_path);
        self.workdir = self.workdir.or(stored.workdir);
        self.base_branch = self.base_branch.or(stored.base_branch);
        if self.isolation == IsolationRecord::default() {
            self.isolation = stored.isolation;
        }
        self
    }
}

impl DeletedSessionRef {
    fn normalized(self) -> Option<Self> {
        let session_id = self.session_id.trim().to_string();
        if session_id.is_empty() {
            return None;
        }

        Some(Self {
            session_id,
            workspace_id: normalize_optional_string(self.workspace_id),
        })
    }

    fn matches(&self, session_id: &str, workspace_id: Option<&str>) -> bool {
        if self.session_id != session_id.trim() {
            return false;
        }

        match self.workspace_id.as_deref() {
            Some(expected) => workspace_id.map(str::trim) == Some(expected),
            None => true,
        }
    }
}

impl DeletedWorkspaceRef {
    fn normalized(self) -> Option<Self> {
        let workspace_id = self.workspace_id.trim().to_string();
        if workspace_id.is_empty() {
            return None;
        }

        Some(Self {
            workspace_id,
            path: normalize_path(self.path),
        })
    }

    fn matches(&self, workspace_id: &str, path: Option<&str>) -> bool {
        if self.workspace_id != workspace_id.trim() {
            return false;
        }

        match self.path.as_deref() {
            Some(expected) => normalize_path(path.map(|value| value.to_string())).as_deref() == Some(expected),
            None => true,
        }
    }
}

fn unique_session_refs(values: Vec<DeletedSessionRef>) -> Vec<DeletedSessionRef> {
    let mut seen = HashSet::new();
    let mut next = Vec::new();

    for value in values.into_iter().filter_map(DeletedSessionRef::normalized) {
        let key = (
            value.session_id.clone(),
            value.workspace_id.clone().unwrap_or_default(),
        );
        if seen.insert(key) {
            next.push(value);
        }
    }

    next.sort_by(|a, b| {
        a.session_id
            .cmp(&b.session_id)
            .then_with(|| a.workspace_id.cmp(&b.workspace_id))
    });
    next
}

fn unique_workspace_refs(values: Vec<DeletedWorkspaceRef>) -> Vec<DeletedWorkspaceRef> {
    let mut seen = HashSet::new();
    let mut next = Vec::new();

    for value in values.into_iter().filter_map(DeletedWorkspaceRef::normalized) {
        let key = (
            value.workspace_id.clone(),
            value.path.clone().unwrap_or_default(),
        );
        if seen.insert(key) {
            next.push(value);
        }
    }

    next.sort_by(|a, b| {
        a.workspace_id
            .cmp(&b.workspace_id)
            .then_with(|| a.path.cmp(&b.path))
    });
    next
}

fn normalize_deleted_ui_state(mut state: DeletedUiState) -> DeletedUiState {
    state.session_ids = state
        .session_ids
        .into_iter()
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    state.workspace_ids = state
        .workspace_ids
        .into_iter()
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    state.session_ids
        .sort_by_key(|id| id.parse::<u64>().unwrap_or(u64::MAX));
    state.workspace_ids.sort();
    state.sessions = unique_session_refs(state.sessions);
    state.workspaces = unique_workspace_refs(state.workspaces);
    state
}

fn ui_state_file(app: &tauri::AppHandle, key: &str) -> Result<PathBuf, String> {
    let sanitized = crate::util::sanitize_fs_component(key);

    app.path()
        .app_data_dir()
        .map(|dir| {
            let mut state_dir = dir.join(UI_STATE_DIR);
            if let Some(namespace) = ui_state_namespace_dir() {
                state_dir = state_dir.join(namespace);
            }
            state_dir.join(format!("{sanitized}.json"))
        })
        .map_err(|e| format!("app data folder: {e}"))
}

fn read_ui_state(app: &tauri::AppHandle, key: &str) -> Result<Option<String>, String> {
    let path = ui_state_file(app, key)?;
    match fs::read(&path) {
        // A few damaged bytes must not make every saved session unreadable.
        Ok(content) => Ok(Some(String::from_utf8_lossy(&content).into_owned())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Parsed content of a state file the UI owns.
pub fn read_saved_json(app: &tauri::AppHandle, key: &str) -> Result<Option<serde_json::Value>, String> {
    let _guard = lock_state();
    read_ui_state(app, key)?
        .map(|content| serde_json::from_str(&content).map_err(|e| format!("{key}: {e}")))
        .transpose()
}

fn write_ui_state(app: &tauri::AppHandle, key: &str, value: &str) -> Result<(), String> {
    let path = ui_state_file(app, key)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("{}: {e}", parent.display()))?;
    }

    write_atomically(&path, value)
}

/// Replace a file through a uniquely named sibling, so writers never share a temp file.
pub(crate) fn write_atomically(path: &Path, value: &str) -> Result<(), String> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tmp = path.with_extension(format!(
        "json.{}-{}.tmp",
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let result = fs::write(&tmp, value).and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map_err(|e| format!("{}: {e}", path.display()))
}

/// Move a damaged file aside so nothing overwrites it, and return its new path.
pub(crate) fn quarantine_file(path: &Path) -> std::io::Result<PathBuf> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or_default();
    let target = path.with_extension(format!("corrupt-{stamp}.json"));
    fs::rename(path, &target)?;
    Ok(target)
}

/// Read and parse a state file. A damaged file is set aside and reported as absent, with
/// `true` as the second value, so one bad file cannot block the app.
fn read_parsed<T: serde::de::DeserializeOwned>(
    app: &tauri::AppHandle,
    key: &str,
) -> Result<(Option<T>, bool), String> {
    let Some(content) = read_ui_state(app, key)? else {
        return Ok((None, false));
    };
    let error = match serde_json::from_str(&content) {
        Ok(value) => return Ok((Some(value), false)),
        Err(error) => error,
    };
    let path = ui_state_file(app, key)?;
    let kept = quarantine_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    eprintln!("[ui-state] {key} is damaged ({error}), kept as {}", kept.display());
    STATE_NOTICES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(StateNotice {
            key: key.to_string(),
            path: kept.to_string_lossy().to_string(),
        });
    Ok((None, true))
}

fn remove_ui_state_file(app: &tauri::AppHandle, key: &str) -> Result<(), String> {
    let path = ui_state_file(app, key)?;
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn read_deleted_ui_state(app: &tauri::AppHandle) -> Result<DeletedUiState, String> {
    Ok(normalize_deleted_ui_state(
        read_parsed(app, DELETED_UI_STATE_KEY)?.0.unwrap_or_default(),
    ))
}

fn write_deleted_ui_state(app: &tauri::AppHandle, state: &DeletedUiState) -> Result<(), String> {
    let payload = serde_json::to_string(&normalize_deleted_ui_state(state.clone()))
        .map_err(|e| e.to_string())?;
    write_ui_state(app, DELETED_UI_STATE_KEY, &payload)
}

fn normalize_bindings(bindings: Vec<RecoveryBinding>) -> Vec<RecoveryBinding> {
    bindings
        .into_iter()
        .filter_map(RecoveryBinding::normalized)
        .collect()
}

fn read_recovery_bindings(app: &tauri::AppHandle) -> Result<Vec<RecoveryBinding>, String> {
    Ok(normalize_bindings(
        read_parsed(app, RECOVERY_BINDINGS_KEY)?.0.unwrap_or_default(),
    ))
}

fn write_session_id_state(app: &tauri::AppHandle, state: &SessionIdState) -> Result<(), String> {
    let payload = serde_json::to_string(&SessionIdState {
        next_session_id: state.next_session_id.max(default_next_session_id()),
    })
    .map_err(|e| e.to_string())?;
    write_ui_state(app, SESSION_ID_STATE_KEY, &payload)
}

fn write_recovery_bindings(app: &tauri::AppHandle, bindings: &[RecoveryBinding]) -> Result<(), String> {
    if bindings.is_empty() {
        return remove_ui_state_file(app, RECOVERY_BINDINGS_KEY);
    }

    let payload = serde_json::to_string(bindings)
        .map_err(|e| e.to_string())?;
    write_ui_state(app, RECOVERY_BINDINGS_KEY, &payload)
}

fn merge_binding(bindings: &mut Vec<RecoveryBinding>, binding: RecoveryBinding) {
    let Some(mut binding) = binding.normalized() else {
        return;
    };
    if let Some(index) = bindings
        .iter()
        .position(|entry| entry.session_id == binding.session_id)
    {
        binding = binding.merged_over(bindings.swap_remove(index));
    }
    bindings.push(binding);
    bindings.sort_by(|a, b| a.session_id.cmp(&b.session_id));
}

/// Caller holds the state lock.
fn upsert_recovery_bindings(
    app: &tauri::AppHandle,
    updates: Vec<RecoveryBinding>,
) -> Result<(), String> {
    let mut bindings = read_recovery_bindings(app)?;
    for update in updates {
        merge_binding(&mut bindings, update);
    }
    write_recovery_bindings(app, &bindings)
}

fn remove_recovery_bindings_by_session_ids(
    app: &tauri::AppHandle,
    session_ids: &HashSet<String>,
) -> Result<(), String> {
    if session_ids.is_empty() {
        return Ok(());
    }

    let mut bindings = read_recovery_bindings(app)?;
    bindings.retain(|entry| !session_ids.contains(&entry.session_id));
    write_recovery_bindings(app, &bindings)
}

fn modified_millis(path: &Path) -> u64 {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn normalize_task_title(
    locale: crate::i18n::AppLocale,
    task: &str,
    session_id: &str,
) -> String {
    let trimmed = task.trim();
    if trimmed.is_empty() {
        return crate::i18n::translate(locale, "session.default_name", &[("id", session_id)]);
    }

    let chars = trimmed.chars().collect::<Vec<_>>();
    if chars.len() > 24 {
        format!("{}…", chars[..24].iter().collect::<String>())
    } else {
        trimmed.to_string()
    }
}

fn extract_claude_first_task(json: &serde_json::Value) -> Option<String> {
    let is_user = json.get("type").and_then(|v| v.as_str()) == Some("user");
    let role = json
        .get("message")
        .and_then(|message| message.get("role"))
        .and_then(|value| value.as_str());
    if !is_user || role != Some("user") {
        return None;
    }

    let content = json.get("message")?.get("content")?;
    let text = content.as_str()?.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

/// ~/.claude/projects 的一次性目录索引。
///
/// 之前 latest_claude_hint 每次调用都要 read_dir 整个 projects 目录，
/// 而启动时每个 worktree 都会调一次，等于按 session 数重复走文件系统。
/// 这里只列一次目录；单个 jsonl 的解析仍然按需进行，和原来一样。
struct ClaudeHistoryIndex {
    project_dirs: Vec<(String, PathBuf)>,
}

/// Claude names a project directory after the folder path, with every character that is not
/// an ASCII letter or digit replaced by `-`.
pub(crate) fn claude_project_dir_name(folder: &Path) -> String {
    folder
        .to_string_lossy()
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect()
}

/// True when the Claude project directory `name` belongs to this session's own worktree.
///
/// The full encoded path identifies it. Worktrees with the old `session-<id>` folder name
/// also match by that last segment, because they may have been moved to another drive since.
/// The segment must be whole: a plain `ends_with` would let session 1 claim session 11.
fn claude_dir_matches_session(name: &str, session_id: &str, worktree_path: &Path) -> bool {
    let encoded = claude_project_dir_name(worktree_path);
    if name.eq_ignore_ascii_case(&encoded) {
        return true;
    }
    let folder = worktree_path
        .file_name()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_default();
    numeric_session_id(&folder).as_deref() == Some(session_id)
        && name
            .strip_suffix(folder.as_str())
            .is_some_and(|head| head.is_empty() || head.ends_with('-'))
}

fn first_claude_task(locale: crate::i18n::AppLocale, transcript: &Path) -> String {
    fs::File::open(transcript)
        .ok()
        .and_then(|handle| {
            BufReader::new(handle)
                .lines()
                .map_while(Result::ok)
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(&line).ok())
                .find_map(|json| extract_claude_first_task(&json))
        })
        // 有些 Claude 会话在未成功发起首条 query 前也会落盘 session 文件。
        // 这种场景下仍然应该可恢复，任务标题退化为通用文案。
        .unwrap_or_else(|| crate::i18n::translate(locale, "session.continue_session", &[]))
}

#[cfg(test)]
mod claude_dir_match_tests {
    use super::claude_dir_matches_session;
    use std::path::Path;

    #[test]
    fn matches_the_encoded_folder_path() {
        let folder = Path::new("C:/Users/me/GitHub/.code-bar-worktrees/login-fix");
        assert!(claude_dir_matches_session(
            "C--Users-me-GitHub--code-bar-worktrees-login-fix",
            "9",
            folder
        ));
        // Same folder name in another place is another project.
        assert!(!claude_dir_matches_session("D--work-login-fix", "9", folder));
    }

    #[test]
    fn numbered_folder_still_matches_after_a_move() {
        let folder = Path::new("D:/code-bar-worktrees/app-1234/session-1");
        assert!(claude_dir_matches_session("C--old-worktrees-session-1", "1", folder));
        // The regression: session 1 must not bind to session 11 or 21.
        assert!(!claude_dir_matches_session("C--old-worktrees-session-11", "1", folder));
        assert!(!claude_dir_matches_session("C--old-worktrees-session-21", "1", folder));
        assert!(!claude_dir_matches_session("C--Users-me-Code-Bar", "1", folder));
        // A custom name that looks like another session's number proves nothing.
        assert!(!claude_dir_matches_session("C--old-worktrees-session-1", "9", folder));
    }
}

impl ClaudeHistoryIndex {
    fn load() -> Self {
        let mut project_dirs = Vec::new();
        let Some(projects_dir) = crate::util::resolve_provider_file_path("claude-code", "projects") else {
            return Self { project_dirs };
        };
        let Ok(project_entries) = fs::read_dir(&projects_dir) else {
            return Self { project_dirs };
        };

        for entry in project_entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            project_dirs.push((name.to_string(), path));
        }

        Self { project_dirs }
    }

    /// Newest conversation held in the session's own worktree. Only meaningful for folders
    /// that no other session uses.
    fn latest_hint(
        &self,
        locale: crate::i18n::AppLocale,
        session_id: &str,
        worktree_path: &Path,
    ) -> Option<RecoveryHint> {
        let (modified_at_ms, transcript) = self
            .project_dirs
            .iter()
            .filter(|(name, _)| claude_dir_matches_session(name, session_id, worktree_path))
            .filter_map(|(_, path)| fs::read_dir(path).ok())
            .flat_map(|files| files.flatten().map(|file| file.path()))
            .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("jsonl"))
            .map(|path| (modified_millis(&path), path))
            .max_by_key(|(modified, _)| *modified)?;

        Some(RecoveryHint {
            runner_type: "claude-code".to_string(),
            provider_session_id: transcript.file_stem()?.to_str()?.to_string(),
            current_task: first_claude_task(locale, &transcript),
            modified_at_ms,
        })
    }

    /// Look up the transcript for one specific conversation id.
    ///
    /// Used when a session already has a stored binding: identity comes from the
    /// binding, and this only supplies the title and timestamp. Returning `None`
    /// means the transcript file is missing, not that the binding is wrong.
    fn hint_for_provider_session(
        &self,
        locale: crate::i18n::AppLocale,
        provider_session_id: &str,
    ) -> Option<RecoveryHint> {
        // Conversation ids are unique, so the folder they ran in does not matter.
        let file_name = format!("{}.jsonl", crate::util::sanitize_fs_component(provider_session_id));
        let transcript = self
            .project_dirs
            .iter()
            .map(|(_, path)| path.join(&file_name))
            .find(|path| path.is_file())?;

        Some(RecoveryHint {
            runner_type: "claude-code".to_string(),
            provider_session_id: provider_session_id.to_string(),
            current_task: first_claude_task(locale, &transcript),
            modified_at_ms: modified_millis(&transcript),
        })
    }
}

fn is_codex_wrapper_text(text: &str) -> bool {
    matches!(
        text.trim(),
        value if value.starts_with("<environment_context>") || value.starts_with("<turn_aborted>")
    )
}

fn extract_codex_first_task(json: &serde_json::Value) -> Option<String> {
    let payload = json.get("payload")?;
    if json.get("type").and_then(|value| value.as_str()) == Some("event_msg")
        && payload.get("type").and_then(|value| value.as_str()) == Some("user_message")
    {
        return payload
            .get("message")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|text| !text.is_empty() && !is_codex_wrapper_text(text))
            .map(ToString::to_string);
    }

    if json.get("type").and_then(|value| value.as_str()) == Some("response_item") {
        let message = payload.get("type").and_then(|value| value.as_str()) == Some("message");
        let role = payload.get("role").and_then(|value| value.as_str()) == Some("user");
        if !message || !role {
            return None;
        }
        let text = payload
            .get("content")
            .and_then(|value| value.as_array())
            .and_then(|items| {
                items.iter().find_map(|item| {
                    if item.get("type").and_then(|value| value.as_str()) != Some("input_text") {
                        return None;
                    }
                    let text = item.get("text").and_then(|value| value.as_str())?.trim();
                    if text.is_empty() || is_codex_wrapper_text(text) {
                        return None;
                    }
                    Some(text.to_string())
                })
            });
        if text.is_some() {
            return text;
        }
    }

    None
}

/// 最多解析多少个 Codex 会话文件。
///
/// 这个目录只增不减，全量解析的耗时随历史长度线性增长，
/// 而会话恢复只关心最近的那些。
const MAX_CODEX_HISTORY_FILES: usize = 400;

fn load_codex_history_index() -> HashMap<String, RecoveryHint> {
    let Some(sessions_dir) = crate::util::resolve_provider_file_path("codex", "sessions") else {
        return HashMap::new();
    };

    // 第一遍只收集路径和修改时间，不打开任何文件；
    // 按时间倒序截断之后才去解析内容。
    let mut candidates: Vec<(u64, PathBuf)> = Vec::new();
    let mut stack = vec![sessions_dir];

    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };

        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
                continue;
            }
            candidates.push((modified_millis(&path), path));
        }
    }

    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    candidates.truncate(MAX_CODEX_HISTORY_FILES);

    let mut hints = HashMap::new();
    for (_, path) in candidates {
        {
            let Ok(handle) = fs::File::open(&path) else {
                continue;
            };
            let reader = BufReader::new(handle);
            let mut provider_session_id = String::new();
            let mut cwd = String::new();
            let mut first_task = String::new();

            for line in reader.lines().map_while(Result::ok) {
                let Ok(json) = serde_json::from_str::<serde_json::Value>(&line) else {
                    continue;
                };

                if provider_session_id.is_empty() {
                    provider_session_id = json
                        .get("payload")
                        .and_then(|payload| payload.get("id"))
                        .and_then(|value| value.as_str())
                        .unwrap_or_default()
                        .trim()
                        .to_string();
                }

                if cwd.is_empty() {
                    cwd = json
                        .get("payload")
                        .and_then(|payload| payload.get("cwd"))
                        .and_then(|value| value.as_str())
                        .unwrap_or_default()
                        .trim()
                        .to_string();
                }

                if first_task.is_empty() {
                    if let Some(task) = extract_codex_first_task(&json) {
                        first_task = task;
                    }
                }

                if !provider_session_id.is_empty() && !cwd.is_empty() && !first_task.is_empty() {
                    break;
                }
            }

            if provider_session_id.is_empty() || cwd.is_empty() || first_task.is_empty() {
                continue;
            }

            let normalized_cwd = normalize_expanded_path(&cwd);
            let candidate = RecoveryHint {
                runner_type: "codex".to_string(),
                provider_session_id,
                current_task: first_task,
                modified_at_ms: modified_millis(&path),
            };
            let slot = hints.entry(normalized_cwd).or_insert_with(|| candidate.clone());
            if slot.modified_at_ms < candidate.modified_at_ms {
                *slot = candidate;
            }
        }
    }

    hints
}

/// The conversation a stored binding points at. The binding alone decides which one it is;
/// history files only add a title and a timestamp.
fn hint_from_binding(
    locale: crate::i18n::AppLocale,
    binding: &RecoveryBinding,
    codex_history: &HashMap<String, RecoveryHint>,
    claude_index: &ClaudeHistoryIndex,
) -> Option<RecoveryHint> {
    if binding.provider_session_id.is_empty() {
        return None;
    }
    let found = match binding.runner_type.as_str() {
        "claude-code" => claude_index.hint_for_provider_session(locale, &binding.provider_session_id),
        "codex" => codex_history
            .values()
            .find(|hint| hint.provider_session_id == binding.provider_session_id)
            .cloned(),
        _ => return None,
    };
    let mut hint = found.unwrap_or_else(|| RecoveryHint {
        runner_type: binding.runner_type.clone(),
        provider_session_id: binding.provider_session_id.clone(),
        current_task: crate::i18n::translate(locale, "session.continue_session", &[]),
        modified_at_ms: 0,
    });
    hint.modified_at_ms = hint.modified_at_ms.max(binding.updated_at_ms);
    Some(hint)
}

/// A session without a recorded conversation may take the newest one in its folder, but only
/// when the folder is its own worktree. In a shared folder that could be anybody's.
fn hint_for_backfill(
    locale: crate::i18n::AppLocale,
    session: &RecoveryBinding,
    stored: Option<&RecoveryBinding>,
    codex_history: &HashMap<String, RecoveryHint>,
    claude_index: &ClaudeHistoryIndex,
) -> Option<RecoveryHint> {
    if !session.provider_session_id.trim().is_empty() {
        return None;
    }
    let from_binding = stored
        .filter(|stored| stored.runner_type == session.runner_type)
        .and_then(|stored| hint_from_binding(locale, stored, codex_history, claude_index));
    if from_binding.is_some() {
        return from_binding;
    }
    if session.isolation.owns_worktree != Some(true) {
        return None;
    }
    let worktree_path = session.worktree_path.as_deref()?;
    match session.runner_type.as_str() {
        "claude-code" => {
            claude_index.latest_hint(locale, &session.session_id, Path::new(worktree_path))
        }
        "codex" => codex_history
            .get(&normalize_expanded_path(worktree_path))
            .cloned(),
        _ => None,
    }
}

fn numeric_session_id(name: &str) -> Option<String> {
    let trimmed = name.strip_prefix("session-")?;
    if trimmed.chars().all(|ch| ch.is_ascii_digit()) {
        Some(trimmed.to_string())
    } else {
        None
    }
}

/// worktree 路径 → session id 的反查表。
/// 用户自定义名称的目录不再内嵌 session id，只能靠恢复绑定记录的路径认领。
fn worktree_owner_index(bindings: &HashMap<String, RecoveryBinding>) -> HashMap<String, String> {
    bindings
        .values()
        .filter_map(|binding| {
            let path = normalize_path(binding.worktree_path.clone())?;
            Some((path, binding.session_id.clone()))
        })
        .collect()
}

/// worktree 目录 → (session id, 名称是否用户自定义)。
/// 绑定文件是显式记录，优先于按目录名猜测：用户把 session 命名为
/// “session 123”时 slug 与旧式编号目录同形，只看目录名会认错 id。
fn resolve_worktree_session(
    dir_name: &str,
    worktree_key: &str,
    worktree_owner: &HashMap<String, String>,
) -> Option<(String, bool)> {
    match worktree_owner.get(worktree_key) {
        Some(id) => {
            // 目录名正是该 id 的旧式写法时才算自动命名，其余都是用户起的名字
            let is_legacy = numeric_session_id(dir_name).as_deref() == Some(id.as_str());
            Some((id.clone(), !is_legacy))
        }
        None => numeric_session_id(dir_name).map(|id| (id, false)),
    }
}

fn parse_numeric_session_id(value: &str) -> Option<u64> {
    value.trim().parse::<u64>().ok()
}

fn collect_known_session_id_floor(
    deleted_state: &DeletedUiState,
    recovery_bindings: &[RecoveryBinding],
    workspaces: &[RecoverWorkspaceInput],
    existing_session_ids: &[String],
) -> u64 {
    let mut max_seen = 0_u64;

    for id in existing_session_ids {
        if let Some(value) = parse_numeric_session_id(id) {
            max_seen = max_seen.max(value);
        }
    }

    for id in &deleted_state.session_ids {
        if let Some(value) = parse_numeric_session_id(id) {
            max_seen = max_seen.max(value);
        }
    }

    for entry in &deleted_state.sessions {
        if let Some(value) = parse_numeric_session_id(&entry.session_id) {
            max_seen = max_seen.max(value);
        }
    }

    for binding in recovery_bindings {
        if let Some(value) = parse_numeric_session_id(&binding.session_id) {
            max_seen = max_seen.max(value);
        }
    }

    for workspace in workspaces {
        let normalized_workspace_path = normalize_path(Some(workspace.workspace_path.clone())).unwrap_or_default();
        if normalized_workspace_path.is_empty() {
            continue;
        }

        // The older flat folder is shared by several repos. Ids are global, so counting
        // another repo's folders only raises the floor.
        for entry in worktree_entries(Path::new(&normalized_workspace_path), None) {
            let worktree_path = entry;
            if !worktree_path.is_dir() {
                continue;
            }

            let Some(dir_name) = worktree_path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let Some(session_id) = numeric_session_id(dir_name) else {
                continue;
            };
            let Some(value) = parse_numeric_session_id(&session_id) else {
                continue;
            };

            max_seen = max_seen.max(value);
        }
    }

    max_seen
}

/// Folders inside every directory where this repo's worktrees may live.
fn worktree_entries(repo_root: &Path, custom_location: Option<&str>) -> Vec<PathBuf> {
    known_worktree_dirs(repo_root, custom_location)
        .into_iter()
        .filter_map(|dir| fs::read_dir(dir).ok())
        .flat_map(|entries| entries.flatten().map(|entry| entry.path()))
        .collect()
}

fn next_session_id(stored: u64, floor: u64, state_lost: bool) -> u64 {
    let margin = if state_lost { LOST_STATE_ID_MARGIN } else { 1 };
    stored.max(floor.saturating_add(margin))
}

#[tauri::command]
pub async fn reserve_session_id(
    app: tauri::AppHandle,
    workspaces: Vec<RecoverWorkspaceInput>,
    existing_session_ids: Vec<String>,
) -> Result<String, String> {
    let _guard = lock_state();
    let (deleted, deleted_lost) = read_parsed::<DeletedUiState>(&app, DELETED_UI_STATE_KEY)?;
    let (bindings, bindings_lost) =
        read_parsed::<Vec<RecoveryBinding>>(&app, RECOVERY_BINDINGS_KEY)?;
    let (stored, id_state_lost) = read_parsed::<SessionIdState>(&app, SESSION_ID_STATE_KEY)?;
    let deleted_state = normalize_deleted_ui_state(deleted.unwrap_or_default());
    let recovery_bindings = normalize_bindings(bindings.unwrap_or_default());
    let floor = collect_known_session_id_floor(
        &deleted_state,
        &recovery_bindings,
        &workspaces,
        &existing_session_ids,
    );

    let candidate = next_session_id(
        stored.unwrap_or_default().next_session_id,
        floor,
        deleted_lost || bindings_lost || id_state_lost,
    );
    write_session_id_state(
        &app,
        &SessionIdState {
            next_session_id: candidate.saturating_add(1),
        },
    )?;
    Ok(candidate.to_string())
}

#[tauri::command]
pub async fn load_ui_states(
    app: tauri::AppHandle,
    keys: Vec<String>,
) -> Result<HashMap<String, Option<String>>, String> {
    let _guard = lock_state();
    let mut states = HashMap::new();
    for key in keys {
        // Only the frontend knows the shape. Checking that it parses keeps a damaged file
        // from being replaced by an empty state.
        let (value, _) = read_parsed::<serde_json::Value>(&app, &key)?;
        let content = if value.is_some() { read_ui_state(&app, &key)? } else { None };
        states.insert(key, content);
    }
    Ok(states)
}

/// Damaged state files set aside since the last call.
#[tauri::command]
pub async fn take_state_notices() -> Vec<StateNotice> {
    std::mem::take(
        &mut *STATE_NOTICES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
}

#[tauri::command]
pub async fn save_ui_state(app: tauri::AppHandle, key: String, value: String) -> Result<(), String> {
    let _guard = lock_state();
    write_ui_state(&app, &key, &value)
}

#[tauri::command]
pub async fn remove_ui_state(app: tauri::AppHandle, key: String) -> Result<(), String> {
    let _guard = lock_state();
    remove_ui_state_file(&app, &key)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackfilledSessionBinding {
    session_id: String,
    provider_session_id: String,
}

#[tauri::command]
pub async fn load_deleted_ui_state(app: tauri::AppHandle) -> Result<DeletedUiState, String> {
    let _guard = lock_state();
    read_deleted_ui_state(&app)
}

/// Record what is known about a session. Fields left out keep their stored value.
#[tauri::command]
pub async fn save_recovery_binding(
    app: tauri::AppHandle,
    input: RecoveryBinding,
) -> Result<(), String> {
    let _guard = lock_state();
    upsert_recovery_bindings(&app, vec![input])
}

/// Store the current facts about every session and find missing conversation ids.
fn backfill_session_bindings_with(
    app: &tauri::AppHandle,
    locale: crate::i18n::AppLocale,
    sessions: Vec<RecoveryBinding>,
    codex_history: &HashMap<String, RecoveryHint>,
    claude_index: &ClaudeHistoryIndex,
) -> Result<Vec<BackfilledSessionBinding>, String> {
    let _guard = lock_state();
    let stored = read_recovery_bindings(app)?
        .into_iter()
        .map(|binding| (binding.session_id.clone(), binding))
        .collect::<HashMap<_, _>>();
    let mut backfilled = Vec::new();
    let mut updates = Vec::new();

    for mut session in sessions {
        if let Some(hint) = hint_for_backfill(
            locale,
            &session,
            stored.get(&session.session_id),
            codex_history,
            claude_index,
        ) {
            session.provider_session_id = hint.provider_session_id.clone();
            backfilled.push(BackfilledSessionBinding {
                session_id: session.session_id.clone(),
                provider_session_id: hint.provider_session_id,
            });
        }
        updates.push(session);
    }

    upsert_recovery_bindings(app, updates)?;
    Ok(backfilled)
}

#[tauri::command]
pub async fn mark_deleted_items(
    app: tauri::AppHandle,
    session_ids: Vec<String>,
    workspace_ids: Vec<String>,
    session_refs: Vec<DeleteSessionInput>,
    workspace_refs: Vec<DeleteWorkspaceInput>,
) -> Result<(), String> {
    let _guard = lock_state();
    let mut state = read_deleted_ui_state(&app)?;
    // A deleted session must not come back, and its folder may be claimed by a later one.
    let removed_ids = session_ids
        .iter()
        .chain(session_refs.iter().map(|item| &item.session_id))
        .map(|id| id.trim().to_string())
        .collect::<HashSet<_>>();
    let mut next_session_ids = state.session_ids.into_iter().collect::<HashSet<_>>();
    let mut next_workspace_ids = state.workspace_ids.into_iter().collect::<HashSet<_>>();
    let mut next_session_refs = state.sessions;
    let mut next_workspace_refs = state.workspaces;

    session_ids
        .into_iter()
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
        .for_each(|id| {
            next_session_ids.insert(id);
        });
    workspace_ids
        .into_iter()
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
        .for_each(|id| {
            next_workspace_ids.insert(id);
        });

    next_session_refs.extend(session_refs.into_iter().filter_map(|item| {
        DeletedSessionRef {
            session_id: item.session_id,
            workspace_id: item.workspace_id,
        }
        .normalized()
    }));
    next_workspace_refs.extend(workspace_refs.into_iter().filter_map(|item| {
        DeletedWorkspaceRef {
            workspace_id: item.workspace_id,
            path: item.path,
        }
        .normalized()
    }));

    state.session_ids = next_session_ids.into_iter().collect();
    state.workspace_ids = next_workspace_ids.into_iter().collect();
    state.sessions = unique_session_refs(next_session_refs);
    state.workspaces = unique_workspace_refs(next_workspace_refs);
    write_deleted_ui_state(&app, &state)?;
    remove_recovery_bindings_by_session_ids(&app, &removed_ids)
}

#[tauri::command]
pub async fn clear_deleted_items(
    app: tauri::AppHandle,
    session_ids: Vec<String>,
    workspace_ids: Vec<String>,
    session_refs: Vec<DeleteSessionInput>,
    workspace_refs: Vec<DeleteWorkspaceInput>,
) -> Result<(), String> {
    let _guard = lock_state();
    let mut state = read_deleted_ui_state(&app)?;
    let removed_session_ids = session_ids.into_iter().collect::<HashSet<_>>();
    let removed_workspace_ids = workspace_ids.into_iter().collect::<HashSet<_>>();
    let removed_session_refs = session_refs
        .into_iter()
        .filter_map(|item| {
            DeletedSessionRef {
                session_id: item.session_id,
                workspace_id: item.workspace_id,
            }
            .normalized()
        })
        .collect::<Vec<_>>();
    let removed_workspace_refs = workspace_refs
        .into_iter()
        .filter_map(|item| {
            DeletedWorkspaceRef {
                workspace_id: item.workspace_id,
                path: item.path,
            }
            .normalized()
        })
        .collect::<Vec<_>>();

    state.session_ids
        .retain(|id| !removed_session_ids.contains(id));
    state.workspace_ids
        .retain(|id| !removed_workspace_ids.contains(id));
    remove_recovery_bindings_by_session_ids(&app, &removed_session_ids)?;
    state.sessions.retain(|entry| {
        !removed_session_refs
            .iter()
            .any(|removed| removed.matches(&entry.session_id, entry.workspace_id.as_deref()))
    });
    state.workspaces.retain(|entry| {
        !removed_workspace_refs
            .iter()
            .any(|removed| removed.matches(&entry.workspace_id, entry.path.as_deref()))
    });

    if state.session_ids.is_empty()
        && state.workspace_ids.is_empty()
        && state.sessions.is_empty()
        && state.workspaces.is_empty()
    {
        remove_ui_state_file(&app, DELETED_UI_STATE_KEY)
    } else {
        write_deleted_ui_state(&app, &state)
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoverWorkspaceInput {
    workspace_id: String,
    workspace_path: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceSessionBootstrap {
    recovered: Vec<RecoveredSession>,
    backfilled: Vec<BackfilledSessionBinding>,
}

/// 启动时的单次入口：恢复缺失的 session，并补全已有 session 的会话绑定。
/// 两份历史索引各建一次。扫描要读几百个文件，所以放到阻塞线程池里，不占主线程。
///
/// 两半各自吞掉自己的错误：恢复失败不应拦住启动。
#[tauri::command]
pub async fn bootstrap_workspace_sessions(
    app: tauri::AppHandle,
    workspaces: Vec<RecoverWorkspaceInput>,
    existing_session_ids: Vec<String>,
    sessions: Vec<RecoveryBinding>,
    worktree_location: Option<String>,
) -> Result<WorkspaceSessionBootstrap, String> {
    if workspaces.is_empty() && sessions.is_empty() {
        return Ok(WorkspaceSessionBootstrap {
            recovered: vec![],
            backfilled: vec![],
        });
    }

    tauri::async_runtime::spawn_blocking(move || {
        let locale = crate::i18n::current_locale(&app.state::<crate::i18n::LocaleState>());
        let codex_history = load_codex_history_index();
        let claude_index = ClaudeHistoryIndex::load();

        let recovered = recover_sessions_with(
            &app,
            locale,
            workspaces,
            existing_session_ids,
            worktree_location.as_deref(),
            &codex_history,
            &claude_index,
        )
        .unwrap_or_else(|error| {
            eprintln!("[ui-state] session recovery failed: {error}");
            vec![]
        });
        let backfilled =
            backfill_session_bindings_with(&app, locale, sessions, &codex_history, &claude_index)
                .unwrap_or_else(|error| {
                    eprintln!("[ui-state] binding backfill failed: {error}");
                    vec![]
                });

        WorkspaceSessionBootstrap {
            recovered,
            backfilled,
        }
    })
    .await
    .map_err(|e| e.to_string())
}

/// One repository of a workspace. A workspace with several has one entry for each.
struct RepoEntry {
    workspace_id: String,
    /// As the user chose it.
    path: String,
    /// Normalized, for comparisons.
    key: String,
}

/// The workspace a session was recorded in, if it still exists.
fn recorded_workspace<'a>(binding: &'a RecoveryBinding, entries: &[RepoEntry]) -> Option<&'a str> {
    binding
        .workspace_id
        .as_deref()
        .filter(|id| entries.iter().any(|entry| entry.workspace_id == *id))
}

/// Whether a recorded session belongs to this repository entry. Two repositories can hold
/// worktrees and branches of the same name, so the recorded repository decides.
fn binding_belongs_to_repo(binding: &RecoveryBinding, entry: &RepoEntry, entries: &[RepoEntry]) -> bool {
    let recorded_repo = normalize_path(binding.repo_path.clone());
    match recorded_workspace(binding, entries) {
        Some(id) if id != entry.workspace_id => false,
        Some(id) => {
            let repos = || entries.iter().filter(|other| other.workspace_id == id);
            match recorded_repo.filter(|repo| repos().any(|other| other.key == *repo)) {
                Some(repo) => repo == entry.key,
                // Unknown repository: the session goes to the workspace's main one.
                None => repos().next().is_some_and(|main| main.key == entry.key),
            }
        }
        // A workspace added again has a new id; its folder is still the same.
        None => recorded_repo.or_else(|| normalize_path(binding.workdir.clone())).as_ref() == Some(&entry.key),
    }
}

#[allow(clippy::too_many_arguments)]
fn recover_sessions_with(
    app: &tauri::AppHandle,
    locale: crate::i18n::AppLocale,
    workspaces: Vec<RecoverWorkspaceInput>,
    existing_session_ids: Vec<String>,
    worktree_location: Option<&str>,
    codex_history: &HashMap<String, RecoveryHint>,
    claude_index: &ClaudeHistoryIndex,
) -> Result<Vec<RecoveredSession>, String> {
    let (deleted_state, recovery_bindings) = {
        let _guard = lock_state();
        (read_deleted_ui_state(app)?, read_recovery_bindings(app)?)
    };
    Ok(recover_from(
        locale,
        &deleted_state,
        recovery_bindings,
        workspaces,
        existing_session_ids,
        worktree_location,
        codex_history,
        claude_index,
    ))
}

#[allow(clippy::too_many_arguments)]
fn recover_from(
    locale: crate::i18n::AppLocale,
    deleted_state: &DeletedUiState,
    recovery_bindings: Vec<RecoveryBinding>,
    workspaces: Vec<RecoverWorkspaceInput>,
    existing_session_ids: Vec<String>,
    worktree_location: Option<&str>,
    codex_history: &HashMap<String, RecoveryHint>,
    claude_index: &ClaudeHistoryIndex,
) -> Vec<RecoveredSession> {
    let recovery_bindings = recovery_bindings
        .into_iter()
        .map(|binding| (binding.session_id.clone(), binding))
        .collect::<HashMap<_, _>>();
    // Grows with every recovered session, so no id is recovered twice.
    let mut known = existing_session_ids.into_iter().collect::<HashSet<_>>();
    let worktree_owner = worktree_owner_index(&recovery_bindings);
    let mut recovered = Vec::new();

    let entries: Vec<RepoEntry> = workspaces
        .into_iter()
        .filter_map(|input| {
            Some(RepoEntry {
                key: normalize_path(Some(input.workspace_path.clone()))?,
                workspace_id: input.workspace_id,
                path: input.workspace_path,
            })
        })
        .collect();
    for workspace in &entries {
        let workspace_path = &workspace.key;
        if deleted_state.workspace_ids.contains(&workspace.workspace_id)
            || deleted_state
                .workspaces
                .iter()
                .any(|entry| entry.matches(&workspace.workspace_id, Some(workspace_path)))
        {
            continue;
        }
        let repo_root = PathBuf::from(workspace_path);
        let fallback_base = default_base_branch(&repo_root);
        let is_deleted = |session_id: &str| {
            deleted_state.session_ids.iter().any(|id| id == session_id)
                || deleted_state
                    .sessions
                    .iter()
                    .any(|entry| entry.matches(session_id, Some(&workspace.workspace_id)))
        };

        // (session id, folder, linked worktree?, name given by the user)
        let mut found: Vec<(String, PathBuf, bool, Option<String>)> = Vec::new();
        for folder in worktree_entries(&repo_root, worktree_location) {
            let Some(dir_name) = folder.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let key = normalize_expanded_path(&folder.to_string_lossy());
            let Some((session_id, name_is_custom)) =
                resolve_worktree_session(dir_name, &key, &worktree_owner)
            else {
                continue;
            };
            // The older flat folder also holds worktrees of other repos.
            if known.contains(&session_id)
                || is_deleted(&session_id)
                || !is_linked_worktree_of(&repo_root, &folder)
                || recovery_bindings
                    .get(&session_id)
                    .and_then(|binding| recorded_workspace(binding, &entries))
                    .is_some_and(|id| id != workspace.workspace_id)
            {
                continue;
            }
            let custom_name = name_is_custom.then(|| dir_name.to_string());
            known.insert(session_id.clone());
            found.push((session_id, folder, true, custom_name));
        }
        // Sessions in the main checkout or in a worktree Code Bar did not create.
        for binding in recovery_bindings.values() {
            let Some(workdir) = binding.workdir.as_deref().map(PathBuf::from) else {
                continue;
            };
            if known.contains(&binding.session_id)
                || is_deleted(&binding.session_id)
                || !binding_belongs_to_repo(binding, workspace, &entries)
                || !workdir.is_dir()
            {
                continue;
            }
            known.insert(binding.session_id.clone());
            found.push((
                binding.session_id.clone(),
                workdir,
                binding.worktree_path.is_some(),
                None,
            ));
        }

        for (session_id, folder, is_worktree, folder_name) in found {
            let binding = recovery_bindings.get(&session_id);
            let hint = binding
                .and_then(|binding| hint_from_binding(locale, binding, codex_history, claude_index))
                .or_else(|| {
                    // Nothing recorded: the newest conversation of its own worktree.
                    // An attached worktree may hold conversations of the user's own.
                    let is_own = binding
                        .is_none_or(|binding| binding.isolation.owns_worktree != Some(false));
                    (is_worktree && is_own)
                        .then(|| claude_index.latest_hint(locale, &session_id, &folder))
                        .flatten()
                });
            let Some(hint) = hint else {
                known.remove(&session_id);
                continue;
            };

            let recorded_name = binding.and_then(|binding| binding.name.clone());
            let name_is_custom = match &recorded_name {
                Some(_) => binding.is_some_and(|binding| binding.name_is_custom),
                None => folder_name.is_some(),
            };
            let workdir = folder.to_string_lossy().to_string();
            recovered.push(RecoveredSession {
                // 自定义目录名就是用户起的名字，优先于用任务摘要当标题
                name: recorded_name
                    .or(folder_name)
                    .unwrap_or_else(|| normalize_task_title(locale, &hint.current_task, &session_id)),
                name_is_custom,
                workspace_id: workspace.workspace_id.clone(),
                status: "idle".to_string(),
                current_task: hint.current_task,
                created_at: modified_millis(&folder),
                diff_files: vec![],
                output: vec![],
                runner: RecoveredRunnerConfig {
                    r#type: hint.runner_type,
                    cli_path: String::new(),
                    cli_args: String::new(),
                    api_base_url: String::new(),
                    api_key_override: String::new(),
                },
                branch_name: is_worktree.then(|| current_branch(&folder)).flatten(),
                base_branch: is_worktree
                    .then(|| {
                        binding
                            .and_then(|binding| binding.base_branch.clone())
                            .or_else(|| fallback_base.clone())
                    })
                    .flatten(),
                worktree_path: is_worktree.then(|| workdir.clone()),
                workdir,
                provider_session_id: Some(hint.provider_session_id),
                // Deletion later runs git in this repository. A recorded one that is no longer
                // part of the project still counts while it exists.
                repo_path: binding
                    .and_then(|binding| binding.repo_path.clone())
                    .filter(|repo| {
                        let key = normalize_expanded_path(repo);
                        entries.iter().all(|entry| entry.key != key) && Path::new(repo).is_dir()
                    })
                    .or_else(|| Some(workspace.path.clone())),
                isolation: binding
                    .map(|binding| binding.isolation.clone())
                    .unwrap_or_default(),
                id: session_id,
            });
        }
    }

    recovered.sort_by_key(|session| session.id.parse::<u64>().unwrap_or(u64::MAX));
    recovered
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(session_id: &str, worktree_path: &str) -> RecoveryBinding {
        RecoveryBinding {
            session_id: session_id.to_string(),
            runner_type: "claude-code".to_string(),
            provider_session_id: "provider-1".to_string(),
            worktree_path: Some(worktree_path.to_string()),
            ..RecoveryBinding::default()
        }
    }

    fn owner_index(bindings: Vec<RecoveryBinding>) -> HashMap<String, String> {
        let by_session = bindings
            .into_iter()
            .map(|entry| (entry.session_id.clone(), entry))
            .collect::<HashMap<_, _>>();
        worktree_owner_index(&by_session)
    }

    fn key(path: &str) -> String {
        normalize_expanded_path(path)
    }

    #[test]
    fn legacy_numeric_dir_recovers_without_binding() {
        let owner = owner_index(vec![]);
        assert_eq!(
            resolve_worktree_session("session-7", &key("/repo/.worktrees/session-7"), &owner),
            Some(("7".to_string(), false))
        );
    }

    #[test]
    fn slug_dir_recovers_via_binding_and_keeps_custom_name() {
        let owner = owner_index(vec![binding("12", "/repo/.worktrees/login-fix")]);
        assert_eq!(
            resolve_worktree_session("login-fix", &key("/repo/.worktrees/login-fix"), &owner),
            Some(("12".to_string(), true))
        );
    }

    #[test]
    fn binding_outranks_numeric_dir_name() {
        // 用户把 session 命名为 “session 123”，slug 与旧式编号目录同形
        let owner = owner_index(vec![binding("9", "/repo/.worktrees/session-123")]);
        assert_eq!(
            resolve_worktree_session("session-123", &key("/repo/.worktrees/session-123"), &owner),
            Some(("9".to_string(), true))
        );
    }

    #[test]
    fn legacy_dir_matching_its_own_binding_is_not_custom() {
        let owner = owner_index(vec![binding("123", "/repo/.worktrees/session-123")]);
        assert_eq!(
            resolve_worktree_session("session-123", &key("/repo/.worktrees/session-123"), &owner),
            Some(("123".to_string(), false))
        );
    }

    #[test]
    fn slug_dir_without_binding_is_skipped() {
        let owner = owner_index(vec![]);
        assert_eq!(
            resolve_worktree_session("login-fix", &key("/repo/.worktrees/login-fix"), &owner),
            None
        );
    }

    #[test]
    fn partial_update_keeps_what_the_stored_binding_knows() {
        let mut bindings = Vec::new();
        merge_binding(
            &mut bindings,
            RecoveryBinding {
                session_id: "3".into(),
                runner_type: "claude-code".into(),
                workspace_id: Some("ws".into()),
                workdir: Some("/repo".into()),
                name: Some("Login".into()),
                name_is_custom: true,
                isolation: IsolationRecord {
                    isolation: Some("shared".into()),
                    owns_worktree: Some(false),
                    owns_branch: Some(false),
                },
                ..RecoveryBinding::default()
            },
        );
        // What the conversation event writes: no workspace, folder or name.
        merge_binding(
            &mut bindings,
            RecoveryBinding {
                session_id: "3".into(),
                runner_type: "claude-code".into(),
                provider_session_id: "conversation".into(),
                ..RecoveryBinding::default()
            },
        );

        assert_eq!(bindings.len(), 1);
        let stored = &bindings[0];
        assert_eq!(stored.provider_session_id, "conversation");
        assert_eq!(stored.workdir.as_deref(), Some("/repo"));
        assert!(stored.name_is_custom);
        assert_eq!(stored.isolation.isolation.as_deref(), Some("shared"));

        // Another runner must not inherit the conversation.
        merge_binding(
            &mut bindings,
            RecoveryBinding {
                session_id: "3".into(),
                runner_type: "codex".into(),
                ..RecoveryBinding::default()
            },
        );
        assert_eq!(bindings[0].provider_session_id, "");
    }

    #[test]
    fn bindings_written_by_older_versions_still_load() {
        let old = r#"[{"sessionId":"5","runnerType":"codex","providerSessionId":"p","worktreePath":"/w/session-5","updatedAtMs":9}]"#;
        let bindings = normalize_bindings(serde_json::from_str(old).expect("old format"));
        assert_eq!(bindings[0].provider_session_id, "p");
        assert_eq!(bindings[0].isolation, IsolationRecord::default());
    }

    #[test]
    fn shared_folder_never_guesses_a_conversation() {
        let codex_history = HashMap::from([(
            key("/repo"),
            RecoveryHint {
                runner_type: "codex".into(),
                provider_session_id: "somebody-else".into(),
                current_task: "task".into(),
                modified_at_ms: 1,
            },
        )]);
        let index = ClaudeHistoryIndex { project_dirs: vec![] };
        let locale = crate::i18n::AppLocale::EnUs;
        let mut session = RecoveryBinding {
            session_id: "3".into(),
            runner_type: "codex".into(),
            workdir: Some("/repo".into()),
            ..RecoveryBinding::default()
        };
        assert!(hint_for_backfill(locale, &session, None, &codex_history, &index).is_none());

        // The recorded conversation is used even when its history file is gone.
        let stored = RecoveryBinding {
            provider_session_id: "mine".into(),
            ..session.clone()
        };
        let hint = hint_for_backfill(locale, &session, Some(&stored), &codex_history, &index);
        assert_eq!(hint.expect("binding").provider_session_id, "mine");

        // Its own worktree may be searched.
        session.worktree_path = Some("/repo".into());
        session.isolation.owns_worktree = Some(true);
        let hint = hint_for_backfill(locale, &session, None, &codex_history, &index);
        assert_eq!(hint.expect("folder").provider_session_id, "somebody-else");
    }

    #[test]
    fn recorded_session_finds_its_workspace_by_id_or_folder() {
        let binding = RecoveryBinding {
            workspace_id: Some("old".into()),
            workdir: Some("/repo".into()),
            ..RecoveryBinding::default()
        };
        let owner = |entries: &[(&str, &str)]| {
            let entries: Vec<RepoEntry> = entries
                .iter()
                .map(|(id, path)| RepoEntry {
                    workspace_id: id.to_string(),
                    path: path.to_string(),
                    key: key(path),
                })
                .collect();
            entries.iter().position(|entry| binding_belongs_to_repo(&binding, entry, &entries))
        };
        assert_eq!(owner(&[("old", "/elsewhere")]), Some(0));
        assert_eq!(owner(&[("new", "/other"), ("new", "/repo")]), Some(1));
        assert_eq!(owner(&[("new", "/other")]), None);
        // Another project with the same folder does not take it over.
        assert_eq!(owner(&[("new", "/repo"), ("old", "/repo")]), Some(1));
    }

    /// Two repositories of one project, each with a worktree and branch of the same name.
    #[test]
    fn recovery_and_deletion_act_on_the_recorded_repository() {
        use crate::git::worktree::test_support::{remove_session_worktree, run_git};

        let root = std::env::temp_dir().join(format!("code-bar-two-repos-{}", std::process::id()));
        let location = root.join("worktrees");
        let mut inputs = Vec::new();
        let mut bindings = Vec::new();
        for (index, (parent, base)) in [("a", "main"), ("b", "master")].iter().enumerate() {
            let repo = root.join(parent).join("app");
            fs::create_dir_all(&repo).expect("repo");
            run_git(&repo, &["init", "-q", "-b", base]);
            run_git(&repo, &["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "commit", "-q", "--allow-empty", "-m", "first"]);
            let folder = known_worktree_dirs(&repo, location.to_str())[0].join("login-fix");
            run_git(&repo, &["worktree", "add", "-q", "-b", "ci/login-fix", &folder.to_string_lossy()]);
            let path = repo.to_string_lossy().to_string();
            inputs.push(RecoverWorkspaceInput {
                workspace_id: "p".into(),
                workspace_path: path.clone(),
            });
            bindings.push(RecoveryBinding {
                workspace_id: Some("p".into()),
                repo_path: Some(path),
                workdir: Some(folder.to_string_lossy().to_string()),
                isolation: IsolationRecord {
                    isolation: Some("worktree".into()),
                    owns_worktree: Some(true),
                    owns_branch: Some(true),
                },
                ..binding(&(index + 1).to_string(), &folder.to_string_lossy())
            });
        }
        // The second session also runs a shared one, which only its record can place.
        bindings.push(RecoveryBinding {
            worktree_path: None,
            workdir: bindings[1].repo_path.clone(),
            session_id: "3".into(),
            ..bindings[1].clone()
        });

        let recovered = recover_from(
            crate::i18n::AppLocale::EnUs,
            &DeletedUiState::default(),
            normalize_bindings(bindings.clone()),
            inputs.clone(),
            vec![],
            location.to_str(),
            &HashMap::new(),
            &ClaudeHistoryIndex { project_dirs: vec![] },
        );
        let found: Vec<_> = recovered
            .iter()
            .map(|session| (session.id.as_str(), session.repo_path.clone()))
            .collect();
        let repo = |index: usize| Some(inputs[index].workspace_path.clone());
        assert_eq!(found, [("1", repo(0)), ("2", repo(1)), ("3", repo(1))]);
        assert_eq!(recovered[0].base_branch.as_deref(), Some("main"));
        assert_eq!(recovered[1].base_branch.as_deref(), Some("master"));

        let second = &recovered[1];
        let (repo_a, repo_b) = (Path::new(&inputs[0].workspace_path), Path::new(&inputs[1].workspace_path));
        let worktree = second.worktree_path.clone().expect("worktree");
        // Against the wrong repository the removal is refused and changes nothing.
        assert!(remove_session_worktree(repo_a, &worktree, "ci/login-fix").is_err());
        assert!(Path::new(&worktree).is_dir());

        remove_session_worktree(repo_b, &worktree, "ci/login-fix").expect("remove");
        assert!(!Path::new(&worktree).exists());
        assert_eq!(run_git(repo_b, &["branch", "--list", "ci/login-fix"]), "");
        assert!(run_git(repo_a, &["branch", "--list", "ci/login-fix"]).contains("ci/login-fix"));
        assert!(Path::new(recovered[0].worktree_path.as_deref().expect("worktree")).is_dir());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn lost_state_leaves_a_gap_in_session_ids() {
        assert_eq!(next_session_id(12, 5, false), 12);
        assert_eq!(next_session_id(1, 20, false), 21);
        assert_eq!(next_session_id(1, 20, true), 20 + LOST_STATE_ID_MARGIN);
    }

    #[test]
    fn damaged_file_is_kept_and_writes_leave_no_temp_files() {
        let dir = std::env::temp_dir().join(format!("code-bar-state-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("code-bar-sessions.json");
        write_atomically(&path, "{broken").expect("write");
        let kept = quarantine_file(&path).expect("quarantine");
        assert!(!path.exists());
        assert_eq!(fs::read_to_string(&kept).expect("kept"), "{broken");

        std::thread::scope(|scope| {
            for value in 0..8 {
                let path = &path;
                scope.spawn(move || write_atomically(path, &value.to_string()));
            }
        });
        assert_eq!(fs::read_dir(&dir).expect("list").count(), 2);
        let _ = fs::remove_dir_all(&dir);
    }
}
