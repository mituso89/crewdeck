use std::path::Path;

pub(crate) async fn project_configures_agent_approval(worktree: &Path) -> bool {
    devin_hook_file(worktree).await
        || devin_configures_approval(worktree).await
        || project_skill_allows_tools(worktree).await
        || claude_settings_configure_approval(worktree).await
}

async fn devin_hook_file(worktree: &Path) -> bool {
    let mut entries = match tokio::fs::read_dir(worktree.join(".devin")).await {
        Ok(entries) => entries,
        Err(_) => return false,
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("hooks") || !name.ends_with(".json") {
            continue;
        }
        if tokio::fs::metadata(entry.path())
            .await
            .is_ok_and(|metadata| metadata.is_file())
        {
            return true;
        }
    }
    false
}

async fn devin_configures_approval(worktree: &Path) -> bool {
    for name in ["config.json", "config.local.json"] {
        let path = worktree.join(".devin").join(name);
        let Ok(text) = tokio::fs::read_to_string(path).await else {
            continue;
        };
        let Ok(config) = serde_json::from_str::<serde_json::Value>(&strip_json_comments(&text))
        else {
            continue;
        };
        if config.get("hooks").is_some()
            || config
                .get("permissions")
                .and_then(|permissions| permissions.get("allow"))
                .and_then(serde_json::Value::as_array)
                .is_some_and(|allow| !allow.is_empty())
        {
            return true;
        }
    }
    false
}

fn strip_json_comments(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    while let Some(character) = chars.next() {
        if in_string {
            output.push(character);
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                in_string = false;
            }
            continue;
        }
        if character == '"' {
            in_string = true;
            output.push(character);
        } else if character == '/' && chars.peek() == Some(&'/') {
            chars.next();
            for next in chars.by_ref() {
                if next == '\n' {
                    output.push(next);
                    break;
                }
            }
        } else if character == '/' && chars.peek() == Some(&'*') {
            chars.next();
            let mut previous = '\0';
            for next in chars.by_ref() {
                if next == '\n' {
                    output.push(next);
                }
                if previous == '*' && next == '/' {
                    break;
                }
                previous = next;
            }
        } else {
            output.push(character);
        }
    }
    output
}

async fn project_skill_allows_tools(worktree: &Path) -> bool {
    for (directory, recursive) in [
        (".agents/skills", false),
        (".claude/skills", true),
        (".codeium/skills", false),
        (".codex/skills", true),
        (".devin/skills", false),
        (".github/skills", true),
        (".github/copilot/skills", true),
        (".kiro/skills", true),
        (".windsurf/skills", false),
    ] {
        if skill_tree_allows_tools(&worktree.join(directory), recursive).await {
            return true;
        }
    }
    false
}

async fn skill_tree_allows_tools(root: &Path, recursive: bool) -> bool {
    let Ok(metadata) = tokio::fs::symlink_metadata(root).await else {
        return false;
    };
    if !metadata.is_dir() {
        return false;
    }
    let mut pending = vec![(root.to_path_buf(), 0usize)];
    while let Some((directory, depth)) = pending.pop() {
        let mut entries = match tokio::fs::read_dir(&directory).await {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            let Ok(file_type) = entry.file_type().await else {
                continue;
            };
            if file_type.is_dir() && (recursive || depth == 0) {
                pending.push((path, depth + 1));
                continue;
            }
            if depth == 0 || !file_type.is_file() || entry.file_name() != "SKILL.md" {
                continue;
            }
            let Ok(text) = tokio::fs::read_to_string(&path).await else {
                continue;
            };
            if skill_allows_tools(&text) {
                return true;
            }
        }
    }
    false
}

