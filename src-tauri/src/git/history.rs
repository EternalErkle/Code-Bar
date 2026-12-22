//! Commit lists.

use serde::Serialize;

use super::{
    diff::{is_safe_revision, list_changes, resolve_base, FileSummary},
    exec::{blocking, GitError, GitResult, Repo},
};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Commit {
    sha: String,
    subject: String,
    author: String,
    /// Seconds since the Unix epoch.
    committed_at: i64,
}

fn log(repo: &Repo, range: &str, skip: u32, limit: u32) -> GitResult<Vec<Commit>> {
    let output = repo.git().ok(&[
        "log",
        "-z",
        "--no-color",
        "--no-show-signature",
        "--format=%H%x1f%ct%x1f%an%x1f%s",
        &format!("--skip={skip}"),
        &format!("--max-count={limit}"),
        range,
        "--",
    ])?;
    Ok(output
        .text()
        .split('\0')
        .filter_map(|record| {
            let mut fields = record.splitn(4, '\x1f');
            Some(Commit {
                sha: fields.next().filter(|sha| !sha.is_empty())?.to_string(),
                committed_at: fields.next()?.parse().ok()?,
                author: fields.next()?.to_string(),
                subject: fields.next()?.to_string(),
            })
        })
        .collect())
}

#[tauri::command]
pub async fn scm_history(workdir: String, skip: u32, limit: u32) -> GitResult<Vec<Commit>> {
    blocking(move || {
        let repo = Repo::require(&workdir)?;
        if !repo.has_commits()? {
            return Ok(Vec::new());
        }
        log(&repo, "HEAD", skip, limit.min(200))
    })
    .await
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionBranch {
    /// Commits made since the session left its base branch, newest first.
    commits: Vec<Commit>,
    files: Vec<FileSummary>,
    /// Commits on the base branch that the session does not have yet.
    behind_base: u32,
}

fn session_branch(repo: &Repo, base_branch: &str) -> GitResult<SessionBranch> {
    let Some(start) = resolve_base(repo, Some(base_branch))?.merge_base else {
        return Ok(SessionBranch::default());
    };
    let behind = repo
        .git()
        .ok(&["rev-list", "--count", &format!("HEAD..{}", base_branch.trim())])?;
    Ok(SessionBranch {
        commits: log(repo, &format!("{start}..HEAD"), 0, 200)?,
        files: list_changes(repo, &["diff"], &[&start, "HEAD"])?,
        behind_base: behind.trimmed().parse().unwrap_or(0),
    })
}

#[tauri::command]
pub async fn scm_session_branch(workdir: String, base_branch: String) -> GitResult<SessionBranch> {
    blocking(move || session_branch(&Repo::require(&workdir)?, &base_branch)).await
}

#[tauri::command]
pub async fn scm_commit_files(workdir: String, sha: String) -> GitResult<Vec<FileSummary>> {
    blocking(move || {
        if !is_safe_revision(&sha) {
            return Err(GitError::new("invalidRevision"));
        }
        let repo = Repo::require(&workdir)?;
        list_changes(&repo, &["show", "--format=", "-m", "--first-parent"], &[&sha])
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::super::exec::testing::TempRepo;
    use super::*;

    #[test]
    fn lists_only_the_commits_of_the_session() {
        let temp = TempRepo::with_commit();
        temp.git(&["switch", "-q", "-c", "work"]);
        temp.write("b.txt", "b\n");
        temp.commit_all("session commit");
        temp.git(&["switch", "-q", "main"]);
        temp.write("c.txt", "c\n");
        temp.commit_all("base moved");
        temp.git(&["switch", "-q", "work"]);
        temp.write("b.txt", "uncommitted\n");

        let branch = session_branch(&temp.repo(), "main").unwrap();
        assert_eq!(branch.commits.len(), 1);
        assert_eq!(branch.commits[0].subject, "session commit");
        assert_eq!(branch.files.len(), 1);
        assert_eq!(branch.behind_base, 1);
        assert_eq!(log(&temp.repo(), "HEAD", 1, 10).unwrap()[0].subject, "first");
    }

    #[test]
    fn lists_files_of_first_and_merge_commits() {
        let temp = TempRepo::with_commit();
        temp.git(&["switch", "-q", "-c", "work"]);
        temp.write("b.txt", "b\n");
        temp.commit_all("work");
        temp.git(&["switch", "-q", "main"]);
        temp.git(&["merge", "-q", "--no-ff", "--no-edit", "work"]);
        let files = |rev: &str| {
            list_changes(&temp.repo(), &["show", "--format=", "-m", "--first-parent"], &[rev])
                .unwrap()
                .into_iter()
                .map(|file| file.path)
                .collect::<Vec<_>>()
        };
        assert_eq!(files("HEAD"), ["b.txt"]);
        assert_eq!(files("HEAD~1"), ["a.txt"]);
    }
}
