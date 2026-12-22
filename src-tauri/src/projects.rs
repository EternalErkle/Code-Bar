//! Shared context of a project: the files its sessions read, and how they reach the CLI.
//!
//! `<app data>/projects/<project id>/`
//! - `context/` is what agents may read and write: `instructions.md`, `knowledge/`, `memory/`,
//!   and the generated `CLAUDE.md` and `SESSIONS.md`.
//! - Everything beside it (history, generated settings) stays out of the agents' reach.

use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use serde::{Deserialize, Serialize};
use tauri::Manager;

use crate::ui_state::{quarantine_file, write_atomically};

const PROJECTS_DIR: &str = "projects";
const CONTEXT_DIR: &str = "context";
const KNOWLEDGE_DIR: &str = "knowledge";
const MEMORY_DIR: &str = "memory";
const INSTRUCTIONS_FILE: &str = "instructions.md";
const HISTORY_FILE: &str = "history.json";

const MAX_TEXT_BYTES: u64 = 64 * 1024;
const MAX_KNOWLEDGE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_KNOWLEDGE_FILES: usize = 100;
const MAX_HISTORY_ENTRIES: usize = 500;

/// Held while files of a project are read and written back.
static PROJECT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn lock_projects() -> std::sync::MutexGuard<'static, ()> {
    PROJECT_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The UI translates `code` under `projects.errors`; `detail` names the file or the OS error.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectError {
    code: &'static str,
    detail: String,
}

type Result<T> = std::result::Result<T, ProjectError>;

fn error(code: &'static str, detail: impl Into<String>) -> ProjectError {
    ProjectError {
        code,
        detail: detail.into(),
    }
}

fn io_error(path: &Path, cause: std::io::Error) -> ProjectError {
    let code = if cause.kind() == ErrorKind::NotFound { "notFound" } else { "io" };
    error(code, format!("{}: {cause}", path.display()))
}

// ── Paths ─────────────────────────────────────────────────────────

/// Folder of one project. The id comes from the webview, so anything that is not a plain
/// identifier is refused.
fn project_root(app: &tauri::AppHandle, project_id: &str) -> Result<PathBuf> {
    let valid = !project_id.is_empty()
        && project_id.len() <= 64
        && project_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_');
    if !valid {
        return Err(error("invalidName", project_id));
    }
    let mut dir = app
        .path()
        .app_data_dir()
        .map_err(|e| error("io", format!("app data folder: {e}")))?
        .join(PROJECTS_DIR);
    if let Some(namespace) = crate::runtime_scope::ui_state_namespace_dir() {
        dir = dir.join(namespace);
    }
    Ok(dir.join(project_id))
}

/// `context/` or one of its folders, created when missing. Agents can write in here, so a
/// folder they replaced with a link to somewhere else is refused.
fn context_dir(root: &Path, sub: Option<&str>) -> Result<PathBuf> {
    let mut relative = PathBuf::from(CONTEXT_DIR);
    if let Some(sub) = sub {
        relative.push(sub);
    }
    let dir = root.join(&relative);
    fs::create_dir_all(&dir).map_err(|e| io_error(&dir, e))?;
    let real = |path: &Path| fs::canonicalize(path).map_err(|e| io_error(path, e));
    if real(&dir)? != real(root)?.join(&relative) {
        return Err(error("outside", dir.to_string_lossy()));
    }
    Ok(dir)
}

fn is_plain_file_name(name: &str) -> bool {
    const RESERVED: [&str; 4] = ["con", "prn", "aux", "nul"];
    let stem = name.split('.').next().unwrap_or_default().to_ascii_lowercase();
    let is_numbered_device = stem.len() == 4
        && (stem.starts_with("com") || stem.starts_with("lpt"))
        && stem.ends_with(|ch: char| ch.is_ascii_digit());
    !name.is_empty()
        && name.chars().count() <= 180
        && !name.starts_with('.')
        && !name.ends_with(['.', ' '])
        && !name
            .chars()
            .any(|ch| ch.is_control() || "/\\:*?\"<>|".contains(ch))
        && !RESERVED.contains(&stem.as_str())
        && !is_numbered_device
}

fn file_in(dir: &Path, name: &str) -> Result<PathBuf> {
    if !is_plain_file_name(name) {
        return Err(error("invalidName", name));
    }
    Ok(dir.join(name))
}

/// Metadata of a regular file. Links count as missing: following one would leave the folder.
fn regular_file(path: &Path) -> Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(Some(meta)),
        Ok(_) => Err(error("notAFile", path.to_string_lossy())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_error(path, e)),
    }
}

// ── Files ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextFile {
    name: String,
    size: u64,
    modified_ms: u64,
}

