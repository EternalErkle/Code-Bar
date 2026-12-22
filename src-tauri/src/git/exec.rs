//! The single place where the app starts git (and `gh`) for source control.
//!
//! Path rule: git runs at the repository root, while the frontend works relative
//! to the session folder, which may be a subfolder of the repository. Every path
//! sent to the frontend goes through [`Repo::to_session_path`] and every path
//! received goes through [`Repo::to_repo_path`]. A path outside the session folder
//! starts with `../`; the editor cannot open those, but git actions accept them.

use std::{
    collections::HashMap,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};

use serde::Serialize;

use crate::util::{background_command, expand_path};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
/// For anything that runs hooks, signs commits or talks to a remote.
/// These are user-started and cancellable, so the limit is only a backstop.
pub const LONG_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const LOCK_RETRY_DELAYS_MS: [u64; 5] = [60, 120, 250, 500, 900];

// ── Errors ────────────────────────────────────────────────────────

/// `code` selects the translated message, `detail` is raw tool output.
#[derive(Debug, Clone, Serialize)]
pub struct GitError {
    pub code: &'static str,
    pub detail: String,
}

impl GitError {
    pub fn new(code: &'static str) -> Self {
        Self { code, detail: String::new() }
    }

    pub fn with(code: &'static str, detail: impl Into<String>) -> Self {
        Self { code, detail: detail.into() }
    }
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.detail.is_empty() {
            f.write_str(self.code)
        } else {
            f.write_str(&self.detail)
        }
    }
}

pub type GitResult<T> = Result<T, GitError>;

pub async fn blocking<T, F>(task: F) -> GitResult<T>
where
    T: Send + 'static,
    F: FnOnce() -> GitResult<T> + Send + 'static,
{
    tokio::task::spawn_blocking(task)
        .await
        .map_err(|e| GitError::with("internal", e.to_string()))?
}

// ── Cancellation ──────────────────────────────────────────────────

fn operations() -> &'static Mutex<HashMap<String, Arc<AtomicBool>>> {
    static OPERATIONS: OnceLock<Mutex<HashMap<String, Arc<AtomicBool>>>> = OnceLock::new();
    OPERATIONS.get_or_init(Default::default)
}

/// Registers a cancellable operation for as long as the value lives.
pub struct Operation {
    id: String,
    pub cancel: Arc<AtomicBool>,
}

impl Operation {
    pub fn begin(id: &str) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        operations()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_string(), cancel.clone());
        Self { id: id.to_string(), cancel }
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        operations()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.id);
    }
}

#[tauri::command]
pub fn scm_cancel_operation(operation_id: String) {
    if let Some(flag) = operations()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&operation_id)
    {
        flag.store(true, Ordering::SeqCst);
    }
}

// ── Running a program ─────────────────────────────────────────────

pub type ProgressFn = Arc<dyn Fn(&str) + Send + Sync>;

pub struct Output {
    pub success: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// Output went past `max_output`; the rest was dropped.
    pub truncated: bool,
}

impl Output {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn trimmed(&self) -> String {
        self.text().trim().to_string()
    }

    /// Hooks write to either stream, so an error message needs both.
    pub fn combined(&self) -> String {
        let stdout = String::from_utf8_lossy(&self.stdout);
        let stderr = String::from_utf8_lossy(&self.stderr);
        let parts: Vec<&str> = [stdout.trim(), stderr.trim()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect();
        parts.join("\n")
    }
}

/// Options shared by git and gh calls.
#[derive(Clone)]
pub struct Exec {
    timeout: Duration,
    cancel: Option<Arc<AtomicBool>>,
    progress: Option<ProgressFn>,
    max_output: usize,
}

impl Default for Exec {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_TIMEOUT,
            cancel: None,
            progress: None,
            max_output: usize::MAX,
        }
    }
}

impl Exec {
    pub fn long(cancel: Arc<AtomicBool>, progress: Option<ProgressFn>) -> Self {
        Self {
            timeout: LONG_TIMEOUT,
            cancel: Some(cancel),
            progress,
            max_output: usize::MAX,
        }
    }

    pub fn max_output(mut self, bytes: usize) -> Self {
        self.max_output = bytes;
        self
    }

