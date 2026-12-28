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
        let is_nested = sandbox
            .write
            .iter()
            .any(|outer| granted != outer && granted.starts_with(outer));
        if is_nested {
            create_real_dir(granted).await?;
        } else {
            tokio::fs::create_dir_all(granted).await?;
        }
    }
    if let Some(temp) = &sandbox.temp {
        create_real_dir(temp).await?;
        for name in ["TMPDIR", "TMP", "TEMP"] {
            env.insert(name.to_owned(), plain_path(temp));
        }
        env.insert("TMPPREFIX".to_owned(), plain_path(&temp.join("zsh")));
    }
    tokio::fs::write(state_dir.join(PLAN_FILE), launch_plan(sandbox).to_string()).await?;
    Ok(env)
}

fn plain_path(path: &Path) -> String {
    dunce::simplified(path).to_string_lossy().into_owned()
}

async fn create_real_dir(dir: &Path) -> Result<()> {
    match tokio::fs::symlink_metadata(dir).await {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        _ => Ok(tokio::fs::create_dir(dir).await?),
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

#[cfg(unix)]
#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::Command;

    use serde_json::Value;

    use super::{CODEX_PERMISSION_PROFILE, PLAN_FILE, prepare_codex_launch};
    use crate::SandboxPaths;

    const NAMES: [&str; 2] = ["own", "other"];

    fn run(program: &str, dir: &Path, args: &[&str]) -> (bool, String) {
        let output = Command::new(program)
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        let text = [output.stdout, output.stderr].concat();
        (
            output.status.success(),
            String::from_utf8_lossy(&text).trim().to_owned(),
        )
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let (is_done, text) = run("git", dir, args);
        assert!(is_done, "git {args:?}: {text}");
        text
    }

    fn table(value: &Value) -> String {
        match value {
            Value::Object(entries) => {
                let entries = entries
                    .iter()
                    .map(|(key, value)| format!("{}={}", Value::from(key.as_str()), table(value)))
                    .collect::<Vec<_>>();
                format!("{{{}}}", entries.join(","))
            }
            other => other.to_string(),
        }
    }

    #[tokio::test]
    #[ignore = "needs the Codex CLI, but no account"]
    async fn the_codex_sandbox_lets_a_builder_change_only_its_own_task_branch() {
        let temp = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let root = temp.path().canonicalize().unwrap();
        let main = root.join("main");
        std::fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "-b", "main"]);
        git(&main, &["config", "user.name", "test"]);
        git(&main, &["config", "user.email", "test@example.com"]);
        git(&main, &["commit", "-q", "--allow-empty", "-m", "seed"]);
        for name in NAMES {
            let branch = format!("crewdeck/work/{name}/task");
            git(
                &main,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    &branch,
                    &format!("../{name}"),
                ],
            );
        }
        let own = root.join("own");
        let mut sandbox = SandboxPaths::for_git_worktree(&main, &own, "crewdeck/work/own/task");
        let codex = Command::new("sh")
            .args(["-c", "readlink -f \"$(command -v codex)\""])
            .output()
            .unwrap();
        let codex = String::from_utf8_lossy(&codex.stdout).trim().to_owned();
        let package = Path::new(&codex).ancestors().nth(3).unwrap();
        sandbox.read.push(package.to_path_buf());
        prepare_codex_launch(&root.join("state"), &own, &sandbox)
            .await
            .unwrap();
        let plan = std::fs::read_to_string(root.join("state").join(PLAN_FILE)).unwrap();
        let plan = serde_json::from_str::<Value>(&plan).unwrap();
        let profile = format!("permissions.{CODEX_PERMISSION_PROFILE}");
        let description = format!("{profile}.description=\"test\"");
        let filesystem = format!("{profile}.filesystem={}", table(&plan["filesystem"]));
        let confined = |command: &str| {
            run(
                "codex",
                &own,
                &[
                    "sandbox",
                    "-P",
                    CODEX_PERMISSION_PROFILE,
                    "-c",
                    &description,
                    "-c",
                    &filesystem,
                    "--",
                    "sh",
                    "-c",
                    command,
                ],
            )
        };

        for is_packed in [false, true] {
            if is_packed {
                git(&main, &["pack-refs", "--all", "--prune"]);
            }
            for work in [
                "echo work >> work.txt && git add work.txt && git commit -q -m work",
                "git commit -q --amend -m again",
            ] {
                let (is_done, text) = confined(work);
                assert!(is_done, "packed: {is_packed}, {work}: {text}");
            }
            let before = git(&main, &["for-each-ref"]);
            let own_head = git(&own, &["rev-parse", "HEAD"]);
            assert!(before.contains(&own_head), "{before}");
            let other = "crewdeck/work/other/task";
            let logs = format!("../main/.git/logs/refs/heads/{other}");
            let log = std::fs::read(own.join(&logs)).unwrap();
            for refused in [
                format!("git update-ref refs/heads/{other} HEAD"),
                format!("git update-ref -d refs/heads/{other}"),
                format!("git branch -m {other} crewdeck/work/other/moved"),
                format!("git branch -m {other} crewdeck/work/own/moved"),
                "git update-ref refs/heads/crewdeck/work/new/task HEAD".to_owned(),
                "git update-ref refs/heads/crewdeck/task/new HEAD".to_owned(),
                format!("git reflog expire --expire=now refs/heads/{other}"),
                format!("rm -f {logs}"),
                format!("echo changed >> {logs}"),
                "mv ../main/.git/refs/heads/crewdeck/work/own ../main/.git/moved".to_owned(),
            ] {
                let (is_done, text) = confined(&refused);
                assert!(!is_done, "packed: {is_packed}, {refused}: {text}");
            }
            assert_eq!(git(&main, &["for-each-ref"]), before);
            assert_eq!(std::fs::read(own.join(&logs)).unwrap(), log);
        }
    }
}
