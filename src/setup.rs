//! One-command host IDE setup (`freemux setup <target>`).
//!
//! Safely configures `freemux serve` inside Antigravity, Claude Desktop,
//! Claude Code, or Cursor MCP configs (with backup + JSON preservation),
//! installs or updates the embedded `SKILL.md` where supported, and checks
//! `git` worktree and worker CLI readiness without making network calls.

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::str::FromStr;

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::backends::detect_all_backends;
use crate::config::{home_dir, strip_verbatim_prefix};
use crate::skills::{
    SkillInstallStatus, SkillTargetKind, install_skill_to, remove_skill_at, status_for_path,
};

/// Supported Manager IDEs configured by `freemux setup`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum SetupTarget {
    Antigravity,
    ClaudeDesktop,
    ClaudeCode,
    Cursor,
}

impl SetupTarget {
    pub fn id(self) -> &'static str {
        match self {
            SetupTarget::Antigravity => "antigravity",
            SetupTarget::ClaudeDesktop => "claude-desktop",
            SetupTarget::ClaudeCode => "claude-code",
            SetupTarget::Cursor => "cursor",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SetupTarget::Antigravity => "Antigravity",
            SetupTarget::ClaudeDesktop => "Claude Desktop",
            SetupTarget::ClaudeCode => "Claude Code",
            SetupTarget::Cursor => "Cursor",
        }
    }

    pub fn skill_target(self) -> Option<SkillTargetKind> {
        match self {
            SetupTarget::Antigravity => Some(SkillTargetKind::Antigravity),
            SetupTarget::ClaudeDesktop => None,
            SetupTarget::ClaudeCode => Some(SkillTargetKind::Claude),
            SetupTarget::Cursor => Some(SkillTargetKind::SharedAgents),
        }
    }

    pub fn uses_stdio_type_field(self) -> bool {
        matches!(self, SetupTarget::ClaudeCode)
    }

    /// Resolve the default MCP JSON config path for a given home / env triplet.
    pub fn resolve_mcp_path(
        self,
        home: &Path,
        appdata: Option<&Path>,
        xdg_config: Option<&Path>,
    ) -> PathBuf {
        let _ = (appdata, xdg_config);
        match self {
            SetupTarget::Antigravity => {
                let primary = home.join(".gemini").join("config").join("mcp_config.json");
                let legacy = home
                    .join(".gemini")
                    .join("antigravity")
                    .join("mcp_config.json");
                if !primary.is_file() && legacy.is_file() {
                    legacy
                } else {
                    primary
                }
            }
            SetupTarget::ClaudeDesktop => {
                #[cfg(windows)]
                {
                    appdata
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| home.join("AppData").join("Roaming"))
                        .join("Claude")
                        .join("claude_desktop_config.json")
                }
                #[cfg(target_os = "macos")]
                {
                    home.join("Library")
                        .join("Application Support")
                        .join("Claude")
                        .join("claude_desktop_config.json")
                }
                #[cfg(all(unix, not(target_os = "macos")))]
                {
                    xdg_config
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| home.join(".config"))
                        .join("Claude")
                        .join("claude_desktop_config.json")
                }
            }
            SetupTarget::ClaudeCode => home.join(".claude.json"),
            SetupTarget::Cursor => home.join(".cursor").join("mcp.json"),
        }
    }

    pub fn default_mcp_path(self) -> Result<PathBuf> {
        let home = home_dir().ok_or_else(|| {
            anyhow!("Could not determine user home directory; pass --mcp-path explicitly.")
        })?;
        let appdata = std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let xdg = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        Ok(self.resolve_mcp_path(&home, appdata.as_deref(), xdg.as_deref()))
    }
}

impl FromStr for SetupTarget {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "antigravity" | "agy" => Ok(SetupTarget::Antigravity),
            "claude-desktop" | "claude_desktop" | "desktop" => Ok(SetupTarget::ClaudeDesktop),
            "claude-code" | "claude_code" | "claude" => Ok(SetupTarget::ClaudeCode),
            "cursor" => Ok(SetupTarget::Cursor),
            other => Err(format!(
                "Unknown setup target '{other}'. Valid targets: antigravity, claude-desktop, claude-code, cursor"
            )),
        }
    }
}

