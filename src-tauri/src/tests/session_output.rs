use super::*;
use crate::domain::session::SessionEventCopyRequest;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) fn fixture() -> (
    TestRoot,
    Database,
    MemoryCredentialStore,
    SessionEventCopyRequest,
) {
    let root = TestRoot::new();
    let (database, store) = super::portable_export::fixture(&root);
    let request = SessionEventCopyRequest {
        session_id: Uuid::new_v4(),
        message_id: Uuid::new_v4(),
    };
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO sessions(id,tool_id,source_session_id,source_path,title,updated_at) VALUES(?1,'codex','output-fixture','output-fixture','出口检查',0)", [request.session_id.to_string()])?;
        transaction.execute("INSERT INTO session_messages(id,session_id,sequence,message_type,content,metadata_json) VALUES(?1,?2,0,'text','current-body',?3)", rusqlite::params![request.message_id.to_string(),request.session_id.to_string(),r#"{"name":"read_file","authorization":"Bearer removed-fixture","path":"README.md"}"#])?;
        Ok(())
    }).unwrap();
    (root, database, store, request)
}

#[test]
fn session_output_event_uses_current_scoped_message_and_preserves_empty_or_redacted_content() {
    let (_root, database, store, request) = fixture();
    for body in [Some("current-body"), Some(""), None] {
        database
            .connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE session_messages SET content=?1 WHERE id=?2",
                rusqlite::params![body, request.message_id.to_string()],
            )
            .unwrap();
        let copied = SessionService::copy_event(&database, &store, &request).unwrap();
        assert_eq!(copied.file_name, "agent-dock-event.txt");
        assert_eq!(copied.byte_size, copied.content.len() as u64);
        assert_eq!(
            copied.content_hash,
            crate::platform::filesystem::sha256_bytes(copied.content.as_bytes())
        );
        match body {
            Some(body) => assert_eq!(copied.content, body),
            None => {
                let metadata: serde_json::Value = serde_json::from_str(&copied.content).unwrap();
                assert_eq!(metadata["authorization"], "<redacted>");
                assert_eq!(metadata["path"], "README.md");
                assert!(!copied.content.contains("removed-fixture"));
            }
        }
        assert_eq!(
            copied.content_hash,
            SessionService::copy_event(&database, &store, &request)
                .unwrap()
                .content_hash
        );
        let exported = SessionService::export_markdown(
            &database,
            &store,
            &SessionExportRequest {
                session_id: request.session_id,
            },
        )
        .unwrap();
        assert!(
            exported.content.contains("<redacted>")
                && !exported.content.contains("removed-fixture")
        );
    }
    let other_session_id = Uuid::new_v4();
    database.connection.lock().unwrap().execute("INSERT INTO sessions(id,tool_id,source_session_id,source_path,updated_at) VALUES(?1,'codex','other-output','other-output',0)", [other_session_id.to_string()]).unwrap();
    assert!(matches!(
        SessionService::copy_event(
            &database,
            &store,
            &SessionEventCopyRequest {
                session_id: other_session_id,
                ..request.clone()
            }
        )
        .unwrap_err()
        .code,
        ErrorCode::NotFound
    ));
    assert!(matches!(
        SessionService::copy_event(
            &database,
            &store,
            &SessionEventCopyRequest {
                message_id: Uuid::new_v4(),
                ..request.clone()
            }
        )
        .unwrap_err()
        .code,
        ErrorCode::NotFound
    ));
    for changed in [
        SessionEventCopyRequest {
            session_id: Uuid::nil(),
            ..request.clone()
        },
        SessionEventCopyRequest {
            message_id: Uuid::nil(),
            ..request.clone()
        },
    ] {
        assert!(matches!(
            SessionService::copy_event(&database, &store, &changed)
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        ));
    }
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "DELETE FROM session_messages WHERE id=?1",
            [request.message_id.to_string()],
        )
        .unwrap();
    assert!(matches!(
        SessionService::copy_event(&database, &store, &request)
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    ));
}

#[test]
fn session_detail_rejects_corrupt_project_identity_instead_of_dropping_attribution() {
    let (_root, database, _store, request) = fixture();
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("PRAGMA foreign_keys = OFF")
        .unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE sessions SET project_id='not-a-uuid' WHERE id=?1",
            [request.session_id.to_string()],
        )
        .unwrap();
    assert!(SessionService::get(&database, request.session_id).is_err());
}

#[test]
fn session_detail_rejects_negative_token_counts_instead_of_dropping_metrics() {
    for column in ["input_tokens", "output_tokens"] {
        let (_root, database, _store, request) = fixture();
        database
            .connection
            .lock()
            .unwrap()
            .execute_batch("PRAGMA ignore_check_constraints = ON")
            .unwrap();
        database
            .connection
            .lock()
            .unwrap()
            .execute(
                &format!("UPDATE sessions SET {column}=-1 WHERE id=?1"),
                [request.session_id.to_string()],
            )
            .unwrap();
        assert!(SessionService::get(&database, request.session_id).is_err());
    }
}