    /// For steps that write the work tree. Killing git halfway leaves a locked index and
    /// a half-written folder behind.
    pub fn uninterrupted(mut self) -> Self {
        self.cancel = None;
        self.timeout = Duration::MAX;
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    fn is_cancelled(&self) -> bool {
        self.cancel
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
    }

    /// Runs a prepared command to completion, or kills its process tree on
    /// timeout and cancel. A non-zero exit is not an error here.
    pub fn run(&self, mut command: Command, stdin: Option<&[u8]>) -> GitResult<Output> {
        if self.is_cancelled() {
            return Err(GitError::new("cancelled"));
        }

        command
            .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }

        let mut child = command.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                GitError::with("programMissing", e.to_string())
            } else {
                GitError::with("spawnFailed", e.to_string())
            }
        })?;

        if let (Some(input), Some(mut pipe)) = (stdin, child.stdin.take()) {
            let input = input.to_vec();
            // Written from its own thread: a program that prints before it has
            // read everything would otherwise deadlock both sides.
            thread::spawn(move || {
                let _ = pipe.write_all(&input);
            });
        }

        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        let stdout = Collector::start(stdout, self.max_output, None);
        let stderr = Collector::start(stderr, 1024 * 1024, self.progress.clone());

        let started = Instant::now();
        let mut pause = Duration::from_millis(2);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {}
                Err(e) => return Err(GitError::with("internal", e.to_string())),
            }
            let stop = if self.is_cancelled() {
                Some("cancelled")
            } else if started.elapsed() >= self.timeout {
                Some("timeout")
            } else {
                None
            };
            if let Some(code) = stop {
                kill_tree(&mut child);
                let _ = child.wait();
                let (bytes, _) = stderr.finish();
                return Err(GitError::with(
                    code,
                    String::from_utf8_lossy(&bytes).trim().to_string(),
                ));
            }
            thread::sleep(pause);
            pause = (pause * 2).min(Duration::from_millis(25));
        };

        let (stdout, truncated) = stdout.finish();
        let (stderr, _) = stderr.finish();
        Ok(Output { success: status.success(), stdout, stderr, truncated })
    }
}

/// Reads a pipe on its own thread.
struct Collector {
    data: Arc<Mutex<(Vec<u8>, bool)>>,
    done: mpsc::Receiver<()>,
}

impl Collector {
    fn start(
        mut pipe: impl Read + Send + 'static,
        limit: usize,
        progress: Option<ProgressFn>,
    ) -> Self {
        let data = Arc::new(Mutex::new((Vec::new(), false)));
        let (done_tx, done) = mpsc::channel();
        let shared = data.clone();
        thread::spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            let mut line: Vec<u8> = Vec::new();
            loop {
                let n = match pipe.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                let chunk = &buf[..n];
                {
                    let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                    let room = limit.saturating_sub(guard.0.len());
                    guard.0.extend_from_slice(&chunk[..n.min(room)]);
                    guard.1 |= n > room;
                }
                if let Some(report) = &progress {
                    // git redraws progress with \r; report only the newest line.
                    let mut latest = None;
                    for byte in chunk {
                        if matches!(byte, b'\r' | b'\n') {
                            let text = String::from_utf8_lossy(&line).trim().to_string();
                            if !text.is_empty() {
                                latest = Some(text);
                            }
                            line.clear();
                        } else {
                            line.push(*byte);
                        }
                    }
                    if let Some(text) = latest {
                        report(&text);
                    }
                }
            }
            let _ = done_tx.send(());
        });
        Self { data, done }
    }

    fn finish(self) -> (Vec<u8>, bool) {
        // A background process left behind by a hook can keep the pipe open
        // after git itself has exited. Do not wait for it.
        let _ = self.done.recv_timeout(Duration::from_secs(2));
        let mut guard = self.data.lock().unwrap_or_else(|e| e.into_inner());
        (std::mem::take(&mut guard.0), guard.1)
    }
}

fn kill_tree(child: &mut Child) {
    #[cfg(windows)]
    {
        let _ = background_command("taskkill")
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-TERM", "--", &format!("-{}", child.id())])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        thread::sleep(Duration::from_millis(200));
    }
    let _ = child.kill();
}

// ── Repository ────────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct Repo {
    pub root: PathBuf,
    /// Session folder relative to the root: empty, or `sub/dir/`.
    pub prefix: String,
    pub git_dir: PathBuf,
    /// Differs from `git_dir` in a linked worktree; holds the shared refs.
    pub common_dir: PathBuf,
}

