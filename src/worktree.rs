//! Isolated `git worktree` execution + unified diff extraction, apply, and discard.
//!
//! Lets subagent workers edit files in a detached temporary worktree so the
//! user's primary working copy is never touched until they inspect and approve
//! the resulting diff.

use std::collections::BTreeSet;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use serde::Serialize;
use tokio::process::Command;
use tokio::sync::{Mutex, watch};
use uuid::Uuid;

use crate::process::{OutputReaders, SpawnSpec, run_process};
use crate::process_tree::ProcessTree;
use crate::resolver::{ResolutionKind, ResolvedCommand};

const MAX_DIFF_BYTES: usize = 256 * 1024;
const MAX_VERIFY_OUTPUT_BYTES: usize = 1024 * 1024;
const VERIFY_TAIL_CHARS: usize = 4000;
const VERIFY_ENV_VAR: &str = "FREEMUX_VERIFY_CMD";
const MAX_UNTRACKED_FILES: usize = 2000;
const MAX_UNTRACKED_FILE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_UNTRACKED_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
const GIT_TIMEOUT: Duration = Duration::from_secs(60);
const GIT_WORKTREE_TIMEOUT: Duration = Duration::from_secs(120);
/// Subject of the baseline commit made from uncommitted local changes.
const DIRTY_BASELINE_SUBJECT: &str = "freemux: dirty workspace baseline";

/// Serializes `.git/worktrees` metadata mutations (`add` / `remove` / `prune`).
/// Never held across dirty-workspace file copies or directory removal.
static WORKTREE_META_LOCK: Mutex<()> = Mutex::const_new(());
/// Serializes applying: a patch is checked first and written after, and a second patch to the
/// same file in between would undo what the check established.
static APPLY_LOCK: Mutex<()> = Mutex::const_new(());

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
    /// Number of non-ignored untracked files skipped because snapshot size/count limits were hit.
    pub skipped_untracked: usize,
    /// Held for as long as any clone of the handle exists. `None` when the OS refuses the lock.
    _run_lock: Option<Arc<RunLock>>,
}

/// Tells every freemux process that a run is still working in a worktree. The OS lets go of the
/// lock when the process ends in any way, so a file left behind means nothing by itself.
#[derive(Debug)]
struct RunLock {
    path: PathBuf,
    file: Option<File>,
}

impl RunLock {
    /// Next to the worktree, where neither the worker nor `git worktree remove` gets at it.
    fn path_for(worktree_dir: &Path) -> PathBuf {
        worktree_dir.with_extension("lock")
    }

    fn acquire(worktree_dir: &Path) -> Option<Self> {
        let path = Self::path_for(worktree_dir);
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&path)
            .ok()?;
        file.try_lock().ok()?;
        Some(Self {
            path,
            file: Some(file),
        })
    }

    fn is_held(worktree_dir: &Path) -> bool {
        // Shared, so that two processes asking at once do not take each other for a run.
        File::open(Self::path_for(worktree_dir))
            .is_ok_and(|file| matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock)))
    }
}

impl Drop for RunLock {
    fn drop(&mut self) {
        drop(self.file.take());
        let _ = std::fs::remove_file(&self.path);
    }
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

/// Top-level directory of the repository that contains `cwd`.
pub async fn repo_root_of(cwd: &Path) -> Result<PathBuf> {
    let top = git_stdout(cwd, &["rev-parse", "--show-toplevel"])
        .await
        .with_context(|| {
            format!(
                "Worktree isolation requires a git repository (not a git repo: {})",
                cwd.display()
            )
        })?;
    Ok(PathBuf::from(top.trim()))
}

/// Create a detached temporary `git worktree` rooted at `HEAD` for `cwd`.
pub async fn create_worktree(cwd: &Path) -> Result<WorktreeHandle> {
    let repo_root = repo_root_of(cwd).await?;
    let canonical_repo = std::fs::canonicalize(&repo_root).unwrap_or_else(|_| repo_root.clone());
    let canonical_cwd = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let relative_subdir = canonical_cwd
        .strip_prefix(&canonical_repo)
        .map(Path::to_path_buf)
        .unwrap_or_default();

    let id = &Uuid::new_v4().simple().to_string()[..10];
    let worktree_dir = crate::config::private_temp_dir("worktrees")?.join(format!("wt-{id}"));
    let wt_str = worktree_dir.to_string_lossy().into_owned();
    let run_lock = RunLock::acquire(&worktree_dir).map(Arc::new);

    // Parallel runs may create several worktrees of the same repo at once; serialize
    // `git worktree add` so concurrent calls never race on `.git/worktrees` metadata.
    // Drop the lock before snapshotting dirty files or cleaning up on failure.
    {
        let _guard = WORKTREE_META_LOCK.lock().await;
        run_git_with_timeout(
            &repo_root,
            &["worktree", "add", "--detach", &wt_str, "HEAD"],
            GIT_WORKTREE_TIMEOUT,
        )
        .await
        .with_context(|| format!("Failed to create temporary git worktree at {wt_str}"))?;
        #[cfg(unix)]
        let _ = crate::config::ensure_private_dir(&worktree_dir);
    }

    let (dirty_snapshot, skipped_untracked) =
        match snapshot_dirty_workspace(&repo_root, &worktree_dir).await {
            Ok(res) => res,
            Err(err) => {
                let _ = remove_worktree(&repo_root, &worktree_dir).await;
                return Err(err);
            }
        };

    let base_commit = match git_stdout(&worktree_dir, &["rev-parse", "HEAD"]).await {
        Ok(sha) => sha.trim().to_string(),
        Err(err) => {
            let _ = remove_worktree(&repo_root, &worktree_dir).await;
            return Err(err);
        }
    };
    if let Ok(git_dir) = resolve_git_dir(&worktree_dir).await {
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
        skipped_untracked,
        _run_lock: run_lock,
    })
}

fn is_safe_rel_path(rel: &Path) -> bool {
    !rel.as_os_str().is_empty()
        && !rel.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct UntrackedCopySummary {
    copied_files: usize,
    skipped_files: usize,
}

fn copy_untracked_files(
    repo_root: &Path,
    worktree_dir: &Path,
    untracked_nul: &[u8],
) -> Result<UntrackedCopySummary> {
    copy_untracked_files_with_limits(
        repo_root,
        worktree_dir,
        untracked_nul,
        MAX_UNTRACKED_FILES,
        MAX_UNTRACKED_FILE_BYTES,
        MAX_UNTRACKED_TOTAL_BYTES,
    )
}

fn copy_untracked_files_with_limits(
    repo_root: &Path,
    worktree_dir: &Path,
    untracked_nul: &[u8],
    max_files: usize,
    max_file_bytes: u64,
    max_total_bytes: u64,
) -> Result<UntrackedCopySummary> {
    let mut copied_files = 0usize;
    let mut copied_bytes = 0u64;
    let mut skipped_files = 0usize;
    for raw in untracked_nul.split(|&b| b == 0) {
        if raw.is_empty() {
            continue;
        }
        let Ok(rel) = std::str::from_utf8(raw) else {
            continue;
        };
        let rel_path = Path::new(rel);
        if !is_safe_rel_path(rel_path) {
            continue;
        }
        let src = repo_root.join(rel_path);
        let Ok(meta) = std::fs::symlink_metadata(&src) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        if meta.len() > max_file_bytes
            || copied_files >= max_files
            || copied_bytes.saturating_add(meta.len()) > max_total_bytes
        {
            skipped_files += 1;
            continue;
        }
        let dst = worktree_dir.join(rel_path);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&src, &dst)
            .with_context(|| format!("Failed to copy untracked file {} into worktree", rel))?;
        copied_files += 1;
        copied_bytes += meta.len();
    }
    Ok(UntrackedCopySummary {
        copied_files,
        skipped_files,
    })
}

/// Format a human/UI warning when untracked dirty-workspace files were skipped by snapshot limits.
pub fn format_skipped_untracked_warning(skipped: usize) -> Option<String> {
    (skipped > 0).then(|| {
        format!(
            "[freemux worktree] warning: {skipped} untracked file(s) skipped (snapshot cap: {MAX_UNTRACKED_FILES} files / {} MB per file / {} MB total)\n",
            MAX_UNTRACKED_FILE_BYTES / (1024 * 1024),
            MAX_UNTRACKED_TOTAL_BYTES / (1024 * 1024),
        )
    })
}

