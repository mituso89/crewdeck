use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use crate::programs::{is_npx, search_path};
use crate::{AgentProfile, LaunchResolution};

const NODE_VERSION_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OldNode {
    pub program: PathBuf,
    pub version: String,
    pub minimum_major: u32,
}

pub async fn find_old_node(
    profile: &AgentProfile,
    resolution: &LaunchResolution,
) -> Option<OldNode> {
    let minimum_major = profile.minimum_node_major?;
    if !is_npx(&profile.launch.program) {
        return None;
    }
    let program = search_path(Path::new("node"), OsStr::new(&resolution.path_env))?;
    let output = tokio::process::Command::new(&program)
        .arg("--version")
        .env("PATH", &resolution.path_env)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(NODE_VERSION_TIMEOUT, output)
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let (version, major) = parse_node_version(&String::from_utf8_lossy(&output.stdout))?;
    (major < minimum_major).then_some(OldNode {
        program,
        version,
        minimum_major,
    })
}

fn parse_node_version(output: &str) -> Option<(String, u32)> {
    let version = output.trim().strip_prefix('v')?;
    let parts = version
        .splitn(3, '.')
        .map(|part| part.parse::<u32>().ok())
        .collect::<Option<Vec<_>>>()?;
    match parts.as_slice() {
        [major, _, _] => Some((version.to_owned(), *major)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::parse_node_version;

    #[test]
    fn a_node_version_line_gives_the_version_and_its_major() {
        assert_eq!(
            parse_node_version("v16.20.1\n"),
            Some(("16.20.1".to_owned(), 16))
        );
    }

    #[test]
    fn an_unreadable_node_version_gives_nothing() {
        for output in [
            "",
            "16.20.1",
            "v16",
            "v16.x.1",
            "no version is set\nv16.20.1",
        ] {
            assert_eq!(parse_node_version(output), None, "{output:?}");
        }
    }

    #[cfg(unix)]
    mod probe {
        use std::path::Path;
        use std::time::{Duration, Instant};

        use crate::{AgentProfile, LaunchResolution, OldNode, find_old_node};

        fn write_node(dir: &Path, body: &str) {
            use std::os::unix::fs::PermissionsExt;
            let node = dir.join("node");
            std::fs::write(&node, format!("#!/bin/sh\n{body}\n")).expect("write node");
            std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755))
                .expect("chmod node");
        }

        async fn probe(profile: &AgentProfile, body: &str) -> (Option<OldNode>, tempfile::TempDir) {
            let dir = tempfile::tempdir().expect("node dir");
            write_node(dir.path(), body);
            let resolution = LaunchResolution {
                program: dir.path().join("npx"),
                path_env: dir.path().to_string_lossy().into_owned(),
            };
            (find_old_node(profile, &resolution).await, dir)
        }

        #[tokio::test]
        async fn each_adapter_is_held_to_its_own_minimum() {
            let (old, dir) = probe(&AgentProfile::claude(), "echo v20.18.1").await;
            assert_eq!(
                old,
                Some(OldNode {
                    program: dir.path().join("node"),
                    version: "20.18.1".to_owned(),
                    minimum_major: 22,
                })
            );
            let (enough, _dir) = probe(&AgentProfile::claude(), "echo v22.0.0").await;
            assert_eq!(enough, None);
            let (old, _dir) = probe(&AgentProfile::codex(), "echo v18.20.4").await;
            assert_eq!(old.map(|old| old.minimum_major), Some(20));
            let (enough, _dir) = probe(&AgentProfile::codex(), "echo v20.18.1").await;
            assert_eq!(enough, None);
        }

        #[tokio::test]
        async fn a_failing_or_garbled_node_is_not_called_old() {
            for body in ["echo v16.20.1; exit 1", "echo garbled"] {
                let (old, _dir) = probe(&AgentProfile::claude(), body).await;
                assert_eq!(old, None, "{body}");
            }
        }

        #[tokio::test]
        async fn a_node_that_never_answers_is_given_up_on() {
            let started = Instant::now();
            let (old, _dir) = probe(&AgentProfile::claude(), "exec /bin/sleep 30").await;
            assert_eq!(old, None);
            assert!(started.elapsed() < Duration::from_secs(10));
        }

        #[tokio::test]
        async fn a_program_that_is_not_npx_is_not_checked() {
            let (old, _dir) = probe(&AgentProfile::devin(), "echo v16.20.1").await;
            assert_eq!(old, None);
            let mut custom = AgentProfile::claude();
            custom.launch.program = "/opt/claude-agent".into();
            let (old, _dir) = probe(&custom, "echo v16.20.1").await;
            assert_eq!(old, None);
        }
    }
}
