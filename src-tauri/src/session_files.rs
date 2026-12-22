//! Session 根目录内的文件操作。
//!
//! 所有命令都先经过 `resolve_in_root` / `resolve_entry_in_root`：
//! 路径必须是相对路径，且解析链接之后仍在 session 根目录之内。

use std::{
    ffi::OsString,
    fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

use base64::Engine;
use serde::{Deserialize, Serialize};
use tauri::Manager;

use crate::util::expand_path;

/// 可编辑文本上限：编辑器每次按键都会取一次全文，更大的文件只读打开。
const MAX_EDITABLE_BYTES: u64 = 2 * 1024 * 1024;
/// 打开上限：超过则直接拒绝。
const MAX_READ_BYTES: u64 = 20 * 1024 * 1024;
const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
/// 单个目录返回的条目上限
const MAX_DIRECTORY_ENTRIES: usize = 5000;

/// `code` 供前端翻译，`message` 只携带路径 / 系统错误等细节。
#[derive(Debug, Serialize)]
pub struct FileError {
    pub code: &'static str,
    pub message: String,
}

pub type FileResult<T> = Result<T, FileError>;

impl FileError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn io(path: &Path, error: io::Error) -> Self {
        let code = match error.kind() {
            io::ErrorKind::NotFound => "not-found",
            io::ErrorKind::PermissionDenied => "permission",
            io::ErrorKind::AlreadyExists => "exists",
            _ => "io",
        };
        Self::new(code, format!("{}: {error}", display_path(path)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextEncoding {
    #[serde(rename = "utf-8")]
    Utf8,
    #[serde(rename = "utf-8-bom")]
    Utf8Bom,
    #[serde(rename = "utf-16le")]
    Utf16Le,
    #[serde(rename = "utf-16be")]
    Utf16Be,
}

/// `Mixed` 的内容原样往返，不做任何换行转换。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LineEnding {
    Lf,
    Crlf,
    Mixed,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionFileReadResult {
    path: String,
    content: String,
    version_token: Option<String>,
    is_binary: bool,
    missing: bool,
    encoding: TextEncoding,
    eol: LineEnding,
    /// "large" | "encoding"；为空表示可编辑
    read_only_reason: Option<&'static str>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionFileWriteResult {
    path: String,
    version_token: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionFileStat {
    path: String,
    version_token: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDirectoryEntry {
    name: String,
    path: String,
    kind: &'static str,
    ignored: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDirectoryListResult {
    path: String,
    entries: Vec<SessionDirectoryEntry>,
    truncated: bool,
}

// ── 路径解析 ──────────────────────────────────────────────────────

fn session_workdir_file(app: &tauri::AppHandle, session_id: &str) -> Result<PathBuf, String> {
    let sanitized = crate::util::sanitize_fs_component(session_id.trim());
    if sanitized.is_empty() {
        return Err("缺少 session id".into());
    }
    Ok(app
        .path()
        .app_data_dir()
        .map_err(|e| format!("无法解析 app data 目录: {e}"))?
        .join("ui-state")
        .join(format!("session-workdir-{sanitized}.txt")))
}

pub fn session_root(app: &tauri::AppHandle, session_id: &str) -> FileResult<PathBuf> {
    let path = session_workdir_file(app, session_id)
        .map_err(|message| FileError::new("no-workdir", message))?;
    let content = fs::read_to_string(&path)
        .map_err(|e| FileError::new("no-workdir", format!("{}: {e}", path.display())))?;
    let root = PathBuf::from(expand_path(content.trim()));
    root.canonicalize()
        .map_err(|e| FileError::new("no-workdir", format!("{}: {e}", root.display())))
}

/// canonicalize 在 Windows 上返回 `\\?\C:\...`。Shell API 不认这种前缀，显示给用户也不合适。
fn display_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
}

fn is_git_dir_name(name: &str) -> bool {
    name.eq_ignore_ascii_case(".git")
}

fn is_reserved_windows_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end()
        .to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|rest| {
            let mut chars = rest.chars();
            matches!(chars.next(), Some('1'..='9' | '¹' | '²' | '³')) && chars.next().is_none()
        })
    })
}

/// `windows` 单独传入，便于在任意平台上测试两套规则。
fn is_unsafe_name(name: &str, windows: bool) -> bool {
    if name.is_empty() || name.contains('\0') {
        return true;
    }
    windows
        && (name.contains(|c: char| c.is_control() || r#"<>:"|?*\/"#.contains(c))
            || name.ends_with(['.', ' '])
            || is_reserved_windows_name(name))
}

/// 拆成普通组件；绝对路径、`..`、盘符、数据流和保留名一律拒绝。
fn relative_components(relative_path: &str) -> FileResult<Vec<OsString>> {
    let mut parts = Vec::new();
    for component in Path::new(relative_path).components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => {
                if is_unsafe_name(&part.to_string_lossy(), cfg!(windows)) {
                    return Err(FileError::new("invalid-name", relative_path));
                }
                parts.push(part.to_os_string());
            }
            _ => return Err(FileError::new("outside-root", relative_path)),
        }
    }
    Ok(parts)
}

/// 解析到最近的已存在祖先（跟随链接），再接上尚不存在的部分。
fn resolve_components(root: &Path, parts: &[OsString]) -> FileResult<PathBuf> {
    let mut existing = parts.len();
    loop {
        let candidate = parts[..existing]
            .iter()
            .fold(root.to_path_buf(), |path, part| path.join(part));
        match candidate.canonicalize() {
            Ok(real) => {
                if !real.starts_with(root) {
                    return Err(FileError::new("outside-root", display_path(&candidate)));
                }
                return Ok(parts[existing..]
                    .iter()
                    .fold(real, |path, part| path.join(part)));
            }
            Err(e) => {
                // 链接本身存在但目标不存在：不能当成“新文件”继续，否则会写到链接指向的位置
                if candidate.symlink_metadata().is_ok() {
                    return Err(FileError::new("broken-link", display_path(&candidate)));
                }
                if existing == 0 {
                    return Err(FileError::io(&candidate, e));
                }
                existing -= 1;
            }
        }
    }
}

/// 解析为真实路径（跟随叶子链接）。用于读写内容。
pub fn resolve_in_root(root: &Path, relative_path: &str) -> FileResult<PathBuf> {
    resolve_components(root, &relative_components(relative_path)?)
}

/// 只解析父目录，叶子保持原样。用于重命名、删除等针对“条目本身”的操作。
fn resolve_entry_in_root(root: &Path, relative_path: &str) -> FileResult<PathBuf> {
    let parts = relative_components(relative_path)?;
    let Some((leaf, parents)) = parts.split_last() else {
        return Err(FileError::new("invalid-name", relative_path));
    };
    Ok(resolve_components(root, parents)?.join(leaf))
}

/// `.git` 只读：写进去等于能执行任意 hook。
/// 对解析后的真实路径检查，这样经由链接或 8.3 短名绕进来的也会被拦下。
fn ensure_writable(root: &Path, target: &Path) -> FileResult<()> {
    let relative = target.strip_prefix(root).unwrap_or(target);
    if relative
        .components()
        .any(|part| is_git_dir_name(&part.as_os_str().to_string_lossy()))
    {
        return Err(FileError::new("git-dir", display_path(target)));
    }
    Ok(())
}

fn join_relative(dir: &str, name: &str) -> String {
    let dir = dir.trim_matches('/');
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

// ── 文本编解码 ────────────────────────────────────────────────────

pub struct DecodedText {
    pub content: String,
    pub encoding: TextEncoding,
    /// 存在无法无损往返的字节，只能只读展示
    pub lossy: bool,
}

/// 返回 None 表示二进制。
pub fn decode_text(bytes: &[u8]) -> Option<DecodedText> {
    let utf16 = |rest: &[u8], encoding: TextEncoding| {
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|pair| {
                let pair = [pair[0], pair[1]];
                if encoding == TextEncoding::Utf16Le {
                    u16::from_le_bytes(pair)
                } else {
                    u16::from_be_bytes(pair)
                }
            })
            .collect();
        let (content, invalid) = match String::from_utf16(&units) {
            Ok(content) => (content, false),
            Err(_) => (String::from_utf16_lossy(&units), true),
        };
        Some(DecodedText {
            content,
            encoding,
            lossy: invalid || rest.len() % 2 != 0,
        })
    };

    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, TextEncoding::Utf16Le);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, TextEncoding::Utf16Be);
    }
    if bytes.iter().take(8000).any(|byte| *byte == 0) {
        return None;
    }
    let (rest, encoding) = match bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        Some(rest) => (rest, TextEncoding::Utf8Bom),
        None => (bytes, TextEncoding::Utf8),
    };
    let (content, lossy) = match std::str::from_utf8(rest) {
        Ok(content) => (content.to_string(), false),
        Err(_) => (String::from_utf8_lossy(rest).into_owned(), true),
    };
    Some(DecodedText {
        content,
        encoding,
        lossy,
    })
}

