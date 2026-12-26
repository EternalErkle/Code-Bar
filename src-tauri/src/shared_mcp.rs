//! Keeps the MCP servers of Claude sessions from using memory once per session.
//!
//! A stdio server belongs to the one session that started it, so every open session pays for
//! its own copy. Servers known to be safe to share run once here, over HTTP on this computer,
//! and sessions get an entry of the same name that points at that copy. Claude then ignores
//! the user's entry, which is only ever read. Whatever goes wrong, a session without such an
//! entry starts its own copy as usual.
//!
//! Only servers without per-session state may be added: a server that remembers an active
//! project or browser page would mix sessions up.

use std::{
    collections::HashMap,
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use serde_json::{json, Map, Value};

/// How long after its start a session waits for a shared server. A slower one keeps starting
/// and serves the next session.
const READY_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug, Clone, Copy, PartialEq)]
enum SharedKind {
    Headroom,
    SearchConsole,
}

#[derive(Debug, PartialEq)]
struct SharedServer {
    kind: SharedKind,
    command: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
}

#[derive(Debug, PartialEq)]
enum Override {
    Shared(SharedServer),
    /// The session keeps its own copy, started differently.
    Own(Value),
}

/// `uvx` for `C:\bin\uvx.EXE`
fn program_name(command: &str) -> String {
    let name = command.rsplit(['/', '\\']).next().unwrap_or(command).to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_string()
}

/// What to pass to a session instead of the user's entry, or `None` to leave it alone.
fn override_for(server: &Value) -> Option<Override> {
    if !matches!(server["type"].as_str(), None | Some("stdio")) || server.to_string().contains("${") {
        // Claude fills in ${VAR} itself, from settings that are unknown here.
        return None;
    }
    let command = server["command"].as_str()?.to_string();
    let args: Vec<String> = match &server["args"] {
        Value::Null => vec![],
        args => args.as_array()?.iter().map(|arg| arg.as_str().map(Into::into)).collect::<Option<_>>()?,
    };
    let env: Vec<(String, String)> = match &server["env"] {
        Value::Null => vec![],
        env => env
            .as_object()?
            .iter()
            .map(|(key, value)| Some((key.clone(), value.as_str()?.to_string())))
            .collect::<Option<_>>()?,
    };
    let program = program_name(&command);
    let args_are = |expected: &[&str]| args.iter().map(String::as_str).eq(expected.iter().copied());
    let sets = |name: &str| env.iter().any(|(key, _)| key == name) || std::env::var_os(name).is_some();

    // Its optional file reader remembers what "the session" has already seen.
    if program == "headroom" && args_are(&["mcp", "serve"]) && !sets("HEADROOM_MCP_READ") {
        return Some(Override::Shared(SharedServer { kind: SharedKind::Headroom, command, args, env }));
    }
    let search_console = (program == "uvx" && args_are(&["mcp-search-console"]))
        || (program == "mcp-search-console" && args.is_empty());
    if search_console && !sets("MCP_TRANSPORT") {
        return Some(Override::Shared(SharedServer { kind: SharedKind::SearchConsole, command, args, env }));
    }
    // Every Serena opens a hidden browser window for its dashboard. An entry with an
    // environment is left alone, because it may hold secrets and would be written to a file.
    let has = |expected: &str| args.iter().any(|arg| arg == expected);
    if (program == "serena" || has("serena"))
        && has("start-mcp-server")
        && !args.iter().any(|arg| arg.starts_with("--enable-web-dashboard"))
        && env.is_empty()
    {
        let mut own = server.clone();
        own["args"]
            .as_array_mut()?
            .extend([json!("--enable-web-dashboard"), json!("False")]);
        return Some(Override::Own(own));
    }
    None
}

impl SharedServer {
    fn command(&self, port: u16) -> Command {
        let mut command =
            crate::util::background_command(crate::cli_detect::resolve_command_path(&self.command));
        command.args(&self.args).envs(self.env.iter().cloned());
        let port = port.to_string();
        match self.kind {
            SharedKind::Headroom => {
                command.args(["--transport", "http", "--host", "127.0.0.1", "--port", &port]);
            }
            SharedKind::SearchConsole => {
                command.envs([("MCP_TRANSPORT", "sse"), ("MCP_HOST", "127.0.0.1"), ("MCP_PORT", &port)]);
            }
        }
        if let Some(home) = crate::util::home_dir() {
            command.current_dir(home);
        }
        command
    }