fn list_files(dir: &Path) -> Result<Vec<ContextFile>> {
    let mut files: Vec<ContextFile> = fs::read_dir(dir)
        .map_err(|e| io_error(dir, e))?
        .flatten()
        .filter_map(|entry| {
            let meta = entry.metadata().ok().filter(|meta| meta.is_file())?;
            let name = entry.file_name().into_string().ok()?;
            is_plain_file_name(&name).then(|| ContextFile {
                name,
                size: meta.len(),
                modified_ms: meta
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |elapsed| elapsed.as_millis() as u64),
            })
        })
        .collect();
    files.sort_by_key(|file| file.name.to_lowercase());
    Ok(files)
}

/// Text of a file, empty when it does not exist.
fn read_text(path: &Path) -> Result<String> {
    let Some(meta) = regular_file(path)? else {
        return Ok(String::new());
    };
    if meta.len() > MAX_TEXT_BYTES {
        return Err(error("tooLarge", path.to_string_lossy()));
    }
    let bytes = fs::read(path).map_err(|e| io_error(path, e))?;
    String::from_utf8(bytes).map_err(|_| error("notText", path.to_string_lossy()))
}

/// Replace a text file. `base` is the text the edit started from: agents write to the same
/// files, and their changes must not disappear under an older copy.
fn save_text(path: &Path, text: &str, base: &str) -> Result<()> {
    if text.len() as u64 > MAX_TEXT_BYTES {
        return Err(error("tooLarge", path.to_string_lossy()));
    }
    if read_text(path)? != base {
        return Err(error("changed", path.to_string_lossy()));
    }
    write_atomically(path, text).map_err(|e| error("io", e))
}

fn remove_file(path: &Path) -> Result<()> {
    if regular_file(path)?.is_some() {
        fs::remove_file(path).map_err(|e| io_error(path, e))?;
    }
    Ok(())
}

// ── Knowledge ─────────────────────────────────────────────────────

fn check_knowledge_source(source: &Path) -> Result<String> {
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_string();
    if !is_plain_file_name(&name) {
        return Err(error("invalidName", source.to_string_lossy()));
    }
    let meta = fs::metadata(source).map_err(|e| io_error(source, e))?;
    if !meta.is_file() {
        return Err(error("notAFile", name));
    }
    if meta.len() > MAX_KNOWLEDGE_BYTES {
        return Err(error("tooLarge", name));
    }
    Ok(name)
}

/// Copy through a temporary name, so a failed copy never leaves half a file.
fn copy_into(source: &Path, target: &Path) -> Result<()> {
    let partial = target.with_file_name(format!(".copy-{}.tmp", std::process::id()));
    let copied = fs::copy(source, &partial).and_then(|_| fs::rename(&partial, target));
    if copied.is_err() {
        let _ = fs::remove_file(&partial);
    }
    copied.map_err(|e| io_error(target, e))
}

fn add_knowledge(root: &Path, source: &Path) -> Result<()> {
    let dir = context_dir(root, Some(KNOWLEDGE_DIR))?;
    let name = check_knowledge_source(source)?;
    let target = dir.join(&name);
    if fs::symlink_metadata(&target).is_ok() {
        return Err(error("exists", name));
    }
    if list_files(&dir)?.len() >= MAX_KNOWLEDGE_FILES {
        return Err(error("tooMany", MAX_KNOWLEDGE_FILES.to_string()));
    }
    copy_into(source, &target)
}

/// Put `source` in the place of `name`. The new file keeps its own name.
fn replace_knowledge(root: &Path, name: &str, source: &Path) -> Result<()> {
    let dir = context_dir(root, Some(KNOWLEDGE_DIR))?;
    let old = file_in(&dir, name)?;
    let new_name = check_knowledge_source(source)?;
    let target = dir.join(&new_name);
    let same_file = new_name.eq_ignore_ascii_case(name);
    if !same_file && fs::symlink_metadata(&target).is_ok() {
        return Err(error("exists", new_name));
    }
    copy_into(source, &target)?;
    if !same_file {
        remove_file(&old)?;
    }
    Ok(())
}

// ── History ───────────────────────────────────────────────────────

/// What is remembered about a session after it was removed from the list.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ClosedSession {
    session_id: String,
    name: String,
    runner_type: String,
    repo_path: String,
    branch: Option<String>,
    first_task: String,
    last_task: String,
    created_at: u64,
    closed_at: u64,
}

fn read_history(root: &Path) -> Result<Vec<ClosedSession>> {
    let path = root.join(HISTORY_FILE);
    let content = match fs::read_to_string(&path) {
        Ok(content) => content,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(io_error(&path, e)),
    };
    serde_json::from_str(&content).or_else(|cause| {
        let kept = quarantine_file(&path).map_err(|e| io_error(&path, e))?;
        eprintln!("[projects] history is damaged ({cause}), kept as {}", kept.display());
        Ok(vec![])
    })
}

