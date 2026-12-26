//! Shared context of a project: the files its sessions read, and how they reach the CLI.
//!
//! `<app data>/projects/<project id>/`
//! - `context/` is what agents may read and write: `instructions.md`, `knowledge/`, `memory/`,
//!   and the generated `CLAUDE.md`, `CODEX.md` and `SESSIONS.md`.
//! - Everything beside it (history, generated settings) stays out of the agents' reach.

use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager};

use crate::ui_state::{claude_project_dir_name, quarantine_file, write_atomically};
use crate::util::{expand_path, home_dir, normalize_expanded_path};

const PROJECTS_DIR: &str = "projects";
const CONTEXT_DIR: &str = "context";
const KNOWLEDGE_DIR: &str = "knowledge";
const MEMORY_DIR: &str = "memory";
const INSTRUCTIONS_FILE: &str = "instructions.md";
const CLAUDE_FILE: &str = "CLAUDE.md";
const CODEX_FILE: &str = "CODEX.md";
const SESSIONS_FILE: &str = "SESSIONS.md";
const MEMORY_INDEX: &str = "MEMORY.md";
const HISTORY_FILE: &str = "history.json";
/// Repositories whose Claude notes were already copied into the project.
const MEMORY_SOURCES_FILE: &str = "memory-sources.json";
/// Settings passed to Claude, one file per session.
const LAUNCH_DIR: &str = "launch";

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

fn is_identifier(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
}

/// Folder of one project. The id comes from the webview, so anything that is not a plain
/// identifier is refused.
fn project_root(app: &tauri::AppHandle, project_id: &str) -> Result<PathBuf> {
    if !is_identifier(project_id) {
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

#[derive(Debug, Clone, PartialEq, Hash, Serialize)]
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
    let copied = fs::read(source)
        // Written anew instead of copied, so a read-only source stays removable here.
        .and_then(|bytes| fs::write(&partial, bytes))
        .and_then(|_| fs::rename(&partial, target));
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

// ── Saved project settings ────────────────────────────────────────

/// The fields of a saved project that a launch depends on. The UI owns the format.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Project {
    id: String,
    path: String,
    extra_repos: Vec<String>,
    /// On unless the user turned it off. The UI leaves the field out until then.
    #[serde(default = "enabled")]
    project_memory: bool,
    /// Ids of the MCP servers to start, or `None` for all of them.
    mcp_servers: Option<Vec<String>>,
    #[serde(skip)]
    sessions: Vec<SavedSession>,
}

fn enabled() -> bool {
    true
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SavedSession {
    id: String,
    name: String,
    workspace_id: String,
    workdir: String,
    repo_path: Option<String>,
    branch_name: Option<String>,
    first_task: String,
    current_task: String,
    runner: SavedRunner,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct SavedRunner {
    r#type: String,
}

impl Project {
    fn from_saved(
        workspaces: &serde_json::Value,
        sessions: &serde_json::Value,
        project_id: &str,
    ) -> Result<Self> {
        let entries = |value: &serde_json::Value, list: &str| {
            value["state"][list].as_array().cloned().unwrap_or_default()
        };
        let saved = entries(workspaces, "workspaces")
            .into_iter()
            .find(|entry| entry["id"].as_str() == Some(project_id))
            .ok_or_else(|| error("unknownProject", project_id))?;
        let mut project: Project =
            serde_json::from_value(saved).map_err(|e| error("io", e.to_string()))?;
        project.sessions = entries(sessions, "sessions")
            .into_iter()
            .filter_map(|entry| serde_json::from_value::<SavedSession>(entry).ok())
            .filter(|session| session.workspace_id == project_id)
            .collect();
        Ok(project)
    }

    fn load(app: &tauri::AppHandle, project_id: &str) -> Result<Self> {
        let read = |key: &str| {
            crate::ui_state::read_saved_json(app, key)
                .map(Option::unwrap_or_default)
                .map_err(|e| error("io", e))
        };
        Self::from_saved(
            &read("code-bar-workspaces")?,
            &read("code-bar-sessions")?,
            project_id,
        )
    }

    fn repos(&self) -> impl Iterator<Item = &String> {
        std::iter::once(&self.path).chain(&self.extra_repos)
    }

    fn session(&self, session_id: &str) -> Option<&SavedSession> {
        self.sessions.iter().find(|session| session.id == session_id)
    }

    /// Repositories of the project apart from the one the session works in.
    fn other_repos(&self, session_id: &str) -> Vec<&String> {
        let own = self
            .session(session_id)
            .and_then(|session| session.repo_path.as_ref())
            .unwrap_or(&self.path);
        let own = normalize_expanded_path(own);
        self.repos()
            .filter(|repo| normalize_expanded_path(repo) != own)
            .collect()
    }
}

// ── Configuration of the CLIs ─────────────────────────────────────

/// Where the CLIs keep the user's own configuration. Only ever read.
struct CliConfig {
    claude_dir: PathBuf,
    claude_json: PathBuf,
    codex_dir: PathBuf,
}

impl CliConfig {
    fn from_env() -> Result<Self> {
        let home = home_dir().ok_or_else(|| error("io", "home folder"))?;
        let dir = |variable: &str, fallback: &str| {
            std::env::var(variable)
                .ok()
                .filter(|value| !value.trim().is_empty())
                .map_or_else(|| home.join(fallback), |value| PathBuf::from(expand_path(value.trim())))
        };
        let claude_dir = dir("CLAUDE_CONFIG_DIR", ".claude");
        let claude_json = if claude_dir == home.join(".claude") {
            home.join(".claude.json")
        } else {
            claude_dir.join(".claude.json")
        };
        Ok(Self {
            claude_dir,
            claude_json,
            codex_dir: dir("CODEX_HOME", ".codex"),
        })
    }

    /// `config.toml` of Codex, empty when there is none. The parser's message quotes the
    /// file, which may hold secrets, so it is not passed on.
    fn codex_config(&self) -> Result<toml_edit::DocumentMut> {
        let path = self.codex_dir.join("config.toml");
        match fs::read_to_string(&path) {
            Ok(text) => text
                .parse()
                .map_err(|_| error("damagedConfig", path.to_string_lossy())),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(toml_edit::DocumentMut::new()),
            Err(e) => Err(io_error(&path, e)),
        }
    }
}

// ── MCP servers ───────────────────────────────────────────────────

/// A configured MCP server. Only the name leaves the backend: commands, addresses, headers
/// and environment values can hold secrets.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServer {
    /// `<runner>:<name>`, stored in the project's selection.
    id: String,
    name: String,
    runner: &'static str,
    sources: Vec<&'static str>,
    controllable: bool,
}

/// Prefix of the names Claude gives to connectors of the user's claude.ai account.
const CONNECTOR_PREFIX: &str = "claude.ai ";

fn read_json(path: &Path) -> Result<Option<serde_json::Value>> {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|_| error("damagedConfig", path.to_string_lossy())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_error(path, e)),
    }
}

