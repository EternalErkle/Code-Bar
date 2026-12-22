use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;
use serde_json::{Map, Value};
use tauri::Manager;

use crate::config_file::{edit_json, edit_toml, read_json, read_toml};
use crate::provider_sessions::{conversation_id, emit_provider_session_bound};
use crate::session_lifecycle::{
    emit_session_status, resolve_session, ConversationEvent, ConversationPhase, HookSource,
    SessionRoutingHint, SessionStatusChange, WaitingReason,
};
use crate::util::{legacy_provider_dirs, resolve_provider_dir};

/// Tells the bridge where this running instance listens. Overrides the address in the
/// CLI config, which is shared between builds and may belong to another instance.
pub const HOOK_ADDRESS_ENV: &str = "CODE_BAR_HOOK_ADDRESS";

#[derive(Debug, Clone)]
struct HookCommandSpec {
    event_name: &'static str,
    matcher: Option<&'static str>,
    command: String,
    /// 存在时切换到 exec 形式：command 作为可执行文件直接启动，不经过任何 shell。
    /// 此时 `shell` 字段会被 CLI 忽略，必须保持为 None。
    args: Option<Vec<String>>,
    shell: Option<&'static str>,
    timeout: Option<u64>,
    /// 写出 `"async": true`，让 hook 不阻塞 CLI 的这一轮对话。
    ///
    /// 这个桥接脚本是单向的：读 stdin、转发到本地端口，不向 CLI 返回任何决策。
    /// 同步执行时，每次事件都要等解释器冷启动完成，那段时间 CLI 一直在等。
    /// 仅用于 Claude Code：Codex 的 hooks 配置是否支持该字段未经确认。
    run_async: bool,
}

#[cfg(unix)]
fn hook_bridge_command(source: HookSource) -> Result<String, String> {
    let source_name = source.label();
    let socket_path = source.configured_socket_path();
    Ok(format!(
        "/usr/bin/python3 -c 'import json, os, socket, sys; payload=json.load(sys.stdin); sid=os.environ.get(\"CODE_BAR_SESSION_ID\"); runner=os.environ.get(\"CODE_BAR_RUNNER_TYPE\"); tok=os.environ.get(\"CODE_BAR_HOOK_TOKEN\"); payload[\"code_bar_source\"]=\"{source_name}\"; payload[\"code_bar_session_id\"]=sid if sid else payload.get(\"code_bar_session_id\"); payload[\"code_bar_runner_type\"]=runner if runner else payload.get(\"code_bar_runner_type\"); payload[\"code_bar_hook_token\"]=tok if tok else \"\"; sock=socket.socket(socket.AF_UNIX, socket.SOCK_STREAM); sock.connect(os.environ.get(\"CODE_BAR_HOOK_ADDRESS\") or \"{socket_path}\"); sock.sendall(json.dumps(payload).encode(\"utf-8\")); sock.close()' >/dev/null 2>&1 || true"
    ))
}

#[cfg(not(unix))]
const WINDOWS_POWERSHELL: &str = r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe";

#[cfg(not(unix))]
const WINDOWS_BRIDGE_SCRIPT: &str = r#"param(
  [Parameter(Mandatory = $true)][string]$Source,
  [Parameter(Mandatory = $true)][int]$Port,
  [Parameter(ValueFromRemainingArguments = $true)][string[]]$PayloadArgs
)

$ErrorActionPreference = 'Stop'
[Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)

try {
  $raw = [Console]::In.ReadToEnd()
  if ([string]::IsNullOrWhiteSpace($raw) -and $PayloadArgs.Count -gt 0) {
    $raw = $PayloadArgs -join ' '
  }
  if ([string]::IsNullOrWhiteSpace($raw)) {
    exit 0
  }

  $payload = $raw | ConvertFrom-Json
  if (-not $payload) {
    exit 0
  }

  if ($env:CODE_BAR_SESSION_ID) {
    $payload | Add-Member -NotePropertyName code_bar_session_id -NotePropertyValue $env:CODE_BAR_SESSION_ID -Force
  }
  if ($env:CODE_BAR_RUNNER_TYPE) {
    $payload | Add-Member -NotePropertyName code_bar_runner_type -NotePropertyValue $env:CODE_BAR_RUNNER_TYPE -Force
  }
  if ($env:CODE_BAR_HOOK_TOKEN) {
    $payload | Add-Member -NotePropertyName code_bar_hook_token -NotePropertyValue $env:CODE_BAR_HOOK_TOKEN -Force
  }
  if ($env:CODE_BAR_HOOK_ADDRESS) {
    $Port = [int]$env:CODE_BAR_HOOK_ADDRESS
  }
  $payload | Add-Member -NotePropertyName code_bar_source -NotePropertyValue $Source -Force

  $json = $payload | ConvertTo-Json -Depth 32 -Compress
  $client = [System.Net.Sockets.TcpClient]::new()
  $client.Connect([System.Net.IPAddress]::Loopback, $Port)

  try {
    $stream = $client.GetStream()
    $bytes = [System.Text.Encoding]::UTF8.GetBytes($json)
    $stream.Write($bytes, 0, $bytes.Length)
    $stream.Flush()
  } finally {
    if ($stream) {
      $stream.Dispose()
    }
    $client.Dispose()
  }
} catch {
  try {
    $logPath = Join-Path (Split-Path -Parent $PSCommandPath) 'bridge-error.log'
    $stamp = Get-Date -Format 'yyyy-MM-dd HH:mm:ss.fff'
    Add-Content -LiteralPath $logPath -Value "$stamp [$Source] $($_.Exception.Message)" -Encoding utf8
  } catch {
  }
  exit 0
}
"#;

#[cfg(not(unix))]
fn windows_hook_dir() -> Result<PathBuf, String> {
    let home = crate::util::home_dir().ok_or("the home directory is not known")?;
    Ok(home.join(".codebar").join("hooks"))
}

#[cfg(not(unix))]
fn windows_bridge_script_path() -> Result<PathBuf, String> {
    Ok(windows_hook_dir()?.join("hook-bridge.ps1"))
}

#[cfg(not(unix))]
fn windows_bridge_node_script_path() -> Result<PathBuf, String> {
    Ok(windows_hook_dir()?.join("hook-bridge.js"))
}

