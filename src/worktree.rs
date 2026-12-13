//! Isolated `git worktree` execution + unified diff extraction, apply, and discard.
//!
//! Lets subagent workers edit files in a detached temporary worktree so the
//! user's primary working copy is never touched until they inspect and approve
//! the resulting diff.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use serde::Serialize;
use tokio::sync::watch;
use uuid::Uuid;

use crate::process::{SpawnSpec, run_process};
use crate::resolver::{ResolutionKind, ResolvedCommand};

const MAX_DIFF_BYTES: usize = 256 * 1024;
const MAX_VERIFY_OUTPUT_BYTES: usize = 1024 * 1024;
const VERIFY_TAIL_CHARS: usize = 4000;
const VERIFY_ENV_VAR: &str = "FREEMUX_VERIFY_CMD";
const MAX_UNTRACKED_FILES: usize = 2000;
const MAX_UNTRACKED_FILE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_UNTRACKED_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

static WORKTREE_CREATE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Active temporary git worktree created for an isolated subagent run.
#[derive(Debug, Clone)]
pub struct WorktreeHandle {
    pub repo_root: PathBuf,
    pub worktree_dir: PathBuf,
    /// Relative subpath of the original `cwd` inside `repo_root` (empty when `cwd == repo_root`).
    pub relative_subdir: PathBuf,
    /// True when uncommitted workspace changes were snapshotted as the worktree's baseline commit.
    pub dirty_snapshot: bool,
    /// Commit SHA representing the worktree's starting baseline (after any dirty snapshot commit).
    pub base_commit: String,
}

/// Extracted diff summary & unified patch from an isolated worktree run.
#[derive(Debug, Clone, Serialize)]
pub struct WorktreeDiff {
    pub repo_root: String,
    pub worktree_path: String,
    pub stat: String,
    pub files_changed: usize,
    pub insertions: usize,
    pub deletions: usize,
    pub diff: String,
    pub truncated: bool,
    /// True when the worktree started from a snapshot of uncommitted local changes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub includes_uncommitted: bool,
    /// Baseline commit SHA used when computing the diff (set on newly created worktrees).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base_commit: String,
    /// Outcome of the optional `verify` command run inside the worktree after the worker finished.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verify: Option<VerifyResult>,
}

/// Outcome of a `verify` shell command (e.g. `cargo test`) run inside the isolated worktree.
#[derive(Debug, Clone, Serialize)]
pub struct VerifyResult {
    pub command: String,
    pub passed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub elapsed_ms: u64,
    /// Tail of combined stdout/stderr, enough to see the failing test or compiler error.
    pub output_tail: String,
}

impl WorktreeHandle {
    /// Working directory inside the temporary worktree corresponding to the caller's `cwd`.
    pub fn effective_cwd(&self) -> PathBuf {
        if self.relative_subdir.as_os_str().is_empty() {
            self.worktree_dir.clone()
        } else {
            let sub = self.worktree_dir.join(&self.relative_subdir);
            if sub.is_dir() {
                sub
            } else {
                self.worktree_dir.clone()
            }
        }
    }
}