/// Names in `{ "mcpServers": { name: … } }`, or in the bare map plugins may use.
fn server_names(config: &serde_json::Value) -> Vec<String> {
    config
        .get("mcpServers")
        .unwrap_or(config)
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, server)| server.is_object())
        .map(|(name, _)| name.clone())
        .collect()
}

fn git_root(folder: &Path) -> &Path {
    folder
        .ancestors()
        .find(|dir| dir.join(".git").exists())
        .unwrap_or(folder)
}

/// A plugin declares servers in `.mcp.json` and in its manifest: inline, as a path, or as a
/// list of either.
fn plugin_servers(key: &str, install_dir: &Path) -> Vec<String> {
    let read = |path: PathBuf| read_json(&path).ok().flatten();
    let manifest = read(install_dir.join(".claude-plugin").join("plugin.json")).unwrap_or_default();
    let plugin = manifest["name"]
        .as_str()
        .unwrap_or_else(|| key.split('@').next().unwrap_or(key));
    let declared = match &manifest["mcpServers"] {
        serde_json::Value::Array(entries) => entries.clone(),
        serde_json::Value::Null => vec![],
        entry => vec![entry.clone()],
    };
    declared
        .into_iter()
        .filter_map(|entry| match entry.as_str() {
            Some(path) => read(install_dir.join(path)),
            None => Some(entry),
        })
        .chain(read(install_dir.join(".mcp.json")))
        .flat_map(|config| server_names(&config))
        .map(|server| format!("plugin:{plugin}:{server}"))
        .collect()
}

fn add_server(servers: &mut Vec<McpServer>, runner: &'static str, name: String, source: &'static str, controllable: bool) {
    let id = format!("{runner}:{name}");
    match servers.iter_mut().find(|server| server.id == id) {
        Some(server) => {
            server.controllable |= controllable;
            if !server.sources.contains(&source) {
                server.sources.push(source);
            }
        }
        None => servers.push(McpServer {
            id,
            name,
            runner,
            sources: vec![source],
            controllable,
        }),
    }
}

/// Every server the CLIs are known to start for the project. A broken file in a repository or
/// plugin declares nothing, which is also how the CLI treats it.
fn known_servers(config: &CliConfig, project: &Project, session_id: Option<&str>) -> Result<Vec<McpServer>> {
    let session_folder = session_id
        .and_then(|id| project.session(id))
        .map(|session| &session.workdir)
        .filter(|workdir| !workdir.is_empty());
    let mut folders = Vec::new();
    for folder in project.repos().chain(session_folder) {
        let folder = PathBuf::from(expand_path(folder));
        for dir in [git_root(&folder).to_path_buf(), folder] {
            if !folders.contains(&dir) {
                folders.push(dir);
            }
        }
    }

    let mut servers = Vec::new();
    let claude = read_json(&config.claude_json)?.unwrap_or_default();
    let mut add = |name: String, source| add_server(&mut servers, "claude-code", name, source, true);
    for name in server_names(&serde_json::json!({ "mcpServers": claude["mcpServers"] })) {
        add(name, "user");
    }
    let keys: Vec<String> = folders
        .iter()
        .map(|dir| normalize_expanded_path(&dir.to_string_lossy()))
        .collect();
    for (folder, settings) in claude["projects"].as_object().into_iter().flatten() {
        if keys.contains(&normalize_expanded_path(folder)) {
            for name in server_names(&serde_json::json!({ "mcpServers": settings["mcpServers"] })) {
                add(name, "local");
            }
        }
    }
    for dir in &folders {
        for name in read_json(&dir.join(".mcp.json")).ok().flatten().iter().flat_map(server_names) {
            add(name, "repo");
        }
    }
    let plugins = read_json(&config.claude_dir.join("plugins").join("installed_plugins.json"))
        .ok()
        .flatten()
        .unwrap_or_default();
    for (key, installs) in plugins["plugins"].as_object().into_iter().flatten() {
        for install in installs.as_array().into_iter().flatten() {
            if let Some(dir) = install["installPath"].as_str() {
                for name in plugin_servers(key, Path::new(dir)) {
                    add(name, "plugin");
                }
            }
        }
    }
    // Connectors come from the account. This list only holds those used on this computer.
    for name in claude["claudeAiMcpEverConnected"].as_array().into_iter().flatten() {
        if let Some(name) = name.as_str() {
            add(name.to_string(), "connector");
        }
    }

    let codex_names = |config: &toml_edit::DocumentMut| -> Vec<String> {
        config
            .get("mcp_servers")
            .and_then(|servers| servers.as_table_like())
            .into_iter()
            .flat_map(|servers| servers.iter().map(|(name, _)| name.to_string()))
            .collect()
    };
    for name in codex_names(&config.codex_config()?) {
        // The name becomes part of a dotted path on the command line.
        let controllable = is_identifier(&name);
        add_server(&mut servers, "codex", name, "user", controllable);
    }
    // Codex reads these only in trusted repositories. Overriding a server it did not load
    // would leave an incomplete entry and keep Codex from starting.
    for dir in &folders {
        let repo = fs::read_to_string(dir.join(".codex").join("config.toml"))
            .ok()
            .and_then(|text| text.parse::<toml_edit::DocumentMut>().ok());
        for name in repo.iter().flat_map(codex_names) {
            add_server(&mut servers, "codex", name, "repo", false);
        }
    }
    Ok(servers)
}