    /// The user's entry with its other options, such as a timeout, but reached over HTTP.
    fn entry(&self, server: &Value, port: u16) -> Value {
        let (transport, path) = match self.kind {
            SharedKind::Headroom => ("http", "mcp"),
            SharedKind::SearchConsole => ("sse", "sse"),
        };
        let mut entry: Map<String, Value> = server
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(key, _)| !matches!(key.as_str(), "type" | "command" | "args" | "env"))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        entry.insert("type".into(), transport.into());
        entry.insert("url".into(), format!("http://127.0.0.1:{port}/{path}").into());
        entry.into()
    }
}

/// A server and everything it started. Dropping it ends all of them.
struct Running {
    child: Child,
    port: u16,
    started: Instant,
    #[cfg(windows)]
    job: crate::job_object::JobHandle,
}

impl Running {
    fn start(mut command: Command, port: u16) -> Result<Self, String> {
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        #[cfg_attr(unix, allow(unused_mut))]
        let mut child = command.spawn().map_err(|e| e.to_string())?;
        #[cfg(windows)]
        let job = match crate::job_object::JobHandle::attach(child.id()) {
            Ok(job) => job,
            Err(e) => {
                let _ = child.kill();
                return Err(e);
            }
        };
        Ok(Self {
            child,
            port,
            started: Instant::now(),
            #[cfg(windows)]
            job,
        })
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        #[cfg(windows)]
        self.job.terminate();
        #[cfg(unix)]
        unsafe {
            libc::killpg(self.child.id() as i32, libc::SIGKILL);
        }
        let _ = self.child.wait();
    }
}

#[derive(Default)]
struct State {
    stopped: bool,
    /// By the user's entry, so an edited entry gets a new server.
    running: HashMap<String, Running>,
}

#[derive(Clone, Default)]
pub struct SharedServers(Arc<Mutex<State>>);

/// The port used before, so sessions that know it can reconnect, or any free one.
fn pick_port(previous: Option<u16>) -> std::io::Result<u16> {
    let bind = |port| TcpListener::bind((Ipv4Addr::LOCALHOST, port)).and_then(|socket| socket.local_addr());
    previous
        .and_then(|port| bind(port).ok())
        .map_or_else(|| bind(0), Ok)
        .map(|address| address.port())
}

impl SharedServers {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Start the server unless it runs already.
    fn ensure(&self, key: &str, command: impl FnOnce(u16) -> Command) -> Result<(), String> {
        let mut state = self.lock();
        if state.stopped || state.running.get_mut(key).is_some_and(Running::is_alive) {
            return Ok(());
        }
        // Dropping what is left of a server that ended frees its port.
        let previous = state.running.remove(key).map(|server| server.port);
        let port = pick_port(previous).map_err(|e| e.to_string())?;
        let server = Running::start(command(port), port)?;
        state.running.insert(key.to_string(), server);
        Ok(())
    }