/// Node 版桥接脚本，与 PowerShell 版行为一致。
///
/// Windows 上每次 hook 事件都要冷启动一次解释器。实测同一台机器上，
/// PowerShell 版约 256ms/次，Node 版约 93ms/次。
/// claude / codex 本身就是 Node 程序，所以 node 一定存在。
#[cfg(not(unix))]
const WINDOWS_BRIDGE_NODE_SCRIPT: &str = r##""use strict";
// Code Bar hook bridge：读取 hook 负载，注入会话标识后转发到本地端口。
const net = require("net");

const source = process.argv[2] || "";
const port = Number(process.env.CODE_BAR_HOOK_ADDRESS || process.argv[3] || 0);
const payloadArgs = process.argv.slice(4);

function send(raw) {
  if (!raw || !raw.trim()) process.exit(0);

  let payload;
  try {
    payload = JSON.parse(raw);
  } catch (e) {
    process.exit(0);
  }
  if (!payload || typeof payload !== "object") process.exit(0);

  if (process.env.CODE_BAR_SESSION_ID) {
    payload.code_bar_session_id = process.env.CODE_BAR_SESSION_ID;
  }
  if (process.env.CODE_BAR_RUNNER_TYPE) {
    payload.code_bar_runner_type = process.env.CODE_BAR_RUNNER_TYPE;
  }
  // 鉴权令牌必须转发，否则监听端会拒绝该请求（fail closed），
  // 会话绑定事件丢失，下次进入会话时无法 resume。
  if (process.env.CODE_BAR_HOOK_TOKEN) {
    payload.code_bar_hook_token = process.env.CODE_BAR_HOOK_TOKEN;
  }
  payload.code_bar_source = source;
  // 启动本脚本的就是 CLI 进程，用它区分会话自身的 CLI 与其内部嵌套启动的 CLI。
  payload.code_bar_cli_pid = process.ppid;

  const socket = net.connect(port, "127.0.0.1", function () {
    socket.end(JSON.stringify(payload));
  });
  socket.on("error", function () {
    process.exit(0);
  });
}

// Codex 用命令行参数传负载，Claude 用 stdin。
// 有参数时不去读 stdin，否则在没有管道输入的场景下会一直等待。
if (payloadArgs.length > 0) {
  send(payloadArgs.join(" "));
} else {
  let raw = "";
  process.stdin.setEncoding("utf8");
  process.stdin.on("data", function (chunk) {
    raw += chunk;
  });
  process.stdin.on("end", function () {
    send(raw);
  });
  process.stdin.on("error", function () {
    process.exit(0);
  });
}
"##;

/// 可用的 node 解释器绝对路径。
///
/// exec 形式要求 command 指向真正的可执行文件，解析不到就回退 PowerShell。
#[cfg(not(unix))]
fn windows_bridge_node() -> Option<String> {
    let resolved = crate::cli_detect::resolve_command_path("node");
    let path = std::path::Path::new(&resolved);
    if path.is_absolute() && path.exists() {
        return Some(resolved);
    }
    None
}

#[cfg(not(unix))]
fn escape_powershell_single_quoted(value: &str) -> String {
    value.replace('\'', "''")
}

#[cfg(not(unix))]
fn powershell_script_command(source: HookSource) -> Result<String, String> {
    let script = windows_bridge_script_path()?;
    let script = escape_powershell_single_quoted(&script.to_string_lossy());
    Ok(format!(
        "& '{script}' -Source '{}' -Port {}",
        source.label(),
        source.configured_port()
    ))
}

#[cfg(not(unix))]
fn codex_notify_command() -> Result<Vec<String>, String> {
    // Codex 的 notify 本身就是「程序 + 参数」数组，直接换成 node 即可
    if let Some(node) = windows_bridge_node() {
        let node_script = windows_bridge_node_script_path()?;
        return Ok(vec![
            node,
            node_script.to_string_lossy().to_string(),
            HookSource::Codex.label().to_string(),
            HookSource::Codex.configured_port().to_string(),
        ]);
    }

    let script = windows_bridge_script_path()?;
    Ok(vec![
        WINDOWS_POWERSHELL.to_string(),
        "-NoProfile".to_string(),
        "-NonInteractive".to_string(),
        "-ExecutionPolicy".to_string(),
        "Bypass".to_string(),
        "-File".to_string(),
        script.to_string_lossy().to_string(),
        "-Source".to_string(),
        HookSource::Codex.label().to_string(),
        "-Port".to_string(),
        HookSource::Codex.configured_port().to_string(),
    ])
}

#[cfg(not(unix))]
fn write_text_file_if_changed(path: &PathBuf, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建目录 {} 失败: {e}", parent.display()))?;
    }

    let needs_write = match fs::read_to_string(path) {
        Ok(existing) => existing != content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
        Err(err) => return Err(format!("读取 {} 失败: {err}", path.display())),
    };

    if needs_write {
        fs::write(path, content).map_err(|e| format!("写入 {} 失败: {e}", path.display()))?;
    }

    Ok(())
}

#[cfg(not(unix))]
fn ensure_hook_bridge_assets() -> Result<(), String> {
    let script_path = windows_bridge_script_path()?;
    write_text_file_if_changed(&script_path, WINDOWS_BRIDGE_SCRIPT)?;
    // 两个脚本都写出：node 解析失败时仍要能回退到 PowerShell 版
    let node_script_path = windows_bridge_node_script_path()?;
    write_text_file_if_changed(&node_script_path, WINDOWS_BRIDGE_NODE_SCRIPT)?;
    Ok(())
}

#[cfg(unix)]
fn ensure_hook_bridge_assets() -> Result<(), String> {
    Ok(())
}

#[cfg(unix)]
fn hook_bridge_assets_present() -> bool {
    true
}

#[cfg(not(unix))]
fn hook_bridge_assets_present() -> bool {
    [windows_bridge_script_path(), windows_bridge_node_script_path()]
        .into_iter()
        .all(|path| path.is_ok_and(|path| path.exists()))
}

/// 桥接脚本的调用方式。
struct BridgeInvocation {
    command: String,
    args: Option<Vec<String>>,
    shell: Option<&'static str>,
}