/// Servers of `runner` the project's selection turns off. Empty while all are allowed.
fn denied_servers(config: &CliConfig, project: &Project, session_id: &str, runner: &str) -> Result<Vec<String>> {
    let Some(selected) = &project.mcp_servers else {
        return Ok(vec![]);
    };
    Ok(known_servers(config, project, Some(session_id))?
        .into_iter()
        .filter(|server| server.runner == runner && server.controllable && !selected.contains(&server.id))
        .map(|server| server.name)
        .collect())
}

/// Entries of the user's own configuration that the session would start. A name that another
/// source declares too is left out, because Claude may be meant to use that one.
fn user_servers(
    config: &CliConfig,
    project: &Project,
    session_id: &str,
) -> Result<serde_json::Map<String, serde_json::Value>> {
    let denied = denied_servers(config, project, session_id, "claude-code")?;
    let known = known_servers(config, project, Some(session_id))?;
    let mut claude = read_json(&config.claude_json)?.unwrap_or_default();
    let mut servers = match claude["mcpServers"].take() {
        serde_json::Value::Object(servers) => servers,
        _ => return Ok(Default::default()),
    };
    servers.retain(|name, _| {
        !denied.contains(name)
            && known
                .iter()
                .any(|server| server.runner == "claude-code" && server.name == *name && server.sources == ["user"])
    });
    Ok(servers)
}

#[tauri::command]
pub async fn list_mcp_servers(app: tauri::AppHandle, project_id: String) -> Result<Vec<McpServer>> {
    known_servers(&CliConfig::from_env()?, &Project::load(&app, &project_id)?, None)
}

// ── Generated files ───────────────────────────────────────────────

fn one_line(text: &str, max_chars: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= max_chars {
        return line;
    }
    line.chars().take(max_chars).chain("...".chars()).collect()
}

fn session_entry(name: &str, details: &[&str], first_task: &str, last_task: &str) -> String {
    let details: Vec<&str> = details.iter().copied().filter(|detail| !detail.is_empty()).collect();
    let mut entry = format!("- {} ({})\n", one_line(name, 80), details.join(", "));
    for (label, task) in [("First task", first_task), ("Latest task", last_task)] {
        if !task.is_empty() && (label == "First task" || task != first_task) {
            entry.push_str(&format!("  - {label}: {}\n", one_line(task, 300)));
        }
    }
    entry
}

