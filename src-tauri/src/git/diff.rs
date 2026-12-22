//! Reading diffs: the changed-file list, and the content of one file.
//!
//! Hunk actions rebuild the diff with the same arguments that produced the view
//! ([`patch_args`]) and look the hunk up by fingerprint, so an action can never
//! land on a hunk the user has not seen.

use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
};

use serde::Serialize;

use super::exec::{blocking, Exec, GitError, GitResult, Repo};

const MAX_DIFF_BYTES: usize = 8 * 1024 * 1024;
const MAX_DIFF_LINES: usize = 20_000;
const MAX_LINE_CHARS: usize = 2_000;

/// Options for every patch the app shows or applies.
const PATCH_FLAGS: [&str; 7] = [
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--unified=3",
    "-M",
];

// ── Changed-file list ─────────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSummary {
    pub path: String,
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub additions: u32,
    pub deletions: u32,
    pub binary: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    /// Always empty in lists; content is loaded per file.
    pub hunks: [(); 0],
}

/// Runs a diff command and parses `--raw --numstat -z`. `command` holds the
/// subcommand and its own options; `revisions` come after the format flags.
pub fn list_changes(repo: &Repo, command: &[&str], revisions: &[&str]) -> GitResult<Vec<FileSummary>> {
    let mut args = command.to_vec();
    args.extend(["--raw", "--numstat", "-z", "-M", "--no-ext-diff", "--no-textconv", "--no-color"]);
    args.extend(revisions);
    args.push("--");
    let output = repo.git().ok(&args)?;
    Ok(parse_raw_numstat(&output.stdout)
        .into_iter()
        .map(|mut file| {
            file.path = repo.to_session_path(&file.path);
            file.old_path = file.old_path.map(|path| repo.to_session_path(&path));
            file
        })
        .collect())
}

