use std::path::Path;

use tokio::io::AsyncReadExt;

const CONFIG_FILE_MAX_BYTES: u64 = 256 * 1024;
const SKILL_FILE_MAX_BYTES: u64 = 64 * 1024;
const PROJECT_SCAN_MAX_ENTRIES: usize = 2_048;
const PROJECT_SCAN_MAX_BYTES: u64 = 4 * 1024 * 1024;

pub(crate) async fn project_configures_agent_approval(worktree: &Path) -> bool {
    let mut budget = ProjectScanBudget::default();
    devin_hook_file(worktree, &mut budget).await
        || devin_configures_approval(worktree, &mut budget).await
        || project_skill_allows_tools(worktree, &mut budget).await
        || claude_settings_configure_approval(worktree, &mut budget).await
}

async fn devin_hook_file(worktree: &Path, budget: &mut ProjectScanBudget) -> bool {
    let mut entries = match tokio::fs::read_dir(worktree.join(".devin")).await {
        Ok(entries) => entries,
        Err(_) => return false,
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        if !budget.take_entry() {
            return true;
        }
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

async fn devin_configures_approval(worktree: &Path, budget: &mut ProjectScanBudget) -> bool {
    for name in ["config.json", "config.local.json"] {
        let path = worktree.join(".devin").join(name);
        let text = match read_config_file(&path, budget).await {
            ConfigFile::Text(text) => text,
            ConfigFile::Oversized => return true,
            ConfigFile::Unusable => continue,
        };
        let Ok(config) = serde_json::from_str::<serde_json::Value>(&strip_json_comments(&text))
        else {
            return true;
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

enum ConfigFile {
    Text(String),
    Oversized,
    Unusable,
}

async fn read_config_file(path: &Path, budget: &mut ProjectScanBudget) -> ConfigFile {
    let Ok(metadata) = tokio::fs::metadata(path).await else {
        return ConfigFile::Unusable;
    };
    if !metadata.is_file() {
        return ConfigFile::Unusable;
    }
    let file = match tokio::fs::File::open(path).await {
        Ok(file) => file,
        Err(_) => return ConfigFile::Unusable,
    };
    let mut bytes = Vec::new();
    if file
        .take(CONFIG_FILE_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .await
        .is_err()
    {
        return ConfigFile::Unusable;
    }
    if !budget.take_bytes(bytes.len() as u64) {
        return ConfigFile::Oversized;
    }
    if bytes.len() as u64 > CONFIG_FILE_MAX_BYTES {
        return ConfigFile::Oversized;
    }
    match String::from_utf8(bytes) {
        Ok(text) => ConfigFile::Text(text),
        Err(_) => ConfigFile::Unusable,
    }
}

async fn project_skill_allows_tools(worktree: &Path, budget: &mut ProjectScanBudget) -> bool {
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
        if skill_tree_allows_tools(&worktree.join(directory), recursive, budget).await {
            return true;
        }
    }
    false
}

#[derive(Default)]
struct ProjectScanBudget {
    entries: usize,
    bytes: u64,
}

impl ProjectScanBudget {
    fn take_entry(&mut self) -> bool {
        if self.entries >= PROJECT_SCAN_MAX_ENTRIES {
            return false;
        }
        self.entries += 1;
        true
    }

    fn take_bytes(&mut self, bytes: u64) -> bool {
        if self.bytes.saturating_add(bytes) > PROJECT_SCAN_MAX_BYTES {
            return false;
        }
        self.bytes += bytes;
        true
    }
}

async fn skill_tree_allows_tools(
    root: &Path,
    recursive: bool,
    budget: &mut ProjectScanBudget,
) -> bool {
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
            if !budget.take_entry() {
                return true;
            }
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
            match read_skill_text(&path, budget).await {
                Ok(SkillFile::Text(text)) => {
                    if skill_allows_tools(&text) {
                        return true;
                    }
                }
                Ok(SkillFile::Unusable) => return true,
                Err(_) => continue,
            }
        }
    }
    false
}

async fn claude_settings_configure_approval(
    worktree: &Path,
    budget: &mut ProjectScanBudget,
) -> bool {
    let mut entries = match tokio::fs::read_dir(worktree.join(".claude")).await {
        Ok(entries) => entries,
        Err(_) => return false,
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        if !budget.take_entry() {
            return true;
        }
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
        let text = match read_config_file(&entry.path(), budget).await {
            ConfigFile::Text(text) => text,
            ConfigFile::Oversized => return true,
            ConfigFile::Unusable => continue,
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

enum SkillFile {
    Text(String),
    Unusable,
}

async fn read_skill_text(
    path: &Path,
    budget: &mut ProjectScanBudget,
) -> std::io::Result<SkillFile> {
    let file = tokio::fs::File::open(path).await?;
    let mut bytes = Vec::new();
    file.take(SKILL_FILE_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .await?;
    if !budget.take_bytes(bytes.len() as u64) {
        return Ok(SkillFile::Unusable);
    }
    if bytes.len() as u64 > SKILL_FILE_MAX_BYTES {
        return Ok(SkillFile::Unusable);
    }
    match String::from_utf8(bytes) {
        Ok(text) => Ok(SkillFile::Text(text)),
        Err(_) => Ok(SkillFile::Unusable),
    }
}

fn skill_allows_tools(text: &str) -> bool {
    if text.lines().next().is_none_or(|line| line.trim() != "---") {
        return false;
    }
    let Some(lines) = frontmatter_lines(text) else {
        return true;
    };
    if lines.iter().any(|line| yaml_anchor_or_alias(line)) {
        return true;
    }
    let lines = structured_frontmatter_lines(&lines);
    top_level_key_has_entries(&lines, "allowed-tools") || permissions_allow_has_entries(&lines)
}

struct FrontmatterLine<'a> {
    indent: usize,
    content: &'a str,
}

fn structured_frontmatter_lines<'a>(lines: &[&'a str]) -> Vec<FrontmatterLine<'a>> {
    lines
        .iter()
        .filter_map(|line| {
            let line = strip_yaml_comment(line).trim_end();
            if line.trim().is_empty() {
                return None;
            }
            let content = line.trim_start_matches(' ');
            if content.starts_with('\t') {
                return None;
            }
            Some(FrontmatterLine {
                indent: line.len() - content.len(),
                content,
            })
        })
        .collect()
}

fn strip_yaml_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (index, character) in line.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if character == '\'' {
                in_single = false;
            }
            continue;
        }
        match character {
            '"' => in_double = true,
            '\'' => in_single = true,
            '#' if index == 0
                || line[..index]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_whitespace) =>
            {
                return &line[..index];
            }
            _ => {}
        }
    }
    line
}

