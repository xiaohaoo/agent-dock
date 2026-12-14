use super::*;
use crate::{
    application::{
        portable_export_service::{PortableExportRuntime, PortableExportService},
        portable_preview_service::{PortablePreviewService, PortablePreviewStore},
        portable_snapshot_service::PortableSnapshotService,
    },
    domain::{
        credential::CredentialRef, export_safety::ExportContentGuard, portable_export::*,
        portable_preview::PortablePreviewInput,
    },
};
use base64::Engine;
use rusqlite::params;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio_util::sync::CancellationToken;

const SECRET: &[u8] = b"opaque-export-fixture-credential-2048";

pub(super) fn fixture(root: &TestRoot) -> (Database, MemoryCredentialStore) {
    let (database, _) = super::portable_snapshot::fixture(root);
    let provider_id: String = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT id FROM providers", [], |row| row.get(0))
        .unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let provider_account = format!("provider/{provider_id}/api_key/{}", Uuid::new_v4());
    let mcp_id: String = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT id FROM mcp_servers", [], |row| row.get(0))
        .unwrap();
    let mcp_account = format!("mcp/{mcp_id}/api_key/{}", Uuid::new_v4());
    {
        let connection = database.connection.lock().unwrap();
        connection
            .execute(
                "UPDATE provider_credentials SET keychain_service='agent-dock',keychain_account=?1",
                [&provider_account],
            )
            .unwrap();
        connection
            .execute(
                "UPDATE mcp_credentials SET keychain_service='agent-dock',keychain_account=?1",
                [&mcp_account],
            )
            .unwrap();
    }
    store
        .0
        .lock()
        .unwrap()
        .insert(provider_account, SECRET.to_vec());
    store.0.lock().unwrap().insert(
        mcp_account,
        b"second-opaque-export-fixture-credential".to_vec(),
    );
    (database, store)
}
fn review(
    database: &Database,
    root: &TestRoot,
    store: &dyn CredentialStore,
    runtime: &PortableExportRuntime,
) -> PortableExportReview {
    PortableExportService::review(
        database,
        &root.paths,
        store,
        runtime.reserve(Uuid::new_v4()).unwrap(),
    )
    .unwrap()
}
fn request(review: &PortableExportReview) -> PortableExportRequest {
    PortableExportRequest {
        operation_id: Uuid::new_v4(),
        review_operation_id: review.operation_id,
        expected_content_sha256: review.content_sha256.clone(),
        confirm: true,
        confirm_no_embedded_credentials: true,
    }
}
fn set_prompt(database: &Database, content: &str) {
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE prompts SET content=?1,revision=revision+1",
            [content],
        )
        .unwrap();
}

