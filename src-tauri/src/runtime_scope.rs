use std::path::{Path, PathBuf};

use crate::util::{expand_path, normalize_expanded_path};

pub const UI_STATE_NAMESPACE_DEV: &str = "dev";
pub const WORKTREE_ROOT_DIR: &str = "code-bar-worktrees";
pub const WORKTREE_ROOT_DIR_DEV: &str = "code-bar-worktrees-dev";

/// Worktrees live on this drive when it is usable, keeping large checkouts off the system drive.
#[cfg(windows)]
const PREFERRED_WORKTREE_DRIVE: &str = "D:\\";

pub fn ui_state_namespace_dir() -> Option<&'static str> {
    if cfg!(debug_assertions) {
        Some(UI_STATE_NAMESPACE_DEV)
    } else {
        None
    }
}

fn session_worktree_root_dir() -> &'static str {
    if cfg!(debug_assertions) {
        WORKTREE_ROOT_DIR_DEV
    } else {
        WORKTREE_ROOT_DIR
    }
}

/// Folder beside the repo that held every worktree before per-repo folders existed.
/// It stays a valid creation target when the preferred drive cannot be used.
fn sibling_worktree_root(repo_root: &Path) -> PathBuf {
    repo_root
        .parent()
        .unwrap_or(repo_root)
        .join(format!(".{}", session_worktree_root_dir()))
}

fn custom_worktree_root(custom_root: Option<&str>) -> Option<PathBuf> {
    let trimmed = custom_root?.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Git and this app would resolve a relative path against different folders.
    Some(PathBuf::from(expand_path(trimmed))).filter(|path| path.is_absolute())
}

/// Directories to create a repo's worktrees in, most preferred first. The caller moves on to
/// the next entry when a drive is missing, full or read-only.
pub fn worktree_base_candidates(repo_root: &Path, custom_root: Option<&str>) -> Vec<PathBuf> {
    let key = repo_worktree_key(repo_root);
    let mut bases = Vec::new();
    if let Some(custom) = custom_worktree_root(custom_root) {
        bases.push(custom.join(&key));
    }
    #[cfg(windows)]
    bases.push(
        Path::new(PREFERRED_WORKTREE_DRIVE)
            .join(session_worktree_root_dir())
            .join(&key),
    );
    bases.push(sibling_worktree_root(repo_root).join(&key));
    bases
}

/// Every directory that may directly contain worktrees of this repo, including the older flat
/// folder shared by all sibling repos. Entries of that folder must be checked for ownership.
pub fn known_worktree_dirs(repo_root: &Path, custom_root: Option<&str>) -> Vec<PathBuf> {
    let mut dirs = worktree_base_candidates(repo_root, custom_root);
    dirs.push(sibling_worktree_root(repo_root));
    dirs
}

/// True when the path sits where Code Bar puts worktrees of this repo. Used as a last guard
/// before a folder is deleted, independent of what the saved session claims.
pub fn is_app_worktree_path(repo_root: &Path, worktree_path: &Path) -> bool {
    let is_app_root = |name: &str| {
        let name = name.trim_start_matches('.');
        name == WORKTREE_ROOT_DIR || name == WORKTREE_ROOT_DIR_DEV
    };
    let names: Vec<String> = worktree_path
        .ancestors()
        .skip(1)
        .take(2)
        .filter_map(|dir| dir.file_name())
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .collect();
    names
        .first()
        .is_some_and(|parent| *parent == repo_worktree_key(repo_root).to_ascii_lowercase())
        || names.iter().any(|name| is_app_root(name))
}

/// Stable per-repo directory name: readable basename plus a hash of the full path,
/// so two repos with the same folder name never share (or prune) each other's worktrees.
pub fn repo_worktree_key(repo_root: &Path) -> String {
    let normalized = normalize_expanded_path(&repo_root.to_string_lossy());
    // FNV-1a, 32-bit. Deterministic across builds, unlike std's DefaultHasher.
    let mut hash: u32 = 0x811c9dc5;
    for byte in normalized.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    let name: String = repo_root
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    let name = name.trim_matches('-');
    let name = if name.is_empty() { "repo" } else { name };
    format!("{name}-{hash:08x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_key_is_stable_and_case_insensitive_on_windows() {
        let a = repo_worktree_key(Path::new(r"C:\Users\erelg\Documents\GitHub\UPPA-BOT"));
        assert!(a.starts_with("UPPA-BOT-"), "{a}");
        #[cfg(windows)]
        {
            let b = repo_worktree_key(Path::new("c:/users/erelg/documents/github/UPPA-BOT/"));
            assert_eq!(a, b);
        }
    }

    #[test]
    fn repo_key_separates_same_named_repos() {
        let a = repo_worktree_key(Path::new("/one/app"));
        let b = repo_worktree_key(Path::new("/two/app"));
        assert_ne!(a, b);
        assert!(a.starts_with("app-") && b.starts_with("app-"));
    }

    #[test]
    fn repo_key_sanitizes_spaces() {
        let key = repo_worktree_key(Path::new("/x/Genshin translation thing"));
        assert!(key.starts_with("Genshin-translation-thing-"), "{key}");
    }

    #[test]
    fn custom_location_comes_first_and_the_sibling_folder_stays_available() {
        let repo = Path::new("/work/app");
        let key = repo_worktree_key(repo);
        let custom = std::env::temp_dir().join("wt");
        let bases = worktree_base_candidates(repo, custom.to_str());
        assert_eq!(bases.first(), Some(&custom.join(&key)));
        assert_eq!(
            worktree_base_candidates(repo, Some("relative/wt")),
            worktree_base_candidates(repo, None)
        );
        assert_eq!(bases.last(), Some(&sibling_worktree_root(repo).join(&key)));
        assert_eq!(
            worktree_base_candidates(repo, Some("  ")),
            worktree_base_candidates(repo, None)
        );
        assert!(known_worktree_dirs(repo, None).contains(&sibling_worktree_root(repo)));
    }

    #[test]
    fn app_worktree_paths_are_recognized_and_others_are_not() {
        let repo = Path::new("/work/app");
        let key = repo_worktree_key(repo);
        for path in [
            "/work/.code-bar-worktrees/login".to_string(),
            format!("/d/code-bar-worktrees/{key}/login"),
            format!("/big/wt/{key}/login"),
        ] {
            assert!(is_app_worktree_path(repo, Path::new(&path)), "{path}");
        }
        for path in ["/work/app", "/work/other-checkout", "/home/me/wt/login"] {
            assert!(!is_app_worktree_path(repo, Path::new(path)), "{path}");
        }
    }
}
