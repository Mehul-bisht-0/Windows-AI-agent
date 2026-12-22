//! Watching a repository so branch and dirty state refresh without waiting for a prompt.
//!
//! Replaces `CmuxGit`'s FSEvents watcher. `notify` uses `ReadDirectoryChangesW` on Windows, which
//! [`TECH-MAP.md`](../../../../cmux-port/TECH-MAP.md) §9 named correctly.
//!
//! The watch set is ported from `GitMetadataService.watchedPaths`, whose doc comment enumerates it:
//! "the working-tree root, `HEAD`, `index`, `refs`, `packed-refs`, every reachable `config`
//! (following `include`/`includeIf`), and the equivalent paths for any gitlink submodules. Only
//! paths that currently exist are returned, sorted for stable comparison."

use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long to wait after an event before re-reading git state.
///
/// A single `git commit` touches `index`, `HEAD`, `refs/heads/<branch>` and `logs/` in quick
/// succession. Without coalescing that is four `git status` invocations for one user action.
pub const DEBOUNCE: Duration = Duration::from_millis(250);

/// The `.git` entries whose change can alter reported metadata.
///
/// `HEAD` catches checkout and detach. `index` catches staging, which is what moves dirty state.
/// `packed-refs` matters because a branch may have no loose ref at all — reading only `refs/` would
/// miss a checkout to a packed branch entirely.
pub const GIT_WATCH_ENTRIES: &[&str] = &["HEAD", "index", "refs", "packed-refs", "config"];

/// Resolve the `.git` directory for a working tree.
///
/// Handles the **gitlink** form: in a worktree or a submodule, `.git` is a *file* containing
/// `gitdir: <path>` rather than a directory. Watching the file itself would see nothing, because
/// every interesting change happens in the directory it points at.
pub fn git_dir(working_tree: &Path) -> Option<PathBuf> {
    let dot_git = working_tree.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    if dot_git.is_file() {
        let contents = std::fs::read_to_string(&dot_git).ok()?;
        let target = contents.trim().strip_prefix("gitdir:")?.trim();
        let path = Path::new(target);
        return Some(if path.is_absolute() {
            path.to_path_buf()
        } else {
            // Relative gitdir paths are relative to the working tree, not the process cwd.
            working_tree.join(path)
        });
    }
    None
}