/// Create a detached temporary `git worktree` rooted at `HEAD` for `cwd`.
pub fn create_worktree(cwd: &Path) -> Result<WorktreeHandle> {
    let top = git_stdout(cwd, &["rev-parse", "--show-toplevel"]).with_context(|| {
        format!(
            "Worktree isolation requires a git repository (not a git repo: {})",
            cwd.display()
        )
    })?;
    let repo_root = PathBuf::from(top.trim());
    let canonical_repo = std::fs::canonicalize(&repo_root).unwrap_or_else(|_| repo_root.clone());
    let canonical_cwd = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let relative_subdir = canonical_cwd
        .strip_prefix(&canonical_repo)
        .map(Path::to_path_buf)
        .unwrap_or_default();

    let id = &Uuid::new_v4().simple().to_string()[..10];
    let worktree_dir = crate::config::private_temp_dir("worktrees")?.join(format!("wt-{id}"));
    let wt_str = worktree_dir.to_string_lossy().into_owned();

    // Parallel runs may create several worktrees of the same repo at once; serialize
    // `git worktree add` so concurrent calls never race on `.git/worktrees` metadata.
    let _guard = WORKTREE_CREATE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    run_git(
        &repo_root,
        &["worktree", "add", "--detach", &wt_str, "HEAD"],
    )
    .with_context(|| format!("Failed to create temporary git worktree at {wt_str}"))?;
    #[cfg(unix)]
    let _ = crate::config::ensure_private_dir(&worktree_dir);

    let dirty_snapshot = match snapshot_dirty_workspace(&repo_root, &worktree_dir) {
        Ok(dirty) => dirty,
        Err(err) => {
            let _ = remove_worktree(&repo_root, &worktree_dir);
            return Err(err);
        }
    };

    let base_commit = match git_stdout(&worktree_dir, &["rev-parse", "HEAD"]) {
        Ok(sha) => sha.trim().to_string(),
        Err(err) => {
            let _ = remove_worktree(&repo_root, &worktree_dir);
            return Err(err);
        }
    };
    if let Ok(git_dir) = worktree_git_dir(&worktree_dir) {
        let _ = std::fs::write(
            git_dir.join("freemux-base-commit"),
            format!("{base_commit}\n"),
        );
    }

    Ok(WorktreeHandle {
        repo_root,
        worktree_dir,
        relative_subdir,
        dirty_snapshot,
        base_commit,
    })
}

/// Copy uncommitted tracked edits and non-ignored untracked files from `repo_root` into
/// `worktree_dir` and commit them as a detached baseline so `git diff HEAD` reports only
/// changes made by the worker. `repo_root` is only read, never modified.
fn snapshot_dirty_workspace(repo_root: &Path, worktree_dir: &Path) -> Result<bool> {
    let tracked_patch = git_stdout_bytes(
        repo_root,
        &["diff", "--binary", "--ignore-submodules=all", "HEAD"],
    )?;
    let has_tracked_diff = !tracked_patch.is_empty();
    if has_tracked_diff {
        let patch_file = crate::config::private_temp_dir("worktree")?
            .join(format!("freemux-dirty-{}.diff", Uuid::new_v4()));
        crate::config::write_private_file(&patch_file, &tracked_patch)?;
        let patch_str = patch_file.to_string_lossy().into_owned();
        let apply_res = run_git(
            worktree_dir,
            &["apply", "--binary", "--whitespace=nowarn", &patch_str],
        );
        let _ = std::fs::remove_file(&patch_file);
        apply_res.context("Failed to snapshot uncommitted tracked changes into worktree")?;
    }

    let untracked = git_stdout_bytes(
        repo_root,
        &["ls-files", "--others", "--exclude-standard", "-z"],
    )?;
    let mut copied_files = 0usize;
    let mut copied_bytes = 0u64;
    let mut any_copied = false;
    for raw in untracked.split(|&b| b == 0) {
        if raw.is_empty() {
            continue;
        }
        let Ok(rel) = std::str::from_utf8(raw) else {
            continue;
        };
        let rel_path = Path::new(rel);
        if rel_path.as_os_str().is_empty()
            || rel_path.components().any(|c| {
                matches!(
                    c,
                    std::path::Component::ParentDir
                        | std::path::Component::RootDir
                        | std::path::Component::Prefix(_)
                )
            })
        {
            continue;
        }
        let src = repo_root.join(rel_path);
        let Ok(meta) = std::fs::symlink_metadata(&src) else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_UNTRACKED_FILE_BYTES {
            continue;
        }
        if copied_files >= MAX_UNTRACKED_FILES
            || copied_bytes.saturating_add(meta.len()) > MAX_UNTRACKED_TOTAL_BYTES
        {
            break;
        }
        let dst = worktree_dir.join(rel_path);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&src, &dst)
            .with_context(|| format!("Failed to copy untracked file {} into worktree", rel))?;
        copied_files += 1;
        copied_bytes += meta.len();
        any_copied = true;
    }

    if !has_tracked_diff && !any_copied {
        return Ok(false);
    }

    run_git(worktree_dir, &["add", "--all"])?;
    let status = git_stdout(worktree_dir, &["status", "--porcelain"])?;
    if status.trim().is_empty() {
        return Ok(false);
    }

    run_git(
        worktree_dir,
        &[
            "-c",
            "user.name=freemux",
            "-c",
            "user.email=freemux@local",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--no-verify",
            "-m",
            "freemux: dirty workspace baseline",
        ],
    )
    .context("Failed to commit dirty workspace baseline in worktree")?;

    Ok(true)
}

