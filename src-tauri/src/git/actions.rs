//! Staging, discarding, committing and stashing.

use serde::Serialize;

use super::{
    diff::{is_safe_revision, parse_patch, read_patch, single_hunk_patch, DiffGroup},
    exec::{blocking, Exec, GitError, GitResult, Operation, ProgressFn, Repo},
    status::require_no_conflicts,
};

// ── Files ─────────────────────────────────────────────────────────

fn stage(repo: &Repo, paths: &[String]) -> GitResult<()> {
    if !paths.is_empty() {
        repo.git().ok_with_paths(&["add", "-A"], paths)?;
    }
    Ok(())
}

fn unstage(repo: &Repo, paths: &[String]) -> GitResult<()> {
    if !paths.is_empty() {
        repo.git().ok_with_paths(&["reset", "-q"], paths)?;
    }
    Ok(())
}

fn discard(repo: &Repo, paths: &[String], untracked: bool) -> GitResult<()> {
    if paths.is_empty() {
        return Ok(());
    }
    if !untracked {
        repo.git().ok_with_paths(&["restore", "--worktree"], paths)?;
        return Ok(());
    }
    let is_dir = |path: &String| {
        repo.root.join(path).symlink_metadata().is_ok_and(|entry| entry.is_dir())
    };
    // The list showed a file. Cleaning a folder of that name would delete files never shown.
    // Repositories inside this one are listed as folders, and git leaves them alone.
    let is_repo = |path: &String| repo.root.join(path).join(".git").exists();
    if paths.iter().any(|path| is_dir(path) && !is_repo(path)) {
        return Err(GitError::new("hunkChanged"));
    }
    // `git clean` takes no path list on stdin, so keep each call well below the
    // Windows command line limit.
    let mut rest = paths;
    while !rest.is_empty() {
        let mut size = 0;
        let count = rest
            .iter()
            .take_while(|path| {
                size += path.len() + 3;
                size < 16_000
            })
            .count()
            .max(1);
        let (batch, tail) = rest.split_at(count);
        let mut args = vec!["clean", "-f", "-q", "--"];
        args.extend(batch.iter().map(String::as_str));
        repo.git().ok(&args)?;
        rest = tail;
    }
    // It does so without an error.
    let left: Vec<&str> = paths.iter().filter(|path| is_dir(path)).map(String::as_str).collect();
    if !left.is_empty() {
        return Err(GitError::with("notDeleted", left.join("\n")));
    }
    Ok(())
}

/// For a rename the caller sends both the new and the old path.
#[tauri::command]
pub async fn scm_stage_paths(workdir: String, paths: Vec<String>) -> GitResult<()> {
    blocking(move || {
        let repo = Repo::require(&workdir)?;
        stage(&repo, &repo.to_repo_paths(&paths)?)
    })
    .await
}

#[tauri::command]
pub async fn scm_unstage_paths(workdir: String, paths: Vec<String>) -> GitResult<()> {
    blocking(move || {
        let repo = Repo::require(&workdir)?;
        unstage(&repo, &repo.to_repo_paths(&paths)?)
    })
    .await
}

#[tauri::command]
pub async fn scm_discard_paths(
    workdir: String,
    paths: Vec<String>,
    untracked: bool,
) -> GitResult<()> {
    blocking(move || {
        let repo = Repo::require(&workdir)?;
        discard(&repo, &repo.to_repo_paths(&paths)?, untracked)
    })
    .await
}

// ── Hunks ─────────────────────────────────────────────────────────

fn apply_hunk(repo: &Repo, repo_path: &str, old: Option<&str>, hunk_id: &str, action: &str) -> GitResult<()> {
    let (group, args): (_, &[&str]) = match action {
        "stage" => (DiffGroup::Unstaged, &["apply", "--cached"]),
        "discard" => (DiffGroup::Unstaged, &["apply", "--reverse"]),
        "unstage" => (DiffGroup::Staged, &["apply", "--cached", "--reverse"]),
        other => return Err(GitError::with("internal", format!("hunk action: {other}"))),
    };
    let (bytes, _) = read_patch(repo, group, None, repo_path, old)?;
    let patch = parse_patch(&bytes);
    let hunk = patch
        .hunks
        .iter()
        .find(|hunk| hunk.complete && hunk.fingerprint() == hunk_id)
        .ok_or_else(|| GitError::new("hunkChanged"))?;
    let single = single_hunk_patch(&patch, hunk, repo_path, action != "stage");
    let mut args = args.to_vec();
    args.extend(["--whitespace=nowarn", "-"]);
    repo.git().ok_with_input(&args, Some(&single))?;
    Ok(())
}

