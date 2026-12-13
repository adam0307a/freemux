#[cfg(any(windows, test))]
use std::path::Component;
use std::path::{Path, PathBuf};

use serde::Serialize;

/// Describes how a CLI executable was resolved from `PATH`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum ResolutionKind {
    DirectBinary,
    WindowsCmdNativeExe,
    WindowsCmdNodeScript,
    WindowsCmdFallback,
}

/// Resolved command ready for direct `tokio::process::Command` execution without a shell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResolvedCommand {
    pub program: PathBuf,
    pub prefix_args: Vec<String>,
    pub resolution_kind: ResolutionKind,
}

/// Search `PATH` for the first matching CLI candidate and unwrap Windows `.cmd` shims.
pub fn resolve_cli(binary_names: &[&str]) -> Option<ResolvedCommand> {
    let path_var = std::env::var_os("PATH")?;
    let dirs: Vec<PathBuf> = std::env::split_paths(&path_var).collect();

    for name in binary_names {
        for dir in &dirs {
            if let Some(found) = resolve_in_dir(name, dir, &dirs) {
                return Some(found);
            }
        }
    }
    None
}

#[cfg(windows)]
fn resolve_in_dir(name: &str, dir: &Path, all_dirs: &[PathBuf]) -> Option<ResolvedCommand> {
    let exe_candidate = dir.join(format!("{name}.exe"));
    if exe_candidate.is_file() {
        return Some(ResolvedCommand {
            program: exe_candidate,
            prefix_args: Vec::new(),
            resolution_kind: ResolutionKind::DirectBinary,
        });
    }

    let cmd_candidate = dir.join(format!("{name}.cmd"));
    if cmd_candidate.is_file() {
        if let Ok(content) = std::fs::read_to_string(&cmd_candidate) {
            return Some(parse_windows_cmd_shim(
                &content,
                dir,
                &cmd_candidate,
                |p| p.is_file(),
                || find_node_exe(dir, all_dirs),
            ));
        }
        return Some(ResolvedCommand {
            program: PathBuf::from("cmd.exe"),
            prefix_args: vec![
                "/C".to_string(),
                cmd_candidate.to_string_lossy().into_owned(),
            ],
            resolution_kind: ResolutionKind::WindowsCmdFallback,
        });
    }

    None
}

#[cfg(not(windows))]
fn resolve_in_dir(name: &str, dir: &Path, _all_dirs: &[PathBuf]) -> Option<ResolvedCommand> {
    use std::os::unix::fs::PermissionsExt;
    let candidate = dir.join(name);
    if candidate.is_file()
        && let Ok(meta) = std::fs::metadata(&candidate)
        && meta.permissions().mode() & 0o111 != 0
    {
        return Some(ResolvedCommand {
            program: candidate,
            prefix_args: Vec::new(),
            resolution_kind: ResolutionKind::DirectBinary,
        });
    }
    None
}

