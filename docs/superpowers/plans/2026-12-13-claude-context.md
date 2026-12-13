# Claude Context in Project Mode Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Proje bellek modunda yapılan TUI çalıştırmalarına projedeki `CLAUDE.md` ve Claude Code'un otomatik belleğini eklemek.

**Architecture:** Yeni, salt okuyan `src/claude_context.rs` modülü kaynakları bulur, anahtarları siler ve sınırlar. `src/memory.rs` bunları mevcut geçici `.md` dosyasına yazar. TUI mod seçimini hatırlar ve bellek satırında neyin eklendiğini gösterir.

**Tech Stack:** Rust 2024, `serde_json`, `tempfile` (test). Yeni bağımlılık yok.

**Tasarım:** `docs/superpowers/specs/2026-12-13-claude-context-design.md`

## Global Constraints

- freemux Claude klasörüne hiçbir şey yazmaz.
- Claude kaynakları yalnız `MemoryMode::ThreadAndProject` modunda eklenir; varsayılan mod `Thread` kalır.
- Sınırlar: `CLAUDE.md` 16 * 1024 karakter, bellek toplam 16 * 1024 karakter, `MEMORY.md` en fazla 200 satır.
- Önce `redact_secrets`, sonra kesme.
- `autoMemoryDirectory` yalnız `~/.claude/settings.json` dosyasından okunur.
- Testler gerçek `~/.claude` ve `~/.freemux` klasörlerine dokunmaz.
- Kaynak okuma hataları çalıştırmayı durdurmaz.
- `cargo test` ve `cargo build --no-default-features` geçmeli.

## Dosya yapısı

| Dosya | Sorumluluk |
|---|---|
| `src/claude_context.rs` (yeni) | Depo kökü, bellek klasörü, okuma, sınırlar, atlama kuralı, Markdown bölümleri |
| `src/memory.rs` | Claude bölümlerini geçici dosyaya katmak; mod adının saklanabilir hali |
| `src/mcp/server.rs` | Yedek backend seçimini tek işlevde toplamak |
| `src/tui/theme.rs` | Saklanan mod dosyasının yolu |
| `src/tui/app.rs` | Modu saklamak, kaynakları toplayıp çalıştırmaya vermek |
| `src/tui/ui.rs` | Bellek satırı etiketi |
| `src/config.rs`, `src/lib.rs` | `strip_verbatim_prefix` görünürlüğü, modül bildirimi |

---

### Task 0: Dal ve ön koşul

`claude/great-gagarin-cd7072` dalı `redact_secrets` işlevini güçlendiriyor ve `src/memory.rs` dosyasını değiştiriyor. Bu plan onun üstüne kurulur. Birleştirme kullanıcı onayı ister.

- [ ] **Step 1: Özellik dalını aç ve anahtar temizleme dalını birleştir**

```bash
git switch -c feat/claude-context
git merge --no-ff refs/heads/claude/great-gagarin-cd7072
```

- [ ] **Step 2: Başlangıç durumunu doğrula**

Run: `cargo test`
Expected: PASS

- [ ] **Step 3: Tasarımı ve planı commit et**

```bash
git add docs/superpowers/specs/2026-12-13-claude-context-design.md docs/superpowers/plans/2026-12-13-claude-context.md
git commit -m "docs: design and plan Claude context in project memory mode"
```

---

### Task 1: Atlama kuralı, klasör adı ve depo kökü

**Files:**
- Create: `src/claude_context.rs`
- Modify: `src/lib.rs` (modül listesi), `src/config.rs` (`strip_verbatim_prefix`)

**Interfaces:**
- Produces: `Include { claude_md: bool, memory: bool }`, `Include::ALL`, `Include::for_run(&[BackendKind], bool) -> Include`, `RepoRoots { work: PathBuf, main: PathBuf }`, `repo_roots(&Path) -> RepoRoots`, `memory_dir(home: &Path, main_root: &Path) -> PathBuf`

- [ ] **Step 1: Modülü bildir ve `strip_verbatim_prefix` işlevini crate içine aç**

`src/lib.rs`, `mod backends;` satırından sonra:

```rust
// Only the TUI attaches memory; headless builds still compile the reader.
#[cfg_attr(not(feature = "tui"), allow(dead_code))]
mod claude_context;
```

`src/config.rs` içinde `fn strip_verbatim_prefix` → `pub(crate) fn strip_verbatim_prefix`.

- [ ] **Step 2: Başarısız testleri yaz**