impl fmt::Display for SetupTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id())
    }
}

/// Inputs controlling `run_setup`.
#[derive(Debug, Clone)]
pub struct SetupOptions {
    pub target: SetupTarget,
    pub exe_path: PathBuf,
    pub config_path: Option<PathBuf>,
    pub mcp_path_override: Option<PathBuf>,
    pub home_override: Option<PathBuf>,
    pub install_skill: bool,
    pub remove: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct McpSetupOutcome {
    pub path: PathBuf,
    pub action: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_entry: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SkillSetupOutcome {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    pub action: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct SetupReport {
    pub target: SetupTarget,
    pub label: &'static str,
    pub dry_run: bool,
    pub remove: bool,
    pub mcp: McpSetupOutcome,
    pub skill: SkillSetupOutcome,
    pub git_worktree_ready: bool,
    pub backends_ready: usize,
    pub backends_total: usize,
    pub ready_backends: Vec<String>,
}

pub fn run_setup(opts: SetupOptions) -> Result<SetupReport> {
    let mcp_path = match &opts.mcp_path_override {
        Some(p) => strip_verbatim_prefix(p.clone()),
        None => match &opts.home_override {
            Some(home) => opts.target.resolve_mcp_path(home, None, None),
            None => opts.target.default_mcp_path()?,
        },
    };

    let config_path = opts
        .config_path
        .as_ref()
        .map(|p| strip_verbatim_prefix(std::fs::canonicalize(p).unwrap_or_else(|_| p.clone())));

    let mcp = apply_mcp_config(
        opts.target,
        &mcp_path,
        &opts.exe_path,
        config_path.as_deref(),
        opts.remove,
        opts.dry_run,
    )?;

    let skill_home = match &opts.home_override {
        Some(h) => Some(h.clone()),
        None => home_dir(),
    };
    let skill = apply_skill(
        opts.target,
        skill_home.as_deref(),
        opts.install_skill,
        opts.remove,
        opts.dry_run,
    )?;

    let git_worktree_ready = std::process::Command::new("git")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());

    let backends = detect_all_backends();
    let backends_total = backends.len();
    let ready_backends: Vec<String> = backends
        .into_iter()
        .filter(|b| b.available)
        .map(|b| b.backend.to_string())
        .collect();
    let backends_ready = ready_backends.len();

    Ok(SetupReport {
        target: opts.target,
        label: opts.target.label(),
        dry_run: opts.dry_run,
        remove: opts.remove,
        mcp,
        skill,
        git_worktree_ready,
        backends_ready,
        backends_total,
        ready_backends,
    })
}

fn build_server_entry(target: SetupTarget, exe_path: &Path, config_path: Option<&Path>) -> Value {
    let clean_exe = strip_verbatim_prefix(exe_path.to_path_buf())
        .to_string_lossy()
        .into_owned();
    let mut args = vec!["serve".to_string()];
    if let Some(cfg) = config_path {
        args.push("--config".to_string());
        args.push(
            strip_verbatim_prefix(cfg.to_path_buf())
                .to_string_lossy()
                .into_owned(),
        );
    }

    let mut entry = Map::new();
    if target.uses_stdio_type_field() {
        entry.insert("type".to_string(), Value::String("stdio".to_string()));
    }
    entry.insert("command".to_string(), Value::String(clean_exe));
    entry.insert(
        "args".to_string(),
        Value::Array(args.into_iter().map(Value::String).collect()),
    );
    Value::Object(entry)
}

fn backup_if_needed(path: &Path) -> Result<Option<PathBuf>> {
    if !path.is_file() {
        return Ok(None);
    }
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".freemux-backup");
    let backup = path.with_file_name(name);
    if backup.exists() {
        return Ok(Some(backup));
    }
    std::fs::copy(path, &backup).with_context(|| {
        format!(
            "Failed to create backup {} before updating {}",
            backup.display(),
            path.display()
        )
    })?;
    Ok(Some(backup))
}

fn write_json_atomic(path: &Path, root: &Value) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).with_context(|| {
            format!(
                "Failed to create parent directory for MCP config: {}",
                parent.display()
            )
        })?;
    }
    let formatted = format!(
        "{}\n",
        serde_json::to_string_pretty(root).context("Failed to serialize MCP config JSON")?
    );
    std::fs::write(path, formatted)
        .with_context(|| format!("Failed to write MCP config: {}", path.display()))
}

