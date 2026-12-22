//! 快速打开的文件清单与文件内搜索。遵守 .gitignore，不跟随链接，可取消，结果有上限。

use std::{
    collections::HashSet,
    ffi::OsString,
    fs,
    path::Path,
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Mutex,
    },
};

use ignore::{WalkBuilder, WalkState};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use crate::session_files::{
    decode_text, resolve_in_root, run_blocking, session_root, FileError, FileResult,
};

const MAX_LISTED_FILES: usize = 30_000;
const MAX_MATCHES: usize = 1_000;
const MAX_MATCHES_PER_FILE: usize = 100;
const MAX_SEARCH_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// 预览行里匹配点前后保留的字符数
const PREVIEW_BEFORE: usize = 40;
const PREVIEW_AFTER: usize = 160;

/// 每个新请求都会让旧请求失效；界面上同一时刻只有一个搜索面板和一份文件清单。
static SEARCH_REQUEST: AtomicU64 = AtomicU64::new(0);
static LIST_REQUEST: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchOptions {
    case_sensitive: bool,
    whole_word: bool,
    regex: bool,
}

/// 列均为 UTF-16 偏移，与 JS 字符串一致；`line` 从 1 开始。
#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SearchMatch {
    line: usize,
    column: usize,
    length: usize,
    preview: String,
    preview_start: usize,
}

#[derive(Debug, Serialize)]
pub struct SearchFile {
    path: String,
    matches: Vec<SearchMatch>,
}

#[derive(Debug, Serialize)]
pub struct SearchResult {
    files: Vec<SearchFile>,
    truncated: bool,
}

#[derive(Debug, Serialize)]
pub struct FileListResult {
    paths: Vec<String>,
    truncated: bool,
}

fn walker(dir: &Path) -> WalkBuilder {
    let mut builder = WalkBuilder::new(dir);
    builder
        .hidden(false)
        .require_git(false)
        .follow_links(false)
        .filter_entry(|entry| !entry.file_name().eq_ignore_ascii_case(".git"));
    builder
}

/// `dir` 下未被忽略的直接子项。父目录本身被忽略的情况由前端沿树继承。
pub fn unignored_children(dir: &Path) -> HashSet<OsString> {
    walker(dir)
        .max_depth(Some(1))
        .build()
        .filter_map(Result::ok)
        .filter(|entry| entry.depth() == 1)
        .map(|entry| entry.file_name().to_os_string())
        .collect()
}