fn record_closed(root: &Path, entry: ClosedSession) -> Result<()> {
    let mut history = read_history(root)?;
    history.retain(|known| known.session_id != entry.session_id);
    history.push(entry);
    let excess = history.len().saturating_sub(MAX_HISTORY_ENTRIES);
    history.drain(..excess);
    fs::create_dir_all(root).map_err(|e| io_error(root, e))?;
    let json = serde_json::to_string(&history).map_err(|e| error("io", e.to_string()))?;
    write_atomically(&root.join(HISTORY_FILE), &json).map_err(|e| error("io", e))
}

// ── Commands ──────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectContext {
    folder: String,
    instructions: String,
    knowledge: Vec<ContextFile>,
    memory: Vec<ContextFile>,
    history: Vec<ClosedSession>,
}

fn load_context(root: &Path) -> Result<ProjectContext> {
    let context = context_dir(root, None)?;
    Ok(ProjectContext {
        instructions: read_text(&context.join(INSTRUCTIONS_FILE))?,
        knowledge: list_files(&context_dir(root, Some(KNOWLEDGE_DIR))?)?,
        memory: list_files(&context_dir(root, Some(MEMORY_DIR))?)?,
        history: read_history(root)?,
        folder: context.to_string_lossy().to_string(),
    })
}

#[tauri::command]
pub async fn load_project_context(app: tauri::AppHandle, project_id: String) -> Result<ProjectContext> {
    let root = project_root(&app, &project_id)?;
    let _guard = lock_projects();
    load_context(&root)
}

#[tauri::command]
pub async fn save_project_instructions(
    app: tauri::AppHandle,
    project_id: String,
    text: String,
    base: String,
) -> Result<()> {
    let root = project_root(&app, &project_id)?;
    let _guard = lock_projects();
    save_text(&context_dir(&root, None)?.join(INSTRUCTIONS_FILE), &text, &base)
}

fn memory_file(root: &Path, name: &str) -> Result<PathBuf> {
    file_in(&context_dir(root, Some(MEMORY_DIR))?, name)
}

#[tauri::command]
pub async fn read_project_memory(app: tauri::AppHandle, project_id: String, name: String) -> Result<String> {
    let root = project_root(&app, &project_id)?;
    let _guard = lock_projects();
    read_text(&memory_file(&root, &name)?)
}

#[tauri::command]
pub async fn save_project_memory(
    app: tauri::AppHandle,
    project_id: String,
    name: String,
    text: String,
    base: String,
) -> Result<()> {
    let root = project_root(&app, &project_id)?;
    let _guard = lock_projects();
    save_text(&memory_file(&root, &name)?, &text, &base)
}

#[tauri::command]
pub async fn remove_project_memory(app: tauri::AppHandle, project_id: String, name: String) -> Result<()> {
    let root = project_root(&app, &project_id)?;
    let _guard = lock_projects();
    remove_file(&memory_file(&root, &name)?)
}

/// Let the user pick files and copy them into the project. With `replace`, one file takes the
/// place of that entry. Returns the files that were not copied.
#[tauri::command]
pub async fn pick_project_knowledge(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    project_id: String,
    replace: Option<String>,
) -> Result<Vec<ProjectError>> {
    use tauri_plugin_dialog::DialogExt;

    let root = project_root(&app, &project_id)?;
    let title = crate::i18n::translate(
        crate::i18n::current_locale(&app.state::<crate::i18n::LocaleState>()),
        "dialog.pick_knowledge",
        &[],
    );
    let dialog = app.dialog().file().set_parent(&window).set_title(title);
    tauri::async_runtime::spawn_blocking(move || {
        let picked = if replace.is_some() {
            dialog.blocking_pick_file().map(|file| vec![file])
        } else {
            dialog.blocking_pick_files()
        };
        let sources = picked
            .unwrap_or_default()
            .into_iter()
            .filter_map(|file| file.into_path().ok());
        let _guard = lock_projects();
        sources
            .filter_map(|source| {
                match &replace {
                    Some(name) => replace_knowledge(&root, name, &source),
                    None => add_knowledge(&root, &source),
                }
                .err()
            })
            .collect()
    })
    .await
    .map_err(|e| error("io", e.to_string()))
}

#[tauri::command]
pub async fn remove_project_knowledge(app: tauri::AppHandle, project_id: String, name: String) -> Result<()> {
    let root = project_root(&app, &project_id)?;
    let _guard = lock_projects();
    remove_file(&file_in(&context_dir(&root, Some(KNOWLEDGE_DIR))?, &name)?)
}

