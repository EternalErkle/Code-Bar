//! Resolving conflicts, and finishing or aborting the operation behind them.

use serde::Serialize;

use super::{
    branch::finish_integration,
    exec::{blocking, Exec, GitError, GitResult, Operation, Repo},
};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictFileVersion {
    label: &'static str,
    content: String,
    is_binary: bool,
    missing: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConflictFilePayload {
    path: String,
    versions: Vec<ConflictFileVersion>,
}

fn version(label: &'static str, bytes: Option<Vec<u8>>) -> ConflictFileVersion {
    let missing = bytes.is_none();
    let bytes = bytes.unwrap_or_default();
    let is_binary = bytes.iter().take(8000).any(|byte| *byte == 0);
    ConflictFileVersion {
        label,
        content: if is_binary {
            String::new()
        } else {
            String::from_utf8_lossy(&bytes).into_owned()
        },
        is_binary,
        missing,
    }
}

/// Object ids for stages 1 (base), 2 (ours) and 3 (theirs).
fn conflict_stages(repo: &Repo, repo_path: &str) -> GitResult<[Option<String>; 3]> {
    let output = repo.git().ok(&["ls-files", "--unmerged", "-z", "--", repo_path])?;
    let mut stages = [None, None, None];
    for record in output.text().split('\0') {
        // "<mode> <object> <stage>\t<path>"
        let Some((info, path)) = record.split_once('\t') else { continue };
        let mut fields = info.split(' ').skip(1);
        let (Some(object), Some(stage)) = (fields.next(), fields.next()) else { continue };
        if path == repo_path {
            if let Some(slot) = stage.parse::<usize>().ok().and_then(|n| stages.get_mut(n - 1)) {
                *slot = Some(object.to_string());
            }
        }
    }
    Ok(stages)
}

fn read_conflict(repo: &Repo, repo_path: &str) -> GitResult<Vec<ConflictFileVersion>> {
    let stages = conflict_stages(repo, repo_path)?;
    let mut versions = Vec::with_capacity(4);
    for (label, object) in ["base", "ours", "theirs"].into_iter().zip(stages) {
        let bytes = match object {
            Some(object) => Some(repo.git().ok(&["cat-file", "blob", &object])?.stdout),
            None => None,
        };
        versions.push(version(label, bytes));
    }
    versions.push(version("working", std::fs::read(repo.root.join(repo_path)).ok()));
    Ok(versions)
}

#[tauri::command]
pub async fn scm_read_conflict(workdir: String, path: String) -> GitResult<ConflictFilePayload> {
    blocking(move || {
        let repo = Repo::require(&workdir)?;
        let versions = read_conflict(&repo, &repo.to_repo_path(&path)?)?;
        Ok(ConflictFilePayload { path, versions })
    })
    .await
}

fn has_conflict_markers(bytes: &[u8]) -> bool {
    let lines = || bytes.split(|byte| *byte == b'\n');
    lines().any(|line| line.starts_with(b"<<<<<<< ")) && lines().any(|line| line.starts_with(b">>>>>>> "))
}

/// `strategy` is `ours`, `theirs`, or `working` to keep the file as it is now.
fn resolve(repo: &Repo, repo_path: &str, strategy: &str, allow_markers: bool) -> GitResult<()> {
    let stages = conflict_stages(repo, repo_path)?;
    if stages.iter().all(Option::is_none) {
        return Err(GitError::new("notConflicted"));
    }
    let side = match strategy {
        "ours" => Some(("--ours", &stages[1])),
        "theirs" => Some(("--theirs", &stages[2])),
        "working" => None,
        other => return Err(GitError::with("internal", format!("strategy: {other}"))),
    };
    let keep = match side {
        Some((flag, Some(_))) => {
            repo.git().ok(&["checkout", flag, "--", repo_path])?;
            true
        }
        // The chosen side deleted the file.
        Some((_, None)) => false,
        None => match std::fs::read(repo.root.join(repo_path)) {
            Ok(bytes) => {
                if !allow_markers && has_conflict_markers(&bytes) {
                    return Err(GitError::new("conflictMarkers"));
                }
                true
            }
            Err(_) => repo.root.join(repo_path).exists(),
        },
    };
    if keep {
        repo.git().ok(&["add", "--", repo_path])?;
    } else {
        repo.git().ok(&["rm", "-q", "-f", "--", repo_path])?;
    }
    Ok(())
}

#[tauri::command]
pub async fn scm_resolve_conflict(
    workdir: String,
    path: String,
    strategy: String,
    allow_markers: bool,
) -> GitResult<()> {
    blocking(move || {
        let repo = Repo::require(&workdir)?;
        resolve(&repo, &repo.to_repo_path(&path)?, &strategy, allow_markers)
    })
    .await
}

fn subcommand(repo: &Repo) -> GitResult<&'static str> {
    match repo.pending_operation() {
        Some("merge") => Ok("merge"),
        Some("rebase") => Ok("rebase"),
        Some("cherryPick") => Ok("cherry-pick"),
        Some("revert") => Ok("revert"),
        _ => Err(GitError::new("nothingPending")),
    }
}

