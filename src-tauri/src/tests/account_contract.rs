use crate::domain::{account::*, credential::CredentialKind};
use uuid::Uuid;

#[test]
fn account_requests_validate_provider_timeout_and_credential_slot() {
    let request = AccountAuthenticateRequest {
        operation_id: Uuid::new_v4(),
        provider_id: Uuid::new_v4(),
        credential_slot: AccountCredentialSlot {
            kind: CredentialKind::ApiKey,
            slot: String::new(),
        },
        timeout_seconds: 30,
        confirm: true,
    };
    request.validate().unwrap();

    let mut invalid = request.clone();
    invalid.provider_id = Uuid::nil();
    assert!(invalid.validate().is_err());
    let mut invalid = request.clone();
    invalid.credential_slot.slot = "api key".into();
    assert!(invalid.validate().is_err());
    let mut invalid = request;
    invalid.timeout_seconds = 61;
    assert!(invalid.validate().is_err());
}

#[test]
fn account_request_schema_rejects_unknown_fields() {
    let value = serde_json::json!({
        "operationId": Uuid::new_v4(),
        "providerId": Uuid::new_v4(),
        "credentialSlot": {"kind": "api_key", "slot": ""},
        "timeoutSeconds": 10,
        "confirm": true,
        "token": "must-not-be-accepted"
    });
    assert!(serde_json::from_value::<AccountAuthenticateRequest>(value).is_err());
}
