//! One refresh of the Source Control tab.

use serde::Serialize;

use super::{
    diff::{is_safe_revision, list_changes, resolve_base_from, FileSummary},
    exec::{blocking, GitError, GitResult, Repo},
};

/// Untracked files are listed one by one, so an unignored dependency folder
/// could otherwise produce hundreds of thousands of rows.
const MAX_UNTRACKED: usize = 2_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScmStatusEntry {
    pub path: String,
    pub kind: &'static str,
    pub staged: bool,
    pub unstaged: bool,
    pub conflicted: bool,
    pub old_path: Option<String>,
    pub submodule: bool,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScmStatusGroups {
    pub conflicts: Vec<ScmStatusEntry>,
    pub staged: Vec<ScmStatusEntry>,
    pub unstaged: Vec<ScmStatusEntry>,
    pub untracked: Vec<ScmStatusEntry>,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchState {
    /// `None` when HEAD is detached.
    pub name: Option<String>,
    /// `None` before the first commit.
    pub head: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// The upstream is a branch of the same name. Anything else, such as a new
    /// branch that merely started from `origin/main`, still has to be published.
    pub published: bool,
}

#[derive(Debug, Default)]
pub struct Status {
    pub branch: BranchState,
    pub groups: ScmStatusGroups,
    pub untracked_total: usize,
}

fn kind_of(letter: char) -> &'static str {
    match letter {
        'A' | 'C' => "added",
        'D' => "deleted",
        'R' => "renamed",
        _ => "modified",
    }
}

/// Parses `git status --porcelain=v2 -z --branch`. Paths stay relative to the
/// repository root.
fn parse_status(bytes: &[u8]) -> Status {
    let text = String::from_utf8_lossy(bytes);
    let mut records = text.split('\0');
    let mut status = Status::default();

    while let Some(record) = records.next() {
        let Some((tag, rest)) = record.split_once(' ') else { continue };
        match tag {
            "#" => {
                let (key, value) = rest.split_once(' ').unwrap_or((rest, ""));
                let branch = &mut status.branch;
                match key {
                    "branch.oid" if value != "(initial)" => branch.head = Some(value.into()),
                    "branch.head" if value != "(detached)" => branch.name = Some(value.into()),
                    "branch.upstream" => branch.upstream = Some(value.into()),
                    "branch.ab" => {
                        let mut counts = value.split(' ').map(|n| {
                            n.trim_start_matches(['+', '-']).parse::<u32>().unwrap_or(0)
                        });
                        branch.ahead = counts.next().unwrap_or(0);
                        branch.behind = counts.next().unwrap_or(0);
                    }
                    _ => {}
                }
            }
            "?" => {
                status.untracked_total += 1;
                if status.groups.untracked.len() < MAX_UNTRACKED {
                    status.groups.untracked.push(ScmStatusEntry {
                        path: rest.into(),
                        kind: "untracked",
                        staged: false,
                        unstaged: false,
                        conflicted: false,
                        old_path: None,
                        submodule: false,
                    });
                }
            }
            "1" | "2" | "u" => {
                // Fixed fields before the path: 7 for "1", 8 for "2", 9 for "u".
                let fixed = match tag {
                    "1" => 7,
                    "2" => 8,
                    _ => 9,
                };
                let mut fields = rest.splitn(fixed + 1, ' ');
                let xy = fields.next().unwrap_or("..");
                let submodule = fields.next().is_some_and(|sub| sub.starts_with('S'));
                let Some(path) = fields.nth(fixed - 2) else { continue };
                let old_path = (tag == "2").then(|| records.next().unwrap_or_default().to_string());
                let mut letters = xy.chars();
                let x = letters.next().unwrap_or('.');
                let y = letters.next().unwrap_or('.');
                let conflicted = tag == "u";
                let entry = |kind: &'static str| ScmStatusEntry {
                    path: path.into(),
                    kind,
                    staged: !conflicted && x != '.',
                    unstaged: !conflicted && y != '.',
                    conflicted,
                    old_path: None,
                    submodule,
                };
                if conflicted {
                    status.groups.conflicts.push(entry("conflicted"));
                    continue;
                }
                if x != '.' {
                    let mut staged = entry(kind_of(x));
                    if x == 'R' {
                        staged.old_path = old_path.clone();
                    }
                    status.groups.staged.push(staged);
                }
                if y != '.' {
                    let mut unstaged = entry(kind_of(y));
                    if y == 'R' {
                        unstaged.old_path = old_path;
                    }
                    status.groups.unstaged.push(unstaged);
                }
            }
            _ => {}
        }
    }
    status
}

/// Paths in the result follow the session path rule of [`super::exec`].
pub fn read_status(repo: &Repo) -> GitResult<Status> {
    let output = repo.git().ok(&[
        "status",
        "--porcelain=v2",
        "-z",
        "--branch",
        "--ahead-behind",
        "--untracked-files=all",
        "--find-renames",
    ])?;
    let mut status = parse_status(&output.stdout);
    let groups = &mut status.groups;
    for entry in groups
        .conflicts
        .iter_mut()
        .chain(&mut groups.staged)
        .chain(&mut groups.unstaged)
        .chain(&mut groups.untracked)
    {
        entry.path = repo.to_session_path(&entry.path);
        entry.old_path = entry.old_path.take().map(|path| repo.to_session_path(&path));
    }

    let branch = &mut status.branch;
    if let (Some(name), Some(upstream)) = (&branch.name, &branch.upstream) {
        // "<remote>/<branch>"; a remote name may contain slashes as well.
        branch.published = upstream
            .strip_suffix(name.as_str())
            .is_some_and(|remote| remote.len() > 1 && remote.ends_with('/'))
            && !upstream_is_other_branch(repo, name)?;
    }
    Ok(status)
}