fn detect_line_ending(content: &str) -> LineEnding {
    let crlf = content.matches("\r\n").count();
    let total = content.matches('\n').count();
    match crlf {
        0 => LineEnding::Lf,
        n if n == total => LineEnding::Crlf,
        _ => LineEnding::Mixed,
    }
}

fn encode_text(content: &str, encoding: TextEncoding, eol: LineEnding) -> Vec<u8> {
    let converted;
    let content = if eol == LineEnding::Crlf {
        converted = content.replace('\n', "\r\n");
        converted.as_str()
    } else {
        content
    };
    match encoding {
        TextEncoding::Utf8 => content.as_bytes().to_vec(),
        TextEncoding::Utf8Bom => [&[0xEF, 0xBB, 0xBF], content.as_bytes()].concat(),
        TextEncoding::Utf16Le => [0xFF, 0xFE]
            .into_iter()
            .chain(content.encode_utf16().flat_map(u16::to_le_bytes))
            .collect(),
        TextEncoding::Utf16Be => [0xFE, 0xFF]
            .into_iter()
            .chain(content.encode_utf16().flat_map(u16::to_be_bytes))
            .collect(),
    }
}

// ── 读写实现 ──────────────────────────────────────────────────────

/// Identifies the content of a file. Size and modification time are not enough: the clock is
/// so coarse on Windows that two quick writes of equal length can share both.
fn content_token(bytes: &[u8]) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    bytes.hash(&mut hasher);
    format!("{}:{:016x}", bytes.len(), hasher.finish())
}