#[test]
fn session_output_download_and_event_reject_current_credentials_and_auth_syntax_without_echo() {
    use base64::Engine;
    let (_root, database, store, request) = fixture();
    let secret =
        String::from_utf8(store.0.lock().unwrap().values().next().unwrap().clone()).unwrap();
    for content in [
        secret.clone(),
        base64::engine::general_purpose::STANDARD.encode(secret.as_bytes()),
        "authorization: Bearer unregistered-fixture".into(),
    ] {
        database
            .connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE session_messages SET content=?1 WHERE id=?2",
                rusqlite::params![content, request.message_id.to_string()],
            )
            .unwrap();
        for error in [
            SessionService::copy_event(&database, &store, &request).unwrap_err(),
            SessionService::export_markdown(
                &database,
                &store,
                &SessionExportRequest {
                    session_id: request.session_id,
                },
            )
            .unwrap_err(),
        ] {
            assert!(matches!(error.code, ErrorCode::CredentialConflict));
            let text = serde_json::to_string(&error).unwrap();
            assert!(!text.contains(&secret) && !text.contains(&content));
        }
    }
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE session_messages SET content='safe' WHERE id=?1",
            [request.message_id.to_string()],
        )
        .unwrap();
    store.0.lock().unwrap().clear();
    for error in [
        SessionService::copy_event(&database, &store, &request).unwrap_err(),
        SessionService::export_markdown(
            &database,
            &store,
            &SessionExportRequest {
                session_id: request.session_id,
            },
        )
        .unwrap_err(),
    ] {
        assert!(matches!(error.code, ErrorCode::KeychainUnavailable));
    }
}

struct RotatingStore {
    store: MemoryCredentialStore,
    read_count: AtomicUsize,
    initial_read_count: usize,
}
impl CredentialStore for RotatingStore {
    fn get(
        &self,
        reference: &crate::domain::credential::CredentialRef,
    ) -> Result<Option<SecretValue>, CommandError> {
        if self.read_count.fetch_add(1, Ordering::SeqCst) < self.initial_read_count {
            self.store.get(reference)
        } else {
            Ok(Some(SecretValue::new(
                b"externally-rotated-fixture".to_vec(),
            )))
        }
    }
    fn set(
        &self,
        reference: &crate::domain::credential::CredentialRef,
        value: &SecretValue,
    ) -> Result<(), CommandError> {
        self.store.set(reference, value)
    }
    fn delete(
        &self,
        reference: &crate::domain::credential::CredentialRef,
    ) -> Result<(), CommandError> {
        self.store.delete(reference)
    }
}

#[test]
fn session_output_rechecks_credentials_before_return_and_releases_lock_after_rejection() {
    for is_event in [true, false] {
        let (_root, database, store, request) = fixture();
        let initial_read_count = store.0.lock().unwrap().len();
        let store = RotatingStore {
            store,
            read_count: AtomicUsize::new(0),
            initial_read_count,
        };
        let error = if is_event {
            SessionService::copy_event(&database, &store, &request)
        } else {
            SessionService::export_markdown(
                &database,
                &store,
                &SessionExportRequest {
                    session_id: request.session_id,
                },
            )
        }
        .unwrap_err();
        assert!(matches!(error.code, ErrorCode::ExternalModified));
        assert_eq!(
            store.read_count.load(Ordering::SeqCst),
            initial_read_count + 1
        );
        assert!(database.credential_write_lock.try_lock().is_ok());
    }
}

#[test]
fn session_output_event_limit_and_credential_lock_do_not_create_partial_outputs() {
    let (_root, database, store, request) = fixture();
    let lock = database.credential_write_lock.lock().unwrap();
    for error in [
        SessionService::copy_event(&database, &store, &request).unwrap_err(),
        SessionService::export_markdown(
            &database,
            &store,
            &SessionExportRequest {
                session_id: request.session_id,
            },
        )
        .unwrap_err(),
    ] {
        assert!(matches!(error.code, ErrorCode::LockBusy));
    }
    drop(lock);
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE session_messages SET content=?1 WHERE id=?2",
            rusqlite::params!["x".repeat(17 * 1024 * 1024), request.message_id.to_string()],
        )
        .unwrap();
    assert!(matches!(
        SessionService::copy_event(&database, &store, &request)
            .unwrap_err()
            .code,
        ErrorCode::BodyTooLarge
    ));
    let extra_message_id = Uuid::new_v4();
    database.connection.lock().unwrap().execute("INSERT INTO session_messages(id,session_id,sequence,message_type,content,metadata_json) VALUES(?1,?2,1,'text','separate-event','{}')",rusqlite::params![extra_message_id.to_string(),request.session_id.to_string()]).unwrap();
    assert_eq!(
        SessionService::copy_event(
            &database,
            &store,
            &SessionEventCopyRequest {
                message_id: extra_message_id,
                ..request.clone()
            }
        )
        .unwrap()
        .content,
        "separate-event"
    );
    let exported = SessionService::export_markdown(
        &database,
        &store,
        &SessionExportRequest {
            session_id: request.session_id,
        },
    )
    .unwrap();
    assert!(exported.byte_size > 16 * 1024 * 1024 && exported.content.contains("separate-event"));
    assert!(database.credential_write_lock.try_lock().is_ok());
}