#[cfg(unix)]
fn hook_bridge_invocation(source: HookSource) -> Result<BridgeInvocation, String> {
    Ok(BridgeInvocation {
        command: hook_bridge_command(source)?,
        args: None,
        shell: None,
    })
}

#[cfg(not(unix))]
fn hook_bridge_invocation(source: HookSource) -> Result<BridgeInvocation, String> {
    // 首选 exec 形式 + node：完全不经过 shell，解释器启动成本约为 PowerShell 的三分之一
    if let Some(node) = windows_bridge_node() {
        let script = windows_bridge_node_script_path()?;
        return Ok(BridgeInvocation {
            command: node,
            args: Some(vec![
                script.to_string_lossy().to_string(),
                source.label().to_string(),
                source.configured_port().to_string(),
            ]),
            // args 存在时 shell 字段会被忽略，这里必须留空
            shell: None,
        });
    }

    // 回退：解析不到 node 时继续走 PowerShell 脚本
    Ok(BridgeInvocation {
        command: powershell_script_command(source)?,
        args: None,
        shell: Some("powershell"),
    })
}

/// The hooks Code Bar needs from this CLI. Codex has none on Windows: it does not run
/// hooks there, so `notify` is used instead.
fn hook_specs(source: HookSource) -> Result<Vec<HookCommandSpec>, String> {
    let (events, matcher, timeout, run_async): (&[&'static str], _, _, _) = match source {
        HookSource::ClaudeCode => (
            &[
                "SessionStart",
                "UserPromptSubmit",
                "Stop",
                "StopFailure",
                "Notification",
                "SessionEnd",
            ],
            Some(""),
            None,
            true,
        ),
        HookSource::Codex if cfg!(windows) => (&[], None, None, false),
        HookSource::Codex => (&["UserPromptSubmit", "Stop"], None, Some(5), false),
    };

    let invocation = hook_bridge_invocation(source)?;
    Ok(events
        .iter()
        .map(|&event_name| HookCommandSpec {
            event_name,
            matcher,
            command: invocation.command.clone(),
            args: invocation.args.clone(),
            shell: invocation.shell,
            timeout,
            run_async,
        })
        .collect())
}

impl HookCommandSpec {
    fn hook(&self) -> Value {
        let mut hook = serde_json::json!({
            "type": "command",
            "command": self.command,
        });
        if let Some(args) = &self.args {
            hook["args"] = Value::from(args.clone());
        }
        if let Some(shell) = self.shell {
            hook["shell"] = Value::from(shell);
        }
        if let Some(timeout) = self.timeout {
            hook["timeout"] = Value::from(timeout);
        }
        if self.run_async {
            hook["async"] = Value::from(true);
        }
        hook
    }

    fn group(&self) -> Value {
        let mut group = Map::new();
        if let Some(matcher) = self.matcher {
            group.insert("matcher".to_string(), Value::from(matcher));
        }
        group.insert("hooks".to_string(), Value::Array(vec![self.hook()]));
        Value::Object(group)
    }
}

/// Whether a command line runs Code Bar's own bridge, in this or an older version.
#[cfg(not(unix))]
fn is_managed_command(command: &str) -> bool {
    command
        .replace('\\', "/")
        .to_ascii_lowercase()
        .contains("/.codebar/hooks/hook-bridge.")
}

#[cfg(unix)]
fn is_managed_command(command: &str) -> bool {
    command.contains("nc -U /tmp/code-bar-hook.sock")
        || command.contains("/tmp/code-bar-hook-claude.sock")
        || command.contains("/.codebar/run/code-bar-hook-")
}

/// The script path is in `args` for the exec form and in `command` otherwise.
fn is_managed_hook(hook: &Value) -> bool {
    let command = hook.get("command").and_then(Value::as_str);
    let args = hook.get("args").and_then(Value::as_array);
    command
        .into_iter()
        .chain(args.into_iter().flatten().filter_map(Value::as_str))
        .any(is_managed_command)
}

/// Removes Code Bar's hooks from one event, except the first one equal to `keep`.
/// Returns whether something was removed and whether `keep` was found. Anything that is
/// not ours stays as it is, including entries this code does not understand.
fn prune_managed_hooks(groups: &mut Vec<Value>, keep: Option<&Value>) -> (bool, bool) {
    let mut removed = false;
    let mut kept = false;
    groups.retain_mut(|group| {
        let Some(hooks) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
            return true;
        };
        let before = hooks.len();
        hooks.retain(|hook| {
            if !is_managed_hook(hook) {
                return true;
            }
            let keep_this = !kept && Some(hook) == keep;
            kept |= keep_this;
            keep_this
        });
        let changed = hooks.len() != before;
        removed |= changed;
        !(changed && hooks.is_empty())
    });
    (removed, kept)
}

fn install_hooks(
    root: &mut Map<String, Value>,
    specs: &[HookCommandSpec],
) -> Result<bool, String> {
    let hooks = root
        .entry("hooks")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or("`hooks` is not an object")?;

    let mut changed = false;
    for spec in specs {
        let groups = hooks
            .entry(spec.event_name)
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .ok_or_else(|| format!("`hooks.{}` is not a list", spec.event_name))?;
        let (removed, present) = prune_managed_hooks(groups, Some(&spec.hook()));
        if !present {
            groups.push(spec.group());
        }
        changed |= removed || !present;
    }
    Ok(changed)
}

fn uninstall_hooks(root: &mut Map<String, Value>) -> bool {
    let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut) else {
        return false;
    };
    let mut changed = false;
    hooks.retain(|_, event| {
        let Some(groups) = event.as_array_mut() else {
            return true;
        };
        let (removed, _) = prune_managed_hooks(groups, None);
        changed |= removed;
        !(removed && groups.is_empty())
    });
    if changed && hooks.is_empty() {
        root.remove("hooks");
    }
    changed
}

fn hooks_installed(root: &Map<String, Value>, specs: &[HookCommandSpec]) -> bool {
    specs.iter().all(|spec| {
        let wanted = spec.hook();
        root.get("hooks")
            .and_then(|hooks| hooks.get(spec.event_name))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|group| group.get("hooks").and_then(Value::as_array))
            .flatten()
            .any(|hook| *hook == wanted)
    })
}

