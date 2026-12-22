//! Branches, and merging between a session branch and its base.

use std::path::{Path, PathBuf};

use serde::Serialize;

use super::{
    diff::is_safe_revision,
    exec::{blocking, Exec, GitError, GitResult, Operation, Repo},
    status::{read_status, require_no_conflicts},
};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchEntry {
    /// `feature/x`, or `origin/feature/x` for a remote branch.
    name: String,
    remote: bool,
    current: bool,
    /// Set when another worktree has the branch checked out. git allows a branch
    /// in one worktree only.
    worktree_path: Option<String>,
}

fn list_branches(repo: &Repo) -> GitResult<Vec<BranchEntry>> {
    let output = repo.git().ok(&[
        "for-each-ref",
        "--sort=-committerdate",
        "--format=%(refname)%1f%(HEAD)%1f%(worktreepath)%1f%(symref)",
        "refs/heads",
        "refs/remotes",
    ])?;
    let text = output.text();
    Ok(text
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\x1f');
            let full = fields.next()?;
            let current = fields.next()? == "*";
            let worktree = fields.next()?;
            // `origin/HEAD` only points at another branch.
            if !fields.next()?.is_empty() {
                return None;
            }
            let (name, remote) = match full.strip_prefix("refs/heads/") {
                Some(name) => (name, false),
                None => (full.strip_prefix("refs/remotes/")?, true),
            };
            Some(BranchEntry {
                name: name.into(),
                remote,
                current,
                worktree_path: (!current && !worktree.is_empty()).then(|| worktree.into()),
            })
        })
        .collect())
}

#[tauri::command]
pub async fn scm_list_branches(workdir: String) -> GitResult<Vec<BranchEntry>> {
    blocking(move || list_branches(&Repo::require(&workdir)?)).await
}

fn switch_branch(repo: &Repo, name: &str, remote: bool) -> GitResult<()> {
    if !is_safe_revision(name) {
        return Err(GitError::new("invalidBranchName"));
    }
    if repo.pending_operation().is_some() {
        return Err(GitError::new("operationPending"));
    }
    if remote {
        repo.git().ok(&["switch", "--track", name])?;
    } else {
        repo.git().ok(&["switch", "--no-guess", name])?;
    }
    Ok(())
}

/// git itself refuses when local changes would be overwritten.
#[tauri::command]
pub async fn scm_switch_branch(workdir: String, name: String, remote: bool) -> GitResult<()> {
    blocking(move || switch_branch(&Repo::require(&workdir)?, &name, remote)).await
}

fn create_branch(repo: &Repo, name: &str) -> GitResult<()> {
    let name = name.trim();
    let valid = is_safe_revision(name)
        && repo.git().run(&["check-ref-format", "--branch", name])?.success;
    if !valid {
        return Err(GitError::new("invalidBranchName"));
    }
    repo.git().ok(&["switch", "--no-track", "-c", name])?;
    Ok(())
}

/// Starts from HEAD and carries uncommitted changes along.
#[tauri::command]
pub async fn scm_create_branch(workdir: String, name: String) -> GitResult<()> {
    blocking(move || create_branch(&Repo::require(&workdir)?, &name)).await
}

// ── Merging ───────────────────────────────────────────────────────

struct BranchLocation {
    sha: String,
    worktree: Option<PathBuf>,
}

fn locate_local_branch(repo: &Repo, name: &str) -> GitResult<BranchLocation> {
    if !is_safe_revision(name) {
        return Err(GitError::new("invalidBranchName"));
    }
    let reference = format!("refs/heads/{name}");
    let output = repo.git().ok(&[
        "for-each-ref",
        "--format=%(refname)%1f%(objectname)%1f%(worktreepath)",
        &reference,
    ])?;
    let text = output.text();
    text.lines()
        .find_map(|line| {
            let mut fields = line.split('\x1f');
            (fields.next()? == reference).then_some(())?;
            let sha = fields.next()?.to_string();
            let worktree = fields.next().filter(|path| !path.is_empty()).map(PathBuf::from);
            Some(BranchLocation { sha, worktree })
        })
        .ok_or_else(|| GitError::with("baseNotLocal", name))
}

fn is_ancestor(repo: &Repo, ancestor: &str, descendant: &str) -> GitResult<bool> {
    Ok(repo
        .git()
        .run(&["merge-base", "--is-ancestor", ancestor, descendant])?
        .success)
}