`src/claude_context.rs`:

```rust
//! Read-only view of what Claude Code knows about a project: its `CLAUDE.md` and the auto
//! memory it keeps under `~/.claude/projects/<project>/memory/`. Nothing here writes.

use std::fs;
use std::path::{Path, PathBuf};

use crate::backends::BackendKind;
use crate::config::strip_verbatim_prefix;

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
```

- [ ] **Step 3: Testlerin derlenmediğini gör**

Run: `cargo test claude_context`
Expected: FAIL, `cannot find struct ... Include`

- [ ] **Step 4: Uygulamayı yaz** (`use` satırları ile `mod tests` arasına)

```rust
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
```

- [ ] **Step 5: Testleri geçir**

Run: `cargo test claude_context`
Expected: PASS (4 test)

- [ ] **Step 6: Commit**

```bash
git add src/claude_context.rs src/lib.rs src/config.rs
git commit -m "feat(memory): find Claude's memory folder for a repository"
```

---

### Task 2: Kaynakları okuma ve sınırlama

**Files:**
- Modify: `src/claude_context.rs`

**Interfaces:**
- Consumes: Task 1
- Produces: `ClaudeContext { claude_md: Option<String>, notes: Vec<(String, String)>, notes_total: usize }` (`Default`, `Clone`), `is_empty()`, `len_bytes() -> u64`, `tags() -> Vec<String>`, `push_markdown(&self, &mut String)`, `collect(home: &Path, cwd: &Path, include: Include) -> ClaudeContext`

- [ ] **Step 1: Başarısız testleri `mod tests` içine ekle**

```rust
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
        note(&memory, "huge.md", &"x ".repeat(MAX_CLAUDE_MEMORY_CHARS), 100);
        note(&memory, "new.md", "new", 10);
        note(&memory, "ignored.txt", "no", 0);

        let ctx = collect(home.path(), repo.path(), Include::ALL);
        let names: Vec<&str> = ctx.notes.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["MEMORY.md", "new.md", "old.md"]);
        assert_eq!(ctx.notes_total, 4);
        assert_eq!(ctx.tags(), ["+mem3/4"]);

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
        write(&repo.path().join("CLAUDE.md"), &format!("token {secret}\n{body}"));
        note(&memory, "a.md", &format!("key {secret}"), 0);

        let ctx = collect(home.path(), repo.path(), Include::ALL);
        let md = ctx.claude_md.clone().unwrap();
        assert!(md.contains("[REDACTED]") && !md.contains(secret));
        assert!(md.ends_with(&format!("*(cut at {MAX_CLAUDE_MD_CHARS} characters)*")));
        assert!(!ctx.notes[0].1.contains(secret));
        assert_eq!(ctx.tags(), ["+CLAUDE", "+mem1"]);

        let nothing = Include { claude_md: false, memory: false };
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
```

- [ ] **Step 2: Testlerin derlenmediğini gör**

Run: `cargo test claude_context`
Expected: FAIL, `cannot find function collect`

- [ ] **Step 3: Uygulamayı yaz**

`use` satırlarına ekle:

```rust
use std::time::SystemTime;

use crate::sessions::redact_secrets;

const MAX_CLAUDE_MD_CHARS: usize = 16 * 1024;
const MAX_CLAUDE_MEMORY_CHARS: usize = 16 * 1024;
/// Claude Code itself loads only the first 200 lines of the index.
const MAX_INDEX_LINES: usize = 200;
const INDEX_FILE: &str = "MEMORY.md";
```

`mod tests` öncesine ekle:

```rust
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
            tags.push("+CLAUDE".to_string());
        }
        let taken = self.notes.len();
        if taken > 0 && taken < self.notes_total {
            tags.push(format!("+mem{taken}/{}", self.notes_total));
        } else if taken > 0 {
            tags.push(format!("+mem{taken}"));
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
```

- [ ] **Step 4: Testleri geçir**

Run: `cargo test claude_context`
Expected: PASS (Windows'ta 6, Unix'te 7 test)

- [ ] **Step 5: Commit**

```bash
git add src/claude_context.rs
git commit -m "feat(memory): read CLAUDE.md and Claude memory with limits and redaction"
```

---

### Task 3: Geçici bellek dosyasına ekleme

**Files:**
- Modify: `src/memory.rs`, `src/tui/app.rs` (tek çağrı satırı)

