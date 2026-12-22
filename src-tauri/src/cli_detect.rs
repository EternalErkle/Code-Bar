use std::{
    collections::HashMap,
    process::{Command, Stdio},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

#[cfg(windows)]
use std::path::{Path, PathBuf};

use crate::util::background_command;

// ── 路径解析缓存 ──────────────────────────────────────────────────
/// 未命中结果的缓存时长。命中的路径永久缓存；未命中只短暂缓存，
/// 这样用户在应用内安装完 CLI 后 check_cli 不必重启进程就能转为可用。
const MISS_TTL: Duration = Duration::from_secs(10);

struct CachedCommandPath {
    path: Option<String>,
    resolved_at: Instant,
}

/// 进程级缓存：命令名 → 完整路径（None 表示找不到，避免重复触发耗时 shell_which）
static CMD_PATH_CACHE: OnceLock<Mutex<HashMap<String, CachedCommandPath>>> = OnceLock::new();

fn cmd_path_cache() -> &'static Mutex<HashMap<String, CachedCommandPath>> {
    CMD_PATH_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 解析命令的完整路径，兼容各种版本管理器（nvm/mise/fnm/volta/asdf/pyenv 等）。
///
/// 策略（按优先级）：
///   0. 命中缓存 → 立即返回（O(1)）
///   1. 已是完整路径 → 直接返回
///   2. 扫进程 PATH（最快，适用于系统工具和 Homebrew）
///   3. 让 shell source 配置文件后执行 which（覆盖 nvm/mise 等，3s 超时）
///   4. 静态扫描常见版本管理器目录（shell 失败时的无进程兜底）
pub fn resolve_command_path(command: &str) -> String {
    // 已是完整路径，跳过缓存直接返回
    if is_direct_command_path(command) {
        return command.to_string();
    }

    // 命中缓存（未命中结果只在 MISS_TTL 内复用）
    {
        let cache = cmd_path_cache().lock().unwrap();
        if let Some(cached) = cache.get(command) {
            match &cached.path {
                Some(path) => return path.clone(),
                None if cached.resolved_at.elapsed() < MISS_TTL => return command.to_string(),
                None => {}
            }
        }
    }

    let result = scan_path_env(command)
        .or_else(|| {
            let p = shell_which(command)?;
            eprintln!("[resolve] shell-which: {command} -> {p}");
            Some(p)
        })
        .or_else(|| {
            let p = static_venv_scan(command)?;
            eprintln!("[resolve] static-scan: {command} -> {p}");
            Some(p)
        })
        .map(normalize_windows_command_path);

    // 写入缓存（None 也写入，但带 MISS_TTL 过期，避免永久把已安装的 CLI 判成缺失）
    {
        let mut cache = cmd_path_cache().lock().unwrap();
        cache.insert(
            command.to_string(),
            CachedCommandPath {
                path: result.clone(),
                resolved_at: Instant::now(),
            },
        );
    }

    result.unwrap_or_else(|| normalize_windows_command_path(command.to_string()))
}

fn is_direct_command_path(command: &str) -> bool {
    #[cfg(windows)]
    {
        Path::new(command).is_absolute() || command.contains('\\') || command.contains('/')
    }

    #[cfg(not(windows))]
    {
        command.contains('/')
    }
}

fn normalize_windows_command_path(command: String) -> String {
    #[cfg(windows)]
    {
        let path = PathBuf::from(&command);
        if let Some(ext) = path.extension().and_then(|s| s.to_str()) {
            if ext.eq_ignore_ascii_case("ps1") {
                for sibling_ext in ["cmd", "bat", "exe", "com"] {
                    let sibling = path.with_extension(sibling_ext);
                    if sibling.exists() {
                        return sibling.to_string_lossy().to_string();
                    }
                }
            }
            return command;
        }

        for ext in ["cmd", "bat", "exe", "com"] {
            let candidate = PathBuf::from(format!("{command}.{ext}"));
            if candidate.exists() {
                return candidate.to_string_lossy().to_string();
            }
        }

        command
    }

    #[cfg(not(windows))]
    {
        command
    }
}

#[cfg(windows)]
fn windows_candidates(command: &str) -> Vec<String> {
    if Path::new(command).extension().is_some() {
        return vec![command.to_string()];
    }

    let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
    let mut candidates = Vec::new();
    for ext in pathext.split(';').filter(|s| !s.is_empty()) {
        candidates.push(format!("{command}{ext}"));
        candidates.push(format!("{command}{}", ext.to_ascii_lowercase()));
    }
    candidates.push(command.to_string());
    candidates.dedup();
    candidates
}

/// 扫进程 PATH，找到可执行文件返回完整路径
fn scan_path_env(command: &str) -> Option<String> {
    let path_var = std::env::var("PATH").ok()?;
    let sep = if cfg!(windows) { ';' } else { ':' };
    for dir in path_var.split(sep).filter(|s| !s.is_empty()) {
        #[cfg(windows)]
        let candidates = windows_candidates(command);
        #[cfg(not(windows))]
        let candidates = vec![command.to_string()];

        for candidate in candidates {
            let full = std::path::PathBuf::from(dir).join(&candidate);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(meta) = std::fs::metadata(&full) {
                    if meta.permissions().mode() & 0o111 != 0 {
                        return Some(full.to_string_lossy().to_string());
                    }
                }
            }
            #[cfg(not(unix))]
            if full.exists() {
                return Some(full.to_string_lossy().to_string());
            }
        }
    }
    None
}