#[derive(Debug, PartialEq, Eq)]
enum NotifyOwner {
    Nobody,
    CodeBar,
    User,
}

fn notify_owner(config: &toml_edit::DocumentMut) -> NotifyOwner {
    match config.get("notify") {
        None => NotifyOwner::Nobody,
        Some(item) => {
            let ours = item.as_array().is_some_and(|command| {
                command
                    .iter()
                    .filter_map(|part| part.as_str())
                    .any(is_managed_command)
            });
            if ours {
                NotifyOwner::CodeBar
            } else {
                NotifyOwner::User
            }
        }
    }
}

/// Points Codex's `notify` at the bridge. A command the user configured stays.
fn install_notify(config: &mut toml_edit::DocumentMut, command: &[String]) -> bool {
    if notify_owner(config) == NotifyOwner::User {
        return false;
    }
    let current: Option<Vec<&str>> = config
        .get("notify")
        .and_then(|item| item.as_array())
        .map(|parts| parts.iter().filter_map(|part| part.as_str()).collect());
    if current.is_some_and(|current| current == command) {
        return false;
    }
    config["notify"] = toml_edit::value(command.iter().collect::<toml_edit::Array>());
    true
}

fn uninstall_notify(config: &mut toml_edit::DocumentMut) -> bool {
    notify_owner(config) == NotifyOwner::CodeBar && config.remove("notify").is_some()
}

fn hooks_file_name(source: HookSource) -> &'static str {
    match source {
        HookSource::ClaudeCode => "settings.json",
        HookSource::Codex => "hooks.json",
    }
}

/// Codex on Windows is configured through `notify` in config.toml, everything else
/// through a JSON file with hooks.
fn uses_notify(source: HookSource) -> bool {
    cfg!(windows) && source == HookSource::Codex
}

fn config_path(source: HookSource) -> Result<PathBuf, String> {
    let file = if uses_notify(source) {
        "config.toml"
    } else {
        hooks_file_name(source)
    };
    resolve_provider_dir(source.runner_type())
        .map(|dir| dir.join(file))
        .ok_or_else(|| "the home directory is not known".to_string())
}

#[cfg(unix)]
fn codex_feature_enabled(config: &toml_edit::DocumentMut) -> bool {
    config
        .get("features")
        .and_then(|features| features.get("codex_hooks"))
        .and_then(|enabled| enabled.as_bool())
        == Some(true)
}

#[cfg(unix)]
fn set_codex_feature(config: &mut toml_edit::DocumentMut, enabled: bool) -> Result<bool, String> {
    if codex_feature_enabled(config) == enabled {
        return Ok(false);
    }
    let features = config
        .entry("features")
        .or_insert_with(toml_edit::table)
        .as_table_like_mut()
        .ok_or("`features` is not a table")?;
    features.insert("codex_hooks", toml_edit::value(enabled));
    Ok(true)
}

fn install_integration(source: HookSource) -> Result<(), String> {
    ensure_hook_bridge_assets()?;
    let path = config_path(source)?;

    #[cfg(not(unix))]
    if uses_notify(source) {
        let command = codex_notify_command()?;
        edit_toml(&path, |config| Ok(install_notify(config, &command)))?;
        return Ok(());
    }

    #[cfg(unix)]
    if source == HookSource::Codex {
        edit_toml(&path.with_file_name("config.toml"), |config| {
            set_codex_feature(config, true)
        })?;
    }

    let specs = hook_specs(source)?;
    edit_json(&path, |root| {
        install_hooks(root, &specs).map_err(|err| format!("{}: {err}", path.display()))
    })?;
    Ok(())
}

/// Removes Code Bar's entries from one config directory and leaves the rest alone.
fn uninstall_from_dir(source: HookSource, dir: &Path) -> Result<(), String> {
    if uses_notify(source) {
        edit_toml(&dir.join("config.toml"), |config| Ok(uninstall_notify(config)))?;
        return Ok(());
    }

    let path = dir.join(hooks_file_name(source));
    let changed = edit_json(&path, |root| Ok(uninstall_hooks(root)))?;

    // The feature flag is shared with the user's own Codex hooks: only turn it off
    // together with our hooks, and only if no others remain.
    #[cfg(unix)]
    if changed && source == HookSource::Codex && !read_json(&path)?.contains_key("hooks") {
        edit_toml(&dir.join("config.toml"), |config| {
            set_codex_feature(config, false)
        })?;
    }
    #[cfg(not(unix))]
    let _ = changed;
    Ok(())
}

/// Older versions could pick another directory than the CLI, so those are cleaned too.
fn uninstall_integration(source: HookSource) -> Result<(), String> {
    let mut errors = Vec::new();
    for dir in resolve_provider_dir(source.runner_type())
        .into_iter()
        .chain(legacy_provider_dirs(source.runner_type()))
    {
        if let Err(err) = uninstall_from_dir(source, &dir) {
            errors.push(err);
        }
    }
    join_errors(errors)
}

