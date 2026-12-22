use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Command,
};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x08000000;

pub fn configure_background_command(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        command.creation_flags(CREATE_NO_WINDOW);
    }

    // 读取类 git 命令默认会获取 index.lock（刷新 stat 缓存）。
    // 这会被 git watcher 当成一次文件变更，从而触发新的刷新 → 无限自激循环。
    // GIT_OPTIONAL_LOCKS=0 让 git 跳过这些可选写入。对非 git 命令无副作用。
    command.env("GIT_OPTIONAL_LOCKS", "0");

    command
}

pub fn background_command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    configure_background_command(&mut command);
    command
}

pub fn home_dir() -> Option<PathBuf> {
    if let Ok(home) = std::env::var("HOME") {
        if !home.trim().is_empty() {
            return Some(PathBuf::from(home));
        }
    }

    #[cfg(windows)]
    {
        if let Ok(profile) = std::env::var("USERPROFILE") {
            if !profile.trim().is_empty() {
                return Some(PathBuf::from(profile));
            }
        }

        let drive = std::env::var("HOMEDRIVE").ok();
        let path = std::env::var("HOMEPATH").ok();
        if let (Some(drive), Some(path)) = (drive, path) {
            let combined = format!("{drive}{path}");
            if !combined.trim().is_empty() {
                return Some(PathBuf::from(combined));
            }
        }
    }

    None
}

