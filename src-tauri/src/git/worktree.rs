use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use crate::runtime_scope::{is_app_worktree_path, worktree_base_candidates};
use crate::util::{background_command, expand_path, normalize_expanded_path};

/// git and the frontend both accept forward slashes; keep one separator style in stored paths.
fn normalize_slashes(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

// ── 辅助函数 ──────────────────────────────────────────────────────
pub fn session_branch_prefix() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0);
    let token = format!("{:06x}", millis % 0x1000000);
    format!("ci/{token}")
}

pub fn session_branch_name(prefix: &str, session_id: &str) -> String {
    format!("{prefix}/session-{session_id}")
}

/// Windows 保留设备名，不能直接作为目录名
const RESERVED_DIR_NAMES: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// 把用户输入的名称转成文件系统与 git ref 都安全的 slug
pub fn worktree_slug(raw: &str) -> Option<String> {
    let mut slug = String::new();
    let mut pending_dash = false;

    for ch in raw.trim().chars() {
        if ch.is_alphanumeric() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            pending_dash = false;
            slug.extend(ch.to_lowercase());
        } else {
            pending_dash = true;
        }
    }

    if slug.chars().count() > 48 {
        slug = slug.chars().take(48).collect();
    }

    let slug = slug.trim_matches('-').to_string();
    if slug.is_empty() {
        return None;
    }
    if RESERVED_DIR_NAMES.contains(&slug.as_str()) {
        return Some(format!("{slug}-wt"));
    }
    Some(slug)
}

/// 选一个尚未被占用的 worktree 目录，重名时追加序号
///
/// Git refuses a path it still has registered, even when the folder is gone.
fn unique_worktree_path(repo: &Path, base_dir: &str, slug: &str) -> String {
    let registered: Vec<String> = list_worktrees(repo)
        .unwrap_or_default()
        .iter()
        .map(|worktree| comparable_path(Path::new(&worktree.path)))
        .collect();
    let mut candidate = format!("{base_dir}/{slug}");
    let mut suffix = 2_u32;
    while Path::new(&candidate).exists() || registered.contains(&comparable_path(Path::new(&candidate))) {
        candidate = format!("{base_dir}/{slug}-{suffix}");
        suffix += 1;
    }
    candidate
}

/// Failure of a worktree operation. The UI translates `code`; `detail` is raw git or OS output.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeError {
    pub code: &'static str,
    pub detail: String,
}

fn fail<T>(code: &'static str, detail: impl Into<String>) -> Result<T, WorktreeError> {
    Err(WorktreeError {
        code,
        detail: detail.into(),
    })
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, WorktreeError> + Send + 'static,
) -> Result<T, WorktreeError> {
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result,
        Err(error) => fail("internal", error.to_string()),
    }
}

/// Run git and return trimmed stdout, or a `gitFailed` error carrying what git printed.
fn git(dir: &Path, args: &[&str]) -> Result<String, WorktreeError> {
    let output = background_command("git")
        .current_dir(dir)
        .args(args)
        .output();
    let output = match output {
        Ok(output) => output,
        Err(error) => return fail("gitUnavailable", format!("{}: {error}", dir.display())),
    };
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).trim_end().to_string());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let detail = if stderr.is_empty() {
        format!("git {} ({})", args.join(" "), output.status)
    } else {
        stderr
    };
    fail("gitFailed", detail)
}

fn ref_exists(dir: &Path, full_ref: &str) -> bool {
    git(dir, &["show-ref", "--verify", "--quiet", full_ref]).is_ok()
}

pub fn current_branch(dir: &Path) -> Option<String> {
    git(dir, &["symbolic-ref", "--quiet", "--short", "HEAD"])
        .ok()
        .filter(|branch| !branch.is_empty())
}

