use std::path::{Path, PathBuf};

use crate::backends::{BackendKind, PermissionMode};
use crate::config::AppConfig;

pub(super) fn validate_mcp_permission(
    cfg: &AppConfig,
    backend: BackendKind,
    permission: PermissionMode,
    context: &str,
) -> std::result::Result<(), String> {
    if permission > cfg.mcp.max_permission {
        return Err(format!(
            "{context}: permission '{permission}' exceeds [mcp] max_permission '{}' in freemux.toml.",
            cfg.mcp.max_permission
        ));
    }
    if permission == PermissionMode::SafeEdit
        && cfg.mcp.max_permission < PermissionMode::Yolo
        && backend.capabilities().safe_edit_allows_shell
    {
        return Err(format!(
            "{context}: backend '{backend}' grants shell access in 'safe-edit' mode, which requires [mcp] max_permission = \"yolo\" in freemux.toml (use 'read-only' or a non-shell safe-edit backend)."
        ));
    }
    Ok(())
}

pub(super) fn validate_mcp_verify(
    cfg: &AppConfig,
    caller_verify: Option<&str>,
    context: &str,
) -> std::result::Result<(), String> {
    if !cfg.mcp.allow_verify && caller_verify.is_some_and(|cmd| !cmd.trim().is_empty()) {
        return Err(format!(
            "{context}: custom 'verify' commands are disabled by [mcp] allow_verify = false in freemux.toml."
        ));
    }
    Ok(())
}

pub(super) fn expand_tilde(raw: &Path) -> PathBuf {
    let s = raw.to_string_lossy();
    if s == "~" {
        return crate::config::home_dir().unwrap_or_else(|| raw.to_path_buf());
    }
    if let Some(rest) = s.strip_prefix("~/").or_else(|| s.strip_prefix("~\\"))
        && let Some(home) = crate::config::home_dir()
    {
        return home.join(rest);
    }
    raw.to_path_buf()
}

fn canonicalize_existing(path: &Path) -> std::result::Result<PathBuf, String> {
    std::fs::canonicalize(path)
        .map(crate::config::strip_verbatim_prefix)
        .map_err(|e| format!("Failed to resolve path '{}': {e}", path.display()))
}

fn resolve_path_for_policy(path: &Path) -> std::result::Result<PathBuf, String> {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return Ok(crate::config::strip_verbatim_prefix(canon));
    }
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = path;
    loop {
        if std::fs::symlink_metadata(cur).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(format!(
                "Path '{}' contains a dangling or unresolvable symlink.",
                path.display()
            ));
        }
        let Some(comp) = cur.components().next_back() else {
            return Err(format!(
                "Failed to resolve path '{}': no existing ancestor directory.",
                path.display()
            ));
        };
        match comp {
            std::path::Component::Normal(seg) => tail.push(seg.to_os_string()),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                return Err(format!(
                    "Path '{}' uses '..' across a non-existent directory.",
                    path.display()
                ));
            }
            std::path::Component::RootDir | std::path::Component::Prefix(_) => {
                return Err(format!(
                    "Failed to resolve path '{}': root directory does not exist.",
                    path.display()
                ));
            }
        }
        let Some(parent) = cur.parent() else {
            return Err(format!(
                "Failed to resolve path '{}': no existing ancestor directory.",
                path.display()
            ));
        };
        if parent.as_os_str().is_empty() {
            return Err(format!(
                "Failed to resolve path '{}': no existing ancestor directory.",
                path.display()
            ));
        }
        if let Ok(canon) = std::fs::canonicalize(parent) {
            let mut resolved = crate::config::strip_verbatim_prefix(canon);
            for seg in tail.into_iter().rev() {
                resolved.push(seg);
            }
            return Ok(resolved);
        }
        cur = parent;
    }
}

fn is_within_allowed_roots(canon_target: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| {
        let expanded = expand_tilde(root);
        std::fs::canonicalize(expanded)
            .map(crate::config::strip_verbatim_prefix)
            .is_ok_and(|canon_root| canon_target.starts_with(&canon_root))
    })
}

