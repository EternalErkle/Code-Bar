//! Fetch, pull, push and pull requests. Nothing here ever forces a push.

use serde::Serialize;

use super::{
    branch::finish_integration,
    diff::is_safe_revision,
    exec::{blocking, Exec, GitError, GitResult, Operation, Repo},
    status::require_no_conflicts,
};
use crate::util::background_command;

fn config(repo: &Repo, key: &str) -> GitResult<Option<String>> {
    let output = repo.git().run(&["config", "--get", key])?;
    Ok(Some(output.trimmed()).filter(|value| output.success && !value.is_empty()))
}

fn current_branch(repo: &Repo) -> GitResult<String> {
    let output = repo.git().run(&["symbolic-ref", "--quiet", "--short", "HEAD"])?;
    let name = output.trimmed();
    if name.is_empty() {
        Err(GitError::new("detachedHead"))
    } else {
        Ok(name)
    }
}

/// The remote a branch is pushed to, in git's own order of preference.
fn push_remote(repo: &Repo, branch: &str) -> GitResult<String> {
    let remotes = repo.git().ok(&["remote"])?.text();
    let remotes: Vec<&str> = remotes.lines().collect();
    for key in [
        format!("branch.{branch}.pushRemote"),
        "remote.pushDefault".to_string(),
        format!("branch.{branch}.remote"),
    ] {
        if let Some(name) = config(repo, &key)? {
            if remotes.contains(&name.as_str()) {
                return Ok(name);
            }
        }
    }
    match remotes.as_slice() {
        [] => Err(GitError::new("noRemote")),
        [only] => Ok(only.to_string()),
        many if many.contains(&"origin") => Ok("origin".into()),
        _ => Err(GitError::new("remoteUnclear")),
    }
}

/// Always pushes to the branch of the same name. A session branch that started
/// from `origin/main` tracks `main`, and must not be pushed onto it.
fn push(repo: &Repo, exec: Exec) -> GitResult<()> {
    let branch = current_branch(repo)?;
    let remote = push_remote(repo, &branch)?;
    let reference = format!("refs/heads/{branch}");
    let tracks_same_name = config(repo, &format!("branch.{branch}.merge"))?.as_deref()
        == Some(reference.as_str());

    let mut args = vec!["push", "--porcelain", "--progress"];
    if !tracks_same_name {
        args.push("--set-upstream");
    }
    let refspec = format!("{reference}:{reference}");
    args.extend(["--", &remote, &refspec]);
    let output = repo.git_with(exec).run(&args)?;
    if output.success {
        return Ok(());
    }
    let report = output.text();
    let rejected = report
        .lines()
        .any(|line| line.starts_with('!') && line.contains("[rejected]"));
    Err(GitError::with(
        if rejected { "pushRejected" } else { "remoteFailed" },
        output.combined(),
    ))
}

fn fetch(repo: &Repo, exec: Exec) -> GitResult<()> {
    if repo.git().ok(&["remote"])?.trimmed().is_empty() {
        return Err(GitError::new("noRemote"));
    }
    let output = repo.git_with(exec).run(&["fetch", "--progress"])?;
    if output.success {
        Ok(())
    } else {
        Err(GitError::with("remoteFailed", output.combined()))
    }
}

fn pull(repo: &Repo, exec: Exec) -> GitResult<()> {
    let branch = current_branch(repo)?;
    if repo.pending_operation().is_some() {
        return Err(GitError::new("operationPending"));
    }
    require_no_conflicts(repo)?;
    if config(repo, &format!("branch.{branch}.merge"))?.is_none() {
        return Err(GitError::new("noUpstream"));
    }
    let mut args = vec!["pull", "--progress", "--no-edit"];
    // Without a stated preference recent git versions refuse diverged branches.
    let chosen = [format!("branch.{branch}.rebase"), "pull.rebase".into(), "pull.ff".into()];
    let mut has_preference = false;
    for key in &chosen {
        has_preference |= config(repo, key)?.is_some();
    }
    if !has_preference {
        args.push("--no-rebase");
    }
    // Only the download can be cancelled. The pull then has little left to fetch.
    let fetched = repo.git_with(exec.clone()).run(&["fetch", "--progress"])?;
    if !fetched.success {
        return Err(GitError::with("remoteFailed", fetched.combined()));
    }
    let output = repo.git_with(exec.uninterrupted()).run(&args)?;
    finish_integration(repo, output)
}