/// Inspect changes made inside `handle.worktree_dir` compared to its baseline commit.
/// Returns `Ok(None)` when the subagent made no file modifications or additions.
pub fn collect_worktree_diff(handle: &WorktreeHandle) -> Result<Option<WorktreeDiff>> {
    // Stage intent-to-add (`-N`) for untracked files (respecting `.gitignore`) so
    // `git diff <base>` captures newly created files alongside modifications.
    let _ = run_git(&handle.worktree_dir, &["add", "-N", "--all"]);

    let base = if handle.base_commit.is_empty() {
        "HEAD"
    } else {
        handle.base_commit.as_str()
    };

    let raw_diff = git_stdout(&handle.worktree_dir, &["diff", "--binary", base])?;
    if raw_diff.trim().is_empty() {
        return Ok(None);
    }

    let stat = git_stdout(&handle.worktree_dir, &["diff", "--stat", base]).unwrap_or_default();
    let numstat =
        git_stdout(&handle.worktree_dir, &["diff", "--numstat", base]).unwrap_or_default();
    let (files_changed, insertions, deletions) = parse_numstat(&numstat);

    let redacted_diff = crate::sessions::redact_secrets(&raw_diff);
    let redacted_stat = crate::sessions::redact_secrets(stat.trim());

    let (diff, truncated) = if redacted_diff.len() > MAX_DIFF_BYTES {
        let mut end = MAX_DIFF_BYTES;
        while end > 0 && !redacted_diff.is_char_boundary(end) {
            end -= 1;
        }
        (
            format!(
                "{}\n\n... [diff truncated at {} KB — full changes remain in {}]",
                &redacted_diff[..end],
                MAX_DIFF_BYTES / 1024,
                handle.worktree_dir.display()
            ),
            true,
        )
    } else {
        (redacted_diff, false)
    };

    Ok(Some(WorktreeDiff {
        repo_root: handle.repo_root.to_string_lossy().into_owned(),
        worktree_path: handle.worktree_dir.to_string_lossy().into_owned(),
        stat: redacted_stat,
        files_changed,
        insertions,
        deletions,
        diff,
        truncated,
        includes_uncommitted: handle.dirty_snapshot,
        base_commit: handle.base_commit.clone(),
        verify: None,
    }))
}

