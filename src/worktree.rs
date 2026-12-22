//! Isolated `git worktree` execution + unified diff extraction, apply, and discard.
//!
//! Lets subagent workers edit files in a detached temporary worktree so the
//! user's primary working copy is never touched until they inspect and approve
//! the resulting diff.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use serde::Serialize;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{Mutex, watch};
use uuid::Uuid;

use crate::process::{SpawnSpec, run_process, terminate_process_tree};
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
const PIPE_DRAIN_GRACE: Duration = Duration::from_secs(2);

/// Serializes `.git/worktrees` metadata mutations (`add` / `remove` / `prune`).
/// Never held across dirty-workspace file copies or directory removal.
static WORKTREE_META_LOCK: Mutex<()> = Mutex::const_new(());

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
pub async fn create_worktree(cwd: &Path) -> Result<WorktreeHandle> {
    let top = git_stdout(cwd, &["rev-parse", "--show-toplevel"])
        .await
        .with_context(|| {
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
            "freemux: dirty workspace baseline",
        ],
    )
    .await
    .context("Failed to commit dirty workspace baseline in worktree")?;

    Ok((true, summary.skipped_files))
}

/// Inspect changes made inside `handle.worktree_dir` compared to its baseline commit.
/// Returns `Ok(None)` when the subagent made no file modifications or additions.
pub async fn collect_worktree_diff(handle: &WorktreeHandle) -> Result<Option<WorktreeDiff>> {
    // Stage intent-to-add (`-N`) for untracked files (respecting `.gitignore`) so
    // `git diff <base>` captures newly created files alongside modifications.
    let _ = run_git(&handle.worktree_dir, &["add", "-N", "--all"]).await;

    let base = if handle.base_commit.is_empty() {
        "HEAD"
    } else {
        handle.base_commit.as_str()
    };

    let raw_diff = git_stdout(&handle.worktree_dir, &["diff", "--binary", base]).await?;
    if raw_diff.trim().is_empty() {
        return Ok(None);
    }

    let stat = git_stdout(&handle.worktree_dir, &["diff", "--stat", base])
        .await
        .unwrap_or_default();
    let numstat = git_stdout(&handle.worktree_dir, &["diff", "--numstat", base])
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
    run_git(&handle.worktree_dir, &["add", "--all"])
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
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
pub async fn apply_worktree_changes(repo_root: &Path, worktree_path: &Path) -> Result<String> {
    let _ = run_git(worktree_path, &["add", "-N", "--all"]).await;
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

#[cfg_attr(not(feature = "tui"), allow(dead_code))]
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

#[cfg_attr(not(feature = "tui"), allow(dead_code))]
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
    {
        let _guard = WORKTREE_META_LOCK.lock().await;
        let _ = run_git(repo_root, &["worktree", "prune"]).await;
    }
    res
}

async fn resolve_git_dir(dir: &Path) -> Result<PathBuf> {
    let raw = git_stdout(dir, &["rev-parse", "--git-dir"]).await?;
    let p = PathBuf::from(raw.trim());
    let abs = if p.is_absolute() { p } else { dir.join(p) };
    Ok(crate::config::strip_verbatim_prefix(abs))
}

#[cfg_attr(not(feature = "tui"), allow(dead_code))]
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

async fn drain_or_abort(handle: &mut tokio::task::JoinHandle<Vec<u8>>) -> Vec<u8> {
    match tokio::time::timeout(PIPE_DRAIN_GRACE, &mut *handle).await {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(_)) => Vec::new(),
        Err(_) => {
            handle.abort();
            Vec::new()
        }
    }
}

async fn run_git_output_with_timeout(
    cwd: &Path,
    args: &[&str],
    extra_env: &[(&str, &str)],
    timeout: Duration,
) -> Result<Vec<u8>> {
    let mut cmd = Command::new("git");
    cmd.args(args)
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
    let pid = child.id();
    let mut stdout_pipe = child.stdout.take().context("Missing git stdout pipe")?;
    let mut stderr_pipe = child.stderr.take().context("Missing git stderr pipe")?;

    let mut stdout_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        let _ = stdout_pipe.read_to_end(&mut buf).await;
        buf
    });
    let mut stderr_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        let _ = stderr_pipe.read_to_end(&mut buf).await;
        buf
    });

    match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(status)) => {
            let stdout = stdout_task.await.unwrap_or_default();
            let stderr = stderr_task.await.unwrap_or_default();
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
        Ok(Err(err)) => {
            terminate_process_tree(&mut child, pid).await;
            let _ = drain_or_abort(&mut stdout_task).await;
            let _ = drain_or_abort(&mut stderr_task).await;
            Err(err).with_context(|| format!("Failed to wait on git {:?}", args))
        }
        Err(_) => {
            terminate_process_tree(&mut child, pid).await;
            let _ = drain_or_abort(&mut stdout_task).await;
            let _ = drain_or_abort(&mut stderr_task).await;
            Err(anyhow!(
                "git {} timed out after {}",
                args.join(" "),
                format_duration(timeout)
            ))
        }
    }
}

async fn run_git(cwd: &Path, args: &[&str]) -> Result<()> {
    run_git_with_timeout(cwd, args, GIT_TIMEOUT).await
}

async fn run_git_with_timeout(cwd: &Path, args: &[&str], timeout: Duration) -> Result<()> {
    run_git_output_with_timeout(cwd, args, &[], timeout)
        .await
        .map(|_| ())
}

#[cfg_attr(not(feature = "tui"), allow(dead_code))]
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
}
