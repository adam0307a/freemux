//! Built-in `freemux` skill embedding, CLI/IDE discovery, and installer helpers.
//!
//! Installs `skills/freemux/SKILL.md` into standard skill folders across
//! supported CLIs and IDEs (Antigravity, Claude Code, Codex, OpenCode, Kilo,
//! Gemini CLI, Cline, DeepSeek Harness, plus `.agents/skills`).

use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{Context, Result};
use serde::Serialize;

use crate::backends::{BackendInfo, BackendKind};
use crate::config::home_dir;

pub const SKILL_NAME: &str = "freemux";
pub const EMBEDDED_SKILL_MD: &str = include_str!("../skills/freemux/SKILL.md");

/// Supported global skill installation locations for external CLIs and IDEs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SkillTargetKind {
    SharedAgents,
    Antigravity,
    Claude,
    Codex,
    Gemini,
    Opencode,
    Kilo,
    Cline,
    Deepseek,
    Copilot,
    Kiro,
}

impl SkillTargetKind {
    /// All supported skill targets in UI/CLI display order.
    pub fn all() -> &'static [SkillTargetKind] {
        &[
            SkillTargetKind::SharedAgents,
            SkillTargetKind::Antigravity,
            SkillTargetKind::Claude,
            SkillTargetKind::Codex,
            SkillTargetKind::Gemini,
            SkillTargetKind::Opencode,
            SkillTargetKind::Kilo,
            SkillTargetKind::Cline,
            SkillTargetKind::Deepseek,
            SkillTargetKind::Copilot,
            SkillTargetKind::Kiro,
        ]
    }

    pub fn id(self) -> &'static str {
        match self {
            SkillTargetKind::SharedAgents => "agents",
            SkillTargetKind::Antigravity => "antigravity",
            SkillTargetKind::Claude => "claude",
            SkillTargetKind::Codex => "codex",
            SkillTargetKind::Gemini => "gemini",
            SkillTargetKind::Opencode => "opencode",
            SkillTargetKind::Kilo => "kilo",
            SkillTargetKind::Cline => "cline",
            SkillTargetKind::Deepseek => "deepseek",
            SkillTargetKind::Copilot => "copilot",
            SkillTargetKind::Kiro => "kiro",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SkillTargetKind::SharedAgents => "Shared (.agents)",
            SkillTargetKind::Antigravity => "Antigravity",
            SkillTargetKind::Claude => "Claude Code",
            SkillTargetKind::Codex => "Codex",
            SkillTargetKind::Gemini => "Gemini CLI",
            SkillTargetKind::Opencode => "OpenCode",
            SkillTargetKind::Kilo => "Kilo CLI",
            SkillTargetKind::Cline => "Cline",
            SkillTargetKind::Deepseek => "DeepSeek Harness",
            SkillTargetKind::Copilot => "GitHub Copilot CLI",
            SkillTargetKind::Kiro => "Kiro CLI",
        }
    }

    #[cfg_attr(not(feature = "tui"), allow(dead_code))]
    pub fn from_backend(kind: BackendKind) -> Self {
        match kind {
            BackendKind::Opencode => SkillTargetKind::Opencode,
            BackendKind::Kilo => SkillTargetKind::Kilo,
            BackendKind::Claude => SkillTargetKind::Claude,
            BackendKind::Codex => SkillTargetKind::Codex,
            BackendKind::Cline => SkillTargetKind::Cline,
            BackendKind::Deepseek => SkillTargetKind::Deepseek,
            BackendKind::Copilot => SkillTargetKind::Copilot,
            // Devin already loads skills from the shared `~/.agents/skills` folder.
            BackendKind::Devin => SkillTargetKind::SharedAgents,
            BackendKind::Kiro => SkillTargetKind::Kiro,
            BackendKind::Agy => SkillTargetKind::Antigravity,
        }
    }

    /// Resolve `<skill_dir>/freemux/SKILL.md` under a given user home directory.
    pub fn skill_path(self, home: &Path) -> PathBuf {
        match self {
            SkillTargetKind::SharedAgents => home.join(".agents"),
            SkillTargetKind::Antigravity => home.join(".gemini").join("config"),
            SkillTargetKind::Claude => home.join(".claude"),
            SkillTargetKind::Codex => home.join(".codex"),
            SkillTargetKind::Gemini => home.join(".gemini"),
            SkillTargetKind::Opencode => home.join(".config").join("opencode"),
            SkillTargetKind::Kilo => home.join(".config").join("kilo"),
            SkillTargetKind::Cline => home.join(".cline"),
            SkillTargetKind::Deepseek => home.join(".dsh"),
            SkillTargetKind::Copilot => home.join(".copilot"),
            SkillTargetKind::Kiro => home.join(".kiro"),
        }
        .join("skills")
        .join(SKILL_NAME)
        .join("SKILL.md")
    }

    fn is_detected(self, home: &Path, backends: &[BackendInfo]) -> bool {
        let ready = |kind: BackendKind| backends.iter().any(|b| b.backend == kind && b.available);
        match self {
            SkillTargetKind::SharedAgents => true,
            SkillTargetKind::Antigravity => {
                ready(BackendKind::Agy)
                    || home.join(".gemini").join("config").is_dir()
                    || home.join(".gemini").join("antigravity").is_dir()
            }
            SkillTargetKind::Claude => ready(BackendKind::Claude) || home.join(".claude").is_dir(),
            SkillTargetKind::Codex => ready(BackendKind::Codex) || home.join(".codex").is_dir(),
            SkillTargetKind::Gemini => home.join(".gemini").is_dir(),
            SkillTargetKind::Opencode => {
                ready(BackendKind::Opencode) || home.join(".config").join("opencode").is_dir()
            }
            SkillTargetKind::Kilo => {
                ready(BackendKind::Kilo) || home.join(".config").join("kilo").is_dir()
            }
            SkillTargetKind::Cline => ready(BackendKind::Cline) || home.join(".cline").is_dir(),
            SkillTargetKind::Deepseek => ready(BackendKind::Deepseek) || home.join(".dsh").is_dir(),
            SkillTargetKind::Copilot => {
                ready(BackendKind::Copilot) || home.join(".copilot").is_dir()
            }
            SkillTargetKind::Kiro => ready(BackendKind::Kiro) || home.join(".kiro").is_dir(),
        }
    }
}