pub(super) fn validate_mcp_cwd(
    cfg: &AppConfig,
    cwd: &Path,
    context: &str,
) -> std::result::Result<(), String> {
    if cfg.mcp.allowed_roots.is_empty() {
        return Ok(());
    }
    let canon_cwd = canonicalize_existing(cwd)?;
    if !is_within_allowed_roots(&canon_cwd, &cfg.mcp.allowed_roots) {
        return Err(format!(
            "{context}: working directory '{}' is outside [mcp] allowed_roots in freemux.toml.",
            cwd.display()
        ));
    }
    Ok(())
}

/// Guard for `apply_worktree` and `discard_worktree`: `applies` is true for the one that writes
/// to the user's checkout.
pub(super) fn validate_mcp_worktree_action(
    cfg: &AppConfig,
    applies: bool,
    context: &str,
) -> std::result::Result<(), String> {
    if cfg.mcp.max_permission < PermissionMode::SafeEdit {
        return Err(format!(
            "{context}: changes files, which exceeds [mcp] max_permission '{}' in freemux.toml.",
            cfg.mcp.max_permission
        ));
    }
    if applies && cfg.mcp.require_worktree {
        return Err(format!(
            "{context}: [mcp] require_worktree = true in freemux.toml keeps MCP calls out of the working tree. The user can run `freemux worktree apply <id>` instead."
        ));
    }
    Ok(())
}

pub(super) fn validate_mcp_backend(
    cfg: &AppConfig,
    backend: BackendKind,
    context: &str,
) -> std::result::Result<(), String> {
    if !cfg.mcp.allowed_backends.is_empty() && !cfg.mcp.allowed_backends.contains(&backend) {
        return Err(format!(
            "{context}: backend '{backend}' is not in [mcp] allowed_backends in freemux.toml."
        ));
    }
    Ok(())
}

pub(super) fn validate_mcp_worktree(
    cfg: &AppConfig,
    permission: PermissionMode,
    worktree: bool,
    context: &str,
) -> std::result::Result<(), String> {
    if cfg.mcp.require_worktree && permission != PermissionMode::ReadOnly && !worktree {
        return Err(format!(
            "{context}: non-read-only permission '{permission}' requires worktree: true when [mcp] require_worktree = true in freemux.toml."
        ));
    }
    Ok(())
}

pub(super) fn validate_mcp_files(
    cfg: &AppConfig,
    cwd: &Path,
    files: &[String],
    context: &str,
) -> std::result::Result<(), String> {
    for file in files {
        let expanded = expand_tilde(Path::new(file));
        if cfg.mcp.block_sensitive_files
            && (crate::sessions::is_sensitive_file_path(file)
                || crate::sessions::is_sensitive_file_path(&expanded.to_string_lossy()))
        {
            return Err(format!(
                "{context}: attaching sensitive file '{file}' is blocked by [mcp] block_sensitive_files = true in freemux.toml."
            ));
        }
        let joined = if expanded.is_absolute() {
            expanded
        } else {
            cwd.join(&expanded)
        };
        match resolve_path_for_policy(&joined) {
            Ok(resolved) => {
                if cfg.mcp.block_sensitive_files
                    && crate::sessions::is_sensitive_file_path(&resolved.to_string_lossy())
                {
                    return Err(format!(
                        "{context}: attaching sensitive file '{file}' (resolves to '{}') is blocked by [mcp] block_sensitive_files = true in freemux.toml.",
                        resolved.display()
                    ));
                }
                if !cfg.mcp.allowed_roots.is_empty()
                    && !is_within_allowed_roots(&resolved, &cfg.mcp.allowed_roots)
                {
                    return Err(format!(
                        "{context}: attached file '{file}' resolves outside [mcp] allowed_roots in freemux.toml."
                    ));
                }
            }
            Err(reason) if !cfg.mcp.allowed_roots.is_empty() => {
                return Err(format!(
                    "{context}: attached file '{file}' rejected: {reason}"
                ));
            }
            Err(_) => {}
        }
    }
    Ok(())
}
