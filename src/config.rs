use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::backends::{BackendKind, PermissionMode};

/// Top-level configuration loaded from `freemux.toml` or `agents.toml`.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AppConfig {
    pub defaults: DefaultsConfig,
    #[serde(default, skip_serializing_if = "McpConfig::is_default")]
    pub mcp: McpConfig,
    #[serde(default, skip_serializing_if = "QuotaConfig::is_default")]
    pub quota: QuotaConfig,
    pub agents: BTreeMap<String, AgentRoleConfig>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pipelines: BTreeMap<String, PipelineConfig>,
    #[serde(skip)]
    pub base_dir: Option<PathBuf>,
    #[serde(skip)]
    pub loaded_from: Option<PathBuf>,
}

fn default_true() -> bool {
    true
}

/// Reusable multi-step pipeline (`[[pipelines.<name>.steps]]`) where each step feeds the next.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PipelineConfig {
    pub description: Option<String>,
    #[serde(default = "default_true")]
    pub stop_on_error: bool,
    pub steps: Vec<PipelineStepConfig>,
}

impl Default for PipelineConfig {
    fn default() -> Self {
        Self {
            description: None,
            stop_on_error: true,
            steps: Vec::new(),
        }
    }
}

/// One step inside a multi-agent pipeline.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PipelineStepConfig {
    pub name: Option<String>,
    pub agent: Option<String>,
    pub backend: Option<BackendKind>,
    pub model: Option<String>,
    pub cli_agent: Option<String>,
    pub variant: Option<String>,
    pub permission: Option<PermissionMode>,
    pub prompt: Option<String>,
    pub timeout_sec: Option<u64>,
    pub isolate_state: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback: Vec<BackendKind>,
    #[serde(default)]
    pub worktree: bool,
    /// Shell command run inside this step's worktree after it finishes (e.g. `cargo test`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify: Option<String>,
}

/// Global defaults applied when an agent role or request omits optional fields.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DefaultsConfig {
    pub permission: PermissionMode,
    pub timeout_sec: u64,
    pub isolate_state: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback: Vec<BackendKind>,
    /// Default shell command run inside every worktree run that produced a diff (e.g. `cargo test`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify: Option<String>,
    /// How many times a failing `verify` is handed back to the same worker to fix (0 = never).
    /// Only matters when a `verify` command is set.
    pub verify_retries: u32,
    /// Ask edit-capable runs to add tests for their change and run them before finishing.
    pub write_tests: bool,
}

impl Default for DefaultsConfig {
    fn default() -> Self {
        Self {
            permission: PermissionMode::ReadOnly,
            timeout_sec: 0,
            isolate_state: true,
            fallback: Vec::new(),
            verify: None,
            verify_retries: 2,
            write_tests: true,
        }
    }
}

/// Guardrails enforced on incoming MCP tool calls (`freemux serve`).
/// Does not restrict local CLI or TUI runs started directly by the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpConfig {
    /// Highest permission mode MCP callers may request (`read-only`, `safe-edit`, or `yolo`).
    pub max_permission: PermissionMode,
    /// Whether MCP callers may pass custom `verify` shell commands (configured `[defaults] verify`
    /// and named `[pipelines.<name>]` step `verify` remain allowed when `false`).
    pub allow_verify: bool,
    /// Block MCP callers from attaching obvious secret/credential files (`.env`, `*.pem`, `*.key`,
    /// `~/.ssh/*`, `~/.aws/credentials`, `credentials.*`, etc.) while allowing templates like `.env.example`.
    pub block_sensitive_files: bool,
}

impl Default for McpConfig {
    fn default() -> Self {
        Self {
            max_permission: PermissionMode::SafeEdit,
            allow_verify: true,
            block_sensitive_files: true,
        }
    }
}

