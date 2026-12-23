use std::path::PathBuf;

use crewdeck_types::AgentKind;

pub const CLAUDE_ADAPTER: &str = "@agentclientprotocol/claude-agent-acp@0.117.1";
pub const CODEX_ADAPTER: &str = "@agentclientprotocol/codex-acp@2.15.0";
const CLAUDE_ADAPTER_NODE_MAJOR: u32 = 22;
const CODEX_ADAPTER_NODE_MAJOR: u32 = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<String>,
}

impl Launch {
    #[must_use]
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteerMode {
    Merge,
    Queue,
    Interrupt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelSelection {
    LaunchFlag,
    ConfigOption,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionOptionIds {
    pub allow_once: Vec<String>,
    pub reject_once: String,
    pub forbidden: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentProfile {
    pub agent: AgentKind,
    pub launch: Launch,
    pub permission_options: PermissionOptionIds,
    pub sign_in_error_code: i32,
    pub ask_mode: Option<String>,
    pub steer: SteerMode,
    pub model_selection: ModelSelection,
    pub default_model: Option<String>,
    pub can_disable_built_in_tools: bool,
    pub minimum_node_major: Option<u32>,
}

impl AgentProfile {
    #[must_use]
    pub fn devin() -> Self {
        Self {
            agent: AgentKind::Devin,
            launch: Launch::new("devin"),
            permission_options: PermissionOptionIds {
                allow_once: vec!["allow_once".to_owned()],
                reject_once: "reject_once".to_owned(),
                forbidden: vec!["switch_bypass".to_owned()],
            },
            sign_in_error_code: -32000,
            ask_mode: None,
            steer: SteerMode::Merge,
            model_selection: ModelSelection::LaunchFlag,
            default_model: None,
            can_disable_built_in_tools: true,
            minimum_node_major: None,
        }
    }

    #[must_use]
    pub fn claude() -> Self {
        let mut launch = Launch::new(npx_program());
        launch.args = vec!["-y".to_owned(), CLAUDE_ADAPTER.to_owned()];
        Self {
            agent: AgentKind::Claude,
            launch,
            permission_options: PermissionOptionIds {
                allow_once: vec!["allow-once".to_owned(), "exit-plan-default".to_owned()],
                reject_once: "reject".to_owned(),
                forbidden: vec![
                    "exit-plan-bypass".to_owned(),
                    "exit-plan-auto".to_owned(),
                    "exit-plan-accept-edits".to_owned(),
                ],
            },
            sign_in_error_code: -32000,
            ask_mode: Some("default".to_owned()),
            steer: SteerMode::Interrupt,
            model_selection: ModelSelection::ConfigOption,
            default_model: None,
            can_disable_built_in_tools: true,
            minimum_node_major: Some(CLAUDE_ADAPTER_NODE_MAJOR),
        }
    }

    #[must_use]
    pub fn codex() -> Self {
        let mut launch = Launch::new(npx_program());
        launch.args = vec!["-y".to_owned(), CODEX_ADAPTER.to_owned()];
        Self {
            agent: AgentKind::Codex,
            launch,
            permission_options: PermissionOptionIds {
                allow_once: vec!["allow_once".to_owned()],
                reject_once: "cancel".to_owned(),
                forbidden: vec!["accept_execpolicy_amendment".to_owned()],
            },
            sign_in_error_code: -32000,
            ask_mode: Some(crate::CODEX_CONFINED_MODE.to_owned()),
            steer: SteerMode::Queue,
            model_selection: ModelSelection::ConfigOption,
            default_model: Some("gpt-6-luna".to_owned()),
            can_disable_built_in_tools: false,
            minimum_node_major: Some(CODEX_ADAPTER_NODE_MAJOR),
        }
    }

    #[must_use]
    pub fn for_agent(agent: AgentKind) -> Self {
        match agent {
            AgentKind::Devin => Self::devin(),
            AgentKind::Claude => Self::claude(),
            AgentKind::Codex => Self::codex(),
        }
    }
}

fn npx_program() -> &'static str {
    if cfg!(windows) { "npx.cmd" } else { "npx" }
}

#[cfg(test)]
mod tests {
    use crewdeck_types::AgentKind;

    use super::{AgentProfile, CLAUDE_ADAPTER, CODEX_ADAPTER, ModelSelection, SteerMode};

    fn npx() -> &'static str {
        if cfg!(windows) { "npx.cmd" } else { "npx" }
    }

    #[test]
    fn devin_profile_carries_its_launch_and_permission_contract() {
        let devin = AgentProfile::devin();
        assert_eq!(devin.agent, AgentKind::Devin);
        assert_eq!(devin.launch.program, std::path::PathBuf::from("devin"));
        assert!(devin.launch.args.is_empty());
        assert_eq!(devin.permission_options.allow_once, ["allow_once"]);
        assert_eq!(devin.permission_options.reject_once, "reject_once");
        assert_eq!(devin.permission_options.forbidden, ["switch_bypass"]);
        assert_eq!(devin.sign_in_error_code, -32000);
    }

    #[test]
    fn devin_profile_uses_a_launch_model_flag() {
        let devin = AgentProfile::devin();
        assert_eq!(devin.ask_mode, None);
        assert_eq!(devin.model_selection, ModelSelection::LaunchFlag);
        assert_eq!(devin.default_model, None);
    }

    #[test]
    fn claude_profile_carries_its_launch_and_permission_contract() {
        let claude = AgentProfile::claude();
        assert_eq!(claude.agent, AgentKind::Claude);
        assert_eq!(claude.launch.program, std::path::PathBuf::from(npx()));
        assert_eq!(claude.launch.args, vec!["-y", CLAUDE_ADAPTER]);
        assert_eq!(
            claude.permission_options.allow_once,
            ["allow-once", "exit-plan-default"]
        );
        assert_eq!(claude.permission_options.reject_once, "reject");
        assert_eq!(
            claude.permission_options.forbidden,
            [
                "exit-plan-bypass",
                "exit-plan-auto",
                "exit-plan-accept-edits"
            ]
        );
        assert_eq!(claude.sign_in_error_code, -32000);
    }

    #[test]
    fn claude_profile_asks_in_default_mode_and_uses_model_config() {
        let claude = AgentProfile::claude();
        assert_eq!(claude.ask_mode.as_deref(), Some("default"));
        assert_eq!(claude.model_selection, ModelSelection::ConfigOption);
        assert_eq!(claude.default_model, None);
    }

    #[test]
    fn codex_profile_carries_its_launch_and_permission_contract() {
        let codex = AgentProfile::codex();
        assert_eq!(codex.agent, AgentKind::Codex);
        assert_eq!(codex.launch.program, std::path::PathBuf::from(npx()));
        assert_eq!(codex.launch.args, vec!["-y", CODEX_ADAPTER]);
        assert_eq!(codex.permission_options.allow_once, ["allow_once"]);
        assert_eq!(codex.permission_options.reject_once, "cancel");
        assert_eq!(
            codex.permission_options.forbidden,
            ["accept_execpolicy_amendment"]
        );
        assert_eq!(codex.sign_in_error_code, -32000);
    }

    #[test]
    fn codex_profile_asks_in_the_confined_mode_and_prefers_a_model() {
        let codex = AgentProfile::codex();
        assert_eq!(codex.ask_mode.as_deref(), Some(crate::CODEX_CONFINED_MODE));
        assert_eq!(codex.model_selection, ModelSelection::ConfigOption);
        assert_eq!(codex.default_model.as_deref(), Some("gpt-6-luna"));
    }

    #[test]
    fn devin_profile_merges_steers() {
        assert_eq!(AgentProfile::devin().steer, SteerMode::Merge);
    }

    #[test]
    fn codex_profile_queues_steers() {
        assert_eq!(AgentProfile::codex().steer, SteerMode::Queue);
    }

    #[test]
    fn claude_profile_interrupts_for_steers() {
        assert_eq!(AgentProfile::claude().steer, SteerMode::Interrupt);
    }

    #[test]
    fn devin_and_claude_can_turn_off_built_in_tools_and_codex_cannot() {
        assert!(AgentProfile::devin().can_disable_built_in_tools);
        assert!(AgentProfile::claude().can_disable_built_in_tools);
        assert!(!AgentProfile::codex().can_disable_built_in_tools);
    }

    #[test]
    fn for_agent_round_trips_every_agent_kind() {
        for agent in AgentKind::ALL {
            assert_eq!(AgentProfile::for_agent(agent).agent, agent);
        }
    }
}