fn continue_operation(repo: &Repo, exec: Exec) -> GitResult<()> {
    let command = subcommand(repo)?;
    super::status::require_no_conflicts(repo)?;
    let output = repo.git_with(exec.uninterrupted()).run(&[command, "--continue"])?;
    finish_integration(repo, output)
}

#[tauri::command]
pub async fn scm_continue_operation(
    app: tauri::AppHandle,
    workdir: String,
    operation_id: String,
) -> GitResult<()> {
    blocking(move || {
        let repo = Repo::require(&workdir)?;
        let operation = Operation::begin(&operation_id);
        let progress = super::actions::progress(&app, &operation_id);
        continue_operation(&repo, Exec::long(operation.cancel.clone(), Some(progress)))
    })
    .await
}

#[tauri::command]
pub async fn scm_abort_operation(workdir: String) -> GitResult<()> {
    blocking(move || {
        let repo = Repo::require(&workdir)?;
        repo.git().ok(&[subcommand(&repo)?, "--abort"])?;
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::super::{exec::testing::TempRepo, status::read_status};
    use super::*;

    /// Two conflicts: `both.txt` changed on both sides, `ours gone.txt` deleted here.
    fn conflicted(command: &str) -> TempRepo {
        let temp = TempRepo::empty();
        temp.write("both.txt", "base\n");
        temp.write("ours gone.txt", "base\n");
        temp.commit_all("base");
        temp.git(&["switch", "-q", "-c", "other"]);
        temp.write("both.txt", "other\n");
        temp.write("ours gone.txt", "other\n");
        temp.commit_all("other");
        temp.git(&["switch", "-q", "main"]);
        temp.write("both.txt", "main\n");
        std::fs::remove_file(temp.dir.join("ours gone.txt")).unwrap();
        temp.commit_all("main");
        let output = temp.repo().git().run(&[command, "other"]).unwrap();
        assert!(!output.success);
        temp
    }

    #[test]
    fn a_deleted_side_can_be_accepted_and_the_merge_finished() {
        let temp = conflicted("merge");
        let repo = temp.repo();
        assert_eq!(read_status(&repo).unwrap().groups.conflicts.len(), 2);
        let versions = read_conflict(&repo, "ours gone.txt").unwrap();
        assert_eq!(versions.iter().map(|v| v.missing).collect::<Vec<_>>(), [false, true, false, false]);

        resolve(&repo, "ours gone.txt", "ours", false).unwrap();
        assert!(!temp.dir.join("ours gone.txt").exists());

        let blocked = continue_operation(&repo, Exec::default()).unwrap_err();
        assert_eq!(blocked.code, "unresolvedConflicts");
        assert_eq!(resolve(&repo, "both.txt", "working", false).unwrap_err().code, "conflictMarkers");
        temp.write("both.txt", "merged\n");
        resolve(&repo, "both.txt", "working", false).unwrap();
        continue_operation(&repo, Exec::default()).unwrap();
        assert_eq!(repo.pending_operation(), None);
        assert_eq!(temp.git(&["status", "--porcelain"]), "");
    }

    #[test]
    fn a_rebase_can_be_continued_without_an_editor() {
        let temp = conflicted("rebase");
        let repo = temp.repo();
        assert_eq!(repo.pending_operation(), Some("rebase"));
        resolve(&repo, "both.txt", "theirs", false).unwrap();
        resolve(&repo, "ours gone.txt", "ours", false).unwrap();
        continue_operation(&repo, Exec::default()).unwrap();
        assert_eq!(temp.git(&["log", "-1", "--format=%s"]), "main");
        assert_eq!(temp.git(&["branch", "--show-current"]), "main");
    }
}
