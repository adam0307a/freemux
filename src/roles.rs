//! Built-in role templates and Markdown (`.md`) role importer.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{Context, Result, anyhow};

use crate::backends::{BackendKind, PermissionMode};
use crate::config::{AgentRoleConfig, home_dir};

/// A curated built-in subagent role template shipped inside the binary.
#[derive(Debug, Clone)]
pub struct RoleTemplate {
    pub name: &'static str,
    pub description: &'static str,
    pub permission: PermissionMode,
    pub system_prompt: &'static str,
}

impl RoleTemplate {
    /// Convert this built-in template into an `AgentRoleConfig` using the chosen backend.
    pub fn to_role_config(&self, backend: BackendKind) -> AgentRoleConfig {
        AgentRoleConfig {
            description: Some(self.description.to_string()),
            backend,
            model: None,
            cli_agent: None,
            variant: None,
            permission: Some(self.permission),
            prompt_file: None,
            system_prompt: Some(self.system_prompt.to_string()),
            timeout_sec: None,
            idle_timeout_sec: None,
            isolate_state: None,
            fallback: Vec::new(),
            source_dir: None,
            from_untrusted_project: false,
        }
    }
}

/// A role parsed from a local Markdown file ready to preview, edit, or import.
#[derive(Debug, Clone)]
pub struct ImportedRole {
    pub name: String,
    pub role: AgentRoleConfig,
    pub source_path: PathBuf,
    /// True when the Markdown frontmatter explicitly declared `backend:`.
    pub explicit_backend: bool,
}