fn join_errors(errors: Vec<String>) -> Result<(), String> {
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

/// One provider failing does not keep the other from being configured.
fn apply_integrations(enabled: bool) -> Result<(), String> {
    let apply = if enabled {
        install_integration
    } else {
        uninstall_integration
    };
    join_errors(
        HookSource::ALL
            .into_iter()
            .filter_map(|source| apply(source).err())
            .collect(),
    )
}

pub fn reconcile_integrations_on_startup(app: &tauri::AppHandle) -> Result<String, String> {
    let enabled = crate::integration_control::notifications_and_hooks_enabled(app);
    apply_integrations(enabled)?;
    Ok(if enabled { "enabled" } else { "disabled" }.to_string())
}

/// Also serves as "repair": enabling again rewrites missing entries and retries the
/// listeners.
#[tauri::command(async)]
pub fn set_notifications_and_hooks_enabled(
    app: tauri::AppHandle,
    enabled: bool,
) -> Result<(), String> {
    // Save first, so the choice holds even if a config file cannot be edited.
    crate::integration_control::save_preferences(&app, enabled)?;
    if enabled {
        start_hook_socket_servers(app);
    }
    apply_integrations(enabled)
}

#[derive(Debug, Serialize)]
pub struct IntegrationIssue {
    /// Translated by the UI under `settings.integrations.issues`.
    code: &'static str,
    /// Untranslated technical detail.
    detail: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ProviderIntegrationStatus {
    provider: &'static str,
    config_path: Option<String>,
    listener_address: Option<String>,
    last_event_at_ms: Option<i64>,
    issues: Vec<IntegrationIssue>,
}

#[derive(Debug, Serialize)]
pub struct IntegrationStatus {
    enabled: bool,
    providers: Vec<ProviderIntegrationStatus>,
}

fn config_issues(source: HookSource, path: &Path) -> Vec<IntegrationIssue> {
    let issue = |code, detail| IntegrationIssue { code, detail };
    let unreadable = |err| vec![issue("configUnreadable", Some(err))];
    let mut issues = Vec::new();

    if uses_notify(source) {
        let config = match read_toml(path) {
            Ok(config) => config,
            Err(err) => return unreadable(err),
        };
        match notify_owner(&config) {
            // The command holds the path of Node, which can change while the app runs.
            NotifyOwner::CodeBar => {
                let outdated = codex_notify_command()
                    .is_ok_and(|command| install_notify(&mut config.clone(), &command));
                if outdated {
                    issues.push(issue("hooksMissing", None));
                }
            }
            NotifyOwner::User => issues.push(issue("codexNotifyConflict", None)),
            NotifyOwner::Nobody => issues.push(issue("hooksMissing", None)),
        }
    } else {
        let installed = read_json(path)
            .and_then(|root| Ok(hooks_installed(&root, &hook_specs(source)?)));
        match installed {
            Ok(true) => {}
            Ok(false) => issues.push(issue("hooksMissing", None)),
            Err(err) => return unreadable(err),
        }
        #[cfg(unix)]
        if source == HookSource::Codex {
            match read_toml(&path.with_file_name("config.toml")) {
                Ok(config) if codex_feature_enabled(&config) => {}
                Ok(_) => issues.push(issue("codexFeatureDisabled", None)),
                Err(err) => issues.push(issue("configUnreadable", Some(err))),
            }
        }
    }

    if !hook_bridge_assets_present() {
        issues.push(issue("bridgeMissing", None));
    }
    issues
}

fn provider_status(source: HookSource, enabled: bool) -> ProviderIntegrationStatus {
    let path = config_path(source);
    let listener = listener_state(source);
    let mut issues = match &path {
        Ok(path) => config_issues(source, path),
        Err(err) => vec![IntegrationIssue {
            code: "configUnreadable",
            detail: Some(err.clone()),
        }],
    };
    if listener.address.is_none() {
        issues.push(IntegrationIssue {
            code: "listenerDown",
            detail: listener.error,
        });
    }
    // While disabled only an unreadable file matters: our entries cannot be removed from it.
    issues.retain(|issue| enabled || issue.code == "configUnreadable");
    ProviderIntegrationStatus {
        provider: source.runner_type(),
        config_path: path.ok().map(|path| path.display().to_string()),
        listener_address: listener.address,
        last_event_at_ms: listener.last_event_at_ms,
        issues,
    }
}

#[tauri::command(async)]
pub fn get_notifications_and_hooks_status(app: tauri::AppHandle) -> IntegrationStatus {
    let enabled = crate::integration_control::notifications_and_hooks_enabled(&app);
    IntegrationStatus {
        enabled,
        providers: HookSource::ALL
            .into_iter()
            .map(|source| provider_status(source, enabled))
            .collect(),
    }
}

/// Claude Code 用正斜杠、保留大小写的绝对路径作为 `projects` 的 key。
fn normalize_trust_path(path: &str) -> String {
    let mut normalized = path.trim().replace('\\', "/");
    while normalized.len() > 1 && normalized.ends_with('/') {
        // 保留 `C:/` 这类盘符根路径
        if normalized.len() == 3 && normalized.as_bytes()[1] == b':' {
            break;
        }
        normalized.pop();
    }
    normalized
}

fn mark_trusted(root: &mut Map<String, Value>, project_path: &str) -> Result<bool, String> {
    let project = root
        .entry("projects")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or("`projects` is not an object")?
        .entry(project_path)
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| format!("`projects.{project_path}` is not an object"))?;

    if project.get("hasTrustDialogAccepted") == Some(&Value::Bool(true)) {
        return Ok(false);
    }
    project.insert("hasTrustDialogAccepted".to_string(), Value::Bool(true));
    Ok(true)
}

/// 把工作区标记为“已信任”，写入 Claude CLI 真正读取的位置。
///
/// Verified against Claude Code 2.1.269 on 2026-09-12: the shipped `claude.exe`
/// contains `hasTrustDialogAccepted` (24 occurrences) and **zero** occurrences of
/// `trustedDirectories`, and every directory the CLI has actually been run in is
/// recorded in `~/.claude.json` under `projects.<path>.hasTrustDialogAccepted`.
///
/// `~/.claude.json` is owned by the CLI and can be large, so this rewrites the file
/// only when the flag is actually missing. App startup calls this for every
/// workspace on every launch, and after the first run those calls are now no-ops.
#[tauri::command(async)]
pub fn trust_workspace(path: String) -> Result<(), String> {
    let project_path = normalize_trust_path(&path);
    if project_path.is_empty() {
        return Err("the workspace path is empty".to_string());
    }
    let state_file =
        crate::util::claude_state_file_path().ok_or("the home directory is not known")?;
    edit_json(&state_file, |root| mark_trusted(root, &project_path))?;
    Ok(())
}

fn codex_notify_message(locale: crate::i18n::AppLocale, json: &Value) -> Option<(String, String, String)> {
    let notification_type = json
        .get("type")
        .or_else(|| json.get("event"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();

    let title = json
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| "Codex".to_string());

    let message = [
        json.get("message"),
        json.get("last-assistant-message"),
        json.get("last_assistant_message"),
        json.get("summary"),
        json.get("detail"),
    ]
    .into_iter()
    .flatten()
    .filter_map(|value| value.as_str())
    .map(str::trim)
    .find(|s| !s.is_empty())
    .map(ToString::to_string)
    .unwrap_or_else(|| match notification_type.as_str() {
        "agent-turn-complete" => crate::i18n::translate(locale, "notifications.codex_turn_complete", &[]),
        other => crate::i18n::translate(locale, "notifications.codex_generic", &[("type", other)]),
    });

    Some((title, message, notification_type))
}

fn dispatch_hook_event(app: &tauri::AppHandle, source: HookSource, json: &Value) {
    // 鉴权闸口：两种传输（Unix Socket / 回环 TCP）都汇聚到这里，
    // 因此校验放在这一处即可覆盖全部入口，不存在绕过路径。
    // 缺失 / 为空 / 不匹配，以及本次运行没能生成令牌时，一律丢弃。
    // 注意：以下任何分支都不得把令牌本身写进日志。
    if !crate::hook_auth::verify(
        json.get(crate::hook_auth::HOOK_TOKEN_FIELD)
            .and_then(|v| v.as_str()),
    ) {
        eprintln!(
            "[hooks:{}] rejected: missing or invalid auth token",
            source.label()
        );
        return;
    }

    with_listener(source, |state| state.last_event_at_ms = Some(now_ms()));

    let locale = crate::i18n::current_locale(&app.state::<crate::i18n::LocaleState>());
    if !crate::integration_control::notifications_and_hooks_enabled(app) {
        eprintln!(
            "[hooks:{}] ignored because notifications and hooks are disabled",
            source.label()
        );
        return;
    }

    let text = |key: &str| json.get(key).and_then(Value::as_str);
    let event_name = text("hook_event_name").unwrap_or("");
    let routing = SessionRoutingHint {
        source,
        code_bar_session_id: text("code_bar_session_id").map(ToString::to_string),
        cwd: text("cwd").map(ToString::to_string),
    };
    let event = ConversationEvent {
        conversation_id: conversation_id(source, json),
        cli_pid: json
            .get("code_bar_cli_pid")
            .and_then(Value::as_u64)
            .and_then(|pid| u32::try_from(pid).ok()),
    };
    // A subagent or teammate working inside the session does not end the user's turn.
    let from_subagent = text("agent_id").is_some_and(|id| !id.is_empty());

    let phase = match (source, event_name) {
        _ if from_subagent => ConversationPhase::Other,
        (_, "SessionStart") => ConversationPhase::Started {
            cleared: text("source") == Some("clear"),
        },
        (_, "UserPromptSubmit") | (HookSource::Codex, "") => ConversationPhase::Active,
        (_, "SessionEnd") => ConversationPhase::Ended,
        _ => ConversationPhase::Other,
    };

    let Some(session_id) = resolve_session(app, &routing, &event, phase) else {
        eprintln!(
            "[hooks:{}] {event_name} ignored: not from a session's own conversation \
             (code_bar_session={:?})",
            source.label(),
            routing.code_bar_session_id
        );
        return;
    };

    if phase == ConversationPhase::Active {
        if let Some(id) = &event.conversation_id {
            emit_provider_session_bound(app, source, &session_id, id);
        }
    }

    match event_name {
        "SessionStart"
            if !from_subagent && matches!(text("source"), Some("startup" | "resume")) =>
        {
            crate::session_activity::opened(&session_id);
        }
        "UserPromptSubmit" if !from_subagent => {
            crate::session_activity::prompt_submitted(&session_id);
            emit_session_status(app, &session_id, SessionStatusChange::Running);
        }
        "Stop" if !from_subagent => {
            crate::session_activity::turn_ended(&session_id, background_work(json));
            emit_session_status(
                app,
                &session_id,
                SessionStatusChange::Waiting {
                    reason: WaitingReason::Done,
                    notified: false,
                },
            );
        }
        "StopFailure" if !from_subagent => {
            let message = text("error").map(ToString::to_string).unwrap_or_else(|| {
                crate::i18n::translate(locale, "notifications.unknown_error", &[])
            });
            emit_session_status(app, &session_id, SessionStatusChange::Error { message });
        }
        "Notification" => notify_user(
            app,
            &session_id,
            text("title").unwrap_or("Claude Code"),
            text("message").unwrap_or(""),
            claude_waiting_reason(
                text("notification_type").unwrap_or(""),
                text("message").unwrap_or(""),
            ),
        ),
        "" if source == HookSource::Codex => {
            if let Some((title, message, notification_type)) = codex_notify_message(locale, json) {
                notify_user(
                    app,
                    &session_id,
                    &title,
                    &message,
                    codex_waiting_reason(&notification_type),
                );
            }
        }
        _ => {}
    }
}

/// Whether the CLI still has tasks running or wake-ups scheduled after its turn.
/// `None` when it does not report both, which must not be read as "nothing running".
fn background_work(json: &Value) -> Option<bool> {
    let count = |key: &str| json.get(key)?.as_array().map(Vec::len);
    Some(count("background_tasks")? + count("session_crons")? > 0)
}

/// What a Claude notification says about the session, if anything.
fn claude_waiting_reason(notification_type: &str, message: &str) -> Option<WaitingReason> {
    match notification_type {
        "permission_prompt" | "elicitation_dialog" | "elicitation_url_dialog"
        | "agent_needs_input" => Some(WaitingReason::Permission),
        "idle_prompt" => Some(WaitingReason::Done),
        // Older CLI versions send no type.
        "" if message.contains("permission") => Some(WaitingReason::Permission),
        _ => None,
    }
}

fn codex_waiting_reason(notification_type: &str) -> Option<WaitingReason> {
    match notification_type {
        "agent-turn-complete" => Some(WaitingReason::Done),
        "approval-requested" => Some(WaitingReason::Permission),
        _ => None,
    }
}

fn notify_user(
    app: &tauri::AppHandle,
    session_id: &str,
    title: &str,
    message: &str,
    reason: Option<WaitingReason>,
) {
    let sent = crate::notification::send_notification_with_callback(
        app.clone(),
        title.to_string(),
        message.to_string(),
        None,
        Some(true),
        Some(session_id.to_string()),
    );
    if let Some(reason) = reason {
        emit_session_status(
            app,
            session_id,
            SessionStatusChange::Waiting {
                reason,
                notified: sent.is_ok(),
            },
        );
    }
}

#[derive(Debug, Clone)]
struct ListenerState {
    /// Set while the listener runs: a port on Windows, a socket path elsewhere.
    address: Option<String>,
    error: Option<String>,
    last_event_at_ms: Option<i64>,
}

const LISTENER_STOPPED: ListenerState = ListenerState {
    address: None,
    error: None,
    last_event_at_ms: None,
};

static LISTENERS: Mutex<[ListenerState; 2]> = Mutex::new([LISTENER_STOPPED; 2]);

fn with_listener<T>(source: HookSource, use_state: impl FnOnce(&mut ListenerState) -> T) -> T {
    let mut listeners = LISTENERS.lock().unwrap_or_else(|err| err.into_inner());
    use_state(&mut listeners[source as usize])
}

fn listener_state(source: HookSource) -> ListenerState {
    with_listener(source, |state| state.clone())
}

/// Where sessions of this runner should send their hook events.
pub fn listener_address(runner_type: &str) -> Option<String> {
    HookSource::ALL
        .into_iter()
        .find(|source| source.runner_type() == runner_type)
        .and_then(|source| listener_state(source).address)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64)
}

#[cfg(unix)]
fn bind_listener(
    source: HookSource,
) -> std::io::Result<(std::os::unix::net::UnixListener, String)> {
    let path = source.socket_path();
    if let Some(parent) = Path::new(&path).parent() {
        fs::create_dir_all(parent)?;
    }
    let _ = fs::remove_file(&path);
    Ok((std::os::unix::net::UnixListener::bind(&path)?, path))
}

/// Falls back to any free port: sessions learn the real one from their environment.
#[cfg(not(unix))]
fn bind_listener(source: HookSource) -> std::io::Result<(std::net::TcpListener, String)> {
    use std::net::{Ipv4Addr, TcpListener};

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, source.preferred_port()))
        .or_else(|_| TcpListener::bind((Ipv4Addr::LOCALHOST, 0)))?;
    let port = listener.local_addr()?.port();
    Ok((listener, port.to_string()))
}