/// Delete everything stored for a project. Repositories and worktrees are not touched.
#[tauri::command]
pub async fn delete_project_context(app: tauri::AppHandle, project_id: String) -> Result<()> {
    let root = project_root(&app, &project_id)?;
    let _guard = lock_projects();
    match fs::remove_dir_all(&root) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(io_error(&root, e)),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "code-bar-project-{label}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).expect("temp dir");
            Self(dir)
        }

        fn root(&self) -> PathBuf {
            self.0.join("project")
        }

        fn file(&self, name: &str, content: &str) -> PathBuf {
            let path = self.0.join(name);
            fs::create_dir_all(path.parent().expect("parent")).expect("dir");
            fs::write(&path, content).expect("file");
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn code<T: std::fmt::Debug>(result: Result<T>) -> &'static str {
        result.expect_err("should fail").code
    }

    #[test]
    fn names_cannot_leave_the_folder() {
        for name in ["", ".", "..", "../a", "a/b", "a\\b", "C:x", "a.", "nul.txt", "com1", ".hidden", "a\nb"] {
            assert!(!is_plain_file_name(name), "{name:?}");
        }
        for name in ["MEMORY.md", "design notes.pdf", "nulls.txt", "说明.md"] {
            assert!(is_plain_file_name(name), "{name:?}");
        }
        let temp = TempDir::new("names");
        assert_eq!(code(memory_file(&temp.root(), "../instructions.md")), "invalidName");
    }

    #[test]
    fn knowledge_is_copied_replaced_and_limited() {
        let temp = TempDir::new("knowledge");
        let root = temp.root();
        let source = temp.file("spec.md", "v1");
        add_knowledge(&root, &source).expect("add");
        assert_eq!(code(add_knowledge(&root, &source)), "exists");
        assert_eq!(fs::read_to_string(&source).expect("original"), "v1");

        let newer = temp.file("newer/spec-2.md", "v2");
        replace_knowledge(&root, "spec.md", &newer).expect("replace");
        let names: Vec<String> = load_context(&root)
            .expect("load")
            .knowledge
            .into_iter()
            .map(|file| file.name)
            .collect();
        assert_eq!(names, ["spec-2.md"]);

        let big = temp.0.join("big.bin");
        fs::File::create(&big)
            .and_then(|file| file.set_len(MAX_KNOWLEDGE_BYTES + 1))
            .expect("big");
        assert_eq!(code(add_knowledge(&root, &big)), "tooLarge");
        assert_eq!(code(add_knowledge(&root, &temp.0)), "notAFile");
    }

    #[test]
    fn an_edit_never_overwrites_what_an_agent_wrote_meanwhile() {
        let temp = TempDir::new("edit");
        let path = memory_file(&temp.root(), "MEMORY.md").expect("path");
        save_text(&path, "mine", "").expect("first save");
        fs::write(&path, "agent").expect("agent write");
        assert_eq!(code(save_text(&path, "mine 2", "mine")), "changed");
        assert_eq!(read_text(&path).expect("read"), "agent");
        assert_eq!(code(save_text(&path, &"x".repeat(MAX_TEXT_BYTES as usize + 1), "agent")), "tooLarge");
    }

    #[test]
    fn history_replaces_repeats_and_survives_damage() {
        let temp = TempDir::new("history");
        let root = temp.root();
        let entry = |id: &str, task: &str| ClosedSession {
            session_id: id.into(),
            last_task: task.into(),
            ..ClosedSession::default()
        };
        record_closed(&root, entry("1", "a")).expect("record");
        record_closed(&root, entry("2", "b")).expect("record");
        record_closed(&root, entry("1", "c")).expect("record");
        let tasks: Vec<String> = read_history(&root)
            .expect("read")
            .into_iter()
            .map(|entry| entry.last_task)
            .collect();
        assert_eq!(tasks, ["b", "c"]);

        fs::write(root.join(HISTORY_FILE), "{broken").expect("damage");
        assert!(read_history(&root).expect("read").is_empty());
        record_closed(&root, entry("3", "d")).expect("record after damage");
        assert_eq!(read_history(&root).expect("read").len(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn a_context_folder_replaced_by_a_link_is_refused() {
        let temp = TempDir::new("link");
        let root = temp.root();
        context_dir(&root, None).expect("context");
        let outside = temp.0.join("outside");
        fs::create_dir_all(&outside).expect("outside");
        let link = root.join(CONTEXT_DIR).join(KNOWLEDGE_DIR);
        // A junction needs no administrator rights, unlike a symbolic link.
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .output()
            .expect("mklink");
        assert!(made.status.success());
        assert_eq!(code(context_dir(&root, Some(KNOWLEDGE_DIR))), "outside");
        let _ = fs::remove_dir(&link);
    }
}