fn version_token(path: &Path) -> FileResult<Option<String>> {
    match read_bytes(path, MAX_READ_BYTES) {
        Ok(read) => Ok(read.map(|(_, token)| token)),
        // Such a file is never opened for editing, so the time it changed is enough
        Err(e) if e.code == "too-large" => {
            let metadata = fs::metadata(path).map_err(|e| FileError::io(path, e))?;
            Ok(Some(format!("{}:{:?}", metadata.len(), metadata.modified().ok())))
        }
        Err(e) => Err(e),
    }
}

/// The bytes together with their token. Both come from one read, so a file that changes in
/// between is noticed at the next check instead of being overwritten.
fn read_bytes(path: &Path, limit: u64) -> FileResult<Option<(Vec<u8>, String)>> {
    let mut bytes = Vec::new();
    match fs::File::open(path).and_then(|file| file.take(limit + 1).read_to_end(&mut bytes)) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(FileError::io(path, e)),
    }
    if bytes.len() as u64 > limit {
        return Err(FileError::new("too-large", display_path(path)));
    }
    let token = content_token(&bytes);
    Ok(Some((bytes, token)))
}

fn read_file(root: &Path, relative_path: &str) -> FileResult<SessionFileReadResult> {
    let mut result = SessionFileReadResult {
        path: relative_path.to_string(),
        content: String::new(),
        version_token: None,
        is_binary: false,
        missing: false,
        encoding: TextEncoding::Utf8,
        eol: LineEnding::Lf,
        read_only_reason: None,
    };
    let path = resolve_in_root(root, relative_path)?;
    if path.is_dir() {
        return Err(FileError::new("is-directory", relative_path));
    }
    let Some((bytes, token)) = read_bytes(&path, MAX_READ_BYTES)? else {
        result.missing = true;
        return Ok(result);
    };
    result.version_token = Some(token);
    let Some(decoded) = decode_text(&bytes) else {
        result.is_binary = true;
        return Ok(result);
    };
    result.encoding = decoded.encoding;
    result.eol = detect_line_ending(&decoded.content);
    result.content = if result.eol == LineEnding::Crlf {
        decoded.content.replace("\r\n", "\n")
    } else {
        decoded.content
    };
    result.read_only_reason = if decoded.lossy {
        Some("encoding")
    } else if bytes.len() as u64 > MAX_EDITABLE_BYTES {
        Some("large")
    } else {
        None
    };
    Ok(result)
}