**Interfaces:**
- Consumes: `ClaudeContext`
- Produces: `render_with_claude(thread, project_memory: Option<&str>, claude: Option<&ClaudeContext>, mode) -> Option<String>`, `export_memory_context(thread, cwd, claude: Option<&ClaudeContext>, mode)`, `MemoryMode::slug()`, `MemoryMode::from_slug(&str) -> Option<MemoryMode>`
- `render_memory_markdown` imzası değişmez.

- [ ] **Step 1: Başarısız testleri `src/memory.rs` test modülüne ekle**

```rust
    #[test]
    fn claude_context_is_rendered_in_project_mode_only() {
        let thread = FreemuxThread::new(None);
        let claude = ClaudeContext {
            claude_md: Some("Run cargo test.".to_string()),
            notes: vec![("MEMORY.md".to_string(), "- [Port](port.md)".to_string())],
            notes_total: 1,
        };
        let project = MemoryMode::ThreadAndProject;
        let md = render_with_claude(&thread, None, Some(&claude), project).unwrap();
        assert!(md.contains("## Project Instructions (`CLAUDE.md`)"), "{md}");
        assert!(md.contains("## Claude Code Memory"), "{md}");
        assert!(render_with_claude(&thread, None, Some(&claude), MemoryMode::Thread).is_none());
        let empty = ClaudeContext::default();
        assert!(render_with_claude(&thread, None, Some(&empty), project).is_none());
    }

    #[test]
    fn memory_mode_slugs_round_trip() {
        for mode in MemoryMode::ALL {
            assert_eq!(MemoryMode::from_slug(mode.slug()), Some(mode));
        }
        assert_eq!(MemoryMode::from_slug("project\n"), Some(MemoryMode::ThreadAndProject));
        assert_eq!(MemoryMode::from_slug("bogus"), None);
    }
```

- [ ] **Step 2: Testlerin derlenmediğini gör**

Run: `cargo test --lib memory`
Expected: FAIL, `cannot find function render_with_claude`

- [ ] **Step 3: Uygulamayı yaz**

`use` satırlarına:

```rust
use crate::claude_context::ClaudeContext;
```

`impl MemoryMode` içine:

```rust
    /// Name used to remember the choice across launches.
    #[cfg_attr(not(feature = "tui"), allow(dead_code))]
    pub fn slug(self) -> &'static str {
        match self {
            MemoryMode::Off => "off",
            MemoryMode::Thread => "thread",
            MemoryMode::ThreadAndProject => "project",
        }
    }

    #[cfg_attr(not(feature = "tui"), allow(dead_code))]
    pub fn from_slug(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.slug() == raw.trim())
    }
```

Mevcut `render_memory_markdown` işlevinin adını `render_with_claude` yap, `project_memory` parametresinden sonra `claude: Option<&ClaudeContext>,` ekle ve üstüne şu sarmalayıcıyı koy:

```rust
/// Render the active `freemux` thread + optional project memory into a clean,
/// secret-redacted Markdown snapshot ready to attach to any CLI backend.
pub fn render_memory_markdown(
    thread: &FreemuxThread,
    project_memory: Option<&str>,
    mode: MemoryMode,
) -> Option<String> {
    render_with_claude(thread, project_memory, None, mode)
}
```

`render_with_claude` içinde "boş mu" koşulunu şununla değiştir:

```rust
    let claude = claude.filter(|c| mode == MemoryMode::ThreadAndProject && !c.is_empty());

    if thread.base_session.is_none()
        && thread.turns.is_empty()
        && proj.is_none()
        && claude.is_none()
    {
        return None;
    }
```

`.freemux/memory.md` bloğunun hemen altına:

```rust
    if let Some(claude) = claude {
        claude.push_markdown(&mut out);
    }
```

`export_memory_context` imzasına `cwd` parametresinden sonra `claude: Option<&ClaudeContext>,` ekle ve render çağrısını değiştir:

```rust
    let Some(md) = render_with_claude(thread, proj_raw.as_deref(), claude, mode) else {
        return Ok(None);
    };
```