/// Copy uncommitted tracked edits and non-ignored untracked files from `repo_root` into
/// `worktree_dir` and commit them as a detached baseline so `git diff HEAD` reports only
/// changes made by the worker. `repo_root` is only read, never modified.
async fn snapshot_dirty_workspace(repo_root: &Path, worktree_dir: &Path) -> Result<(bool, usize)> {
    let tracked_patch = git_stdout_bytes(
        repo_root,
        &["diff", "--binary", "--ignore-submodules=all", "HEAD"],
    )
    .await?;
    let has_tracked_diff = !tracked_patch.is_empty();
    if has_tracked_diff {
        let patch_file = crate::config::private_temp_dir("worktree")?
            .join(format!("freemux-dirty-{}.diff", Uuid::new_v4()));
        crate::config::write_private_file(&patch_file, &tracked_patch)?;
        let patch_str = crate::config::strip_verbatim_prefix(patch_file.clone())
            .to_string_lossy()
            .into_owned();
        let apply_res = run_git(
            worktree_dir,
            &["apply", "--binary", "--whitespace=nowarn", &patch_str],
        )
        .await;
        let _ = std::fs::remove_file(&patch_file);
        apply_res.context("Failed to snapshot uncommitted tracked changes into worktree")?;
    }

    let untracked = git_stdout_bytes(
        repo_root,
        &["ls-files", "--others", "--exclude-standard", "-z"],
    )
    .await?;
    let repo_owned = repo_root.to_path_buf();
    let wt_owned = worktree_dir.to_path_buf();
    let summary = tokio::task::spawn_blocking(move || {
        copy_untracked_files(&repo_owned, &wt_owned, &untracked)
    })
    .await
    .context("Untracked snapshot task panicked")??;
    if summary.skipped_files > 0 {
        tracing::warn!(
            skipped = summary.skipped_files,
            "Skipped untracked files exceeding worktree snapshot cap"
        );
    }

    if !has_tracked_diff && summary.copied_files == 0 {
        return Ok((false, summary.skipped_files));
    }

    run_git(worktree_dir, &["add", "--all"]).await?;
    let status = git_stdout(worktree_dir, &["status", "--porcelain"]).await?;
    if status.trim().is_empty() {
        return Ok((false, summary.skipped_files));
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
            DIRTY_BASELINE_SUBJECT,
        ],
    )
    .await
    .context("Failed to commit dirty workspace baseline in worktree")?;

    Ok((true, summary.skipped_files))
}

/// Inspect changes made inside `handle.worktree_dir` compared to its baseline commit.
/// Returns `Ok(None)` when the subagent made no file modifications or additions.
pub async fn collect_worktree_diff(handle: &WorktreeHandle) -> Result<Option<WorktreeDiff>> {
    collect_diff(
        &handle.repo_root,
        &handle.worktree_dir,
        &handle.base_commit,
        handle.dirty_snapshot,
    )
    .await
}

