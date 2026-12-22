use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{Map, Value, json};

use crate::{Result, SandboxPaths};

pub const CODEX_PERMISSION_PROFILE: &str = "crewdeck";
pub const CODEX_CONFINED_MODE: &str = "permission-profile:crewdeck";
const LAUNCHER: &str = include_str!("codex_launch.mjs");
const LAUNCHER_FILE: &str = "codex-launch.mjs";
const PLAN_FILE: &str = "codex-launch.json";
const WORKSPACE_DENIED: [&str; 8] = [
    "**/.env",
    "**/.env.*",
    "**/*.env",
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
        projects.insert(
            root.to_string_lossy().into_owned(),
            json!({"trust_level": "untrusted"}),
        );
    }
    let mut env = BTreeMap::from([
        (
            "CODEX_PATH".to_owned(),
            launcher.to_string_lossy().into_owned(),
        ),
        (
            "CODEX_CONFIG".to_owned(),
            json!({ "projects": projects }).to_string(),
        ),
    ]);
    if let Some(temp) = &sandbox.temp {
        create_temp_dir(temp).await?;
        for name in ["TMPDIR", "TMP", "TEMP"] {
            env.insert(name.to_owned(), temp.to_string_lossy().into_owned());
        }
        env.insert(
            "TMPPREFIX".to_owned(),
            temp.join("zsh").to_string_lossy().into_owned(),
        );
    }
    Ok(env)
}

async fn create_temp_dir(temp: &Path) -> Result<()> {
    match tokio::fs::symlink_metadata(temp).await {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        _ => Ok(tokio::fs::create_dir(temp).await?),
    }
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
            filesystem.insert(path.to_string_lossy().into_owned(), json!(access));
        }
    }
    if let Some(temp) = &sandbox.temp {
        filesystem.insert(temp.to_string_lossy().into_owned(), json!("write"));
    }
    let mut workspace = Map::new();
    workspace.insert(".".to_owned(), json!("write"));
    for glob in WORKSPACE_DENIED {
        workspace.insert(glob.to_owned(), json!("deny"));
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
