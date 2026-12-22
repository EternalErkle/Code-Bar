//! Edits to config files that belong to another tool (Claude Code, Codex).
//!
//! The CLIs rewrite these files themselves, sometimes while Code Bar is starting.
//! So every edit follows the same rules:
//! - a file that cannot be read or parsed is an error, never an empty config;
//! - the new content goes to a unique temp file and replaces the old one by rename;
//! - if the file changed between our read and the rename, the edit is redone.

use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
    time::Duration,
};

use serde_json::{Map, Value};
use toml_edit::DocumentMut;

const MAX_ATTEMPTS: usize = 5;
const RETRY_DELAY: Duration = Duration::from_millis(100);

static WRITE_LOCK: Mutex<()> = Mutex::new(());
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// `None` means the file does not exist. Any other failure is an error.
fn read_existing(path: &Path) -> Result<Option<String>, String> {
    let read = || match fs::read_to_string(path) {
        Ok(content) => Ok(Some(content)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("cannot read {}: {err}", path.display())),
    };

    let content = read()?;
    // Zero bytes usually means another process truncated the file and is about to
    // write it. Give it a moment before accepting that the file really is empty.
    if content.as_deref().is_some_and(|text| text.trim().is_empty()) {
        std::thread::sleep(RETRY_DELAY);
        return read();
    }
    Ok(content)
}

fn parse_json(path: &Path, content: Option<&str>) -> Result<Map<String, Value>, String> {
    let text = content.unwrap_or("").trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str(text) {
        Ok(Value::Object(root)) => Ok(root),
        Ok(_) => Err(format!("{} is not a JSON object", path.display())),
        Err(err) => Err(format!("{} is not valid JSON: {err}", path.display())),
    }
}

fn parse_toml(path: &Path, content: Option<&str>) -> Result<DocumentMut, String> {
    content
        .unwrap_or("")
        .trim_start_matches('\u{feff}')
        .parse::<DocumentMut>()
        .map_err(|err| format!("{} is not valid TOML: {err}", path.display()))
}

pub fn read_json(path: &Path) -> Result<Map<String, Value>, String> {
    parse_json(path, read_existing(path)?.as_deref())
}

pub fn read_toml(path: &Path) -> Result<DocumentMut, String> {
    parse_toml(path, read_existing(path)?.as_deref())
}

/// Applies `edit` to the JSON object in `path`. `edit` returns whether it changed
/// anything; without a change the file is not touched. Returns the same flag.
pub fn edit_json(
    path: &Path,
    edit: impl Fn(&mut Map<String, Value>) -> Result<bool, String>,
) -> Result<bool, String> {
    edit_text(path, |content| {
        let mut root = parse_json(path, content)?;
        if !edit(&mut root)? {
            return Ok(None);
        }
        let mut output = serde_json::to_string_pretty(&root)
            .map_err(|err| format!("cannot serialize {}: {err}", path.display()))?;
        if content.is_some_and(|text| text.ends_with('\n')) {
            output.push('\n');
        }
        Ok(Some(output))
    })
}

/// Same contract as [`edit_json`]. Comments and formatting are preserved.
pub fn edit_toml(
    path: &Path,
    edit: impl Fn(&mut DocumentMut) -> Result<bool, String>,
) -> Result<bool, String> {
    edit_text(path, |content| {
        let mut document = parse_toml(path, content)?;
        Ok(edit(&mut document)?.then(|| document.to_string()))
    })
}

fn edit_text(
    path: &Path,
    edit: impl Fn(Option<&str>) -> Result<Option<String>, String>,
) -> Result<bool, String> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    // Follow symlinks: renaming over a link would replace it with a plain file.
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());

    for _ in 0..MAX_ATTEMPTS {
        let before = read_existing(&target)?;
        let Some(after) = edit(before.as_deref())? else {
            return Ok(false);
        };
        if replace_if_unchanged(&target, before.as_deref(), &after)? {
            return Ok(true);
        }
        std::thread::sleep(RETRY_DELAY);
    }
    Err(format!(
        "{} kept changing while it was being updated",
        path.display()
    ))
}