fn same_folder(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Merges the committed work of the session branch into its base branch.
///
/// The merge runs in the worktree that has the base checked out, and is undone
/// if it conflicts, so that folder is never left half merged. When no worktree
/// has the base checked out, only a fast-forward is possible.
fn merge_into_base(repo: &Repo, base: &str, exec: Exec) -> GitResult<()> {
    if repo.pending_operation().is_some() {
        return Err(GitError::new("operationPending"));
    }
    let head = repo.git().ok(&["rev-parse", "--verify", "HEAD^{commit}"])?.trimmed();
    let branch = repo.git().run(&["symbolic-ref", "--quiet", "--short", "HEAD"])?.trimmed();
    let target = locate_local_branch(repo, base)?;
    if branch == base {
        return Err(GitError::with("alreadyOnBase", base));
    }
    if is_ancestor(repo, &head, &target.sha)? {
        return Err(GitError::new("nothingToMerge"));
    }

    let Some(folder) = target.worktree else {
        if !is_ancestor(repo, &target.sha, &head)? {
            return Err(GitError::with("baseNotCheckedOut", base));
        }
        // The old value makes this fail if the base moved in the meantime.
        repo.git()
            .ok(&["update-ref", &format!("refs/heads/{base}"), &head, &target.sha])?;
        return Ok(());
    };
    if same_folder(&folder, &repo.root) {
        return Err(GitError::with("alreadyOnBase", base));
    }

    let target_repo = Repo::at_root(&folder)?;
    let shown = folder.to_string_lossy().into_owned();
    if target_repo.pending_operation().is_some() {
        return Err(GitError::with("baseBusy", shown));
    }
    let groups = read_status(&target_repo)?.groups;
    if !(groups.staged.is_empty() && groups.unstaged.is_empty() && groups.conflicts.is_empty()) {
        return Err(GitError::with("baseDirty", shown));
    }

    let source = if branch.is_empty() { head.as_str() } else { branch.as_str() };
    let result = target_repo
        .git_with(exec.uninterrupted())
        .run(&["merge", "--no-ff", "--no-edit", source]);
    let failure = match result {
        Ok(output) if output.success => return Ok(()),
        Ok(output) => {
            let conflicts = read_status(&target_repo)?.groups.conflicts;
            if conflicts.is_empty() {
                GitError::with("gitFailed", output.combined())
            } else {
                let names: Vec<String> = conflicts.into_iter().map(|entry| entry.path).collect();
                GitError::with("mergeConflict", names.join("\n"))
            }
        }
        Err(error) => error,
    };
    if target_repo.pending_operation() == Some("merge") {
        target_repo.git().ok(&["merge", "--abort"]).map_err(|error| {
            GitError::with("abortFailed", format!("{shown}\n{}", error.detail))
        })?;
    }
    Err(failure)
}

#[tauri::command]
pub async fn scm_merge_into_base(
    app: tauri::AppHandle,
    workdir: String,
    base_branch: String,
    operation_id: String,
) -> GitResult<()> {
    blocking(move || {
        let repo = Repo::require(&workdir)?;
        let operation = Operation::begin(&operation_id);
        let progress = super::actions::progress(&app, &operation_id);
        merge_into_base(
            &repo,
            &base_branch,
            Exec::long(operation.cancel.clone(), Some(progress)),
        )
    })
    .await
}

/// Brings the base branch into the session branch. Conflicts stay in the session
/// folder, where the user can resolve them.
fn update_from_base(repo: &Repo, base: &str, exec: Exec) -> GitResult<()> {
    if !is_safe_revision(base) {
        return Err(GitError::new("invalidBranchName"));
    }
    if repo.pending_operation().is_some() {
        return Err(GitError::new("operationPending"));
    }
    require_no_conflicts(repo)?;
    if is_ancestor(repo, base, "HEAD")? {
        return Err(GitError::new("nothingToMerge"));
    }
    let output = repo.git_with(exec.uninterrupted()).run(&["merge", "--no-edit", base])?;
    finish_integration(repo, output)
}

/// Tells a stop on conflicts apart from every other failure.
pub fn finish_integration(repo: &Repo, output: super::exec::Output) -> GitResult<()> {
    if output.success {
        return Ok(());
    }
    let conflicted = !read_status(repo)?.groups.conflicts.is_empty();
    Err(GitError::with(
        if conflicted { "stoppedOnConflicts" } else { "gitFailed" },
        output.combined(),
    ))
}

#[tauri::command]
pub async fn scm_update_from_base(
    app: tauri::AppHandle,
    workdir: String,
    base_branch: String,
    operation_id: String,
) -> GitResult<()> {
    blocking(move || {
        let repo = Repo::require(&workdir)?;
        let operation = Operation::begin(&operation_id);
        let progress = super::actions::progress(&app, &operation_id);
        update_from_base(
            &repo,
            &base_branch,
            Exec::long(operation.cancel.clone(), Some(progress)),
        )
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::super::exec::testing::{git_in, TempRepo};
    use super::*;

    /// `main` in the repository folder and `work` in a linked worktree.
    fn with_worktree() -> (TempRepo, PathBuf, Repo) {
        let temp = TempRepo::with_commit();
        let linked = temp.base.join("linked");
        temp.git(&["worktree", "add", "-q", "-b", "work", &linked.to_string_lossy()]);
        let repo = Repo::at_root(&linked).unwrap();
        (temp, linked, repo)
    }

    fn commit_in(dir: &Path, file: &str, text: &str) {
        std::fs::write(dir.join(file), text).unwrap();
        git_in(dir, &["add", "-A"]);
        git_in(dir, &["commit", "-q", "-m", text.trim()]);
    }

    fn merge(repo: &Repo) -> &'static str {
        match merge_into_base(repo, "main", Exec::default()) {
            Ok(()) => "ok",
            Err(error) => error.code,
        }
    }

    #[test]
    fn merges_where_the_base_is_checked_out() {
        let (temp, linked, repo) = with_worktree();
        assert_eq!(merge(&repo), "nothingToMerge");
        commit_in(&linked, "b.txt", "b\n");
        assert_eq!(merge(&repo), "ok");
        assert_eq!(temp.read("b.txt"), b"b\n");
        assert_eq!(git_in(&linked, &["branch", "--show-current"]), "work");
    }

    #[test]
    fn refuses_a_dirty_base_and_undoes_a_conflict() {
        let (temp, linked, repo) = with_worktree();
        commit_in(&linked, "a.txt", "session\n");
        temp.write("a.txt", "local edit\n");
        assert_eq!(merge(&repo), "baseDirty");
        assert_eq!(temp.read("a.txt"), b"local edit\n");

        commit_in(&temp.dir, "a.txt", "main\n");
        let before = temp.git(&["rev-parse", "HEAD"]);
        assert_eq!(merge(&repo), "mergeConflict");
        assert_eq!(temp.git(&["rev-parse", "HEAD"]), before);
        assert_eq!(temp.git(&["status", "--porcelain"]), "");
        assert_eq!(temp.read("a.txt"), b"main\n");

        let error = update_from_base(&repo, "main", Exec::default()).unwrap_err();
        assert_eq!(error.code, "stoppedOnConflicts");
        assert_eq!(repo.pending_operation(), Some("merge"));
    }

    #[test]
    fn fast_forwards_a_base_that_is_not_checked_out() {
        let (temp, linked, repo) = with_worktree();
        commit_in(&linked, "b.txt", "b\n");
        assert_eq!(merge_into_base(&repo, "gone", Exec::default()).unwrap_err().code, "baseNotLocal");
        temp.git(&["switch", "-q", "--detach"]);
        assert_eq!(merge(&repo), "ok");
        assert_eq!(temp.git(&["rev-parse", "main"]), temp.git(&["rev-parse", "work"]));

        temp.git(&["switch", "-q", "main"]);
        commit_in(&temp.dir, "c.txt", "c\n");
        temp.git(&["switch", "-q", "--detach"]);
        commit_in(&linked, "d.txt", "d\n");
        assert_eq!(merge(&repo), "baseNotCheckedOut");
    }

    #[test]
    fn creates_switches_and_lists_branches() {
        let (temp, _linked, _) = with_worktree();
        let repo = temp.repo();
        for name in ["-D", "has space", "a..b", ""] {
            assert_eq!(create_branch(&repo, name).unwrap_err().code, "invalidBranchName", "{name}");
        }
        create_branch(&repo, "topic/é").unwrap();
        let branches = list_branches(&repo).unwrap();
        let find = |name: &str| branches.iter().find(|branch| branch.name == name).unwrap();
        assert!(find("topic/é").current);
        assert!(find("work").worktree_path.is_some());
        switch_branch(&repo, "main", false).unwrap();
        assert!(switch_branch(&repo, "work", false).is_err());
    }
}
