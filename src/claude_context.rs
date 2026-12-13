//! Read-only view of what Claude Code knows about a project: its `CLAUDE.md` and the auto
//! memory it keeps under `~/.claude/projects/<project>/memory/`. Nothing here writes.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::backends::BackendKind;
use crate::config::strip_verbatim_prefix;
use crate::sessions::redact_secrets;

const MAX_CLAUDE_MD_CHARS: usize = 16 * 1024;
const MAX_CLAUDE_MEMORY_CHARS: usize = 16 * 1024;
/// Claude Code itself loads only the first 200 lines of the index.
const MAX_INDEX_LINES: usize = 200;
const INDEX_FILE: &str = "MEMORY.md";

/// Which Claude sources a run should carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Include {
    pub claude_md: bool,
    pub memory: bool,
}

impl Include {
    pub const ALL: Include = Include {
        claude_md: true,
        memory: true,
    };

    /// `claude` loads both by itself, so they are left out only when no other backend can end up
    /// running. A new worktree lacks an uncommitted `CLAUDE.md`, so that one still goes along.
    pub fn for_run(backends: &[BackendKind], worktree: bool) -> Include {
        let only_claude =
            !backends.is_empty() && backends.iter().all(|b| *b == BackendKind::Claude);
        Include {
            claude_md: !only_claude || worktree,
            memory: !only_claude,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoRoots {
    /// Checkout the run works in: where `CLAUDE.md` is read.
    pub work: PathBuf,
    /// Main repository: what Claude names its memory folder after.
    pub main: PathBuf,
}

fn real_path(path: &Path) -> PathBuf {
    path.canonicalize()
        .map(strip_verbatim_prefix)
        .unwrap_or_else(|_| path.to_path_buf())
}

/// Walks up to the nearest `.git`, without running git: this is asked while the TUI draws.
pub fn repo_roots(cwd: &Path) -> RepoRoots {
    let cwd = real_path(cwd);
    for dir in cwd.ancestors() {
        let dot_git = dir.join(".git");
        if !dot_git.exists() {
            continue;
        }
        let main = if dot_git.is_file() {
            worktree_main_root(dir, &dot_git)
        } else {
            None
        };
        return RepoRoots {
            work: dir.to_path_buf(),
            main: main.unwrap_or_else(|| dir.to_path_buf()),
        };
    }
    RepoRoots {
        work: cwd.clone(),
        main: cwd,
    }
}

/// Main repository of a linked worktree; `None` for a submodule, which has no `commondir`.
fn worktree_main_root(dir: &Path, dot_git: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(dot_git).ok()?;
    let gitdir = dir.join(text.trim().strip_prefix("gitdir:")?.trim());
    let common = fs::read_to_string(gitdir.join("commondir")).ok()?;
    real_path(&gitdir.join(common.trim()))
        .parent()
        .map(Path::to_path_buf)
}

/// Claude's folder name for a repository: everything but ASCII letters and digits becomes `-`.
fn project_dir_name(root: &Path) -> String {
    root.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

pub fn memory_dir(home: &Path, main_root: &Path) -> PathBuf {
    configured_memory_dir(home).unwrap_or_else(|| {
        home.join(".claude")
            .join("projects")
            .join(project_dir_name(main_root))
            .join("memory")
    })
}

/// `autoMemoryDirectory`, from user settings only: a cloned repository can ship project
/// settings and must not be able to point us at an arbitrary folder.
fn configured_memory_dir(home: &Path) -> Option<PathBuf> {
    let raw = fs::read_to_string(home.join(".claude").join("settings.json")).ok()?;
    let value: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let dir = value.get("autoMemoryDirectory")?.as_str()?.trim();
    let path = match dir.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(dir),
    };
    path.is_absolute().then_some(path)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClaudeContext {
    pub claude_md: Option<String>,
    /// (file name, text): `MEMORY.md` first, then the newest notes.
    pub notes: Vec<(String, String)>,
    /// Notes on disk, whether or not they fitted.
    pub notes_total: usize,
}

impl ClaudeContext {
    pub fn is_empty(&self) -> bool {
        self.claude_md.is_none() && self.notes.is_empty()
    }

    pub fn len_bytes(&self) -> u64 {
        let md = self.claude_md.as_ref().map_or(0, String::len);
        let notes: usize = self.notes.iter().map(|(_, text)| text.len()).sum();
        (md + notes) as u64
    }

    /// Short names of what is attached, for the narrow Memory row.
    pub fn tags(&self) -> Vec<String> {
        let mut tags = Vec::new();
        if self.claude_md.is_some() {
            tags.push("+CLAUDE.md".to_string());
        }
        let taken = self.notes.len();
        if taken > 0 && taken < self.notes_total {
            tags.push(format!("+Claude memory {taken}/{}", self.notes_total));
        } else if taken > 0 {
            tags.push("+Claude memory".to_string());
        }
        tags
    }

    pub fn push_markdown(&self, out: &mut String) {
        if let Some(text) = &self.claude_md {
            out.push_str("## Project Instructions (`CLAUDE.md`)\n\n");
            out.push_str(text);
            out.push_str("\n\n---\n\n");
        }
        if self.notes.is_empty() {
            return;
        }
        out.push_str(
            "## Claude Code Memory\n\nBackground notes Claude Code saved about this project. \
             They may be out of date: check the code before relying on one.\n\n",
        );
        for (name, text) in &self.notes {
            out.push_str(&format!("### `{name}`\n\n{text}\n\n"));
        }
        let skipped = self.notes_total.saturating_sub(self.notes.len());
        if skipped > 0 {
            out.push_str(&format!("*... ({skipped} note(s) did not fit) ...*\n\n"));
        }
        out.push_str("---\n\n");
    }
}

/// What a run in `cwd` would carry, read from disk. Anything unreadable is left out.
pub fn collect(home: &Path, cwd: &Path, include: Include) -> ClaudeContext {
    // A half-typed path must not fall back to a parent repository's notes.
    if !cwd.is_dir() {
        return ClaudeContext::default();
    }
    let roots = repo_roots(cwd);
    let claude_md = if include.claude_md {
        read_claude_md(&roots.work)
    } else {
        None
    };
    let (notes, notes_total) = if include.memory {
        read_notes(&memory_dir(home, &roots.main))
    } else {
        (Vec::new(), 0)
    };
    ClaudeContext {
        claude_md,
        notes,
        notes_total,
    }
}

fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let kept: String = text.chars().take(max).collect();
    format!("{kept}\n\n*(cut at {max} characters)*")
}

fn read_claude_md(root: &Path) -> Option<String> {
    let real = real_path(&root.join("CLAUDE.md"));
    // A cloned repository may ship `CLAUDE.md` as a link to any file on this machine.
    if !real.starts_with(root) {
        return None;
    }
    let raw = fs::read_to_string(real).ok()?;
    let text = raw.trim();
    // Redact before cutting: half a secret no longer matches.
    (!text.is_empty()).then(|| cut(&redact_secrets(text), MAX_CLAUDE_MD_CHARS))
}

/// The notes that fit, and how many there are.
fn read_notes(dir: &Path) -> (Vec<(String, String)>, usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return (Vec::new(), 0);
    };
    let mut files: Vec<(bool, SystemTime, String, PathBuf)> = entries
        .flatten()
        // `file_type` does not follow links, so linked files are left out.
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) != Some("md") {
                return None;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            let modified = e
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            Some((name != INDEX_FILE, modified, name, path))
        })
        .collect();
    // Index first, then newest first.
    files.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)));

    let total = files.len();
    let mut budget = MAX_CLAUDE_MEMORY_CHARS;
    let mut notes = Vec::new();
    for (is_topic, _, name, path) in files {
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let mut text = redact_secrets(raw.trim());
        if !is_topic {
            let head: Vec<&str> = text.lines().take(MAX_INDEX_LINES).collect();
            text = cut(&head.join("\n"), MAX_CLAUDE_MEMORY_CHARS);
        } else if text.chars().count() > budget {
            continue;
        }
        budget = budget.saturating_sub(text.chars().count());
        notes.push((name, text));
    }
    (notes, total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    use std::time::{Duration, SystemTime};

    fn note(dir: &Path, name: &str, text: &str, age_secs: u64) {
        let path = dir.join(name);
        write(&path, text);
        let when = SystemTime::now() - Duration::from_secs(age_secs);
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(when).unwrap();
    }

    /// A home directory, a repository, and the Claude memory folder that belongs to it.
    fn fixture() -> (tempfile::TempDir, tempfile::TempDir, PathBuf) {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        fs::create_dir(repo.path().join(".git")).unwrap();
        let memory = memory_dir(home.path(), &real_path(repo.path()));
        fs::create_dir_all(&memory).unwrap();
        (home, repo, memory)
    }

    #[test]
    fn index_comes_first_then_the_newest_notes_that_fit() {
        let (home, repo, memory) = fixture();
        note(&memory, "MEMORY.md", "- index", 300);
        note(&memory, "old.md", "old", 200);
        note(
            &memory,
            "huge.md",
            &"x ".repeat(MAX_CLAUDE_MEMORY_CHARS),
            100,
        );
        note(&memory, "new.md", "new", 10);
        note(&memory, "ignored.txt", "no", 0);

        let ctx = collect(home.path(), repo.path(), Include::ALL);
        let names: Vec<&str> = ctx.notes.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["MEMORY.md", "new.md", "old.md"]);
        assert_eq!(ctx.notes_total, 4);
        assert_eq!(ctx.tags(), ["+Claude memory 3/4"]);

        let mut md = String::new();
        ctx.push_markdown(&mut md);
        assert!(md.contains("### `MEMORY.md`"), "{md}");
        assert!(md.contains("1 note(s) did not fit"), "{md}");
    }

    #[test]
    fn sources_are_redacted_cut_and_optional() {
        let (home, repo, memory) = fixture();
        let secret = "ghp_abcdefghijklmnop1234567890";
        let body = "y".repeat(MAX_CLAUDE_MD_CHARS);
        write(
            &repo.path().join("CLAUDE.md"),
            &format!("token {secret}\n{body}"),
        );
        note(&memory, "a.md", &format!("key {secret}"), 0);

        let ctx = collect(home.path(), repo.path(), Include::ALL);
        let md = ctx.claude_md.clone().unwrap();
        assert!(md.contains("[REDACTED]") && !md.contains(secret));
        assert!(md.ends_with(&format!("*(cut at {MAX_CLAUDE_MD_CHARS} characters)*")));
        assert!(!ctx.notes[0].1.contains(secret));
        assert_eq!(ctx.tags(), ["+CLAUDE.md", "+Claude memory"]);

        let nothing = Include {
            claude_md: false,
            memory: false,
        };
        assert!(collect(home.path(), repo.path(), nothing).is_empty());
        let missing = repo.path().join("no-such-dir");
        assert!(collect(home.path(), &missing, Include::ALL).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn links_out_of_reach_are_ignored() {
        let (home, repo, memory) = fixture();
        let outside = home.path().join("outside.md");
        write(&outside, "private");
        std::os::unix::fs::symlink(&outside, repo.path().join("CLAUDE.md")).unwrap();
        std::os::unix::fs::symlink(&outside, memory.join("linked.md")).unwrap();
        assert!(collect(home.path(), repo.path(), Include::ALL).is_empty());
    }

    #[test]
    fn claude_alone_is_not_told_what_it_already_reads() {
        use BackendKind::{Claude, Opencode};
        let none = Include {
            claude_md: false,
            memory: false,
        };
        let md_only = Include {
            claude_md: true,
            memory: false,
        };
        assert_eq!(Include::for_run(&[Claude], false), none);
        assert_eq!(Include::for_run(&[Claude], true), md_only);
        assert_eq!(Include::for_run(&[Claude, Opencode], false), Include::ALL);
        assert_eq!(Include::for_run(&[Opencode], false), Include::ALL);
        assert_eq!(Include::for_run(&[], false), Include::ALL);
    }

    #[test]
    fn folder_names_follow_claude() {
        assert_eq!(project_dir_name(Path::new(r"E:\agentmux")), "E--agentmux");
        assert_eq!(
            project_dir_name(Path::new("/home/me/my.app")),
            "-home-me-my-app"
        );
        assert_eq!(project_dir_name(Path::new(r"C:\Masaüstü")), "C--Masa-st-");
    }

    #[test]
    fn worktrees_share_the_main_repository_and_submodules_do_not() {
        let tmp = tempfile::tempdir().unwrap();
        let main = tmp.path().join("main");
        write(&main.join(".git/worktrees/wt/commondir"), "../..\n");
        write(&main.join(".git/modules/sub/HEAD"), "ref: x\n");
        write(&main.join("sub/.git"), "gitdir: ../.git/modules/sub\n");
        fs::create_dir_all(main.join("src")).unwrap();
        let wt = tmp.path().join("wt");
        let gitdir = main.join(".git/worktrees/wt");
        write(&wt.join(".git"), &format!("gitdir: {}\n", gitdir.display()));

        let linked = RepoRoots {
            work: real_path(&wt),
            main: real_path(&main),
        };
        assert_eq!(repo_roots(&wt), linked);
        assert_eq!(repo_roots(&main.join("src")).main, real_path(&main));
        assert_eq!(
            repo_roots(&main.join("sub")).main,
            real_path(&main.join("sub"))
        );

        let plain = tmp.path().join("plain");
        fs::create_dir(&plain).unwrap();
        assert_eq!(repo_roots(&plain).main, real_path(&plain));
    }

    #[test]
    fn only_user_settings_can_move_the_memory_folder() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let default = memory_dir(home.path(), repo.path());
        assert!(default.ends_with("memory"));

        // Project settings come with a clone and are ignored.
        let stolen = r#"{"autoMemoryDirectory":"~/stolen"}"#;
        write(&repo.path().join(".claude/settings.json"), stolen);
        assert_eq!(memory_dir(home.path(), repo.path()), default);

        let user = home.path().join(".claude/settings.json");
        write(&user, r#"{"autoMemoryDirectory":"~/notes"}"#);
        assert_eq!(
            memory_dir(home.path(), repo.path()),
            home.path().join("notes")
        );

        write(&user, "{ not json");
        assert_eq!(memory_dir(home.path(), repo.path()), default);
    }
}