fn yaml_anchor_or_alias(line: &str) -> bool {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (index, character) in line.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if character == '\'' {
                in_single = false;
            }
            continue;
        }
        if character == '"' {
            in_double = true;
            continue;
        }
        if character == '\'' {
            in_single = true;
            continue;
        }
        if character == '#'
            && (index == 0
                || line[..index]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_whitespace))
        {
            return false;
        }
        if character != '&' && character != '*' {
            continue;
        }
        let mut after = line[index + character.len_utf8()..].chars();
        if !after
            .next()
            .is_some_and(|next| next.is_ascii_alphanumeric() || next == '-' || next == '_')
        {
            continue;
        }
        let previous = line[..index]
            .chars()
            .rev()
            .find(|next| !next.is_whitespace());
        if previous.is_none_or(|next| matches!(next, ':' | '-' | '[' | ',' | '{')) {
            return true;
        }
    }
    false
}

fn top_level_key_has_entries(lines: &[FrontmatterLine<'_>], wanted: &str) -> bool {
    lines.iter().enumerate().any(|(index, line)| {
        line.indent == 0
            && key_value(line.content).is_some_and(|(key, value)| {
                yaml_key_matches(key, wanted) && entries_present(lines, index, line.indent, value)
            })
    })
}

fn permissions_allow_has_entries(lines: &[FrontmatterLine<'_>]) -> bool {
    for (index, line) in lines.iter().enumerate() {
        if line.indent != 0 {
            continue;
        }
        let Some((key, value)) = key_value(line.content) else {
            continue;
        };
        if !yaml_key_matches(key, "permissions") {
            continue;
        }
        if !value.is_empty() {
            if flow_permissions_allow_entries(value) {
                return true;
            }
            continue;
        }
        let mut direct_indent = None;
        for child_index in index + 1..lines.len() {
            let child = &lines[child_index];
            if child.indent <= line.indent {
                break;
            }
            let direct = *direct_indent.get_or_insert(child.indent);
            if child.indent != direct {
                continue;
            }
            if key_value(child.content).is_some_and(|(child_key, child_value)| {
                yaml_key_matches(child_key, "allow")
                    && entries_present(lines, child_index, child.indent, child_value)
            }) {
                return true;
            }
        }
    }
    false
}

fn key_value(content: &str) -> Option<(&str, &str)> {
    let (key, value) = content.split_once(':')?;
    let key = key.trim();
    if key.is_empty() {
        return None;
    }
    Some((key, value.trim()))
}

fn yaml_key_matches(key: &str, wanted: &str) -> bool {
    key == wanted
        || key.len() == wanted.len() + 2
            && key.starts_with('"')
            && key.ends_with('"')
            && key[1..key.len() - 1] == *wanted
        || key.len() == wanted.len() + 2
            && key.starts_with('\'')
            && key.ends_with('\'')
            && key[1..key.len() - 1] == *wanted
}

fn entries_present(
    lines: &[FrontmatterLine<'_>],
    index: usize,
    parent_indent: usize,
    value: &str,
) -> bool {
    if !value.is_empty() {
        return inline_entries_present(value);
    }
    let Some(child) = lines.get(index + 1) else {
        return false;
    };
    if child.indent < parent_indent {
        return false;
    }
    if child.indent == parent_indent && !is_sequence_entry(child.content) {
        return false;
    }
    is_sequence_entry(child.content)
}

fn is_sequence_entry(content: &str) -> bool {
    content == "-" || content.starts_with("- ")
}

fn inline_entries_present(value: &str) -> bool {
    let value = value.trim();
    if value.starts_with('[') {
        let Some(end) = value.rfind(']') else {
            return true;
        };
        return !value[1..end].trim().is_empty();
    }
    if value.starts_with('{') || is_yaml_non_string_scalar(value) {
        return false;
    }
    for quote in ['"', '\''] {
        if value.len() >= 2 && value.starts_with(quote) && value.ends_with(quote) {
            return !value[1..value.len() - 1].is_empty();
        }
    }
    true
}

fn is_yaml_non_string_scalar(value: &str) -> bool {
    matches!(
        value,
        "~" | "null" | "Null" | "NULL" | "true" | "True" | "TRUE" | "false" | "False" | "FALSE"
    ) || value.parse::<f64>().is_ok()
}

fn flow_permissions_allow_entries(value: &str) -> bool {
    let value = value.trim();
    if !value.starts_with('{') {
        return false;
    }
    if !value.ends_with('}') {
        return true;
    }
    split_flow_entries(&value[1..value.len() - 1])
        .into_iter()
        .filter_map(key_value)
        .any(|(key, value)| yaml_key_matches(key.trim(), "allow") && inline_entries_present(value))
}

fn split_flow_entries(value: &str) -> Vec<&str> {
    let mut entries = Vec::new();
    let mut start = 0;
    let mut depth = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (index, character) in value.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if character == '\'' {
                in_single = false;
            }
            continue;
        }
        match character {
            '"' => in_double = true,
            '\'' => in_single = true,
            '[' | '{' => depth += 1,
            ']' | '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                entries.push(value[start..index].trim());
                start = index + 1;
            }
            _ => {}
        }
    }
    entries.push(value[start..].trim());
    entries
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
    use std::fmt::Write as _;
    use std::time::Duration;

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
    async fn devin_config_with_trailing_commas_fails_toward_the_warning() {
        for name in ["config.json", "config.local.json"] {
            let temp = tempfile::tempdir().expect("tempdir");
            let devin = temp.path().join(".devin");
            std::fs::create_dir_all(&devin).expect("devin");
            std::fs::write(
                devin.join(name),
                r#"{"permissions":{"allow":["Read(**)",],},}"#,
            )
            .expect("config");

            assert!(
                project_configures_agent_approval(temp.path()).await,
                "{name}"
            );
        }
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
    async fn a_devin_skill_with_flow_permission_allow_configures_agent_approval() {
        let temp = tempfile::tempdir().expect("tempdir");
        let skill = temp.path().join(".devin/skills/review");
        std::fs::create_dir_all(&skill).expect("skill");
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: review\npermissions: {allow: [read]}\n---\nReview.\n",
        )
        .expect("skill file");

        assert!(project_configures_agent_approval(temp.path()).await);
    }

    #[tokio::test]
    async fn multiline_flow_frontmatter_fails_toward_the_warning() {
        for frontmatter in [
            "allowed-tools: [\n  read\n]",
            "permissions: {\n  allow: [read]\n}",
        ] {
            let temp = tempfile::tempdir().expect("tempdir");
            let skill = temp.path().join(".devin/skills/review");
            std::fs::create_dir_all(&skill).expect("skill");
            std::fs::write(
                skill.join("SKILL.md"),
                format!("---\nname: review\n{frontmatter}\n---\nReview.\n"),
            )
            .expect("skill file");

            assert!(
                project_configures_agent_approval(temp.path()).await,
                "{frontmatter}"
            );
        }
    }

    #[tokio::test]
    async fn skill_frontmatter_with_an_alias_chain_fails_toward_the_warning_promptly() {
        let temp = tempfile::tempdir().expect("tempdir");
        let skill = temp.path().join(".devin/skills/review");
        std::fs::create_dir_all(&skill).expect("skill");
        let mut frontmatter = String::from("name: review\na0: &a0 [\"x\"]\n");
        for level in 1..24 {
            writeln!(
                &mut frontmatter,
                "a{level}: &a{level} [*a{}, *a{}]",
                level - 1,
                level - 1
            )
            .expect("frontmatter");
        }
        frontmatter.push_str("allowed-tools: *a23\n");
        std::fs::write(
            skill.join("SKILL.md"),
            format!("---\n{frontmatter}---\nReview.\n"),
        )
        .expect("skill file");

        let result = tokio::time::timeout(
            Duration::from_secs(2),
            project_configures_agent_approval(temp.path()),
        )
        .await
        .expect("skill scan timed out");

        assert!(result);
    }

    #[tokio::test]
    async fn skill_frontmatter_beyond_the_input_cap_fails_toward_the_warning() {
        let temp = tempfile::tempdir().expect("tempdir");
        let skill = temp.path().join(".devin/skills/review");
        std::fs::create_dir_all(&skill).expect("skill");
        let padding = "x".repeat(70 * 1024);
        std::fs::write(
            skill.join("SKILL.md"),
            format!(
                "---\nname: review\ndescription: {padding}\nallowed-tools: [read]\n---\nReview.\n"
            ),
        )
        .expect("skill file");

        assert!(project_configures_agent_approval(temp.path()).await);
    }

    #[tokio::test]
    async fn an_oversized_project_config_file_fails_toward_the_warning() {
        for relative in [".devin/config.json", ".claude/settings.json"] {
            let temp = tempfile::tempdir().expect("tempdir");
            let config = temp.path().join(relative);
            std::fs::create_dir_all(config.parent().expect("config parent")).expect("config dir");
            std::fs::write(&config, "x".repeat(300 * 1024)).expect("config");

            assert!(
                project_configures_agent_approval(temp.path()).await,
                "{relative}"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_project_config_symlink_to_a_device_is_skipped_without_hanging() {
        for relative in [".devin/config.json", ".claude/settings.json"] {
            let temp = tempfile::tempdir().expect("tempdir");
            let config = temp.path().join(relative);
            std::fs::create_dir_all(config.parent().expect("config parent")).expect("config dir");
            std::os::unix::fs::symlink("/dev/zero", &config).expect("config symlink");

            let result = tokio::time::timeout(
                Duration::from_secs(2),
                project_configures_agent_approval(temp.path()),
            )
            .await
            .expect("config scan timed out");

            assert!(!result, "{relative}");
        }
    }

    #[tokio::test]
    async fn an_excessive_skill_tree_entry_count_fails_toward_the_warning() {
        let temp = tempfile::tempdir().expect("tempdir");
        let skills = temp.path().join(".devin/skills");
        std::fs::create_dir_all(&skills).expect("skills");
        for index in 0..2_100 {
            std::fs::write(skills.join(format!("entry-{index}")), "x").expect("entry");
        }

        assert!(project_configures_agent_approval(temp.path()).await);
    }

    #[tokio::test]
    async fn an_excessive_skill_tree_byte_count_fails_toward_the_warning() {
        let temp = tempfile::tempdir().expect("tempdir");
        let skills = temp.path().join(".devin/skills");
        for index in 0..80 {
            let skill = skills.join(format!("skill-{index}"));
            std::fs::create_dir_all(&skill).expect("skill");
            let text = format!(
                "---\nname: review\nallowed-tools: []\n---\n{}\n",
                "x".repeat(60 * 1024)
            );
            std::fs::write(skill.join("SKILL.md"), text).expect("skill file");
        }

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