macro_rules! remote_command {
    ($name:ident, $action:path) => {
        #[tauri::command]
        pub async fn $name(
            app: tauri::AppHandle,
            workdir: String,
            operation_id: String,
        ) -> GitResult<()> {
            blocking(move || {
                let repo = Repo::require(&workdir)?;
                let operation = Operation::begin(&operation_id);
                let progress = super::actions::progress(&app, &operation_id);
                $action(&repo, Exec::long(operation.cancel.clone(), Some(progress)))
            })
            .await
        }
    };
}

remote_command!(scm_push, push);
remote_command!(scm_fetch, fetch);
remote_command!(scm_pull, pull);

// ── Pull requests ─────────────────────────────────────────────────

#[derive(Debug, PartialEq, Eq)]
struct HostedRepo {
    host: String,
    /// `owner/name`, or a longer path on GitLab.
    path: String,
}

/// Reads `https://host/owner/name.git`, `ssh://git@host:22/owner/name` and
/// `git@host:owner/name.git`. Credentials in the URL are dropped.
fn parse_remote_url(url: &str) -> Option<HostedRepo> {
    let url = url.trim();
    let (authority, path) = match url.split_once("://") {
        Some((scheme, rest)) => {
            if !matches!(scheme, "https" | "http" | "ssh" | "git") {
                return None;
            }
            rest.split_once('/')?
        }
        None => {
            let (authority, path) = url.split_once(':')?;
            // "C:/repo" is a local path. No real host has a one-letter name.
            if authority.len() < 2 || authority.contains(['/', '\\']) {
                return None;
            }
            (authority, path)
        }
    };
    let host = authority.rsplit('@').next()?.split(':').next()?;
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let valid = |text: &str| {
        text.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '/' | '~'))
    };
    (!host.is_empty() && path.contains('/') && valid(host) && valid(path)).then(|| HostedRepo {
        host: host.to_ascii_lowercase(),
        path: path.to_string(),
    })
}

fn percent_encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