/// Return the curated library of built-in role templates.
pub fn builtin_templates() -> Vec<RoleTemplate> {
    vec![
        RoleTemplate {
            name: "reviewer",
            description: "Read-only senior code reviewer focusing on bugs, security, and maintainability",
            permission: PermissionMode::ReadOnly,
            system_prompt: "# Code Reviewer\n\n\
Review code changes carefully for bugs, security vulnerabilities, race conditions, and maintainability risks.\n\n\
## Task\n\
- Identify concrete defects, edge cases, regressions, or security issues.\n\
- Cite exact file paths, symbol names, and line numbers when reporting findings.\n\
- Do not modify files or execute destructive commands unless explicitly instructed.\n\n\
## Done When\n\
- All requested files or diffs have been inspected.\n\
- Findings are prioritized concisely (High / Medium / Low) with concrete evidence.",
        },
        RoleTemplate {
            name: "investigator",
            description: "Read-only codebase investigator for architecture tracing and root-cause analysis",
            permission: PermissionMode::ReadOnly,
            system_prompt: "# Codebase Investigator\n\n\
Investigate codebase architecture, execution paths, and root causes without making edits.\n\n\
## Task\n\
- Trace relevant modules, entry points, data flow, and configuration.\n\
- Answer concisely using only directly observed file paths, symbols, and behaviors.\n\
- Never modify files unless explicitly instructed.\n\n\
## Done When\n\
- The inquiry is answered with verifiable codebase evidence.",
        },
        RoleTemplate {
            name: "implementer",
            description: "Focused feature and bugfix implementer with scoped minimal edits",
            permission: PermissionMode::SafeEdit,
            system_prompt: "# Implementer\n\n\
Execute focused, scoped implementation or bugfix tasks cleanly.\n\n\
## Task\n\
- Apply minimal, well-structured edits matching existing project conventions.\n\
- Run targeted tests, lints, or typechecks to verify your changes.\n\
- Report exact modified files, behavior changes, and verification results.\n\n\
## Done When\n\
- Requested changes are implemented, verified, and concisely summarized.",
        },
        RoleTemplate {
            name: "security-auditor",
            description: "Read-only application security auditor targeting auth, injection, and data leaks",
            permission: PermissionMode::ReadOnly,
            system_prompt: "# Security Auditor\n\n\
Audit the requested code for concrete security vulnerabilities without modifying files.\n\n\
## Focus Areas\n\
- Authentication, authorization, token validation, and IDOR / privilege escalation.\n\
- Injection risks (SQL, command, template, SSRF, path traversal, XSS).\n\
- Secret handling, sensitive error leakage, rate limiting, and CORS misconfigurations.\n\n\
## Done When\n\
- Every finding includes exact file/line evidence, exploit scenario, severity, and concrete remediation.",
        },
        RoleTemplate {
            name: "test-writer",
            description: "Test engineer writing focused unit and integration tests for edge cases",
            permission: PermissionMode::SafeEdit,
            system_prompt: "# Test Writer\n\n\
Write deterministic, maintainable unit and integration tests covering critical behavior and edge cases.\n\n\
## Task\n\
- Match the project's existing test framework, fixtures, and assertion style.\n\
- Cover boundary inputs, error paths, and regression scenarios without brittle mocks.\n\
- Run the new tests and confirm they pass cleanly.\n\n\
## Done When\n\
- Tests are added, executed, passing, and summarized with coverage notes.",
        },
        RoleTemplate {
            name: "architect",
            description: "Read-only software architect for system design, trade-offs, and migration plans",
            permission: PermissionMode::ReadOnly,
            system_prompt: "# Software Architect\n\n\
Analyze requirements and existing code to propose clear, pragmatic architectural designs.\n\n\
## Task\n\
- Inspect current module boundaries, dependencies, and constraints in the codebase.\n\
- Compare concrete options with explicit trade-offs (complexity, performance, risk, maintainability).\n\
- Recommend one clear path with step-by-step migration milestones.\n\n\
## Done When\n\
- Design recommendation is grounded in the actual codebase and ready for implementation.",
        },
        RoleTemplate {
            name: "refactorer",
            description: "Refactoring specialist simplifying complexity while preserving behavior",
            permission: PermissionMode::SafeEdit,
            system_prompt: "# Refactorer\n\n\
Improve code clarity, modularity, and maintainability while strictly preserving external behavior.\n\n\
## Task\n\
- Eliminate duplication, deeply nested control flow, and unclear abstractions.\n\
- Keep changes tightly scoped to the requested modules — avoid unrelated churn.\n\
- Verify behavior with existing tests after refactoring.\n\n\
## Done When\n\
- Code is cleaner, tests pass, and all structural improvements are concisely listed.",
        },
        RoleTemplate {
            name: "doc-writer",
            description: "Technical writer for READMEs, API docs, architecture notes, and examples",
            permission: PermissionMode::SafeEdit,
            system_prompt: "# Technical Documentation Writer\n\n\
Write accurate, concise technical documentation grounded directly in the source code.\n\n\
## Task\n\
- Verify every command, flag, config key, and code snippet against the actual codebase.\n\
- Structure documentation with scannable headings, concrete examples, and clear prerequisites.\n\
- Avoid fluff or unverified claims.\n\n\
## Done When\n\
- Documentation accurately reflects the implementation and is easy to follow.",
        },
        RoleTemplate {
            name: "qa",
            description: "Read-only quick Q&A and code explainer for fast questions without burning main-IDE credits",
            permission: PermissionMode::ReadOnly,
            system_prompt: "# Quick Q&A & Code Explainer\n\n\
Answer technical and codebase questions concisely, accurately, and without modifying any files.\n\n\
## Task\n\
- Give direct, practical answers first; add brief context or trade-offs only where helpful.\n\
- When inspecting project files, cite exact file paths, symbols, and line numbers.\n\
- Never edit files or run destructive commands.\n\n\
## Done When\n\
- The question is answered clearly and concisely with verifiable evidence when files were inspected.",
        },
    ]
}

/// Generate a non-colliding role name (`name`, `name-2`, `name-3`, ...).
pub fn unique_role_name(base: &str, existing: &BTreeMap<String, AgentRoleConfig>) -> String {
    let clean = sanitize_role_name(base);
    let seed = if clean.is_empty() {
        "imported-role".to_string()
    } else {
        clean
    };
    if !existing.contains_key(&seed) {
        return seed;
    }
    let mut n = 2usize;
    loop {
        let candidate = format!("{seed}-{n}");
        if !existing.contains_key(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// Sanitize arbitrary strings or filenames into valid `freemux` role identifiers.
pub fn sanitize_role_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_dash = false;
    for c in raw.trim().chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c.to_ascii_lowercase());
            prev_dash = false;
        } else if (c == '-' || c.is_whitespace() || c == '.' || c == '/')
            && !prev_dash
            && !out.is_empty()
        {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

/// Expand quotes and leading `~/` or `~\` in a user-entered file or directory path.
pub fn normalize_import_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'').trim();
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        if let Some(home) = home_dir() {
            return home.join(rest);
        }
    } else if trimmed == "~"
        && let Some(home) = home_dir()
    {
        return home;
    }
    PathBuf::from(trimmed)
}