    /// The port of the server once it accepts connections.
    fn wait_ready(&self, key: &str) -> Option<u16> {
        loop {
            let (port, started) = {
                let mut state = self.lock();
                let server = state.running.get_mut(key)?;
                if !server.is_alive() {
                    return None;
                }
                (server.port, server.started)
            };
            let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
            if TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_ok() {
                // Another program may have taken the port first, which ends the server.
                return self.lock().running.get_mut(key)?.is_alive().then_some(port);
            }
            if started.elapsed() >= READY_TIMEOUT {
                return None;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Entries that replace those of `configured` for one session. Blocks while shared
    /// servers start.
    pub fn overrides(&self, configured: &Map<String, Value>) -> Map<String, Value> {
        let mut entries = Map::new();
        let mut shared = Vec::new();
        for (name, server) in configured {
            match override_for(server) {
                Some(Override::Own(entry)) => {
                    entries.insert(name.clone(), entry);
                }
                Some(Override::Shared(plan)) => {
                    let key = server.to_string();
                    match self.ensure(&key, |port| plan.command(port)) {
                        Ok(()) => shared.push((name, server, plan, key)),
                        Err(e) => eprintln!("[shared_mcp] starting {name} failed: {e}"),
                    }
                }
                None => {}
            }
        }
        for (name, server, plan, key) in shared {
            match self.wait_ready(&key) {
                Some(port) => {
                    entries.insert(name.clone(), plan.entry(server, port));
                }
                None => eprintln!("[shared_mcp] {name} is not ready, the session starts its own"),
            }
        }
        entries
    }

    /// End all shared servers. None can be started afterwards.
    pub fn stop_all(&self) {
        let running = {
            let mut state = self.lock();
            state.stopped = true;
            std::mem::take(&mut state.running)
        };
        drop(running);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared(server: Value) -> Option<SharedKind> {
        match override_for(&server) {
            Some(Override::Shared(plan)) => Some(plan.kind),
            _ => None,
        }
    }

    #[test]
    fn only_known_servers_are_shared() {
        let headroom = r"C:\Python\Scripts\headroom.EXE";
        assert_eq!(shared(json!({ "command": headroom, "args": ["mcp", "serve"] })), Some(SharedKind::Headroom));
        assert_eq!(
            shared(json!({ "type": "stdio", "command": "/bin/uvx", "args": ["mcp-search-console"], "env": { "A": "b" } })),
            Some(SharedKind::SearchConsole)
        );
        for server in [
            json!({ "command": headroom, "args": ["mcp", "serve", "--transport", "http"] }),
            json!({ "command": headroom, "args": ["mcp", "serve"], "env": { "HEADROOM_MCP_READ": "on" } }),
            json!({ "command": headroom, "args": ["mcp", "serve"], "env": { "KEY": "${KEY}" } }),
            json!({ "command": "uvx", "args": ["mcp-search-console"], "env": { "MCP_TRANSPORT": "sse" } }),
            json!({ "command": "uvx", "args": ["mcp-for-blender"] }),
            json!({ "command": "token-savior" }),
            json!({ "type": "http", "url": "https://example.com/mcp" }),
        ] {
            assert_eq!(override_for(&server), None, "{server}");
        }
    }

    #[test]
    fn serena_keeps_its_entry_but_loses_the_dashboard() {
        let serena = json!({ "command": "uvx", "args": ["--from", "serena-agent", "serena", "start-mcp-server"], "timeout": 5 });
        let Some(Override::Own(own)) = override_for(&serena) else {
            panic!("serena is rewritten")
        };
        assert_eq!(own["timeout"], 5);
        assert_eq!(
            own["args"],
            json!(["--from", "serena-agent", "serena", "start-mcp-server", "--enable-web-dashboard", "False"])
        );
        assert_eq!(override_for(&own), None, "an explicit choice stays");
        let mut with_env = serena;
        with_env["env"] = json!({ "TOKEN": "s3cret" });
        assert_eq!(override_for(&with_env), None);
    }

    #[test]
    fn a_shared_entry_has_the_address_but_no_secrets() {
        let server = json!({ "type": "stdio", "command": "uvx", "args": ["mcp-search-console"], "env": { "KEY": "s3cret" }, "timeout": 9 });
        let Some(Override::Shared(plan)) = override_for(&server) else {
            panic!("shared")
        };
        assert_eq!(
            plan.entry(&server, 4000),
            json!({ "timeout": 9, "type": "sse", "url": "http://127.0.0.1:4000/sse" })
        );
        let command = plan.command(4000);
        assert!(command.get_envs().any(|(key, value)| key == "KEY" && value == Some("s3cret".as_ref())));
    }

    /// A server that listens on the port, started through a parent like `uvx` does it.
    fn listener(port: u16) -> Command {
        let script = format!(
            "const s=require('net').createServer(c=>c.destroy());s.listen({port},'127.0.0.1');"
        );
        let parent = format!(
            "require('child_process').spawn(process.execPath,['-e',{script:?}],{{stdio:'ignore'}});setInterval(()=>{{}},1000)"
        );
        let mut command =
            crate::util::background_command(crate::cli_detect::resolve_command_path("node"));
        command.args(["-e", &parent]);
        command
    }

    fn accepts(port: u16) -> bool {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_ok()
    }

    #[test]
    fn sessions_get_the_same_server_and_quitting_ends_its_whole_tree() {
        let servers = SharedServers::default();
        servers.ensure("a", listener).expect("start");
        let port = servers.wait_ready("a").expect("ready");
        servers.ensure("a", |_| panic!("already running")).expect("reuse");
        assert_eq!(servers.wait_ready("a"), Some(port));

        servers.stop_all();
        let deadline = Instant::now() + Duration::from_secs(5);
        while accepts(port) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!accepts(port), "the child of the server still runs");
        servers.ensure("a", |_| panic!("no start while quitting")).expect("ignored");
        assert_eq!(servers.wait_ready("a"), None);
    }

    #[test]
    fn a_server_that_ended_is_reported_and_started_again() {
        let servers = SharedServers::default();
        let mut first_port = 0;
        servers
            .ensure("a", |port| {
                first_port = port;
                let mut command = listener(port);
                command.args(["--"]).env("NODE_OPTIONS", "--no-such-option");
                command
            })
            .expect("start");
        assert_eq!(servers.wait_ready("a"), None);
        servers.ensure("a", listener).expect("start again");
        assert_eq!(servers.wait_ready("a"), Some(first_port));
    }
}