#[test]
fn portable_export_real_complete_archive_roundtrips_into_read_only_preview_without_credentials_or_local_files()
 {
    let root = TestRoot::new();
    let (database, store) = fixture(&root);
    let runtime = PortableExportRuntime::default();
    let review = review(&database, &root, &store, &runtime);
    assert_eq!(review.object_count, 10);
    assert_eq!(review.resource_count, 2);
    let request = request(&review);
    let archive = PortableExportService::download(
        &database,
        &root.paths,
        &store,
        runtime.reserve(request.operation_id).unwrap(),
        &request,
    )
    .unwrap();
    let (_, decoded) = PortableSnapshotService::decode(
        &archive.archive,
        &archive.archive_sha256,
        &CancellationToken::new(),
    )
    .unwrap();
    assert_eq!(decoded.resource_map.len(), 2);
    let json = serde_json::to_string(&decoded.snapshot).unwrap();
    assert!(!json.contains(std::str::from_utf8(SECRET).unwrap()));
    assert!(!json.contains("keychain"));
    assert_eq!(
        fs::read_dir(&root.paths.sync_archive_dir).unwrap().count(),
        0
    );
    let target = TestRoot::new();
    let target_database = Database::open(&target.paths).unwrap();
    let preview_store = PortablePreviewStore::default();
    let page = PortablePreviewService::run(
        &target_database,
        &target.paths,
        preview_store
            .reserve(PortablePreviewInput {
                operation_id: Uuid::new_v4(),
                archive_sha256: archive.archive_sha256,
            })
            .unwrap(),
        &archive.archive,
    )
    .unwrap();
    assert_eq!(page.counts.added, 10);
    let receipt: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1",
            [request.operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    for excluded in [
        "archive_base64",
        "archiveBase64",
        "SKILL.md",
        "可移植",
        "provider/",
        std::str::from_utf8(SECRET).unwrap(),
    ] {
        assert!(!receipt.contains(excluded));
    }
}

#[test]
fn portable_export_known_credentials_and_encoded_copies_in_prompt_are_rejected_without_echo() {
    let root = TestRoot::new();
    let (database, store) = fixture(&root);
    let runtime = PortableExportRuntime::default();
    for content in [
        std::str::from_utf8(SECRET).unwrap().to_string(),
        base64::engine::general_purpose::STANDARD.encode(SECRET),
        SECRET
            .iter()
            .map(|byte| format!("%{byte:02X}"))
            .collect::<String>(),
    ] {
        set_prompt(&database, &content);
        let id = Uuid::new_v4();
        let error = PortableExportService::review(
            &database,
            &root.paths,
            &store,
            runtime.reserve(id).unwrap(),
        )
        .unwrap_err();
        assert!(matches!(error.code, ErrorCode::CredentialConflict));
        let error_json = serde_json::to_string(&error).unwrap();
        assert!(!error_json.contains(&content));
        assert!(matches!(
            database.operation_status(id).unwrap().status,
            crate::domain::operation::OperationStatus::Failed
        ));
    }
}

#[test]
fn portable_export_auth_syntax_and_argument_pairs_block_unregistered_secrets_but_allow_slot_declarations()
 {
    let guard = ExportContentGuard::new(&[] as &[&[u8]]).unwrap();
    for value in [
        "Authorization: Bearer explicit-fixture",
        "OPENAI_API_KEY = 'explicit-fixture'",
        "--access-token=explicit-fixture",
        "-----BEGIN OPENSSH PRIVATE KEY-----",
        "sk-proj-012345678901234567890123456789",
        "AKIA0123456789ABCDEF",
    ] {
        assert!(guard.inspect_bytes(value.as_bytes()).is_err(), "{value}");
    }
    assert!(
        guard
            .inspect_json(&serde_json::json!(["--api-key", "explicit-fixture"]))
            .is_err()
    );
    assert!(
        guard
            .inspect_json(&serde_json::json!({"API_Key":"explicit-fixture"}))
            .is_err()
    );
    assert!(guard.inspect_json(&serde_json::json!({"credentialSlotList":[{"slot":"api_key","kind":"api_key"}],"description":"Basic usage in Asia"})).is_ok());
    assert!(
        guard
            .inspect_bytes(b"api_key=\"\"\nAuthorization: \n")
            .is_ok()
    );
}

#[test]
fn portable_export_changed_content_and_expired_review_require_new_confirmation() {
    let root = TestRoot::new();
    let (database, store) = fixture(&root);
    let runtime = PortableExportRuntime::default();
    let review = review(&database, &root, &store, &runtime);
    set_prompt(&database, "审查后真实修改");
    let request = request(&review);
    let error = PortableExportService::download(
        &database,
        &root.paths,
        &store,
        runtime.reserve(request.operation_id).unwrap(),
        &request,
    )
    .err()
    .unwrap();
    assert!(matches!(error.code, ErrorCode::ExternalModified));
    database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.receipt.summary.createdAt',1,'$.receipt.summary.expiresAt',600001) WHERE operation_id=?1",[review.operation_id.to_string()]).unwrap();
    assert!(matches!(
        database
            .portable_export_review_receipt(review.operation_id)
            .unwrap_err()
            .code,
        ErrorCode::ExternalModified
    ));
}

#[test]
fn portable_export_missing_keychain_and_pending_credentials_cannot_be_skipped() {
    let root = TestRoot::new();
    let (database, store) = fixture(&root);
    let runtime = PortableExportRuntime::default();
    store.0.lock().unwrap().clear();
    let error = PortableExportService::review(
        &database,
        &root.paths,
        &store,
        runtime.reserve(Uuid::new_v4()).unwrap(),
    )
    .unwrap_err();
    assert!(matches!(error.code, ErrorCode::KeychainUnavailable));
    let operation_id = Uuid::new_v4();
    database.connection.lock().unwrap().execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,created_at,updated_at) VALUES(?1,'credential','app','preparing','running',0,0)",[operation_id.to_string()]).unwrap();
    database.connection.lock().unwrap().execute("INSERT INTO credential_pending_operations(operation_id,owner_kind,owner_id,operation_type,previous_refs_json,target_refs_json,phase,created_at,updated_at) VALUES(?1,'provider',?2,'update','[]','[]','prepared',0,0)",params![operation_id.to_string(),Uuid::new_v4().to_string()]).unwrap();
    assert!(matches!(
        database.export_credential_inventory().err().unwrap().code,
        ErrorCode::RecoveryRequired
    ));
}

