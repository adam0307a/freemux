//! Read-only view of what Claude Code knows about a project: its `CLAUDE.md` and the auto
//! memory it keeps under `~/.claude/projects/<project>/memory/`. Nothing here writes.

use std::fs;
use std::path::{Path, PathBuf};

use crate::backends::BackendKind;
use crate::config::strip_verbatim_prefix;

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

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn claude_alone_is_not_told_what_it_already_reads() {
        use BackendKind::{Claude, Opencode};
        let none = Include { claude_md: false, memory: false };
        let md_only = Include { claude_md: true, memory: false };
        assert_eq!(Include::for_run(&[Claude], false), none);
        assert_eq!(Include::for_run(&[Claude], true), md_only);
        assert_eq!(Include::for_run(&[Claude, Opencode], false), Include::ALL);
        assert_eq!(Include::for_run(&[Opencode], false), Include::ALL);
        assert_eq!(Include::for_run(&[], false), Include::ALL);
    }

    #[test]
    fn folder_names_follow_claude() {
        assert_eq!(project_dir_name(Path::new(r"E:\agentmux")), "E--agentmux");
        assert_eq!(project_dir_name(Path::new("/home/me/my.app")), "-home-me-my-app");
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

        let linked = RepoRoots { work: real_path(&wt), main: real_path(&main) };
        assert_eq!(repo_roots(&wt), linked);
        assert_eq!(repo_roots(&main.join("src")).main, real_path(&main));
        assert_eq!(repo_roots(&main.join("sub")).main, real_path(&main.join("sub")));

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
        assert_eq!(memory_dir(home.path(), repo.path()), home.path().join("notes"));

        write(&user, "{ not json");
        assert_eq!(memory_dir(home.path(), repo.path()), default);
    }
}