/// Returns `false` when the file no longer holds `before`, or is briefly locked.
fn replace_if_unchanged(path: &Path, before: Option<&str>, after: &str) -> Result<bool, String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", path.display()))?;
    fs::create_dir_all(parent)
        .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;

    let temp = TempFile::create(path, after)
        .map_err(|err| format!("cannot write a temp file next to {}: {err}", path.display()))?;

    if read_existing(path)?.as_deref() != before {
        return Ok(false);
    }
    match fs::rename(&temp.0, path) {
        Ok(()) => Ok(true),
        // Windows refuses the rename while another process holds the file open.
        Err(err) if err.kind() == ErrorKind::PermissionDenied => Ok(false),
        Err(err) => Err(format!("cannot replace {}: {err}", path.display())),
    }
}

/// Removed on drop. After a successful rename there is nothing left to remove.
struct TempFile(PathBuf);

impl TempFile {
    fn create(target: &Path, content: &str) -> std::io::Result<Self> {
        let name = target.file_name().unwrap_or_default().to_string_lossy();
        let temp = Self(target.with_file_name(format!(
            ".{name}.codebar-{}-{}.tmp",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        )));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp.0)?;
        // `.claude.json` is private to the user, so keep the original mode.
        if let Ok(metadata) = fs::metadata(target) {
            fs::set_permissions(&temp.0, metadata.permissions())?;
        }
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        Ok(temp)
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A unique directory under the system temp dir, removed on drop.
    pub(crate) struct TestDir(pub PathBuf);

    impl TestDir {
        pub(crate) fn new(label: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "codebar-test-{label}-{}-{}",
                std::process::id(),
                TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn set_flag(root: &mut Map<String, Value>) -> Result<bool, String> {
        root.insert("flag".into(), Value::Bool(true));
        Ok(true)
    }

    #[test]
    fn malformed_json_is_left_untouched() {
        let dir = TestDir::new("bad-json");
        let path = dir.0.join("settings.json");
        for content in ["{\"a\": 1", "[1, 2]", "// comment\n{}"] {
            fs::write(&path, content).unwrap();
            assert!(edit_json(&path, set_flag).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), content);
        }
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1, "temp file left behind");
    }

    #[test]
    fn malformed_toml_and_invalid_utf8_are_left_untouched() {
        let dir = TestDir::new("bad-toml");
        let path = dir.0.join("config.toml");
        fs::write(&path, "model = \n").unwrap();
        assert!(edit_toml(&path, |_| Ok(true)).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "model = \n");

        fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        assert!(edit_toml(&path, |_| Ok(true)).is_err());
        assert_eq!(fs::read(&path).unwrap(), [0xff, 0xfe, 0x00]);
    }

    #[test]
    fn unknown_json_keys_and_their_order_survive() {
        let dir = TestDir::new("order");
        let path = dir.0.join("settings.json");
        fs::write(&path, "{\"zeta\":{\"b\":1,\"a\":2.5},\"alpha\":[null]}\n").unwrap();
        assert_eq!(edit_json(&path, set_flag), Ok(true));
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.ends_with("}\n"));
        let root: Map<String, Value> = serde_json::from_str(&text).unwrap();
        assert_eq!(root.keys().collect::<Vec<_>>(), ["zeta", "alpha", "flag"]);
        assert_eq!(root["zeta"], serde_json::json!({"b": 1, "a": 2.5}));
    }

    #[test]
    fn no_change_means_no_write() {
        let dir = TestDir::new("noop");
        let missing = dir.0.join("missing.json");
        assert_eq!(edit_json(&missing, |_| Ok(false)), Ok(false));
        assert!(!missing.exists());

        let path = dir.0.join("compact.json");
        fs::write(&path, "{\"a\":1}").unwrap();
        assert_eq!(edit_json(&path, |_| Ok(false)), Ok(false));
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"a\":1}");
    }

    #[test]
    fn a_concurrent_write_is_not_lost() {
        let dir = TestDir::new("race");
        let path = dir.0.join("settings.json");
        fs::write(&path, "{\"a\":1}").unwrap();
        let interfered = std::cell::Cell::new(false);
        let result = edit_json(&path, |root| {
            if !interfered.replace(true) {
                fs::write(&path, "{\"a\":1,\"theirs\":2}").unwrap();
            }
            set_flag(root)
        });
        assert_eq!(result, Ok(true));
        let root = read_json(&path).unwrap();
        assert_eq!(root["theirs"], 2);
        assert_eq!(root["flag"], true);
    }
}
