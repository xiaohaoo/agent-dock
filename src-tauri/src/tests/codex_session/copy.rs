use super::*;
use crate::{
    application::provider_service::ProviderService,
    domain::credential::CredentialRef,
    platform::credential::{CredentialStore, SecretValue},
};

fn indexed_session() -> (TestRoot, Database, SessionView) {
    let (root, database, source, _) = setup();
    SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    let session = SessionService::search(&database, &query())
        .unwrap()
        .items
        .remove(0);
    let session = database.get_session_complete(session.session_id).unwrap();
    (root, database, session)
}

fn anchor(session: &SessionView) -> Uuid {
    session
        .message_list
        .iter()
        .find(|message| message.message_type == "text")
        .unwrap()
        .message_id
}

#[test]
fn session_copy_complete_turn_reads_unpaged_snapshot_and_excludes_the_next_turn() {
    let (_root, database, source, mut line_list) = setup();
    let terminal = line_list.pop().unwrap();
    let turn_id = terminal["payload"]["turn_id"].clone();
    for index in 0..250 {
        line_list.push(json!({"type":"response_item","timestamp":"2026-10-18T11:09:03Z","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":format!("unpaged-event-{index}")}],"internal_chat_message_metadata_passthrough":{"turn_id":turn_id}}}));
    }
    line_list.push(terminal);
    line_list.extend([
        json!({"type":"event_msg","timestamp":"2026-10-18T11:09:04Z","payload":{"type":"task_started","turn_id":"second-turn"}}),
        json!({"type":"response_item","timestamp":"2026-10-18T11:09:04Z","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"next-turn-only"}],"internal_chat_message_metadata_passthrough":{"turn_id":"second-turn"}}}),
        json!({"type":"event_msg","timestamp":"2026-10-18T11:09:04Z","payload":{"type":"task_complete","turn_id":"second-turn"}}),
    ]);
    for (index, event) in line_list.iter_mut().enumerate() {
        event["ordinal"] = index.into();
    }
    write_lines(&source.path, &line_list);
    SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    let session = SessionService::search(&database, &query())
        .unwrap()
        .items
        .remove(0);
    let visible = SessionService::get(&database, session.session_id).unwrap();
    assert!(visible.has_more_messages);
    assert_eq!(visible.message_list.len(), 200);
    let request = SessionCopyRequest {
        session_id: session.session_id,
        turn_anchor_message_id: Some(anchor(&visible)),
    };
    let copied = SessionService::copy_markdown(&database, &store(), &request).unwrap();
    assert_eq!(copied.file_name, "agent-dock-turn.md");
    assert!(copied.content.contains("unpaged-event-249"));
    assert!(copied.content.contains("Synthetic session reasoning."));
    assert!(copied.content.contains("task_started") && copied.content.contains("task_complete"));
    assert!(copied.content.contains("world_state") && copied.content.contains("token_count"));
    assert!(!copied.content.contains("next-turn-only"));
    assert_eq!(
        copied.content_hash,
        SessionService::copy_markdown(&database, &store(), &request)
            .unwrap()
            .content_hash
    );
    let full = SessionService::copy_markdown(
        &database,
        &store(),
        &SessionCopyRequest {
            turn_anchor_message_id: None,
            ..request
        },
    )
    .unwrap();
    assert!(full.content.contains("完整已索引会话") && full.content.contains("next-turn-only"));
}

#[test]
fn session_copy_turn_rejects_missing_ambiguous_mixed_and_corrupt_boundaries() {
    let (_root, _database, session) = indexed_session();
    let anchor_id = anchor(&session);
    assert!(turn::select_codex_turn(&session, anchor_id).is_ok());
    let start = session
        .message_list
        .iter()
        .position(|message| message.metadata_json["event"]["payload"]["type"] == "task_started")
        .unwrap();
    let end = session
        .message_list
        .iter()
        .position(|message| message.metadata_json["event"]["payload"]["type"] == "task_complete")
        .unwrap();
    for scenario in [
        "missing_start",
        "missing_end",
        "duplicate_start",
        "reused_turn",
        "mixed_turn",
        "reversed",
        "changed_same_ordinal",
        "wrong_version",
        "wrong_source",
        "other_tool",
    ] {
        let mut changed = session.clone();
        match scenario {
            "missing_start" => {
                changed.message_list.remove(start);
            }
            "missing_end" => {
                changed.message_list.remove(end);
            }
            "duplicate_start" => {
                changed
                    .message_list
                    .insert(start, changed.message_list[start].clone());
            }
            "reused_turn" => {
                changed
                    .message_list
                    .push(changed.message_list[start + 1].clone());
            }
            "mixed_turn" => {
                changed.message_list[start + 1].metadata_json["event"]["payload"]["internal_chat_message_metadata_passthrough"]
                    ["turn_id"] = json!("another-turn");
            }
            "reversed" => {
                changed.message_list.swap(start, end);
            }
            "changed_same_ordinal" => {
                changed.message_list[start + 1].metadata_json["event"]["ordinal"] = json!(1);
            }
            "wrong_version" => {
                changed.message_list[0].metadata_json["event"]["payload"]["cli_version"] =
                    json!("unknown");
            }
            "wrong_source" => {
                changed.source_session_id = Uuid::new_v4().to_string();
            }
            "other_tool" => {
                changed.tool_id = ToolId::ClaudeCode;
            }
            _ => unreachable!(),
        }
        assert!(
            matches!(
                turn::select_codex_turn(&changed, anchor_id)
                    .unwrap_err()
                    .code,
                ErrorCode::UnsupportedVersion
            ),
            "{scenario}"
        );
    }
    assert!(matches!(
        turn::select_codex_turn(&session, Uuid::new_v4())
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    ));
}

#[test]
fn session_copy_checks_current_credentials_and_rejects_unreadable_or_matching_secrets() {
    let (_root, database, session) = indexed_session();
    let provider =
        ProviderService::save(&database, &crate::tests::create_request("会话复制凭据检查"))
            .unwrap();
    let reference = CredentialRef {
        service: "agent-dock".into(),
        account: format!(
            "provider/{}/api_key/{}",
            provider.provider_id,
            Uuid::new_v4()
        ),
    };
    database.connection.lock().unwrap().execute("INSERT INTO provider_credentials(provider_id,credential_kind,slot,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','',?2,?3,0)", rusqlite::params![provider.provider_id.to_string(), reference.service, reference.account]).unwrap();
    let credential_store = store();
    let request = SessionCopyRequest {
        session_id: session.session_id,
        turn_anchor_message_id: Some(anchor(&session)),
    };
    assert!(matches!(
        SessionService::copy_markdown(&database, &credential_store, &request)
            .unwrap_err()
            .code,
        ErrorCode::KeychainUnavailable
    ));
    credential_store
        .set(
            &reference,
            &SecretValue::new(b"agent-dock-native-fixture-ok".to_vec()),
        )
        .unwrap();
    assert!(matches!(
        SessionService::copy_markdown(&database, &credential_store, &request)
            .unwrap_err()
            .code,
        ErrorCode::CredentialConflict
    ));
    credential_store
        .set(
            &reference,
            &SecretValue::new(b"unrelated-isolated-credential".to_vec()),
        )
        .unwrap();
    assert!(SessionService::copy_markdown(&database, &credential_store, &request).is_ok());
}

#[test]
fn session_copy_rejects_nil_ids_and_oversized_content_without_partial_artifact() {
    let (_root, database, session) = indexed_session();
    for request in [
        SessionCopyRequest {
            session_id: Uuid::nil(),
            turn_anchor_message_id: None,
        },
        SessionCopyRequest {
            session_id: session.session_id,
            turn_anchor_message_id: Some(Uuid::nil()),
        },
    ] {
        assert!(matches!(
            SessionService::copy_markdown(&database, &store(), &request)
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
            "UPDATE session_messages SET content=?1 WHERE id=?2",
            rusqlite::params!["x".repeat(17 * 1024 * 1024), anchor(&session).to_string()],
        )
        .unwrap();
    assert!(matches!(
        SessionService::copy_markdown(
            &database,
            &store(),
            &SessionCopyRequest {
                session_id: session.session_id,
                turn_anchor_message_id: Some(anchor(&session))
            }
        )
        .unwrap_err()
        .code,
        ErrorCode::BodyTooLarge
    ));
}