#[test]
fn portable_export_runtime_is_serial_cancellation_is_terminal_and_operation_id_is_not_reused() {
    let root = TestRoot::new();
    let (database, store) = fixture(&root);
    let runtime = PortableExportRuntime::default();
    let operation_id = Uuid::new_v4();
    let lease = runtime.reserve(operation_id).unwrap();
    assert!(matches!(
        runtime.reserve(Uuid::new_v4()).err().unwrap().code,
        ErrorCode::LockBusy
    ));
    runtime.cancel_registered(operation_id).unwrap();
    let error = PortableExportService::review(&database, &root.paths, &store, lease).unwrap_err();
    assert!(matches!(error.code, ErrorCode::Cancelled));
    assert!(matches!(
        database.operation_status(operation_id).unwrap().status,
        crate::domain::operation::OperationStatus::Cancelled
    ));
    assert!(matches!(
        PortableExportService::review(
            &database,
            &root.paths,
            &store,
            runtime.reserve(operation_id).unwrap()
        )
        .unwrap_err()
        .code,
        ErrorCode::OperationIdConflict
    ));
    assert!(runtime.reserve(Uuid::new_v4()).is_ok());
}

#[test]
fn portable_export_commit_failure_returns_no_artifact_and_startup_marks_interrupted() {
    let root = TestRoot::new();
    let (database, store) = fixture(&root);
    let runtime = PortableExportRuntime::default();
    let review = review(&database, &root, &store, &runtime);
    database.connection.lock().unwrap().execute_batch("CREATE TEMP TRIGGER fail_export_finish BEFORE UPDATE ON operations WHEN NEW.status='completed' AND json_extract(NEW.cursor_json,'$.action')='portable_export_download' BEGIN SELECT RAISE(ABORT,'explicit export commit failure'); END;").unwrap();
    let request = request(&review);
    assert!(
        PortableExportService::download(
            &database,
            &root.paths,
            &store,
            runtime.reserve(request.operation_id).unwrap(),
            &request
        )
        .is_err()
    );
    assert_eq!(database.recover_portable_exports().unwrap(), 1);
    assert_eq!(database.recover_portable_exports().unwrap(), 0);
    assert!(matches!(
        database
            .operation_status(request.operation_id)
            .unwrap()
            .status,
        crate::domain::operation::OperationStatus::Failed
    ));
    assert_eq!(
        fs::read_dir(&root.paths.sync_archive_dir).unwrap().count(),
        0
    );
}

#[test]
fn portable_export_changed_external_keychain_value_is_not_accepted_as_stable() {
    struct ChangingStore {
        calls: AtomicUsize,
    }
    impl CredentialStore for ChangingStore {
        fn get(&self, _: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(Some(SecretValue::new(if call < 2 {
                b"original-opaque-fixture".to_vec()
            } else {
                b"changed-opaque-fixture".to_vec()
            })))
        }
        fn set(&self, _: &CredentialRef, _: &SecretValue) -> Result<(), CommandError> {
            unreachable!()
        }
        fn delete(&self, _: &CredentialRef) -> Result<(), CommandError> {
            unreachable!()
        }
    }
    let root = TestRoot::new();
    let (database, _) = fixture(&root);
    let runtime = PortableExportRuntime::default();
    let error = PortableExportService::review(
        &database,
        &root.paths,
        &ChangingStore {
            calls: AtomicUsize::new(0),
        },
        runtime.reserve(Uuid::new_v4()).unwrap(),
    )
    .unwrap_err();
    assert!(matches!(error.code, ErrorCode::ExternalModified));
}