`src/tui/app.rs`, `start_run` içindeki çağrı (Task 5'te gerçek değer verilecek):

```rust
            memory::export_memory_context(&self.thread, Path::new(&cwd), None, self.memory_mode)
```

- [ ] **Step 4: Testleri geçir**

Run: `cargo test`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add src/memory.rs src/tui/app.rs
git commit -m "feat(memory): render Claude context into the project memory snapshot"
```

---

### Task 4: Mod seçimini hatırlama

**Files:**
- Modify: `src/tui/theme.rs`, `src/tui/app.rs`

**Interfaces:**
- Consumes: `MemoryMode::slug`, `from_slug`
- Produces: `theme::memory_mode_file_path() -> Option<PathBuf>`, `App::restore_memory_mode(PathBuf)`

- [ ] **Step 1: Başarısız testi `src/tui/app.rs` test modülüne ekle**

```rust
    #[test]
    fn memory_mode_is_remembered_across_launches() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory_mode");

        let mut app = test_app();
        app.restore_memory_mode(path.clone());
        assert_eq!(app.memory_mode, MemoryMode::Thread);
        app.cycle_selector(FieldId::Memory, 1);
        assert_eq!(app.memory_mode, MemoryMode::ThreadAndProject);

        let mut next = test_app();
        next.restore_memory_mode(path);
        assert_eq!(next.memory_mode, MemoryMode::ThreadAndProject);
    }
```

- [ ] **Step 2: Testin derlenmediğini gör**

Run: `cargo test memory_mode_is_remembered`
Expected: FAIL, `no method named restore_memory_mode`

- [ ] **Step 3: Uygulamayı yaz**

`src/tui/theme.rs`, `permission_file_path` altına:

```rust
/// Where the TUI remembers the memory mode, next to the theme file.
pub fn memory_mode_file_path() -> Option<PathBuf> {
    theme_file_path().map(|p| p.with_file_name("memory_mode"))
}
```

`src/tui/app.rs`, `App` yapısında `memory_mode` altına `memory_mode_path: Option<PathBuf>,`; kurucuda `memory_mode_path: None,`. `restore_permission` çağrısının altına:

```rust
        if !cfg!(test)
            && let Some(path) = super::theme::memory_mode_file_path()
        {
            app.restore_memory_mode(path);
        }
```

`restore_permission` yanına:

```rust
    /// Load the remembered memory mode and keep saving later changes there.
    pub fn restore_memory_mode(&mut self, path: PathBuf) {
        if let Some(mode) = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| MemoryMode::from_slug(&raw))
        {
            self.memory_mode = mode;
        }
        self.memory_mode_path = Some(path);
    }

    /// Only the user's own choice is saved; errors are ignored like for the theme.
    fn remember_memory_mode(&self) {
        if let Some(path) = &self.memory_mode_path {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(path, format!("{}\n", self.memory_mode.slug()));
        }
    }
```

`set_selector_index` içindeki `FieldId::Memory` kolu:

```rust
            FieldId::Memory => {
                self.memory_mode = MemoryMode::from_index(idx);
                self.remember_memory_mode();
            }
```

İçe aktarma sırasındaki otomatik `Off` → `Thread` ataması olduğu gibi kalır.

- [ ] **Step 4: Testi geçir**

Run: `cargo test memory_mode_is_remembered`
Expected: PASS

- [ ] **Step 5: Commit**

```bash
git add src/tui/theme.rs src/tui/app.rs
git commit -m "feat(tui): remember the chosen memory mode"
```

---

### Task 5: Çalıştırmaya ekleme ve bellek satırı

**Files:**
- Modify: `src/mcp/server.rs`, `src/tui/app.rs`, `src/tui/ui.rs`

**Interfaces:**
- Consumes: `claude_context::{ClaudeContext, Include, collect}`, `export_memory_context(.., Option<&ClaudeContext>, ..)`
- Produces: `server::fallback_for(cfg, role, explicit) -> Vec<BackendKind>`, `App::run_cwd()`, `App::claude_context_preview()`

- [ ] **Step 1: Başarısız testi `src/tui/app.rs` test modülüne ekle**

```rust
    #[test]
    fn claude_context_follows_mode_and_backend() {
        let home = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        std::fs::create_dir(repo.path().join(".git")).unwrap();
        std::fs::write(repo.path().join("CLAUDE.md"), "rules").unwrap();

        let mut app = test_app();
        app.claude_home = Some(home.path().to_path_buf());
        app.cwd = TextInput::new(&repo.path().display().to_string());
        let pick = |app: &mut App, kind: BackendKind| {
            app.backend_idx = 1 + BackendKind::all().iter().position(|b| *b == kind).unwrap();
        };

        pick(&mut app, BackendKind::Opencode);
        assert!(app.read_claude_context().is_empty(), "thread mode adds nothing");
        app.memory_mode = MemoryMode::ThreadAndProject;
        assert_eq!(app.read_claude_context().claude_md.as_deref(), Some("rules"));
        pick(&mut app, BackendKind::Claude);
        assert!(app.read_claude_context().is_empty());
        app.cfg.defaults.fallback = vec![BackendKind::Opencode];
        assert!(app.read_claude_context().claude_md.is_some(), "fallback needs it");
        app.cfg.defaults.fallback.clear();
        app.worktree_enabled = true;
        assert!(app.read_claude_context().claude_md.is_some(), "worktree needs it");
        app.worktree_enabled = false;
        app.chain = TextInput::new("opencode,claude");
        assert!(app.read_claude_context().claude_md.is_some(), "a chain carries all");
    }