/// `origin/feature/x` ends with the local name `x` without being its remote copy.
fn upstream_is_other_branch(repo: &Repo, name: &str) -> GitResult<bool> {
    let output = repo
        .git()
        .run(&["config", "--get", &format!("branch.{name}.merge")])?;
    Ok(output.trimmed() != format!("refs/heads/{name}"))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScmRefresh {
    /// False for a plain folder; every other field is then empty.
    repository: bool,
    branch: BranchState,
    groups: ScmStatusGroups,
    untracked_total: usize,
    /// Tracked files that differ from where the session started.
    files: Vec<FileSummary>,
    /// Commit where the session left its base branch.
    merge_base: Option<String>,
    /// Current tip of the base branch.
    base_head: Option<String>,
    pending_operation: Option<&'static str>,
}

#[tauri::command]
pub async fn scm_refresh(workdir: String, base_branch: Option<String>) -> GitResult<ScmRefresh> {
    blocking(move || {
        let Some(repo) = Repo::open(&workdir)? else {
            return Ok(ScmRefresh {
                repository: false,
                branch: BranchState::default(),
                groups: ScmStatusGroups::default(),
                untracked_total: 0,
                files: Vec::new(),
                merge_base: None,
                base_head: None,
                pending_operation: None,
            });
        };
        let status = read_status(&repo)?;
        let base_branch = base_branch.as_deref().map(str::trim);
        let base = resolve_base_from(&repo, status.branch.head.is_some(), base_branch)?;
        let base_head = match base_branch.filter(|name| is_safe_revision(name)) {
            Some(name) if base.merge_base.is_some() => {
                Some(repo.git().ok(&["rev-parse", &format!("{name}^{{commit}}")])?.trimmed())
            }
            _ => None,
        };
        Ok(ScmRefresh {
            repository: true,
            branch: status.branch,
            groups: status.groups,
            untracked_total: status.untracked_total,
            files: list_changes(&repo, &["diff"], &[&base.revision])?,
            merge_base: base.merge_base,
            base_head,
            pending_operation: repo.pending_operation(),
        })
    })
    .await
}

/// Refuses while files are in conflict, before anything is staged or moved.
pub fn require_no_conflicts(repo: &Repo) -> GitResult<Status> {
    let status = read_status(repo)?;
    if status.groups.conflicts.is_empty() {
        Ok(status)
    } else {
        Err(GitError::new("unresolvedConflicts"))
    }
}

#[cfg(test)]
mod tests {
    use super::super::exec::{testing::TempRepo, Repo};
    use super::*;

    fn paths(entries: &[ScmStatusEntry]) -> Vec<(&str, &str)> {
        entries.iter().map(|entry| (entry.path.as_str(), entry.kind)).collect()
    }

    #[test]
    fn reports_odd_names_renames_and_folders() {
        let temp = TempRepo::empty();
        temp.write("with space.txt", "a\n");
        temp.write("日本.txt", "a\n");
        temp.write("before.txt", "1\n2\n3\n4\n");
        temp.commit_all("base");
        temp.write("with space.txt", "b\n");
        temp.write("日本.txt", "b\n");
        temp.git(&["mv", "before.txt", "after.txt"]);
        temp.write("folder/one.txt", "1");
        temp.write("folder/two  spaces", "2");

        let status = read_status(&temp.repo()).unwrap();
        assert_eq!(
            paths(&status.groups.unstaged),
            [("with space.txt", "modified"), ("日本.txt", "modified")]
        );
        assert_eq!(paths(&status.groups.staged), [("after.txt", "renamed")]);
        assert_eq!(status.groups.staged[0].old_path.as_deref(), Some("before.txt"));
        assert_eq!(status.untracked_total, 2);
        assert_eq!(status.branch.name.as_deref(), Some("main"));
        assert!(!status.branch.published);
    }

    #[test]
    fn paths_follow_a_session_in_a_subfolder() {
        let temp = TempRepo::with_commit();
        temp.write("app/x.txt", "x");
        temp.write("app/y.txt", "y");
        let repo = Repo::require(&temp.dir.join("app").to_string_lossy()).unwrap();
        temp.write("a.txt", "two\n");
        let status = read_status(&repo).unwrap();
        assert_eq!(paths(&status.groups.unstaged), [("../a.txt", "modified")]);
        assert_eq!(
            paths(&status.groups.untracked),
            [("x.txt", "untracked"), ("y.txt", "untracked")]
        );
    }

    #[test]
    fn staged_and_unstaged_kinds_are_independent() {
        let temp = TempRepo::with_commit();
        temp.write("n.txt", "1\n");
        temp.git(&["add", "n.txt"]);
        temp.write("n.txt", "2\n");
        let status = read_status(&temp.repo()).unwrap();
        assert_eq!(paths(&status.groups.staged), [("n.txt", "added")]);
        assert_eq!(paths(&status.groups.unstaged), [("n.txt", "modified")]);
    }

    #[test]
    fn unborn_and_detached_heads() {
        let temp = TempRepo::empty();
        let status = read_status(&temp.repo()).unwrap();
        assert_eq!((status.branch.name.as_deref(), status.branch.head), (Some("main"), None));

        temp.write("a.txt", "1");
        temp.commit_all("one");
        temp.git(&["checkout", "-q", "--detach"]);
        let status = read_status(&temp.repo()).unwrap();
        assert!(status.branch.name.is_none());
        assert!(status.branch.head.is_some());
    }
}