/// Overview of the project's other sessions, or `None` when there are none.
fn sessions_overview(project: &Project, history: &[ClosedSession], session_id: &str) -> Option<String> {
    let open: String = project
        .sessions
        .iter()
        .filter(|session| session.id != session_id)
        .map(|session| {
            session_entry(
                &session.name,
                &[&session.runner.r#type, session.branch_name.as_deref().unwrap_or_default()],
                if session.first_task.is_empty() { &session.current_task } else { &session.first_task },
                &session.current_task,
            )
        })
        .collect();
    let closed: String = history
        .iter()
        .rev()
        .take(50)
        .map(|entry| {
            session_entry(
                &entry.name,
                &[&entry.runner_type, entry.branch.as_deref().unwrap_or_default()],
                &entry.first_task,
                &entry.last_task,
            )
        })
        .collect();
    if open.is_empty() && closed.is_empty() {
        return None;
    }
    let mut text = "# Sessions of this project\n\nWritten by Code Bar whenever a session starts.\n".to_string();
    for (title, list) in [("Open", open), ("Closed", closed)] {
        if !list.is_empty() {
            text.push_str(&format!("\n## {title}\n\n{list}"));
        }
    }
    Some(text)
}

/// The text every session gets: the instructions in full, everything else as an index.
fn context_document(
    context: &Path,
    instructions: &str,
    knowledge: &[ContextFile],
    project: &Project,
    has_sessions: bool,
) -> String {
    let mut text = "# Project context\n\nShared by all sessions of this project. \
        Written by Code Bar; changes to this file are lost.\n"
        .to_string();
    let mut section = |title: &str, body: String| {
        text.push_str(&format!("\n## {title}\n\n{}\n", body.trim_end()));
    };
    if !instructions.trim().is_empty() {
        section("Instructions", instructions.to_string());
    }
    if !knowledge.is_empty() {
        let dir = context.join(KNOWLEDGE_DIR);
        let files: String = knowledge
            .iter()
            .map(|file| format!("- `{}`\n", dir.join(&file.name).display()))
            .collect();
        section("Knowledge files", format!("Read one when it is relevant to the task.\n\n{files}"));
    }
    if project.project_memory {
        section(
            "Shared memory",
            format!(
                "Notes shared by all sessions are in `{}`. `MEMORY.md` there is the index, with one \
                 line per note file. Read it before you start, and record facts that later sessions need.",
                context.join(MEMORY_DIR).display()
            ),
        );
    }
    if !project.extra_repos.is_empty() {
        let repos: String = project.repos().map(|repo| format!("- `{repo}`\n")).collect();
        section("Repositories", repos);
    }
    if has_sessions {
        section(
            "Other sessions",
            format!(
                "`{}` lists what the other sessions of this project work on.",
                context.join(SESSIONS_FILE).display()
            ),
        );
    }
    text
}

// ── Launch ────────────────────────────────────────────────────────

/// Changes whenever a new session would start with something else. Memory and the session
/// overview are left out: agents change those all the time and read them while they run.
fn context_version(root: &Path, project: &Project) -> Result<String> {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::hash::DefaultHasher::new();
    read_text(&context_dir(root, None)?.join(INSTRUCTIONS_FILE))?.hash(&mut hasher);
    list_files(&context_dir(root, Some(KNOWLEDGE_DIR))?)?.hash(&mut hasher);
    project.repos().collect::<Vec<_>>().hash(&mut hasher);
    project.project_memory.hash(&mut hasher);
    project.mcp_servers.hash(&mut hasher);
    Ok(format!("{:016x}", hasher.finish()))
}

/// What a CLI needs to pick up its project. The arguments go in front of the others.
#[derive(Debug, Default)]
pub struct LaunchContext {
    args: Vec<String>,
    env: Vec<(String, String)>,
    /// Claude settings are passed, so a `--settings` flag of the user would conflict.
    has_settings: bool,
    version: String,
}

/// Batch files are started through cmd.exe, which interprets these even inside quotes.
fn is_safe_argument(value: &str) -> bool {
    !value
        .chars()
        .any(|ch| ch.is_control() || ch == '"' || (cfg!(windows) && "&|<>^%!".contains(ch)))
}

fn launch_settings_path(root: &Path, session_id: &str) -> Result<PathBuf> {
    if !is_identifier(session_id) {
        return Err(error("invalidName", session_id));
    }
    Ok(root.join(LAUNCH_DIR).join(format!("{session_id}.json")))
}

/// Write the entries that replace the user's for this session and return the flag for them.
fn mcp_override_argument(
    root: &Path,
    session_id: &str,
    entries: serde_json::Map<String, serde_json::Value>,
) -> Result<String> {
    let path = launch_settings_path(root, session_id)?.with_extension("mcp.json");
    fs::create_dir_all(root.join(LAUNCH_DIR)).map_err(|e| io_error(root, e))?;
    write_atomically(&path, &serde_json::json!({ "mcpServers": entries }).to_string())
        .map_err(|e| error("io", e))?;
    // As two arguments, the flag would also take the values that follow it.
    let argument = format!("--mcp-config={}", path.display());
    if !is_safe_argument(&argument) {
        return Err(error("unsafePath", argument));
    }
    Ok(argument)
}

/// Point a Claude session at the shared MCP servers. Without the flag, the session starts its
/// own servers, so a failure here costs memory and nothing else.
fn share_mcp_servers(app: &tauri::AppHandle, project_id: &str, session_id: &str, args: &mut Vec<String>) {
    use tauri::Manager;

    if args.iter().any(|arg| arg.starts_with("--mcp-config") || arg == "--strict-mcp-config") {
        return;
    }
    let argument = || -> Result<Option<String>> {
        let project = Project::load(app, project_id)?;
        let servers = user_servers(&CliConfig::from_env()?, &project, session_id)?;
        let entries = app.state::<crate::shared_mcp::SharedServers>().overrides(&servers);
        if entries.is_empty() {
            return Ok(None);
        }
        mcp_override_argument(&project_root(app, project_id)?, session_id, entries).map(Some)
    };
    match argument() {
        Ok(argument) => args.splice(0..0, argument).for_each(drop),
        Err(e) => eprintln!("[projects] sharing MCP servers failed: {} {}", e.code, e.detail),
    }
}

fn prepare(
    root: &Path,
    project: &Project,
    session_id: &str,
    runner_type: &str,
    config: &CliConfig,
) -> Result<LaunchContext> {
    let context = context_dir(root, None)?;
    let instructions = read_text(&context.join(INSTRUCTIONS_FILE))?;
    let knowledge = list_files(&context_dir(root, Some(KNOWLEDGE_DIR))?)?;
    let sessions = sessions_overview(project, &read_history(root)?, session_id);
    let memory = context_dir(root, Some(MEMORY_DIR))?;
    if project.project_memory {
        // The originals are untouched and the next launch tries again
        if let Err(e) = seed_memory(root, &config.claude_dir, project) {
            eprintln!("[projects] copying Claude's notes failed: {} {}", e.code, e.detail);
        }
    }
    // An empty project changes nothing about how the CLI starts.
    let has_context = !instructions.trim().is_empty()
        || !knowledge.is_empty()
        || project.project_memory
        || !project.extra_repos.is_empty()
        || sessions.is_some();

    let write = |path: &Path, text: &str| write_atomically(path, text).map_err(|e| error("io", e));
    let mut launch = LaunchContext {
        version: context_version(root, project)?,
        ..LaunchContext::default()
    };
    let mut dirs = Vec::new();
    let mut document = String::new();
    if has_context {
        if let Some(sessions) = &sessions {
            write(&context.join(SESSIONS_FILE), sessions)?;
        }
        document = context_document(&context, &instructions, &knowledge, project, sessions.is_some());
        dirs.push(context.to_string_lossy().to_string());
        // Claude refuses to start with a missing folder and does not accept network paths.
        dirs.extend(
            project
                .other_repos(session_id)
                .into_iter()
                .map(|repo| expand_path(repo))
                .filter(|repo| !repo.starts_with("\\\\") && !repo.starts_with("//") && Path::new(repo).is_dir()),
        );
    }

    let denied = denied_servers(config, project, session_id, runner_type)?;
    if runner_type == "codex" {
        for name in denied {
            launch
                .args
                .extend(["-c".to_string(), format!("mcp_servers.{name}.enabled=false")]);
        }
        if has_context {
            // Passing our own developer instructions replaces the user's, so theirs move
            // into the file. They may hold line breaks, which must not reach a command line.
            let own = config
                .codex_config()?
                .get("developer_instructions")
                .and_then(|value| value.as_str().map(str::trim))
                .filter(|text| !text.is_empty())
                .map(|text| format!("# Instructions from your Codex configuration\n\n{text}\n\n"))
                .unwrap_or_default();
            let path = context.join(CODEX_FILE);
            write(&path, &format!("{own}{document}"))?;
            launch.args.extend([
                "-c".to_string(),
                format!(
                    "developer_instructions=Before anything else read the file {} and follow the instructions in it.",
                    path.display()
                ),
            ]);
        }
        for dir in dirs {
            launch.args.extend(["--add-dir".to_string(), dir]);
        }
    } else {
        let mut settings = serde_json::Map::new();
        if project.project_memory {
            settings.insert("autoMemoryDirectory".into(), memory.to_string_lossy().into());
        }
        if let Some(selected) = &project.mcp_servers {
            // Entries of this list block a server by name whatever its source, so no server
            // configuration has to be read or copied.
            let denied: Vec<_> = denied
                .iter()
                .map(|name| serde_json::json!({ "serverName": name }))
                .collect();
            settings.insert("deniedMcpServers".into(), denied.into());
            let connector = format!("claude-code:{CONNECTOR_PREFIX}");
            if !selected.iter().any(|id| id.starts_with(&connector)) {
                settings.insert("disableClaudeAiConnectors".into(), true.into());
            }
        }
        if has_context {
            write(&context.join(CLAUDE_FILE), &document)?;
            launch.args.push("--add-dir".to_string());
            launch.args.extend(dirs);
            launch
                .env
                .push(("CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD".to_string(), "1".to_string()));
        }
        launch.has_settings = !settings.is_empty();
        if has_context || launch.has_settings {
            // `--add-dir` takes every value up to the next flag. This flag always follows it,
            // so it can never take the prompt.
            let path = launch_settings_path(root, session_id)?;
            fs::create_dir_all(root.join(LAUNCH_DIR)).map_err(|e| io_error(root, e))?;
            write(&path, &serde_json::Value::Object(settings).to_string())?;
            launch
                .args
                .extend(["--settings".to_string(), path.to_string_lossy().to_string()]);
        }
    }

    if let Some(unsafe_argument) = launch.args.iter().find(|arg| !is_safe_argument(arg)) {
        return Err(error("unsafePath", unsafe_argument.clone()));
    }
    Ok(launch)
}

/// Write the files a session reads at launch and return what to add to its command line.
pub fn prepare_launch(
    app: &tauri::AppHandle,
    project_id: &str,
    session_id: &str,
    runner_type: &str,
) -> Result<LaunchContext> {
    let root = project_root(app, project_id)?;
    let project = Project::load(app, project_id)?;
    let _guard = lock_projects();
    prepare(&root, &project, session_id, runner_type, &CliConfig::from_env()?)
}

/// Tells the UI which context version a session was started with, or why it has none.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ContextApplied {
    project_id: String,
    session_id: String,
    version: String,
    error: Option<ProjectError>,
}