/// `hunk_id` comes from `scm_file_diff`. The action is refused when that exact
/// hunk is no longer part of the diff.
#[tauri::command]
pub async fn scm_apply_hunk(
    workdir: String,
    path: String,
    old_path: Option<String>,
    hunk_id: String,
    action: String,
) -> GitResult<()> {
    blocking(move || {
        let repo = Repo::require(&workdir)?;
        let repo_path = repo.to_repo_path(&path)?;
        let old = old_path.map(|old| repo.to_repo_path(&old)).transpose()?;
        apply_hunk(&repo, &repo_path, old.as_deref(), &hunk_id, &action)
    })
    .await
}

// ── Commit ────────────────────────────────────────────────────────

/// Rewriting HEAD is only safe while nobody else has it.
fn require_private_head(repo: &Repo, base_branch: Option<&str>) -> GitResult<()> {
    if !repo.has_commits()? {
        return Err(GitError::new("noCommits"));
    }
    let remote = repo.git().ok(&[
        "for-each-ref",
        "--count=1",
        "--contains=HEAD",
        "--format=%(refname:short)",
        "refs/remotes",
    ])?;
    if !remote.trimmed().is_empty() {
        return Err(GitError::with("alreadyPushed", remote.trimmed()));
    }
    if let Some(base) = base_branch.map(str::trim).filter(|base| is_safe_revision(base)) {
        let head = repo.git().ok(&["rev-parse", "HEAD"])?.trimmed();
        let merge_base = repo.git().run(&["merge-base", "HEAD", base])?;
        // On the base branch itself HEAD always equals the merge base.
        let current = repo.git().run(&["symbolic-ref", "--quiet", "--short", "HEAD"])?.trimmed();
        if merge_base.success && merge_base.trimmed() == head && current != base {
            return Err(GitError::with("belongsToBase", base));
        }
    }
    Ok(())
}

fn commit(
    repo: &Repo,
    message: &str,
    all: bool,
    amend: bool,
    base_branch: Option<&str>,
    exec: Exec,
) -> GitResult<()> {
    let message = message.trim();
    if message.is_empty() && !amend {
        return Err(GitError::new("emptyMessage"));
    }
    if amend {
        require_private_head(repo, base_branch)?;
    }
    let status = require_no_conflicts(repo)?;
    if all {
        repo.git().ok(&["add", "-A"])?;
    } else if status.groups.staged.is_empty() && !amend && repo.pending_operation().is_none() {
        return Err(GitError::new("nothingStaged"));
    }

    let mut args = vec!["commit"];
    if amend {
        args.push("--amend");
    }
    let git = repo.git_with(exec);
    let output = if message.is_empty() {
        args.push("--no-edit");
        git.run(&args)?
    } else {
        // Verbatim apart from surrounding blank lines: a line starting with "#"
        // is part of the message here, not an editor comment.
        args.extend(["--cleanup=whitespace", "-F", "-"]);
        git.run_with_input(&args, Some(message.as_bytes()))?
    };
    if output.success {
        Ok(())
    } else {
        Err(GitError::with("commitFailed", output.combined()))
    }
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn scm_commit(
    app: tauri::AppHandle,
    workdir: String,
    message: String,
    all: bool,
    amend: bool,
    base_branch: Option<String>,
    operation_id: String,
) -> GitResult<()> {
    blocking(move || {
        let repo = Repo::require(&workdir)?;
        let operation = Operation::begin(&operation_id);
        let exec = Exec::long(operation.cancel.clone(), Some(progress(&app, &operation_id)));
        commit(&repo, &message, all, amend, base_branch.as_deref(), exec)
    })
    .await
}

/// Reports the newest output line of a running operation.
pub fn progress(app: &tauri::AppHandle, operation_id: &str) -> ProgressFn {
    use tauri::Emitter;
    let app = app.clone();
    let id = operation_id.to_string();
    std::sync::Arc::new(move |line: &str| {
        let _ = app.emit(
            "scm-operation-progress",
            serde_json::json!({ "operationId": id, "line": line }),
        );
    })
}

fn undo_last_commit(repo: &Repo, base_branch: Option<&str>) -> GitResult<String> {
    require_private_head(repo, base_branch)?;
    if repo.pending_operation().is_some() {
        return Err(GitError::new("operationPending"));
    }
    let info = repo.git().ok(&["log", "-1", "--no-color", "--format=%P%x00%B"])?.text();
    let (parents, message) = info.split_once('\0').unwrap_or(("", ""));
    match parents.split_whitespace().count() {
        0 => repo.git().ok(&["update-ref", "-d", "HEAD"])?,
        1 => repo.git().ok(&["reset", "--soft", "HEAD~1"])?,
        _ => return Err(GitError::new("undoMergeCommit")),
    };
    Ok(message.trim().to_string())
}

/// Keeps the changes staged and returns the message for reuse.
#[tauri::command]
pub async fn scm_undo_last_commit(
    workdir: String,
    base_branch: Option<String>,
) -> GitResult<String> {
    blocking(move || undo_last_commit(&Repo::require(&workdir)?, base_branch.as_deref())).await
}

// ── Stash ─────────────────────────────────────────────────────────

/// The stash list is shared by all worktrees of a repository, and positions
/// shift. Entries are therefore addressed by commit id.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StashEntry {
    id: String,
    title: String,
    created_at: i64,
}

