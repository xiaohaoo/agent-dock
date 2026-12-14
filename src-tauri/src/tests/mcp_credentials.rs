use super::*;
use crate::application::{
    credential_input::CredentialInputStore, mcp_credential_service::McpCredentialService,
    mcp_service::McpService,
};
use crate::domain::mcp::{
    McpConfig, McpCredentialEdit, McpCredentialInputRequest, McpCredentialSlot,
    McpCredentialUpdateRequest, McpWriteRequest,
};
use crate::platform::credential::{CredentialStore, SecretValue};
use std::collections::HashMap;
use std::sync::Mutex;
use uuid::Uuid;

#[derive(Default)]
struct MemoryCredentialStore {
    value_map: Mutex<HashMap<String, Vec<u8>>>,
}

impl CredentialStore for MemoryCredentialStore {
    fn get(
        &self,
        reference: &crate::domain::credential::CredentialRef,
    ) -> Result<Option<SecretValue>, crate::domain::CommandError> {
        Ok(self
            .value_map
            .lock()
            .unwrap()
            .get(&reference.account)
            .cloned()
            .map(SecretValue::new))
    }

    fn set(
        &self,
        reference: &crate::domain::credential::CredentialRef,
        value: &SecretValue,
    ) -> Result<(), crate::domain::CommandError> {
        self.value_map
            .lock()
            .unwrap()
            .insert(reference.account.clone(), value.bytes().to_vec());
        Ok(())
    }

    fn delete(
        &self,
        reference: &crate::domain::credential::CredentialRef,
    ) -> Result<(), crate::domain::CommandError> {
        self.value_map.lock().unwrap().remove(&reference.account);
        Ok(())
    }
}

fn create_mcp(database: &Database) -> crate::domain::mcp::McpView {
    McpService::save(
        database,
        &MemoryCredentialStore(Mutex::new(HashMap::new())),
        &McpWriteRequest {
            operation_id: Uuid::new_v4(),
            mcp_id: None,
            expected_revision: 0,
            name: "凭据 MCP".into(),
            description: None,
            config: McpConfig {
                command: Some("mcp-server".into()),
                argument_list: Vec::new(),
                url: None,
                credential_slot_list: vec![McpCredentialSlot {
                    slot: "api_key".into(),
                    kind: "api_key".into(),
                }],
                native_options: None,
            },
            binding_patch_list: Vec::new(),
            confirm: true,
        },
    )
    .unwrap()
}

#[test]
fn mcp_credentials_use_keychain_reference_and_cas_revision() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let mcp = create_mcp(&database);
    let input_store = CredentialInputStore::default();
    let store = MemoryCredentialStore::default();
    let input = input_store
        .prepare_mcp(McpCredentialInputRequest {
            mcp_id: mcp.mcp_id,
            expected_revision: mcp.revision,
            kind: crate::domain::credential::CredentialKind::ApiKey,
            slot: "api_key".into(),
        })
        .unwrap();
    input_store.upload(input, b"mcp-secret").unwrap();
    let result = McpCredentialService::update(
        &database,
        &store,
        &input_store,
        McpCredentialUpdateRequest {
            operation_id: Uuid::new_v4(),
            mcp_id: mcp.mcp_id,
            expected_revision: mcp.revision,
            change_list: vec![McpCredentialEdit::Set {
                kind: crate::domain::credential::CredentialKind::ApiKey,
                slot: "api_key".into(),
                input_handle: input,
            }],
            confirm: true,
        },
    )
    .unwrap();
    assert_eq!(result.revision, 1);
    let status = McpCredentialService::status(&database, &store, mcp.mcp_id).unwrap();
    assert!(status.slot_list[0].readable);
    let reference_list = database.mcp_credential_refs(mcp.mcp_id).unwrap();
    assert_eq!(reference_list.len(), 1);
    assert!(
        reference_list[0]
            .reference
            .account
            .starts_with(&format!("mcp/{}/api_key/", mcp.mcp_id))
    );
    let config_json: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT config_json FROM mcp_servers WHERE id=?1",
            [mcp.mcp_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!config_json.contains("mcp-secret"));
}

#[test]
fn mcp_credential_clear_and_delete_remove_keychain_entries() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let mcp = create_mcp(&database);
    let input_store = CredentialInputStore::default();
    let store = MemoryCredentialStore::default();
    let input = input_store
        .prepare_mcp(McpCredentialInputRequest {
            mcp_id: mcp.mcp_id,
            expected_revision: 0,
            kind: crate::domain::credential::CredentialKind::ApiKey,
            slot: "api_key".into(),
        })
        .unwrap();
    input_store.upload(input, b"delete-me").unwrap();
    McpCredentialService::update(
        &database,
        &store,
        &input_store,
        McpCredentialUpdateRequest {
            operation_id: Uuid::new_v4(),
            mcp_id: mcp.mcp_id,
            expected_revision: 0,
            change_list: vec![McpCredentialEdit::Set {
                kind: crate::domain::credential::CredentialKind::ApiKey,
                slot: "api_key".into(),
                input_handle: input,
            }],
            confirm: true,
        },
    )
    .unwrap();
    McpCredentialService::delete(&database, &store, Uuid::new_v4(), mcp.mcp_id, 1, true).unwrap();
    assert!(database.mcp_credential_refs(mcp.mcp_id).unwrap().is_empty());
    assert!(database.mcp_credential_revision(mcp.mcp_id).is_err());
    assert!(store.value_map.lock().unwrap().is_empty());
}