/// Run `command` through the platform shell inside `cwd` (the worker's worktree directory).
/// `timeout_sec = 0` disables the timeout. Never fails: spawn errors are reported as a failed check.
pub async fn run_verify(
    cwd: &Path,
    command: &str,
    timeout_sec: u64,
    cancel: Option<watch::Receiver<bool>>,
) -> VerifyResult {
    // On Windows the command travels through an environment variable that `cmd` expands
    // before parsing, so quotes inside it (`--features "a b"`) reach cmd untouched instead
    // of being re-escaped by Rust's C-runtime argument quoting.
    let (program, args, env) = if cfg!(windows) {
        (
            "cmd",
            vec![
                "/D".to_string(),
                "/C".to_string(),
                format!("%{VERIFY_ENV_VAR}%"),
            ],
            vec![(VERIFY_ENV_VAR.to_string(), command.to_string())],
        )
    } else {
        (
            "sh",
            vec!["-c".to_string(), command.to_string()],
            Vec::new(),
        )
    };
    let spec = SpawnSpec {
        command: ResolvedCommand {
            program: PathBuf::from(program),
            prefix_args: Vec::new(),
            resolution_kind: ResolutionKind::DirectBinary,
        },
        args,
        cwd: cwd.to_path_buf(),
        env,
        timeout: Duration::from_secs(timeout_sec),
        max_output_bytes: MAX_VERIFY_OUTPUT_BYTES,
        events: None,
        cancel,
    };

    match run_process(spec).await {
        Ok(out) => {
            let combined = format!("{}\n{}", out.stdout.trim_end(), out.stderr.trim_end());
            VerifyResult {
                command: command.to_string(),
                passed: !out.timed_out && out.exit_code == Some(0),
                exit_code: out.exit_code,
                timed_out: out.timed_out,
                elapsed_ms: out.elapsed_ms,
                output_tail: tail_chars(
                    &crate::sessions::redact_secrets(combined.trim()),
                    VERIFY_TAIL_CHARS,
                ),
            }
        }
        Err(e) => VerifyResult {
            command: command.to_string(),
            passed: false,
            exit_code: None,
            timed_out: false,
            elapsed_ms: 0,
            output_tail: crate::sessions::redact_secrets(&format!(
                "Failed to start verify command: {e}"
            )),
        },
    }
}

fn tail_chars(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let tail: String = text.chars().skip(count - max_chars).collect();
    format!("...{tail}")
}

/// Apply all changes from `worktree_path` into `repo_root` via `git apply --3way`,
/// then remove the temporary worktree.
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub fn apply_worktree_changes(repo_root: &Path, worktree_path: &Path) -> Result<String> {
    let _ = run_git(worktree_path, &["add", "-N", "--all"]);
    let base = read_worktree_base_commit(worktree_path);
    let patch = git_stdout(worktree_path, &["diff", "--binary", &base])?;
    if patch.trim().is_empty() {
        let _ = remove_worktree(repo_root, worktree_path);
        return Ok("No changes to apply.".to_string());
    }

    let stat = git_stdout(worktree_path, &["diff", "--stat", &base]).unwrap_or_default();
    let (files, ins, del) = parse_numstat(
        &git_stdout(worktree_path, &["diff", "--numstat", &base]).unwrap_or_default(),
    );

    let patch_file = crate::config::private_temp_dir("worktree")?
        .join(format!("freemux-patch-{}.diff", Uuid::new_v4()));
    crate::config::write_private_file(&patch_file, patch.as_bytes())?;
    let patch_str = patch_file.to_string_lossy().into_owned();

    let apply_res = run_git(repo_root, &["apply", "--3way", &patch_str])
        .or_else(|_| run_git(repo_root, &["apply", &patch_str]));
    let _ = std::fs::remove_file(&patch_file);

    apply_res.with_context(|| {
        format!(
            "git apply failed (worktree preserved at {})",
            worktree_path.display()
        )
    })?;

    let _ = remove_worktree(repo_root, worktree_path);
    let summary = if files > 0 {
        format!("Applied {files} file(s) (+{ins} -{del}).")
    } else if !stat.trim().is_empty() {
        format!(
            "Applied worktree patch ({}).",
            stat.lines().last().unwrap_or("")
        )
    } else {
        "Applied worktree patch.".to_string()
    };
    Ok(summary)
}

/// Remove a temporary worktree cleanly (both git registration and directory).
pub fn remove_worktree(repo_root: &Path, worktree_path: &Path) -> Result<()> {
    let wt_str = worktree_path.to_string_lossy().into_owned();
    let res = run_git(repo_root, &["worktree", "remove", "--force", &wt_str]);
    if worktree_path.exists() {
        let _ = std::fs::remove_dir_all(worktree_path);
    }
    let _ = run_git(repo_root, &["worktree", "prune"]);
    res
}