fn apply_mcp_config(
    target: SetupTarget,
    path: &Path,
    exe_path: &Path,
    config_path: Option<&Path>,
    remove: bool,
    dry_run: bool,
) -> Result<McpSetupOutcome> {
    let file_exists = path.is_file();
    if !file_exists && remove {
        return Ok(McpSetupOutcome {
            path: path.to_path_buf(),
            action: "not_found",
            backup_path: None,
            server_entry: None,
        });
    }

    let mut root = if file_exists {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read existing MCP config: {}", path.display()))?;
        if raw.trim().is_empty() {
            json!({})
        } else {
            let parsed: Value = serde_json::from_str(&raw).with_context(|| {
                format!(
                    "Existing MCP config {} is not valid JSON; leaving file untouched.",
                    path.display()
                )
            })?;
            if !parsed.is_object() {
                bail!(
                    "Existing MCP config {} must have a JSON object root; leaving file untouched.",
                    path.display()
                );
            }
            parsed
        }
    } else {
        json!({})
    };

    if remove {
        let has_entry = root
            .get("mcpServers")
            .and_then(Value::as_object)
            .is_some_and(|servers| servers.contains_key("freemux"));
        if !has_entry {
            return Ok(McpSetupOutcome {
                path: path.to_path_buf(),
                action: "not_found",
                backup_path: None,
                server_entry: None,
            });
        }
        if dry_run {
            return Ok(McpSetupOutcome {
                path: path.to_path_buf(),
                action: "would_remove",
                backup_path: None,
                server_entry: None,
            });
        }

        let backup_path = backup_if_needed(path)?;
        if let Some(servers) = root.get_mut("mcpServers").and_then(Value::as_object_mut) {
            servers.remove("freemux");
        }
        write_json_atomic(path, &root)?;
        return Ok(McpSetupOutcome {
            path: path.to_path_buf(),
            action: "removed",
            backup_path,
            server_entry: None,
        });
    }

    let desired = build_server_entry(target, exe_path, config_path);
    let root_obj = root
        .as_object_mut()
        .ok_or_else(|| anyhow!("MCP config root must be a JSON object."))?;
    let servers_val = root_obj
        .entry("mcpServers".to_string())
        .or_insert_with(|| json!({}));
    let Some(servers) = servers_val.as_object_mut() else {
        bail!(
            "Existing MCP config {} has a non-object 'mcpServers' field; leaving file untouched.",
            path.display()
        );
    };

    let existed = match servers.get("freemux") {
        Some(prev) if prev == &desired => {
            return Ok(McpSetupOutcome {
                path: path.to_path_buf(),
                action: "unchanged",
                backup_path: None,
                server_entry: Some(desired),
            });
        }
        Some(_) => true,
        None => false,
    };

    if dry_run {
        return Ok(McpSetupOutcome {
            path: path.to_path_buf(),
            action: if existed {
                "would_update"
            } else {
                "would_configure"
            },
            backup_path: None,
            server_entry: Some(desired),
        });
    }

    let backup_path = backup_if_needed(path)?;
    servers.insert("freemux".to_string(), desired.clone());
    write_json_atomic(path, &root)?;

    Ok(McpSetupOutcome {
        path: path.to_path_buf(),
        action: if existed { "updated" } else { "configured" },
        backup_path,
        server_entry: Some(desired),
    })
}