pub fn default_base_branch(repo_root: &Path) -> Option<String> {
    ["main", "master"]
        .into_iter()
        .find(|name| ref_exists(repo_root, &format!("refs/heads/{name}")))
        .map(ToString::to_string)
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

fn resolve_commit(dir: &Path, revision: &str) -> Option<String> {
    // A leading dash would be read as an option.
    if revision.starts_with('-') {
        return None;
    }
    [
        format!("refs/heads/{revision}"),
        format!("refs/remotes/{revision}"),
        revision.to_string(),
    ]
    .iter()
    .find_map(|name| {
        git(dir, &["rev-parse", "--verify", "--quiet", &format!("{name}^{{commit}}")]).ok()
    })
}

// ── Worktree ownership ────────────────────────────────────────────

/// Canonical form for comparing paths that may differ in case, separators, links or Windows
/// short names. For a missing path, the part that still exists is resolved.
fn comparable_path(path: &Path) -> String {
    let resolved = path
        .ancestors()
        .find_map(|dir| {
            let real = fs::canonicalize(dir).ok()?;
            Some(real.join(path.strip_prefix(dir).ok()?))
        })
        .unwrap_or_else(|| path.to_path_buf());
    let text = resolved.to_string_lossy();
    normalize_expanded_path(text.strip_prefix(r"\\?\").unwrap_or(&text))
}

/// The main repository's `.git` directory for a linked worktree, read from its `.git` file.
fn linked_common_dir(worktree: &Path) -> Option<String> {
    let content = fs::read_to_string(worktree.join(".git")).ok()?;
    let git_dir = worktree.join(content.trim().strip_prefix("gitdir:")?.trim());
    let container = git_dir.parent()?;
    if container.file_name()? != "worktrees" {
        return None;
    }
    Some(comparable_path(container.parent()?))
}

fn repo_common_dir(repo: &Path) -> Option<String> {
    repo.ancestors().find_map(|dir| {
        let git_entry = dir.join(".git");
        if git_entry.is_dir() {
            Some(comparable_path(&git_entry))
        } else {
            linked_common_dir(dir)
        }
    })
}

/// True when `worktree` is a linked worktree of the repository containing `repo`.
pub fn is_linked_worktree_of(repo: &Path, worktree: &Path) -> bool {
    match (repo_common_dir(repo), linked_common_dir(worktree)) {
        (Some(repo_dir), Some(worktree_dir)) => repo_dir == worktree_dir,
        _ => false,
    }
}

// ── Listing ───────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoBranch {
    name: String,
    remote: bool,
    /// Folder that has this branch checked out. Git allows only one per branch.
    checked_out_at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoWorktree {
    path: String,
    branch: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoOptions {
    is_git: bool,
    has_commits: bool,
    current_branch: Option<String>,
    branches: Vec<RepoBranch>,
    /// Linked worktrees that exist on disk, without the main checkout and the repo path itself.
    worktrees: Vec<RepoWorktree>,
}

/// All worktrees of the repo; git lists the main checkout first.
fn list_worktrees(repo: &Path) -> Result<Vec<RepoWorktree>, WorktreeError> {
    let output = git(repo, &["worktree", "list", "--porcelain"])?;
    let mut worktrees: Vec<RepoWorktree> = Vec::new();
    for line in output.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            worktrees.push(RepoWorktree {
                path: path.to_string(),
                branch: None,
            });
        } else if let Some(branch) = line.strip_prefix("branch refs/heads/") {
            if let Some(last) = worktrees.last_mut() {
                last.branch = Some(branch.to_string());
            }
        }
    }
    Ok(worktrees)
}

fn repo_options(repo: &Path) -> Result<RepoOptions, WorktreeError> {
    if !repo.is_dir() {
        return fail("repoMissing", repo.to_string_lossy());
    }
    match git(repo, &["rev-parse", "--is-inside-work-tree"]) {
        Ok(_) => {}
        Err(error) if error.code == "gitUnavailable" => return Err(error),
        Err(_) => return Ok(RepoOptions::default()),
    }

    let worktrees = list_worktrees(repo)?;
    let refs = git(
        repo,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname)",
            "refs/heads",
            "refs/remotes",
        ],
    )?;
    let branches = refs
        .lines()
        .filter_map(|full_ref| {
            if let Some(name) = full_ref.strip_prefix("refs/heads/") {
                return Some(RepoBranch {
                    name: name.to_string(),
                    remote: false,
                    checked_out_at: worktrees
                        .iter()
                        .find(|worktree| worktree.branch.as_deref() == Some(name))
                        .map(|worktree| worktree.path.clone()),
                });
            }
            let name = full_ref.strip_prefix("refs/remotes/")?;
            (!name.ends_with("/HEAD")).then(|| RepoBranch {
                name: name.to_string(),
                remote: true,
                checked_out_at: None,
            })
        })
        .collect();

    let repo_key = comparable_path(repo);
    Ok(RepoOptions {
        is_git: true,
        has_commits: resolve_commit(repo, "HEAD").is_some(),
        current_branch: current_branch(repo),
        branches,
        worktrees: worktrees
            .into_iter()
            .skip(1)
            .filter(|worktree| {
                let path = Path::new(&worktree.path);
                path.is_dir() && comparable_path(path) != repo_key
            })
            .collect(),
    })
}

// ── Creation ──────────────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateIsolationInput {
    repo_path: String,
    session_id: String,
    #[serde(default)]
    name: Option<String>,
    /// Start point of a new branch, and the branch diffs are compared with.
    #[serde(default)]
    base_branch: Option<String>,
    /// Check out this branch instead of creating one.
    #[serde(default)]
    existing_branch: Option<String>,
    /// Attach to this worktree instead of creating one.
    #[serde(default)]
    existing_worktree: Option<String>,
    /// User-chosen parent folder for new worktrees.
    #[serde(default)]
    worktree_location: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionIsolation {
    worktree_path: String,
    branch: Option<String>,
    base_branch: Option<String>,
    owns_worktree: bool,
    owns_branch: bool,
    /// Set when the chosen location could not be used and another one was taken.
    location_fallback: bool,
}

/// Space a drive must have free before a checkout is attempted on it.
const MIN_FREE_BYTES: u64 = 1024 * 1024 * 1024;

#[cfg(windows)]
fn free_bytes(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut available = 0_u64;
    // SAFETY: `wide` is NUL-terminated and `available` outlives the call; null outputs are allowed.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(available)
}

#[cfg(not(windows))]
fn free_bytes(_dir: &Path) -> Option<u64> {
    None
}