#[test]
fn portable_export_request_cannot_bypass_user_confirmation_or_review_identity() {
    let root = TestRoot::new();
    let (database, store) = fixture(&root);
    let runtime = PortableExportRuntime::default();
    let review = review(&database, &root, &store, &runtime);
    let mut request = request(&review);
    request.confirm_no_embedded_credentials = false;
    assert!(request.validate().is_err());
    request.confirm_no_embedded_credentials = true;
    request.operation_id = request.review_operation_id;
    assert!(request.validate().is_err());
    request.operation_id = Uuid::new_v4();
    request.expected_content_sha256 = "A".repeat(64);
    assert!(request.validate().is_err());
}

#[test]
fn portable_export_binary_skill_files_are_checked_after_real_rescan() {
    let root = TestRoot::new();
    let (database, store) = fixture(&root);
    let runtime = PortableExportRuntime::default();
    let skill_id: String = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT id FROM skills", [], |row| row.get(0))
        .unwrap();
    let utf16 = std::str::from_utf8(SECRET)
        .unwrap()
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    for byte_array in [
        SECRET.to_vec(),
        utf16,
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(SECRET)
            .into_bytes(),
    ] {
        fs::write(
            root.paths
                .skills_dir
                .join(&skill_id)
                .join("binary-fixture.bin"),
            byte_array,
        )
        .unwrap();
        crate::application::skill_service::SkillService::scan(
            &database,
            &root.paths,
            &crate::domain::skill::SkillScanRequest {
                operation_id: Uuid::new_v4(),
                confirm: true,
            },
        )
        .unwrap();
        let error = PortableExportService::review(
            &database,
            &root.paths,
            &store,
            runtime.reserve(Uuid::new_v4()).unwrap(),
        )
        .unwrap_err();
        assert!(matches!(error.code, ErrorCode::CredentialConflict));
        assert!(!error.message.contains("binary-fixture"));
    }
}

#[test]
fn portable_export_route_and_sync_credentials_are_checked_even_when_not_in_snapshot_dto() {
    use crate::domain::credential::{CredentialBinding, CredentialKind};
    use crate::domain::sync_target::{SyncTargetConfig, SyncTargetRecord, WebdavAuth};
    let root = TestRoot::new();
    let (database, store) = fixture(&root);
    let runtime = PortableExportRuntime::default();
    let route_account = format!("route/codex/{}", Uuid::new_v4());
    database.connection.lock().unwrap().execute("INSERT INTO route_credentials(tool_id,auth_mode,keychain_service,keychain_account,revision,updated_at) VALUES('codex','header_token','agent-dock',?1,1,0)",[&route_account]).unwrap();
    store.0.lock().unwrap().insert(
        route_account,
        b"route-export-fixture-opaque-secret".to_vec(),
    );
    let target_id = Uuid::new_v4();
    let sync_account = format!("sync/{target_id}/token/{}", Uuid::new_v4());
    let record = SyncTargetRecord {
        name: "检查夹具".into(),
        config: SyncTargetConfig::Webdav {
            endpoint_url: "https://sync.example.com/dav/".into(),
            auth: WebdavAuth::Bearer,
            username: String::new(),
        },
        credential_ref_list: vec![CredentialBinding {
            kind: CredentialKind::OauthAccessToken,
            slot: "token".into(),
            reference: CredentialRef {
                service: "agent-dock".into(),
                account: sync_account.clone(),
            },
        }],
    };
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO settings(key,value_json,revision,updated_at) VALUES(?1,?2,1,0)",
            params![
                format!("sync.target.{target_id}"),
                serde_json::to_string(&record).unwrap()
            ],
        )
        .unwrap();
    store
        .0
        .lock()
        .unwrap()
        .insert(sync_account, b"sync-export-fixture-opaque-secret".to_vec());
    assert_eq!(
        database
            .export_credential_inventory()
            .unwrap()
            .reference_list
            .len(),
        4
    );
    for content in [
        "route-export-fixture-opaque-secret",
        "sync-export-fixture-opaque-secret",
    ] {
        set_prompt(&database, content);
        assert!(matches!(
            PortableExportService::review(
                &database,
                &root.paths,
                &store,
                runtime.reserve(Uuid::new_v4()).unwrap()
            )
            .unwrap_err()
            .code,
            ErrorCode::CredentialConflict
        ));
    }
}