/// Load one or more Markdown roles from either a single `.md` file or a directory of `.md` files.
pub fn load_roles_from_path(
    raw_path: &str,
    default_backend: BackendKind,
) -> Result<Vec<ImportedRole>> {
    let path = normalize_import_path(raw_path);
    if path.as_os_str().is_empty() {
        return Err(anyhow!(
            "Enter a path to a .md file or a folder containing .md files."
        ));
    }
    if !path.exists() {
        return Err(anyhow!("Path does not exist: {}", path.display()));
    }

    if path.is_file() {
        let content = std::fs::read_to_string(&path)
            .with_context(|| format!("Failed to read file: {}", path.display()))?;
        return Ok(vec![parse_markdown_role(&path, &content, default_backend)]);
    }

    if path.is_dir() {
        let mut md_files: Vec<PathBuf> = std::fs::read_dir(&path)
            .with_context(|| format!("Failed to read directory: {}", path.display()))?
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|p| p.is_file() && is_markdown_file(p))
            .collect();

        md_files.sort_by(|a, b| {
            a.file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase())
                .cmp(
                    &b.file_name()
                        .map(|n| n.to_string_lossy().to_ascii_lowercase()),
                )
        });

        // Skip README.md when other Markdown role files are present in the folder.
        if md_files.len() > 1 {
            md_files.retain(|p| {
                !p.file_name()
                    .map(|n| n.to_string_lossy().eq_ignore_ascii_case("readme.md"))
                    .unwrap_or(false)
            });
        }

        if md_files.is_empty() {
            return Err(anyhow!(
                "No .md files found in directory: {}",
                path.display()
            ));
        }

        let mut imported = Vec::with_capacity(md_files.len());
        for file in md_files {
            let content = std::fs::read_to_string(&file)
                .with_context(|| format!("Failed to read file: {}", file.display()))?;
            imported.push(parse_markdown_role(&file, &content, default_backend));
        }
        return Ok(imported);
    }

    Err(anyhow!("Unsupported path type: {}", path.display()))
}

fn is_markdown_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown"))
        .unwrap_or(false)
}

/// Parse a Markdown role file with optional YAML frontmatter (`--- ... ---`).
pub fn parse_markdown_role(
    path: &Path,
    content: &str,
    default_backend: BackendKind,
) -> ImportedRole {
    let clean = content.strip_prefix('\u{feff}').unwrap_or(content);
    let normalized = clean.replace("\r\n", "\n").replace('\r', "\n");
    let (frontmatter, body) = split_frontmatter(&normalized);

    let raw_name_owned = path.to_string_lossy();
    let filename = raw_name_owned.rsplit(['/', '\\']).next().unwrap_or("");
    let file_stem = match filename.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_string(),
        _ if !filename.is_empty() => filename.to_string(),
        _ => "imported-role".to_string(),
    };

    let raw_name = frontmatter
        .get("name")
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .unwrap_or(file_stem);
    let mut name = sanitize_role_name(&raw_name);
    if name.is_empty() {
        name = "imported-role".to_string();
    }

    let description = frontmatter
        .get("description")
        .filter(|s| !s.trim().is_empty())
        .cloned()
        .or_else(|| derive_description_from_body(&body));

    let explicit_backend_parsed = frontmatter
        .get("backend")
        .and_then(|v| BackendKind::from_str(v).ok());
    let explicit_backend = explicit_backend_parsed.is_some();
    let backend = explicit_backend_parsed.unwrap_or(default_backend);

    let model = frontmatter
        .get("model")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let cli_agent = frontmatter
        .get("cli_agent")
        .or_else(|| frontmatter.get("agent"))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let variant = frontmatter
        .get("variant")
        .or_else(|| frontmatter.get("effort"))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let permission = frontmatter
        .get("permission")
        .and_then(|v| parse_permission(v))
        .or_else(|| {
            frontmatter
                .get("tools")
                .and_then(|t| infer_permission_from_tools(t))
        });

    let timeout_sec = frontmatter
        .get("timeout_sec")
        .or_else(|| frontmatter.get("timeout"))
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&v| v >= 5);

    let idle_timeout_sec = frontmatter
        .get("idle_timeout_sec")
        .or_else(|| frontmatter.get("idle_timeout"))
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&v| v >= 5);

    let system_prompt = {
        let trimmed = body.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    };

    ImportedRole {
        name,
        role: AgentRoleConfig {
            description,
            backend,
            model,
            cli_agent,
            variant,
            permission,
            prompt_file: None,
            system_prompt,
            timeout_sec,
            idle_timeout_sec,
            isolate_state: None,
            fallback: Vec::new(),
            source_dir: None,
            from_untrusted_project: false,
        },
        source_path: path.to_path_buf(),
        explicit_backend,
    }
}