/// Create the folder and prove it can be written to. Errors describe why it cannot be used.
fn prepare_worktree_base(base: &Path) -> Result<(), String> {
    let describe = |error: std::io::Error| format!("{}: {error}", base.display());
    fs::create_dir_all(base).map_err(describe)?;
    let probe = base.join(format!(".write-test-{}", std::process::id()));
    fs::write(&probe, b"").map_err(describe)?;
    let _ = fs::remove_file(&probe);
    match free_bytes(base) {
        Some(free) if free < MIN_FREE_BYTES => Err(format!(
            "{}: {} MB free",
            base.display(),
            free / (1024 * 1024)
        )),
        _ => Ok(()),
    }
}

/// What to check out in the new worktree.
enum Checkout {
    NewBranch { prefix: String, commit: String },
    Local(String),
    /// Create a local branch tracking this remote one.
    Tracking { local: String, remote: String },
}

fn resolve_existing_branch(repo: &Path, name: &str) -> Result<Checkout, WorktreeError> {
    let local = if ref_exists(repo, &format!("refs/heads/{name}")) {
        name.to_string()
    } else {
        let remote_ref = format!("refs/remotes/{name}");
        let short = if ref_exists(repo, &remote_ref) {
            git(repo, &["for-each-ref", "--format=%(refname:lstrip=3)", &remote_ref])?
        } else {
            String::new()
        };
        if short.is_empty() {
            return fail("branchNotFound", name);
        }
        if !ref_exists(repo, &format!("refs/heads/{short}")) {
            return Ok(Checkout::Tracking {
                local: short,
                remote: name.to_string(),
            });
        }
        short
    };

    if let Some(user) = list_worktrees(repo)?
        .into_iter()
        .find(|worktree| worktree.branch.as_deref() == Some(local.as_str()))
    {
        return fail("branchInUse", format!("{local}: {}", user.path));
    }
    Ok(Checkout::Local(local))
}

fn attach_existing_worktree(
    repo: &Path,
    path: &str,
    base_branch: Option<String>,
) -> Result<SessionIsolation, WorktreeError> {
    let wanted = comparable_path(Path::new(&expand_path(path)));
    let found = list_worktrees(repo)?.into_iter().find(|worktree| {
        let path = Path::new(&worktree.path);
        path.is_dir() && comparable_path(path) == wanted
    });
    let Some(worktree) = found else {
        return fail("worktreeNotFound", path);
    };
    Ok(SessionIsolation {
        worktree_path: worktree.path,
        branch: worktree.branch,
        base_branch,
        owns_worktree: false,
        owns_branch: false,
        location_fallback: false,
    })
}

/// `path` must be new. A failing post-checkout hook makes git report an error but keep the
/// worktree, which no session would ever refer to.
fn add_worktree(repo: &Path, path: &str, args: &[&str]) -> Result<String, WorktreeError> {
    let mut full = vec!["worktree", "add"];
    full.extend_from_slice(args);
    let result = git(repo, &full);
    if result.is_err() {
        let _ = git(repo, &["worktree", "remove", "--force", path]);
    }
    result
}

fn create_isolation(
    input: CreateIsolationInput,
    bases: Vec<PathBuf>,
    custom_location: bool,
) -> Result<SessionIsolation, WorktreeError> {
    let repo_path = expand_path(&input.repo_path);
    let repo = Path::new(&repo_path);
    if !repo.is_dir() {
        return fail("repoMissing", repo_path.as_str());
    }
    if let Err(error) = git(repo, &["rev-parse", "--is-inside-work-tree"]) {
        return if error.code == "gitUnavailable" {
            Err(error)
        } else {
            fail("notGitRepo", repo_path.as_str())
        };
    }
    let Some(head) = resolve_commit(repo, "HEAD") else {
        return fail("noCommits", repo_path.as_str());
    };

    let requested_base = non_empty(input.base_branch.as_deref());
    if let Some(base) = requested_base {
        if resolve_commit(repo, base).is_none() {
            return fail("baseNotFound", base);
        }
    }

    if let Some(path) = non_empty(input.existing_worktree.as_deref()) {
        let base = requested_base
            .map(ToString::to_string)
            .or_else(|| default_base_branch(repo));
        return attach_existing_worktree(repo, path, base);
    }

    let (checkout, base_branch) = match non_empty(input.existing_branch.as_deref()) {
        Some(name) => {
            let base = requested_base
                .map(ToString::to_string)
                .or_else(|| default_base_branch(repo));
            (resolve_existing_branch(repo, name)?, base)
        }
        None => {
            // With a detached HEAD the commit itself is the only name for the base.
            let base = requested_base
                .map(ToString::to_string)
                .or_else(|| current_branch(repo))
                .unwrap_or_else(|| head.clone());
            let commit = resolve_commit(repo, &base).unwrap_or(head);
            let checkout = Checkout::NewBranch {
                prefix: session_branch_prefix(),
                commit,
            };
            (checkout, Some(base))
        }
    };

    // 目录名来自用户输入的名称；为空或全是非法字符时回落到 session-{id}
    let slug = worktree_slug(input.name.as_deref().unwrap_or_default())
        .unwrap_or_else(|| format!("session-{}", input.session_id));

    let repo_key = format!("{}/", comparable_path(repo).trim_end_matches('/'));
    let mut unusable = Vec::new();
    for (index, base_dir) in bases.iter().enumerate() {
        if comparable_path(base_dir).starts_with(&repo_key) {
            return fail("locationInsideRepo", base_dir.to_string_lossy());
        }
        if let Err(reason) = prepare_worktree_base(base_dir) {
            eprintln!("[worktree] location unusable: {reason}");
            unusable.push(reason);
            continue;
        }

        // 重名时追加序号，而不是强删已存在的目录——它可能属于别的 session
        let worktree_path = unique_worktree_path(repo, &normalize_slashes(base_dir), &slug);
        let dir_name = worktree_path.rsplit('/').next().unwrap_or(&slug).to_string();
        let (branch, owns_branch, result) = match &checkout {
            Checkout::NewBranch { prefix, commit } => {
                let branch = session_branch_name(prefix, &dir_name);
                if ref_exists(repo, &format!("refs/heads/{branch}")) {
                    return fail("branchExists", branch);
                }
                let result = add_worktree(
                    repo,
                    &worktree_path,
                    &["--no-track", "-b", &branch, &worktree_path, commit],
                );
                if result.is_err() {
                    // git creates the branch before the checkout; do not leave it behind.
                    let _ = git(repo, &["branch", "-D", "--", &branch]);
                }
                (branch, true, result)
            }
            Checkout::Local(branch) => (
                branch.clone(),
                false,
                add_worktree(repo, &worktree_path, &[&worktree_path, branch]),
            ),
            Checkout::Tracking { local, remote } => (
                local.clone(),
                false,
                add_worktree(
                    repo,
                    &worktree_path,
                    &["--track", "-b", local, &worktree_path, remote],
                ),
            ),
        };
        result?;

        return Ok(SessionIsolation {
            worktree_path,
            branch: Some(branch),
            base_branch,
            owns_worktree: true,
            owns_branch,
            location_fallback: custom_location && index > 0,
        });
    }
    fail("noUsableLocation", unusable.join("\n"))
}

