//! Git metadata for the sidebar: branch, dirty state, repository root.
//!
//! Replaces `Packages/macOS/CmuxGit/`.
//!
//! ## Correction to TECH-MAP §9
//!
//! §9 says `CmuxGit.GitMetadataService` "parses `.git` directly" and lists `libgit2`/`gix` as the
//! alternative. **That is wrong.** The readers are `SystemGitFileStatusReader`,
//! `SystemGitDirtyStatusReader` and `SystemGitReferenceReader`, all built on
//! `SystemWorkspaceChangesGitRunner`, which **executes the `git` binary** — resolved by
//! `SystemGitExecutableResolver` from a candidate list — under a `boundedCommandWallTimeLimit`
//! (30 s default). The "parse, don't shell" property §9 attributes to git is real for
//! `PortScanner` (which does read kernel socket tables directly) and was transplanted onto the wrong
//! component.
//!
//! So this crate shells out too, which is the *faithful* port and also the cheaper one: no new
//! dependency, and `git.exe` already understands worktrees, submodules, `core.fsmonitor`, sparse
//! checkouts and `safe.directory` — none of which a hand-rolled `.git` parser would.
//!
//! ## What is Windows-specific
//!
//! * **Resolution.** `/usr/bin/git` does not exist. Git for Windows installs to
//!   `%ProgramFiles%\Git\cmd\git.exe`, and `PATH` may instead hold the Git-Bash shim or a `scoop`
//!   or `winget` link. [`resolve_git`] tries `PATH` first, then the known install roots.
//! * **No window.** Every invocation sets `CREATE_NO_WINDOW`, or a console flashes on screen on
//!   every shell prompt — cmux refreshes git state per prompt, so this is very visible.
//! * **A bounded wall time is not optional.** `git status` on a large repository on a network drive
//!   can hang for minutes, and this runs on the sidebar's worker lane.

#![cfg_attr(not(windows), allow(unused))]

pub mod watch;

pub use watch::{git_dir, is_interesting, watched_paths, DEBOUNCE, GIT_WATCH_ENTRIES};

use std::path::{Path, PathBuf};
use std::time::Duration;

/// The wall-time bound for one `git` invocation.
///
/// 30 s, matching `SystemWorkspaceChangesGitRunner`'s default. Generous because a cold `git status`
/// on a large repository genuinely takes seconds; bounded because the sidebar's worker lane is
/// waiting and an unbounded hang would leave the row stale forever with no error.
pub const COMMAND_WALL_TIME: Duration = Duration::from_secs(30);

/// What the sidebar shows for a repository.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GitMetadata {
    /// The repository root.
    pub root: Option<PathBuf>,
    /// The checked-out branch, or `None` when detached.
    pub branch: Option<String>,
    /// The short commit when detached, so the row is never blank in that state.
    pub detached_at: Option<String>,
    /// Whether the working tree has uncommitted changes.
    pub dirty: bool,
}

impl GitMetadata {
    /// Whether anything was found at all.
    pub fn is_repository(&self) -> bool {
        self.root.is_some()
    }

    /// What `report_git_branch` should send: the branch, else the detached commit.
    pub fn reportable_ref(&self) -> Option<&str> {
        self.branch
            .as_deref()
            .or(self.detached_at.as_deref())
    }
}

/// Where `git.exe` might live.
///
/// `PATH` first — a user who installed git via scoop, winget or Git for Windows all end up there,
/// and respecting `PATH` is what lets someone pin a specific version. The fixed roots are the
/// fallback for a `PATH` that a restricted shell has stripped.
pub fn git_candidates(path_var: Option<&str>, program_files: Option<&str>) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(paths) = path_var {
        for entry in paths.split(';').filter(|s| !s.trim().is_empty()) {
            candidates.push(Path::new(entry.trim()).join("git.exe"));
        }
    }
    for root in [program_files, Some(r"C:\Program Files"), Some(r"C:\Program Files (x86)")]
        .into_iter()
        .flatten()
    {
        // `cmd` before `bin`: `Git\cmd\git.exe` is the launcher meant for non-bash callers, while
        // `Git\bin\git.exe` drags in the MSYS environment.
        candidates.push(Path::new(root).join(r"Git\cmd\git.exe"));
        candidates.push(Path::new(root).join(r"Git\bin\git.exe"));
    }
    // Scoop and winget shims, which may not be on a stripped PATH.
    if let Some(home) = std::env::var_os("USERPROFILE") {
        candidates.push(Path::new(&home).join(r"scoop\shims\git.exe"));
    }
    dedupe(candidates)
}

