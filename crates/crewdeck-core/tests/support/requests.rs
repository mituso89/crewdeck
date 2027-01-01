use crewdeck_types::{AddDirection, CoreCommand, CoreRequest, DeviceId, RequestId};

pub(crate) fn numbered(device_id: DeviceId, command: CoreCommand) -> CoreRequest {
    CoreRequest {
        id: RequestId::new(),
        device_id,
        command,
    }
}

pub(crate) fn direction(text: &str) -> CoreCommand {
    CoreCommand::AddDirection(AddDirection {
        project_id: None,
        text: text.to_owned(),
    })
}
