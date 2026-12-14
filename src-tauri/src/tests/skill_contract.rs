use crate::domain::{ToolId, skill::SkillSyncRequest};
use uuid::Uuid;

#[test]
fn skill_sync_request_validates_identity_revision_and_confirmation() {
    let request = SkillSyncRequest {
        operation_id: Uuid::new_v4(),
        skill_id: Uuid::new_v4(),
        tool_id: ToolId::Codex,
        expected_revision: 2,
        confirm: true,
    };
    request.validate().unwrap();

    let mut invalid = request.clone();
    invalid.skill_id = Uuid::nil();
    assert!(invalid.validate().is_err());

    let mut invalid = request.clone();
    invalid.expected_revision = i64::MAX as u64 + 1;
    assert!(invalid.validate().is_err());

    let mut invalid = request;
    invalid.confirm = false;
    assert!(invalid.validate().is_err());
}

#[test]
fn skill_sync_request_schema_rejects_unknown_fields() {
    let value = serde_json::json!({
        "operationId": Uuid::new_v4(),
        "skillId": Uuid::new_v4(),
        "toolId": "codex",
        "expectedRevision": 1,
        "confirm": true,
        "targetPath": "must-not-be-accepted"
    });
    assert!(serde_json::from_value::<SkillSyncRequest>(value).is_err());
}
