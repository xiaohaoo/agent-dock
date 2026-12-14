use crate::domain::sync::{ConflictPolicy, SyncDirection, SyncRequest, SyncTarget};
use uuid::Uuid;

fn request() -> SyncRequest {
    SyncRequest {
        operation_id: Uuid::new_v4(),
        expected_revision: 3,
        direction: SyncDirection::Push,
        conflict_policy: ConflictPolicy::PreviewOnly,
        target: SyncTarget::Webdav {
            target_id: Uuid::new_v4(),
        },
        snapshot_id: Uuid::new_v4(),
        confirm: true,
    }
}

#[test]
fn sync_request_requires_registered_target_identity_and_confirmation() {
    request().validate().unwrap();

    let mut invalid = request();
    invalid.expected_revision = i64::MAX as u64 + 1;
    assert!(invalid.validate().is_err());

    let mut invalid = request();
    invalid.snapshot_id = Uuid::nil();
    assert!(invalid.validate().is_err());

    let mut invalid = request();
    invalid.snapshot_id = Uuid::parse_str("00000000-0000-1000-8000-000000000001").unwrap();
    assert!(invalid.validate().is_err());

    let mut invalid = request();
    invalid.target = SyncTarget::S3 {
        target_id: Uuid::nil(),
    };
    assert!(invalid.validate().is_err());

    let mut invalid = request();
    invalid.confirm = false;
    assert!(invalid.validate().is_err());
}

#[test]
fn sync_request_schema_rejects_bare_url_and_unknown_fields() {
    let value = serde_json::json!({
        "operationId": Uuid::new_v4(),
        "expectedRevision": 1,
        "direction": "push",
        "conflictPolicy": "preview_only",
        "target": {"kind": "webdav", "targetId": Uuid::new_v4(), "url": "https://example.invalid"},
        "snapshotId": Uuid::new_v4(),
        "confirm": true
    });
    assert!(serde_json::from_value::<SyncRequest>(value).is_err());
}