impl FromStr for SkillTargetKind {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "agents" | ".agents" | "shared" | "shared-agents" => Ok(SkillTargetKind::SharedAgents),
            "antigravity" | "agy" => Ok(SkillTargetKind::Antigravity),
            "claude" | "claude-code" => Ok(SkillTargetKind::Claude),
            "codex" => Ok(SkillTargetKind::Codex),
            "gemini" | "gemini-cli" => Ok(SkillTargetKind::Gemini),
            "opencode" => Ok(SkillTargetKind::Opencode),
            "kilo" | "kilocode" | "kilo-cli" => Ok(SkillTargetKind::Kilo),
            "cline" | "cline-cli" => Ok(SkillTargetKind::Cline),
            "deepseek" | "dsh" | "deepseek-harness" => Ok(SkillTargetKind::Deepseek),
            "copilot" | "copilot-cli" | "github-copilot" => Ok(SkillTargetKind::Copilot),
            "kiro" | "kiro-cli" => Ok(SkillTargetKind::Kiro),
            other => {
                let ids: Vec<&str> = Self::all().iter().map(|t| t.id()).collect();
                Err(format!(
                    "Unknown skill target '{other}'. Expected one of: {}",
                    ids.join(", ")
                ))
            }
        }
    }
}

/// Current installation state of `SKILL.md` for a target directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SkillInstallStatus {
    NotInstalled,
    Installed,
    Outdated,
}

impl SkillInstallStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            SkillInstallStatus::NotInstalled => "not installed",
            SkillInstallStatus::Installed => "installed",
            SkillInstallStatus::Outdated => "outdated",
        }
    }
}

/// Discovery record combining CLI/IDE presence and skill install status.
#[derive(Debug, Clone, Serialize)]
pub struct SkillTargetInfo {
    pub target: SkillTargetKind,
    pub id: &'static str,
    pub label: &'static str,
    pub detected: bool,
    pub status: SkillInstallStatus,
    pub skill_path: PathBuf,
}

/// Normalize CRLF/CR to LF so line-ending differences never mark an installed skill outdated.
fn normalize_eol(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

/// Inspect a `SKILL.md` path and return whether it matches the embedded binary copy.
pub fn status_for_path(path: &Path) -> SkillInstallStatus {
    let Ok(existing) = std::fs::read_to_string(path) else {
        return SkillInstallStatus::NotInstalled;
    };
    if normalize_eol(&existing).trim_end() == normalize_eol(EMBEDDED_SKILL_MD).trim_end() {
        SkillInstallStatus::Installed
    } else {
        SkillInstallStatus::Outdated
    }
}

/// Discover skill targets rooted at a specific home directory (used for isolation in tests).
pub fn discover_skill_targets_in(home: &Path, backends: &[BackendInfo]) -> Vec<SkillTargetInfo> {
    SkillTargetKind::all()
        .iter()
        .map(|&target| {
            let skill_path = target.skill_path(home);
            let detected = target.is_detected(home, backends);
            let status = status_for_path(&skill_path);
            SkillTargetInfo {
                target,
                id: target.id(),
                label: target.label(),
                detected,
                status,
                skill_path,
            }
        })
        .collect()
}

/// Discover all global skill targets under the current user's home directory.
pub fn discover_all_skill_targets(backends: &[BackendInfo]) -> Vec<SkillTargetInfo> {
    match home_dir() {
        Some(home) => discover_skill_targets_in(&home, backends),
        None => Vec::new(),
    }
}

/// Install or update the embedded `SKILL.md` to `path`, creating parent folders as needed.
pub fn install_skill_to(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create skill directory: {}", parent.display()))?;
    }
    std::fs::write(path, EMBEDDED_SKILL_MD)
        .with_context(|| format!("Failed to write skill file: {}", path.display()))?;
    Ok(())
}