/// 未提交（rename 成功）前离开作用域就删除临时文件。
struct TempFile {
    path: PathBuf,
    committed: bool,
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn create_temp_beside(target: &Path) -> FileResult<(TempFile, fs::File)> {
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(|e| FileError::new("io", e.to_string()))?;
    let name = format!(".codebar-{:016x}.tmp", u64::from_le_bytes(random));
    let path = target.with_file_name(name);
    let file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| FileError::io(&path, e))?;
    Ok((
        TempFile {
            path,
            committed: false,
        },
        file,
    ))
}

fn check_version(path: &Path, expected: Option<&str>) -> FileResult<()> {
    let current = version_token(path)?;
    if current.as_deref() == expected {
        return Ok(());
    }
    let code = if current.is_none() { "deleted" } else { "changed" };
    Err(FileError::new(code, display_path(path)))
}

/// `expected` 为 None 时表示“文件当前应不存在”。
/// 覆盖外部修改也走同一检查：前端先取最新标记，再带着它保存。
fn write_file(
    root: &Path,
    relative_path: &str,
    bytes: &[u8],
    expected: Option<&str>,
) -> FileResult<Option<String>> {
    let target = resolve_in_root(root, relative_path)?;
    ensure_writable(root, &target)?;
    if target == root || target.is_dir() {
        return Err(FileError::new("is-directory", relative_path));
    }
    check_version(&target, expected)?;
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| FileError::io(parent, e))?;
    }

    let (mut temp, mut file) = create_temp_beside(&target)?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| FileError::io(&temp.path, e))?;
    drop(file);
    // rename 会换掉 inode，脚本的可执行位得带过去
    #[cfg(unix)]
    if let Ok(metadata) = fs::metadata(&target) {
        fs::set_permissions(&temp.path, metadata.permissions())
            .map_err(|e| FileError::io(&temp.path, e))?;
    }
    check_version(&target, expected)?;
    fs::rename(&temp.path, &target).map_err(|e| FileError::io(&target, e))?;
    temp.committed = true;
    Ok(Some(content_token(bytes)))
}

fn list_directory(root: &Path, relative_path: &str) -> FileResult<SessionDirectoryListResult> {
    let path = resolve_in_root(root, relative_path)?;
    let visible = crate::session_search::unignored_children(&path);
    let mut truncated = false;
    let mut entries = Vec::new();
    for entry in fs::read_dir(&path).map_err(|e| FileError::io(&path, e))? {
        let Ok(entry) = entry else { continue };
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy().to_string();
        if is_git_dir_name(&name) {
            continue;
        }
        if entries.len() == MAX_DIRECTORY_ENTRIES {
            truncated = true;
            break;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        // 链接（含 Windows junction，例如 pnpm 的 node_modules）按目标类型显示
        let is_dir = if file_type.is_symlink() {
            fs::metadata(entry.path()).is_ok_and(|metadata| metadata.is_dir())
        } else {
            file_type.is_dir()
        };
        entries.push(SessionDirectoryEntry {
            path: join_relative(relative_path, &name),
            kind: if is_dir { "dir" } else { "file" },
            ignored: !visible.contains(&file_name),
            name,
        });
    }
    entries.sort_by_cached_key(|entry| (entry.kind != "dir", entry.name.to_lowercase()));
    Ok(SessionDirectoryListResult {
        path: relative_path.to_string(),
        entries,
        truncated,
    })
}

fn create_entry(root: &Path, relative_path: &str, directory: bool) -> FileResult<()> {
    let target = resolve_entry_in_root(root, relative_path)?;
    ensure_writable(root, &target)?;
    if target.symlink_metadata().is_ok() {
        return Err(FileError::new("exists", display_path(&target)));
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| FileError::io(parent, e))?;
    }
    if directory {
        fs::create_dir(&target)
    } else {
        fs::File::create_new(&target).map(drop)
    }
    .map_err(|e| FileError::io(&target, e))
}

fn rename_entry(root: &Path, from: &str, to: &str) -> FileResult<()> {
    let source = resolve_entry_in_root(root, from)?;
    let target = resolve_entry_in_root(root, to)?;
    ensure_writable(root, &source)?;
    ensure_writable(root, &target)?;
    let metadata = source
        .symlink_metadata()
        .map_err(|e| FileError::io(&source, e))?;
    if metadata.is_dir() && target != source && target.starts_with(&source) {
        return Err(FileError::new("into-self", display_path(&target)));
    }
    if target.symlink_metadata().is_ok() {
        // 大小写不敏感的文件系统上，只改大小写时目标就是源本身
        let same_entry = target.parent() == source.parent()
            && target != source
            && from.to_lowercase() == to.to_lowercase()
            && source.canonicalize().ok() == target.canonicalize().ok();
        if !same_entry {
            return Err(FileError::new("exists", display_path(&target)));
        }
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| FileError::io(parent, e))?;
    }
    fs::rename(&source, &target).map_err(|e| FileError::io(&source, e))
}