// ── Removal ───────────────────────────────────────────────────────

/// Work that would be lost, counted before the user decides.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnsavedWork {
    /// Tracked files with staged or unstaged changes.
    dirty: u32,
    untracked: u32,
    /// Files and folders git ignores, such as `.env` or build output.
    ignored: u32,
    /// Commits on the session branch that no remote and not the base branch has.
    unpushed: u32,
    /// Commits of a detached HEAD that no branch or remote has.
    detached: u32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovalTarget {
    session_id: String,
    repo_path: String,
    worktree_path: String,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    base_branch: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovalPreflight {
    session_id: String,
    folder_missing: bool,
    work: UnsavedWork,
    /// Set when the folder could not be inspected, so the counts prove nothing.
    error: Option<WorktreeError>,
}

fn count_status(output: &str) -> (u32, u32, u32) {
    let (mut dirty, mut untracked, mut ignored) = (0, 0, 0);
    let mut records = output.split('\0').filter(|record| !record.is_empty());
    while let Some(record) = records.next() {
        if record.starts_with("??") {
            untracked += 1;
            continue;
        }
        if record.starts_with("!!") {
            ignored += 1;
            continue;
        }
        dirty += 1;
        // Renames and copies carry the original path as a second record.
        if record.bytes().take(2).any(|status| status == b'R' || status == b'C') {
            records.next();
        }
    }
    (dirty, untracked, ignored)
}

fn count_commits(dir: &Path, args: &[&str]) -> Result<u32, WorktreeError> {
    let mut full = vec!["rev-list", "--count"];
    full.extend_from_slice(args);
    let output = git(dir, &full)?;
    output
        .trim()
        .parse()
        .or_else(|_| fail("gitFailed", output))
}

fn inspect_work(target: &RemovalTarget) -> Result<UnsavedWork, WorktreeError> {
    let repo_path = expand_path(&target.repo_path);
    let repo = Path::new(&repo_path);
    let worktree_path = expand_path(&target.worktree_path);
    let worktree = Path::new(&worktree_path);
    let mut work = UnsavedWork::default();

    if worktree.is_dir() {
        // Without this check git would answer for whatever repository encloses the folder.
        if !is_linked_worktree_of(repo, worktree) {
            return fail("notAWorktree", worktree_path.as_str());
        }
        let status = git(
            worktree,
            &[
                "--no-optional-locks",
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--ignored=matching",
            ],
        )?;
        (work.dirty, work.untracked, work.ignored) = count_status(&status);
        if current_branch(worktree).is_none() {
            work.detached =
                count_commits(worktree, &["HEAD", "--not", "--branches", "--remotes"])?;
        }
    }

    if let Some(branch) = non_empty(target.branch.as_deref()) {
        let branch_ref = format!("refs/heads/{branch}");
        if ref_exists(repo, &branch_ref) {
            let base = non_empty(target.base_branch.as_deref())
                .filter(|base| *base != branch)
                .and_then(|base| resolve_commit(repo, base));
            let mut args = vec![branch_ref.as_str(), "--not", "--remotes"];
            args.extend(base.as_deref());
            work.unpushed = count_commits(repo, &args)?;
        }
    }
    Ok(work)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoveWorktreeInput {
    #[serde(flatten)]
    target: RemovalTarget,
    delete_branch: bool,
    /// The counts the user agreed to lose.
    acknowledged: UnsavedWork,
}

/// Waits between attempts on a folder another process still holds.
const LOCK_RETRY_DELAYS_MS: [u64; 5] = [200, 400, 800, 1200, 1600];

fn retry_io(mut action: impl FnMut() -> std::io::Result<()>) -> std::io::Result<()> {
    for delay in LOCK_RETRY_DELAYS_MS {
        if action().is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(delay));
    }
    action()
}

fn remove_worktree(input: &RemoveWorktreeInput) -> Result<(), WorktreeError> {
    let target = &input.target;
    let repo_path = expand_path(&target.repo_path);
    let repo = Path::new(&repo_path);
    let worktree_path = expand_path(&target.worktree_path);
    let worktree = Path::new(&worktree_path);

    if !repo.is_dir() {
        return fail("repoMissing", repo_path.as_str());
    }
    if !is_app_worktree_path(repo, worktree) {
        return fail("notOwned", worktree_path.as_str());
    }
    // An unplugged drive is not a deleted folder.
    if worktree.ancestors().last().is_some_and(|root| !root.exists()) {
        return fail("driveUnavailable", worktree_path.as_str());
    }

    // The session may have kept working while the dialog was open.
    let work = inspect_work(target)?;
    let accepted = &input.acknowledged;
    if work.dirty > accepted.dirty
        || work.untracked > accepted.untracked
        || work.ignored > accepted.ignored
        || work.detached > accepted.detached
        || (input.delete_branch && work.unpushed > accepted.unpushed)
    {
        return fail("changedSincePreflight", worktree_path.as_str());
    }

    // Moving the folder aside first makes a locked folder fail before anything is deleted.
    // `git worktree remove` would empty it and only then report the lock.
    let mut trash = None;
    if worktree.exists() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis())
            .unwrap_or_default();
        let mut name = worktree.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".removing-{stamp}"));
        let moved = worktree.with_file_name(name);
        if let Err(error) = retry_io(|| fs::rename(worktree, &moved)) {
            return fail("folderLocked", format!("{worktree_path}: {error}"));
        }
        trash = Some(moved);
    }

    let registered = list_worktrees(repo).map(|worktrees| {
        let wanted = comparable_path(worktree);
        worktrees
            .iter()
            .any(|entry| comparable_path(Path::new(&entry.path)) == wanted)
    });
    let deregistered = match registered {
        Ok(false) if trash.is_none() => Ok(()),
        // Without its folder, git only drops the registration.
        Ok(_) => git(repo, &["worktree", "remove", "--force", &worktree_path]).map(|_| ()),
        Err(error) => Err(error),
    };
    if let Err(mut error) = deregistered {
        if let Some(moved) = &trash {
            if let Err(restore) = retry_io(|| fs::rename(moved, worktree)) {
                error.detail = format!("{}\n{}: {restore}", error.detail, moved.display());
            }
        }
        return Err(error);
    }

    if let Some(moved) = &trash {
        if let Err(error) = retry_io(|| fs::remove_dir_all(moved)) {
            return fail("leftoverFolder", format!("{}: {error}", moved.display()));
        }
    }

    if input.delete_branch {
        if let Some(branch) = non_empty(target.branch.as_deref()) {
            if ref_exists(repo, &format!("refs/heads/{branch}")) {
                git(repo, &["branch", "-D", "--", branch])?;
            }
        }
    }
    Ok(())
}