fn apply_skill(
    target: SetupTarget,
    home: Option<&Path>,
    install_skill: bool,
    remove: bool,
    dry_run: bool,
) -> Result<SkillSetupOutcome> {
    if !install_skill {
        return Ok(SkillSetupOutcome {
            path: None,
            action: "skipped",
        });
    }
    let Some(kind) = target.skill_target() else {
        return Ok(SkillSetupOutcome {
            path: None,
            action: "unsupported",
        });
    };
    let home = home.ok_or_else(|| {
        anyhow!("Could not determine user home directory for skill installation; pass --no-skill to skip.")
    })?;
    let skill_path = kind.skill_path(home);

    if remove {
        if !skill_path.exists() {
            return Ok(SkillSetupOutcome {
                path: Some(skill_path),
                action: "not_found",
            });
        }
        if dry_run {
            return Ok(SkillSetupOutcome {
                path: Some(skill_path),
                action: "would_remove",
            });
        }
        let removed = remove_skill_at(&skill_path)?;
        return Ok(SkillSetupOutcome {
            path: Some(skill_path),
            action: if removed { "removed" } else { "not_found" },
        });
    }

    match status_for_path(&skill_path) {
        SkillInstallStatus::Installed => Ok(SkillSetupOutcome {
            path: Some(skill_path),
            action: "unchanged",
        }),
        SkillInstallStatus::Outdated => {
            if !dry_run {
                install_skill_to(&skill_path)?;
            }
            Ok(SkillSetupOutcome {
                path: Some(skill_path),
                action: if dry_run { "would_update" } else { "updated" },
            })
        }
        SkillInstallStatus::NotInstalled => {
            if !dry_run {
                install_skill_to(&skill_path)?;
            }
            Ok(SkillSetupOutcome {
                path: Some(skill_path),
                action: if dry_run {
                    "would_install"
                } else {
                    "installed"
                },
            })
        }
    }
}