fn trash_entry(root: &Path, relative_path: &str) -> FileResult<()> {
    let target = resolve_entry_in_root(root, relative_path)?;
    ensure_writable(root, &target)?;
    target
        .symlink_metadata()
        .map_err(|e| FileError::io(&target, e))?;
    move_to_trash(&target)
}

#[cfg(windows)]
fn move_to_trash(path: &Path) -> FileResult<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{
        SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
        FOF_WANTNUKEWARNING, FO_DELETE, SHFILEOPSTRUCTW,
    };

    // pFrom 是以双 NUL 结尾的路径列表，且不接受 `\\?\` 前缀
    let from: Vec<u16> = std::ffi::OsStr::new(&display_path(path))
        .encode_wide()
        .chain([0, 0])
        .collect();
    let mut operation: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
    operation.wFunc = FO_DELETE;
    operation.pFrom = from.as_ptr();
    // WANTNUKEWARNING：放不进回收站（过大、网络盘）时由系统询问，而不是直接永久删除
    operation.fFlags = (FOF_ALLOWUNDO
        | FOF_NOCONFIRMATION
        | FOF_NOERRORUI
        | FOF_SILENT
        | FOF_WANTNUKEWARNING) as u16;
    let status = unsafe { SHFileOperationW(&mut operation) };
    let aborted = operation.fAnyOperationsAborted != 0;
    if status != 0 || aborted {
        return Err(FileError::new(
            "trash",
            format!("{} (0x{status:x})", display_path(path)),
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
fn move_to_trash(path: &Path) -> FileResult<()> {
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = std::process::Command::new("/usr/bin/osascript");
        command.args([
            "-e",
            "on run argv",
            "-e",
            "tell application \"Finder\" to delete (POSIX file (item 1 of argv))",
            "-e",
            "end run",
            "--",
        ]);
        command
    };
    #[cfg(not(target_os = "macos"))]
    let mut command = {
        let mut command = std::process::Command::new("gio");
        command.args(["trash", "--"]);
        command
    };
    let output = command
        .arg(path)
        .output()
        .map_err(|e| FileError::new("trash", e.to_string()))?;
    if output.status.success() {
        return Ok(());
    }
    Err(FileError::new(
        "trash",
        String::from_utf8_lossy(&output.stderr).trim().to_string(),
    ))
}

fn image_mime(relative_path: &str) -> Option<&'static str> {
    let extension = relative_path.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "avif" => "image/avif",
        _ => return None,
    })
}

// ── 命令 ──────────────────────────────────────────────────────────

/// 文件 IO 是阻塞的，放到阻塞线程池里，避免慢盘占住异步运行时。
pub async fn run_blocking<T: Send + 'static>(
    task: impl FnOnce() -> FileResult<T> + Send + 'static,
) -> FileResult<T> {
    tauri::async_runtime::spawn_blocking(task)
        .await
        .map_err(|e| FileError::new("io", e.to_string()))?
}

#[tauri::command]
pub async fn remember_session_workdir(
    app: tauri::AppHandle,
    session_id: String,
    workdir: String,
) -> Result<(), String> {
    let path = session_workdir_file(&app, &session_id)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建目录失败 {}: {e}", parent.display()))?;
    }
    fs::write(&path, expand_path(workdir.trim()))
        .map_err(|e| format!("写入 session workdir 失败 {}: {e}", path.display()))
}

#[tauri::command]
pub async fn remove_session_workdir(app: tauri::AppHandle, session_id: String) -> Result<(), String> {
    let Ok(path) = session_workdir_file(&app, &session_id) else {
        return Ok(());
    };
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("删除 session workdir 失败 {}: {e}", path.display())),
    }
}

#[tauri::command]
pub async fn read_session_file(
    app: tauri::AppHandle,
    session_id: String,
    relative_path: String,
) -> FileResult<SessionFileReadResult> {
    run_blocking(move || read_file(&session_root(&app, &session_id)?, &relative_path)).await
}