#[test]
fn portable_export_empty_database_and_user_confirmation_produce_complete_three_entry_archive() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    let runtime = PortableExportRuntime::default();
    let review = review(&database, &root, &store, &runtime);
    assert_eq!(review.object_count, 0);
    assert_eq!(review.resource_bytes, 0);
    let request = request(&review);
    let archive = PortableExportService::download(
        &database,
        &root.paths,
        &store,
        runtime.reserve(request.operation_id).unwrap(),
        &request,
    )
    .unwrap();
    let zip = zip::ZipArchive::new(std::io::Cursor::new(&archive.archive)).unwrap();
    assert_eq!(zip.len(), 3);
    assert!(
        PortableSnapshotService::decode(
            &archive.archive,
            &archive.archive_sha256,
            &CancellationToken::new()
        )
        .is_ok()
    );
}

#[test]
fn portable_export_persisted_cancel_wins_over_late_success_receipt() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let operation_id = Uuid::new_v4();
    database
        .portable_export_prepare(operation_id, "portable_export_review")
        .unwrap();
    database.request_operation_cancel(operation_id).unwrap();
    let now = crate::domain::unix_millis().unwrap();
    let review = PortableExportReview {
        operation_id,
        content_sha256: "a".repeat(64),
        object_count: 0,
        resource_count: 0,
        resource_bytes: 0,
        created_at: now,
        expires_at: now + 600000,
    };
    assert!(matches!(
        database
            .portable_export_finish(
                operation_id,
                Some(&PortableExportReceipt::Review(review)),
                None
            )
            .unwrap_err()
            .code,
        ErrorCode::Cancelled
    ));
    assert!(matches!(
        database.operation_status(operation_id).unwrap().status,
        crate::domain::operation::OperationStatus::Cancelled
    ));
}

#[test]
fn portable_export_changed_credential_inventory_and_exhausted_scan_budget_stop_before_artifact() {
    struct InventoryChangingStore<'a> {
        database: &'a Database,
        calls: AtomicUsize,
    }
    impl CredentialStore for InventoryChangingStore<'_> {
        fn get(&self, _: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                self.database
                    .connection
                    .lock()
                    .unwrap()
                    .execute("UPDATE provider_credentials SET revision=revision+1", [])
                    .unwrap();
            }
            Ok(Some(SecretValue::new(
                b"stable-inventory-fixture-key".to_vec(),
            )))
        }
        fn set(&self, _: &CredentialRef, _: &SecretValue) -> Result<(), CommandError> {
            unreachable!()
        }
        fn delete(&self, _: &CredentialRef) -> Result<(), CommandError> {
            unreachable!()
        }
    }
    let root = TestRoot::new();
    let (database, store) = fixture(&root);
    let runtime = PortableExportRuntime::default();
    let error = PortableExportService::review(
        &database,
        &root.paths,
        &InventoryChangingStore {
            database: &database,
            calls: AtomicUsize::new(0),
        },
        runtime.reserve(Uuid::new_v4()).unwrap(),
    )
    .unwrap_err();
    assert!(matches!(error.code, ErrorCode::ExternalModified));
    let provider_id: String = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT id FROM providers", [], |row| row.get(0))
        .unwrap();
    for kind in ["oauth_access_token", "oauth_refresh_token"] {
        let account = format!("provider/{provider_id}/{kind}/{}", Uuid::new_v4());
        database.connection.lock().unwrap().execute("INSERT INTO provider_credentials(provider_id,credential_kind,slot,keychain_service,keychain_account,updated_at) VALUES(?1,?2,'','agent-dock',?3,0)",params![provider_id,kind,account]).unwrap();
        store
            .0
            .lock()
            .unwrap()
            .insert(account, vec![b'Q'; 64 * 1024]);
    }
    for (index, secret) in store.0.lock().unwrap().values_mut().enumerate() {
        *secret = vec![b'A' + index as u8; 64 * 1024];
    }
    let error = PortableExportService::review(
        &database,
        &root.paths,
        &store,
        runtime.reserve(Uuid::new_v4()).unwrap(),
    )
    .unwrap_err();
    assert!(matches!(error.code, ErrorCode::BodyTooLarge));
    assert_eq!(
        fs::read_dir(&root.paths.sync_archive_dir).unwrap().count(),
        0
    );
}
