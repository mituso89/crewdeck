use std::sync::Arc;

use crewdeck_acp::Credentials;
use crewdeck_core::{CredentialSource, MemorySecretStore, SecretStore, StoreCredentials};
use crewdeck_store::Store;
use crewdeck_types::{AgentKind, ClaudeSignIn};

#[tokio::test]
async fn store_credentials_use_the_saved_key_only_for_claude_api_key_sign_in() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path().join("crewdeck.db")).unwrap());
    let memory = Arc::new(MemorySecretStore::default());
    let secrets: Arc<dyn SecretStore> = Arc::<MemorySecretStore>::clone(&memory);
    let source = StoreCredentials::new(Arc::clone(&store), secrets);

    assert!(matches!(
        source.credentials(AgentKind::Claude),
        Ok(Credentials::AgentLogin)
    ));
    assert!(matches!(
        source.credentials(AgentKind::Devin),
        Ok(Credentials::AgentLogin)
    ));
    store
        .writer()
        .set_claude_sign_in(ClaudeSignIn::ApiKey)
        .await
        .unwrap();
    let missing = source.credentials(AgentKind::Claude).unwrap_err();
    assert!(missing.contains("no key is saved"), "{missing}");
    memory.set("sk-ant-test").unwrap();
    assert!(matches!(
        source.credentials(AgentKind::Claude),
        Ok(Credentials::AnthropicApiKey(_))
    ));
    assert!(matches!(
        source.credentials(AgentKind::Codex),
        Ok(Credentials::AgentLogin)
    ));
    store.close().await;
}