#[cfg(windows)]
fn find_node_exe(cmd_dir: &Path, all_dirs: &[PathBuf]) -> Option<PathBuf> {
    let sibling = cmd_dir.join("node.exe");
    if sibling.is_file() {
        return Some(sibling);
    }
    for dir in all_dirs {
        let candidate = dir.join("node.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Pure, testable parser for Windows `.cmd` npm shims (`opencode.cmd`, `kilo.cmd`, `gemini.cmd`).
#[cfg(any(windows, test))]
pub fn parse_windows_cmd_shim(
    content: &str,
    cmd_dir: &Path,
    cmd_path: &Path,
    file_exists: impl Fn(&Path) -> bool,
    node_resolver: impl Fn() -> Option<PathBuf>,
) -> ResolvedCommand {
    let tokens = extract_quoted_tokens(content);

    // Pattern 1: npm Node shim invoking `"%_prog%" "<script>"`
    if let Some(prog_idx) = tokens
        .iter()
        .position(|t| t.eq_ignore_ascii_case("%_prog%"))
        && let Some(raw_script) = tokens.get(prog_idx + 1)
    {
        let expanded = expand_dp0(raw_script, cmd_dir);
        let script_path = normalize_path(&expanded);
        if let Some(node_exe) = node_resolver() {
            return ResolvedCommand {
                program: node_exe,
                prefix_args: vec![script_path.to_string_lossy().into_owned()],
                resolution_kind: ResolutionKind::WindowsCmdNodeScript,
            };
        }
    }

    // Pattern 2: native .exe wrapper shim such as `"%dp0%\node_modules\opencode-ai\bin\opencode.exe" %*`
    // or Desktop Electron CLI shim such as `"%~dp0..\..\..\..\DeepSeek Harness.exe" --expose-internals "%~dp0..\..\..\app.asar\...\cli.js" %*`
    for (idx, token) in tokens.iter().enumerate() {
        let has_dp0 = contains_ascii_ignore_case(token, "%dp0%")
            || contains_ascii_ignore_case(token, "%~dp0");
        if has_dp0 && ends_with_ascii_ignore_case(token, ".exe") {
            let expanded = expand_dp0(token, cmd_dir);
            let exe_path = normalize_path(&expanded);
            if !ends_with_ascii_ignore_case(&exe_path.to_string_lossy(), "node.exe")
                && file_exists(&exe_path)
            {
                let mut prefix_args = Vec::new();
                if contains_ascii_ignore_case(content, "--expose-internals")
                    && let Some(raw_script) = tokens.get(idx + 1)
                {
                    let script_path = normalize_path(&expand_dp0(raw_script, cmd_dir));
                    prefix_args.push("--expose-internals".to_string());
                    prefix_args.push(script_path.to_string_lossy().into_owned());
                }
                return ResolvedCommand {
                    program: exe_path,
                    prefix_args,
                    resolution_kind: ResolutionKind::WindowsCmdNativeExe,
                };
            }
        }
    }

    ResolvedCommand {
        program: PathBuf::from("cmd.exe"),
        prefix_args: vec!["/C".to_string(), cmd_path.to_string_lossy().into_owned()],
        resolution_kind: ResolutionKind::WindowsCmdFallback,
    }
}

#[cfg(any(windows, test))]
fn extract_quoted_tokens(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = input;
    while let Some(start) = rest.find('"') {
        let after_start = &rest[start + 1..];
        if let Some(end) = after_start.find('"') {
            out.push(after_start[..end].to_string());
            rest = &after_start[end + 1..];
        } else {
            break;
        }
    }
    out
}

#[cfg(any(windows, test))]
fn expand_dp0(raw: &str, cmd_dir: &Path) -> PathBuf {
    let dir_str = cmd_dir.to_string_lossy();
    let dir_clean = dir_str.trim_end_matches(['\\', '/']);
    let with_slash = format!("{dir_clean}\\");
    let replaced = replace_ascii_ignore_case(raw, "%~dp0", &with_slash);
    let replaced = replace_ascii_ignore_case(&replaced, "%dp0%", dir_clean);
    let unified = replaced.replace('\\', "/");
    let mut path = PathBuf::new();
    for part in unified.split('/') {
        if !part.is_empty() {
            path.push(part);
        }
    }
    // Preserve Windows drive prefix or Unix leading slash
    if unified.starts_with('/') {
        PathBuf::from(format!("/{path_str}", path_str = path.to_string_lossy()))
    } else if unified.len() >= 2 && unified.as_bytes()[1] == b':' {
        let mut rebuilt = PathBuf::new();
        let mut parts = unified.split('/');
        if let Some(drive) = parts.next() {
            rebuilt.push(format!("{drive}\\"));
        }
        for p in parts.filter(|s| !s.is_empty()) {
            rebuilt.push(p);
        }
        rebuilt
    } else {
        path
    }
}

#[cfg(any(windows, test))]
fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(any(windows, test))]
fn contains_ascii_ignore_case(haystack: &str, needle: &str) -> bool {
    let h = haystack.to_ascii_lowercase();
    let n = needle.to_ascii_lowercase();
    h.contains(&n)
}

#[cfg(any(windows, test))]
fn ends_with_ascii_ignore_case(haystack: &str, suffix: &str) -> bool {
    haystack.len() >= suffix.len()
        && haystack[haystack.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
}

#[cfg(any(windows, test))]
fn replace_ascii_ignore_case(input: &str, pattern: &str, replacement: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let pat_lower = pattern.to_ascii_lowercase();
    let mut result = String::with_capacity(input.len());
    let mut idx = 0;
    while let Some(pos) = lower[idx..].find(&pat_lower) {
        result.push_str(&input[idx..idx + pos]);
        result.push_str(replacement);
        idx += pos + pattern.len();
    }
    result.push_str(&input[idx..]);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unwraps_opencode_native_exe_shim() {
        let shim = r#"@ECHO off
GOTO start
:find_dp0
SET dp0=%~dp0
EXIT /b
:start
SETLOCAL
CALL :find_dp0
"%dp0%\node_modules\opencode-ai\bin\opencode.exe"   %*
"#;
        let cmd_dir = Path::new("C:\\Users\\test\\AppData\\Roaming\\npm");
        let cmd_path = cmd_dir.join("opencode.cmd");
        let resolved = parse_windows_cmd_shim(shim, cmd_dir, &cmd_path, |_| true, || None);

        assert_eq!(
            resolved.resolution_kind,
            ResolutionKind::WindowsCmdNativeExe
        );
        assert!(resolved.prefix_args.is_empty());
        assert!(
            resolved
                .program
                .to_string_lossy()
                .ends_with("opencode-ai\\bin\\opencode.exe")
                || resolved
                    .program
                    .to_string_lossy()
                    .ends_with("opencode-ai/bin/opencode.exe")
        );
    }

    #[test]
    fn unwraps_kilo_node_shim() {
        let shim = r#"@ECHO off
IF EXIST "%dp0%\node.exe" (
  SET "_prog=%dp0%\node.exe"
) ELSE (
  SET "_prog=node"
)
endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%_prog%"  "%dp0%\node_modules\@kilocode\cli\bin\kilo" %*
"#;
        let cmd_dir = Path::new("C:\\Users\\test\\AppData\\Roaming\\npm");
        let cmd_path = cmd_dir.join("kilo.cmd");
        let resolved = parse_windows_cmd_shim(
            shim,
            cmd_dir,
            &cmd_path,
            |_| false,
            || Some(PathBuf::from("C:\\Program Files\\nodejs\\node.exe")),
        );

        assert_eq!(
            resolved.resolution_kind,
            ResolutionKind::WindowsCmdNodeScript
        );
        assert_eq!(
            resolved.program,
            PathBuf::from("C:\\Program Files\\nodejs\\node.exe")
        );
        assert_eq!(resolved.prefix_args.len(), 1);
        assert!(resolved.prefix_args[0].contains("@kilocode"));
    }

    #[test]
    fn unwraps_gemini_node_shim() {
        let shim = r#"@ECHO off
endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%_prog%"  "%dp0%\node_modules\@google\gemini-cli\bundle\gemini.js" %*
"#;
        let cmd_dir = Path::new("C:\\Users\\test\\AppData\\Roaming\\npm");
        let cmd_path = cmd_dir.join("gemini.cmd");
        let resolved = parse_windows_cmd_shim(
            shim,
            cmd_dir,
            &cmd_path,
            |_| false,
            || Some(PathBuf::from("C:\\Program Files\\nodejs\\node.exe")),
        );

        assert_eq!(
            resolved.resolution_kind,
            ResolutionKind::WindowsCmdNodeScript
        );
        assert!(resolved.prefix_args[0].contains("gemini.js"));
    }

    #[test]
    fn unwraps_cline_node_shim() {
        let shim = r#"@ECHO off
endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & "%_prog%"  "%dp0%\node_modules\cline\bin\cline" %*
"#;
        let cmd_dir = Path::new("C:\\Users\\test\\AppData\\Roaming\\npm");
        let cmd_path = cmd_dir.join("cline.cmd");
        let resolved = parse_windows_cmd_shim(
            shim,
            cmd_dir,
            &cmd_path,
            |_| false,
            || Some(PathBuf::from("C:\\Program Files\\nodejs\\node.exe")),
        );

        assert_eq!(
            resolved.resolution_kind,
            ResolutionKind::WindowsCmdNodeScript
        );
        assert!(resolved.prefix_args[0].contains("cline"));
    }

    #[test]
    fn unwraps_dsh_desktop_electron_shim() {
        let shim = r#"@echo off
setlocal DisableDelayedExpansion
set "ELECTRON_RUN_AS_NODE=1"
"%~dp0..\..\..\..\DeepSeek Harness.exe" --expose-internals "%~dp0..\..\..\app.asar\dsh\node_modules\@deepseek-ai\dsh-desktop-host\lib\cli.js" %*
exit /b %errorlevel%
"#;
        let cmd_dir = Path::new("E:\\dsh\\resources\\runtime\\cli\\bin");
        let cmd_path = cmd_dir.join("dsh.cmd");
        let resolved = parse_windows_cmd_shim(shim, cmd_dir, &cmd_path, |_| true, || None);

        assert_eq!(
            resolved.resolution_kind,
            ResolutionKind::WindowsCmdNativeExe
        );
        assert!(
            resolved
                .program
                .to_string_lossy()
                .ends_with("DeepSeek Harness.exe")
        );
        assert_eq!(resolved.prefix_args.len(), 2);
        assert_eq!(resolved.prefix_args[0], "--expose-internals");
        assert!(resolved.prefix_args[1].contains("cli.js"));
    }

    #[test]
    fn falls_back_to_cmd_for_unknown_batch_script() {
        let shim = "@echo off\npython something.py %*\n";
        let cmd_dir = Path::new("C:\\tools");
        let cmd_path = cmd_dir.join("custom.cmd");
        let resolved = parse_windows_cmd_shim(shim, cmd_dir, &cmd_path, |_| false, || None);

        assert_eq!(resolved.resolution_kind, ResolutionKind::WindowsCmdFallback);
        assert_eq!(resolved.program, PathBuf::from("cmd.exe"));
        assert_eq!(resolved.prefix_args[0], "/C");
    }
}