/// The folder whose `.git` git would find first, without starting a process.
fn nearest_git_marker(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .find(|ancestor| ancestor.join(".git").exists())
        .map(Path::to_path_buf)
}

impl Repo {
    /// `Ok(None)` when the folder is not inside a git working tree.
    pub fn open(workdir: &str) -> GitResult<Option<Repo>> {
        static CACHE: OnceLock<Mutex<HashMap<String, (PathBuf, Repo)>>> = OnceLock::new();

        let workdir = expand_path(workdir);
        let dir = PathBuf::from(&workdir);
        if !dir.is_dir() {
            return Err(GitError::with("folderMissing", workdir));
        }

        let marker = nearest_git_marker(&dir);
        let cache = CACHE.get_or_init(Default::default);
        if let Some(marker) = &marker {
            let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((known, repo)) = guard.get(&workdir) {
                if known == marker && repo.git_dir.exists() {
                    return Ok(Some(repo.clone()));
                }
            }
        }

        let mut command = base_command(&dir);
        command.args([
            "rev-parse",
            "--show-toplevel",
            "--absolute-git-dir",
            "--git-common-dir",
            "--show-prefix",
        ]);
        let output = Exec::default().run(command, None)?;
        if !output.success {
            let detail = output.combined();
            // A broken or untrusted repository must not look like a plain folder.
            if marker.is_some() {
                return Err(GitError::with("gitFailed", detail));
            }
            return Ok(None);
        }

        let text = output.text();
        let mut lines = text.lines();
        let mut next = || lines.next().unwrap_or_default().to_string();
        let root = PathBuf::from(next());
        let git_dir = PathBuf::from(next());
        let common_dir = dir.join(next());
        let prefix = next();
        let repo = Repo { root, prefix, git_dir, common_dir };

        if let Some(marker) = marker {
            cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(workdir, (marker, repo.clone()));
        }
        Ok(Some(repo))
    }

    pub fn require(workdir: &str) -> GitResult<Repo> {
        Self::open(workdir)?.ok_or_else(|| GitError::new("notRepository"))
    }

    /// The same repository seen from another worktree root.
    pub fn at_root(root: &Path) -> GitResult<Repo> {
        Self::require(&root.to_string_lossy())
    }

    pub fn to_session_path(&self, repo_path: &str) -> String {
        if let Some(rest) = repo_path.strip_prefix(&self.prefix) {
            return rest.to_string();
        }
        let base: Vec<&str> = self.prefix.split('/').filter(|part| !part.is_empty()).collect();
        let parts: Vec<&str> = repo_path.split('/').collect();
        let shared = base
            .iter()
            .zip(parts.iter().take(parts.len().saturating_sub(1)))
            .take_while(|(a, b)| a == b)
            .count();
        format!("{}{}", "../".repeat(base.len() - shared), parts[shared..].join("/"))
    }

    pub fn to_repo_path(&self, session_path: &str) -> GitResult<String> {
        let invalid = || GitError::with("invalidPath", session_path);
        if session_path.is_empty()
            || session_path.starts_with('/')
            || Path::new(session_path).is_absolute()
            || (cfg!(windows) && session_path.contains(['\\', ':']))
        {
            return Err(invalid());
        }
        let mut parts: Vec<&str> = self.prefix.split('/').filter(|part| !part.is_empty()).collect();
        for part in session_path.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop().ok_or_else(invalid)?;
                }
                other => parts.push(other),
            }
        }
        if parts.is_empty() || parts[0].eq_ignore_ascii_case(".git") {
            return Err(invalid());
        }
        Ok(parts.join("/"))
    }

    pub fn to_repo_paths(&self, session_paths: &[String]) -> GitResult<Vec<String>> {
        session_paths.iter().map(|path| self.to_repo_path(path)).collect()
    }

    pub fn git(&self) -> Git<'_> {
        Git { dir: &self.root, exec: Exec::default() }
    }

    pub fn git_with(&self, exec: Exec) -> Git<'_> {
        Git { dir: &self.root, exec }
    }

    pub fn has_commits(&self) -> GitResult<bool> {
        Ok(self
            .git()
            .run(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])?
            .success)
    }

    /// Merge, rebase, cherry-pick or revert that is waiting for the user.
    pub fn pending_operation(&self) -> Option<&'static str> {
        let exists = |name: &str| self.git_dir.join(name).exists();
        if exists("rebase-merge") || exists("rebase-apply") {
            Some("rebase")
        } else if exists("MERGE_HEAD") {
            Some("merge")
        } else if exists("CHERRY_PICK_HEAD") {
            Some("cherryPick")
        } else if exists("REVERT_HEAD") {
            Some("revert")
        } else {
            None
        }
    }
}