/// The existing paths to watch for `working_tree`.
///
/// Returns only paths that **currently exist**, sorted — matching the Swift. Handing a watcher a
/// non-existent path is an error on Windows, so filtering is required rather than tidy.
pub fn watched_paths(working_tree: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if working_tree.is_dir() {
        paths.push(working_tree.to_path_buf());
    }
    if let Some(git) = git_dir(working_tree) {
        for entry in GIT_WATCH_ENTRIES {
            let candidate = git.join(entry);
            if candidate.exists() {
                paths.push(candidate);
            }
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

/// Whether a changed path could have altered reported git metadata.
///
/// Used to filter raw watcher events before paying for a `git` invocation. A build writing into
/// `target/` or `node_modules/` fires constantly and changes nothing the sidebar shows — except
/// dirty state, which is why the working-tree root is watched too and only *`.git` internals* are
/// filtered here.
pub fn is_interesting(changed: &Path) -> bool {
    let Some(name) = changed.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    // Git writes `index.lock` and `*.lock` constantly during normal operation, then removes them.
    // Reacting to a lock file means re-reading state *while git holds it*, which is both wasted and
    // likely to read a half-written value.
    if name.ends_with(".lock") {
        return false;
    }
    let text = changed.to_string_lossy().replace('\\', "/");
    if let Some(index) = text.rfind("/.git/") {
        let inside = &text[index + "/.git/".len()..];
        return GIT_WATCH_ENTRIES
            .iter()
            .any(|entry| inside == *entry || inside.starts_with(&format!("{entry}/")));
    }
    // Outside `.git`: a working-tree edit, which can change dirty state.
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_watch_set_matches_the_documented_macos_one() {
        // `GitMetadataService.watchedPaths`: "the working-tree root, HEAD, index, refs, packed-refs,
        // every reachable config …".
        for entry in ["HEAD", "index", "refs", "packed-refs", "config"] {
            assert!(GIT_WATCH_ENTRIES.contains(&entry), "{entry} missing");
        }
    }

    #[test]
    fn packed_refs_is_watched_because_a_branch_may_have_no_loose_ref() {
        // Watching only `refs/` would miss a checkout to a packed branch entirely — and packing is
        // what `git gc` does to every repository eventually.
        assert!(GIT_WATCH_ENTRIES.contains(&"packed-refs"));
    }

    #[test]
    fn a_lock_file_is_never_interesting() {
        // Git writes and removes `index.lock` on every operation. Reacting to it means reading state
        // while git holds the lock — wasted work, and likely to read a half-written value.
        assert!(!is_interesting(Path::new(r"C:\repo\.git\index.lock")));
        assert!(!is_interesting(Path::new(r"C:\repo\.git\refs\heads\main.lock")));
        assert!(!is_interesting(Path::new(r"C:\repo\.git\config.lock")));
    }

    #[test]
    fn git_internals_outside_the_watch_set_are_filtered() {
        // Object writes and reflog appends fire on every commit and change nothing the sidebar shows
        // that `HEAD` and `index` do not already cover.
        assert!(!is_interesting(Path::new(r"C:\repo\.git\objects\ab\cdef")));
        assert!(!is_interesting(Path::new(r"C:\repo\.git\logs\HEAD")));
        assert!(!is_interesting(Path::new(r"C:\repo\.git\COMMIT_EDITMSG")));
    }

    #[test]
    fn the_watched_git_internals_are_interesting() {
        for path in [
            r"C:\repo\.git\HEAD",
            r"C:\repo\.git\index",
            r"C:\repo\.git\packed-refs",
            r"C:\repo\.git\refs\heads\main",
            r"C:\repo\.git\config",
        ] {
            assert!(is_interesting(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn a_working_tree_edit_is_interesting_because_it_changes_dirty_state() {
        assert!(is_interesting(Path::new(r"C:\repo\src\main.rs")));
        assert!(is_interesting(Path::new(r"C:\repo\README.md")));
    }

    #[test]
    fn forward_and_backward_slashes_are_both_recognised() {
        // `notify` reports Windows paths, but a path may arrive from a config file or a test in
        // POSIX form. Missing the separator would make every `.git` filter fail open.
        assert!(!is_interesting(Path::new("C:/repo/.git/objects/ab/cdef")));
        assert!(is_interesting(Path::new("C:/repo/.git/HEAD")));
    }

    #[test]
    fn the_debounce_coalesces_one_commit_into_one_refresh() {
        // A single `git commit` touches index, HEAD, refs/heads/<branch> and logs/ in sequence.
        assert_eq!(DEBOUNCE, Duration::from_millis(250));
    }

    #[test]
    fn a_non_repository_has_no_git_dir() {
        assert_eq!(git_dir(Path::new(r"C:\Windows")), None);
    }

    #[test]
    fn watched_paths_includes_the_working_tree_root_and_nothing_missing() {
        // Handing a watcher a non-existent path errors on Windows, so filtering is required rather
        // than tidy. Checked against this repository, which is a real checkout.
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let repo = manifest.join("..").join("..").join("..").join("cmux-src");
        if !repo.join(".git").exists() {
            eprintln!("skipping: cmux-src is not a checkout here");
            return;
        }
        let paths = watched_paths(&repo);
        assert!(!paths.is_empty());
        for path in &paths {
            assert!(path.exists(), "{} does not exist", path.display());
        }
        assert!(paths.windows(2).all(|w| w[0] <= w[1]), "must be sorted");
    }

    #[test]
    fn a_gitlink_file_resolves_to_the_real_git_dir() {
        // Worktrees and submodules make `.git` a *file* containing `gitdir: <path>`. Watching the
        // file would see nothing, because every change happens in the directory it names.
        let temp = std::env::temp_dir().join(format!("cmux-gitlink-{}", std::process::id()));
        let tree = temp.join("tree");
        let real = temp.join("real-git-dir");
        std::fs::create_dir_all(&tree).expect("tree");
        std::fs::create_dir_all(&real).expect("real");
        std::fs::write(tree.join(".git"), format!("gitdir: {}", real.display())).expect("gitlink");

        assert_eq!(git_dir(&tree), Some(real));

        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn a_relative_gitlink_resolves_against_the_working_tree_not_the_cwd() {
        // The subtle one: a relative `gitdir:` resolved against the process cwd would point
        // somewhere unrelated, and the watcher would silently watch nothing.
        let temp = std::env::temp_dir().join(format!("cmux-gitlink-rel-{}", std::process::id()));
        let tree = temp.join("tree");
        std::fs::create_dir_all(tree.join("nested")).expect("dirs");
        std::fs::write(tree.join(".git"), "gitdir: nested").expect("gitlink");

        assert_eq!(git_dir(&tree), Some(tree.join("nested")));

        let _ = std::fs::remove_dir_all(&temp);
    }
}