/// 将任意字符串转换为安全的文件名片段：仅保留 [A-Za-z0-9-_]，其余替换为 '_'。
/// session id / ui-state key 等被拼进文件名的值都必须先经过这里，避免路径穿越。
pub fn sanitize_fs_component(value: &str) -> String {
    value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

pub fn codebar_tmp_dir() -> PathBuf {
    let base = home_dir().unwrap_or_else(std::env::temp_dir);
    let dir = base.join(".codebar").join("tmp");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

#[cfg(unix)]
pub fn codebar_runtime_dir() -> PathBuf {
    let base = home_dir().unwrap_or_else(std::env::temp_dir);
    let dir = base.join(".codebar").join("run");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

#[cfg(unix)]
pub fn hook_socket_path(file_name: &str) -> String {
    let scoped_name = if cfg!(debug_assertions) {
        if let Some(stripped) = file_name.strip_suffix(".sock") {
            format!("{stripped}-dev.sock")
        } else {
            format!("{file_name}-dev")
        }
    } else {
        file_name.to_string()
    };

    codebar_runtime_dir()
        .join(scoped_name)
        .to_string_lossy()
        .to_string()
}

/// 解析 npm / pnpm 生成的 .cmd shim，返回它真正启动的文件（脚本或原生 .exe）。
///
/// 只看带 `%*` 的行，即真正转发参数的那一行；同一行里 node.exe 是解释器，跳过。
#[cfg(any(windows, test))]
fn extract_target_from_cmd_shim(content: &str) -> Option<String> {
    for line in content.lines().filter(|line| line.contains("%*")) {
        for quoted in line.split('"').skip(1).step_by(2) {
            let Some(rel) = quoted
                .strip_prefix("%dp0%\\")
                .or_else(|| quoted.strip_prefix("%~dp0\\"))
                .or_else(|| quoted.strip_prefix("%~dp0"))
            else {
                continue;
            };
            let rel = rel.replace('\\', "/");
            let lower = rel.to_ascii_lowercase();
            let is_target = [".js", ".cjs", ".mjs", ".exe"]
                .iter()
                .any(|ext| lower.ends_with(ext));
            if is_target && lower.rsplit('/').next() != Some("node.exe") {
                return Some(rel);
            }
        }
    }
    None
}

/// 把 .cmd / .bat shim 还原成它启动的程序，避免参数经过 cmd.exe。
/// 无法识别时原样返回，由调用方决定如何处理批处理文件。
pub fn resolve_windows_pty_command(command: &str, args: &[String]) -> (String, Vec<String>) {
    #[cfg(windows)]
    {
        let path = PathBuf::from(command);
        let is_batch = path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"));
        let target = is_batch
            .then(|| std::fs::read_to_string(&path).ok())
            .flatten()
            .and_then(|content| extract_target_from_cmd_shim(&content))
            .and_then(|rel| Some(path.parent()?.join(rel)))
            .filter(|target| target.exists());

        if let Some(target) = target {
            let target_str = target.to_string_lossy().to_string();
            if target_str.to_ascii_lowercase().ends_with(".exe") {
                return (target_str, args.to_vec());
            }
            let node = path
                .parent()
                .map(|dir| dir.join("node.exe"))
                .filter(|node| node.exists())
                .unwrap_or_else(|| PathBuf::from(crate::cli_detect::resolve_command_path("node")));
            if node.exists() {
                let mut launch_args = Vec::with_capacity(args.len() + 1);
                launch_args.push(target_str);
                launch_args.extend(args.iter().cloned());
                return (node.to_string_lossy().to_string(), launch_args);
            }
        }
    }

    (command.to_string(), args.to_vec())
}

/// 展开路径中的 `~` 前缀为用户 HOME 目录
pub fn expand_path(path: &str) -> String {
    if path == "~" {
        return home_dir()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| path.to_string());
    }

    if path.starts_with("~/") || path.starts_with("~\\") {
        if let Some(home) = home_dir() {
            return home.join(&path[2..]).to_string_lossy().to_string();
        }
    }

    path.to_string()
}

pub fn normalize_expanded_path(path: &str) -> String {
    let mut normalized = expand_path(path).trim().replace('\\', "/");
    if normalized == "/" {
        return "/".to_string();
    }

    loop {
        if !normalized.ends_with('/') {
            break;
        }

        #[cfg(windows)]
        if normalized.len() == 3 && normalized.as_bytes()[1] == b':' {
            break;
        }

        if normalized.len() <= 1 {
            break;
        }

        normalized.pop();
    }

    #[cfg(windows)]
    normalized.make_ascii_lowercase();

    normalized
}

fn provider_storage_spec(runner_type: &str) -> Option<(&'static str, &'static str)> {
    match runner_type {
        "claude-code" => Some((".claude", "CLAUDE_CONFIG_DIR")),
        "codex" => Some((".codex", "CODEX_HOME")),
        _ => None,
    }
}

/// The directory the CLI itself uses: its own environment variable if set,
/// otherwise a hidden directory in the user's home.
///
/// Deliberately independent of where the CLI is installed. Searching the parents of
/// the executable picks up unrelated directories such as `C:\.claude`.
fn provider_dir(
    hidden_dir_name: &str,
    env_override: Option<&str>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    match env_override.map(str::trim).filter(|value| !value.is_empty()) {
        Some(value) => Some(PathBuf::from(expand_path(value))),
        None => home.map(|home| home.join(hidden_dir_name)),
    }
}

pub fn resolve_provider_dir(runner_type: &str) -> Option<PathBuf> {
    let (hidden_dir_name, env_var) = provider_storage_spec(runner_type)?;
    provider_dir(
        hidden_dir_name,
        std::env::var(env_var).ok().as_deref(),
        home_dir().as_deref(),
    )
}

pub fn resolve_provider_file_path(runner_type: &str, relative_path: &str) -> Option<PathBuf> {
    resolve_provider_dir(runner_type).map(|dir| dir.join(relative_path))
}

/// `.claude.json` sits next to `~/.claude`, but inside CLAUDE_CONFIG_DIR when that is set.
pub fn claude_state_file_path() -> Option<PathBuf> {
    match std::env::var("CLAUDE_CONFIG_DIR") {
        Ok(value) if !value.trim().is_empty() => {
            Some(PathBuf::from(expand_path(value.trim())).join(".claude.json"))
        }
        _ => home_dir().map(|home| home.join(".claude.json")),
    }
}

fn legacy_dirs_near_cli(cli_path: &Path, hidden_dir_name: &str) -> Vec<PathBuf> {
    [Some(cli_path.to_path_buf()), std::fs::canonicalize(cli_path).ok()]
        .into_iter()
        .flatten()
        .flat_map(|source| {
            source
                .ancestors()
                .skip(1)
                .take(6)
                .map(|dir| dir.join(hidden_dir_name))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Existing directories that older versions may have written hooks to instead of
/// [`resolve_provider_dir`]. Only used to clean up those entries.
pub fn legacy_provider_dirs(runner_type: &str) -> Vec<PathBuf> {
    let Some((hidden_dir_name, _)) = provider_storage_spec(runner_type) else {
        return Vec::new();
    };
    let plain_name = hidden_dir_name.trim_start_matches('.');

    let mut candidates = legacy_dirs_near_cli(
        Path::new(&find_cli_path(runner_type, "")),
        hidden_dir_name,
    );
    if runner_type == "claude-code" {
        candidates.extend(std::env::var("CLAUDE_HOME").ok().map(PathBuf::from));
    }
    for env_var in ["XDG_CONFIG_HOME", "XDG_DATA_HOME"] {
        candidates.extend(
            std::env::var(env_var)
                .ok()
                .map(|dir| PathBuf::from(dir).join(plain_name)),
        );
    }
    if let Some(home) = home_dir() {
        candidates.push(home.join(".config").join(plain_name));
        candidates.push(home.join(".local/share").join(plain_name));
        candidates.push(home.join(hidden_dir_name));
    }

    let current = resolve_provider_dir(runner_type).and_then(|dir| dir.canonicalize().ok());
    let mut dirs: Vec<PathBuf> = Vec::new();
    for candidate in candidates {
        if !candidate.is_absolute() {
            continue;
        }
        let Ok(dir) = candidate.canonicalize() else {
            continue;
        };
        if Some(&dir) != current.as_ref() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// 根据 runner_type 查找 CLI 可执行文件路径
pub fn find_cli_path(runner_type: &str, custom_path: &str) -> String {
    if !custom_path.is_empty() {
        return crate::cli_detect::resolve_command_path(custom_path);
    }
    let bin_name = match runner_type {
        "claude-code" => "claude",
        "codex" => "codex",
        _ => return custom_path.to_string(),
    };
    crate::cli_detect::resolve_command_path(bin_name)
}

#[cfg(test)]
mod shim_tests {
    use super::extract_target_from_cmd_shim;

    #[test]
    fn finds_native_and_script_targets() {
        let native = "@ECHO off\r\nSET dp0=%~dp0\r\n\"%dp0%\\node_modules\\@anthropic-ai\\claude-code\\bin\\claude.exe\"   %*\r\n";
        assert_eq!(
            extract_target_from_cmd_shim(native).as_deref(),
            Some("node_modules/@anthropic-ai/claude-code/bin/claude.exe")
        );

        let npm = "IF EXIST \"%dp0%\\node.exe\" (\r\n  SET \"_prog=%dp0%\\node.exe\"\r\n)\r\nendLocal & \"%_prog%\"  \"%dp0%\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n";
        assert_eq!(
            extract_target_from_cmd_shim(npm).as_deref(),
            Some("node_modules/@openai/codex/bin/codex.js")
        );

        let pnpm = "@IF EXIST \"%~dp0\\node.exe\" (\r\n  \"%~dp0\\node.exe\"  \"%~dp0\\..\\pkg\\cli.js\" %*\r\n)";
        assert_eq!(
            extract_target_from_cmd_shim(pnpm).as_deref(),
            Some("../pkg/cli.js")
        );
        assert_eq!(extract_target_from_cmd_shim("@echo off\r\necho %*"), None);
    }
}

#[cfg(test)]
mod provider_dir_tests {
    use super::*;
    use crate::config_file::tests::TestDir;

    /// The CLI lives in `<root>/nvm4w/nodejs`, a stray `.claude` sits in the drive
    /// root, and the real one is in the user's home. The stray one used to win.
    #[test]
    fn a_config_dir_above_the_cli_does_not_shadow_the_home_dir() {
        let root = TestDir::new("provider-dir");
        let home = root.0.join("Users").join("me");
        let cli = root.0.join("nvm4w").join("nodejs").join("claude.CMD");
        std::fs::create_dir_all(cli.parent().unwrap()).unwrap();
        std::fs::write(&cli, "").unwrap();
        std::fs::create_dir_all(root.0.join(".claude")).unwrap();
        std::fs::create_dir_all(home.join(".claude")).unwrap();

        assert_eq!(
            provider_dir(".claude", None, Some(&home)),
            Some(home.join(".claude"))
        );
        // The stray directory is still found for cleaning up old entries.
        assert!(legacy_dirs_near_cli(&cli, ".claude").contains(&root.0.join(".claude")));
    }

    #[test]
    fn environment_override_wins_and_blank_is_ignored() {
        let home = Path::new("/home/me");
        assert_eq!(
            provider_dir(".codex", Some(" /data/codex "), Some(home)),
            Some(PathBuf::from("/data/codex"))
        );
        assert_eq!(
            provider_dir(".codex", Some("  "), Some(home)),
            Some(home.join(".codex"))
        );
        assert_eq!(provider_dir(".codex", None, None), None);
    }
}