fn relative_to(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn list_files(root: &Path, limit: usize, cancelled: &dyn Fn() -> bool) -> FileListResult {
    let mut paths = Vec::new();
    for entry in walker(root).build().filter_map(Result::ok) {
        if cancelled() {
            break;
        }
        if !entry.file_type().is_some_and(|kind| kind.is_file()) {
            continue;
        }
        if paths.len() == limit {
            return FileListResult {
                paths,
                truncated: true,
            };
        }
        paths.push(relative_to(root, entry.path()));
    }
    FileListResult {
        paths,
        truncated: false,
    }
}

fn build_matcher(query: &str, options: SearchOptions) -> FileResult<Regex> {
    let mut pattern = if options.regex {
        query.to_string()
    } else {
        regex::escape(query)
    };
    if options.whole_word {
        pattern = format!(r"\b(?:{pattern})\b");
    }
    RegexBuilder::new(&pattern)
        .case_insensitive(!options.case_sensitive)
        .build()
        .map_err(|e| FileError::new("invalid-regex", e.to_string()))
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// 从 `at` 向前 / 向后走 `count` 个字符，返回字节下标。
fn step_back(line: &str, at: usize, count: usize) -> usize {
    line[..at]
        .char_indices()
        .rev()
        .take(count)
        .last()
        .map_or(at, |(index, _)| index)
}

fn step_forward(line: &str, at: usize, count: usize) -> usize {
    line[at..]
        .char_indices()
        .nth(count)
        .map_or(line.len(), |(index, _)| at + index)
}

fn search_text(content: &str, matcher: &Regex, limit: usize) -> (Vec<SearchMatch>, bool) {
    let mut matches = Vec::new();
    for (index, line) in content.lines().enumerate() {
        for found in matcher.find_iter(line).filter(|found| !found.is_empty()) {
            if matches.len() == limit {
                return (matches, true);
            }
            let start = step_back(line, found.start(), PREVIEW_BEFORE);
            let end = step_forward(line, found.start(), PREVIEW_AFTER);
            matches.push(SearchMatch {
                line: index + 1,
                column: utf16_len(&line[..found.start()]),
                length: utf16_len(found.as_str()),
                preview: line[start..end].to_string(),
                preview_start: utf16_len(&line[start..found.start()]),
            });
        }
    }
    (matches, false)
}

fn search(
    root: &Path,
    dir: &Path,
    matcher: &Regex,
    limit: usize,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> SearchResult {
    let files = Mutex::new(Vec::new());
    let total = AtomicUsize::new(0);
    let truncated = AtomicUsize::new(0);

    walker(dir).threads(4).build_parallel().run(|| {
        Box::new(|entry| {
            if cancelled() {
                return WalkState::Quit;
            }
            let Ok(entry) = entry else {
                return WalkState::Continue;
            };
            let searchable = entry.file_type().is_some_and(|kind| kind.is_file())
                && entry
                    .metadata()
                    .is_ok_and(|metadata| metadata.len() <= MAX_SEARCH_FILE_BYTES);
            if !searchable {
                return WalkState::Continue;
            }
            let Some(text) = fs::read(entry.path()).ok().and_then(|bytes| decode_text(&bytes))
            else {
                return WalkState::Continue;
            };
            let (mut matches, mut capped) =
                search_text(&text.content, matcher, MAX_MATCHES_PER_FILE);
            if !matches.is_empty() {
                let before = total.fetch_add(matches.len(), Ordering::Relaxed);
                let room = limit.saturating_sub(before);
                capped |= matches.len() > room;
                matches.truncate(room);
                if !matches.is_empty() {
                    let path = relative_to(root, entry.path());
                    files
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .push(SearchFile { path, matches });
                }
            }
            if capped {
                truncated.store(1, Ordering::Relaxed);
            }
            if total.load(Ordering::Relaxed) > limit {
                return WalkState::Quit;
            }
            WalkState::Continue
        })
    });

    let mut files = files
        .into_inner()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    files.sort_by(|a, b| a.path.cmp(&b.path));
    SearchResult {
        files,
        truncated: truncated.into_inner() != 0,
    }
}

#[tauri::command]
pub async fn list_session_files(
    app: tauri::AppHandle,
    session_id: String,
) -> FileResult<FileListResult> {
    let request = LIST_REQUEST.fetch_add(1, Ordering::SeqCst) + 1;
    run_blocking(move || {
        let cancelled = || LIST_REQUEST.load(Ordering::SeqCst) != request;
        let result = list_files(&session_root(&app, &session_id)?, MAX_LISTED_FILES, &cancelled);
        if cancelled() {
            return Err(FileError::new("cancelled", ""));
        }
        Ok(result)
    })
    .await
}

/// `relative_dir` 为空时搜索整个 session。
#[tauri::command]
pub async fn search_session_files(
    app: tauri::AppHandle,
    session_id: String,
    relative_dir: String,
    query: String,
    options: SearchOptions,
) -> FileResult<SearchResult> {
    let request = SEARCH_REQUEST.fetch_add(1, Ordering::SeqCst) + 1;
    run_blocking(move || {
        let cancelled = || SEARCH_REQUEST.load(Ordering::SeqCst) != request;
        let matcher = build_matcher(&query, options)?;
        let root = session_root(&app, &session_id)?;
        let dir = resolve_in_root(&root, &relative_dir)?;
        let result = search(&root, &dir, &matcher, MAX_MATCHES, &cancelled);
        if cancelled() {
            return Err(FileError::new("cancelled", ""));
        }
        Ok(result)
    })
    .await
}

/// 关闭搜索面板时调用，让仍在后台遍历的请求立即停下。
#[tauri::command]
pub async fn cancel_session_search() {
    SEARCH_REQUEST.fetch_add(1, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_files::tests::TestRoot;

    fn never() -> bool {
        false
    }

    fn fixture() -> TestRoot {
        let root = TestRoot::new();
        root.write(".gitignore", b"dist/\n");
        root.write("dist/out.ts", b"needle");
        root.write(".git/needle", b"needle");
        root.write("src/a.ts", b"first\n  Needle needle\n");
        root.write("src/b.bin", b"\x00needle");
        root
    }

    #[test]
    fn lists_files_with_ignore_rules_and_cap() {
        let root = fixture();
        let mut listed = list_files(&root.0, 100, &never).paths;
        listed.sort();
        assert_eq!(listed, [".gitignore", "src/a.ts", "src/b.bin"]);
        assert!(list_files(&root.0, 2, &never).truncated);
        assert!(!list_files(&root.0, 3, &never).truncated);
    }

    #[test]
    fn searches_text_files_only() {
        let root = fixture();
        let matcher = build_matcher("needle", SearchOptions::default()).unwrap();
        let result = search(&root.0, &root.0, &matcher, 100, &never);
        assert!(!result.truncated);
        assert_eq!(result.files.len(), 1);
        assert_eq!(result.files[0].path, "src/a.ts");
        let columns: Vec<_> = result.files[0]
            .matches
            .iter()
            .map(|found| (found.line, found.column))
            .collect();
        assert_eq!(columns, [(2, 2), (2, 9)]);

        let capped = search(&root.0, &root.0, &matcher, 1, &never);
        assert!(capped.truncated);
        assert_eq!(capped.files[0].matches.len(), 1);

        assert!(search(&root.0, &root.0, &matcher, 100, &|| true)
            .files
            .is_empty());
    }

    #[test]
    fn matcher_options() {
        let find = |query: &str, options: SearchOptions, text: &str| {
            search_text(text, &build_matcher(query, options).unwrap(), 10).0.len()
        };
        let base = SearchOptions::default();
        assert_eq!(find("a.c", base, "abc a.c A.C"), 2);
        assert_eq!(find("a.c", SearchOptions { regex: true, ..base }, "abc a.c"), 2);
        assert_eq!(find("A", SearchOptions { case_sensitive: true, ..base }, "a A"), 1);
        assert_eq!(find("cat", SearchOptions { whole_word: true, ..base }, "cat concat"), 1);
        assert_eq!(find("x*", SearchOptions { regex: true, ..base }, "abc"), 0);
        assert_eq!(
            build_matcher("(", SearchOptions { regex: true, ..base })
                .unwrap_err()
                .code,
            "invalid-regex"
        );
    }

    #[test]
    fn preview_uses_utf16_offsets_and_is_bounded() {
        let line = format!("{}😀日needle{}", "x".repeat(500), "y".repeat(500));
        let matcher = build_matcher("needle", SearchOptions::default()).unwrap();
        let (matches, _) = search_text(&line, &matcher, 10);
        let found = &matches[0];
        assert_eq!(found.column, 503);
        let units: Vec<u16> = found.preview.encode_utf16().collect();
        assert_eq!(
            String::from_utf16(&units[found.preview_start..found.preview_start + found.length])
                .unwrap(),
            "needle"
        );
        assert!(found.preview.chars().count() <= PREVIEW_BEFORE + PREVIEW_AFTER);
    }
}