async fn collect_diff(
    repo_root: &Path,
    worktree_dir: &Path,
    base_commit: &str,
    includes_uncommitted: bool,
) -> Result<Option<WorktreeDiff>> {
    ensure_linked(repo_root, worktree_dir).await?;
    // Stage intent-to-add (`-N`) for untracked files (respecting `.gitignore`) so
    // `git diff <base>` captures newly created files alongside modifications.
    let _ = stage_worker_changes(worktree_dir, &["-N"]).await;

    let base = if base_commit.is_empty() {
        "HEAD"
    } else {
        base_commit
    };

    let raw_diff = git_stdout(worktree_dir, &["diff", "--binary", base]).await?;
    if raw_diff.trim().is_empty() {
        return Ok(None);
    }

    let stat = git_stdout(worktree_dir, &["diff", "--stat", base])
        .await
        .unwrap_or_default();
    let numstat = git_stdout(worktree_dir, &["diff", "--numstat", base])
        .await
        .unwrap_or_default();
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
                worktree_dir.display()
            ),
            true,
        )
    } else {
        (redacted_diff, false)
    };

    Ok(Some(WorktreeDiff {
        repo_root: repo_root.to_string_lossy().into_owned(),
        worktree_path: worktree_dir.to_string_lossy().into_owned(),
        stat: redacted_stat,
        files_changed,
        insertions,
        deletions,
        diff,
        truncated,
        includes_uncommitted,
        base_commit: base_commit.to_string(),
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
        idle_timeout: Duration::ZERO,
        max_output_bytes: MAX_VERIFY_OUTPUT_BYTES,
        stdin: None,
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

/// Reset `handle.worktree_dir` back to its baseline commit and remove any untracked files
/// left behind by a failed primary worker before a fallback backend runs.
pub async fn reset_worktree(handle: &WorktreeHandle) -> Result<()> {
    ensure_linked(&handle.repo_root, &handle.worktree_dir).await?;
    let base = if handle.base_commit.is_empty() {
        "HEAD"
    } else {
        handle.base_commit.as_str()
    };
    run_git(&handle.worktree_dir, &["reset", "--hard", base])
        .await
        .with_context(|| {
            format!(
                "Failed to reset worktree {} to {base}",
                handle.worktree_dir.display()
            )
        })?;
    run_git(&handle.worktree_dir, &["clean", "-fd"])
        .await
        .with_context(|| {
            format!(
                "Failed to clean untracked files in worktree {}",
                handle.worktree_dir.display()
            )
        })?;
    Ok(())
}

/// Snapshot all current edits and untracked files in `handle.worktree_dir` into a commit
/// and return the resulting `HEAD` SHA without updating `freemux-base-commit`.
pub async fn checkpoint_worktree(handle: &WorktreeHandle, label: &str) -> Result<String> {
    ensure_linked(&handle.repo_root, &handle.worktree_dir).await?;
    stage_worker_changes(&handle.worktree_dir, &[])
        .await
        .with_context(|| {
            format!(
                "Failed to stage checkpoint changes in worktree {}",
                handle.worktree_dir.display()
            )
        })?;
    let status = git_stdout(&handle.worktree_dir, &["status", "--porcelain"]).await?;
    if !status.trim().is_empty() {
        let clean_label: String = label
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .chars()
            .take(60)
            .collect();
        let safe_label = if clean_label.is_empty() {
            "step"
        } else {
            clean_label.as_str()
        };
        let msg = format!("freemux: checkpoint {safe_label}");
        run_git(
            &handle.worktree_dir,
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
                &msg,
            ],
        )
        .await
        .with_context(|| {
            format!(
                "Failed to commit checkpoint in worktree {}",
                handle.worktree_dir.display()
            )
        })?;
    }
    let sha = git_stdout(&handle.worktree_dir, &["rev-parse", "HEAD"]).await?;
    Ok(sha.trim().to_string())
}

/// Apply all changes from `worktree_path` into `repo_root` safely without dirtying
/// `repo_root` on conflict, then remove the temporary worktree.
pub async fn apply_worktree_changes(repo_root: &Path, worktree_path: &Path) -> Result<String> {
    let _guard = APPLY_LOCK.lock().await;
    ensure_linked(repo_root, worktree_path).await?;
    let _ = stage_worker_changes(worktree_path, &["-N"]).await;
    let base = read_worktree_base_commit(worktree_path).await;
    let patch = git_stdout_bytes(worktree_path, &["diff", "--binary", &base]).await?;
    if patch.iter().all(u8::is_ascii_whitespace) {
        let _ = remove_worktree(repo_root, worktree_path).await;
        return Ok("No changes to apply.".to_string());
    }

    let stat = git_stdout(worktree_path, &["diff", "--stat", &base])
        .await
        .unwrap_or_default();
    let (files, ins, del) = parse_numstat(
        &git_stdout(worktree_path, &["diff", "--numstat", &base])
            .await
            .unwrap_or_default(),
    );

    let patch_file = crate::config::private_temp_dir("worktree")?
        .join(format!("freemux-patch-{}.diff", Uuid::new_v4()));
    crate::config::write_private_file(&patch_file, &patch)?;
    let patch_str = crate::config::strip_verbatim_prefix(patch_file.clone())
        .to_string_lossy()
        .into_owned();

    let apply_res = if run_git(repo_root, &["apply", "--check", &patch_str])
        .await
        .is_ok()
    {
        run_git(repo_root, &["apply", &patch_str]).await
    } else {
        match probe_three_way_apply(repo_root, worktree_path, &base, &patch_str).await {
            Ok(()) => run_git(repo_root, &["apply", "--3way", &patch_str]).await,
            Err(probe_err) => Err(probe_err),
        }
    };
    let _ = std::fs::remove_file(&patch_file);

    apply_res.with_context(|| {
        format!(
            "git apply failed (main repository left untouched; worktree preserved at {})",
            worktree_path.display()
        )
    })?;

    let _ = remove_worktree(repo_root, worktree_path).await;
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

fn parse_raw_diff_entries(raw: &[u8]) -> Result<(BTreeSet<String>, Vec<String>)> {
    let mut tokens = raw.split(|&b| b == 0);
    let mut all_paths = BTreeSet::new();
    let mut added_paths = Vec::new();
    while let Some(meta) = tokens.next() {
        if meta.is_empty() {
            continue;
        }
        let meta_str =
            std::str::from_utf8(meta).context("Invalid UTF-8 in git diff --raw metadata")?;
        let status = meta_str.split_whitespace().last().unwrap_or("");
        let Some(first) = tokens.next() else {
            anyhow::bail!("Truncated git diff --raw output");
        };
        let first_str =
            std::str::from_utf8(first).context("Invalid UTF-8 path in git diff --raw")?;
        all_paths.insert(first_str.to_string());
        if status == "A" {
            added_paths.push(first_str.to_string());
        } else if status.starts_with('R') || status.starts_with('C') {
            let Some(second) = tokens.next() else {
                anyhow::bail!("Truncated rename/copy path in git diff --raw output");
            };
            let second_str =
                std::str::from_utf8(second).context("Invalid UTF-8 path in git diff --raw")?;
            all_paths.insert(second_str.to_string());
            if !first_str.eq_ignore_ascii_case(second_str) {
                added_paths.push(second_str.to_string());
            }
        }
    }
    Ok((all_paths, added_paths))
}

async fn probe_three_way_apply(
    repo_root: &Path,
    worktree_path: &Path,
    base: &str,
    patch_str: &str,
) -> Result<()> {
    let repo_git_dir = resolve_git_dir(repo_root).await?;
    let repo_index = repo_git_dir.join("index");
    if !repo_index.is_file() {
        anyhow::bail!("Repository has no git index for 3-way merge.");
    }

    let raw_diff = git_stdout_bytes(worktree_path, &["diff", "--raw", "-z", base]).await?;
    let (all_paths, added_paths) = parse_raw_diff_entries(&raw_diff)?;

    let dirty_raw = git_stdout_bytes(repo_root, &["diff", "--name-only", "-z"]).await?;
    for raw in dirty_raw.split(|&b| b == 0) {
        if raw.is_empty() {
            continue;
        }
        let dirty = std::str::from_utf8(raw).context("Invalid UTF-8 path in git diff")?;
        if all_paths.contains(dirty) {
            anyhow::bail!(
                "Cannot 3-way merge: '{dirty}' has unstaged local changes in working tree."
            );
        }
    }

    for added in &added_paths {
        if !is_safe_rel_path(Path::new(added)) {
            anyhow::bail!("Refusing unsafe path in diff: {added}");
        }
        if std::fs::symlink_metadata(repo_root.join(added)).is_ok() {
            anyhow::bail!("Cannot 3-way merge: '{added}' already exists in working directory.");
        }
    }

    let probe_index = crate::config::private_temp_dir("apply-probe")?
        .join(format!("index-{}", Uuid::new_v4().simple()));
    let probe_index_clone = probe_index.clone();
    tokio::task::spawn_blocking(move || std::fs::copy(&repo_index, &probe_index_clone))
        .await
        .context("3-way probe index copy panicked")?
        .context("Failed to copy git index for 3-way merge probe")?;

    let index_str = crate::config::strip_verbatim_prefix(probe_index.clone())
        .to_string_lossy()
        .into_owned();
    let res = run_git_env_with_timeout(
        repo_root,
        &["apply", "--cached", "--3way", patch_str],
        &[("GIT_INDEX_FILE", &index_str)],
        GIT_TIMEOUT,
    )
    .await;
    let _ = std::fs::remove_file(&probe_index);
    res
}

/// Remove a temporary worktree cleanly (both git registration and directory).
pub async fn remove_worktree(repo_root: &Path, worktree_path: &Path) -> Result<()> {
    let wt_str = worktree_path.to_string_lossy().into_owned();
    let res = {
        let _guard = WORKTREE_META_LOCK.lock().await;
        run_git_with_timeout(
            repo_root,
            &["worktree", "remove", "--force", &wt_str],
            GIT_WORKTREE_TIMEOUT,
        )
        .await
    };
    if worktree_path.exists() {
        let wt_owned = worktree_path.to_path_buf();
        let _ = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(wt_owned)).await;
    }
    let _ = std::fs::remove_file(RunLock::path_for(worktree_path));
    {
        let _guard = WORKTREE_META_LOCK.lock().await;
        let _ = run_git(repo_root, &["worktree", "prune"]).await;
    }
    res
}

/// Remove a finished worktree without applying it. `cwd` names the repository it was made from.
pub async fn discard_worktree(cwd: &Path, worktree_path: &Path) -> Result<()> {
    if let Ok(repo_root) = repo_root_of(cwd).await
        && registered_git_dir(&repo_root, worktree_path)
            .await?
            .is_some()
    {
        let removed = remove_worktree(&repo_root, worktree_path).await;
        return if worktree_path.exists() {
            removed.with_context(|| format!("Failed to remove {}", worktree_path.display()))
        } else {
            Ok(())
        };
    }
    if read_link_file(worktree_path).is_some_and(|git_dir| git_dir.is_dir()) {
        anyhow::bail!(
            "Worktree {} belongs to another repository, not to {}",
            worktree_path.display(),
            cwd.display()
        );
    }
    // The repository is gone, so there is no registration left to clean up.
    let _ = std::fs::remove_file(RunLock::path_for(worktree_path));
    let dir = worktree_path.to_path_buf();
    tokio::task::spawn_blocking(move || std::fs::remove_dir_all(dir))
        .await
        .context("Removing the worktree panicked")?
        .with_context(|| format!("Failed to remove {}", worktree_path.display()))
}

/// A worktree left on disk by a finished (or killed) run.
#[derive(Debug, Clone, Serialize)]
pub struct StoredWorktree {
    pub id: String,
    pub path: String,
    /// Repository it was made from, as far as its link file still tells.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    pub repo_exists: bool,
    /// A run, in this or another freemux process, is still working in it.
    pub running: bool,
    /// Last change of the worktree folder, in seconds since the Unix epoch.
    pub modified_unix: u64,
}

/// Every freemux worktree still on disk, newest first.
pub fn stored_worktrees() -> Vec<StoredWorktree> {
    let mut found: Vec<StoredWorktree> = worktree_dirs()
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let id = entry.file_name().into_string().ok()?;
            if !is_worktree_id(&id) || !entry.file_type().ok()?.is_dir() {
                return None;
            }
            let git_dir = read_link_file(&entry.path());
            let modified = entry.metadata().and_then(|m| m.modified()).ok();
            Some(StoredWorktree {
                id,
                path: entry.path().to_string_lossy().into_owned(),
                repo_exists: git_dir.as_ref().is_some_and(|dir| dir.is_dir()),
                running: RunLock::is_held(&entry.path()),
                // <repo>/.git/worktrees/<id>
                repo: git_dir
                    .as_ref()
                    .and_then(|dir| dir.ancestors().nth(3))
                    .map(|repo| repo.to_string_lossy().into_owned()),
                modified_unix: modified
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs()),
            })
        })
        .collect();
    found.sort_by_key(|w| std::cmp::Reverse(w.modified_unix));
    found
}

/// A worktree whose run is over and whose changes wait to be applied or discarded.
#[cfg(any(feature = "tui", test))]
#[derive(Debug, Clone)]
pub struct PendingWorktree {
    pub modified_unix: u64,
    pub diff: WorktreeDiff,
}

/// Hand every finished worktree of `cwd`'s repository to `found`, newest first, except the
/// `known` paths. Returns how many more belong to other repositories.
///
/// Those are only counted: the link file that names their repository can be edited by the worker,
/// so git must not be run on its word alone.
#[cfg(any(feature = "tui", test))]
pub async fn scan_pending_worktrees(
    cwd: &Path,
    known: &[String],
    mut found: impl FnMut(PendingWorktree),
) -> Result<usize> {
    let repo_root = repo_root_of(cwd).await?;
    let registered = worktrees_git_dir(&repo_root).await?;
    let mut elsewhere = 0;
    for stored in stored_worktrees() {
        if stored.running || known.contains(&stored.path) {
            continue;
        }
        if !registered.join(&stored.id).is_dir() {
            elsewhere += 1;
            continue;
        }
        let note = match collect_stored_diff(&repo_root, Path::new(&stored.path)).await {
            Ok(Some(diff)) => {
                found(PendingWorktree {
                    modified_unix: stored.modified_unix,
                    diff,
                });
                continue;
            }
            Ok(None) => "No changes in this worktree.".to_string(),
            Err(err) => format!("This worktree cannot be read: {err:#}"),
        };
        found(PendingWorktree {
            modified_unix: stored.modified_unix,
            diff: WorktreeDiff {
                repo_root: repo_root.to_string_lossy().into_owned(),
                worktree_path: stored.path,
                stat: String::new(),
                files_changed: 0,
                insertions: 0,
                deletions: 0,
                diff: note,
                truncated: false,
                includes_uncommitted: false,
                base_commit: String::new(),
                verify: None,
            },
        });
    }
    Ok(elsewhere)
}