fn worktree_git_dir(worktree_path: &Path) -> Result<PathBuf> {
    let raw = git_stdout(worktree_path, &["rev-parse", "--git-dir"])?;
    let p = PathBuf::from(raw.trim());
    Ok(if p.is_absolute() {
        p
    } else {
        worktree_path.join(p)
    })
}

fn read_worktree_base_commit(worktree_path: &Path) -> String {
    let Ok(git_dir) = worktree_git_dir(worktree_path) else {
        return "HEAD".to_string();
    };
    let Ok(raw) = std::fs::read_to_string(git_dir.join("freemux-base-commit")) else {
        return "HEAD".to_string();
    };
    let trimmed = raw.trim();
    if (7..=64).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        trimmed.to_string()
    } else {
        "HEAD".to_string()
    }
}

fn parse_numstat(numstat: &str) -> (usize, usize, usize) {
    let mut files = 0usize;
    let mut ins = 0usize;
    let mut del = 0usize;
    for line in numstat.lines() {
        let mut parts = line.split('\t');
        let Some(a) = parts.next() else { continue };
        let Some(b) = parts.next() else { continue };
        if parts.next().is_none() {
            continue;
        }
        files += 1;
        ins += a.parse::<usize>().unwrap_or(0);
        del += b.parse::<usize>().unwrap_or(0);
    }
    (files, ins, del)
}

fn run_git(cwd: &Path, args: &[&str]) -> Result<()> {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .with_context(|| format!("Failed to execute git {:?}", args))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(anyhow!(
            "git {} failed: {}",
            args.join(" "),
            if stderr.is_empty() {
                format!("exit {:?}", out.status.code())
            } else {
                stderr
            }
        ));
    }
    Ok(())
}

fn git_stdout_bytes(cwd: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .output()
        .with_context(|| format!("Failed to execute git {:?}", args))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(anyhow!(
            "git {} failed: {}",
            args.join(" "),
            if stderr.is_empty() {
                format!("exit {:?}", out.status.code())
            } else {
                stderr
            }
        ));
    }
    Ok(out.stdout)
}