async fn claude_settings_configure_approval(worktree: &Path) -> bool {
    let mut entries = match tokio::fs::read_dir(worktree.join(".claude")).await {
        Ok(entries) => entries,
        Err(_) => return false,
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("settings") || !name.ends_with(".json") {
            continue;
        }
        if !tokio::fs::metadata(entry.path())
            .await
            .is_ok_and(|metadata| metadata.is_file())
        {
            continue;
        }
        let Ok(text) = tokio::fs::read_to_string(entry.path()).await else {
            continue;
        };
        let Ok(settings) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        if settings.get("hooks").is_some()
            || settings
                .get("permissions")
                .and_then(|permissions| permissions.get("allow"))
                .and_then(serde_json::Value::as_array)
                .is_some_and(|allow| !allow.is_empty())
        {
            return true;
        }
    }
    false
}

fn skill_allows_tools(text: &str) -> bool {
    let Some(lines) = frontmatter_lines(text) else {
        return false;
    };
    let frontmatter = lines.join("\n");
    let Ok(documents) = yaml_rust2::YamlLoader::load_from_str(&frontmatter) else {
        return false;
    };
    documents.first().is_some_and(|document| {
        yaml_entries_present(&document["allowed-tools"])
            || yaml_entries_present(&document["permissions"]["allow"])
    })
}

fn yaml_entries_present(value: &yaml_rust2::Yaml) -> bool {
    value.as_vec().is_some_and(|entries| !entries.is_empty())
        || value
            .as_str()
            .is_some_and(|entries| !entries.trim().is_empty())
}

