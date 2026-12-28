use std::collections::BTreeMap;
use std::path::PathBuf;

use agent_client_protocol::AcpAgentConfig;
use crewdeck_types::EnvChange;

const SHELL: &str = "/bin/sh";

pub(crate) fn agent_config(
    changes: &[EnvChange],
    program: PathBuf,
    args: Vec<String>,
    mut env: BTreeMap<String, String>,
) -> AcpAgentConfig {
    let mut removed = Vec::new();
    for change in changes {
        if env.contains_key(change.name) {
            continue;
        }
        let own = change.own_value.as_ref();
        if own.is_none() {
            removed.push(change.name);
        }
        env.insert(
            change.name.to_owned(),
            own.map_or_else(String::new, |value| value.to_string_lossy().into_owned()),
        );
    }
    if removed.is_empty() {
        return AcpAgentConfig::new(program).args(args).envs(env);
    }
    let start = [
        "-c".to_owned(),
        format!("unset {}; exec \"$0\" \"$@\"", removed.join(" ")),
        program.to_string_lossy().into_owned(),
    ];
    AcpAgentConfig::new(SHELL)
        .args(start.into_iter().chain(args).collect::<Vec<_>>())
        .envs(env)
}

#[cfg(unix)]
#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::process::Command;

    use crewdeck_types::EnvChange;

    use super::agent_config;
    use crate::test_script::write_script;

    const LIBRARY_PATH: &str = "LD_LIBRARY_PATH";
    const REMOVED: EnvChange = EnvChange {
        name: LIBRARY_PATH,
        own_value: None,
    };

    fn answer(changes: &[EnvChange], env: &[(&str, &str)]) -> String {
        let dir = tempfile::tempdir().expect("agent dir");
        let program = dir.path().join("an agent=1");
        write_script(
            &program,
            "echo \"${LD_LIBRARY_PATH-unset} ${PYTHONHOME-unset} $# $1 $2\"",
        );
        let env = env
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect::<BTreeMap<_, _>>();
        let args = vec!["a b".to_owned(), "$HOME".to_owned()];
        let config = agent_config(changes, program, args, env);
        let output = Command::new(config.command())
            .args(config.arguments())
            .env(LIBRARY_PATH, "/inherited")
            .env("PYTHONHOME", "/inherited")
            .envs(config.environment())
            .output()
            .expect("run the agent");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    #[test]
    fn an_agent_starts_without_the_removed_variables() {
        let python = EnvChange {
            name: "PYTHONHOME",
            own_value: None,
        };
        assert_eq!(answer(&[REMOVED, python], &[]), "unset unset 2 a b $HOME");
    }

    #[test]
    fn an_agent_gets_the_users_own_value() {
        let own = EnvChange {
            name: LIBRARY_PATH,
            own_value: Some("/opt/own".into()),
        };
        assert_eq!(answer(&[own], &[]), "/opt/own /inherited 2 a b $HOME");
    }

    #[test]
    fn an_agent_is_started_as_before_without_changes() {
        assert_eq!(answer(&[], &[]), "/inherited /inherited 2 a b $HOME");
        let config = agent_config(&[], "agent".into(), Vec::new(), BTreeMap::new());
        assert_eq!(config.command(), Path::new("agent"));
        assert!(config.environment().is_empty());
    }

    #[test]
    fn a_value_set_for_the_agent_itself_wins() {
        assert_eq!(
            answer(&[REMOVED], &[(LIBRARY_PATH, "/agent")]),
            "/agent /inherited 2 a b $HOME"
        );
    }
}
