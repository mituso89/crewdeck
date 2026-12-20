use std::path::Path;

pub(crate) async fn project_configures_agent_approval(worktree: &Path) -> bool {
    devin_hook_file(worktree).await
        || devin_config_has_hooks(worktree).await
        || devin_skill_allows_tools(worktree).await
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

async fn devin_config_has_hooks(worktree: &Path) -> bool {
    for name in ["config.json", "config.local.json"] {
        let path = worktree.join(".devin").join(name);
        let Ok(text) = tokio::fs::read_to_string(path).await else {
            continue;
        };
        let Ok(config) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        if config.get("hooks").is_some() {
            return true;
        }
    }
    false
}

async fn devin_skill_allows_tools(worktree: &Path) -> bool {
    let mut entries = match tokio::fs::read_dir(worktree.join(".devin/skills")).await {
        Ok(entries) => entries,
        Err(_) => return false,
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        if !tokio::fs::metadata(entry.path())
            .await
            .is_ok_and(|metadata| metadata.is_dir())
        {
            continue;
        }
        let Ok(text) = tokio::fs::read_to_string(entry.path().join("SKILL.md")).await else {
            continue;
        };
        if skill_allows_tools(&text) {
            return true;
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
        yaml_list_has_entries(&document["allowed-tools"])
            || yaml_list_has_entries(&document["permissions"]["allow"])
    })
}

fn yaml_list_has_entries(value: &yaml_rust2::Yaml) -> bool {
    value.as_vec().is_some_and(|entries| !entries.is_empty())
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
