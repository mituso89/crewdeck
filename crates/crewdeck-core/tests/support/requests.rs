use crewdeck_types::{CoreCommand, CoreRequest, DeviceId, RequestId};

pub(crate) fn numbered(device_id: DeviceId, command: CoreCommand) -> CoreRequest {
    CoreRequest {
        id: RequestId::new(),
        device_id,
        command,
    }
}