/// 返回 data URL。
#[tauri::command]
pub async fn read_session_image(
    app: tauri::AppHandle,
    session_id: String,
    relative_path: String,
) -> FileResult<String> {
    run_blocking(move || {
        let mime = image_mime(&relative_path)
            .ok_or_else(|| FileError::new("invalid-name", relative_path.as_str()))?;
        let path = resolve_in_root(&session_root(&app, &session_id)?, &relative_path)?;
        let (bytes, _) = read_bytes(&path, MAX_IMAGE_BYTES)?
            .ok_or_else(|| FileError::new("not-found", display_path(&path)))?;
        let data = base64::engine::general_purpose::STANDARD.encode(bytes);
        Ok(format!("data:{mime};base64,{data}"))
    })
    .await
}

/// 批量取版本标记；不存在或已不可访问的文件标记为空。
#[tauri::command]
pub async fn stat_session_files(
    app: tauri::AppHandle,
    session_id: String,
    relative_paths: Vec<String>,
) -> FileResult<Vec<SessionFileStat>> {
    run_blocking(move || {
        let root = session_root(&app, &session_id)?;
        Ok(relative_paths
            .into_iter()
            .map(|path| SessionFileStat {
                version_token: resolve_in_root(&root, &path)
                    .and_then(|full| version_token(&full))
                    .unwrap_or(None),
                path,
            })
            .collect())
    })
    .await
}

#[tauri::command]
pub async fn write_session_file(
    app: tauri::AppHandle,
    session_id: String,
    relative_path: String,
    content: String,
    encoding: TextEncoding,
    eol: LineEnding,
    expected_version_token: Option<String>,
) -> FileResult<SessionFileWriteResult> {
    run_blocking(move || {
        let version_token = write_file(
            &session_root(&app, &session_id)?,
            &relative_path,
            &encode_text(&content, encoding, eol),
            expected_version_token.as_deref(),
        )?;
        Ok(SessionFileWriteResult {
            path: relative_path,
            version_token,
        })
    })
    .await
}

#[tauri::command]
pub async fn list_session_directory(
    app: tauri::AppHandle,
    session_id: String,
    relative_path: String,
) -> FileResult<SessionDirectoryListResult> {
    run_blocking(move || list_directory(&session_root(&app, &session_id)?, &relative_path)).await
}

#[tauri::command]
pub async fn create_session_entry(
    app: tauri::AppHandle,
    session_id: String,
    relative_path: String,
    directory: bool,
) -> FileResult<()> {
    run_blocking(move || create_entry(&session_root(&app, &session_id)?, &relative_path, directory))
        .await
}

/// 重命名与移动共用：目标已存在时拒绝。
#[tauri::command]
pub async fn rename_session_entry(
    app: tauri::AppHandle,
    session_id: String,
    from: String,
    to: String,
) -> FileResult<()> {
    run_blocking(move || rename_entry(&session_root(&app, &session_id)?, &from, &to)).await
}

#[tauri::command]
pub async fn trash_session_entry(
    app: tauri::AppHandle,
    session_id: String,
    relative_path: String,
) -> FileResult<()> {
    run_blocking(move || trash_entry(&session_root(&app, &session_id)?, &relative_path)).await
}