```

- [ ] **Step 2: Testin derlenmediğini gör**

Run: `cargo test claude_context_follows`
Expected: FAIL, `no field claude_home`

- [ ] **Step 3: Yedek seçimini tek işleve al** (`src/mcp/server.rs`)

`use crate::config::{...}` listesine `AgentRoleConfig` ekle. `resolve_run_request` üstüne:

```rust
/// Backends tried after the primary one: the caller's list, else the role's, else the default.
pub fn fallback_for(
    cfg: &AppConfig,
    role: Option<&AgentRoleConfig>,
    explicit: &[BackendKind],
) -> Vec<BackendKind> {
    if !explicit.is_empty() {
        return explicit.to_vec();
    }
    match role {
        Some(r) if !r.fallback.is_empty() => r.fallback.clone(),
        _ => cfg.defaults.fallback.clone(),
    }
}
```

`RunRequest` kurulurken mevcut `fallback: if ... else ...,` ifadesinin tamamı:

```rust
        fallback: fallback_for(cfg, role, &args.fallback),
```

- [ ] **Step 4: App tarafını yaz** (`src/tui/app.rs`)

`use` satırları:

```rust
use std::cell::RefCell;

use crate::claude_context::{self, ClaudeContext, Include};
use crate::mcp::server::{RunAgentArgs, fallback_for, resolve_run_request};
```

(Üçüncü satır mevcut `use crate::mcp::server::...` satırının yerine geçer.)

Sabitlerin yanına:

```rust
const CLAUDE_RESCAN: Duration = Duration::from_secs(2);
/// When it was read, for which cwd and sources, and what was found.
type ClaudeCache = (Instant, String, Include, ClaudeContext);
```

`App` alanları ve kurucu değerleri:

```rust
    /// Home directory whose `.claude` is read; `None` in unit tests.
    claude_home: Option<PathBuf>,
    claude_cache: RefCell<Option<ClaudeCache>>,
```

```rust
            claude_home: if cfg!(test) {
                None
            } else {
                crate::config::home_dir()
            },
            claude_cache: RefCell::new(None),
```

`effective_backend` yanına:

```rust
    /// Working directory a run would use: the form's, else the process's.
    pub fn run_cwd(&self) -> String {
        let cwd = self.cwd.value();
        if cwd.trim().is_empty() {
            std::env::current_dir()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| ".".to_string())
        } else {
            cwd.trim().to_string()
        }
    }

    /// A chain may visit any backend, so it carries everything.
    fn claude_include(&self) -> Include {
        if !self.chain.value().trim().is_empty() {
            return Include::ALL;
        }
        let role = self
            .role_idx
            .checked_sub(1)
            .and_then(|i| self.roles.get(i))
            .map(|(_, role)| role);
        let mut backends: Vec<BackendKind> = self.effective_backend().into_iter().collect();
        backends.extend(fallback_for(&self.cfg, role, &[]));
        Include::for_run(&backends, self.worktree_enabled)
    }

    /// What the next run would attach, read from disk now.
    fn read_claude_context(&self) -> ClaudeContext {
        match &self.claude_home {
            Some(home) if self.memory_mode == MemoryMode::ThreadAndProject => {
                let cwd = self.run_cwd();
                claude_context::collect(home, Path::new(&cwd), self.claude_include())
            }
            _ => ClaudeContext::default(),
        }
    }

    /// The same for the Memory row, which asks on every frame.
    pub fn claude_context_preview(&self) -> ClaudeContext {
        if self.claude_home.is_none() || self.memory_mode != MemoryMode::ThreadAndProject {
            return ClaudeContext::default();
        }
        let (cwd, include) = (self.run_cwd(), self.claude_include());
        if let Some((at, c, i, context)) = self.claude_cache.borrow().as_ref()
            && *c == cwd
            && *i == include
            && at.elapsed() < CLAUDE_RESCAN
        {
            return context.clone();
        }
        let context = self.read_claude_context();
        *self.claude_cache.borrow_mut() = Some((Instant::now(), cwd, include, context.clone()));
        context
    }