/// Add the project to a runner launch. Terminals that belong to no project are left alone.
/// A failure does not block the session; it starts without the context and the UI is told.
pub fn apply_to_launch(
    app: &tauri::AppHandle,
    session_id: &str,
    runner_type: &str,
    args: &mut Vec<String>,
    env: &mut Option<Vec<(String, String)>>,
) {
    let project_id = env
        .iter()
        .flatten()
        .find(|(key, _)| key == "CODE_BAR_WORKSPACE_ID")
        .map(|(_, value)| value.clone());
    let (Some(project_id), "claude-code" | "codex") = (project_id, runner_type) else {
        return;
    };
    if runner_type == "claude-code" {
        share_mcp_servers(app, &project_id, session_id, args);
    }
    let prepared = prepare_launch(app, &project_id, session_id, runner_type).and_then(|launch| {
        let own_settings = args.iter().any(|arg| arg == "--settings" || arg.starts_with("--settings="));
        if launch.has_settings && own_settings {
            return Err(error("settingsFlag", "--settings"));
        }
        Ok(launch)
    });
    let (version, error) = match prepared {
        Ok(launch) => {
            args.splice(0..0, launch.args);
            env.get_or_insert_default().extend(launch.env);
            (launch.version, None)
        }
        Err(e) => (String::new(), Some(e)),
    };
    let _ = app.emit(
        "project-context-applied",
        ContextApplied {
            project_id,
            session_id: session_id.to_string(),
            version,
            error,
        },
    );
}

// ── Existing Claude memory ────────────────────────────────────────

/// Memory Claude already keeps for a repository of the project.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeMemory {
    repo_path: String,
    files: usize,
}

/// Claude names the folder after the root of the git repository, or the folder itself.
fn claude_memory_dir(claude_dir: &Path, repo: &str) -> Option<PathBuf> {
    // Collecting the components drops a trailing separator, which would end up in the name.
    let folder: PathBuf = Path::new(&expand_path(repo)).components().collect();
    let encoded = claude_project_dir_name(git_root(&folder));
    fs::read_dir(claude_dir.join("projects"))
        .ok()?
        .flatten()
        .find(|entry| entry.file_name().to_string_lossy().eq_ignore_ascii_case(&encoded))
        .map(|entry| entry.path().join(MEMORY_DIR))
        .filter(|dir| dir.is_dir())
}

fn memory_notes(dir: &Path) -> Result<Vec<ContextFile>> {
    let mut files = list_files(dir)?;
    files.retain(|file| file.name.to_ascii_lowercase().ends_with(".md"));
    Ok(files)
}

fn find_memory(claude_dir: &Path, project: &Project) -> Vec<ClaudeMemory> {
    project
        .repos()
        .filter_map(|repo| {
            let files = memory_notes(&claude_memory_dir(claude_dir, repo)?).ok()?.len();
            (files > 0).then(|| ClaudeMemory {
                repo_path: repo.clone(),
                files,
            })
        })
        .collect()
}

/// Project memory replaces Claude's own folder, so the notes it already has for a repository
/// come along the first time. Once per repository: notes the user deletes stay deleted.
fn seed_memory(root: &Path, claude_dir: &Path, project: &Project) -> Result<()> {
    let path = root.join(MEMORY_SOURCES_FILE);
    let mut known: Vec<String> = serde_json::from_str(&read_text(&path)?).unwrap_or_default();
    let new: Vec<&String> = project
        .repos()
        .filter(|repo| !known.contains(&normalize_expanded_path(repo)))
        .collect();
    if new.is_empty() {
        return Ok(());
    }
    copy_memory(root, claude_dir, new.iter().copied())?;
    known.extend(new.into_iter().map(|repo| normalize_expanded_path(repo)));
    let json = serde_json::to_string(&known).map_err(|e| error("io", e.to_string()))?;
    write_atomically(&path, &json).map_err(|e| error("io", e))
}