/// Commands that take no path from the app. They run hooks or start other git commands,
/// which would inherit the literal mode: a hook looking for "*.txt" would find nothing, and
/// stash would leave the untracked files it saved in place.
const PATTERN_COMMANDS: [&str; 11] = [
    "check-ignore", "cherry-pick", "commit", "fetch", "merge", "pull", "push", "rebase", "revert",
    "stash", "switch",
];

/// git with settings pinned, so the user's configuration cannot change output
/// formats, open an editor or wait for a terminal prompt.
fn base_command(dir: &Path) -> Command {
    let mut command = background_command("git");
    command
        .current_dir(dir)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_LITERAL_PATHSPECS")
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .env("GIT_MERGE_AUTOEDIT", "no")
        .args([
            "--no-pager",
            "-c",
            "color.ui=false",
            "-c",
            "core.quotePath=false",
            "-c",
            "apply.ignoreWhitespace=no",
        ]);
    command
}

pub struct Git<'a> {
    dir: &'a Path,
    exec: Exec,
}

impl Git<'_> {
    pub fn run(&self, args: &[&str]) -> GitResult<Output> {
        self.run_with_input(args, None)
    }

    /// Returns the output whatever the exit code was. Only a held `index.lock`
    /// is retried: the agent and the app share one index.
    pub fn run_with_input(&self, args: &[&str], stdin: Option<&[u8]>) -> GitResult<Output> {
        let mut delays = LOCK_RETRY_DELAYS_MS.iter();
        loop {
            let mut command = base_command(self.dir);
            if !args.first().is_some_and(|name| PATTERN_COMMANDS.contains(name)) {
                command.env("GIT_LITERAL_PATHSPECS", "1");
            }
            command.args(args);
            let output = self.exec.run(command, stdin)?;
            let locked = !output.success && {
                let stderr = String::from_utf8_lossy(&output.stderr);
                stderr.contains("index.lock") && stderr.contains("File exists")
            };
            match (locked, delays.next()) {
                (true, Some(delay)) => thread::sleep(Duration::from_millis(*delay)),
                (true, None) => return Err(GitError::with("indexLocked", output.combined())),
                (false, _) => return Ok(output),
            }
        }
    }

    pub fn ok(&self, args: &[&str]) -> GitResult<Output> {
        self.ok_with_input(args, None)
    }

    pub fn ok_with_input(&self, args: &[&str], stdin: Option<&[u8]>) -> GitResult<Output> {
        let output = self.run_with_input(args, stdin)?;
        if output.success {
            Ok(output)
        } else {
            Err(GitError::with("gitFailed", output.combined()))
        }
    }

    /// Passes the paths on stdin, so a long list cannot exceed the Windows
    /// command line limit.
    pub fn ok_with_paths(&self, args: &[&str], paths: &[String]) -> GitResult<Output> {
        let mut full = args.to_vec();
        full.extend(["--pathspec-from-file=-", "--pathspec-file-nul"]);
        self.ok_with_input(&full, Some(paths.join("\0").as_bytes()))
    }
}

#[cfg(test)]
pub mod testing {
    use super::*;
    use std::{fs, sync::atomic::AtomicU32};

    /// A throwaway repository, removed on drop.
    pub struct TempRepo {
        pub base: PathBuf,
        pub dir: PathBuf,
    }

    impl TempRepo {
        pub fn empty() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let base = std::env::temp_dir().join(format!(
                "codebar-git-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::SeqCst)
            ));
            let _ = fs::remove_dir_all(&base);
            let dir = base.join("repo");
            fs::create_dir_all(&dir).unwrap();
            let repo = Self { base, dir };
            repo.git(&["init", "-q", "-b", "main"]);
            repo.configure(&repo.dir);
            repo
        }

        pub fn configure(&self, dir: &Path) {
            for (key, value) in [
                ("user.name", "Test"),
                ("user.email", "test@example.invalid"),
                ("commit.gpgsign", "false"),
                ("core.autocrlf", "false"),
                ("core.hooksPath", ".git/hooks"),
            ] {
                git_in(dir, &["config", key, value]);
            }
        }