/// Format a concise ASCII terminal summary for `freemux setup`.
pub fn format_human_report(report: &SetupReport) -> String {
    let mut lines = Vec::new();
    let mode_tag = if report.dry_run { "[dry-run] " } else { "" };

    let mcp_badge = match report.mcp.action {
        "configured" | "updated" | "unchanged" | "removed" => "[ok]",
        "would_configure" | "would_update" | "would_remove" => "[dry-run]",
        _ => "[--]",
    };
    lines.push(format!(
        "{mcp_badge} {mode_tag}MCP ({}) {} -> {}",
        report.label,
        report.mcp.action,
        report.mcp.path.display()
    ));
    if let Some(backup) = &report.mcp.backup_path {
        lines.push(format!("     backup: {}", backup.display()));
    }

    let skill_badge = match report.skill.action {
        "installed" | "updated" | "unchanged" | "removed" => "[ok]",
        "would_install" | "would_update" | "would_remove" => "[dry-run]",
        _ => "[--]",
    };
    match &report.skill.path {
        Some(p) => lines.push(format!(
            "{skill_badge} {mode_tag}Skill {} -> {}",
            report.skill.action,
            p.display()
        )),
        None => lines.push(format!("{skill_badge} Skill {}", report.skill.action)),
    }

    let git_badge = if report.git_worktree_ready {
        "[ok]"
    } else {
        "[--]"
    };
    lines.push(format!(
        "{git_badge} Git worktree support {}",
        if report.git_worktree_ready {
            "ready"
        } else {
            "missing (`git` not found on PATH)"
        }
    ));

    let backend_badge = if report.backends_ready > 0 {
        "[ok]"
    } else {
        "[--]"
    };
    let list = if report.ready_backends.is_empty() {
        "none".to_string()
    } else {
        report.ready_backends.join(", ")
    };
    lines.push(format!(
        "{backend_badge} Backends detected: {}/{} ({list})",
        report.backends_ready, report.backends_total
    ));

    if !report.dry_run && !report.remove {
        lines.push(format!(
            "Restart {} to pick up the freemux MCP server.",
            report.label
        ));
    }

    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_opts(
        target: SetupTarget,
        home: &Path,
        mcp_path: Option<PathBuf>,
        config_path: Option<PathBuf>,
    ) -> SetupOptions {
        SetupOptions {
            target,
            exe_path: PathBuf::from("/usr/local/bin/freemux"),
            config_path,
            mcp_path_override: mcp_path,
            home_override: Some(home.to_path_buf()),
            install_skill: true,
            remove: false,
            dry_run: false,
        }
    }

    #[test]
    fn parses_all_setup_targets_and_aliases() {
        assert_eq!(
            SetupTarget::from_str("antigravity").unwrap(),
            SetupTarget::Antigravity
        );
        assert_eq!(
            SetupTarget::from_str("agy").unwrap(),
            SetupTarget::Antigravity
        );
        assert_eq!(
            SetupTarget::from_str("claude-desktop").unwrap(),
            SetupTarget::ClaudeDesktop
        );
        assert_eq!(
            SetupTarget::from_str("desktop").unwrap(),
            SetupTarget::ClaudeDesktop
        );
        assert_eq!(
            SetupTarget::from_str("claude-code").unwrap(),
            SetupTarget::ClaudeCode
        );
        assert_eq!(
            SetupTarget::from_str("claude").unwrap(),
            SetupTarget::ClaudeCode
        );
        assert_eq!(
            SetupTarget::from_str("cursor").unwrap(),
            SetupTarget::Cursor
        );
        assert!(SetupTarget::from_str("vscode").is_err());

        assert_eq!(
            SetupTarget::Antigravity.skill_target(),
            Some(SkillTargetKind::Antigravity)
        );
        assert_eq!(SetupTarget::ClaudeDesktop.skill_target(), None);
        assert_eq!(
            SetupTarget::ClaudeCode.skill_target(),
            Some(SkillTargetKind::Claude)
        );
        assert_eq!(
            SetupTarget::Cursor.skill_target(),
            Some(SkillTargetKind::SharedAgents)
        );
    }

    #[test]
    fn creates_mcp_config_and_skill_from_scratch_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();

        // Claude Code includes `"type": "stdio"`
        let r_cc = run_setup(test_opts(SetupTarget::ClaudeCode, home, None, None)).unwrap();
        assert_eq!(r_cc.mcp.action, "configured");
        assert_eq!(r_cc.skill.action, "installed");
        assert_eq!(
            r_cc.mcp.server_entry.as_ref().unwrap()["type"],
            json!("stdio")
        );
        assert_eq!(r_cc.mcp.path, home.join(".claude.json"));

        // Second run is a no-op
        let r_cc_again = run_setup(test_opts(SetupTarget::ClaudeCode, home, None, None)).unwrap();
        assert_eq!(r_cc_again.mcp.action, "unchanged");
        assert_eq!(r_cc_again.skill.action, "unchanged");

        // Cursor omits `"type"` and installs to shared `.agents` skill directory
        let r_cur = run_setup(test_opts(SetupTarget::Cursor, home, None, None)).unwrap();
        assert_eq!(r_cur.mcp.action, "configured");
        assert_eq!(r_cur.skill.action, "installed");
        assert!(
            r_cur
                .mcp
                .server_entry
                .as_ref()
                .unwrap()
                .get("type")
                .is_none()
        );
        assert_eq!(r_cur.mcp.path, home.join(".cursor").join("mcp.json"));

        // Claude Desktop marks skill as unsupported
        let cd_mcp = home.join("claude_desktop_config.json");
        let r_cd = run_setup(test_opts(
            SetupTarget::ClaudeDesktop,
            home,
            Some(cd_mcp),
            None,
        ))
        .unwrap();
        assert_eq!(r_cd.mcp.action, "configured");
        assert_eq!(r_cd.skill.action, "unsupported");
    }

    #[test]
    fn preserves_existing_json_keys_and_creates_backup() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let mcp_path = home.join(".cursor").join("mcp.json");
        std::fs::create_dir_all(mcp_path.parent().unwrap()).unwrap();
        let original =
            r#"{"theme":"midnight","mcpServers":{"other":{"command":"npx","args":["x"]}}}"#;
        std::fs::write(&mcp_path, original).unwrap();

        let report = run_setup(test_opts(SetupTarget::Cursor, home, None, None)).unwrap();
        assert_eq!(report.mcp.action, "configured");
        let backup = report.mcp.backup_path.expect("backup path");
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), original);

        let updated: Value =
            serde_json::from_str(&std::fs::read_to_string(&mcp_path).unwrap()).unwrap();
        assert_eq!(updated["theme"], "midnight");
        assert_eq!(updated["mcpServers"]["other"]["command"], "npx");
        assert_eq!(
            updated["mcpServers"]["freemux"]["command"],
            "/usr/local/bin/freemux"
        );
        assert_eq!(updated["mcpServers"]["freemux"]["args"], json!(["serve"]));
    }

    #[test]
    fn dry_run_does_not_write_files() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let mut opts = test_opts(SetupTarget::Antigravity, home, None, None);
        opts.dry_run = true;

        let report = run_setup(opts).unwrap();
        assert_eq!(report.mcp.action, "would_configure");
        assert_eq!(report.skill.action, "would_install");
        assert!(!report.mcp.path.exists());
        assert!(!report.skill.path.unwrap().exists());
    }

    #[test]
    fn remove_deletes_only_freemux_entry_and_skill() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let mcp_path = home.join(".cursor").join("mcp.json");
        std::fs::create_dir_all(mcp_path.parent().unwrap()).unwrap();
        std::fs::write(
            &mcp_path,
            r#"{"extra":true,"mcpServers":{"keep":{"command":"keep-cli","args":[]}}}"#,
        )
        .unwrap();

        let installed = run_setup(test_opts(SetupTarget::Cursor, home, None, None)).unwrap();
        let skill_path = installed.skill.path.unwrap();
        assert!(skill_path.is_file());

        let mut rm_opts = test_opts(SetupTarget::Cursor, home, None, None);
        rm_opts.remove = true;
        let removed = run_setup(rm_opts).unwrap();
        assert_eq!(removed.mcp.action, "removed");
        assert_eq!(removed.skill.action, "removed");
        assert!(!skill_path.exists());

        let after: Value =
            serde_json::from_str(&std::fs::read_to_string(&mcp_path).unwrap()).unwrap();
        assert_eq!(after["extra"], true);
        assert_eq!(after["mcpServers"]["keep"]["command"], "keep-cli");
        assert!(after["mcpServers"].get("freemux").is_none());

        // Removing again cleanly reports `not_found`.
        let mut rm_again = test_opts(SetupTarget::Cursor, home, None, None);
        rm_again.remove = true;
        let second = run_setup(rm_again).unwrap();
        assert_eq!(second.mcp.action, "not_found");
        assert_eq!(second.skill.action, "not_found");
    }

    #[test]
    fn rejects_invalid_json_without_overwriting_and_forwards_config_arg() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let bad_path = home.join("bad.json");
        std::fs::write(&bad_path, "{ not valid json").unwrap();

        let err = run_setup(test_opts(
            SetupTarget::Cursor,
            home,
            Some(bad_path.clone()),
            None,
        ))
        .expect_err("invalid JSON should fail");
        assert!(err.to_string().contains("not valid JSON"));
        assert_eq!(
            std::fs::read_to_string(&bad_path).unwrap(),
            "{ not valid json"
        );

        let cfg_file = home.join("custom.toml");
        std::fs::write(&cfg_file, "[quota]\nenabled = false\n").unwrap();
        let good_path = home.join("good.json");
        let report = run_setup(test_opts(
            SetupTarget::Cursor,
            home,
            Some(good_path),
            Some(cfg_file.clone()),
        ))
        .unwrap();
        let args = report.mcp.server_entry.unwrap()["args"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(args.len(), 3);
        assert_eq!(args[0], "serve");
        assert_eq!(args[1], "--config");
        assert!(args[2].as_str().unwrap().ends_with("custom.toml"));
    }
}