fn dedupe(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = std::collections::BTreeSet::new();
    paths
        .into_iter()
        .filter(|p| seen.insert(p.to_string_lossy().to_lowercase()))
        .collect()
}

/// The first candidate that exists.
pub fn resolve_git() -> Option<PathBuf> {
    let path_var = std::env::var("PATH").ok();
    let program_files = std::env::var("ProgramFiles").ok();
    git_candidates(path_var.as_deref(), program_files.as_deref())
        .into_iter()
        .find(|candidate| candidate.is_file())
}

/// Run one `git` command in `cwd`, bounded.
///
/// Returns `None` on any failure — a missing git, a non-zero exit, a timeout. The sidebar's correct
/// behaviour for "cannot tell" is to show nothing, never a guess.
#[cfg(windows)]
pub fn run_git(git: &Path, cwd: &Path, args: &[&str]) -> Option<String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    /// Suppress the console window. Without it a window flashes on every shell prompt.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let mut child = Command::new(git)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()?;

    // Poll rather than `wait()`: an unbounded wait on a hung `git status` over a network drive would
    // strand the worker lane. `std` has no timed wait, so this is the portable shape.
    let deadline = std::time::Instant::now() + COMMAND_WALL_TIME;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                break;
            }
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => return None,
        }
    }
    let output = child.wait_with_output().ok()?;
    Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

#[cfg(not(windows))]
pub fn run_git(_git: &Path, _cwd: &Path, _args: &[&str]) -> Option<String> {
    None
}

/// Read branch, dirty state and root for `cwd`.
pub fn metadata_for(cwd: &Path) -> GitMetadata {
    let Some(git) = resolve_git() else {
        return GitMetadata::default();
    };
    metadata_with(&git, cwd)
}