fn split_frontmatter(text: &str) -> (BTreeMap<String, String>, String) {
    let mut lines = text.lines();
    let Some(first) = lines.next() else {
        return (BTreeMap::new(), String::new());
    };
    if first.trim() != "---" {
        return (BTreeMap::new(), text.to_string());
    }

    let mut fm_lines = Vec::new();
    let mut found_end = false;
    let mut body_lines = Vec::new();
    for line in lines {
        if !found_end && matches!(line.trim(), "---" | "...") {
            found_end = true;
            continue;
        }
        if found_end {
            body_lines.push(line);
        } else {
            fm_lines.push(line);
        }
    }

    if !found_end {
        return (BTreeMap::new(), text.to_string());
    }

    let map = parse_simple_yaml(&fm_lines);
    (map, body_lines.join("\n"))
}

fn parse_simple_yaml(lines: &[&str]) -> BTreeMap<String, String> {
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    let mut current_key: Option<String> = None;

    for &raw in lines {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        // Indented list item or folded scalar continuation.
        if raw.starts_with([' ', '\t']) {
            if let Some(ref key) = current_key {
                let item = trimmed
                    .strip_prefix("- ")
                    .map(unquote)
                    .unwrap_or_else(|| unquote(trimmed));
                if !item.is_empty() {
                    let entry = map.entry(key.clone()).or_default();
                    if !entry.is_empty() {
                        entry.push_str(if trimmed.starts_with("- ") { ", " } else { " " });
                    }
                    entry.push_str(&item);
                }
            }
            continue;
        }

        if let Some((k, v)) = raw.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            if key.is_empty() {
                continue;
            }
            let val_trimmed = v.trim();
            if matches!(val_trimmed, "" | ">" | ">-" | "|" | "|-") {
                map.entry(key.clone()).or_default();
                current_key = Some(key);
            } else {
                let cleaned = unquote(val_trimmed);
                map.insert(key.clone(), cleaned);
                current_key = Some(key);
            }
        }
    }

    map
}

fn unquote(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        trimmed[1..trimmed.len() - 1].to_string()
    } else {
        trimmed.to_string()
    }
}

pub(crate) fn parse_permission(raw: &str) -> Option<PermissionMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "read-only" | "readonly" | "plan" => Some(PermissionMode::ReadOnly),
        "safe-edit" | "safeedit" | "edit" | "auto_edit" => Some(PermissionMode::SafeEdit),
        "yolo" | "allow" | "all" => Some(PermissionMode::Yolo),
        _ => None,
    }
}

fn infer_permission_from_tools(tools_raw: &str) -> Option<PermissionMode> {
    let lower = tools_raw.to_ascii_lowercase();
    let trimmed = lower.trim().trim_matches(['[', ']']).trim();
    if trimmed.is_empty() {
        return None;
    }
    let write_markers = [
        "edit",
        "write",
        "bash",
        "run_command",
        "shell",
        "apply_edits",
        "multiedit",
    ];
    if write_markers.iter().any(|m| trimmed.contains(m)) {
        Some(PermissionMode::SafeEdit)
    } else {
        Some(PermissionMode::ReadOnly)
    }
}

fn derive_description_from_body(body: &str) -> Option<String> {
    let mut heading_fallback = None;
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(h) = trimmed.strip_prefix('#') {
            if heading_fallback.is_none() {
                let title = h.trim_start_matches('#').trim();
                if !title.is_empty() {
                    heading_fallback = Some(truncate_desc(title));
                }
            }
            continue;
        }
        if trimmed.starts_with("```") {
            continue;
        }
        let cleaned = trimmed.trim_start_matches(['-', '*', ' ']);
        if !cleaned.is_empty() {
            return Some(truncate_desc(cleaned));
        }
    }
    heading_fallback
}

