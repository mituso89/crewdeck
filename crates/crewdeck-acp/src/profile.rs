use crewdeck_types::AgentKind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionOptionIds {
    pub allow_once: String,
    pub reject_once: String,
    pub forbidden: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentProfile {
    pub agent: AgentKind,
    pub permission_options: PermissionOptionIds,
    pub sign_in_error_code: i32,
}

impl AgentProfile {
    #[must_use]
    pub fn devin() -> Self {
        Self {
            agent: AgentKind::Devin,
            permission_options: PermissionOptionIds {
                allow_once: "allow_once".to_owned(),
                reject_once: "reject_once".to_owned(),
                forbidden: vec!["switch_bypass".to_owned()],
            },
            sign_in_error_code: -32000,
        }
    }
}