/// Read metadata using an explicit `git` binary, for tests.
pub fn metadata_with(git: &Path, cwd: &Path) -> GitMetadata {
    let Some(root) = run_git(git, cwd, &["rev-parse", "--show-toplevel"]).filter(|s| !s.is_empty())
    else {
        return GitMetadata::default();
    };

    // `--abbrev-ref HEAD` prints the literal "HEAD" when detached, which is why detachment needs its
    // own probe rather than being inferred from an empty result.
    let branch = run_git(git, cwd, &["rev-parse", "--abbrev-ref", "HEAD"])
        .filter(|b| !b.is_empty() && b != "HEAD");
    let detached_at = if branch.is_none() {
        run_git(git, cwd, &["rev-parse", "--short", "HEAD"]).filter(|s| !s.is_empty())
    } else {
        None
    };
    // `--porcelain` is the stable machine format; plain `git status` is localised and reflows.
    let dirty = run_git(git, cwd, &["status", "--porcelain"])
        .is_some_and(|out| !out.trim().is_empty());

    GitMetadata {
        root: Some(PathBuf::from(root)),
        branch,
        detached_at,
        dirty,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_is_searched_before_the_fixed_install_roots() {
        // Respecting PATH is what lets a user pin a particular git. Checking the fixed roots first
        // would silently prefer Git-for-Windows over a deliberately installed newer version.
        let candidates = git_candidates(Some(r"C:\tools\bin;C:\other"), Some(r"C:\PF"));
        assert_eq!(candidates[0], PathBuf::from(r"C:\tools\bin\git.exe"));
        assert_eq!(candidates[1], PathBuf::from(r"C:\other\git.exe"));
        assert!(candidates.iter().any(|c| c.ends_with(r"Git\cmd\git.exe")));
    }

    #[test]
    fn the_cmd_launcher_is_preferred_over_the_bin_one() {
        // `Git\cmd\git.exe` is the launcher intended for non-bash callers; `Git\bin\git.exe` pulls in
        // the MSYS environment and can rewrite path arguments.
        let candidates = git_candidates(None, Some(r"C:\PF"));
        let cmd = candidates.iter().position(|c| c.ends_with(r"Git\cmd\git.exe"));
        let bin = candidates.iter().position(|c| c.ends_with(r"Git\bin\git.exe"));
        assert!(cmd < bin, "cmd launcher must come first: {candidates:?}");
    }

    #[test]
    fn empty_and_whitespace_path_entries_are_skipped() {
        // A trailing `;` is extremely common in a Windows PATH and would otherwise yield `git.exe`
        // relative to the process cwd — which would execute a `git.exe` dropped in a repository.
        let candidates = git_candidates(Some(r"C:\a;;  ;C:\b;"), None);
        assert!(
            candidates.iter().all(|c| c.is_absolute()),
            "a relative candidate would resolve against the cwd: {candidates:?}"
        );
    }

    #[test]
    fn candidates_are_deduped_case_insensitively() {
        let candidates = git_candidates(Some(r"C:\a;C:\A"), None);
        let a_count = candidates
            .iter()
            .filter(|c| c.to_string_lossy().to_lowercase().starts_with(r"c:\a\"))
            .count();
        assert_eq!(a_count, 1, "{candidates:?}");
    }

    #[test]
    fn the_wall_time_matches_the_macos_runner() {
        assert_eq!(COMMAND_WALL_TIME, Duration::from_secs(30));
    }

    #[test]
    fn a_non_repository_yields_empty_metadata() {
        let metadata = GitMetadata::default();
        assert!(!metadata.is_repository());
        assert_eq!(metadata.reportable_ref(), None);
    }

    #[test]
    fn a_detached_head_still_reports_something() {
        // Otherwise the sidebar row goes blank mid-bisect or mid-rebase, which reads as "not a repo".
        let metadata = GitMetadata {
            root: Some(PathBuf::from("/r")),
            branch: None,
            detached_at: Some("a1b2c3d".into()),
            dirty: false,
        };
        assert_eq!(metadata.reportable_ref(), Some("a1b2c3d"));
    }

    #[test]
    fn a_branch_wins_over_a_detached_commit() {
        let metadata = GitMetadata {
            root: Some(PathBuf::from("/r")),
            branch: Some("main".into()),
            detached_at: Some("a1b2c3d".into()),
            dirty: false,
        };
        assert_eq!(metadata.reportable_ref(), Some("main"));
    }

    #[cfg(windows)]
    #[test]
    fn git_resolves_on_this_machine_and_reads_a_real_repository() {
        // An end-to-end check against the real binary. `cmux-src` is a git checkout, so it is a
        // repository this test can read without creating one.
        let Some(git) = resolve_git() else {
            eprintln!("skipping: no git.exe on this machine");
            return;
        };
        assert!(git.is_file());
        let src = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..")
            .join("cmux-src");
        if !src.join(".git").exists() {
            eprintln!("skipping: cmux-src is not a git checkout here");
            return;
        }
        let metadata = metadata_with(&git, &src);
        assert!(metadata.is_repository(), "cmux-src should be a repository");
        assert!(
            metadata.reportable_ref().is_some(),
            "a repository always has a branch or a detached commit"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_directory_outside_any_repository_reports_nothing() {
        let Some(git) = resolve_git() else {
            eprintln!("skipping: no git.exe on this machine");
            return;
        };
        // A drive root is never inside a repository.
        let metadata = metadata_with(&git, Path::new("C:\\"));
        assert!(!metadata.is_repository());
    }

    #[cfg(windows)]
    #[test]
    fn a_failing_git_invocation_returns_none_rather_than_an_empty_string() {
        // "cannot tell" and "clean" must not be the same value — the sidebar shows nothing for the
        // first and a clean badge for the second.
        let Some(git) = resolve_git() else {
            eprintln!("skipping: no git.exe on this machine");
            return;
        };
        assert_eq!(
            run_git(&git, Path::new("C:\\"), &["rev-parse", "--show-toplevel"]),
            None
        );
        assert_eq!(run_git(&git, Path::new("C:\\"), &["not-a-git-command"]), None);
    }
}