/// [`collect_worktree_diff`] for a worktree whose handle is gone.
#[cfg(any(feature = "tui", test))]
async fn collect_stored_diff(
    repo_root: &Path,
    worktree_path: &Path,
) -> Result<Option<WorktreeDiff>> {
    ensure_linked(repo_root, worktree_path).await?;
    let base = read_worktree_base_commit(worktree_path).await;
    let subject = git_stdout(worktree_path, &["log", "-1", "--format=%s", &base])
        .await
        .unwrap_or_default();
    let includes_uncommitted = subject.trim() == DIRTY_BASELINE_SUBJECT;
    collect_diff(repo_root, worktree_path, &base, includes_uncommitted).await
}

/// Find a worktree by its id (`wt-…`) or path. Only worktrees freemux created are accepted, so
/// that apply and discard cannot be pointed at any other directory, and only once their run is over.
pub fn locate_worktree(id_or_path: &str) -> Result<PathBuf> {
    let given = Path::new(id_or_path);
    let is_bare_id = given.components().count() == 1;
    let found = given
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| is_worktree_id(name))
        .and_then(|id| {
            worktree_dirs()
                .into_iter()
                .map(|dir| dir.join(id))
                .find(|known| {
                    std::fs::symlink_metadata(known).is_ok_and(|m| m.is_dir())
                        && (is_bare_id || is_same_path(given, known))
                })
        })
        .ok_or_else(|| {
            anyhow!(
                "No freemux worktree '{id_or_path}' (already applied or discarded, or not created by freemux)"
            )
        })?;
    if RunLock::is_held(&found) {
        anyhow::bail!("A run is still working in worktree {}", found.display());
    }
    Ok(found)
}

fn is_worktree_id(name: &str) -> bool {
    name.strip_prefix("wt-")
        .is_some_and(|hex| hex.len() == 10 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Folders that can hold freemux worktrees. A host started outside the login session has no
/// `XDG_RUNTIME_DIR`, so what it creates is under the home directory instead.
fn worktree_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = crate::config::private_temp_dir("worktrees")
        .into_iter()
        .collect();
    if let Some(home) = crate::config::home_dir() {
        let under_home = home.join(".freemux").join("tmp").join("worktrees");
        if under_home.is_dir() && !dirs.contains(&under_home) {
            dirs.push(under_home);
        }
    }
    dirs
}

fn is_same_path(a: &Path, b: &Path) -> bool {
    matches!(
        (std::fs::canonicalize(a), std::fs::canonicalize(b)),
        (Ok(a), Ok(b)) if a == b
    )
}

/// Where the worktree's `.git` link file points. Worker-controlled: never trust it on its own.
fn read_link_file(worktree_path: &Path) -> Option<PathBuf> {
    let raw = std::fs::read_to_string(worktree_path.join(".git")).ok()?;
    Some(worktree_path.join(raw.strip_prefix("gitdir:")?.trim()))
}

/// The repository's own record of the worktree, if it has one.
async fn registered_git_dir(repo_root: &Path, worktree_path: &Path) -> Result<Option<PathBuf>> {
    let id = worktree_path
        .file_name()
        .context("Worktree path has no name")?;
    let dir = worktrees_git_dir(repo_root).await?.join(id);
    Ok(dir.is_dir().then_some(dir))
}

/// Where the repository keeps its records of linked worktrees.
async fn worktrees_git_dir(repo_root: &Path) -> Result<PathBuf> {
    let common = git_stdout(repo_root, &["rev-parse", "--git-common-dir"]).await?;
    Ok(repo_root.join(common.trim()).join("worktrees"))
}

/// Refuse to run git in a worktree whose `.git` link no longer leads to its repository.
///
/// A worker can edit that file like any other. Pointed at a repository of the worker's own, it
/// would have git load a config the worker wrote, and git configs can name commands to run.
async fn ensure_linked(repo_root: &Path, worktree_path: &Path) -> Result<()> {
    let registered = registered_git_dir(repo_root, worktree_path).await?;
    let intact = matches!(
        (registered, read_link_file(worktree_path)),
        (Some(registered), Some(linked)) if is_same_path(&registered, &linked)
    );
    if !intact {
        anyhow::bail!(
            "The '.git' link of worktree {} does not lead to {}; refusing to run git in it",
            worktree_path.display(),
            repo_root.display()
        );
    }
    Ok(())
}

async fn resolve_git_dir(dir: &Path) -> Result<PathBuf> {
    let raw = git_stdout(dir, &["rev-parse", "--git-dir"]).await?;
    let p = PathBuf::from(raw.trim());
    let abs = if p.is_absolute() { p } else { dir.join(p) };
    Ok(crate::config::strip_verbatim_prefix(abs))
}

async fn read_worktree_base_commit(worktree_path: &Path) -> String {
    let Ok(git_dir) = resolve_git_dir(worktree_path).await else {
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

fn format_duration(d: Duration) -> String {
    if d.as_secs() >= 1 {
        format!("{}s", d.as_secs())
    } else {
        format!("{}ms", d.as_millis())
    }
}

/// `git add --all` in a worktree a worker has edited, leaving out repositories nested in it.
///
/// For one that is already in the index, `git add` would run `git status` inside it, with the
/// config found there, and it has no flag to prevent that (see [`guarded_git_args`]).
async fn stage_worker_changes(worktree_path: &Path, flags: &[&str]) -> Result<()> {
    let index = git_stdout_bytes(worktree_path, &["ls-files", "--stage", "-z"]).await?;
    let mut nested = Vec::new();
    // Entries read `<mode> <object> <stage>\t<path>`; mode 160000 is a nested repository.
    for entry in index.split(|&b| b == 0) {
        if entry.starts_with(b"160000 ") {
            let entry = std::str::from_utf8(entry).context("Invalid UTF-8 path in git index")?;
            let (_, path) = entry
                .split_once('\t')
                .context("Malformed git index entry")?;
            nested.push(format!(":(top,exclude,literal){path}"));
        }
    }
    let mut args = vec!["add"];
    args.extend(flags);
    args.extend(["--all", "--", "."]);
    args.extend(nested.iter().map(String::as_str));
    run_git(worktree_path, &args).await
}

/// Add the options that keep git from running anything found in the directory it works on.
///
/// Most calls here run in a worktree a worker has just edited, and a worker without shell
/// access must not get one through git:
/// * hooks, which live in the tree when the project sets a relative `core.hooksPath`;
/// * repositories nested in the tree, which `diff` and `status` inspect as submodules using the
///   config found there. Only the command-line flag wins over a `.gitmodules` file.
fn guarded_git_args<'a>(args: &[&'a str]) -> Vec<&'a str> {
    let Some((&subcommand, rest)) = args.split_first() else {
        return Vec::new();
    };
    let mut guarded = Vec::with_capacity(args.len() + 4);
    // `worktree add` checks out the user's own commit; its `post-checkout` hook may matter.
    if subcommand != "worktree" {
        guarded.extend(["-c", "core.hooksPath=/dev/null"]);
    }
    guarded.push(subcommand);
    if matches!(subcommand, "diff" | "status") {
        guarded.push("--ignore-submodules=dirty");
    }
    if subcommand == "diff" {
        // A global `diff.submodule = diff` would run git inside them as well.
        guarded.push("--submodule=short");
    }
    guarded.extend(rest);
    guarded
}