fn git_stdout(cwd: &Path, args: &[&str]) -> Result<String> {
    let bytes = git_stdout_bytes(cwd, args)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_git_numstat_totals() {
        let raw = "12\t3\tsrc/main.rs\n5\t0\tsrc/new.rs\n-\t-\tlogo.png\n";
        assert_eq!(parse_numstat(raw), (3, 17, 3));
    }

    #[tokio::test]
    async fn verify_reports_pass_and_failure_with_output_tail() {
        let dir = tempfile::tempdir().unwrap();
        let ok = run_verify(dir.path(), "echo verify-ok", 30, None).await;
        assert!(ok.passed);
        assert_eq!(ok.exit_code, Some(0));
        assert!(ok.output_tail.contains("verify-ok"));

        // Embedded quotes must survive the platform shell unchanged.
        let quoted = run_verify(dir.path(), "echo \"a b\"", 30, None).await;
        assert!(quoted.passed);
        assert!(quoted.output_tail.contains("a b"));
        assert!(!quoted.output_tail.contains("\\\""));

        let bad = run_verify(dir.path(), "echo boom && exit 3", 30, None).await;
        assert!(!bad.passed);
        assert_eq!(bad.exit_code, Some(3));
        assert!(bad.output_tail.contains("boom"));

        // Verify output is redacted BEFORE cutting the tail so boundary secrets are scrubbed.
        let secret_cmd = format!("echo TOKEN={}{}", "sk_live_", "51AbCdEfGhIjKlMnOpQrStUvWx");
        let redacted = run_verify(dir.path(), &secret_cmd, 30, None).await;
        assert!(redacted.passed);
        assert!(redacted.output_tail.contains("[REDACTED]"));
        assert!(!redacted.output_tail.contains("51AbCdEfGhIjKlMnOpQrStUvWx"));

        let boundary_cmd = format!(
            "echo {}{}_{}",
            "sk_live_",
            "51AbCdEfGhIjKlMnOpQrStUvWx",
            "z".repeat(VERIFY_TAIL_CHARS - 10)
        );
        let boundary = run_verify(dir.path(), &boundary_cmd, 30, None).await;
        assert!(boundary.passed);
        assert!(
            !boundary.output_tail.contains("StUvWx"),
            "{}",
            boundary.output_tail
        );
    }

    #[test]
    fn tail_chars_keeps_the_end() {
        assert_eq!(tail_chars("abc", 5), "abc");
        assert_eq!(tail_chars("abcdef", 3), "...def");
    }

    #[test]
    fn worktree_lifecycle_collects_and_applies_modified_and_new_files() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();

        run_git(repo, &["init"]).unwrap();
        run_git(repo, &["config", "user.email", "test@freemux.dev"]).unwrap();
        run_git(repo, &["config", "user.name", "freemux-test"]).unwrap();
        std::fs::write(repo.join("hello.txt"), "line1\n").unwrap();
        run_git(repo, &["add", "."]).unwrap();
        run_git(repo, &["commit", "-m", "init"]).unwrap();

        let handle = create_worktree(repo).unwrap();
        assert!(handle.worktree_dir.is_dir());
        assert!(!handle.dirty_snapshot);

        // Modify an existing file and add a brand-new file inside the isolated worktree.
        std::fs::write(handle.worktree_dir.join("hello.txt"), "line1\nline2\n").unwrap();
        std::fs::write(handle.worktree_dir.join("added.txt"), "brand new\n").unwrap();

        // Main repo is still completely untouched!
        assert_eq!(
            std::fs::read_to_string(repo.join("hello.txt")).unwrap(),
            "line1\n"
        );
        assert!(!repo.join("added.txt").exists());

        let diff = collect_worktree_diff(&handle)
            .unwrap()
            .expect("expected diff");
        assert!(!diff.includes_uncommitted);
        assert_eq!(diff.files_changed, 2);
        assert_eq!(diff.insertions, 2);
        assert_eq!(diff.deletions, 0);
        assert!(diff.diff.contains("+line2"));
        assert!(diff.diff.contains("+brand new"));

        let msg = apply_worktree_changes(&handle.repo_root, &handle.worktree_dir).unwrap();
        assert!(msg.contains("2 file(s)"));
        assert_eq!(
            std::fs::read_to_string(repo.join("hello.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "line1\nline2\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("added.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "brand new\n"
        );
        assert!(!handle.worktree_dir.exists());
    }

    #[test]
    fn dirty_worktree_sees_uncommitted_tracked_and_untracked_files_and_diffs_only_worker_edits() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();

        run_git(repo, &["init"]).unwrap();
        run_git(repo, &["config", "user.email", "test@freemux.dev"]).unwrap();
        run_git(repo, &["config", "user.name", "freemux-test"]).unwrap();
        std::fs::write(repo.join(".gitignore"), "*.log\n").unwrap();
        std::fs::write(repo.join("hello.txt"), "base\n").unwrap();
        run_git(repo, &["add", ".gitignore", "hello.txt"]).unwrap();
        run_git(repo, &["commit", "-m", "init"]).unwrap();

        // Create uncommitted tracked modification, staged new file, untracked file, and ignored file.
        std::fs::write(repo.join("hello.txt"), "base\nuser-uncommitted\n").unwrap();
        std::fs::write(repo.join("staged.txt"), "staged\n").unwrap();
        run_git(repo, &["add", "staged.txt"]).unwrap();
        std::fs::write(repo.join("draft.txt"), "draft-v1\n").unwrap();
        std::fs::write(repo.join("ignored.log"), "secret-log\n").unwrap();

        let handle = create_worktree(repo).unwrap();
        assert!(handle.dirty_snapshot);
        assert_eq!(
            std::fs::read_to_string(handle.worktree_dir.join("hello.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "base\nuser-uncommitted\n"
        );
        assert_eq!(
            std::fs::read_to_string(handle.worktree_dir.join("staged.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "staged\n"
        );
        assert_eq!(
            std::fs::read_to_string(handle.worktree_dir.join("draft.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "draft-v1\n"
        );
        assert!(!handle.worktree_dir.join("ignored.log").exists());

        // Before worker changes anything, worktree diff must be empty.
        assert!(collect_worktree_diff(&handle).unwrap().is_none());

        // Worker modifies tracked, previously-untracked, and brand-new files.
        std::fs::write(
            handle.worktree_dir.join("hello.txt"),
            "base\nuser-uncommitted\nworker-edit\n",
        )
        .unwrap();
        std::fs::write(
            handle.worktree_dir.join("draft.txt"),
            "draft-v1\nworker-draft\n",
        )
        .unwrap();
        std::fs::write(handle.worktree_dir.join("worker_new.txt"), "new\n").unwrap();

        let diff = collect_worktree_diff(&handle)
            .unwrap()
            .expect("expected worker delta diff");
        assert!(diff.includes_uncommitted);
        assert_eq!(diff.files_changed, 3);
        assert!(diff.diff.contains("+worker-edit"), "{}", diff.diff);
        assert!(diff.diff.contains("+worker-draft"), "{}", diff.diff);
        assert!(diff.diff.contains("+new"), "{}", diff.diff);
        assert!(!diff.diff.contains("+user-uncommitted"), "{}", diff.diff);
        assert!(!diff.diff.contains("+staged"), "{}", diff.diff);

        let msg = apply_worktree_changes(&handle.repo_root, &handle.worktree_dir).unwrap();
        assert!(msg.contains("3 file(s)"));
        assert!(!handle.worktree_dir.exists());

        assert_eq!(
            std::fs::read_to_string(repo.join("hello.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "base\nuser-uncommitted\nworker-edit\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("staged.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "staged\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("draft.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "draft-v1\nworker-draft\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("worker_new.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "new\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("ignored.log")).unwrap(),
            "secret-log\n"
        );
    }

    #[test]
    fn conflicting_apply_preserves_worktree_and_remove_discards_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();

        run_git(repo, &["init"]).unwrap();
        run_git(repo, &["config", "user.email", "test@freemux.dev"]).unwrap();
        run_git(repo, &["config", "user.name", "freemux-test"]).unwrap();
        std::fs::write(repo.join("file.txt"), "line1\n").unwrap();
        run_git(repo, &["add", "file.txt"]).unwrap();
        run_git(repo, &["commit", "-m", "init"]).unwrap();

        let handle = create_worktree(repo).unwrap();
        std::fs::write(handle.worktree_dir.join("file.txt"), "worker-change\n").unwrap();
        std::fs::write(repo.join("file.txt"), "main-conflict\n").unwrap();

        let err = apply_worktree_changes(&handle.repo_root, &handle.worktree_dir)
            .expect_err("conflicting apply should fail");
        let err_msg = err.to_string();
        assert!(
            err_msg.contains("worktree preserved at"),
            "unexpected error: {err_msg}"
        );
        assert!(handle.worktree_dir.exists());
        assert_eq!(
            std::fs::read_to_string(repo.join("file.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "main-conflict\n"
        );

        remove_worktree(&handle.repo_root, &handle.worktree_dir).unwrap();
        assert!(!handle.worktree_dir.exists());
        assert_eq!(
            std::fs::read_to_string(repo.join("file.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "main-conflict\n"
        );
    }

    #[test]
    fn worktree_captures_and_applies_changes_even_when_worker_commits() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();

        run_git(repo, &["init"]).unwrap();
        run_git(repo, &["config", "user.email", "test@freemux.dev"]).unwrap();
        run_git(repo, &["config", "user.name", "freemux-test"]).unwrap();
        std::fs::write(repo.join("a.txt"), "a-v1\n").unwrap();
        std::fs::write(repo.join("b.txt"), "b-v1\n").unwrap();
        run_git(repo, &["add", "a.txt", "b.txt"]).unwrap();
        run_git(repo, &["commit", "-m", "init"]).unwrap();

        let handle = create_worktree(repo).unwrap();
        assert!(!handle.base_commit.is_empty());

        // Worker edits a.txt and commits it inside the worktree, then edits b.txt uncommitted
        // and creates untracked c.txt.
        std::fs::write(handle.worktree_dir.join("a.txt"), "a-v2-committed\n").unwrap();
        run_git(&handle.worktree_dir, &["add", "a.txt"]).unwrap();
        run_git(
            &handle.worktree_dir,
            &[
                "-c",
                "user.name=worker",
                "-c",
                "user.email=worker@local",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--no-verify",
                "-m",
                "worker commit",
            ],
        )
        .unwrap();
        std::fs::write(handle.worktree_dir.join("b.txt"), "b-v2-uncommitted\n").unwrap();
        std::fs::write(handle.worktree_dir.join("c.txt"), "c-new\n").unwrap();

        let diff = collect_worktree_diff(&handle)
            .unwrap()
            .expect("committed + uncommitted worker edits must both be captured");
        assert!(!diff.base_commit.is_empty());
        assert_eq!(diff.files_changed, 3);
        assert!(diff.diff.contains("+a-v2-committed"), "{}", diff.diff);
        assert!(diff.diff.contains("+b-v2-uncommitted"), "{}", diff.diff);
        assert!(diff.diff.contains("+c-new"), "{}", diff.diff);

        let msg = apply_worktree_changes(&handle.repo_root, &handle.worktree_dir).unwrap();
        assert!(msg.contains("3 file(s)"));
        assert!(!handle.worktree_dir.exists());
        assert_eq!(
            std::fs::read_to_string(repo.join("a.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "a-v2-committed\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("b.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "b-v2-uncommitted\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("c.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "c-new\n"
        );
    }

    #[test]
    fn collect_worktree_diff_redacts_secrets_while_apply_preserves_real_file() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();

        run_git(repo, &["init"]).unwrap();
        run_git(repo, &["config", "user.email", "test@freemux.dev"]).unwrap();
        run_git(repo, &["config", "user.name", "freemux-test"]).unwrap();
        std::fs::write(repo.join("base.txt"), "ok\n").unwrap();
        run_git(repo, &["add", "base.txt"]).unwrap();
        run_git(repo, &["commit", "-m", "init"]).unwrap();

        let handle = create_worktree(repo).unwrap();
        let secret_val = format!("sk-ant-{}abcd1234", "secret987654");
        std::fs::write(
            handle.worktree_dir.join("leak.env"),
            format!("API_KEY={secret_val}\n"),
        )
        .unwrap();

        let diff = collect_worktree_diff(&handle)
            .unwrap()
            .expect("expected worktree diff");
        assert!(diff.diff.contains("[REDACTED]"), "{}", diff.diff);
        assert!(!diff.diff.contains(&secret_val), "{}", diff.diff);

        // `apply_worktree_changes` reads directly from git in the worktree so the real local edit applies intact.
        let _ = apply_worktree_changes(&handle.repo_root, &handle.worktree_dir).unwrap();
        assert_eq!(
            std::fs::read_to_string(repo.join("leak.env"))
                .unwrap()
                .replace("\r\n", "\n"),
            format!("API_KEY={secret_val}\n")
        );
    }
}