fn parse_raw_numstat(bytes: &[u8]) -> Vec<FileSummary> {
    let text = String::from_utf8_lossy(bytes);
    let mut fields = text.split('\0');
    let mut files: Vec<FileSummary> = Vec::new();

    while let Some(field) = fields.next() {
        if let Some(raw) = field.strip_prefix(':') {
            // ":<mode> <mode> <sha> <sha> <status>" NUL path [NUL new path]
            let status = raw.rsplit(' ').next().unwrap_or_default();
            let Some(first) = fields.next() else { break };
            let letter = status.chars().next().unwrap_or('M');
            let (path, old_path) = if matches!(letter, 'R' | 'C') {
                let Some(new_path) = fields.next() else { break };
                (new_path.to_string(), Some(first.to_string()))
            } else {
                (first.to_string(), None)
            };
            // An unmerged path is listed twice: once as U, once as M.
            if letter == 'U' || files.iter().any(|file| file.path == path) {
                continue;
            }
            files.push(FileSummary {
                path,
                kind: match letter {
                    'A' | 'C' => "added",
                    'D' => "deleted",
                    'R' => "renamed",
                    _ => "modified",
                },
                additions: 0,
                deletions: 0,
                binary: false,
                old_path,
                hunks: [],
            });
            continue;
        }

        // "<added>\t<deleted>\t<path>", or an empty path followed by old and new
        let mut parts = field.splitn(3, '\t');
        let (Some(added), Some(deleted), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let path = if path.is_empty() {
            let _old = fields.next();
            let Some(new_path) = fields.next() else { break };
            new_path
        } else {
            path
        };
        if let Some(file) = files.iter_mut().find(|file| file.path == path) {
            file.binary = added == "-";
            file.additions = added.parse().unwrap_or(0);
            file.deletions = deleted.parse().unwrap_or(0);
        }
    }
    files
}

/// What the session is compared with: the commit where it left the base branch,
/// or HEAD when there is no usable base. Unborn branches compare with nothing.
pub struct DiffBase {
    pub revision: String,
    pub merge_base: Option<String>,
}

pub fn resolve_base(repo: &Repo, base_branch: Option<&str>) -> GitResult<DiffBase> {
    resolve_base_from(repo, repo.has_commits()?, base_branch)
}

pub fn resolve_base_from(
    repo: &Repo,
    has_commits: bool,
    base_branch: Option<&str>,
) -> GitResult<DiffBase> {
    if !has_commits {
        let output = repo
            .git()
            .ok_with_input(&["hash-object", "-t", "tree", "--stdin"], Some(b""))?;
        return Ok(DiffBase { revision: output.trimmed(), merge_base: None });
    }
    if let Some(base) = base_branch.map(str::trim).filter(|base| is_safe_revision(base)) {
        let output = repo.git().run(&["merge-base", "HEAD", base])?;
        let sha = output.trimmed();
        if output.success && !sha.is_empty() {
            return Ok(DiffBase { revision: sha.clone(), merge_base: Some(sha) });
        }
    }
    Ok(DiffBase { revision: "HEAD".into(), merge_base: None })
}

/// Revisions go into argument lists, so they must not look like options.
pub fn is_safe_revision(value: &str) -> bool {
    !value.is_empty() && !value.starts_with('-') && !value.contains(['\0', '\n'])
}

// ── Patch parsing ─────────────────────────────────────────────────

/// One hunk with the exact bytes git produced.
pub struct RawHunk {
    pub header: Vec<u8>,
    pub body: Vec<Vec<u8>>,
    pub old_start: u32,
    pub new_start: u32,
    /// Index into [`RawPatch::preambles`].
    pub section: usize,
    /// False when the output limit cut the hunk short.
    pub complete: bool,
}

impl RawHunk {
    pub fn fingerprint(&self) -> String {
        let mut hasher = DefaultHasher::new();
        self.section.hash(&mut hasher);
        self.header.hash(&mut hasher);
        self.body.hash(&mut hasher);
        let size: usize = self.body.iter().map(Vec::len).sum();
        format!("{:016x}-{size:x}", hasher.finish())
    }
}

#[derive(Default)]
pub struct RawPatch {
    /// Everything before the first hunk of each file section.
    pub preambles: Vec<Vec<u8>>,
    pub hunks: Vec<RawHunk>,
}

fn split_lines(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes.split_inclusive(|byte| *byte == b'\n')
}

/// Parses `@@ -a,b +c,d @@` into (a, b, c, d).
fn parse_hunk_header(line: &[u8]) -> Option<(u32, u32, u32, u32)> {
    let text = std::str::from_utf8(line.get(..line.len().min(80))?)
        .unwrap_or_else(|e| std::str::from_utf8(&line[..e.valid_up_to()]).unwrap_or_default());
    let mut words = text.strip_prefix("@@ -")?.split(' ');
    let range = |word: &str| -> Option<(u32, u32)> {
        match word.split_once(',') {
            Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
            None => Some((word.parse().ok()?, 1)),
        }
    };
    let (old_start, old_count) = range(words.next()?)?;
    let (new_start, new_count) = range(words.next()?.strip_prefix('+')?)?;
    Some((old_start, old_count, new_start, new_count))
}

/// Line counts from the header decide where a hunk ends. Content such as a
/// deleted `-- comment` looks like a file header otherwise.
pub fn parse_patch(bytes: &[u8]) -> RawPatch {
    let mut patch = RawPatch::default();
    let mut old_left = 0u32;
    let mut new_left = 0u32;

    for line in split_lines(bytes) {
        if old_left > 0 || new_left > 0 {
            let Some(hunk) = patch.hunks.last_mut() else { break };
            match line.first() {
                Some(b'+') => new_left = new_left.saturating_sub(1),
                Some(b'-') => old_left = old_left.saturating_sub(1),
                Some(b'\\') => {}
                _ => {
                    old_left = old_left.saturating_sub(1);
                    new_left = new_left.saturating_sub(1);
                }
            }
            hunk.body.push(line.to_vec());
            hunk.complete = old_left == 0 && new_left == 0 && line.ends_with(b"\n");
            continue;
        }

        if line.starts_with(b"\\") {
            if let Some(hunk) = patch.hunks.last_mut() {
                hunk.body.push(line.to_vec());
            }
            continue;
        }
        if line.starts_with(b"diff --git ") {
            patch.preambles.push(line.to_vec());
            continue;
        }
        if patch.preambles.is_empty() {
            continue;
        }
        if let Some((old_start, old_count, new_start, new_count)) = parse_hunk_header(line) {
            old_left = old_count;
            new_left = new_count;
            patch.hunks.push(RawHunk {
                header: line.to_vec(),
                body: Vec::new(),
                old_start,
                new_start,
                section: patch.preambles.len() - 1,
                complete: old_count == 0 && new_count == 0,
            });
            continue;
        }
        if let Some(preamble) = patch.preambles.last_mut() {
            preamble.extend_from_slice(line);
        }
    }
    patch
}

fn preamble_has(preamble: &[u8], prefix: &str) -> bool {
    split_lines(preamble).any(|line| line.starts_with(prefix.as_bytes()))
}

/// C-style quoting as `git apply` reads it. Always quoted, so spaces, quotes and
/// non-ASCII names need no special cases.
fn quote_path(prefix: &str, path: &str) -> String {
    let mut quoted = format!("\"{prefix}");
    for byte in path.bytes() {
        match byte {
            b'"' => quoted.push_str("\\\""),
            b'\\' => quoted.push_str("\\\\"),
            0x20..=0x7e => quoted.push(byte as char),
            _ => quoted.push_str(&format!("\\{byte:03o}")),
        }
    }
    quoted.push('"');
    quoted
}

/// A patch holding one hunk. Added and deleted files keep git's own header. For
/// other files the header is rebuilt, because the original may also carry a
/// rename or a mode change that the user did not select.
///
/// Git starts looking at the line of the new side, which is off by whatever earlier hunks
/// add or remove. In a file with repeated blocks that can be a different block, so both
/// sides name the line in the version being patched.
pub fn single_hunk_patch(patch: &RawPatch, hunk: &RawHunk, repo_path: &str, reverse: bool) -> Vec<u8> {
    let preamble = &patch.preambles[hunk.section];
    let mut bytes = if preamble_has(preamble, "new file mode ")
        || preamble_has(preamble, "deleted file mode ")
    {
        preamble.clone()
    } else {
        let old = quote_path("a/", repo_path);
        let new = quote_path("b/", repo_path);
        format!("diff --git {old} {new}\n--- {old}\n+++ {new}\n").into_bytes()
    };
    match parse_hunk_header(&hunk.header) {
        Some((old_start, old_count, new_start, new_count)) if old_count > 0 && new_count > 0 => {
            let start = if reverse { new_start } else { old_start };
            bytes.extend(format!("@@ -{start},{old_count} +{start},{new_count} @@\n").bytes());
        }
        _ => bytes.extend_from_slice(&hunk.header),
    }
    for line in &hunk.body {
        bytes.extend_from_slice(line);
    }
    bytes
}

// ── One file for display ──────────────────────────────────────────

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiffLine {
    #[serde(rename = "type")]
    kind: &'static str,
    content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    old_line_no: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    new_line_no: Option<u32>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    no_newline: bool,
}

#[derive(Debug, Serialize)]
pub struct DiffHunk {
    header: String,
    lines: Vec<DiffLine>,
    /// Identifies the exact content for hunk actions. Missing when the hunk is
    /// not shown in full, since acting on unseen lines is not allowed.
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDiff {
    path: String,
    #[serde(rename = "type")]
    kind: &'static str,
    additions: u32,
    deletions: u32,
    binary: bool,
    hunks: Vec<DiffHunk>,
    truncated: bool,
    /// Why there are no lines: `mode`, `submodule`, `renamed` or `metadata`.
    #[serde(skip_serializing_if = "Option::is_none")]
    note_code: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note_detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffGroup {
    Staged,
    Unstaged,
    Untracked,
    /// Merge base to HEAD.
    Committed,
    /// One commit, given as `revision`.
    Commit,
}

impl DiffGroup {
    pub fn parse(value: &str) -> GitResult<Self> {
        Ok(match value {
            "staged" => Self::Staged,
            "unstaged" => Self::Unstaged,
            "untracked" => Self::Untracked,
            "committed" => Self::Committed,
            "commit" => Self::Commit,
            other => return Err(GitError::with("internal", format!("diff group: {other}"))),
        })
    }
}

/// The patch for one file. The view and the hunk actions both use this.
pub fn read_patch(
    repo: &Repo,
    group: DiffGroup,
    revision: Option<&str>,
    repo_path: &str,
    old_repo_path: Option<&str>,
) -> GitResult<(Vec<u8>, bool)> {
    let checked = |value: Option<&str>| -> GitResult<String> {
        value
            .filter(|value| is_safe_revision(value))
            .map(str::to_string)
            .ok_or_else(|| GitError::new("invalidRevision"))
    };

    let mut args: Vec<String> = match group {
        DiffGroup::Staged => vec!["diff".into(), "--cached".into()],
        DiffGroup::Unstaged => vec!["diff".into()],
        DiffGroup::Untracked => vec!["diff".into(), "--no-index".into()],
        DiffGroup::Committed => vec!["diff".into()],
        DiffGroup::Commit => ["show", "--format=", "-m", "--first-parent"].map(String::from).to_vec(),
    };
    args.extend(PATCH_FLAGS.map(String::from));
    match group {
        DiffGroup::Committed => {
            let base = resolve_base(repo, revision)?;
            args.push(base.revision);
            args.push("HEAD".into());
        }
        DiffGroup::Commit => args.push(checked(revision)?),
        _ => {}
    }
    args.push("--".into());
    if group == DiffGroup::Untracked {
        args.push("/dev/null".into());
    } else if let Some(old) = old_repo_path.filter(|old| *old != repo_path) {
        args.push(old.into());
    }
    args.push(repo_path.into());

    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let git = repo.git_with(Exec::default().max_output(MAX_DIFF_BYTES));
    // --no-index exits with 1 when the files differ, which they always do here.
    let output = if group == DiffGroup::Untracked { git.run(&refs)? } else { git.ok(&refs)? };
    Ok((output.stdout, output.truncated))
}

fn display_text(bytes: &[u8], show_cr: bool) -> String {
    let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    let (bytes, has_cr) = match bytes.strip_suffix(b"\r") {
        Some(rest) => (rest, true),
        None => (bytes, false),
    };
    let text = String::from_utf8_lossy(bytes);
    let mut shown: String = text.chars().take(MAX_LINE_CHARS).collect();
    if shown.len() < text.len() {
        shown.push('…');
    }
    if has_cr && show_cr {
        shown.push('␍');
    }
    shown
}

fn build_file_diff(path: String, bytes: &[u8], truncated: bool) -> FileDiff {
    let patch = parse_patch(bytes);
    let has = |prefix: &str| patch.preambles.iter().any(|preamble| preamble_has(preamble, prefix));
    let find = |prefix: &str| {
        patch.preambles.iter().flat_map(|preamble| split_lines(preamble)).find_map(|line| {
            line.strip_prefix(prefix.as_bytes())
                .map(|rest| String::from_utf8_lossy(rest).trim().to_string())
        })
    };

    let mut file = FileDiff {
        path,
        kind: if has("new file mode ") {
            "added"
        } else if has("deleted file mode ") {
            "deleted"
        } else if has("rename to ") {
            "renamed"
        } else {
            "modified"
        },
        additions: 0,
        deletions: 0,
        binary: has("Binary files ") || has("GIT binary patch"),
        hunks: Vec::new(),
        truncated,
        note_code: None,
        note_detail: None,
    };

    let mut budget = MAX_DIFF_LINES;
    for hunk in &patch.hunks {
        let changed = |line: &&Vec<u8>| matches!(line.first(), Some(b'+' | b'-'));
        file.additions += hunk.body.iter().filter(|line| line.first() == Some(&b'+')).count() as u32;
        file.deletions += hunk.body.iter().filter(|line| line.first() == Some(&b'-')).count() as u32;
        if budget == 0 {
            file.truncated = true;
            continue;
        }

        // A change of line endings alone would otherwise show two equal lines.
        let with_cr = hunk.body.iter().filter(changed).filter(|line| line.ends_with(b"\r\n")).count();
        let show_cr = with_cr > 0 && with_cr < hunk.body.iter().filter(changed).count();

        let mut old_line = hunk.old_start;
        let mut new_line = hunk.new_start;
        let mut lines: Vec<DiffLine> = Vec::new();
        let mut whole = hunk.complete;
        for raw in &hunk.body {
            if raw.first() == Some(&b'\\') {
                if let Some(last) = lines.last_mut() {
                    last.no_newline = true;
                }
                continue;
            }
            if budget == 0 {
                whole = false;
                file.truncated = true;
                break;
            }
            budget -= 1;
            let (kind, old_no, new_no) = match raw.first() {
                Some(b'+') => ("added", None, Some(new_line)),
                Some(b'-') => ("deleted", Some(old_line), None),
                _ => ("context", Some(old_line), Some(new_line)),
            };
            old_line += old_no.is_some() as u32;
            new_line += new_no.is_some() as u32;
            lines.push(DiffLine {
                kind,
                content: display_text(raw.get(1..).unwrap_or_default(), show_cr),
                old_line_no: old_no,
                new_line_no: new_no,
                no_newline: false,
            });
        }
        file.hunks.push(DiffHunk {
            header: display_text(&hunk.header, false),
            lines,
            id: whole.then(|| hunk.fingerprint()),
        });
    }

    let is_submodule = patch
        .hunks
        .iter()
        .flat_map(|hunk| &hunk.body)
        .any(|line| line.get(1..).is_some_and(|rest| rest.starts_with(b"Subproject commit ")));
    if is_submodule {
        file.note_code = Some("submodule");
    } else if file.hunks.is_empty() && !file.binary && !patch.preambles.is_empty() {
        if let (Some(old), Some(new)) = (find("old mode "), find("new mode ")) {
            file.note_code = Some("mode");
            file.note_detail = Some(format!("{old} → {new}"));
        } else if let Some(old) = find("rename from ") {
            file.note_code = Some("renamed");
            file.note_detail = Some(old);
        } else {
            file.note_code = Some("metadata");
        }
    }
    file
}

/// `revision` is the base branch for `committed` and the commit for `commit`.
#[tauri::command]
pub async fn scm_file_diff(
    workdir: String,
    path: String,
    old_path: Option<String>,
    group: String,
    revision: Option<String>,
) -> GitResult<FileDiff> {
    blocking(move || {
        let repo = Repo::require(&workdir)?;
        let group = DiffGroup::parse(&group)?;
        let repo_path = repo.to_repo_path(&path)?;
        let old = old_path.map(|old| repo.to_repo_path(&old)).transpose()?;
        let (bytes, truncated) =
            read_patch(&repo, group, revision.as_deref(), &repo_path, old.as_deref())?;
        Ok(build_file_diff(path, &bytes, truncated))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::super::exec::testing::TempRepo;
    use super::*;

    fn view(temp: &TempRepo, group: DiffGroup, path: &str) -> FileDiff {
        let (bytes, truncated) = read_patch(&temp.repo(), group, None, path, None).unwrap();
        build_file_diff(path.into(), &bytes, truncated)
    }

    fn changes(temp: &TempRepo) -> Vec<FileSummary> {
        let repo = temp.repo();
        let base = resolve_base(&repo, None).unwrap();
        list_changes(&repo, &["diff"], &[&base.revision]).unwrap()
    }

    #[test]
    fn lists_renames_odd_names_and_real_change_types() {
        let temp = TempRepo::empty();
        temp.write("old name.txt", "1\n2\n3\n4\n5\n");
        temp.write("only-removals.txt", "1\n2\n3\n");
        temp.write("café [x].txt", "1\n");
        temp.write("gone.txt", "bye\n");
        temp.commit_all("base");
        temp.git(&["mv", "old name.txt", "new name.txt"]);
        temp.write("only-removals.txt", "1\n");
        temp.write("café [x].txt", "1\n2\n");
        std::fs::remove_file(temp.dir.join("gone.txt")).unwrap();

        let files = changes(&temp);
        let find = |path: &str| files.iter().find(|file| file.path == path).unwrap();
        assert_eq!(files.len(), 4);
        assert_eq!(find("new name.txt").kind, "renamed");
        assert_eq!(find("new name.txt").old_path.as_deref(), Some("old name.txt"));
        assert_eq!(find("only-removals.txt").kind, "modified");
        assert_eq!(find("only-removals.txt").deletions, 2);
        assert_eq!(find("café [x].txt").additions, 1);
        assert_eq!(find("gone.txt").kind, "deleted");
    }

    #[test]
    fn unborn_branch_compares_with_an_empty_tree() {
        let temp = TempRepo::empty();
        temp.write("a.txt", "x\n");
        temp.git(&["add", "a.txt"]);
        let files = changes(&temp);
        assert_eq!((files.len(), files[0].kind), (1, "added"));
        assert_eq!(view(&temp, DiffGroup::Staged, "a.txt").additions, 1);
    }

    #[test]
    fn content_that_looks_like_a_header_keeps_line_numbers() {
        let temp = TempRepo::empty();
        temp.write("q.sql", "-- comment\nselect 1;\nend\n");
        temp.commit_all("base");
        temp.write("q.sql", "++ plus\nselect 1;\nend\n");
        let diff = view(&temp, DiffGroup::Unstaged, "q.sql");
        assert_eq!((diff.additions, diff.deletions), (1, 1));
        let lines = &diff.hunks[0].lines;
        assert_eq!((lines[0].kind, lines[0].content.as_str()), ("deleted", "-- comment"));
        assert_eq!((lines[1].kind, lines[1].content.as_str()), ("added", "++ plus"));
        assert_eq!((lines[2].old_line_no, lines[2].new_line_no), (Some(2), Some(2)));
    }

    #[test]
    fn user_configuration_does_not_change_the_patch() {
        let temp = TempRepo::with_commit();
        for (key, value) in [
            ("diff.noprefix", "true"),
            ("diff.mnemonicPrefix", "true"),
            ("color.ui", "always"),
            ("color.diff", "always"),
            ("diff.external", "false"),
        ] {
            temp.git(&["config", key, value]);
        }
        temp.write("a.txt", "two\n");
        let (bytes, _) =
            read_patch(&temp.repo(), DiffGroup::Unstaged, None, "a.txt", None).unwrap();
        assert!(bytes.starts_with(b"diff --git a/a.txt b/a.txt\n"));
        assert_eq!(parse_patch(&bytes).hunks.len(), 1);
    }

    #[test]
    fn notes_binary_and_missing_final_newline() {
        let temp = TempRepo::with_commit();
        temp.write("b.bin", [0u8, 1, 2]);
        temp.commit_all("bin");
        temp.write("b.bin", [0u8, 9]);
        assert!(view(&temp, DiffGroup::Unstaged, "b.bin").binary);

        temp.write("a.txt", "one");
        let diff = view(&temp, DiffGroup::Unstaged, "a.txt");
        assert!(diff.hunks[0].lines.last().unwrap().no_newline);
    }

    #[test]
    fn long_diffs_are_cut_and_lose_their_actions() {
        let temp = TempRepo::with_commit();
        temp.write("a.txt", "x\n".repeat(MAX_DIFF_LINES + 10));
        let diff = view(&temp, DiffGroup::Unstaged, "a.txt");
        assert!(diff.truncated);
        assert!(diff.hunks[0].id.is_none());
        assert_eq!(diff.additions as usize, MAX_DIFF_LINES + 10);
    }

    #[test]
    fn shows_an_untracked_file_and_a_single_commit() {
        let temp = TempRepo::with_commit();
        temp.write("new file.txt", "hello\n");
        assert_eq!(view(&temp, DiffGroup::Untracked, "new file.txt").additions, 1);

        let (bytes, _) =
            read_patch(&temp.repo(), DiffGroup::Commit, Some("HEAD"), "a.txt", None).unwrap();
        assert_eq!(build_file_diff("a.txt".into(), &bytes, false).kind, "added");
    }
}