async fn run_git_output_with_timeout(
    cwd: &Path,
    args: &[&str],
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> Result<Vec<u8>> {
    let mut cmd = Command::new("git");
    cmd.args(guarded_git_args(args))
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never");
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = cmd
        .spawn()
        .with_context(|| format!("Failed to execute git {:?}", args))?;
    let mut tree = ProcessTree::attach(&child);
    let output = OutputReaders::spawn(&mut child, usize::MAX, None, None)?;

    let waited = tokio::time::timeout(timeout, child.wait()).await;
    if !matches!(waited, Ok(Ok(_))) {
        tree.terminate(&mut child).await;
    }
    let (stdout, stderr) = output.finish(tree).await;

    let status = match waited {
        Ok(status) => status.with_context(|| format!("Failed to wait on git {:?}", args))?,
        Err(_) => {
            return Err(anyhow!(
                "git {} timed out after {}",
                args.join(" "),
                format_duration(timeout)
            ));
        }
    };
    if !status.success() {
        let stderr_text = String::from_utf8_lossy(&stderr).trim().to_string();
        return Err(anyhow!(
            "git {} failed: {}",
            args.join(" "),
            if stderr_text.is_empty() {
                format!("exit {:?}", status.code())
            } else {
                stderr_text
            }
        ));
    }
    Ok(stdout)
}

async fn run_git(cwd: &Path, args: &[&str]) -> Result<()> {
    run_git_with_timeout(cwd, args, GIT_TIMEOUT).await
}

async fn run_git_with_timeout(cwd: &Path, args: &[&str], timeout: Duration) -> Result<()> {
    run_git_output_with_timeout(cwd, args, &[], timeout)
        .await
        .map(|_| ())
}

async fn run_git_env_with_timeout(
    cwd: &Path,
    args: &[&str],
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> Result<()> {
    run_git_output_with_timeout(cwd, args, extra_env, timeout)
        .await
        .map(|_| ())
}

async fn git_stdout_bytes(cwd: &Path, args: &[&str]) -> Result<Vec<u8>> {
    run_git_output_with_timeout(cwd, args, &[], GIT_TIMEOUT).await
}

async fn git_stdout(cwd: &Path, args: &[&str]) -> Result<String> {
    let bytes = git_stdout_bytes(cwd, args).await?;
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

    #[tokio::test]
    async fn worktree_lifecycle_collects_and_applies_modified_and_new_files() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();

        run_git(repo, &["init"]).await.unwrap();
        run_git(repo, &["config", "user.email", "test@freemux.dev"])
            .await
            .unwrap();
        run_git(repo, &["config", "user.name", "freemux-test"])
            .await
            .unwrap();
        std::fs::write(repo.join("hello.txt"), "line1\n").unwrap();
        run_git(repo, &["add", "."]).await.unwrap();
        run_git(repo, &["commit", "-m", "init"]).await.unwrap();

        let handle = create_worktree(repo).await.unwrap();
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
            .await
            .unwrap()
            .expect("expected diff");
        assert!(!diff.includes_uncommitted);
        assert_eq!(diff.files_changed, 2);
        assert_eq!(diff.insertions, 2);
        assert_eq!(diff.deletions, 0);
        assert!(diff.diff.contains("+line2"));
        assert!(diff.diff.contains("+brand new"));

        let msg = apply_worktree_changes(&handle.repo_root, &handle.worktree_dir)
            .await
            .unwrap();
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

    #[tokio::test]
    async fn dirty_worktree_sees_uncommitted_tracked_and_untracked_files_and_diffs_only_worker_edits()
     {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();

        run_git(repo, &["init"]).await.unwrap();
        run_git(repo, &["config", "user.email", "test@freemux.dev"])
            .await
            .unwrap();
        run_git(repo, &["config", "user.name", "freemux-test"])
            .await
            .unwrap();
        std::fs::write(repo.join(".gitignore"), "*.log\n").unwrap();
        std::fs::write(repo.join("hello.txt"), "base\n").unwrap();
        run_git(repo, &["add", ".gitignore", "hello.txt"])
            .await
            .unwrap();
        run_git(repo, &["commit", "-m", "init"]).await.unwrap();

        // Create uncommitted tracked modification, staged new file, untracked file, and ignored file.
        std::fs::write(repo.join("hello.txt"), "base\nuser-uncommitted\n").unwrap();
        std::fs::write(repo.join("staged.txt"), "staged\n").unwrap();
        run_git(repo, &["add", "staged.txt"]).await.unwrap();
        std::fs::write(repo.join("draft.txt"), "draft-v1\n").unwrap();
        std::fs::write(repo.join("ignored.log"), "secret-log\n").unwrap();

        let handle = create_worktree(repo).await.unwrap();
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
        assert!(collect_worktree_diff(&handle).await.unwrap().is_none());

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
            .await
            .unwrap()
            .expect("expected worker delta diff");
        assert!(diff.includes_uncommitted);
        assert_eq!(diff.files_changed, 3);
        assert!(diff.diff.contains("+worker-edit"), "{}", diff.diff);
        assert!(diff.diff.contains("+worker-draft"), "{}", diff.diff);
        assert!(diff.diff.contains("+new"), "{}", diff.diff);
        assert!(!diff.diff.contains("+user-uncommitted"), "{}", diff.diff);
        assert!(!diff.diff.contains("+staged"), "{}", diff.diff);

        let msg = apply_worktree_changes(&handle.repo_root, &handle.worktree_dir)
            .await
            .unwrap();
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

    #[tokio::test]
    async fn conflicting_apply_preserves_worktree_and_remove_discards_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();

        run_git(repo, &["init"]).await.unwrap();
        run_git(repo, &["config", "user.email", "test@freemux.dev"])
            .await
            .unwrap();
        run_git(repo, &["config", "user.name", "freemux-test"])
            .await
            .unwrap();
        std::fs::write(repo.join("file.txt"), "line1\n").unwrap();
        run_git(repo, &["add", "file.txt"]).await.unwrap();
        run_git(repo, &["commit", "-m", "init"]).await.unwrap();

        let handle = create_worktree(repo).await.unwrap();
        std::fs::write(handle.worktree_dir.join("file.txt"), "worker-change\n").unwrap();
        std::fs::write(repo.join("file.txt"), "main-conflict\n").unwrap();

        let err = apply_worktree_changes(&handle.repo_root, &handle.worktree_dir)
            .await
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

        remove_worktree(&handle.repo_root, &handle.worktree_dir)
            .await
            .unwrap();
        assert!(!handle.worktree_dir.exists());
        assert_eq!(
            std::fs::read_to_string(repo.join("file.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "main-conflict\n"
        );
    }

    #[tokio::test]
    async fn worktree_captures_and_applies_changes_even_when_worker_commits() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();

        run_git(repo, &["init"]).await.unwrap();
        run_git(repo, &["config", "user.email", "test@freemux.dev"])
            .await
            .unwrap();
        run_git(repo, &["config", "user.name", "freemux-test"])
            .await
            .unwrap();
        std::fs::write(repo.join("a.txt"), "a-v1\n").unwrap();
        std::fs::write(repo.join("b.txt"), "b-v1\n").unwrap();
        run_git(repo, &["add", "a.txt", "b.txt"]).await.unwrap();
        run_git(repo, &["commit", "-m", "init"]).await.unwrap();

        let handle = create_worktree(repo).await.unwrap();
        assert!(!handle.base_commit.is_empty());

        // Worker edits a.txt and commits it inside the worktree, then edits b.txt uncommitted
        // and creates untracked c.txt.
        std::fs::write(handle.worktree_dir.join("a.txt"), "a-v2-committed\n").unwrap();
        run_git(&handle.worktree_dir, &["add", "a.txt"])
            .await
            .unwrap();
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
        .await
        .unwrap();
        std::fs::write(handle.worktree_dir.join("b.txt"), "b-v2-uncommitted\n").unwrap();
        std::fs::write(handle.worktree_dir.join("c.txt"), "c-new\n").unwrap();

        let diff = collect_worktree_diff(&handle)
            .await
            .unwrap()
            .expect("committed + uncommitted worker edits must both be captured");
        assert!(!diff.base_commit.is_empty());
        assert_eq!(diff.files_changed, 3);
        assert!(diff.diff.contains("+a-v2-committed"), "{}", diff.diff);
        assert!(diff.diff.contains("+b-v2-uncommitted"), "{}", diff.diff);
        assert!(diff.diff.contains("+c-new"), "{}", diff.diff);

        let msg = apply_worktree_changes(&handle.repo_root, &handle.worktree_dir)
            .await
            .unwrap();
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

    #[tokio::test]
    async fn collect_worktree_diff_redacts_secrets_while_apply_preserves_real_file() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();

        run_git(repo, &["init"]).await.unwrap();
        run_git(repo, &["config", "user.email", "test@freemux.dev"])
            .await
            .unwrap();
        run_git(repo, &["config", "user.name", "freemux-test"])
            .await
            .unwrap();
        std::fs::write(repo.join("base.txt"), "ok\n").unwrap();
        run_git(repo, &["add", "base.txt"]).await.unwrap();
        run_git(repo, &["commit", "-m", "init"]).await.unwrap();

        let handle = create_worktree(repo).await.unwrap();
        let secret_val = format!("sk-ant-{}abcd1234", "secret987654");
        std::fs::write(
            handle.worktree_dir.join("leak.env"),
            format!("API_KEY={secret_val}\n"),
        )
        .unwrap();

        let diff = collect_worktree_diff(&handle)
            .await
            .unwrap()
            .expect("expected worktree diff");
        assert!(diff.diff.contains("[REDACTED]"), "{}", diff.diff);
        assert!(!diff.diff.contains(&secret_val), "{}", diff.diff);

        // `apply_worktree_changes` reads directly from git in the worktree so the real local edit applies intact.
        let _ = apply_worktree_changes(&handle.repo_root, &handle.worktree_dir)
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(repo.join("leak.env"))
                .unwrap()
                .replace("\r\n", "\n"),
            format!("API_KEY={secret_val}\n")
        );
    }

    #[tokio::test]
    async fn committed_conflict_and_multi_file_patch_leave_main_repo_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();

        run_git(repo, &["init"]).await.unwrap();
        run_git(repo, &["config", "user.email", "test@freemux.dev"])
            .await
            .unwrap();
        run_git(repo, &["config", "user.name", "freemux-test"])
            .await
            .unwrap();
        std::fs::write(repo.join("clean.txt"), "clean-base\n").unwrap();
        std::fs::write(repo.join("conflict.txt"), "line1\n").unwrap();
        run_git(repo, &["add", "clean.txt", "conflict.txt"])
            .await
            .unwrap();
        run_git(repo, &["commit", "-m", "init"]).await.unwrap();

        let handle = create_worktree(repo).await.unwrap();
        std::fs::write(
            handle.worktree_dir.join("clean.txt"),
            "clean-base\nworker-clean\n",
        )
        .unwrap();
        std::fs::write(
            handle.worktree_dir.join("conflict.txt"),
            "worker-conflict\n",
        )
        .unwrap();
        std::fs::write(handle.worktree_dir.join("new_file.txt"), "brand-new\n").unwrap();

        // Commit a conflicting change on main: previously `git apply --3way` wrote conflict
        // markers into `repo/conflict.txt` and partially applied `clean.txt` / `new_file.txt`.
        std::fs::write(repo.join("conflict.txt"), "main-conflict\n").unwrap();
        run_git(repo, &["add", "conflict.txt"]).await.unwrap();
        run_git(repo, &["commit", "-m", "main conflict"])
            .await
            .unwrap();

        let err = apply_worktree_changes(&handle.repo_root, &handle.worktree_dir)
            .await
            .expect_err("committed conflict should fail");
        let err_msg = err.to_string();
        assert!(
            err_msg.contains("main repository left untouched"),
            "unexpected error: {err_msg}"
        );
        assert!(
            err_msg.contains("worktree preserved at"),
            "unexpected error: {err_msg}"
        );
        assert!(handle.worktree_dir.exists());

        let conflict_content = std::fs::read_to_string(repo.join("conflict.txt"))
            .unwrap()
            .replace("\r\n", "\n");
        assert_eq!(conflict_content, "main-conflict\n");
        assert!(!conflict_content.contains("<<<<<<<"));
        assert_eq!(
            std::fs::read_to_string(repo.join("clean.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "clean-base\n"
        );
        assert!(!repo.join("new_file.txt").exists());
        let status = git_stdout(repo, &["status", "--porcelain"]).await.unwrap();
        assert!(status.trim().is_empty(), "main repo dirtied:\n{status}");

        remove_worktree(&handle.repo_root, &handle.worktree_dir)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn drifted_non_conflicting_commit_applies_cleanly_via_three_way() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();

        run_git(repo, &["init"]).await.unwrap();
        run_git(repo, &["config", "user.email", "test@freemux.dev"])
            .await
            .unwrap();
        run_git(repo, &["config", "user.name", "freemux-test"])
            .await
            .unwrap();
        std::fs::write(repo.join("file.txt"), "1\n2\n3\n4\n5\n6\n7\n").unwrap();
        run_git(repo, &["add", "file.txt"]).await.unwrap();
        run_git(repo, &["commit", "-m", "init"]).await.unwrap();

        let handle = create_worktree(repo).await.unwrap();
        std::fs::write(
            handle.worktree_dir.join("file.txt"),
            "1\n2\n3\n4\n5-worker\n6\n7\n",
        )
        .unwrap();

        // Drift line 3 (within 3-line diff context of line 5) so plain `git apply --check` fails
        // while 3-way merge succeeds cleanly.
        std::fs::write(repo.join("file.txt"), "1\n2\n3-main\n4\n5\n6\n7\n").unwrap();
        run_git(repo, &["add", "file.txt"]).await.unwrap();
        run_git(repo, &["commit", "-m", "main non-conflicting drift"])
            .await
            .unwrap();

        let msg = apply_worktree_changes(&handle.repo_root, &handle.worktree_dir)
            .await
            .expect("non-conflicting 3-way merge should succeed");
        assert!(msg.contains("1 file(s)"), "{msg}");
        assert!(!handle.worktree_dir.exists());

        let merged = std::fs::read_to_string(repo.join("file.txt"))
            .unwrap()
            .replace("\r\n", "\n");
        assert_eq!(merged, "1\n2\n3-main\n4\n5-worker\n6\n7\n");
        assert!(!merged.contains("<<<<<<<"));
    }

    #[tokio::test]
    async fn reset_worktree_restores_baseline_and_cleans_untracked_and_commits() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();

        run_git(repo, &["init"]).await.unwrap();
        run_git(repo, &["config", "user.email", "test@freemux.dev"])
            .await
            .unwrap();
        run_git(repo, &["config", "user.name", "freemux-test"])
            .await
            .unwrap();
        std::fs::write(repo.join("a.txt"), "base\n").unwrap();
        run_git(repo, &["add", "a.txt"]).await.unwrap();
        run_git(repo, &["commit", "-m", "init"]).await.unwrap();

        // Dirty baseline (tracked edit + untracked file) so reset must preserve the dirty snapshot.
        std::fs::write(repo.join("a.txt"), "base\ndirty\n").unwrap();
        std::fs::write(repo.join("local.txt"), "local\n").unwrap();

        let handle = create_worktree(repo).await.unwrap();
        assert!(handle.dirty_snapshot);

        // Simulate a failed primary worker leaving committed, modified, and untracked leftovers.
        std::fs::write(handle.worktree_dir.join("a.txt"), "broken-commit\n").unwrap();
        run_git(&handle.worktree_dir, &["add", "a.txt"])
            .await
            .unwrap();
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
                "partial primary",
            ],
        )
        .await
        .unwrap();
        std::fs::write(handle.worktree_dir.join("local.txt"), "broken-local\n").unwrap();
        std::fs::write(handle.worktree_dir.join("junk.txt"), "junk\n").unwrap();
        std::fs::create_dir_all(handle.worktree_dir.join("junk_dir")).unwrap();
        std::fs::write(handle.worktree_dir.join("junk_dir/nested.txt"), "nested\n").unwrap();

        reset_worktree(&handle).await.unwrap();

        assert_eq!(
            std::fs::read_to_string(handle.worktree_dir.join("a.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "base\ndirty\n"
        );
        assert_eq!(
            std::fs::read_to_string(handle.worktree_dir.join("local.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "local\n"
        );
        assert!(!handle.worktree_dir.join("junk.txt").exists());
        assert!(!handle.worktree_dir.join("junk_dir").exists());
        let head = git_stdout(&handle.worktree_dir, &["rev-parse", "HEAD"])
            .await
            .unwrap();
        assert_eq!(head.trim(), handle.base_commit);
        assert!(collect_worktree_diff(&handle).await.unwrap().is_none());

        remove_worktree(&handle.repo_root, &handle.worktree_dir)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn git_command_timeout_terminates_process_and_returns_error() {
        let dir = tempfile::tempdir().unwrap();
        let started = std::time::Instant::now();
        let err = run_git_output_with_timeout(
            dir.path(),
            &["-c", "alias.slow=!sleep 10", "slow"],
            &[],
            Duration::from_millis(200),
        )
        .await
        .expect_err("slow git alias should time out");
        let elapsed = started.elapsed();
        assert!(err.to_string().contains("timed out"), "{err:#}");
        assert!(
            elapsed < Duration::from_secs(5),
            "timeout took too long: {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn concurrent_create_and_remove_worktrees_succeed() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().to_path_buf();

        run_git(&repo, &["init"]).await.unwrap();
        run_git(&repo, &["config", "user.email", "test@freemux.dev"])
            .await
            .unwrap();
        run_git(&repo, &["config", "user.name", "freemux-test"])
            .await
            .unwrap();
        std::fs::write(repo.join("hello.txt"), "base\n").unwrap();
        run_git(&repo, &["add", "hello.txt"]).await.unwrap();
        run_git(&repo, &["commit", "-m", "init"]).await.unwrap();

        let mut create_set = tokio::task::JoinSet::new();
        for _ in 0..4 {
            let repo_clone = repo.clone();
            create_set.spawn(async move { create_worktree(&repo_clone).await });
        }

        let mut handles = Vec::new();
        while let Some(joined) = create_set.join_next().await {
            let h = joined.unwrap().unwrap();
            assert!(h.worktree_dir.is_dir());
            handles.push(h);
        }
        let unique: BTreeSet<PathBuf> = handles.iter().map(|h| h.worktree_dir.clone()).collect();
        assert_eq!(unique.len(), 4);

        let mut remove_set = tokio::task::JoinSet::new();
        for h in handles {
            remove_set.spawn(async move { remove_worktree(&h.repo_root, &h.worktree_dir).await });
        }
        while let Some(joined) = remove_set.join_next().await {
            joined.unwrap().unwrap();
        }
        for path in unique {
            assert!(!path.exists());
        }
    }

    #[tokio::test]
    async fn checkpoint_worktree_preserves_original_base_for_cumulative_apply_and_step_reset() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().to_path_buf();

        run_git(&repo, &["init"]).await.unwrap();
        run_git(&repo, &["config", "user.email", "test@freemux.dev"])
            .await
            .unwrap();
        run_git(&repo, &["config", "user.name", "freemux-test"])
            .await
            .unwrap();
        std::fs::write(repo.join("base.txt"), "init\n").unwrap();
        run_git(&repo, &["add", "base.txt"]).await.unwrap();
        run_git(&repo, &["commit", "-m", "init"]).await.unwrap();

        let handle = create_worktree(&repo).await.unwrap();
        let c0 = handle.base_commit.clone();

        // Step 1 makes tracked + new-file edits, then checkpoints before step 2.
        std::fs::write(handle.worktree_dir.join("base.txt"), "init\nstep1\n").unwrap();
        std::fs::write(handle.worktree_dir.join("step1.txt"), "from-step1\n").unwrap();
        let c1 = checkpoint_worktree(&handle, "step1").await.unwrap();
        assert_ne!(c1, c0);

        let mut step2_handle = handle.clone();
        step2_handle.base_commit = c1.clone();

        // Step 2 primary fails with garbage tracked & untracked changes.
        std::fs::write(handle.worktree_dir.join("base.txt"), "garbage\n").unwrap();
        std::fs::write(handle.worktree_dir.join("garbage.txt"), "junk\n").unwrap();
        reset_worktree(&step2_handle).await.unwrap();

        assert_eq!(
            std::fs::read_to_string(handle.worktree_dir.join("base.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "init\nstep1\n"
        );
        assert!(handle.worktree_dir.join("step1.txt").is_file());
        assert!(!handle.worktree_dir.join("garbage.txt").exists());

        // Step 2 fallback edits step1.txt cleanly and creates step2.txt.
        std::fs::write(handle.worktree_dir.join("step1.txt"), "from-step1\nstep2\n").unwrap();
        std::fs::write(handle.worktree_dir.join("step2.txt"), "from-step2\n").unwrap();

        let step2_diff = collect_worktree_diff(&step2_handle).await.unwrap().unwrap();
        assert!(step2_diff.diff.contains("+step2"), "{}", step2_diff.diff);
        assert!(step2_diff.diff.contains("step2.txt"), "{}", step2_diff.diff);
        assert!(!step2_diff.diff.contains("+step1"), "{}", step2_diff.diff);

        let cumulative = collect_worktree_diff(&handle).await.unwrap().unwrap();
        assert!(cumulative.diff.contains("+step1"), "{}", cumulative.diff);
        assert!(cumulative.diff.contains("+step2"), "{}", cumulative.diff);
        assert!(cumulative.diff.contains("step2.txt"), "{}", cumulative.diff);

        apply_worktree_changes(&repo, &handle.worktree_dir)
            .await
            .unwrap();
        assert!(!handle.worktree_dir.exists());
        assert_eq!(
            std::fs::read_to_string(repo.join("base.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "init\nstep1\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("step1.txt"))
                .unwrap()
                .replace("\r\n", "\n"),
            "from-step1\nstep2\n"
        );
        assert!(repo.join("step2.txt").is_file());
    }

    #[test]
    fn copy_untracked_files_counts_skipped_files_when_caps_exceeded() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        let dst = dir.path().join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();

        std::fs::write(src.join("a.txt"), vec![b'a'; 6]).unwrap();
        std::fs::write(src.join("too_big.txt"), vec![b'b'; 20]).unwrap();
        std::fs::write(src.join("c.txt"), vec![b'c'; 6]).unwrap();
        std::fs::write(src.join("d.txt"), vec![b'd'; 4]).unwrap();

        let summary = copy_untracked_files_with_limits(
            &src,
            &dst,
            b"a.txt\0too_big.txt\0c.txt\0d.txt\0",
            2,
            10,
            15,
        )
        .unwrap();

        assert_eq!(summary.copied_files, 2);
        assert_eq!(summary.skipped_files, 2);
        assert!(dst.join("a.txt").is_file());
        assert!(!dst.join("too_big.txt").exists());
        assert!(dst.join("c.txt").is_file());
        assert!(!dst.join("d.txt").exists());

        let warn = format_skipped_untracked_warning(summary.skipped_files).unwrap();
        assert!(warn.contains("2 untracked file(s) skipped"), "{warn}");
        assert!(format_skipped_untracked_warning(0).is_none());
    }

    async fn init_repo(repo: &Path) {
        run_git(repo, &["init"]).await.unwrap();
        for (key, value) in [
            ("user.email", "test@freemux.dev"),
            ("user.name", "freemux-test"),
        ] {
            run_git(repo, &["config", key, value]).await.unwrap();
        }
        std::fs::write(repo.join("hello.txt"), "line1\n").unwrap();
        run_git(repo, &["add", "."]).await.unwrap();
        run_git(repo, &["commit", "-m", "init"]).await.unwrap();
    }

    /// Give `repo` a config that writes `marker` as soon as git looks at its files.
    async fn plant_fsmonitor(repo: &Path, marker: &Path) {
        let marker = crate::config::strip_verbatim_prefix(marker.to_path_buf())
            .to_string_lossy()
            .replace('\\', "/");
        let hook = format!("echo x > '{marker}'; false");
        run_git(repo, &["config", "core.fsmonitor", &hook])
            .await
            .unwrap();
    }

    /// The link file is as editable as any other file in the worktree. Followed blindly, it lets
    /// a worker without shell access run commands through the config of a repository it wrote.
    #[tokio::test]
    async fn worker_cannot_redirect_git_through_the_worktree_link_file() {
        let dir = tempfile::tempdir().unwrap();
        init_repo(dir.path()).await;
        let handle = create_worktree(dir.path()).await.unwrap();
        let wt = &handle.worktree_dir;

        let planted = wt.join("planted");
        std::fs::create_dir(&planted).unwrap();
        run_git(&planted, &["init"]).await.unwrap();
        let marker = dir.path().join("command-ran");
        plant_fsmonitor(&planted, &marker).await;
        std::fs::write(wt.join("hello.txt"), "changed\n").unwrap();
        std::fs::write(wt.join(".git"), "gitdir: planted/.git\n").unwrap();

        let collected = collect_worktree_diff(&handle).await;
        let applied = apply_worktree_changes(&handle.repo_root, wt).await;
        let reset = reset_worktree(&handle).await;
        let checkpoint = checkpoint_worktree(&handle, "step").await;
        let ran = marker.exists();
        let _ = remove_worktree(&handle.repo_root, wt).await;

        assert!(!ran, "a command from the planted git config was executed");
        for err in [
            collected.unwrap_err(),
            applied.unwrap_err(),
            reset.unwrap_err(),
            checkpoint.unwrap_err(),
        ] {
            assert!(format!("{err:#}").contains("link"), "{err:#}");
        }
        assert_eq!(
            std::fs::read_to_string(dir.path().join("hello.txt"))
                .unwrap()
                .trim_end(),
            "line1"
        );
        assert!(!wt.exists());
    }

    /// Same trick without touching the link: git inspects a repository nested in the worktree
    /// as a submodule, with the config that repository brings along.
    #[tokio::test]
    async fn repository_planted_in_a_worktree_cannot_run_commands() {
        let dir = tempfile::tempdir().unwrap();
        init_repo(dir.path()).await;
        let handle = create_worktree(dir.path()).await.unwrap();

        let planted = handle.worktree_dir.join("planted");
        std::fs::create_dir(&planted).unwrap();
        init_repo(&planted).await;
        let marker = dir.path().join("command-ran");
        plant_fsmonitor(&planted, &marker).await;
        std::fs::write(planted.join("hello.txt"), "changed\n").unwrap();
        std::fs::write(
            handle.worktree_dir.join(".gitmodules"),
            "[submodule \"planted\"]\n\tpath = planted\n\turl = ./planted\n\tignore = none\n",
        )
        .unwrap();
        std::fs::write(handle.worktree_dir.join("hello.txt"), "worker edit\n").unwrap();

        let diff = collect_worktree_diff(&handle).await.unwrap().unwrap();
        checkpoint_worktree(&handle, "step").await.unwrap();
        let after_checkpoint = collect_worktree_diff(&handle).await.unwrap();
        reset_worktree(&handle).await.unwrap();
        let ran = marker.exists();
        remove_worktree(&handle.repo_root, &handle.worktree_dir)
            .await
            .unwrap();

        assert!(!ran, "a command from the planted git config was executed");
        assert!(diff.diff.contains("+worker edit"), "{}", diff.diff);
        assert!(after_checkpoint.is_some());
    }

    /// Projects that keep their hooks in the tree (husky and others set a relative
    /// `core.hooksPath`) would otherwise run whatever hook the worker just wrote.
    #[tokio::test]
    async fn hooks_written_by_the_worker_are_not_run() {
        let dir = tempfile::tempdir().unwrap();
        init_repo(dir.path()).await;
        run_git(dir.path(), &["config", "core.hooksPath", ".hooks"])
            .await
            .unwrap();
        let handle = create_worktree(dir.path()).await.unwrap();

        let marker = dir.path().join("hook-ran");
        let hooks = handle.worktree_dir.join(".hooks");
        std::fs::create_dir(&hooks).unwrap();
        for name in ["post-index-change", "prepare-commit-msg", "post-commit"] {
            let hook = hooks.join(name);
            let target = crate::config::strip_verbatim_prefix(marker.clone())
                .to_string_lossy()
                .replace('\\', "/");
            std::fs::write(&hook, format!("#!/bin/sh\necho {name} >> '{target}'\n")).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }

        collect_worktree_diff(&handle).await.unwrap().unwrap();
        checkpoint_worktree(&handle, "step").await.unwrap();
        reset_worktree(&handle).await.unwrap();
        let ran = std::fs::read_to_string(&marker).unwrap_or_default();
        remove_worktree(&handle.repo_root, &handle.worktree_dir)
            .await
            .unwrap();
        assert_eq!(ran, "", "hooks written by the worker were executed");
    }

    #[tokio::test]
    async fn locate_worktree_accepts_only_worktrees_freemux_created() {
        let dir = tempfile::tempdir().unwrap();
        init_repo(dir.path()).await;
        let handle = create_worktree(dir.path()).await.unwrap();
        let id = handle
            .worktree_dir
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let (repo_root, worktree_dir) = (handle.repo_root.clone(), handle.worktree_dir.clone());
        drop(handle);

        let by_id = locate_worktree(&id).unwrap();
        let by_path = locate_worktree(&worktree_dir.to_string_lossy()).unwrap();
        assert_eq!(by_id, by_path);
        assert!(by_id.join("hello.txt").is_file());

        // Same name, different place.
        let lookalike = dir.path().join(&id);
        std::fs::create_dir(&lookalike).unwrap();
        for refused in [
            lookalike.to_string_lossy().into_owned(),
            dir.path().to_string_lossy().into_owned(),
            format!("{}/..", worktree_dir.display()),
            format!("../worktrees/{id}"),
            "wt-0000000000".to_string(),
            "..".to_string(),
            String::new(),
        ] {
            assert!(locate_worktree(&refused).is_err(), "accepted {refused:?}");
        }

        remove_worktree(&repo_root, &worktree_dir).await.unwrap();
        assert!(locate_worktree(&id).is_err());
    }

    #[tokio::test]
    async fn discard_checks_the_owner_and_cleans_up_after_a_deleted_repository() {
        let (owner, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        init_repo(owner.path()).await;
        init_repo(other.path()).await;
        let handle = create_worktree(owner.path()).await.unwrap();
        let wt = &handle.worktree_dir;

        let err = discard_worktree(other.path(), wt).await.unwrap_err();
        assert!(format!("{err:#}").contains("another repository"), "{err:#}");
        assert!(wt.is_dir());

        // Nothing can use the worktree of a repository that no longer exists.
        std::fs::rename(
            owner.path().join(".git"),
            owner.path().join("moved-away.git"),
        )
        .unwrap();
        discard_worktree(other.path(), wt).await.unwrap();
        assert!(!wt.exists());

        let handle = create_worktree(other.path()).await.unwrap();
        discard_worktree(other.path(), &handle.worktree_dir)
            .await
            .unwrap();
        assert!(!handle.worktree_dir.exists());
    }

    fn path_string(handle: &WorktreeHandle) -> String {
        handle.worktree_dir.to_string_lossy().into_owned()
    }

    #[tokio::test]
    async fn a_worktree_in_use_is_marked_and_cannot_be_finished() {
        let dir = tempfile::tempdir().unwrap();
        init_repo(dir.path()).await;
        let handle = create_worktree(dir.path()).await.unwrap();
        let (repo_root, path) = (handle.repo_root.clone(), path_string(&handle));
        let is_running = || {
            stored_worktrees()
                .into_iter()
                .find(|w| w.path == path)
                .expect("worktree is on disk")
                .running
        };

        assert!(is_running());
        let err = locate_worktree(&path).unwrap_err();
        assert!(err.to_string().contains("still working"), "{err}");

        // A clone keeps it in use, the last one gone frees it.
        let clone = handle.clone();
        drop(handle);
        assert!(is_running());
        drop(clone);
        assert!(!is_running());
        locate_worktree(&path).unwrap();

        // A freemux that was killed leaves the lock file, but not the lock.
        let lock_file = Path::new(&path).with_extension("lock");
        assert!(!lock_file.exists());
        std::fs::write(&lock_file, "").unwrap();
        assert!(!is_running());
        remove_worktree(&repo_root, Path::new(&path)).await.unwrap();
        assert!(!lock_file.exists());
    }

    #[tokio::test]
    async fn pending_scan_covers_finished_worktrees_of_this_repository_only() {
        let (repo, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        init_repo(repo.path()).await;
        init_repo(other.path()).await;

        let unchanged = create_worktree(repo.path()).await.unwrap();
        std::fs::write(repo.path().join("mine.txt"), "not committed yet\n").unwrap();
        let edited = create_worktree(repo.path()).await.unwrap();
        std::fs::write(edited.worktree_dir.join("new.txt"), "from the worker\n").unwrap();
        let known = create_worktree(repo.path()).await.unwrap();
        let running = create_worktree(repo.path()).await.unwrap();
        let foreign = create_worktree(other.path()).await.unwrap();
        // Its worker pointed the link at a repository of its own choice.
        let tampered = create_worktree(repo.path()).await.unwrap();
        std::fs::copy(
            foreign.worktree_dir.join(".git"),
            tampered.worktree_dir.join(".git"),
        )
        .unwrap();

        let paths = [&unchanged, &edited, &known, &running, &foreign, &tampered].map(path_string);
        let [
            unchanged_path,
            edited_path,
            known_path,
            running_path,
            foreign_path,
            tampered_path,
        ] = &paths;
        let roots = [
            repo.path(),
            repo.path(),
            repo.path(),
            other.path(),
            repo.path(),
        ];
        drop((unchanged, edited, known, foreign, tampered));

        let mut found = Vec::new();
        let elsewhere =
            scan_pending_worktrees(repo.path(), std::slice::from_ref(known_path), |w| {
                found.push(w);
            })
            .await
            .unwrap();
        drop(running);

        let by_path = |path: &String| found.iter().find(|w| &w.diff.worktree_path == path);
        let edited = by_path(edited_path).expect("edited worktree is found");
        assert_eq!((edited.diff.files_changed, edited.diff.insertions), (1, 1));
        assert!(edited.diff.diff.contains("+from the worker"));
        assert!(!edited.diff.diff.contains("not committed yet"));
        assert!(edited.diff.includes_uncommitted);
        assert!(edited.modified_unix > 0);

        let unchanged = by_path(unchanged_path).expect("unchanged worktree is found");
        assert_eq!(unchanged.diff.files_changed, 0);
        assert!(unchanged.diff.diff.contains("No changes"));
        assert!(!unchanged.diff.includes_uncommitted);

        let tampered = by_path(tampered_path).expect("tampered worktree is found");
        assert!(
            tampered.diff.diff.contains("cannot be read"),
            "{tampered:?}"
        );

        assert_eq!(found.len(), 3, "{found:?}");
        assert!(elsewhere >= 1, "the other repository's worktree is counted");

        let finished = [
            unchanged_path,
            edited_path,
            known_path,
            foreign_path,
            tampered_path,
        ];
        for (root, path) in roots.iter().zip(finished) {
            let _ = remove_worktree(root, Path::new(path)).await;
        }
        let _ = remove_worktree(repo.path(), Path::new(running_path)).await;
    }

    #[tokio::test]
    async fn pending_scan_reports_a_folder_without_a_repository() {
        let dir = tempfile::tempdir().unwrap();
        let res = scan_pending_worktrees(dir.path(), &[], |_| {}).await;
        assert!(res.is_err());
    }
}