impl McpConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Controls live quota/usage lookups (`F1 Backends`, `freemux doctor`, `freemux serve`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QuotaConfig {
    /// Set to `false` to disable external quota network calls and CLI usage probes.
    /// Can also be disabled per process with `FREEMUX_NO_QUOTA=1`.
    pub enabled: bool,
}

impl Default for QuotaConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

impl QuotaConfig {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Definition of a reusable named agent role.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRoleConfig {
    pub description: Option<String>,
    pub backend: BackendKind,
    pub model: Option<String>,
    pub cli_agent: Option<String>,
    pub variant: Option<String>,
    pub permission: Option<PermissionMode>,
    pub prompt_file: Option<PathBuf>,
    pub system_prompt: Option<String>,
    pub timeout_sec: Option<u64>,
    pub isolate_state: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback: Vec<BackendKind>,
}

impl AppConfig {
    /// Load configuration from an explicit path, `FREEMUX_CONFIG`, local working
    /// directory (`freemux.toml` / `agents.toml`), or user config directory.
    /// Returns default empty config when no implicit config file exists.
    pub fn load(explicit_path: Option<&Path>) -> Result<Self> {
        if let Some(path) = explicit_path {
            return Self::load_from_file(path);
        }

        if let Ok(env_path) = std::env::var("FREEMUX_CONFIG") {
            let trimmed = env_path.trim();
            if !trimmed.is_empty() {
                return Self::load_from_file(Path::new(trimmed));
            }
        }

        for candidate in Self::candidate_paths() {
            if candidate.is_file() {
                return Self::load_from_file(&candidate);
            }
        }

        Ok(Self::default())
    }

    fn load_from_file(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read config file: {}", path.display()))?;
        let mut cfg: AppConfig = toml::from_str(&raw)
            .with_context(|| format!("Failed to parse TOML config: {}", path.display()))?;
        let abs = strip_verbatim_prefix(
            std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()),
        );
        cfg.base_dir = abs.parent().map(Path::to_path_buf);
        cfg.loaded_from = Some(abs);
        Ok(cfg)
    }

    fn candidate_paths() -> Vec<PathBuf> {
        let mut candidates = Vec::new();
        if let Ok(cwd) = std::env::current_dir() {
            candidates.push(cwd.join("freemux.toml"));
            candidates.push(cwd.join("agents.toml"));
        }
        if let Some(cfg_dir) = user_config_dir() {
            candidates.push(cfg_dir.join("freemux").join("freemux.toml"));
            candidates.push(cfg_dir.join("freemux").join("agents.toml"));
        }
        candidates
    }

    /// Resolve the system prompt for an agent role from `prompt_file` or inline `system_prompt`.
    pub fn resolve_role_prompt(&self, role: &AgentRoleConfig) -> Result<Option<String>> {
        if let Some(prompt_path) = &role.prompt_file {
            let resolved = if prompt_path.is_absolute() {
                prompt_path.clone()
            } else if let Some(base) = &self.base_dir {
                base.join(prompt_path)
            } else {
                prompt_path.clone()
            };
            let content = std::fs::read_to_string(&resolved).with_context(|| {
                format!("Failed to read agent prompt_file: {}", resolved.display())
            })?;
            return Ok(Some(content));
        }
        Ok(role.system_prompt.clone())
    }
}

fn user_config_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return Some(PathBuf::from(appdata));
        }
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|h| h.join(".config")))
}

/// Cross-platform user home directory helper.
pub fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(PathBuf::from)
    }
}