fn list_stashes(repo: &Repo) -> GitResult<Vec<StashEntry>> {
    let output = repo
        .git()
        .ok(&["stash", "list", "-z", "--no-color", "--format=%H%x1f%ct%x1f%gs"])?;
    Ok(output
        .text()
        .split('\0')
        .filter_map(|record| {
            let mut fields = record.splitn(3, '\x1f');
            Some(StashEntry {
                id: fields.next().filter(|id| !id.is_empty())?.to_string(),
                created_at: fields.next()?.parse().ok()?,
                title: fields.next()?.to_string(),
            })
        })
        .collect())
}

#[tauri::command]
pub async fn scm_list_stashes(workdir: String) -> GitResult<Vec<StashEntry>> {
    blocking(move || list_stashes(&Repo::require(&workdir)?)).await
}

fn stash_push(repo: &Repo, message: &str) -> GitResult<()> {
    let status = require_no_conflicts(repo)?;
    let groups = &status.groups;
    if groups.staged.is_empty() && groups.unstaged.is_empty() && groups.untracked.is_empty() {
        return Err(GitError::new("nothingToStash"));
    }
    let mut args = vec!["stash", "push", "--include-untracked"];
    let message = message.trim();
    if !message.is_empty() {
        args.extend(["-m", message]);
    }
    repo.git().ok(&args)?;
    Ok(())
}

#[tauri::command]
pub async fn scm_stash_push(workdir: String, message: String) -> GitResult<()> {
    blocking(move || stash_push(&Repo::require(&workdir)?, &message)).await
}

fn stash_restore(repo: &Repo, id: &str, action: &str) -> GitResult<()> {
    let index = list_stashes(repo)?
        .iter()
        .position(|entry| entry.id == id)
        .ok_or_else(|| GitError::new("stashMissing"))?;
    let entry = format!("stash@{{{index}}}");
    let action = match action {
        "apply" | "pop" | "drop" => action,
        other => return Err(GitError::with("internal", format!("stash action: {other}"))),
    };
    let output = repo.git().run(&["stash", action, &entry])?;
    if output.success {
        return Ok(());
    }
    // git keeps the entry when its changes do not apply cleanly.
    let conflicted = action != "drop" && require_no_conflicts(repo).is_err();
    Err(GitError::with(
        if conflicted { "stashConflict" } else { "gitFailed" },
        output.combined(),
    ))
}

/// `action` is `apply`, `pop` or `drop`.
#[tauri::command]
pub async fn scm_stash_action(workdir: String, id: String, action: String) -> GitResult<()> {
    blocking(move || stash_restore(&Repo::require(&workdir)?, &id, &action)).await
}

#[cfg(test)]
mod tests {
    use super::super::{exec::testing::TempRepo, status::read_status};
    use super::*;