/// Copy Claude's notes into the project. Nothing is overwritten: a note whose name is taken
/// gets a new name, and indexes are joined. Copying again adds nothing.
fn copy_memory<'a>(root: &Path, claude_dir: &Path, repos: impl Iterator<Item = &'a String>) -> Result<usize> {
    let target_dir = context_dir(root, Some(MEMORY_DIR))?;
    let read = |path: &Path| fs::read(path).map_err(|e| io_error(path, e));
    let mut copied = 0;
    for repo in repos {
        let Some(source_dir) = claude_memory_dir(claude_dir, repo) else {
            continue;
        };
        let suffix = crate::runtime_scope::repo_worktree_key(Path::new(repo));
        let mut renamed = Vec::new();
        for note in memory_notes(&source_dir)? {
            if note.name == MEMORY_INDEX {
                continue;
            }
            let source = source_dir.join(&note.name);
            let mut target = target_dir.join(&note.name);
            if target.exists() && read(&target)? != read(&source)? {
                let name = format!("{}-{suffix}.md", &note.name[..note.name.len() - 3]);
                target = target_dir.join(&name);
                renamed.push((note.name, name));
            }
            if !target.exists() {
                copy_into(&source, &target)?;
                copied += 1;
            }
        }

        let source_index = source_dir.join(MEMORY_INDEX);
        if !source_index.is_file() {
            continue;
        }
        let mut index = String::from_utf8_lossy(&read(&source_index)?).into_owned();
        for (old, new) in renamed {
            index = index.replace(&format!("]({old})"), &format!("]({new})"));
        }
        let target_index = target_dir.join(MEMORY_INDEX);
        let existing = if target_index.is_file() {
            String::from_utf8_lossy(&read(&target_index)?).into_owned()
        } else {
            String::new()
        };
        if index.trim().is_empty() || existing.contains(index.trim()) {
            continue;
        }
        let joined = if existing.trim().is_empty() {
            index
        } else {
            format!("{}\n\n{}\n", existing.trim_end(), index.trim())
        };
        write_atomically(&target_index, &joined).map_err(|e| error("io", e))?;
        copied += 1;
    }
    Ok(copied)
}

#[tauri::command]
pub async fn find_claude_memory(app: tauri::AppHandle, project_id: String) -> Result<Vec<ClaudeMemory>> {
    let project = Project::load(&app, &project_id)?;
    Ok(find_memory(&CliConfig::from_env()?.claude_dir, &project))
}

#[tauri::command]
pub async fn copy_claude_memory(app: tauri::AppHandle, project_id: String) -> Result<usize> {
    let root = project_root(&app, &project_id)?;
    let project = Project::load(&app, &project_id)?;
    let _guard = lock_projects();
    copy_memory(&root, &CliConfig::from_env()?.claude_dir, project.repos())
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
    version: String,
}

fn load_context(root: &Path, project: &Project) -> Result<ProjectContext> {
    let context = context_dir(root, None)?;
    Ok(ProjectContext {
        instructions: read_text(&context.join(INSTRUCTIONS_FILE))?,
        knowledge: list_files(&context_dir(root, Some(KNOWLEDGE_DIR))?)?,
        memory: list_files(&context_dir(root, Some(MEMORY_DIR))?)?,
        history: read_history(root)?,
        version: context_version(root, project)?,
        folder: context.to_string_lossy().to_string(),
    })
}

#[tauri::command]
pub async fn load_project_context(app: tauri::AppHandle, project_id: String) -> Result<ProjectContext> {
    let root = project_root(&app, &project_id)?;
    let project = Project::load(&app, &project_id)?;
    let _guard = lock_projects();
    load_context(&root, &project)
}