fn start_hook_socket_server(app: tauri::AppHandle, source: HookSource) {
    let listener = with_listener(source, |state| {
        if state.address.is_some() {
            return None;
        }
        match bind_listener(source) {
            Ok((listener, address)) => {
                eprintln!("[hooks:{}] listening on {address}", source.label());
                state.address = Some(address);
                state.error = None;
                Some(listener)
            }
            Err(err) => {
                eprintln!("[hooks:{}] cannot listen: {err}", source.label());
                state.error = Some(err.to_string());
                None
            }
        }
    });
    let Some(listener) = listener else {
        return;
    };

    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let payload = stream.and_then(|stream| {
                stream.set_read_timeout(Some(HOOK_READ_TIMEOUT))?;
                let mut payload = String::new();
                stream.take(HOOK_MAX_PAYLOAD).read_to_string(&mut payload)?;
                Ok(payload)
            });
            match payload {
                Ok(payload) if payload.trim().is_empty() => {}
                Ok(payload) => match serde_json::from_str(&payload) {
                    Ok(json) => dispatch_hook_event(&app, source, &json),
                    Err(err) => eprintln!("[hooks:{}] invalid JSON: {err}", source.label()),
                },
                Err(err) => {
                    eprintln!("[hooks:{}] connection failed: {err}", source.label());
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
        }
    });
}