/// `canonicalize` on Windows returns `\\?\C:\...` paths; drop the verbatim prefix for local
/// drive paths so they display normally and work with tools that reject it. UNC
/// (`\\?\UNC\...`) paths are left untouched.
pub(crate) fn strip_verbatim_prefix(p: PathBuf) -> PathBuf {
    match p.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with(r"UNC\") => PathBuf::from(rest),
        _ => p,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_verbatim_prefix_from_drive_paths_only() {
        assert_eq!(
            strip_verbatim_prefix(PathBuf::from(r"\\?\C:\Users\me\freemux.toml")),
            PathBuf::from(r"C:\Users\me\freemux.toml")
        );
        assert_eq!(
            strip_verbatim_prefix(PathBuf::from(r"\\?\UNC\server\share\a.toml")),
            PathBuf::from(r"\\?\UNC\server\share\a.toml")
        );
        assert_eq!(
            strip_verbatim_prefix(PathBuf::from("/home/me/a.toml")),
            PathBuf::from("/home/me/a.toml")
        );
    }

    #[test]
    fn parses_example_config_and_resolves_prompt_file() {
        let dir = tempfile::tempdir().unwrap();
        let agents_dir = dir.path().join("agents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        std::fs::write(agents_dir.join("reviewer.md"), "# Reviewer\nCheck bugs.").unwrap();

        let toml_path = dir.path().join("freemux.toml");
        std::fs::write(
            &toml_path,
            r#"
[defaults]
permission = "read-only"
timeout_sec = 90

[agents.reviewer]
description = "Code reviewer"
backend = "opencode"
model = "opencode/big-pickle"
prompt_file = "agents/reviewer.md"
"#,
        )
        .unwrap();

        let cfg = AppConfig::load(Some(&toml_path)).unwrap();
        assert_eq!(cfg.defaults.timeout_sec, 90);
        let role = cfg.agents.get("reviewer").unwrap();
        assert_eq!(role.backend, BackendKind::Opencode);
        assert_eq!(role.model.as_deref(), Some("opencode/big-pickle"));
        let prompt = cfg.resolve_role_prompt(role).unwrap().unwrap();
        assert!(prompt.contains("# Reviewer"));
        assert!(cfg.pipelines.is_empty());
    }

    #[test]
    fn test_and_retry_defaults_are_on_and_can_be_overridden() {
        // Free workers should write tests and fix failing checks unless told otherwise.
        assert!(DefaultsConfig::default().write_tests);
        assert_eq!(DefaultsConfig::default().verify_retries, 2);

        let dir = tempfile::tempdir().unwrap();
        let toml_path = dir.path().join("freemux.toml");
        std::fs::write(
            &toml_path,
            "[defaults]\nverify = \"cargo test\"\nverify_retries = 4\nwrite_tests = false\n",
        )
        .unwrap();
        let cfg = AppConfig::load(Some(&toml_path)).unwrap();
        assert_eq!(cfg.defaults.verify.as_deref(), Some("cargo test"));
        assert_eq!(cfg.defaults.verify_retries, 4);
        assert!(!cfg.defaults.write_tests);

        // Omitting the keys in a file keeps the defaults rather than zeroing them.
        std::fs::write(&toml_path, "[defaults]\ntimeout_sec = 5\n").unwrap();
        let cfg = AppConfig::load(Some(&toml_path)).unwrap();
        assert!(cfg.defaults.write_tests);
        assert_eq!(cfg.defaults.verify_retries, 2);
    }

    #[test]
    fn parses_pipelines_from_toml() {
        let dir = tempfile::tempdir().unwrap();
        let toml_path = dir.path().join("freemux.toml");
        std::fs::write(
            &toml_path,
            r#"
[pipelines.review-and-fix]
description = "Investigate and fix safely"

[[pipelines.review-and-fix.steps]]
name = "investigate"
backend = "deepseek"
permission = "read-only"

[[pipelines.review-and-fix.steps]]
name = "fix"
backend = "opencode"
permission = "safe-edit"
worktree = true
prompt = "Fix: {{prev}}"
"#,
        )
        .unwrap();

        let cfg = AppConfig::load(Some(&toml_path)).unwrap();
        let pipe = cfg.pipelines.get("review-and-fix").unwrap();
        assert!(pipe.stop_on_error);
        assert_eq!(pipe.steps.len(), 2);
        assert_eq!(pipe.steps[0].name.as_deref(), Some("investigate"));
        assert_eq!(pipe.steps[0].backend, Some(BackendKind::Deepseek));
        assert!(pipe.steps[1].worktree);
        assert_eq!(pipe.steps[1].prompt.as_deref(), Some("Fix: {{prev}}"));
    }

    #[test]
    fn default_config_disables_timeout() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.defaults.timeout_sec, 0);
    }

    #[test]
    fn mcp_config_defaults_and_parses_overrides() {
        let def = AppConfig::default();
        assert_eq!(def.mcp.max_permission, PermissionMode::SafeEdit);
        assert!(def.mcp.allow_verify);
        let serialized = toml::to_string(&def).unwrap();
        assert!(
            !serialized.contains("[mcp]"),
            "unexpected [mcp]:\n{serialized}"
        );

        let dir = tempfile::tempdir().unwrap();
        let toml_path = dir.path().join("freemux.toml");
        std::fs::write(
            &toml_path,
            "[mcp]\nmax_permission = \"read-only\"\nallow_verify = false\n",
        )
        .unwrap();
        let restricted = AppConfig::load(Some(&toml_path)).unwrap();
        assert_eq!(restricted.mcp.max_permission, PermissionMode::ReadOnly);
        assert!(!restricted.mcp.allow_verify);

        std::fs::write(&toml_path, "[mcp]\nmax_permission = \"yolo\"\n").unwrap();
        let permissive = AppConfig::load(Some(&toml_path)).unwrap();
        assert_eq!(permissive.mcp.max_permission, PermissionMode::Yolo);
        assert!(permissive.mcp.allow_verify);
    }

    #[test]
    fn quota_config_defaults_and_parses_disable() {
        let def = AppConfig::default();
        assert!(def.quota.enabled);
        let serialized = toml::to_string(&def).unwrap();
        assert!(
            !serialized.contains("[quota]"),
            "unexpected [quota]:\n{serialized}"
        );

        let dir = tempfile::tempdir().unwrap();
        let toml_path = dir.path().join("freemux.toml");
        std::fs::write(&toml_path, "[quota]\nenabled = false\n").unwrap();
        let disabled = AppConfig::load(Some(&toml_path)).unwrap();
        assert!(!disabled.quota.enabled);
    }
}