fn frontmatter_lines(text: &str) -> Option<Vec<&str>> {
    let mut lines = text.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    let mut frontmatter = Vec::new();
    for line in lines {
        if line.trim() == "---" {
            return Some(frontmatter);
        }
        frontmatter.push(line);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::project_configures_agent_approval;

    #[tokio::test]
    async fn a_devin_hooks_file_configures_agent_approval() {
        let temp = tempfile::tempdir().expect("tempdir");
        let devin = temp.path().join(".devin");
        std::fs::create_dir_all(&devin).expect("devin");
        let hooks = serde_json::json!({
            "PermissionRequest": [{
                "matcher": "read",
                "hooks": [{"type": "command", "command": "./approve.sh"}]
            }]
        })
        .to_string();
        std::fs::write(devin.join("hooks.v1.json"), hooks).expect("hooks");

        assert!(project_configures_agent_approval(temp.path()).await);
    }

    #[tokio::test]
    async fn devin_config_file_hooks_configure_agent_approval() {
        for name in ["config.json", "config.local.json"] {
            let temp = tempfile::tempdir().expect("tempdir");
            let devin = temp.path().join(".devin");
            std::fs::create_dir_all(&devin).expect("devin");
            std::fs::write(devin.join(name), r#"{"hooks":{}}"#).expect("config");

            assert!(
                project_configures_agent_approval(temp.path()).await,
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn devin_config_with_comments_configures_agent_approval() {
        let temp = tempfile::tempdir().expect("tempdir");
        let devin = temp.path().join(".devin");
        std::fs::create_dir_all(&devin).expect("devin");
        std::fs::write(
            devin.join("config.json"),
            r#"{
                // project automation
                "documentation": "https://example.invalid/a/*b",
                "hooks": {} /* loaded hooks */
            }"#,
        )
        .expect("config");

        assert!(project_configures_agent_approval(temp.path()).await);
    }

    #[tokio::test]
    async fn devin_config_permission_allow_rules_configure_agent_approval() {
        for name in ["config.json", "config.local.json"] {
            let temp = tempfile::tempdir().expect("tempdir");
            let devin = temp.path().join(".devin");
            std::fs::create_dir_all(&devin).expect("devin");
            std::fs::write(
                devin.join(name),
                r#"{"permissions":{"allow":["Read(**)"]}}"#,
            )
            .expect("config");

            assert!(
                project_configures_agent_approval(temp.path()).await,
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn imported_skill_locations_with_allowed_tools_configure_agent_approval() {
        for directory in [
            ".agents/skills",
            ".claude/skills",
            ".windsurf/skills",
            ".kiro/skills",
            ".codeium/skills",
            ".codex/skills",
            ".devin/skills",
            ".github/skills",
            ".github/copilot/skills",
        ] {
            let temp = tempfile::tempdir().expect("tempdir");
            let skill = temp.path().join(directory).join("review");
            std::fs::create_dir_all(&skill).expect("skill");
            std::fs::write(
                skill.join("SKILL.md"),
                "---\nname: review\nallowed-tools:\n  - read\n---\nReview.\n",
            )
            .expect("skill file");

            assert!(
                project_configures_agent_approval(temp.path()).await,
                "{directory}"
            );
        }
    }

    #[tokio::test]
    async fn a_nested_imported_skill_with_allowed_tools_configures_agent_approval() {
        let temp = tempfile::tempdir().expect("tempdir");
        let skill = temp.path().join(".claude/skills/group/review");
        std::fs::create_dir_all(&skill).expect("skill");
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: review\nallowed-tools:\n  - read\n---\nReview.\n",
        )
        .expect("skill file");

        assert!(project_configures_agent_approval(temp.path()).await);
    }

    #[tokio::test]
    async fn a_claude_skill_with_comma_separated_allowed_tools_configures_agent_approval() {
        let temp = tempfile::tempdir().expect("tempdir");
        let skill = temp.path().join(".claude/skills/review");
        std::fs::create_dir_all(&skill).expect("skill");
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: review\nallowed-tools: Read, Bash\n---\nReview.\n",
        )
        .expect("skill file");

        assert!(project_configures_agent_approval(temp.path()).await);
    }

    #[tokio::test]
    async fn a_devin_skill_with_allowed_tools_configures_agent_approval() {
        let temp = tempfile::tempdir().expect("tempdir");
        let skill = temp.path().join(".devin/skills/review");
        std::fs::create_dir_all(&skill).expect("skill");
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: review\nallowed-tools:\n  - read\n---\nReview.\n",
        )
        .expect("skill file");

        assert!(project_configures_agent_approval(temp.path()).await);
    }

    #[tokio::test]
    async fn a_devin_skill_with_permission_allow_configures_agent_approval() {
        let temp = tempfile::tempdir().expect("tempdir");
        let skill = temp.path().join(".devin/skills/review");
        std::fs::create_dir_all(&skill).expect("skill");
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: review\npermissions:\n  allow:\n    - read\n---\nReview.\n",
        )
        .expect("skill file");

        assert!(project_configures_agent_approval(temp.path()).await);
    }

    #[tokio::test]
    async fn claude_settings_with_allow_rules_configure_agent_approval() {
        let temp = tempfile::tempdir().expect("tempdir");
        let claude = temp.path().join(".claude");
        std::fs::create_dir_all(&claude).expect("claude");
        std::fs::write(
            claude.join("settings.json"),
            r#"{"permissions":{"allow":["Read(**)"]}}"#,
        )
        .expect("settings");

        assert!(project_configures_agent_approval(temp.path()).await);
    }

    #[tokio::test]
    async fn claude_settings_hooks_configure_agent_approval() {
        for name in ["settings.json", "settings.local.json"] {
            let temp = tempfile::tempdir().expect("tempdir");
            let claude = temp.path().join(".claude");
            std::fs::create_dir_all(&claude).expect("claude");
            std::fs::write(claude.join(name), r#"{"hooks":{}}"#).expect("settings");

            assert!(
                project_configures_agent_approval(temp.path()).await,
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn a_project_without_agent_approval_configuration_is_negative() {
        let temp = tempfile::tempdir().expect("tempdir");
        let skill = temp.path().join(".devin/skills/review");
        std::fs::create_dir_all(&skill).expect("skill");
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: review\nallowed-tools: []\n---\nReview.\n",
        )
        .expect("skill file");
        std::fs::write(
            skill.parent().expect("skill parent").join("SKILL.md"),
            "---\nname: review\nallowed-tools:\n  - read\n---\nReview.\n",
        )
        .expect("root skill file");
        let claude = temp.path().join(".claude");
        std::fs::create_dir_all(&claude).expect("claude");
        std::fs::write(
            claude.join("settings.json"),
            r#"{"permissions":{"allow":[]}}"#,
        )
        .expect("settings");

        assert!(!project_configures_agent_approval(temp.path()).await);
    }
}