// ── Tauri Commands ────────────────────────────────────────────────

/// Branches and worktrees offered by the new-session form.
#[tauri::command]
pub async fn list_repo_options(repo_path: String) -> Result<RepoOptions, WorktreeError> {
    blocking(move || repo_options(Path::new(&expand_path(&repo_path)))).await
}

/// Create or attach the worktree a session runs in. Never falls back to the main checkout.
#[tauri::command]
pub async fn setup_session_worktree(
    input: CreateIsolationInput,
) -> Result<SessionIsolation, WorktreeError> {
    blocking(move || {
        let location = non_empty(input.worktree_location.as_deref()).map(ToString::to_string);
        if let Some(relative) = location.as_deref().filter(|path| !Path::new(&expand_path(path)).is_absolute()) {
            return fail("locationNotAbsolute", relative);
        }
        let repo = expand_path(&input.repo_path);
        let bases = worktree_base_candidates(Path::new(&repo), location.as_deref());
        create_isolation(input, bases, location.is_some())
    })
    .await
}

/// Count work that deleting these sessions would destroy.
#[tauri::command]
pub async fn preflight_session_removal(
    targets: Vec<RemovalTarget>,
) -> Result<Vec<RemovalPreflight>, WorktreeError> {
    blocking(move || {
        Ok(targets
            .into_iter()
            .map(|target| {
                let folder_missing = !Path::new(&expand_path(&target.worktree_path)).is_dir();
                let (work, error) = match inspect_work(&target) {
                    Ok(work) => (work, None),
                    Err(error) => (UnsavedWork::default(), Some(error)),
                };
                RemovalPreflight {
                    session_id: target.session_id,
                    folder_missing,
                    work,
                    error,
                }
            })
            .collect())
    })
    .await
}

/// Delete a session's worktree and, when asked, its branch. The caller stops the session's
/// processes first. Any failure leaves the branch in place.
#[tauri::command]
pub async fn teardown_session_worktree(input: RemoveWorktreeInput) -> Result<(), WorktreeError> {
    blocking(move || remove_worktree(&input)).await
}

