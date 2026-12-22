//! Watches a session folder and reports grouped changes to the frontend.
//!
//! Events for paths inside the session folder carry those paths relative to it.
//! Changes elsewhere in the repository, and to git's own state, only ask for a
//! refresh. An event without paths and with `rescan` set means that anything may
//! have changed.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::{Component, Path, PathBuf},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

use notify::{
    event::{ModifyKind, RenameMode},
    Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
};
use serde::Serialize;
use tauri::Emitter;

use super::exec::{blocking, GitError, GitResult, Repo};
use crate::{state::GitWatcherMap, util::expand_path};

/// A batch ends after this much silence.
const QUIET: Duration = Duration::from_millis(300);
/// It also ends after this long, so constant writing cannot hold back updates.
const MAX_BATCH: Duration = Duration::from_millis(1000);
/// This many events close together may have been more than Windows could report.
const BURST_EVENTS: usize = 50;
/// A burst is over after this much silence, or after `MAX_UNSETTLED` at the latest.
const SETTLE: Duration = Duration::from_secs(1);
const MAX_UNSETTLED: Duration = Duration::from_secs(10);

/// Folders that tools write to constantly. They are skipped only when git
/// ignores them, because projects do track folders named `build` or `out`.
const BUSY_DIRS: [&str; 13] = [
    "node_modules",
    "target",
    "dist",
    "build",
    "out",
    ".next",
    ".turbo",
    ".venv",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".gradle",
    ".idea",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Change {
    Create,
    Delete,
    Rename,
    Edit,
}

impl Change {
    fn of(kind: &EventKind) -> Option<Self> {
        match kind {
            EventKind::Create(_) => Some(Self::Create),
            EventKind::Remove(_) => Some(Self::Delete),
            EventKind::Modify(ModifyKind::Name(_)) => Some(Self::Rename),
            // Windows reports every edit as `Any`.
            EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Any) => Some(Self::Edit),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Delete => "delete",
            Self::Rename => "rename",
            Self::Edit => "change",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Place {
    Git,
    /// Relative to the session folder, with forward slashes.
    Session(String),
    /// In the repository but outside the session folder.
    Elsewhere,
}

struct Scope {
    session_root: PathBuf,
    /// Repository root, or the session folder when there is no repository.
    watch_root: PathBuf,
    git_dir: Option<PathBuf>,
    common_dir: Option<PathBuf>,
    repo: Option<Repo>,
    ignored: HashMap<PathBuf, bool>,
}

fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn slashes(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Only state that changes what the tab shows. Objects, logs, locks and the
/// folders of other worktrees change all the time.
fn is_relevant_git_path(relative: &str, shared: bool) -> bool {
    if relative.ends_with(".lock") {
        return false;
    }
    let first = relative.split('/').next().unwrap_or_default();
    if matches!(first, "refs" | "packed-refs" | "reftable") {
        return true;
    }
    !shared
        && matches!(
            first,
            "HEAD"
                | "index"
                | "MERGE_HEAD"
                | "CHERRY_PICK_HEAD"
                | "REVERT_HEAD"
                | "rebase-merge"
                | "rebase-apply"
        )
}

impl Scope {
    fn new(workdir: &str) -> GitResult<Self> {
        let session_root = canonical(Path::new(&expand_path(workdir)));
        let repo = Repo::open(workdir)?;
        Ok(Self {
            watch_root: repo
                .as_ref()
                .map_or_else(|| session_root.clone(), |repo| canonical(&repo.root)),
            git_dir: repo.as_ref().map(|repo| canonical(&repo.git_dir)),
            common_dir: repo.as_ref().map(|repo| canonical(&repo.common_dir)),
            session_root,
            repo,
            ignored: HashMap::new(),
        })
    }

    /// `None` when the path does not matter. Git folders come first: in a normal
    /// checkout they lie inside the working tree.
    fn place(&mut self, path: &Path) -> Option<Place> {
        for (dir, shared) in [(&self.git_dir, false), (&self.common_dir, true)] {
            if let Some(relative) = dir.as_ref().and_then(|dir| path.strip_prefix(dir).ok()) {
                return is_relevant_git_path(&slashes(relative), shared).then_some(Place::Git);
            }
        }
        let relative = path.strip_prefix(&self.watch_root).ok()?;
        if relative.as_os_str().is_empty() {
            return None;
        }
        if relative == Path::new(".git") && self.repo.is_none() {
            // `git init` in a folder that was not a repository.
            return Some(Place::Git);
        }
        if self.is_noise(relative) {
            return None;
        }
        if relative.file_name().is_some_and(|name| name == ".gitignore") {
            self.ignored.clear();
        }
        Some(match path.strip_prefix(&self.session_root) {
            Ok(inside) if inside.as_os_str().is_empty() => return None,
            Ok(inside) => Place::Session(slashes(inside)),
            Err(_) => Place::Elsewhere,
        })
    }

    fn is_noise(&mut self, relative: &Path) -> bool {
        let mut prefix = PathBuf::new();
        for component in relative.components() {
            let Component::Normal(name) = component else { continue };
            prefix.push(name);
            let name = name.to_string_lossy();
            if name == ".git" || name == ".DS_Store" {
                return true;
            }
            if BUSY_DIRS.contains(&name.as_ref()) && self.is_ignored(&prefix) {
                return true;
            }
        }
        false
    }

    fn is_ignored(&mut self, dir: &Path) -> bool {
        if let Some(known) = self.ignored.get(dir) {
            return *known;
        }
        let ignored = self.repo.as_ref().map_or(true, |repo| {
            let dir = format!("{}/", slashes(dir));
            repo.git()
                .run(&["check-ignore", "--quiet", "--", &dir])
                .is_ok_and(|output| output.success)
        });
        self.ignored.insert(dir.to_path_buf(), ignored);
        ignored
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenamePair {
    old_path: String,
    new_path: String,
}

#[derive(Debug, Serialize)]
pub struct WatchBatch {
    /// `create`, `delete`, `rename` or `change`; `batch` for a mixture, and
    /// `git` when no path inside the session folder changed.
    pub event_type: &'static str,
    pub paths: Vec<String>,
    pub reload_dirs: Vec<String>,
    pub path_kinds: BTreeMap<String, &'static str>,
    pub rename_pairs: Vec<RenamePair>,
    pub rescan: bool,
}

#[derive(Default)]
struct Collected {
    events: usize,
    relevant: bool,
    rescan: bool,
    changes: BTreeSet<Change>,
    paths: BTreeSet<String>,
    reload_dirs: BTreeSet<String>,
    renames: Vec<(String, String)>,
    renamed_from: Vec<String>,
    renamed_to: Vec<String>,
}

impl Collected {
    fn add(&mut self, scope: &mut Scope, event: &Event) {
        self.events += 1;
        if event.need_rescan() {
            self.relevant = true;
            self.rescan = true;
            return;
        }
        let Some(change) = Change::of(&event.kind) else { return };
        let mut inside = Vec::new();
        for path in &event.paths {
            let Some(place) = scope.place(path) else { continue };
            // A folder counts as edited whenever an entry in it changes, and that
            // entry has its own event.
            if change == Change::Edit && place != Place::Git && path.is_dir() {
                continue;
            }
            self.relevant = true;
            if let Place::Session(relative) = place {
                inside.push(relative);
            }
        }
        if inside.is_empty() {
            return;
        }

        self.changes.insert(change);
        if change != Change::Edit {
            for path in &inside {
                let parent = path.rsplit_once('/').map_or("", |(parent, _)| parent);
                self.reload_dirs.insert(parent.to_string());
            }
        }
        match event.kind {
            EventKind::Modify(ModifyKind::Name(RenameMode::Both)) if inside.len() == 2 => {
                self.renames.push((inside[0].clone(), inside[1].clone()));
            }
            EventKind::Modify(ModifyKind::Name(RenameMode::From)) => {
                self.renamed_from.extend(inside.iter().cloned());
            }
            EventKind::Modify(ModifyKind::Name(RenameMode::To)) => {
                self.renamed_to.extend(inside.iter().cloned());
            }
            _ => {}
        }
        self.paths.extend(inside);
    }

    fn into_batch(mut self, session_root: &Path) -> WatchBatch {
        // The two halves can only be matched when none is missing.
        if self.renamed_from.len() == self.renamed_to.len() {
            self.renames.extend(self.renamed_from.into_iter().zip(self.renamed_to));
        }
        let path_kinds = self
            .paths
            .iter()
            .filter_map(|path| {
                let metadata = fs::metadata(session_root.join(path)).ok()?;
                Some((path.clone(), if metadata.is_dir() { "dir" } else { "file" }))
            })
            .collect();
        WatchBatch {
            event_type: match (self.changes.len(), self.changes.first()) {
                _ if self.rescan => "batch",
                (0, _) | (_, None) => "git",
                (1, Some(change)) => change.name(),
                _ => "batch",
            },
            paths: self.paths.into_iter().collect(),
            reload_dirs: self.reload_dirs.into_iter().collect(),
            path_kinds,
            rename_pairs: self
                .renames
                .into_iter()
                .map(|(old_path, new_path)| RenamePair { old_path, new_path })
                .collect(),
            rescan: self.rescan,
        }
    }
}

fn collect_batch(scope: &mut Scope, events: &Receiver<Event>, first: Event) -> Collected {
    let started = Instant::now();
    let mut collected = Collected::default();
    collected.add(scope, &first);
    while collected.relevant {
        let left = MAX_BATCH.saturating_sub(started.elapsed()).min(QUIET);
        if left.is_zero() {
            break;
        }
        match events.recv_timeout(left) {
            Ok(next) => collected.add(scope, &next),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
        }
    }
    collected
}

/// Watching ends when the returned watcher is dropped.
fn watch(
    workdir: &str,
    report: impl Fn(WatchBatch) + Send + 'static,
) -> GitResult<RecommendedWatcher> {
    let mut scope = Scope::new(workdir)?;
    let (sender, events) = mpsc::channel::<Event>();
    let failed = |error: notify::Error| GitError::with("watchFailed", error.to_string());
    let mut watcher = RecommendedWatcher::new(
        move |result| {
            if let Ok(event) = result {
                let _ = sender.send(event);
            }
        },
        Config::default(),
    )
    .map_err(failed)?;

    watcher.watch(&scope.watch_root, RecursiveMode::Recursive).map_err(failed)?;
    // A linked worktree keeps its git state outside the folder. Losing one of
    // these only delays a refresh, so a failure is not fatal.
    if let Some(git_dir) = scope.git_dir.as_ref().filter(|dir| !dir.starts_with(&scope.watch_root)) {
        let _ = watcher.watch(git_dir, RecursiveMode::Recursive);
    }
    if let Some(common) = scope
        .common_dir
        .as_ref()
        .filter(|dir| !dir.starts_with(&scope.watch_root) && scope.git_dir.as_ref() != Some(*dir))
    {
        let _ = watcher.watch(common, RecursiveMode::NonRecursive);
        let _ = watcher.watch(&common.join("refs"), RecursiveMode::Recursive);
    }

    thread::spawn(move || {
        // Windows drops events when many files change at once, and notify does not tell.
        // After a burst everything is read again.
        let mut burst = 0;
        let mut burst_started = Instant::now();
        loop {
            let first = if burst == 0 {
                burst_started = Instant::now();
                events.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                events.recv_timeout(SETTLE)
            };
            let settled = match first {
                Ok(first) => {
                    let collected = collect_batch(&mut scope, &events, first);
                    burst += collected.events;
                    if collected.relevant {
                        report(collected.into_batch(&scope.session_root));
                    }
                    burst_started.elapsed() >= MAX_UNSETTLED
                }
                Err(RecvTimeoutError::Timeout) => true,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            if settled {
                if burst >= BURST_EVENTS {
                    let missed = Collected { rescan: true, ..Default::default() };
                    report(missed.into_batch(&scope.session_root));
                }
                burst = 0;
            }
        }
    });
    Ok(watcher)
}

#[tauri::command]
pub async fn start_git_watch(
    app: tauri::AppHandle,
    watchers: tauri::State<'_, GitWatcherMap>,
    session_id: String,
    workdir: String,
) -> GitResult<()> {
    let watchers = watchers.inner().clone();
    blocking(move || {
        let session = session_id.clone();
        let watcher = watch(&workdir, move |batch| {
            let mut payload = serde_json::to_value(batch).unwrap_or_default();
            payload["session_id"] = session.clone().into();
            let _ = app.emit("scm-refresh-requested", payload);
        })?;
        watchers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(session_id, watcher);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn stop_git_watch(
    watchers: tauri::State<'_, GitWatcherMap>,
    session_id: String,
) -> GitResult<bool> {
    let removed = watchers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&session_id);
    // Closing the handles can take a moment, so it happens outside the lock.
    let was_watched = removed.is_some();
    drop(removed);
    Ok(was_watched)
}

#[cfg(test)]
mod tests {
    use super::super::exec::testing::{git_in, TempRepo};
    use super::*;

    fn session(path: &str) -> Option<Place> {
        Some(Place::Session(path.into()))
    }

    #[test]
    fn sorts_paths_by_place() {
        let temp = TempRepo::with_commit();
        temp.write(".gitignore", "node_modules/\n");
        temp.write("app/node_modules/x.js", "");
        temp.write("app/build/tracked.js", "");
        let mut scope = Scope::new(&temp.dir.join("app").to_string_lossy()).unwrap();
        let root = canonical(&temp.dir);
        let mut place = |path: &str| scope.place(&root.join(path));

        assert_eq!(place("app/src/x.ts"), session("src/x.ts"));
        assert_eq!(place("app/build/tracked.js"), session("build/tracked.js"));
        assert_eq!(place("app/node_modules/x.js"), None);
        assert_eq!(place("other/y.ts"), Some(Place::Elsewhere));
        assert_eq!(place(".git/index"), Some(Place::Git));
        assert_eq!(place(".git/refs/heads/main"), Some(Place::Git));
        assert_eq!(place(".git/index.lock"), None);
        assert_eq!(place(".git/objects/ab/cd"), None);
        assert_eq!(place(".git/worktrees/other/index"), None);
    }

    fn start(dir: &Path) -> (RecommendedWatcher, Receiver<WatchBatch>) {
        let (sender, batches) = mpsc::channel();
        let watcher = watch(&dir.to_string_lossy(), move |batch| {
            let _ = sender.send(batch);
        })
        .unwrap();
        thread::sleep(Duration::from_millis(300));
        (watcher, batches)
    }

    /// The first batch that matches. Creating the fixture can produce others.
    fn wait_for(batches: &Receiver<WatchBatch>, matches: impl Fn(&WatchBatch) -> bool) -> WatchBatch {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let batch = batches.recv_timeout(left).expect("no matching batch");
            if matches(&batch) {
                return batch;
            }
        }
    }

    #[test]
    fn many_changes_end_with_a_full_rescan() {
        let temp = TempRepo::with_commit();
        let (_watcher, batches) = start(&temp.dir);
        for n in 0..BURST_EVENTS {
            temp.write(&format!("many/{n}.txt"), "x");
        }
        wait_for(&batches, |batch| batch.rescan && batch.paths.is_empty());
    }

    #[test]
    fn reports_edits_in_place_and_commits() {
        let temp = TempRepo::with_commit();
        let (_watcher, batches) = start(&temp.dir);
        temp.write("a.txt", "edited in place\n");
        let batch = wait_for(&batches, |batch| batch.paths == ["a.txt"]);
        assert_eq!(batch.path_kinds.get("a.txt"), Some(&"file"));

        temp.commit_all("from outside");
        wait_for(&batches, |batch| batch.event_type == "git" && batch.paths.is_empty());
    }

    #[test]
    fn constant_writing_does_not_hold_back_updates() {
        let temp = TempRepo::with_commit();
        let (_watcher, batches) = start(&temp.dir);
        let file = temp.dir.join("busy.txt");
        let writer = thread::spawn(move || {
            for n in 0..40 {
                let _ = fs::write(&file, n.to_string());
                thread::sleep(Duration::from_millis(100));
            }
        });
        let started = Instant::now();
        wait_for(&batches, |batch| batch.paths == ["busy.txt"]);
        assert!(started.elapsed() < Duration::from_millis(3000));
        writer.join().unwrap();
    }

    #[test]
    fn linked_worktrees_and_plain_folders_are_watched() {
        let temp = TempRepo::with_commit();
        let linked = temp.base.join("linked");
        temp.git(&["worktree", "add", "-q", "-b", "work", &linked.to_string_lossy()]);
        let (watcher, batches) = start(&linked);
        git_in(&linked, &["commit", "-q", "--allow-empty", "-m", "empty"]);
        wait_for(&batches, |batch| batch.event_type == "git");
        drop(watcher);

        let plain = temp.base.join("plain");
        fs::create_dir_all(&plain).unwrap();
        let (_watcher, batches) = start(&plain);
        fs::write(plain.join("n.txt"), "1").unwrap();
        wait_for(&batches, |batch| batch.paths == ["n.txt"]);
    }
}
