use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Serialize};

use crate::ToolCallInfo;

pub trait PermissionHandler: Send + Sync {
    fn decide<'a>(
        &'a self,
        request: PermissionRequest,
    ) -> Pin<Box<dyn Future<Output = PermissionDecision> + Send + 'a>>;
}

impl<F, Fut> PermissionHandler for F
where
    F: Fn(PermissionRequest) -> Fut + Send + Sync,
    Fut: Future<Output = PermissionDecision> + Send + 'static,
{
    fn decide<'a>(
        &'a self,
        request: PermissionRequest,
    ) -> Pin<Box<dyn Future<Output = PermissionDecision> + Send + 'a>> {
        Box::pin(self(request))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionRequest {
    pub tool_call_id: String,
    pub tool_call: Option<ToolCallInfo>,
    pub command: Option<String>,
    pub rule: Option<String>,
    pub options: Vec<OfferedOption>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PermissionOptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfferedOption {
    pub id: String,
    pub name: String,
    pub kind: PermissionOptionKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PermissionDecision {
    AllowOnce,
    RejectOnce,
    Cancel,
}

#[cfg(test)]
mod tests {
    use crate::{PermissionOptionKind, PermissionRequest, ToolCallInfo, ToolKind, ToolStatus};

    #[test]
    fn permission_contract_types_use_camel_case() {
        let request = PermissionRequest {
            tool_call_id: "call-1".to_owned(),
            tool_call: Some(ToolCallInfo {
                tool_call_id: "call-1".to_owned(),
                title: "touch gate.txt".to_owned(),
                name: None,
                kind: ToolKind::Execute,
                status: ToolStatus::InProgress,
                raw_input: None,
                locations: vec![],
            }),
            command: Some("touch gate.txt".to_owned()),
            rule: None,
            options: vec![crate::OfferedOption {
                id: "allow_once".to_owned(),
                name: "Allow".to_owned(),
                kind: PermissionOptionKind::AllowOnce,
            }],
        };
        let json = serde_json::to_value(&request).unwrap();
        assert_eq!(json["toolCallId"], "call-1");
        assert_eq!(json["toolCall"]["kind"], "execute");
        assert_eq!(json["toolCall"]["status"], "inProgress");
        assert_eq!(json["options"][0]["kind"], "allowOnce");
        let round_trip: PermissionRequest = serde_json::from_value(json).unwrap();
        assert_eq!(round_trip, request);
    }
}
