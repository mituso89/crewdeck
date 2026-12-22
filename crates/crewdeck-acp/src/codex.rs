use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crewdeck_git::ENV_TEMPLATE_NAMES;
use serde_json::{Map, Value, json};

use crate::{Result, SandboxPaths};

pub const CODEX_PERMISSION_PROFILE: &str = "crewdeck";
pub const CODEX_CONFINED_MODE: &str = "permission-profile:crewdeck";
pub(crate) const SESSION_TITLE: &str = "crewdeck task";
const LAUNCHER: &str = include_str!("codex_launch.mjs");
const LAUNCHER_FILE: &str = "codex-launch.mjs";
const PLAN_FILE: &str = "codex-launch.json";
const CREDENTIAL_FILES_DENIED: [&str; 5] = [
    "**/.npmrc",
    "**/.yarnrc.yml",
    "**/.pypirc",
    "**/.netrc",
    "**/.git-credentials",
];

pub(crate) async fn prepare_codex_launch(
    state_dir: &Path,
    cwd: &Path,
    sandbox: &SandboxPaths,
) -> Result<BTreeMap<String, String>> {
    tokio::fs::create_dir_all(state_dir).await?;
    let launcher = state_dir.join(LAUNCHER_FILE);
    tokio::fs::write(&launcher, LAUNCHER).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700)).await?;
    }
    tokio::fs::write(state_dir.join(PLAN_FILE), launch_plan(sandbox).to_string()).await?;
    let canonical = tokio::fs::canonicalize(cwd).await.ok();
    let mut projects = Map::new();
    for root in std::iter::once(cwd).chain(canonical.as_deref()) {
        projects.insert(plain_path(root), json!({"trust_level": "untrusted"}));
    }
    let mut env = BTreeMap::from([
        ("CODEX_PATH".to_owned(), plain_path(&launcher)),
        (
            "CODEX_CONFIG".to_owned(),
            json!({ "projects": projects }).to_string(),
        ),
    ]);
    for granted in &sandbox.write {
        tokio::fs::create_dir_all(granted).await?;
    }
    if let Some(temp) = &sandbox.temp {
        create_temp_dir(temp).await?;
        for name in ["TMPDIR", "TMP", "TEMP"] {
            env.insert(name.to_owned(), plain_path(temp));
        }
        env.insert("TMPPREFIX".to_owned(), plain_path(&temp.join("zsh")));
    }
    Ok(env)
}

fn plain_path(path: &Path) -> String {
    dunce::simplified(path).to_string_lossy().into_owned()
}

async fn create_temp_dir(temp: &Path) -> Result<()> {
    match tokio::fs::symlink_metadata(temp).await {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        _ => Ok(tokio::fs::create_dir(temp).await?),
    }
}

fn env_file_globs() -> BTreeSet<String> {
    let mut globs = BTreeSet::from(["**/.env".to_owned()]);
    for template in ENV_TEMPLATE_NAMES {
        globs.insert(format!("**/{template}?*"));
        for end in ".env.".len()..template.len() {
            let prefix = &template[..end];
            let next = ENV_TEMPLATE_NAMES
                .iter()
                .filter_map(|name| name.strip_prefix(prefix)?.chars().next())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<String>();
            globs.insert(format!("**/{prefix}"));
            globs.insert(format!("**/{prefix}[!{next}]*"));
        }
    }
    globs
}

fn launch_plan(sandbox: &SandboxPaths) -> Value {
    let mut filesystem = Map::new();
    filesystem.insert(":minimal".to_owned(), json!("read"));
    for (paths, access) in [
        (&sandbox.read, "read"),
        (&sandbox.write, "write"),
        (&sandbox.deny, "deny"),
    ] {
        for path in paths {
            filesystem.insert(plain_path(path), json!(access));
        }
    }
    if let Some(temp) = &sandbox.temp {
        filesystem.insert(plain_path(temp), json!("write"));
    }
    let mut workspace = Map::new();
    workspace.insert(".".to_owned(), json!("write"));
    for glob in env_file_globs()
        .into_iter()
        .chain(CREDENTIAL_FILES_DENIED.map(str::to_owned))
    {
        workspace.insert(glob, json!("deny"));
    }
    filesystem.insert(":workspace_roots".to_owned(), Value::Object(workspace));
    json!({
        "profile": CODEX_PERMISSION_PROFILE,
        "args": [
            "-c", format!("default_permissions=\"{CODEX_PERMISSION_PROFILE}\""),
            "-c", "approval_policy=\"on-request\"",
            "-c", "approvals_reviewer=\"user\"",
            "-c", "features.hooks=false",
            "-c", format!("permissions.{CODEX_PERMISSION_PROFILE}.description=\"crewdeck builder: workspace writes, minimal reads, approvals go to crewdeck\""),
        ],
        "filesystem": filesystem,
    })
}
