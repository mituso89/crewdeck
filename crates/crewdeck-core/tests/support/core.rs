use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use crewdeck_core::{
    AgentProfiles, Core, CoreParts, Host, MemorySecretStore, RemoteAccess, SecretStore,
};
use crewdeck_store::Store;
use crewdeck_types::DeviceId;

pub(crate) fn open_core(data_dir: &Path, host: Arc<dyn Host>) -> Arc<Core> {
    open_core_with_secrets(data_dir, host, Arc::new(MemorySecretStore::default()))
}

pub(crate) fn open_core_with_secrets(
    data_dir: &Path,
    host: Arc<dyn Host>,
    secrets: Arc<dyn SecretStore>,
) -> Arc<Core> {
    Arc::new(Core::new(CoreParts {
        store: Arc::new(Store::open(data_dir.join("crewdeck.db")).unwrap()),
        data_dir: data_dir.to_path_buf(),
        device_id: DeviceId::new(),
        check_root: data_dir.to_path_buf(),
        secrets,
        service_secrets: Arc::new(MemorySecretStore::default()),
        profiles: AgentProfiles::default(),
        check_profiles: HashMap::new(),
        inside_wsl: false,
        remote_access: RemoteAccess::only_from(data_dir.join("policy.json")),
        host,
    }))
}