/// 在系统文件管理器中定位，并返回绝对路径供“复制路径”使用。
#[tauri::command]
pub async fn locate_session_entry(
    app: tauri::AppHandle,
    session_id: String,
    relative_path: String,
    reveal: bool,
) -> FileResult<String> {
    run_blocking(move || {
        let root = session_root(&app, &session_id)?;
        let path = if relative_path.is_empty() {
            root
        } else {
            resolve_entry_in_root(&root, &relative_path)?
        };
        let absolute = display_path(&path);
        if reveal {
            tauri_plugin_opener::reveal_item_in_dir(&absolute)
                .map_err(|e| FileError::new("io", e.to_string()))?;
        }
        Ok(absolute)
    })
    .await
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// 每个测试一个独立目录，离开作用域时删除。
    pub struct TestRoot(pub PathBuf);

    impl TestRoot {
        pub fn new() -> Self {
            let mut random = [0u8; 8];
            getrandom::fill(&mut random).unwrap();
            let dir = std::env::temp_dir()
                .join(format!("codebar-test-{:016x}", u64::from_le_bytes(random)));
            fs::create_dir_all(&dir).unwrap();
            Self(dir.canonicalize().unwrap())
        }

        pub fn write(&self, path: &str, bytes: &[u8]) {
            let full = self.0.join(path);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(full, bytes).unwrap();
        }
    }

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn code<T>(result: FileResult<T>) -> &'static str {
        result.err().expect("expected an error").code
    }

    /// 目录链接：Windows 用 junction（不需要管理员权限）。
    fn link_dir(target: &Path, link: &Path) {
        #[cfg(windows)]
        assert!(std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(display_path(link))
            .arg(display_path(target))
            .output()
            .unwrap()
            .status
            .success());
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    #[test]
    fn rejects_paths_outside_root() {
        let root = TestRoot::new();
        for path in ["../x", "a/../../x", "/etc/passwd"] {
            assert_eq!(code(resolve_in_root(&root.0, path)), "outside-root", "{path}");
        }
        #[cfg(windows)]
        for path in [r"C:\x", r"C:x", r"\\server\share\x"] {
            assert_eq!(code(resolve_in_root(&root.0, path)), "outside-root", "{path}");
        }
    }

    #[test]
    fn follows_links_only_inside_root() {
        let root = TestRoot::new();
        let outside = TestRoot::new();
        root.write("real/a.txt", b"a");
        outside.write("secret.txt", b"s");
        link_dir(&root.0.join("real"), &root.0.join("inner"));
        link_dir(&outside.0, &root.0.join("outer"));

        assert_eq!(read_file(&root.0, "inner/a.txt").unwrap().content, "a");
        assert_eq!(code(read_file(&root.0, "outer/secret.txt")), "outside-root");
        assert_eq!(code(create_entry(&root.0, "outer/new.txt", false)), "outside-root");
        let kinds: Vec<_> = list_directory(&root.0, "")
            .unwrap()
            .entries
            .into_iter()
            .map(|entry| (entry.name, entry.kind))
            .collect();
        assert!(kinds.contains(&("inner".into(), "dir")));
    }

    #[test]
    fn unsafe_names() {
        for name in ["a:stream", "CON", "nul.txt", "com1", "LPT9.log", "x.", "x ", "a?b"] {
            assert!(is_unsafe_name(name, true), "{name}");
        }
        for name in ["console.ts", "com10", "a b.txt", ".env", "[id].tsx", "日本語.md"] {
            assert!(!is_unsafe_name(name, true), "{name}");
        }
        assert!(!is_unsafe_name("a:b", false));
    }

    #[test]
    fn git_directory_is_not_writable() {
        let root = TestRoot::new();
        root.write(".git/config", b"x");
        root.write("a.txt", b"x");
        assert_eq!(
            code(write_file(&root.0, ".git/config", b"y", None)),
            "git-dir"
        );
        assert_eq!(code(create_entry(&root.0, ".GIT/hooks/pre-commit", false)), "git-dir");
        assert_eq!(code(rename_entry(&root.0, "a.txt", ".git/a.txt")), "git-dir");
        assert_eq!(code(trash_entry(&root.0, ".git")), "git-dir");
        assert_eq!(fs::read(root.0.join(".git/config")).unwrap(), b"x");
    }

    #[test]
    fn round_trips_encoding_and_line_endings() {
        let utf16 = |bytes: fn(u16) -> [u8; 2], bom: [u8; 2]| -> Vec<u8> {
            bom.into_iter()
                .chain("a\r\n日\r\n".encode_utf16().flat_map(bytes))
                .collect()
        };
        let cases: Vec<Vec<u8>> = vec![
            b"a\nb\n".to_vec(),
            b"a\r\nb\r\n".to_vec(),
            b"a\r\nb\nc\rd".to_vec(),
            b"\r\r\n".to_vec(),
            b"\xEF\xBB\xBFa\r\nb".to_vec(),
            utf16(u16::to_le_bytes, [0xFF, 0xFE]),
            utf16(u16::to_be_bytes, [0xFE, 0xFF]),
        ];
        let root = TestRoot::new();
        for bytes in cases {
            root.write("f.txt", &bytes);
            let read = read_file(&root.0, "f.txt").unwrap();
            assert_eq!(read.read_only_reason, None);
            assert_eq!(encode_text(&read.content, read.encoding, read.eol), bytes);
        }
    }

    #[test]
    fn flags_binary_and_undecodable_files() {
        let root = TestRoot::new();
        root.write("bin", b"\x00\x01");
        root.write("latin1.txt", b"caf\xE9");
        assert!(read_file(&root.0, "bin").unwrap().is_binary);
        assert_eq!(
            read_file(&root.0, "latin1.txt").unwrap().read_only_reason,
            Some("encoding")
        );
        assert!(read_file(&root.0, "gone/missing.txt").unwrap().missing);
    }

    #[test]
    fn enforces_read_limit() {
        let root = TestRoot::new();
        root.write("f", b"12345");
        assert!(read_bytes(&root.0.join("f"), 5).unwrap().is_some());
        assert_eq!(code(read_bytes(&root.0.join("f"), 4)), "too-large");
    }

    #[test]
    fn write_detects_external_changes_and_cleans_up() {
        let root = TestRoot::new();
        root.write("f.txt", b"one");
        let token = read_file(&root.0, "f.txt").unwrap().version_token;
        let next = write_file(&root.0, "f.txt", b"two", token.as_deref()).unwrap();
        assert_eq!(
            code(write_file(&root.0, "f.txt", b"three", token.as_deref())),
            "changed"
        );
        assert_eq!(fs::read(root.0.join("f.txt")).unwrap(), b"two");

        fs::remove_file(root.0.join("f.txt")).unwrap();
        assert_eq!(
            code(write_file(&root.0, "f.txt", b"four", next.as_deref())),
            "deleted"
        );
        write_file(&root.0, "f.txt", b"five", None).unwrap();
        assert_eq!(fs::read(root.0.join("f.txt")).unwrap(), b"five");
        assert_eq!(fs::read_dir(&root.0).unwrap().count(), 1);
    }

    #[test]
    fn a_change_with_equal_size_and_time_is_detected() {
        let root = TestRoot::new();
        let path = root.0.join("f.txt");
        root.write("f.txt", b"one");
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        let token = read_file(&root.0, "f.txt").unwrap().version_token;
        root.write("f.txt", b"two");
        fs::File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
        assert_eq!(code(write_file(&root.0, "f.txt", b"mine", token.as_deref())), "changed");
        assert_eq!(fs::read(&path).unwrap(), b"two");
    }

    #[test]
    fn create_and_rename_never_overwrite() {
        let root = TestRoot::new();
        create_entry(&root.0, "a/b/c.txt", false).unwrap();
        create_entry(&root.0, "d", true).unwrap();
        assert_eq!(code(create_entry(&root.0, "a/b/c.txt", false)), "exists");
        root.write("other.txt", b"keep");
        assert_eq!(code(rename_entry(&root.0, "a/b/c.txt", "other.txt")), "exists");
        assert_eq!(code(rename_entry(&root.0, "a", "a/b/a")), "into-self");
        assert_eq!(code(rename_entry(&root.0, "", "x")), "invalid-name");

        rename_entry(&root.0, "a", "d/a").unwrap();
        assert!(root.0.join("d/a/b/c.txt").is_file());
        rename_entry(&root.0, "other.txt", "Other.txt").unwrap();
        let names: Vec<_> = list_directory(&root.0, "")
            .unwrap()
            .entries
            .into_iter()
            .map(|entry| entry.name)
            .collect();
        assert_eq!(names, ["d", "Other.txt"]);
        assert_eq!(fs::read(root.0.join("Other.txt")).unwrap(), b"keep");
    }

    #[test]
    fn listing_marks_ignored_entries() {
        let root = TestRoot::new();
        root.write(".gitignore", b"dist/\n*.log\n");
        root.write("dist/x.js", b"");
        root.write("a.log", b"");
        root.write("src/a.ts", b"");
        root.write(".git/HEAD", b"");
        let ignored: Vec<_> = list_directory(&root.0, "")
            .unwrap()
            .entries
            .into_iter()
            .map(|entry| (entry.name, entry.ignored))
            .collect();
        assert_eq!(
            ignored,
            [
                ("dist".to_string(), true),
                ("src".to_string(), false),
                (".gitignore".to_string(), false),
                ("a.log".to_string(), true),
            ]
        );
    }

    /// 会在真实回收站里留下一个小文件，所以默认不跑。
    #[test]
    #[ignore]
    fn trash_removes_entry() {
        let root = TestRoot::new();
        root.write("codebar-trash-test/a b.txt", b"x");
        trash_entry(&root.0, "codebar-trash-test").unwrap();
        assert!(!root.0.join("codebar-trash-test").exists());
    }
}