        pub fn with_commit() -> Self {
            let repo = Self::empty();
            repo.write("a.txt", "one\n");
            repo.commit_all("first");
            repo
        }

        pub fn path(&self) -> String {
            self.dir.to_string_lossy().into_owned()
        }

        pub fn repo(&self) -> Repo {
            Repo::require(&self.path()).unwrap()
        }

        pub fn write(&self, path: &str, content: impl AsRef<[u8]>) {
            let full = self.dir.join(path);
            fs::create_dir_all(full.parent().unwrap()).unwrap();
            fs::write(full, content).unwrap();
        }

        pub fn read(&self, path: &str) -> Vec<u8> {
            fs::read(self.dir.join(path)).unwrap()
        }

        pub fn git(&self, args: &[&str]) -> String {
            git_in(&self.dir, args)
        }

        pub fn commit_all(&self, message: &str) {
            self.git(&["add", "-A"]);
            self.git(&["commit", "-q", "-m", message]);
        }
    }

    impl Drop for TempRepo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    pub fn git_in(dir: &Path, args: &[&str]) -> String {
        let output = background_command("git").current_dir(dir).args(args).output().unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::{testing::TempRepo, *};
    use std::fs;

    fn repo_at(prefix: &str) -> Repo {
        Repo {
            root: PathBuf::from("/r"),
            prefix: prefix.into(),
            git_dir: PathBuf::from("/r/.git"),
            common_dir: PathBuf::from("/r/.git"),
        }
    }

    #[test]
    fn session_paths_round_trip() {
        let repo = repo_at("app/web/");
        for (repo_path, session_path) in [
            ("app/web/src/x.ts", "src/x.ts"),
            ("app/api/y.rs", "../api/y.rs"),
            ("top.md", "../../top.md"),
            ("app/web2/z", "../web2/z"),
        ] {
            assert_eq!(repo.to_session_path(repo_path), session_path);
            assert_eq!(repo.to_repo_path(session_path).unwrap(), repo_path);
        }
        assert_eq!(repo_at("").to_session_path("a/b"), "a/b");
    }

    #[test]
    fn rejects_paths_outside_the_repository() {
        let repo = repo_at("app/");
        for path in ["", "../../x", "/etc/passwd", "../.git/config"] {
            assert_eq!(repo.to_repo_path(path).unwrap_err().code, "invalidPath", "{path}");
        }
    }

    #[test]
    fn plain_folder_is_not_a_repository() {
        let temp = TempRepo::empty();
        let plain = temp.base.join("plain");
        fs::create_dir_all(&plain).unwrap();
        assert!(Repo::open(&plain.to_string_lossy()).unwrap().is_none());
        assert_eq!(
            Repo::open(&temp.base.join("gone").to_string_lossy()).unwrap_err().code,
            "folderMissing"
        );
    }

    #[test]
    fn cancel_and_timeout_stop_the_process() {
        let temp = TempRepo::with_commit();
        // `git cat-file --batch` waits for input until its pipe closes; a shell
        // alias gives a portable sleep on every platform git runs on.
        temp.git(&["config", "alias.nap", "!sleep 20"]);
        let repo = temp.repo();

        let started = Instant::now();
        let short = Exec::default().timeout(Duration::from_millis(300));
        assert_eq!(repo.git_with(short).run(&["nap"]).err().unwrap().code, "timeout");

        let operation = Operation::begin("test-cancel");
        let exec = Exec::long(operation.cancel.clone(), None);
        thread::spawn(|| {
            thread::sleep(Duration::from_millis(300));
            scm_cancel_operation("test-cancel".into());
        });
        assert_eq!(repo.git_with(exec).run(&["nap"]).err().unwrap().code, "cancelled");
        assert!(started.elapsed() < Duration::from_secs(12));
    }

    #[test]
    fn waits_for_a_short_index_lock() {
        let temp = TempRepo::with_commit();
        let lock = temp.dir.join(".git/index.lock");
        fs::write(&lock, "").unwrap();
        let release = lock.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(400));
            let _ = fs::remove_file(release);
        });
        temp.write("b.txt", "b\n");
        temp.repo().git().ok(&["add", "--", "b.txt"]).unwrap();
    }
}