/// Remove `SKILL.md` at `path` and clean up an empty parent `freemux` directory.
pub fn remove_skill_at(path: &Path) -> Result<bool> {
    if !path.is_file() {
        return Ok(false);
    }
    std::fs::remove_file(path)
        .with_context(|| format!("Failed to remove skill file: {}", path.display()))?;
    if let Some(parent) = path.parent()
        && let Ok(mut rd) = std::fs::read_dir(parent)
        && rd.next().is_none()
    {
        let _ = std::fs::remove_dir(parent);
    }
    Ok(true)
}

/// Return the project-local `.agents/skills/freemux/SKILL.md` path for a repository.
pub fn project_skill_path(project_dir: &Path) -> PathBuf {
    project_dir
        .join(".agents")
        .join("skills")
        .join(SKILL_NAME)
        .join("SKILL.md")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_backends() -> Vec<BackendInfo> {
        BackendKind::all()
            .iter()
            .map(|&backend| BackendInfo {
                backend,
                available: false,
                program: None,
                prefix_args: Vec::new(),
                resolution_kind: None,
                capabilities: backend.capabilities(),
                quota: None,
            })
            .collect()
    }

    #[test]
    fn discovers_installs_detects_outdated_and_removes_skills() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::create_dir_all(home.join(".config").join("opencode")).unwrap();

        let mut backends = empty_backends();
        backends
            .iter_mut()
            .find(|b| b.backend == BackendKind::Kilo)
            .unwrap()
            .available = true;

        let targets = discover_skill_targets_in(home, &backends);
        let claude = targets
            .iter()
            .find(|t| t.target == SkillTargetKind::Claude)
            .unwrap();
        let kilo = targets
            .iter()
            .find(|t| t.target == SkillTargetKind::Kilo)
            .unwrap();
        let codex = targets
            .iter()
            .find(|t| t.target == SkillTargetKind::Codex)
            .unwrap();
        assert!(claude.detected);
        assert!(kilo.detected);
        assert!(!codex.detected);
        assert_eq!(claude.status, SkillInstallStatus::NotInstalled);

        install_skill_to(&claude.skill_path).unwrap();
        assert_eq!(
            status_for_path(&claude.skill_path),
            SkillInstallStatus::Installed
        );

        // CRLF variant still counts as up-to-date.
        let crlf = EMBEDDED_SKILL_MD
            .replace("\r\n", "\n")
            .replace('\n', "\r\n");
        std::fs::write(&claude.skill_path, crlf).unwrap();
        assert_eq!(
            status_for_path(&claude.skill_path),
            SkillInstallStatus::Installed
        );

        // Divergent file is reported as outdated until reinstalled.
        std::fs::write(&claude.skill_path, "# stale\n").unwrap();
        assert_eq!(
            status_for_path(&claude.skill_path),
            SkillInstallStatus::Outdated
        );

        assert!(remove_skill_at(&claude.skill_path).unwrap());
        assert_eq!(
            status_for_path(&claude.skill_path),
            SkillInstallStatus::NotInstalled
        );
        assert!(!remove_skill_at(&claude.skill_path).unwrap());
    }

    #[test]
    fn parses_skill_target_aliases() {
        assert_eq!(
            SkillTargetKind::from_str("agy").unwrap(),
            SkillTargetKind::Antigravity
        );
        assert_eq!(
            SkillTargetKind::from_str("claude-code").unwrap(),
            SkillTargetKind::Claude
        );
        assert_eq!(
            SkillTargetKind::from_str("dsh").unwrap(),
            SkillTargetKind::Deepseek
        );
        assert_eq!(
            SkillTargetKind::from_str(".agents").unwrap(),
            SkillTargetKind::SharedAgents
        );
        assert!(SkillTargetKind::from_str("unknown").is_err());

        let proj = project_skill_path(Path::new("E:/demo"));
        assert!(
            proj.ends_with(
                Path::new(".agents")
                    .join("skills")
                    .join("freemux")
                    .join("SKILL.md")
            )
        );
    }
}