/// Which of these folders no longer exist.
#[tauri::command]
pub async fn find_missing_folders(paths: Vec<String>) -> Result<Vec<String>, WorktreeError> {
    blocking(move || {
        Ok(paths
            .into_iter()
            .filter(|path| !Path::new(&expand_path(path)).is_dir())
            .collect())
    })
    .await
}

#[cfg(test)]
pub mod test_support {
    use super::*;

    pub fn run_git(dir: &Path, args: &[&str]) -> String {
        git(dir, args).unwrap_or_else(|error| panic!("git {args:?}: {error:?}"))
    }

    /// Preflight and removal of a session's worktree and branch, as the commands run them.
    pub fn remove_session_worktree(repo: &Path, worktree: &str, branch: &str) -> Result<(), WorktreeError> {
        let target = RemovalTarget {
            session_id: "1".into(),
            repo_path: repo.to_string_lossy().to_string(),
            worktree_path: worktree.to_string(),
            branch: Some(branch.to_string()),
            base_branch: None,
        };
        let acknowledged = inspect_work(&target)?;
        remove_worktree(&RemoveWorktreeInput {
            target,
            delete_branch: true,
            acknowledged,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug_normalizes_spacing_and_case() {
        assert_eq!(worktree_slug("login fix").as_deref(), Some("login-fix"));
        assert_eq!(worktree_slug("  Login   Fix!!  ").as_deref(), Some("login-fix"));
        assert_eq!(worktree_slug("Fix/Auth#2").as_deref(), Some("fix-auth-2"));
    }

    #[test]
    fn slug_rejects_names_with_no_usable_characters() {
        assert_eq!(worktree_slug(""), None);
        assert_eq!(worktree_slug("   "), None);
        assert_eq!(worktree_slug("!!!///"), None);
    }

    #[test]
    fn slug_avoids_windows_reserved_device_names() {
        assert_eq!(worktree_slug("CON").as_deref(), Some("con-wt"));
        assert_eq!(worktree_slug("nul").as_deref(), Some("nul-wt"));
        // 只有完全等于保留名时才加后缀
        assert_eq!(worktree_slug("console").as_deref(), Some("console"));
    }

    #[test]
    fn slug_truncates_without_leaving_trailing_dash() {
        let slug = worktree_slug(&"a".repeat(60)).expect("slug");
        assert_eq!(slug.chars().count(), 48);

        // 截断点正好落在分隔符上：第 48 个字符是横线，必须被去掉
        let awkward = format!("{} tail", "b".repeat(47));
        let slug = worktree_slug(&awkward).expect("slug");
        assert!(!slug.ends_with('-'), "slug ended with dash: {slug}");
        assert_eq!(slug, "b".repeat(47));
    }

    #[test]
    fn unique_path_appends_suffix_instead_of_reusing_existing_dir() {
        let base = std::env::temp_dir().join(format!(
            "code-bar-wt-test-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        fs::create_dir_all(&base).expect("temp base");
        let base_str = base.to_string_lossy().to_string();

        let first = unique_worktree_path(Path::new(&base_str), &base_str, "feature");
        assert!(first.ends_with("feature"), "unexpected first path: {first}");

        // 目录被占用后必须换一个新路径，而不是复用
        fs::create_dir_all(&first).expect("first dir");
        let second = unique_worktree_path(Path::new(&base_str), &base_str, "feature");
        assert_ne!(first, second);
        assert!(second.ends_with("feature-2"), "unexpected second path: {second}");

        fs::create_dir_all(&second).expect("second dir");
        let third = unique_worktree_path(Path::new(&base_str), &base_str, "feature");
        assert!(third.ends_with("feature-3"), "unexpected third path: {third}");

        let _ = fs::remove_dir_all(&base);
    }

    // ── Tests against throwaway repositories ──────────────────────

    struct TempRepo {
        root: PathBuf,
        repo: PathBuf,
    }

    impl TempRepo {
        fn new(label: &str) -> Self {
            let repo = Self::empty(label);
            fs::write(repo.repo.join("a.txt"), "one\n").expect("file");
            repo.git(&["add", "."]);
            repo.git(&["commit", "-q", "-m", "first"]);
            repo
        }

        fn empty(label: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "code-bar-{label}-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .expect("clock")
                    .as_nanos()
            ));
            let repo = root.join("repo");
            fs::create_dir_all(&repo).expect("repo dir");
            let temp = Self { root, repo };
            temp.git(&["init", "-q", "-b", "main"]);
            for (key, value) in [("user.name", "Test"), ("user.email", "test@example.com")] {
                temp.git(&["config", key, value]);
            }
            temp.git(&["config", "commit.gpgsign", "false"]);
            temp
        }

        fn git(&self, args: &[&str]) -> String {
            git(&self.repo, args).unwrap_or_else(|error| panic!("git {args:?}: {error:?}"))
        }

        fn bases(&self) -> Vec<PathBuf> {
            vec![self.root.join("code-bar-worktrees").join("repo-key")]
        }

        fn input(&self, name: &str) -> CreateIsolationInput {
            CreateIsolationInput {
                repo_path: self.repo.to_string_lossy().to_string(),
                session_id: "7".into(),
                name: Some(name.into()),
                base_branch: None,
                existing_branch: None,
                existing_worktree: None,
                worktree_location: None,
            }
        }

        fn create(&self, input: CreateIsolationInput) -> Result<SessionIsolation, WorktreeError> {
            create_isolation(input, self.bases(), false)
        }

        fn target(&self, created: &SessionIsolation) -> RemovalTarget {
            RemovalTarget {
                session_id: "7".into(),
                repo_path: self.repo.to_string_lossy().to_string(),
                worktree_path: created.worktree_path.clone(),
                branch: created.branch.clone(),
                base_branch: created.base_branch.clone(),
            }
        }

        fn has_branch(&self, name: &str) -> bool {
            ref_exists(&self.repo, &format!("refs/heads/{name}"))
        }
    }

    impl Drop for TempRepo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn removal(target: RemovalTarget, delete_branch: bool) -> RemoveWorktreeInput {
        let acknowledged = inspect_work(&target).expect("preflight");
        RemoveWorktreeInput {
            target,
            delete_branch,
            acknowledged,
        }
    }

    #[test]
    fn new_branch_starts_from_the_chosen_base() {
        let repo = TempRepo::new("base");
        repo.git(&["branch", "release"]);
        fs::write(repo.repo.join("a.txt"), "two\n").expect("edit");
        repo.git(&["commit", "-qam", "second"]);

        let mut input = repo.input("Login fix");
        input.base_branch = Some("release".into());
        let created = repo.create(input).expect("create");

        assert!(created.owns_worktree && created.owns_branch);
        assert_eq!(created.base_branch.as_deref(), Some("release"));
        assert!(created.worktree_path.ends_with("/login-fix"));
        let content = fs::read_to_string(Path::new(&created.worktree_path).join("a.txt"));
        assert_eq!(content.expect("file").trim(), "one");
        assert!(is_linked_worktree_of(&repo.repo, Path::new(&created.worktree_path)));
        assert!(!is_linked_worktree_of(&repo.repo, &repo.repo));
    }

    #[test]
    fn existing_branch_and_worktree_are_not_owned() {
        let repo = TempRepo::new("existing");
        repo.git(&["branch", "feature"]);

        let mut input = repo.input("one");
        input.existing_branch = Some("feature".into());
        let created = repo.create(input.clone()).expect("branch checkout");
        assert_eq!(created.branch.as_deref(), Some("feature"));
        assert!(created.owns_worktree && !created.owns_branch);

        // Git allows a branch in one worktree only.
        input.name = Some("two".into());
        assert_eq!(repo.create(input).unwrap_err().code, "branchInUse");

        let mut attach = repo.input("three");
        attach.existing_worktree = Some(created.worktree_path.clone());
        let attached = repo.create(attach).expect("attach");
        assert!(!attached.owns_worktree && !attached.owns_branch);
        assert_eq!(attached.branch.as_deref(), Some("feature"));
        assert_eq!(attached.base_branch.as_deref(), Some("main"));

        let options = repo_options(&repo.repo).expect("options");
        assert!(options.is_git && options.has_commits);
        assert_eq!(options.worktrees.len(), 1);
        assert!(options
            .branches
            .iter()
            .any(|branch| branch.name == "feature" && branch.checked_out_at.is_some()));
    }

    #[test]
    fn missing_paths_compare_by_their_existing_part() {
        let repo = TempRepo::new("compare");
        assert_eq!(
            comparable_path(&repo.repo.join("..").join("gone").join("deeper")),
            comparable_path(&repo.root.join("gone").join("deeper"))
        );
    }

    #[test]
    fn a_folder_deleted_by_hand_does_not_block_its_name() {
        let repo = TempRepo::new("stale");
        let first = repo.create(repo.input("login")).expect("create");
        fs::remove_dir_all(&first.worktree_path).expect("delete by hand");
        let second = repo.create(repo.input("login")).expect("create again");
        assert!(second.worktree_path.ends_with("/login-2"));
    }

    #[test]
    fn a_failing_checkout_hook_leaves_nothing_behind() {
        let repo = TempRepo::new("hook");
        let hooks = repo.repo.join(".git/hooks");
        fs::create_dir_all(&hooks).expect("hooks");
        let hook = hooks.join("post-checkout");
        fs::write(&hook, "#!/bin/sh\nexit 1\n").expect("hook");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("mode");
        }
        assert_eq!(repo.create(repo.input("login")).unwrap_err().code, "gitFailed");
        assert_eq!(list_worktrees(&repo.repo).expect("list").len(), 1);
        let branches = git(&repo.repo, &["branch", "--format=%(refname:short)"]).expect("branches");
        assert_eq!(branches, "main");
    }

    #[test]
    fn failures_are_reported_with_a_code() {
        let repo = TempRepo::new("errors");
        for name in ["missing", "--force"] {
            let mut input = repo.input("x");
            input.base_branch = Some(name.into());
            assert_eq!(repo.create(input).unwrap_err().code, "baseNotFound");
        }
        let inside = vec![repo.repo.join("worktrees")];
        assert_eq!(
            create_isolation(repo.input("x"), inside, true).unwrap_err().code,
            "locationInsideRepo"
        );

        let empty = TempRepo::empty("no-commits");
        assert_eq!(empty.create(empty.input("x")).unwrap_err().code, "noCommits");

        let mut plain = repo.input("x");
        plain.repo_path = repo.root.to_string_lossy().to_string();
        assert_eq!(repo.create(plain).unwrap_err().code, "notGitRepo");
        assert!(!repo_options(&repo.root).expect("options").is_git);
    }

    #[test]
    fn unusable_location_falls_back_to_the_next_one() {
        let repo = TempRepo::new("fallback");
        // A file where the folder should be: it can be neither created nor written to.
        let blocked = repo.root.join("blocked");
        fs::write(&blocked, "").expect("file");
        let mut bases = vec![blocked.join("repo-key")];
        assert_eq!(
            create_isolation(repo.input("x"), bases.clone(), true).unwrap_err().code,
            "noUsableLocation"
        );
        bases.extend(repo.bases());
        let created = create_isolation(repo.input("x"), bases, true).expect("fallback");
        assert!(created.location_fallback);
    }

    #[test]
    fn preflight_counts_everything_that_would_be_lost() {
        let repo = TempRepo::new("preflight");
        let created = repo.create(repo.input("work")).expect("create");
        let worktree = Path::new(&created.worktree_path);
        let target = repo.target(&created);
        assert_eq!(inspect_work(&target).expect("clean"), UnsavedWork::default());

        fs::write(worktree.join("b.txt"), "b\n").expect("file");
        git(worktree, &["add", "."]).expect("add");
        git(worktree, &["commit", "-qm", "work"]).expect("commit");
        git(worktree, &["mv", "a.txt", "renamed.txt"]).expect("rename");
        fs::write(worktree.join("b.txt"), "changed\n").expect("edit");
        fs::create_dir(worktree.join("new")).expect("dir");
        fs::write(worktree.join("new/1.txt"), "").expect("file");
        fs::write(worktree.join("new/2.txt"), "").expect("file");
        fs::write(repo.repo.join(".git/info/exclude"), ".env\n").expect("exclude");
        fs::write(worktree.join(".env"), "secret").expect("file");

        let expected = UnsavedWork {
            dirty: 2,
            untracked: 2,
            ignored: 1,
            unpushed: 1,
            detached: 0,
        };
        assert_eq!(inspect_work(&target).expect("counts"), expected);

        // Changes made after the user agreed must stop the deletion.
        let mut input = removal(target, true);
        input.acknowledged.untracked = 1;
        assert_eq!(remove_worktree(&input).unwrap_err().code, "changedSincePreflight");
        assert!(worktree.is_dir());
    }

    #[test]
    fn removal_keeps_the_branch_unless_asked() {
        let repo = TempRepo::new("remove");
        for (name, delete_branch) in [("keep", false), ("drop", true)] {
            let created = repo.create(repo.input(name)).expect("create");
            let branch = created.branch.clone().expect("branch");
            remove_worktree(&removal(repo.target(&created), delete_branch)).expect("remove");
            assert!(!Path::new(&created.worktree_path).exists());
            assert_eq!(repo.has_branch(&branch), !delete_branch);
        }
        assert_eq!(list_worktrees(&repo.repo).expect("list").len(), 1);
        let leftovers = fs::read_dir(&repo.bases()[0]).expect("base").count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn removal_of_a_missing_folder_drops_the_registration() {
        let repo = TempRepo::new("missing");
        let created = repo.create(repo.input("gone")).expect("create");
        fs::remove_dir_all(&created.worktree_path).expect("delete by hand");
        remove_worktree(&removal(repo.target(&created), false)).expect("remove");
        assert_eq!(list_worktrees(&repo.repo).expect("list").len(), 1);
    }

    #[test]
    fn folders_outside_the_app_location_are_never_removed() {
        let repo = TempRepo::new("foreign");
        let foreign = repo.root.join("mine");
        repo.git(&["worktree", "add", "-q", "-b", "mine", &foreign.to_string_lossy()]);
        let mut target = repo.target(&repo.create(repo.input("x")).expect("create"));
        target.worktree_path = foreign.to_string_lossy().to_string();
        target.branch = Some("mine".into());
        assert_eq!(remove_worktree(&removal(target.clone(), true)).unwrap_err().code, "notOwned");

        // The main checkout is not a linked worktree, whatever its path looks like.
        target.worktree_path = repo.repo.to_string_lossy().to_string();
        assert_eq!(inspect_work(&target).unwrap_err().code, "notAWorktree");
        assert!(foreign.is_dir() && repo.has_branch("mine"));
    }

    #[cfg(windows)]
    #[test]
    fn locked_folder_is_left_complete_and_keeps_its_branch() {
        let repo = TempRepo::new("locked");
        let created = repo.create(repo.input("busy")).expect("create");
        let worktree = PathBuf::from(&created.worktree_path);
        let mut holder = background_command("ping")
            .current_dir(&worktree)
            .args(["-n", "60", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("holder");

        let result = remove_worktree(&removal(repo.target(&created), true));
        let intact = worktree.join("a.txt").is_file() && worktree.join(".git").is_file();
        let _ = holder.kill();
        let _ = holder.wait();

        assert_eq!(result.unwrap_err().code, "folderLocked");
        assert!(intact);
        assert!(repo.has_branch(created.branch.as_deref().expect("branch")));
        remove_worktree(&removal(repo.target(&created), true)).expect("after release");
    }
}