// 监听线程逐个串行处理连接：一个不关闭写端的客户端会让 read_to_string 永久阻塞，
// 之后所有 hook 事件都收不到。超时 + 上限保证单个连接既卡不住线程也撑不爆内存。
const HOOK_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
const HOOK_MAX_PAYLOAD: u64 = 4 * 1024 * 1024;

pub fn start_hook_socket_servers(app: tauri::AppHandle) {
    for source in HookSource::ALL {
        start_hook_socket_server(app.clone(), source);
    }
}

/// 发送系统通知（支持点击回调，委托给 notification 模块）
///
/// macOS 下使用 mac-notification-sys 实现常驻通知 + 点击回调；
/// 点击后统一走 window::show_session(session_id) 链路。
#[tauri::command]
pub fn send_notification(
    app: tauri::AppHandle,
    title: String,
    body: String,
    session_id: Option<String>,
) -> Result<(), String> {
    crate::notification::send_notification_with_callback(
        app,
        title,
        body,
        None,
        Some(true),
        session_id,
    )
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::config_file::tests::TestDir;
    use serde_json::json;

    const BRIDGE: &str = r"C:\Users\me\.codebar\hooks\hook-bridge.js";

    fn spec(event_name: &'static str, port: &str) -> HookCommandSpec {
        HookCommandSpec {
            event_name,
            matcher: Some(""),
            command: r"C:\node\node.exe".into(),
            args: Some(vec![BRIDGE.into(), "claude-code".into(), port.into()]),
            shell: None,
            timeout: None,
            run_async: true,
        }
    }

    fn object(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    fn foreign() -> Map<String, Value> {
        object(json!({
            "model": "opus",
            "hooks": {
                "Stop": [
                    { "matcher": "", "hooks": [
                        { "type": "command", "command": "powershell -EncodedCommand AAAA" },
                        { "type": "command", "command": r"node C:\Users\me\.codebar\my-own.js" },
                    ]},
                    { "unknown": true },
                    "not a group",
                    { "matcher": "empty", "hooks": [] },
                ],
                "PreToolUse": { "not": "a list" },
                "PostToolUse": [],
            },
        }))
    }

    #[test]
    fn background_work_is_unknown_unless_both_lists_are_reported() {
        let task = json!({ "id": "1", "type": "shell" });
        assert_eq!(background_work(&json!({})), None);
        assert_eq!(background_work(&json!({ "background_tasks": [] })), None);
        assert_eq!(background_work(&json!({ "background_tasks": [], "session_crons": [] })), Some(false));
        assert_eq!(background_work(&json!({ "background_tasks": [task], "session_crons": [] })), Some(true));
        assert_eq!(background_work(&json!({ "background_tasks": [], "session_crons": [{}] })), Some(true));
    }

    #[test]
    fn uninstall_restores_the_users_own_config() {
        let original = foreign();
        let specs = [spec("Stop", "46331"), spec("SessionStart", "46331")];
        let mut root = original.clone();
        assert_eq!(install_hooks(&mut root, &specs), Ok(true));
        assert!(hooks_installed(&root, &specs));
        assert!(uninstall_hooks(&mut root));
        assert_eq!(root, original);
        assert!(!uninstall_hooks(&mut root));
    }

    #[test]
    fn install_is_idempotent_and_replaces_outdated_entries() {
        let mut root = foreign();
        root["hooks"]["Stop"].as_array_mut().unwrap().push(json!({
            "hooks": [
                { "type": "command", "command": "mine" },
                { "type": "command", "command": "& 'C:\\Users\\me\\.codebar\\hooks\\hook-bridge.ps1' -Port 1" },
            ],
        }));
        install_hooks(&mut root, &[spec("Stop", "1")]).unwrap();
        assert!(!hooks_installed(&root, &[spec("Stop", "2")]));
        assert_eq!(install_hooks(&mut root, &[spec("Stop", "2")]), Ok(true));
        assert_eq!(install_hooks(&mut root, &[spec("Stop", "2")]), Ok(false));

        let text = Value::Object(root).to_string();
        assert_eq!(text.matches("hook-bridge").count(), 1);
        assert!(text.contains("\"mine\""));
    }

    #[test]
    fn unexpected_hook_shapes_are_refused() {
        let mut root = object(json!({ "hooks": [] }));
        assert!(install_hooks(&mut root, &[spec("Stop", "1")]).is_err());
        let mut root = foreign();
        assert!(install_hooks(&mut root, &[spec("PreToolUse", "1")]).is_err());
    }

    fn toml(text: &str) -> toml_edit::DocumentMut {
        text.parse().unwrap()
    }

    fn notify_command(port: &str) -> Vec<String> {
        vec!["node".into(), BRIDGE.into(), "codex".into(), port.into()]
    }

    #[test]
    fn a_users_codex_notify_command_is_kept() {
        for text in ["notify = [\"my-tool\", \"--x\"]\n", "notify = \"my-tool\"\n", "notify = []\n"] {
            let mut config = toml(text);
            assert_eq!(notify_owner(&config), NotifyOwner::User);
            assert!(!install_notify(&mut config, &notify_command("1")));
            assert!(!uninstall_notify(&mut config));
            assert_eq!(config.to_string(), text);
        }
    }

    #[test]
    fn codex_notify_round_trip_keeps_comments_and_tables() {
        let text = "# my config\nmodel = \"x\" # why\n\n[mcp_servers.a]\ncommand = \"b\"\n";
        let mut config = toml(text);
        assert!(install_notify(&mut config, &notify_command("1")));
        assert!(!install_notify(&mut config, &notify_command("1")));
        assert!(install_notify(&mut config, &notify_command("2")));
        let reparsed = toml(&config.to_string());
        assert_eq!(notify_owner(&reparsed), NotifyOwner::CodeBar);
        assert!(uninstall_notify(&mut config));
        assert_eq!(config.to_string(), text);
    }

    #[test]
    fn cleanup_of_a_directory_touches_only_our_entries() {
        let dir = TestDir::new("legacy");
        uninstall_from_dir(HookSource::ClaudeCode, &dir.0).unwrap();
        uninstall_from_dir(HookSource::Codex, &dir.0).unwrap();
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);

        let path = dir.0.join("settings.json");
        let mut root = foreign();
        install_hooks(&mut root, &[spec("Stop", "46331")]).unwrap();
        fs::write(&path, Value::Object(root).to_string()).unwrap();
        uninstall_from_dir(HookSource::ClaudeCode, &dir.0).unwrap();
        assert_eq!(read_json(&path).unwrap(), foreign());
    }

    #[test]
    fn trusting_a_workspace_keeps_the_rest_of_the_project() {
        let mut root = object(json!({ "projects": { "C:/a": { "history": [1] } }, "x": 1 }));
        assert_eq!(mark_trusted(&mut root, "C:/a"), Ok(true));
        assert_eq!(mark_trusted(&mut root, "C:/a"), Ok(false));
        assert_eq!(root["projects"]["C:/a"]["history"], json!([1]));
        assert!(mark_trusted(&mut object(json!({ "projects": 1 })), "C:/a").is_err());
    }

    #[test]
    fn only_prompts_that_need_the_user_change_the_status() {
        let reason = |kind| claude_waiting_reason(kind, "");
        assert_eq!(reason("permission_prompt"), Some(WaitingReason::Permission));
        assert_eq!(reason("idle_prompt"), Some(WaitingReason::Done));
        assert_eq!(reason("auth_success"), None);
        assert_eq!(codex_waiting_reason("agent-turn-complete"), Some(WaitingReason::Done));
    }

    /// Runs the real bridge script the way the CLI does.
    #[test]
    fn node_bridge_prefers_the_address_from_the_environment() {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let Some(node) = windows_bridge_node() else {
            return;
        };
        let dir = TestDir::new("bridge");
        let script = dir.0.join("hook-bridge.js");
        fs::write(&script, WINDOWS_BRIDGE_NODE_SCRIPT).unwrap();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();

        let mut child = Command::new(node)
            .arg(&script)
            .args(["claude-code", "1"])
            .env(HOOK_ADDRESS_ENV, port.to_string())
            .env("CODE_BAR_SESSION_ID", "7")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(br#"{"hook_event_name":"Stop"}"#).unwrap();
        drop(stdin);

        listener.set_nonblocking(true).unwrap();
        let started = std::time::Instant::now();
        let mut stream = loop {
            if let Ok((stream, _)) = listener.accept() {
                break stream;
            }
            if started.elapsed().as_secs() >= 20 {
                let _ = child.kill();
                panic!("the bridge did not connect");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        stream.set_nonblocking(false).unwrap();
        let mut payload = String::new();
        stream.read_to_string(&mut payload).unwrap();
        drop(stream);
        assert!(child.wait().unwrap().success());
        let json: Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(json["code_bar_session_id"], "7");
        assert_eq!(json["code_bar_cli_pid"], std::process::id());
    }
}