/// Remember a session that is about to be removed from the list.
#[tauri::command]
pub async fn record_closed_session(app: tauri::AppHandle, project_id: String, entry: ClosedSession) -> Result<()> {
    let root = project_root(&app, &project_id)?;
    let _guard = lock_projects();
    let settings = launch_settings_path(&root, &entry.session_id)?;
    record_closed(&root, entry)?;
    remove_file(&settings)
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
        let names: Vec<String> = load_context(&root, &Project::default())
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

    fn project(repos: &[&Path]) -> Project {
        let mut paths = repos.iter().map(|repo| repo.to_string_lossy().to_string());
        Project {
            id: "p".into(),
            path: paths.next().unwrap_or_default(),
            extra_repos: paths.collect(),
            ..Project::default()
        }
    }

    fn config(temp: &TempDir) -> CliConfig {
        CliConfig {
            claude_dir: temp.0.join(".claude"),
            claude_json: temp.0.join(".claude.json"),
            codex_dir: temp.0.join(".codex"),
        }
    }

    #[test]
    fn saved_projects_of_older_versions_load() {
        let workspaces = serde_json::json!({ "state": { "workspaces": [
            { "id": "1", "name": "App", "path": "/repo", "color": "blue", "createdAt": 1, "order": 0 },
        ] } });
        let sessions = serde_json::json!({ "state": { "sessions": [
            { "id": "4", "name": "Fix", "workspaceId": "1", "currentTask": "t", "runner": { "type": "codex" } },
            { "id": "5", "name": "Other", "workspaceId": "2" },
        ] } });
        let project = Project::from_saved(&workspaces, &sessions, "1").expect("project");
        assert_eq!(project.path, "/repo");
        assert!(project.project_memory && project.extra_repos.is_empty());
        assert_eq!(project.sessions.len(), 1);
        assert_eq!(code(Project::from_saved(&workspaces, &sessions, "9")), "unknownProject");
    }

    #[test]
    fn an_empty_project_leaves_the_command_line_alone() {
        let temp = TempDir::new("empty");
        for runner in ["claude-code", "codex"] {
            let launch = prepare(&temp.root(), &project(&[&temp.0]), "1", runner, &config(&temp)).expect("prepare");
            assert!(launch.args.is_empty() && launch.env.is_empty(), "{runner}: {launch:?}");
        }
    }

    #[test]
    fn claude_gets_the_context_and_the_prompt_stays_out_of_add_dir() {
        let temp = TempDir::new("claude");
        let root = temp.root();
        let (main, extra) = (temp.0.join("main"), temp.0.join("extra"));
        fs::create_dir_all(&main).and_then(|()| fs::create_dir_all(&extra)).expect("repos");
        let missing = temp.0.join("missing");
        let mut project = project(&[&main, &extra, &missing]);
        project.project_memory = true;
        project.sessions = vec![SavedSession {
            id: "2".into(),
            name: "Other session".into(),
            current_task: "line one\nline two".into(),
            ..SavedSession::default()
        }];
        save_text(&context_dir(&root, None).expect("dir").join(INSTRUCTIONS_FILE), "Use tabs.", "").expect("save");

        let launch = prepare(&root, &project, "1", "claude-code", &config(&temp)).expect("prepare");
        let context = root.join(CONTEXT_DIR);
        let settings = root.join(LAUNCH_DIR).join("1.json");
        let text = |path: &Path| path.to_string_lossy().to_string();
        assert_eq!(
            launch.args,
            ["--add-dir".to_string(), text(&context), text(&extra), "--settings".to_string(), text(&settings)]
        );
        assert_eq!(launch.env[0].0, "CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD");

        let written: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&settings).expect("settings")).expect("json");
        assert_eq!(written["autoMemoryDirectory"], text(&context.join(MEMORY_DIR)));
        let document = fs::read_to_string(context.join(CLAUDE_FILE)).expect("CLAUDE.md");
        assert!(document.contains("Use tabs."));
        let sessions = fs::read_to_string(context.join(SESSIONS_FILE)).expect("SESSIONS.md");
        assert!(sessions.contains("line one line two"));
    }

    #[test]
    fn the_version_follows_what_a_launch_delivers() {
        let temp = TempDir::new("version");
        let root = temp.root();
        let mut project = project(&[&temp.0]);
        let version = |project: &Project| context_version(&root, project).expect("version");
        let empty = version(&project);
        save_text(&memory_file(&root, "MEMORY.md").expect("path"), "note", "").expect("memory");
        assert_eq!(version(&project), empty, "agents write memory while they run");

        save_text(&root.join(CONTEXT_DIR).join(INSTRUCTIONS_FILE), "Use tabs.", "").expect("save");
        let instructed = version(&project);
        assert_ne!(instructed, empty);
        project.project_memory = true;
        assert_ne!(version(&project), instructed);
        let launch = prepare(&root, &project, "1", "claude-code", &config(&temp)).expect("prepare");
        assert_eq!(launch.version, version(&project));
    }

    #[test]
    fn codex_keeps_the_users_developer_instructions() {
        let temp = TempDir::new("codex");
        let root = temp.root();
        temp.file(
            ".codex/config.toml",
            "developer_instructions = \"\"\"\nSay \"hi\"\nfirst.\n\"\"\"\n[mcp_servers.a]\ncommand = \"x\"\n",
        );
        add_knowledge(&root, &temp.file("spec.md", "v1")).expect("knowledge");
        let launch = prepare(&root, &project(&[&temp.0]), "1", "codex", &config(&temp)).expect("prepare");
        assert_eq!(launch.args[0], "-c");
        assert!(launch.args[1].starts_with("developer_instructions=") && launch.args[1].contains(CODEX_FILE));
        assert_eq!(launch.args[2], "--add-dir");
        assert_eq!(launch.args.len(), 4);
        assert!(launch.args.iter().all(|arg| is_safe_argument(arg)));

        let document = fs::read_to_string(root.join(CONTEXT_DIR).join(CODEX_FILE)).expect("CODEX.md");
        assert!(document.contains("Say \"hi\"\nfirst.") && document.contains("spec.md"));

        temp.file(".codex/config.toml", "token = \"secret");
        let failure = prepare(&root, &project(&[&temp.0]), "1", "codex", &config(&temp)).expect_err("damaged");
        assert_eq!(failure.code, "damagedConfig");
        assert!(!failure.detail.contains("secret"));
    }

    #[test]
    fn unselected_servers_are_denied_by_name_without_copying_secrets() {
        let temp = TempDir::new("mcp");
        let root = temp.root();
        let repo = temp.0.join("repo");
        let worktree = temp.0.join("worktree");
        temp.file("repo/.mcp.json", r#"{"mcpServers":{"repo-db":{"command":"x","env":{"KEY":"s3cret"}}}}"#);
        temp.file("worktree/.mcp.json", r#"{"mcpServers":{"branch-only":{"command":"x"}}}"#);
        temp.file("repo/.codex/config.toml", "[mcp_servers.repo-codex]\ncommand = \"x\"\n");
        let plugin = temp.file("plugin/.mcp.json", r#"{"tools":{"command":"x"}}"#);
        temp.file("plugin/.claude-plugin/plugin.json", r#"{"name":"kit","mcpServers":["./more.json"]}"#);
        temp.file("plugin/more.json", r#"{"mcpServers":{"extra":{"command":"x"}}}"#);
        let json = |value: serde_json::Value| value.to_string();
        temp.file(".claude/plugins/installed_plugins.json", &json(serde_json::json!({
            "version": 2, "plugins": { "kit@market": [{ "installPath": plugin.parent() }] },
        })));
        temp.file(".claude.json", &json(serde_json::json!({
            "mcpServers": { "docs": { "command": "x", "env": { "TOKEN": "s3cret" } } },
            "projects": {
                (repo.to_string_lossy()): { "mcpServers": { "mine": { "url": "https://s3cret" } } },
                "/somewhere/else": { "mcpServers": { "foreign": { "command": "x" } } },
            },
            "claudeAiMcpEverConnected": ["claude.ai Gmail", "claude.ai Drive"],
        })));
        temp.file(
            ".codex/config.toml",
            "[mcp_servers.docs]\ncommand = \"x\"\n[mcp_servers.\"odd.name\"]\ncommand = \"x\"\n[mcp_servers.web]\nurl = \"s3cret\"\n",
        );

        let mut project = project(&[&repo]);
        project.sessions = vec![SavedSession {
            id: "1".into(),
            workdir: worktree.to_string_lossy().to_string(),
            ..SavedSession::default()
        }];
        let listed = known_servers(&config(&temp), &project, None).expect("list");
        assert!(!serde_json::to_string(&listed).expect("json").contains("s3cret"));
        let find = |id: &str| listed.iter().find(|server| server.id == id).unwrap_or_else(|| panic!("{id}"));
        assert_eq!(find("claude-code:mine").sources, ["local"]);
        assert_eq!(find("claude-code:plugin:kit:tools").sources, ["plugin"]);
        assert!(!find("codex:odd.name").controllable && !find("codex:repo-codex").controllable);
        assert!(!listed.iter().any(|server| server.name == "foreign"));

        let settings_of = |project: &Project| -> serde_json::Value {
            let launch = prepare(&root, project, "1", "claude-code", &config(&temp)).expect("prepare");
            let path = launch.args.last().cloned().unwrap_or_default();
            let text = fs::read_to_string(path).unwrap_or_else(|_| "{}".into());
            assert!(!text.contains("s3cret"));
            serde_json::from_str(&text).expect("json")
        };
        // The default passes nothing at all.
        assert_eq!(settings_of(&project), serde_json::json!({}));
        let shareable = |project: &Project| -> Vec<String> {
            let servers = user_servers(&config(&temp), project, "1").expect("servers");
            servers.into_iter().map(|(name, _)| name).collect()
        };
        assert_eq!(shareable(&project), ["docs"]);

        project.mcp_servers = Some(vec!["claude-code:docs".into(), "claude-code:claude.ai Gmail".into(), "codex:web".into()]);
        let settings = settings_of(&project);
        let denied: Vec<&str> = settings["deniedMcpServers"]
            .as_array()
            .expect("list")
            .iter()
            .filter_map(|entry| entry["serverName"].as_str())
            .collect();
        assert_eq!(
            denied,
            ["mine", "repo-db", "branch-only", "plugin:kit:extra", "plugin:kit:tools", "claude.ai Drive"]
        );
        assert!(settings.get("disableClaudeAiConnectors").is_none());
        let codex = prepare(&root, &project, "1", "codex", &config(&temp)).expect("codex");
        assert_eq!(codex.args, ["-c", "mcp_servers.docs.enabled=false"]);

        temp.file("worktree/.mcp.json", r#"{"mcpServers":{"docs":{"command":"y"}}}"#);
        assert!(shareable(&project).is_empty(), "the branch declares its own");
        temp.file("worktree/.mcp.json", "{}");
        project.mcp_servers = Some(vec![]);
        assert_eq!(settings_of(&project)["disableClaudeAiConnectors"], true);
        assert!(shareable(&project).is_empty(), "turned off for the project");
    }

    #[test]
    fn copying_claude_memory_keeps_both_sides() {
        let temp = TempDir::new("memory");
        let root = temp.root();
        let repos = [temp.0.join("one"), temp.0.join("two")];
        for (repo, text) in repos.iter().zip(["first", "second"]) {
            fs::create_dir_all(repo.join(".git")).expect("repo");
            let dir = format!(".claude/projects/{}/memory", claude_project_dir_name(repo));
            temp.file(&format!("{dir}/style.md"), text);
            temp.file(&format!("{dir}/MEMORY.md"), &format!("- [Style](style.md) {text}\n"));
        }
        let project = project(&[&repos[0], &repos[1]]);
        let claude_dir = config(&temp).claude_dir;
        let found: Vec<usize> = find_memory(&claude_dir, &project).iter().map(|memory| memory.files).collect();
        assert_eq!(found, [2, 2]);

        assert_eq!(copy_memory(&root, &claude_dir, project.repos()).expect("copy"), 4);
        assert_eq!(copy_memory(&root, &claude_dir, project.repos()).expect("copy again"), 0);
        let dir = context_dir(&root, Some(MEMORY_DIR)).expect("dir");
        assert_eq!(fs::read_to_string(dir.join("style.md")).expect("note"), "first");
        let index = fs::read_to_string(dir.join(MEMORY_INDEX)).expect("index");
        let renamed = index
            .lines()
            .find(|line| line.ends_with("second"))
            .and_then(|line| line.split(['(', ')']).nth(1))
            .expect("second link");
        assert_eq!(fs::read_to_string(dir.join(renamed)).expect("renamed note"), "second");
        assert_eq!(find_memory(&claude_dir, &project).len(), 2, "originals stay");
    }

    #[test]
    fn existing_notes_are_copied_once_per_repository() {
        let temp = TempDir::new("seed");
        let root = temp.root();
        let (first, second) = (temp.0.join("first"), temp.0.join("second"));
        let claude_dir = temp.0.join(".claude");
        for repo in [&first, &second] {
            fs::create_dir_all(repo).expect("repo");
            let name = repo.file_name().and_then(|name| name.to_str()).expect("name");
            let folder = claude_project_dir_name(repo);
            temp.file(&format!(".claude/projects/{folder}/memory/{name}.md"), name);
        }
        let note = |name: &str| root.join(CONTEXT_DIR).join(MEMORY_DIR).join(name);

        seed_memory(&root, &claude_dir, &project(&[&first])).expect("seed");
        assert!(note("first.md").is_file() && !note("second.md").exists());
        fs::remove_file(note("first.md")).expect("delete");
        seed_memory(&root, &claude_dir, &project(&[&first, &second])).expect("seed again");
        assert!(!note("first.md").exists() && note("second.md").is_file());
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