fn compare_url(repo: &HostedRepo, base: &str, branch: &str) -> String {
    let HostedRepo { host, path } = repo;
    let (base, branch) = (percent_encode(base), percent_encode(branch));
    if host.contains("gitlab") {
        format!(
            "https://{host}/{path}/-/merge_requests/new?merge_request%5Bsource_branch%5D={branch}&merge_request%5Btarget_branch%5D={base}"
        )
    } else if host.contains("bitbucket") {
        format!("https://{host}/{path}/pull-requests/new?source={branch}&dest={base}")
    } else {
        format!("https://{host}/{path}/compare/{base}...{branch}?expand=1")
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequest {
    url: String,
    /// `created`, `existing`, or `browser` when the page still has to be filled in.
    outcome: &'static str,
    /// Why gh could not create it.
    detail: String,
}

fn find_url(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|word| word.starts_with("https://") && word.contains("/pull/"))
        .map(str::to_string)
}

fn create_pull_request(
    repo: &Repo,
    base_branch: &str,
    title: &str,
    body: &str,
    draft: bool,
    exec: Exec,
) -> GitResult<PullRequest> {
    let branch = current_branch(repo)?;
    if !is_safe_revision(base_branch) {
        return Err(GitError::new("invalidBranchName"));
    }
    let remote = push_remote(repo, &branch)?;
    // The base may be given as a remote branch, such as "origin/main".
    let base = base_branch
        .strip_prefix(&format!("{remote}/"))
        .unwrap_or(base_branch);
    if base == branch {
        return Err(GitError::with("alreadyOnBase", base));
    }
    let url = repo.git().ok(&["remote", "get-url", "--push", "--", &remote])?.trimmed();
    let hosted = parse_remote_url(&url).ok_or_else(|| GitError::new("remoteNotHosted"))?;
    push(repo, exec.clone())?;

    let browser = |detail: String| PullRequest {
        url: compare_url(&hosted, base, &branch),
        outcome: "browser",
        detail,
    };
    if hosted.host.contains("gitlab") || hosted.host.contains("bitbucket") {
        return Ok(browser(String::new()));
    }

    // The repository is named explicitly. In a fork gh would otherwise propose
    // the change to the parent project.
    let target = format!("{}/{}", hosted.host, hosted.path);
    let mut command = background_command("gh");
    command
        .current_dir(&repo.root)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1")
        .args(["pr", "create", "--repo", &target, "--head", &branch, "--base", base])
        .args(["--title", title.trim(), "--body-file", "-"]);
    if draft {
        command.arg("--draft");
    }
    let output = match exec.run(command, Some(body.as_bytes())) {
        Ok(output) => output,
        Err(error) if error.code == "cancelled" => return Err(error),
        Err(error) if error.code == "programMissing" => return Ok(browser(String::new())),
        Err(error) => return Ok(browser(error.detail)),
    };
    let text = output.combined();
    Ok(match (output.success, find_url(&text)) {
        (true, Some(url)) => PullRequest { url, outcome: "created", detail: String::new() },
        (false, Some(url)) if text.contains("already exists") => {
            PullRequest { url, outcome: "existing", detail: String::new() }
        }
        _ => browser(text),
    })
}

/// Publishes the branch first when needed.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn scm_create_pull_request(
    app: tauri::AppHandle,
    workdir: String,
    base_branch: String,
    title: String,
    body: String,
    draft: bool,
    operation_id: String,
) -> GitResult<PullRequest> {
    blocking(move || {
        if title.trim().is_empty() {
            return Err(GitError::new("emptyTitle"));
        }
        let repo = Repo::require(&workdir)?;
        let operation = Operation::begin(&operation_id);
        let progress = super::actions::progress(&app, &operation_id);
        let exec = Exec::long(operation.cancel.clone(), Some(progress));
        create_pull_request(&repo, &base_branch, &title, &body, draft, exec)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::super::{
        exec::testing::{git_in, TempRepo},
        status::read_status,
    };
    use super::*;
    use std::path::PathBuf;

    /// A repository, its local bare remote, and a second clone.
    fn with_remote() -> (TempRepo, PathBuf, PathBuf) {
        let temp = TempRepo::with_commit();
        let bare = temp.base.join("remote.git");
        let other = temp.base.join("other");
        git_in(&temp.base, &["init", "-q", "--bare", "-b", "main", &bare.to_string_lossy()]);
        temp.git(&["remote", "add", "origin", &bare.to_string_lossy()]);
        push(&temp.repo(), Exec::default()).unwrap();
        git_in(&temp.base, &["clone", "-q", &bare.to_string_lossy(), &other.to_string_lossy()]);
        temp.configure(&other);
        (temp, bare, other)
    }

    fn commit_in(dir: &std::path::Path, file: &str, text: &str) {
        std::fs::write(dir.join(file), text).unwrap();
        git_in(dir, &["add", "-A"]);
        git_in(dir, &["commit", "-q", "-m", text.trim()]);
    }

    #[test]
    fn publishes_under_the_same_name_even_when_tracking_the_base() {
        let (temp, bare, _) = with_remote();
        let repo = temp.repo();
        assert!(read_status(&repo).unwrap().branch.published);
        let main_before = git_in(&bare, &["rev-parse", "main"]);

        temp.git(&["switch", "-q", "-c", "ci/1/session", "--track", "origin/main"]);
        commit_in(&temp.dir, "b.txt", "b\n");
        assert!(!read_status(&repo).unwrap().branch.published);
        push(&repo, Exec::default()).unwrap();

        assert_eq!(git_in(&bare, &["rev-parse", "main"]), main_before);
        assert_eq!(
            git_in(&bare, &["rev-parse", "ci/1/session"]),
            temp.git(&["rev-parse", "HEAD"])
        );
        let branch = read_status(&repo).unwrap().branch;
        assert!(branch.published);
        assert_eq!((branch.ahead, branch.behind), (0, 0));
    }

    #[test]
    fn rejected_pushes_are_reported_and_never_forced() {
        let (temp, bare, other) = with_remote();
        commit_in(&other, "o.txt", "other\n");
        git_in(&other, &["push", "-q"]);
        commit_in(&temp.dir, "m.txt", "mine\n");
        let repo = temp.repo();
        let before = git_in(&bare, &["rev-parse", "main"]);
        assert_eq!(push(&repo, Exec::default()).unwrap_err().code, "pushRejected");
        assert_eq!(git_in(&bare, &["rev-parse", "main"]), before);

        fetch(&repo, Exec::default()).unwrap();
        let branch = read_status(&repo).unwrap().branch;
        assert_eq!((branch.ahead, branch.behind), (1, 1));
        pull(&repo, Exec::default()).unwrap();
        push(&repo, Exec::default()).unwrap();
        assert_eq!(temp.read("o.txt"), b"other\n");
    }

    #[test]
    fn pull_stops_on_conflicts() {
        let (temp, _, other) = with_remote();
        commit_in(&other, "a.txt", "other\n");
        git_in(&other, &["push", "-q"]);
        commit_in(&temp.dir, "a.txt", "mine\n");
        let repo = temp.repo();
        assert_eq!(pull(&repo, Exec::default()).unwrap_err().code, "stoppedOnConflicts");
        assert_eq!(read_status(&repo).unwrap().groups.conflicts.len(), 1);
    }

    #[test]
    fn explains_a_missing_remote_and_a_detached_head() {
        let temp = TempRepo::with_commit();
        let repo = temp.repo();
        assert_eq!(push(&repo, Exec::default()).unwrap_err().code, "noRemote");
        assert_eq!(fetch(&repo, Exec::default()).unwrap_err().code, "noRemote");
        assert_eq!(pull(&repo, Exec::default()).unwrap_err().code, "noUpstream");
        temp.git(&["checkout", "-q", "--detach"]);
        assert_eq!(push(&repo, Exec::default()).unwrap_err().code, "detachedHead");
    }

    #[test]
    fn reads_remote_urls() {
        let hosted = |host: &str, path: &str| {
            Some(HostedRepo { host: host.into(), path: path.into() })
        };
        for (url, expected) in [
            ("https://github.com/o/r.git", hosted("github.com", "o/r")),
            ("https://user:secret@GitHub.com/o/r", hosted("github.com", "o/r")),
            ("git@github.com:o/r.git", hosted("github.com", "o/r")),
            ("ssh://git@host.example:2222/group/sub/r.git", hosted("host.example", "group/sub/r")),
            ("C:/repos/r.git", None),
            ("/srv/r.git", None),
            ("file:///srv/o/r.git", None),
        ] {
            assert_eq!(parse_remote_url(url), expected, "{url}");
        }
        let repo = parse_remote_url("git@github.com:o/r.git").unwrap();
        assert_eq!(
            compare_url(&repo, "main", "ci/1/a&b"),
            "https://github.com/o/r/compare/main...ci%2F1%2Fa%26b?expand=1"
        );
    }

    #[test]
    fn a_local_remote_cannot_host_a_pull_request() {
        let (temp, _, _) = with_remote();
        temp.git(&["switch", "-q", "-c", "work"]);
        let error =
            create_pull_request(&temp.repo(), "main", "t", "", false, Exec::default()).unwrap_err();
        assert_eq!(error.code, "remoteNotHosted");
    }
}
