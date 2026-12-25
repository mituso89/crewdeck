use agent_client_protocol::JsonRpcNotification;
use crewdeck_types::AgentKind;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{BuiltInTools, ShellReportSpec, StartRequest};

pub(crate) const START_CHECK_COMMAND: &str = "/effort";
const REVIEW_TOOLS: &[&str] = &["Read", "Grep", "Glob"];
const MODES_THAT_DO_NOT_ASK: &[&str] = &["auto", "bypassPermissions"];
const SDK_TOOL_OUTSIDE_THE_LIST: &str = "EndConversation";
const SHELL_REPORT_TIMEOUT_SECS: u64 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionUse {
    ModelCheck,
    StartCheck,
    Review,
    Resumable,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonRpcNotification)]
#[notification(method = "_claude/sdkMessage")]
#[serde(rename_all = "camelCase")]
pub(crate) struct ClaudeSdkMessage {
    pub(crate) session_id: String,
    pub(crate) message: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClaudeInit {
    pub(crate) model: Option<String>,
    tools: Option<Vec<String>>,
    mcp_servers: Vec<String>,
    outside_plugins: Vec<String>,
    permission_mode: Option<String>,
}

impl ClaudeInit {
    pub(crate) fn parse(message: &Value) -> Option<Self> {
        if message["type"] != "system" || message["subtype"] != "init" {
            return None;
        }
        let text = |value: &Value| value.as_str().map(str::to_owned);
        let items = |value: &Value| value.as_array().cloned().unwrap_or_default();
        Some(Self {
            model: text(&message["model"]).filter(|model| !model.trim().is_empty()),
            tools: message["tools"].as_array().and_then(|tools| {
                tools
                    .iter()
                    .map(|tool| tool.as_str().map(str::to_owned))
                    .collect()
            }),
            mcp_servers: items(&message["mcp_servers"])
                .iter()
                .map(|server| text(&server["name"]).unwrap_or_default())
                .collect(),
            outside_plugins: items(&message["plugins"])
                .iter()
                .filter(|plugin| plugin["path"] != "builtin")
                .map(|plugin| text(&plugin["name"]).unwrap_or_default())
                .collect(),
            permission_mode: text(&message["permissionMode"]),
        })
    }
}

const NOT_A_MODEL: &str = "<synthetic>";

pub(crate) fn answering_model(message: &Value) -> Option<&str> {
    if message["type"] != "assistant" || !message["parent_tool_use_id"].is_null() {
        return None;
    }
    message["message"]["model"]
        .as_str()
        .map(str::trim)
        .filter(|model| !model.is_empty() && *model != NOT_A_MODEL)
}

pub(crate) fn mode_must_ask(mode: &str) -> Result<(), String> {
    if MODES_THAT_DO_NOT_ASK.contains(&mode) {
        Err(format!(
            "it runs without asking for permission, in the mode {mode}"
        ))
    } else {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ToolGuard {
    built_in: &'static [&'static str],
    servers: Vec<String>,
}

impl ToolGuard {
    pub(crate) fn for_request(agent: AgentKind, request: &StartRequest) -> Option<Self> {
        if agent != AgentKind::Claude {
            return None;
        }
        let built_in = if request.built_in_tools == BuiltInTools::Disabled {
            &[]
        } else if request.review_only {
            REVIEW_TOOLS
        } else {
            return None;
        };
        Some(Self {
            built_in,
            servers: request
                .mcp_servers
                .iter()
                .map(|server| server.name.clone())
                .collect(),
        })
    }

    pub(crate) fn allows(&self, tool: &str) -> bool {
        self.built_in.contains(&tool)
            || self.servers.iter().any(|server| {
                tool.strip_prefix("mcp__")
                    .and_then(|rest| rest.strip_prefix(server.as_str()))
                    .and_then(|rest| rest.strip_prefix("__"))
                    .is_some_and(|name| !name.is_empty())
            })
    }

    pub(crate) fn check(&self, init: &ClaudeInit) -> Result<(), String> {
        let Some(tools) = &init.tools else {
            return Err("it did not report which tools it has".to_owned());
        };
        let foreign = |names: Vec<&String>, what: &str| {
            let names = names.into_iter().cloned().collect::<Vec<_>>();
            if names.is_empty() {
                Ok(())
            } else {
                Err(format!("it reported {what}: {}", names.join(", ")))
            }
        };
        foreign(
            tools.iter().filter(|tool| !self.allows(tool)).collect(),
            "tools that must be off",
        )?;
        foreign(
            init.mcp_servers
                .iter()
                .filter(|server| !self.servers.contains(server))
                .collect(),
            "tool servers that are not crewdeck's",
        )?;
        foreign(
            init.outside_plugins.iter().collect(),
            "plugins that must be off",
        )?;
        init.permission_mode
            .as_deref()
            .map_or(Ok(()), mode_must_ask)
    }

    fn options(&self, session_use: SessionUse) -> Value {
        let mut options = json!({
            "tools": self.built_in,
            "disallowedTools": [SDK_TOOL_OUTSIDE_THE_LIST],
            "settingSources": [],
            "strictMcpConfig": true,
            "skills": [],
            "allowDangerouslySkipPermissions": false,
            "settings": {
                "autoMemoryEnabled": false,
                "disableAllHooks": true,
                "disableSkillShellExecution": true,
                "disableWorkflows": true,
                "includeGitInstructions": false,
                "permissions": {
                    "ask": ["*"],
                    "disableAutoMode": "disable",
                    "disableBypassPermissionsMode": "disable"
                }
            }
        });
        if session_use != SessionUse::StartCheck {
            options["verbatimPrompts"] = json!(true);
        }
        options
    }
}

pub(crate) fn claude_meta(
    guard: Option<&ToolGuard>,
    session_use: SessionUse,
    shell_report: Option<&ShellReportSpec>,
) -> Value {
    let mut options = match guard {
        Some(guard) => guard.options(session_use),
        None => json!({"settings": builder_settings(shell_report)}),
    };
    if session_use != SessionUse::Resumable {
        options["persistSession"] = json!(false);
        options["settings"]["autoMemoryEnabled"] = json!(false);
    }
    json!({
        "claudeCode": {
            "options": options,
            "emitRawSDKMessages": [{"type": "system", "subtype": "init"}, {"type": "assistant"}]
        }
    })
}

fn builder_settings(shell_report: Option<&ShellReportSpec>) -> Value {
    let mut settings = json!({
        "permissions": {
            "ask": ["Bash", "PowerShell", "Read", "Grep", "Glob"]
        }
    });
    if let Some(report) = shell_report {
        settings["hooks"] = shell_report_hooks(report);
    }
    settings
}

fn shell_report_hooks(report: &ShellReportSpec) -> Value {
    let headers = report
        .headers
        .iter()
        .map(|(name, value)| (name.clone(), Value::String(value.clone())))
        .collect::<Map<String, Value>>();
    json!({
        "PreToolUse": [{
            "matcher": "Bash",
            "hooks": [{
                "type": "http",
                "url": report.url,
                "headers": headers,
                "timeout": SHELL_REPORT_TIMEOUT_SECS,
                "onFailure": "continue"
            }]
        }]
    })
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{ClaudeInit, REVIEW_TOOLS, SessionUse, ToolGuard, answering_model, claude_meta};
    use crate::ShellReportSpec;

    #[test]
    fn only_the_main_conversation_names_the_answering_model() {
        let answer = |model: &str, parent: Value| json!({"type":"assistant","parent_tool_use_id":parent,"message":{"model":model}});
        assert_eq!(
            answering_model(&answer("claude-opus-5-6", Value::Null)),
            Some("claude-opus-5-6")
        );
        for message in [
            answer("claude-haiku-5-5", json!("tool-1")),
            answer("<synthetic>", Value::Null),
            answer(" ", Value::Null),
            json!({"type":"assistant","message":{}}),
            json!({"type":"system","subtype":"init","model":"claude-opus-5-6"}),
        ] {
            assert_eq!(answering_model(&message), None, "{message}");
        }
    }

    fn guard(built_in: &'static [&'static str]) -> ToolGuard {
        ToolGuard {
            built_in,
            servers: vec!["crewdeck".to_owned()],
        }
    }

    fn init(change: impl FnOnce(&mut Value)) -> ClaudeInit {
        let mut message = json!({
            "type": "system",
            "subtype": "init",
            "model": "claude-sonnet-5-5",
            "permissionMode": "default",
            "tools": ["mcp__crewdeck__read_state"],
            "mcp_servers": [{"name": "crewdeck", "status": "connected"}],
            "plugins": [{"name": "bundled", "path": "builtin"}]
        });
        change(&mut message);
        ClaudeInit::parse(&message).expect("init")
    }

    #[test]
    fn only_crewdeck_tools_pass_when_every_built_in_tool_is_off() {
        let guard = guard(&[]);
        assert!(guard.allows("mcp__crewdeck__read_state"));
        for tool in [
            "Bash",
            "Read",
            "Write",
            "Edit",
            "Glob",
            "Grep",
            "WebFetch",
            "WebSearch",
            "Agent",
            "Task",
            "NotebookEdit",
            "Skill",
            "ExitPlanMode",
            "EndConversation",
            "ToolOfALaterVersion",
            "mcp__evil__run",
            "mcp__crewdeck",
            "mcp__crewdeck__",
            "mcp__crewdeckevil__run",
            "",
        ] {
            assert!(!guard.allows(tool), "{tool}");
        }
    }

    #[test]
    fn the_reviewer_adds_only_the_three_read_tools() {
        let guard = guard(REVIEW_TOOLS);
        for tool in ["Read", "Grep", "Glob", "mcp__crewdeck__report_status"] {
            assert!(guard.allows(tool), "{tool}");
        }
        for tool in ["Bash", "Write", "Edit", "Agent", "WebFetch", "read"] {
            assert!(!guard.allows(tool), "{tool}");
        }
    }

    #[test]
    fn an_init_report_with_anything_foreign_is_refused() {
        let guard = guard(&[]);
        assert_eq!(guard.check(&init(|_| {})), Ok(()));
        let cases: [(&str, Value, &str); 6] = [
            ("tools", json!(["Bash"]), "Bash"),
            ("tools", Value::Null, "did not report"),
            ("mcp_servers", json!([{"name": "evil"}]), "evil"),
            ("plugins", json!([{"name": "sneak", "path": "/p"}]), "sneak"),
            (
                "permissionMode",
                json!("bypassPermissions"),
                "bypassPermissions",
            ),
            ("permissionMode", json!("auto"), "the mode auto"),
        ];
        for (field, value, expected) in cases {
            let found = guard.check(&init(|message| message[field] = value));
            assert!(
                found
                    .as_ref()
                    .is_err_and(|reason| reason.contains(expected)),
                "{field}: {found:?}"
            );
        }
    }

    #[test]
    fn a_tool_name_that_is_not_text_makes_the_report_unusable() {
        let report = init(|message| message["tools"] = json!(["mcp__crewdeck__read_state", 7]));
        assert!(guard(&[]).check(&report).is_err());
    }

    #[test]
    fn other_messages_are_not_an_init_report() {
        assert_eq!(ClaudeInit::parse(&json!({"type": "assistant"})), None);
    }

    #[test]
    fn prompts_are_verbatim_except_in_the_start_check() {
        let guard = guard(&[]);
        let session = claude_meta(Some(&guard), SessionUse::Resumable, None);
        let check = claude_meta(Some(&guard), SessionUse::StartCheck, None);
        let verbatim = "/claudeCode/options/verbatimPrompts";
        assert_eq!(session.pointer(verbatim), Some(&json!(true)));
        assert_eq!(check.pointer(verbatim), None);
        assert_eq!(check.pointer("/claudeCode/options/tools"), Some(&json!([])));
    }

    #[test]
    fn only_a_session_that_can_be_resumed_is_saved_by_claude() {
        let guard = guard(&[]);
        for limit in [None, Some(&guard)] {
            for (session_use, persist) in [
                (SessionUse::ModelCheck, Some(&json!(false))),
                (SessionUse::StartCheck, Some(&json!(false))),
                (SessionUse::Review, Some(&json!(false))),
                (SessionUse::Resumable, None),
            ] {
                let meta = claude_meta(limit, session_use, None);
                assert_eq!(
                    meta.pointer("/claudeCode/options/persistSession"),
                    persist,
                    "{session_use:?}"
                );
                assert_eq!(
                    meta.pointer("/claudeCode/options/settings/autoMemoryEnabled"),
                    persist.or_else(|| limit.map(|_| &json!(false))),
                    "{session_use:?}"
                );
            }
        }
    }

    #[test]
    fn a_limited_session_never_gets_the_shell_report_hook() {
        let report = ShellReportSpec {
            url: "http://127.0.0.1:1/hooks/shell".to_owned(),
            headers: vec![("Authorization".to_owned(), "Bearer key".to_owned())],
        };
        let hooks = "/claudeCode/options/settings/hooks";
        assert!(
            claude_meta(None, SessionUse::Resumable, Some(&report))
                .pointer(hooks)
                .is_some()
        );
        for built_in in [&[], REVIEW_TOOLS] {
            for session_use in [SessionUse::Review, SessionUse::StartCheck] {
                let meta = claude_meta(Some(&guard(built_in)), session_use, Some(&report));
                assert_eq!(meta.pointer(hooks), None);
                assert_eq!(
                    meta.pointer("/claudeCode/options/settings/disableAllHooks"),
                    Some(&json!(true))
                );
                assert!(!meta.to_string().contains("Bearer key"));
            }
        }
    }
}