/// 探测子进程的最长等待时间
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// Runs a probe and returns its stdout. A probe that exceeds `timeout` is killed.
fn probe_stdout(command: &mut Command, timeout: Duration) -> Option<String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    let deadline = Instant::now() + timeout;
    while let Ok(None) = child.try_wait() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            eprintln!("[resolve] probe timed out: {:?}", command.get_program());
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let output = child.wait_with_output().ok()?;
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(windows)]
fn shell_which(command: &str) -> Option<String> {
    // The name goes through the environment, so it is never parsed as script.
    let script = "Get-Command -Name $env:CODE_BAR_PROBE -ErrorAction SilentlyContinue \
        | Select-Object -First 1 -ExpandProperty Source";
    let stdout = probe_stdout(
        background_command("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("CODE_BAR_PROBE", command),
        PROBE_TIMEOUT,
    )?;
    let resolved = stdout.trim();
    (!resolved.is_empty() && Path::new(resolved).exists()).then(|| resolved.to_string())
}

/// 通过用户 shell source 完整配置文件后执行 which（3s 超时）
#[cfg(not(windows))]
fn shell_which(command: &str) -> Option<String> {
    let script = format!(
        r#"export TERM=dumb
[ -f "$HOME/.zshenv" ] && source "$HOME/.zshenv" 2>/dev/null
[ -f "$HOME/.zprofile" ] && source "$HOME/.zprofile" 2>/dev/null
[ -f "$HOME/.zshrc" ] && source "$HOME/.zshrc" 2>/dev/null
[ -f "$HOME/.bashrc" ] && source "$HOME/.bashrc" 2>/dev/null
[ -f "$HOME/.bash_profile" ] && source "$HOME/.bash_profile" 2>/dev/null
which {command} 2>/dev/null | head -1"#
    );

    let candidates = {
        let mut v = vec![];
        if let Ok(s) = std::env::var("SHELL") {
            v.push(s);
        }
        v.push("/bin/zsh".to_string());
        v.push("/bin/bash".to_string());
        v
    };

    for shell in &candidates {
        if !std::path::Path::new(shell.as_str()).exists() {
            continue;
        }
        let Some(stdout) = probe_stdout(
            background_command(shell).args(["-c", &script]),
            PROBE_TIMEOUT,
        ) else {
            continue;
        };
        let found = stdout
            .lines()
            .map(str::trim)
            .find(|line| line.contains('/'))
            .filter(|path| std::path::Path::new(path).exists());
        if let Some(path) = found {
            return Some(path.to_string());
        }
    }
    None
}

/// 静态扫描常见版本管理器安装目录（nvm/fnm/volta/mise/asdf/pyenv/rbenv/cargo/go）
fn static_venv_scan(command: &str) -> Option<String> {
    #[cfg(windows)]
    {
        let home = crate::util::home_dir()?;
        let dirs = [
            home.join("AppData\\Roaming\\npm"),
            home.join("scoop\\shims"),
            home.join(".cargo\\bin"),
        ];
        for dir in dirs {
            for candidate in windows_candidates(command) {
                let full = dir.join(&candidate);
                if full.exists() {
                    return Some(full.to_string_lossy().to_string());
                }
            }
        }
        return None;
    }

    #[cfg(not(windows))]
    {
        let home = std::path::PathBuf::from(std::env::var("HOME").ok()?);

        let mut dirs: Vec<std::path::PathBuf> = vec![
            "/usr/local/bin".into(),
            "/opt/homebrew/bin".into(),
            "/opt/homebrew/sbin".into(),
        ];

        // nvm: ~/.nvm/versions/node/vX.Y.Z/bin/
        let nvm_root = home.join(".nvm/versions/node");
        if let Ok(entries) = std::fs::read_dir(&nvm_root) {
            let mut versions: Vec<_> = entries
                .filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .collect();
            versions.sort_by_key(|e| std::cmp::Reverse(e.file_name()));
            for entry in &versions {
                dirs.push(entry.path().join("bin"));
            }
        }

        // fnm: ~/.local/share/fnm/node-versions/vX/installation/bin/
        let fnm_root = home.join(".local/share/fnm/node-versions");
        if let Ok(entries) = std::fs::read_dir(&fnm_root) {
            let mut versions: Vec<_> = entries
                .filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .collect();
            versions.sort_by_key(|e| std::cmp::Reverse(e.file_name()));
            for entry in &versions {
                dirs.push(entry.path().join("installation/bin"));
            }
        }

        dirs.extend([
            home.join(".volta/bin"),
            home.join(".local/share/mise/shims"),
            home.join(".asdf/shims"),
            home.join(".pyenv/shims"),
            home.join(".pyenv/bin"),
            home.join(".rbenv/shims"),
            home.join(".rbenv/bin"),
            home.join(".cargo/bin"),
            home.join("go/bin"),
        ]);

        for dir in &dirs {
            let full = dir.join(command);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(meta) = std::fs::metadata(&full) {
                    if meta.permissions().mode() & 0o111 != 0 {
                        return Some(full.to_string_lossy().to_string());
                    }
                }
            }
            #[cfg(not(unix))]
            if full.exists() {
                return Some(full.to_string_lossy().to_string());
            }
        }

        None
    }
}

// ── Tauri Commands ────────────────────────────────────────────────

/// 检测指定 CLI 是否可用（返回 true 表示找到了完整路径）
#[tauri::command]
pub async fn check_cli(command: String) -> bool {
    let resolved = resolve_command_path(&command);
    std::path::Path::new(&resolved).exists()
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn a_hanging_probe_is_killed() {
        let started = Instant::now();
        let result = probe_stdout(
            background_command("ping.exe").args(["-n", "30", "127.0.0.1"]),
            Duration::from_millis(300),
        );
        assert_eq!(result, None);
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn probe_output_is_returned() {
        let result = probe_stdout(
            background_command("cmd.exe").args(["/d", "/c", "echo found"]),
            Duration::from_secs(10),
        );
        assert_eq!(result.as_deref().map(str::trim), Some("found"));
    }
}