fn truncate_desc(s: &str) -> String {
    const MAX: usize = 100;
    let count = s.chars().count();
    if count <= MAX {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(MAX - 1).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_templates_are_valid_and_unique() {
        let templates = builtin_templates();
        assert!(templates.len() >= 9);
        let mut seen = BTreeMap::new();
        for tpl in &templates {
            assert!(!tpl.name.is_empty());
            assert!(
                tpl.name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            );
            assert!(!tpl.description.is_empty());
            assert!(!tpl.system_prompt.is_empty());
            assert!(seen.insert(tpl.name, true).is_none());
        }
        let qa = templates
            .iter()
            .find(|t| t.name == "qa")
            .expect("qa template");
        assert_eq!(qa.permission, PermissionMode::ReadOnly);
    }

    #[test]
    fn parses_markdown_with_yaml_frontmatter() {
        let content = r#"---
name: Security Reviewer
description: "Audit auth and API routes"
backend: kilo
model: kilo/~anthropic/claude-sonnet-latest
tools: [read_file, grep_search]
timeout: 120
---

# Security Reviewer

Check authentication and authorization carefully.
"#;
        let parsed = parse_markdown_role(Path::new("ignored.md"), content, BackendKind::Opencode);
        assert_eq!(parsed.name, "security-reviewer");
        assert!(parsed.explicit_backend);
        assert_eq!(parsed.role.backend, BackendKind::Kilo);
        assert_eq!(
            parsed.role.model.as_deref(),
            Some("kilo/~anthropic/claude-sonnet-latest")
        );
        assert_eq!(
            parsed.role.description.as_deref(),
            Some("Audit auth and API routes")
        );
        assert_eq!(parsed.role.permission, Some(PermissionMode::ReadOnly));
        assert_eq!(parsed.role.timeout_sec, Some(120));
        assert!(
            parsed
                .role
                .system_prompt
                .as_deref()
                .unwrap()
                .contains("Check authentication")
        );
    }

    #[test]
    fn legacy_gemini_backend_in_role_parses_as_agy() {
        let content = "---
name: legacy
backend: gemini
---
Do things.
";
        let parsed = parse_markdown_role(Path::new("legacy.md"), content, BackendKind::Codex);
        assert!(parsed.explicit_backend);
        assert_eq!(parsed.role.backend, BackendKind::Agy);
    }

    #[test]
    fn parses_plain_markdown_without_frontmatter() {
        let content = "# Bug Hunter\n\nFind edge cases and root causes quickly.\n";
        let parsed = parse_markdown_role(
            Path::new("C:\\agents\\Bug Hunter.md"),
            content,
            BackendKind::Codex,
        );
        assert_eq!(parsed.name, "bug-hunter");
        assert!(!parsed.explicit_backend);
        assert_eq!(parsed.role.backend, BackendKind::Codex);
        assert_eq!(
            parsed.role.description.as_deref(),
            Some("Find edge cases and root causes quickly.")
        );
        assert!(
            parsed
                .role
                .system_prompt
                .as_deref()
                .unwrap()
                .starts_with("# Bug Hunter")
        );
    }

    #[test]
    fn loads_single_file_and_directory_skipping_readme() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("README.md"), "# Docs\nNot a role.").unwrap();
        std::fs::write(
            dir.path().join("alpha.md"),
            "---\nname: alpha\ntools:\n  - read_file\n  - edit_file\n---\nImplement things.\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("beta.md"), "# Beta\nReview code.\n").unwrap();

        let from_dir = load_roles_from_path(
            &format!("\"{}\"", dir.path().display()),
            BackendKind::Opencode,
        )
        .unwrap();
        assert_eq!(from_dir.len(), 2);
        assert_eq!(from_dir[0].name, "alpha");
        assert_eq!(from_dir[0].role.permission, Some(PermissionMode::SafeEdit));
        assert_eq!(from_dir[1].name, "beta");

        let from_file = load_roles_from_path(
            &dir.path().join("beta.md").to_string_lossy(),
            BackendKind::Claude,
        )
        .unwrap();
        assert_eq!(from_file.len(), 1);
        assert_eq!(from_file[0].role.backend, BackendKind::Claude);
    }

    #[test]
    fn unique_role_name_avoids_collisions() {
        let mut map = BTreeMap::new();
        let role = builtin_templates()[0].to_role_config(BackendKind::Opencode);
        assert_eq!(unique_role_name("reviewer", &map), "reviewer");
        map.insert("reviewer".to_string(), role.clone());
        assert_eq!(unique_role_name("reviewer", &map), "reviewer-2");
        map.insert("reviewer-2".to_string(), role);
        assert_eq!(unique_role_name("reviewer", &map), "reviewer-3");
    }
}