```

`start_run` içinde `let cwd = self.cwd.value(); let cwd = if ... };` bloğunun tamamı:

```rust
        let cwd = self.run_cwd();
```

ve bellek dışa aktarma:

```rust
        // Read fresh for the run: the cached copy is only for the Memory row.
        let claude = self.read_claude_context();
        if let Ok(Some(mem_path)) = memory::export_memory_context(
            &self.thread,
            Path::new(&cwd),
            Some(&claude),
            self.memory_mode,
        ) {
```

(`if` gövdesi değişmez.)

- [ ] **Step 5: Bellek satırı etiketini değiştir** (`src/tui/ui.rs`)

`crate::memory::MemoryMode::ThreadAndProject => { ... }` kolunun tamamı:

```rust
                crate::memory::MemoryMode::ThreadAndProject => {
                    let claude = app.claude_context_preview();
                    let mut sources = Vec::new();
                    if crate::memory::project_memory_path(std::path::Path::new(&app.run_cwd()))
                        .is_file()
                    {
                        sources.push("+md".to_string());
                    }
                    sources.extend(claude.tags());
                    if sources.is_empty() {
                        sources.push("no notes".to_string());
                    }
                    // Sources first: the row is narrow and its end is what gets cut off.
                    let mut label = format!("proj {}", sources.join(" "));
                    let total = mem_bytes + claude.len_bytes();
                    if total > 0 {
                        label.push_str(&format!(" · {}", format_size_kb(total)));
                    }
                    label.push_str(&format!(" · {n}t"));
                    if let Some(b) = base_tag {
                        label.push_str(&format!(" · {b}"));
                    }
                    label
                }
```

- [ ] **Step 6: Testleri ve başsız derlemeyi geçir**

Run: `cargo test`
Expected: PASS

Run: `cargo build --no-default-features`
Expected: hatasız

- [ ] **Step 7: Commit**

```bash
git add src/mcp/server.rs src/tui/app.rs src/tui/ui.rs
git commit -m "feat(tui): attach CLAUDE.md and Claude memory in project mode"
```

---

### Task 6: Belgeler ve uçtan uca kontrol

**Files:**
- Modify: `README.md:84`, `skills/freemux/SKILL.md:139`

- [ ] **Step 1: README**

"Dual Memory" maddesinde `and optional project notes (`.freemux/memory.md`)` ifadesini şununla değiştir:

```markdown
and, in the TUI's project memory mode, your notes (`.freemux/memory.md`), the project's `CLAUDE.md` and Claude Code's auto memory for the repository (read-only)
```

Aynı maddenin sonuna ekle:

```markdown
 Project mode is remembered once chosen and sends those notes to whichever backend you run; only known secret formats are redacted.
```

- [ ] **Step 2: SKILL.md**

"Shared memory" maddesinin sonuna ekle:

```markdown
 In the TUI's project memory mode, `CLAUDE.md` and Claude Code's auto memory are attached too (read-only).
```

- [ ] **Step 3: Tam doğrulama**

Run: `cargo test`
Expected: PASS

Run: `cargo clippy --all-targets`
Expected: yeni uyarı yok

- [ ] **Step 4: Elle kontrol, özel not içermeyen deneme klasöründe**

```powershell
$d = Join-Path $env:TEMP "freemux-claude-check"; New-Item -ItemType Directory -Force "$d/.git" | Out-Null; Set-Content "$d/CLAUDE.md" "Always answer with the word PINEAPPLE first."
```

`cargo run -- tui` aç, Cwd alanına bu klasörü yaz, Memory alanını project moduna getir. Beklenen: satır `proj +CLAUDE` ile başlar. `opencode` ile kısa bir prompt çalıştır. Beklenen: `%TEMP%\freemux-memory\mux_*.md` içinde "Project Instructions" bölümü var. TUI'yi kapatıp aç: mod hâlâ project. Backend `claude` seçilince satır `proj no notes` olur.

- [ ] **Step 5: Commit**

```bash
git add README.md skills/freemux/SKILL.md
git commit -m "docs: describe Claude context in project memory mode"
```