    #[test]
    fn a_hunk_goes_to_its_own_copy_of_a_repeated_block() {
        let block = ["{", "  a", "  b", "  value", "  c", "  d", "}"];
        let top: Vec<String> = (0..20).map(|n| format!("top{n}")).collect();
        let mut lines: Vec<&str> = top.iter().map(String::as_str).collect();
        for _ in 0..6 {
            lines.extend(block);
        }
        let temp = TempRepo::empty();
        temp.write("f.txt", &format!("{}\n", lines.join("\n")));
        temp.commit_all("base");
        let mut expected = lines.clone();
        expected[20 + 2 * 7 + 3] = "  changed";
        let mut edited = expected.clone();
        // As long as two blocks, so the shifted position is another copy.
        edited.splice(2..2, ["new"; 14]);
        temp.write("f.txt", &format!("{}\n", edited.join("\n")));
        let repo = temp.repo();

        let stage = &hunk_ids(&repo, DiffGroup::Unstaged, "f.txt")[1];
        apply_hunk(&repo, "f.txt", None, stage, "stage").unwrap();
        assert_eq!(temp.git(&["show", ":f.txt"]).trim(), expected.join("\n"));

        let unstage = &hunk_ids(&repo, DiffGroup::Staged, "f.txt")[0];
        apply_hunk(&repo, "f.txt", None, unstage, "unstage").unwrap();
        assert_eq!(temp.git(&["diff", "--cached", "--name-only"]).trim(), "");

        let discard = &hunk_ids(&repo, DiffGroup::Unstaged, "f.txt")[1];
        apply_hunk(&repo, "f.txt", None, discard, "discard").unwrap();
        let mut kept = lines.clone();
        kept.splice(2..2, ["new"; 14]);
        assert_eq!(std::fs::read_to_string(temp.dir.join("f.txt")).unwrap().trim(), kept.join("\n"));
    }

    #[test]
    fn untracked_files_survive_stash_and_pop() {
        let temp = TempRepo::with_commit();
        temp.write("a.txt", "edited\n");
        temp.write("new.txt", "new\n");
        let repo = temp.repo();
        stash_push(&repo, "").unwrap();
        assert!(!temp.dir.join("new.txt").exists());
        let id = list_stashes(&repo).unwrap()[0].id.clone();
        stash_restore(&repo, &id, "pop").unwrap();
        assert!(temp.dir.join("new.txt").exists());
        assert!(list_stashes(&repo).unwrap().is_empty());
    }

    #[test]
    fn deleting_a_file_never_deletes_a_folder() {
        let temp = TempRepo::with_commit();
        temp.write("thing/unseen.txt", "x");
        let repo = temp.repo();
        let error = discard(&repo, &["thing".to_string()], true).unwrap_err();
        assert_eq!(error.code, "hunkChanged");
        assert!(temp.dir.join("thing/unseen.txt").exists());

        temp.git(&["init", "-q", "nested"]);
        let error = discard(&repo, &["nested".to_string()], true).unwrap_err();
        assert_eq!((error.code, error.detail.as_str()), ("notDeleted", "nested"));
    }

    fn hunk_ids(repo: &Repo, group: DiffGroup, path: &str) -> Vec<String> {
        let (bytes, _) = read_patch(repo, group, None, path, None).unwrap();
        parse_patch(&bytes).hunks.iter().map(|hunk| hunk.fingerprint()).collect()
    }

    fn numbered(changes: &[(usize, &str)], eol: &str) -> String {
        (1..=40)
            .map(|n| {
                let line = changes.iter().find(|(at, _)| *at == n).map(|(_, text)| *text);
                format!("{}{eol}", line.map_or(n.to_string(), str::to_string))
            })
            .collect()
    }

