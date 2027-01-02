use std::path::Path;
use std::sync::Arc;

use crewdeck_core::{CONTROL_FILE, Control, Core, Door, Host};
use crewdeck_types::{CoreRequest, DeviceId, NotificationProblem};
use reqwest::Response;
use serde::Serialize;

pub(crate) struct QuietHost;

impl Host for QuietHost {
    fn notification_problem(&self) -> Option<NotificationProblem> {
        None
    }

    fn follow_assistant_setting(&self, _retry_if_down: bool) {}
}

pub(crate) fn control(data_dir: &Path) -> Control {
    let bytes = std::fs::read(data_dir.join(CONTROL_FILE)).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

pub(crate) async fn send(control: &Control, token: &str, request: &CoreRequest) -> Response {
    post(control, "/request", token, request).await
}

pub(crate) async fn post(
    control: &Control,
    path: &str,
    token: &str,
    body: &impl Serialize,
) -> Response {
    reqwest::Client::new()
        .post(format!("{}{path}", control.url))
        .bearer_auth(token)
        .json(body)
        .send()
        .await
        .unwrap()
}

pub(crate) async fn open_door(core: &Arc<Core>, device_id: DeviceId) -> Door {
    Door::open(Arc::clone(core), device_id).await.unwrap()
}
