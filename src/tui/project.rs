//! Which project a session belongs to, derived from the folder it ran in.

/// A session's folder, reduced to what identifies its project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    /// Equal for every spelling of the same folder; empty when the folder is unknown.
    pub key: String,
    /// Folder name shown in the list.
    pub name: String,
    /// The folder with `/` separators, used to tell same-named folders apart.
    pub path: String,
}

impl Project {
    /// `parent/name`, for two projects whose folders have the same name.
    pub fn qualified_name(&self) -> String {
        let mut parts = self.path.rsplit('/');
        match (parts.next(), parts.next()) {
            (Some(name), Some(parent)) if !parent.is_empty() => format!("{parent}/{name}"),
            _ => self.name.clone(),
        }
    }
}

pub fn project_of(cwd: Option<&str>) -> Project {
    let raw = cwd.map(str::trim).unwrap_or_default();
    let mut path = raw.strip_prefix(r"\\?\").unwrap_or(raw).replace('\\', "/");
    // A Claude Code worktree is a copy of the repository it sits in.
    if let Some(at) = path.find("/.claude/worktrees/") {
        path.truncate(at);
    }
    while path.len() > 1 && path.ends_with('/') {
        path.pop();
    }
    if path.is_empty() {
        let name = "No project".to_string();
        return Project {
            key: String::new(),
            name,
            path,
        };
    }
    // freemux deletes its own worktrees after the run, so their folder names say nothing.
    let own_worktree =
        |part: &str| part.starts_with("freemux-wt-") || part.starts_with("agentmux-wt-");
    if path.split('/').any(own_worktree) {
        let name = "freemux worktrees".to_string();
        return Project {
            key: name.clone(),
            name,
            path: String::new(),
        };
    }
    // Windows paths ignore case.
    let windows = path.as_bytes().get(1) == Some(&b':');
    let key = if windows {
        path.to_lowercase()
    } else {
        path.clone()
    };
    let name = match path.rsplit('/').next() {
        Some(name) if !name.is_empty() => name.to_string(),
        _ => path.clone(),
    };
    Project { key, name, path }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_is_named_after_its_folder() {
        for cwd in [
            "E:\\work\\shop",
            "E:/work/shop/",
            "\\\\?\\E:\\work\\shop",
            "/home/me/shop",
        ] {
            assert_eq!(project_of(Some(cwd)).name, "shop", "{cwd}");
        }
    }

    #[test]
    fn claude_worktrees_and_other_spellings_are_the_same_project() {
        let repo = project_of(Some("E:\\agentmux"));
        for cwd in [
            "e:/agentmux/",
            "E:\\agentmux\\.claude\\worktrees\\brave-fox",
        ] {
            assert_eq!(project_of(Some(cwd)).key, repo.key, "{cwd}");
        }
        assert_ne!(project_of(Some("E:\\shop")).key, repo.key);
        // Unix paths are case-sensitive.
        assert_ne!(
            project_of(Some("/w/App")).key,
            project_of(Some("/w/app")).key
        );
    }

    #[test]
    fn freemux_temporary_worktrees_share_one_group() {
        let a = project_of(Some("C:\\Temp\\freemux-wt-0a1b2c3d4e"));
        let b = project_of(Some("C:\\Temp\\freemux-wt-ffffffffff\\src"));
        assert_eq!(a, b);
        assert_eq!(a.name, "freemux worktrees");
        // The name the tool had before it was renamed.
        assert_eq!(project_of(Some("/tmp/agentmux-wt-4a4e74a4a2")), a);
    }

    #[test]
    fn a_session_without_a_folder_has_no_project() {
        for cwd in [None, Some(""), Some("  ")] {
            let project = project_of(cwd);
            assert_eq!(
                (project.key.as_str(), project.name.as_str()),
                ("", "No project")
            );
        }
    }
}