    fn strings(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|path| path.to_string()).collect()
    }

    fn plain() -> Exec {
        Exec::default()
    }

    #[test]
    fn deleting_one_untracked_file_leaves_pattern_matches_alone() {
        let temp = TempRepo::with_commit();
        for name in ["[ab].txt", "b.txt", "x y/é.txt"] {
            temp.write(name, "1");
        }
        discard(&temp.repo(), &strings(&["[ab].txt", "x y/é.txt"]), true).unwrap();
        assert!(!temp.dir.join("[ab].txt").exists());
        assert!(!temp.dir.join("x y/é.txt").exists());
        assert!(temp.dir.join("b.txt").exists());
    }

    #[test]
    fn stages_and_unstages_renames_deletes_and_unborn_files() {
        let temp = TempRepo::empty();
        let repo = temp.repo();
        temp.write("one two.txt", "1\n2\n3\n4\n");
        stage(&repo, &strings(&["one two.txt"])).unwrap();
        unstage(&repo, &strings(&["one two.txt"])).unwrap();
        assert_eq!(read_status(&repo).unwrap().untracked_total, 1);

        temp.commit_all("base");
        temp.git(&["mv", "one two.txt", "three.txt"]);
        unstage(&repo, &strings(&["three.txt", "one two.txt"])).unwrap();
        let groups = read_status(&repo).unwrap().groups;
        assert!(groups.staged.is_empty());
        assert_eq!(groups.unstaged[0].kind, "deleted");
        stage(&repo, &strings(&["three.txt", "one two.txt"])).unwrap();
        assert_eq!(read_status(&repo).unwrap().groups.staged[0].kind, "renamed");
    }

    #[test]
    fn hunk_actions_use_the_view_when_the_file_is_partly_staged() {
        let temp = TempRepo::empty();
        temp.write("f.txt", numbered(&[], "\n"));
        temp.commit_all("base");
        temp.write("f.txt", numbered(&[(2, "staged")], "\n"));
        temp.git(&["add", "f.txt"]);
        temp.write("f.txt", numbered(&[(2, "staged"), (20, "middle"), (38, "last")], "\n"));

        let repo = temp.repo();
        let ids = hunk_ids(&repo, DiffGroup::Unstaged, "f.txt");
        assert_eq!(ids.len(), 2);
        apply_hunk(&repo, "f.txt", None, &ids[0], "discard").unwrap();
        assert_eq!(
            temp.read("f.txt"),
            numbered(&[(2, "staged"), (38, "last")], "\n").into_bytes()
        );

        let ids = hunk_ids(&repo, DiffGroup::Unstaged, "f.txt");
        apply_hunk(&repo, "f.txt", None, &ids[0], "stage").unwrap();
        let ids = hunk_ids(&repo, DiffGroup::Staged, "f.txt");
        assert_eq!(ids.len(), 2);
        apply_hunk(&repo, "f.txt", None, &ids[0], "unstage").unwrap();
        assert_eq!(hunk_ids(&repo, DiffGroup::Staged, "f.txt").len(), 1);
    }

    #[test]
    fn a_changed_hunk_is_refused() {
        let temp = TempRepo::with_commit();
        temp.write("a.txt", "two\n");
        let repo = temp.repo();
        let ids = hunk_ids(&repo, DiffGroup::Unstaged, "a.txt");
        temp.write("a.txt", "agent edit\n");
        let error = apply_hunk(&repo, "a.txt", None, &ids[0], "discard").unwrap_err();
        assert_eq!(error.code, "hunkChanged");
        assert_eq!(temp.read("a.txt"), b"agent edit\n");
    }

    #[test]
    fn hunks_keep_crlf_and_other_encodings() {
        for autocrlf in ["false", "true"] {
            let temp = TempRepo::empty();
            temp.write("crlf.txt", numbered(&[], "\r\n"));
            temp.write("latin é.txt", b"caf\xe9\nx\n");
            temp.commit_all("base");
            temp.git(&["config", "core.autocrlf", autocrlf]);
            temp.write("crlf.txt", numbered(&[(3, "three"), (30, "thirty")], "\r\n"));
            temp.write("latin é.txt", b"th\xe9\nx\n");

            let repo = temp.repo();
            let ids = hunk_ids(&repo, DiffGroup::Unstaged, "crlf.txt");
            assert_eq!(ids.len(), 2, "autocrlf={autocrlf}");
            apply_hunk(&repo, "crlf.txt", None, &ids[1], "stage").unwrap();
            let ids = hunk_ids(&repo, DiffGroup::Unstaged, "crlf.txt");
            apply_hunk(&repo, "crlf.txt", None, &ids[0], "discard").unwrap();
            assert_eq!(
                temp.read("crlf.txt"),
                numbered(&[(30, "thirty")], "\r\n").into_bytes(),
                "autocrlf={autocrlf}"
            );

            let ids = hunk_ids(&repo, DiffGroup::Unstaged, "latin é.txt");
            apply_hunk(&repo, "latin é.txt", None, &ids[0], "discard").unwrap();
            // With autocrlf git itself writes CRLF back.
            let mut restored = temp.read("latin é.txt");
            restored.retain(|byte| *byte != b'\r');
            assert_eq!(restored, b"caf\xe9\nx\n");
        }
    }

    #[test]
    fn unstaging_a_hunk_of_a_rename_keeps_the_rename() {
        let temp = TempRepo::empty();
        temp.write("old.txt", numbered(&[], "\n"));
        temp.commit_all("base");
        temp.git(&["mv", "old.txt", "new.txt"]);
        temp.write("new.txt", numbered(&[(5, "five")], "\n"));
        temp.git(&["add", "-A"]);
        let repo = temp.repo();
        let (bytes, _) =
            read_patch(&repo, DiffGroup::Staged, None, "new.txt", Some("old.txt")).unwrap();
        let id = parse_patch(&bytes).hunks[0].fingerprint();
        apply_hunk(&repo, "new.txt", Some("old.txt"), &id, "unstage").unwrap();
        let groups = read_status(&repo).unwrap().groups;
        assert_eq!(groups.staged[0].kind, "renamed");
        assert_eq!(groups.unstaged[0].path, "new.txt");
    }

    #[test]
    fn commit_reports_hook_output_and_keeps_hash_lines() {
        let temp = TempRepo::with_commit();
        let repo = temp.repo();
        temp.write("a.txt", "two\n");
        assert_eq!(
            commit(&repo, "msg", false, false, None, plain()).unwrap_err().code,
            "nothingStaged"
        );
        commit(&repo, "title\n\n# not a comment\n", true, false, None, plain()).unwrap();
        assert_eq!(temp.git(&["log", "-1", "--format=%B"]), "title\n\n# not a comment");

        temp.write(".git/hooks/pre-commit", "#!/bin/sh\necho from-stdout\necho from-stderr >&2\nexit 1\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let hook = temp.dir.join(".git/hooks/pre-commit");
            std::fs::set_permissions(hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        temp.write("a.txt", "three\n");
        let error = commit(&repo, "blocked", true, false, None, plain()).unwrap_err();
        assert_eq!(error.code, "commitFailed");
        assert!(error.detail.contains("from-stdout") && error.detail.contains("from-stderr"));
    }

    #[test]
    fn amend_and_undo_only_touch_private_commits() {
        let temp = TempRepo::with_commit();
        let repo = temp.repo();
        temp.git(&["switch", "-q", "-c", "work"]);
        let code = |result: GitResult<()>| result.unwrap_err().code;
        assert_eq!(code(commit(&repo, "x", false, true, Some("main"), plain())), "belongsToBase");
        assert_eq!(undo_last_commit(&repo, Some("main")).unwrap_err().code, "belongsToBase");

        temp.write("a.txt", "two\n");
        commit(&repo, "second", true, false, Some("main"), plain()).unwrap();
        commit(&repo, "renamed", false, true, Some("main"), plain()).unwrap();
        assert_eq!(undo_last_commit(&repo, Some("main")).unwrap(), "renamed");
        assert_eq!(read_status(&repo).unwrap().groups.staged.len(), 1);

        commit(&repo, "third", false, false, Some("main"), plain()).unwrap();
        temp.git(&["update-ref", "refs/remotes/origin/work", "HEAD"]);
        assert_eq!(undo_last_commit(&repo, Some("main")).unwrap_err().code, "alreadyPushed");
    }

    #[test]
    fn undoing_the_first_commit_leaves_its_files_staged() {
        let temp = TempRepo::with_commit();
        assert_eq!(undo_last_commit(&temp.repo(), None).unwrap(), "first");
        assert_eq!(read_status(&temp.repo()).unwrap().groups.staged[0].kind, "added");
    }

    #[test]
    fn stash_entries_are_found_by_id() {
        let temp = TempRepo::with_commit();
        let repo = temp.repo();
        assert_eq!(stash_push(&repo, "").unwrap_err().code, "nothingToStash");
        for text in ["one-a\n", "one-b\n"] {
            temp.write("a.txt", text);
            stash_push(&repo, text.trim()).unwrap();
        }
        let older = list_stashes(&repo).unwrap().pop().unwrap();
        assert!(older.title.contains("one-a"));
        stash_restore(&repo, &older.id, "pop").unwrap();
        assert_eq!(temp.read("a.txt"), b"one-a\n");
        assert_eq!(list_stashes(&repo).unwrap().len(), 1);
        assert_eq!(stash_restore(&repo, &older.id, "pop").unwrap_err().code, "stashMissing");
    }
}
