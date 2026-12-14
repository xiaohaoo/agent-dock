use super::{MemoryCredentialStore, TestRoot};
use crate::{
    application::{session_index_service::SessionIndexService, session_service::SessionService},
    domain::{
        ErrorCode, ToolId,
        session::*,
        usage::{UsageDataSource, UsageQuery},
    },
    platform::sessions::{self, NativeSessionFile},
    repository::Database,
};
use serde_json::{Value, json};
use std::{collections::HashMap, fs, io::Write, sync::Mutex};
use uuid::Uuid;

const SESSION_ID: &str = "11111111-1111-4111-8111-000000000001";

fn store() -> MemoryCredentialStore {
    MemoryCredentialStore(Mutex::new(HashMap::new()))
}
fn fixture_line_list(root: &TestRoot) -> Vec<Value> {
    include_str!("../../tests/fixtures/claude_code/3/main-session/input.jsonl")
        .lines()
        .map(|line| {
            let mut event: Value = serde_json::from_str(line).unwrap();
            if event.get("cwd").is_some() {
                event["cwd"] = root.root.join("work").display().to_string().into();
            }
            event
        })
        .collect()
}
fn write_lines(path: &std::path::Path, line_list: &[Value]) {
    let mut bytes = Vec::new();
    for line in line_list {
        bytes.extend(serde_json::to_vec(line).unwrap());
        bytes.push(b'\n');
    }
    fs::write(path, bytes).unwrap();
}
fn setup() -> (TestRoot, Database, NativeSessionFile, Vec<Value>) {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let project = root.root.join("native/projects/project-encoded");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(root.root.join("work")).unwrap();
    let line_list = fixture_line_list(&root);
    write_lines(&project.join(format!("{SESSION_ID}.jsonl")), &line_list);
    let source = sessions::discover_claude(&root.root.join("native/projects"))
        .unwrap()
        .remove(0);
    (root, database, source, line_list)
}
fn query() -> SessionQuery {
    SessionQuery {
        cursor: None,
        limit: 20,
        tool: Some(ToolId::ClaudeCode),
        project_id: None,
        from_utc: None,
        to_utc: None,
        title_query: None,
        directory_id: None,
        message_query: None,
        session_id: None,
        source_session_id_query: None,
    }
}
fn usage_query() -> UsageQuery {
    UsageQuery {
        cursor: None,
        limit: 20,
        from_utc: None,
        to_utc: None,
        tool: Some(ToolId::ClaudeCode),
        provider_id: None,
        model_id: None,
        data_source: Some(UsageDataSource::ClaudeSession),
    }
}

#[test]
fn claude_native_discovery_index_search_usage_and_export_share_real_log_contract() {
    let (root, database, source, line_list) = setup();
    let expected: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/claude_code/3/main-session/expected_projection.json"
    ))
    .unwrap();
    let unknown: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/claude_code/3/main-session/expected_unknown_preservation.json"
    ))
    .unwrap();
    let file_list = SessionIndexService::discover_in_roots(
        &database,
        &root.paths.sessions_dir,
        Some(&root.root.join("native/projects")),
        None,
        None,
    )
    .unwrap();
    assert_eq!(file_list.len(), 1);
    assert_eq!(file_list[0].tool_id, Some(ToolId::ClaudeCode));
    assert!(!file_list[0].file_path.contains("project-encoded"));
    assert!(!file_list[0].file_path.contains(root.root.to_str().unwrap()));
    let operation_id = Uuid::new_v4();
    let indexed =
        SessionIndexService::index_native(&database, &store(), &source, operation_id).unwrap();
    assert_eq!(indexed.indexed_message_count, 9);
    assert_eq!(indexed.status, "indexed");
    let replay =
        SessionIndexService::index_native(&database, &store(), &source, operation_id).unwrap();
    assert_eq!(replay.indexed_message_count, 9);
    let page = SessionService::search(&database, &query()).unwrap();
    assert_eq!(page.items.len(), 1);
    let session = &page.items[0];
    assert_eq!(session.source_session_id, SESSION_ID);
    assert_eq!(session.title.as_deref(), Some("configuration fixture"));
    assert_eq!(
        session.directory.as_deref(),
        root.root.join("work").to_str()
    );
    assert!(session.directory_id.as_ref().unwrap().starts_with("dir-"));
    assert!(session.started_at.is_some() && session.ended_at >= session.started_at);
    assert_eq!(session.input_tokens, Some(6));
    assert_eq!(session.output_tokens, Some(2));
    let complete = SessionService::get(&database, session.session_id).unwrap();
    assert_eq!(json!(complete.title), expected["title"]);
    assert_eq!(
        json!(
            complete
                .message_list
                .iter()
                .map(|message| message.message_type.as_str())
                .collect::<Vec<_>>()
        ),
        expected["messageTypeList"]
    );
    for unknown_event in unknown["eventList"].as_array().unwrap() {
        let sequence = unknown_event["sequence"].as_u64().unwrap() as usize;
        let preserved = &complete.message_list[sequence].metadata_json["event"];
        assert_eq!(preserved, &line_list[sequence]);
        for (key, value) in unknown_event.as_object().unwrap() {
            if key != "sequence" {
                assert_eq!(&preserved[key], value);
            }
        }
    }
    assert_eq!(
        complete
            .message_list
            .iter()
            .filter(|message| message.message_type == "thinking")
            .count(),
        2
    );
    let call = complete
        .message_list
        .iter()
        .find(|message| message.message_type == "tool_call")
        .unwrap();
    let failure = complete
        .message_list
        .iter()
        .find(|message| message.message_type == "error")
        .unwrap();
    assert_eq!(
        call.metadata_json["id"],
        failure.metadata_json["tool_use_id"]
    );
    assert!(
        failure
            .content
            .as_ref()
            .unwrap()
            .contains("No such tool available")
    );
    let summary = database.usage_summary(&usage_query()).unwrap();
    assert_eq!(summary.request_count, 2);
    assert_eq!(summary.input_tokens, Some(6));
    assert_eq!(summary.output_tokens, Some(2));
    assert_eq!(json!(summary.request_count), expected["requestCount"]);
    assert_eq!(json!(summary.input_tokens), expected["inputTokens"]);
    assert_eq!(json!(summary.output_tokens), expected["outputTokens"]);
    let mut search = query();
    search.directory_id = session.directory_id.clone();
    search.message_query = Some("fixture-ok".into());
    assert_eq!(
        SessionService::search(&database, &search)
            .unwrap()
            .items
            .len(),
        1
    );
    search.directory_id = Some("dir-unknown".into());
    assert!(
        SessionService::search(&database, &search)
            .unwrap()
            .items
            .is_empty()
    );
    let export = SessionService::export_markdown(
        &database,
        &store(),
        &SessionExportRequest {
            session_id: session.session_id,
        },
    )
    .unwrap();
    assert!(export.content.contains("Synthetic session reasoning."));
    assert!(export.content.contains("toolu_fixture"));
    assert!(export.content.contains("agent-dock-native-fixture-ok"));
    let noop_id = Uuid::new_v4();
    let noop = SessionIndexService::index_native(&database, &store(), &source, noop_id).unwrap();
    assert_eq!(noop.indexed_message_count, 0);
    let status: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT status FROM operations WHERE operation_id=?1",
            [noop_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(status, "completed");
}

#[test]
fn claude_native_response_model_is_not_used_as_unverified_request_model_for_pricing() {
    let (_root, database, source, _) = setup();
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO model_pricing(model_id,display_name,input_price_per_million_nano_usd,output_price_per_million_nano_usd,cache_read_price_per_million_nano_usd,cache_write_price_per_million_nano_usd,price_source,revision,updated_at) VALUES('agent-dock-native-fixture-model','Fixture Model',2000000,5000000,1000000,3000000,'user',1,1)",
                [],
            )?;
            Ok(())
        })
        .unwrap();

    SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();

    let (request_count, priced_count, requested_model_count, actual_model, pricing_model, reason): (
        i64,
        i64,
        i64,
        String,
        Option<String>,
        Option<String>,
    ) = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*),COUNT(cost_nano_usd),COUNT(requested_model),MIN(actual_model),MIN(pricing_model),MIN(json_extract(pricing_snapshot_json,'$.reason')) FROM request_logs WHERE data_source='claude_session'",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(request_count, 2);
    assert_eq!(priced_count, 0);
    assert_eq!(requested_model_count, 0);
    assert_eq!(actual_model, "agent-dock-native-fixture-model");
    assert_eq!(pricing_model, None);
    assert_eq!(reason.as_deref(), Some("missing_pricing_model"));
}

#[test]
fn claude_native_partial_tail_append_duplicate_uuid_and_usage_correction_are_idempotent() {
    let (_root, database, source, line_list) = setup();
    write_lines(&source.path, &line_list[..3]);
    let mut append = fs::OpenOptions::new()
        .append(true)
        .open(&source.path)
        .unwrap();
    let line = serde_json::to_vec(&line_list[3]).unwrap();
    append.write_all(&line[..line.len() / 2]).unwrap();
    drop(append);
    let first =
        SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    assert!(first.has_more);
    assert_eq!(first.indexed_message_count, 3);
    let idle =
        SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    assert_eq!(idle.indexed_message_count, 0);
    assert!(idle.has_more);
    let mut append = fs::OpenOptions::new()
        .append(true)
        .open(&source.path)
        .unwrap();
    append.write_all(&line[line.len() / 2..]).unwrap();
    append.write_all(b"\n").unwrap();
    drop(append);
    SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    let mut corrected = line_list[3].clone();
    corrected["message"]["usage"]["output_tokens"] = 7.into();
    let mut append = fs::OpenOptions::new()
        .append(true)
        .open(&source.path)
        .unwrap();
    writeln!(append, "{}", line_list[3]).unwrap();
    writeln!(append, "{corrected}").unwrap();
    drop(append);
    SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    let page = database.list_sessions(&query()).unwrap();
    assert_eq!(page.items[0].message_count, 4);
    assert_eq!(page.items[0].output_tokens, Some(7));
    assert_eq!(
        database
            .usage_summary(&usage_query())
            .unwrap()
            .request_count,
        1
    );
}

#[test]
fn claude_native_truncation_rebuilds_messages_and_keeps_usage_without_duplicate_requests() {
    let (_root, database, source, line_list) = setup();
    SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    write_lines(&source.path, &line_list[2..5]);
    SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    let page = database.list_sessions(&query()).unwrap();
    assert_eq!(page.items[0].message_count, 3);
    assert_eq!(
        database
            .usage_summary(&usage_query())
            .unwrap()
            .request_count,
        2
    );
    fs::write(&source.path, b"").unwrap();
    SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    assert!(database.list_sessions(&query()).unwrap().items.is_empty());
    assert_eq!(
        database
            .usage_summary(&usage_query())
            .unwrap()
            .request_count,
        2
    );
}

#[test]
fn claude_native_invalid_version_uuid_role_and_duplicate_json_keep_valid_prefix() {
    for variant in 0..5 {
        let (_root, database, source, mut line_list) = setup();
        match variant {
            0 => line_list[3]["version"] = "2.1.221".into(),
            1 => line_list[3]["sessionId"] = Uuid::new_v4().to_string().into(),
            2 => line_list[3]["message"]["role"] = "user".into(),
            3 => line_list[3]["message"]["usage"]["output_tokens"] = (-1).into(),
            _ => {}
        }
        write_lines(&source.path, &line_list[..3]);
        let offset = fs::metadata(&source.path).unwrap().len();
        let mut append = fs::OpenOptions::new()
            .append(true)
            .open(&source.path)
            .unwrap();
        if variant == 4 {
            writeln!(append, "{{\"type\":\"assistant\",\"type\":\"user\"}}").unwrap();
        } else {
            writeln!(append, "{}", line_list[3]).unwrap();
        }
        drop(append);
        let error = SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4())
            .unwrap_err();
        assert!(matches!(error.code, ErrorCode::ParseFailed));
        assert_eq!(error.details["errorOffset"], offset);
        assert_eq!(
            database.list_sessions(&query()).unwrap().items[0].message_count,
            3
        );
        assert_eq!(
            database
                .session_file_cursor(&source.source_id)
                .unwrap()
                .unwrap()
                .2,
            offset
        );
    }
}

#[test]
fn claude_native_credentials_are_rejected_before_message_or_metadata_persistence() {
    let (_root, database, source, mut line_list) = setup();
    line_list[3]["message"]["content"][0]["thinking"] =
        "Authorization: Bearer synthetic-sensitive-marker".into();
    write_lines(&source.path, &line_list[..4]);
    SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap_err();
    let connection = database.connection.lock().unwrap();
    let count: i64 = connection.query_row("SELECT COUNT(*) FROM session_messages WHERE instr(COALESCE(content,'')||metadata_json,'synthetic-sensitive-marker')>0", [], |row| row.get(0)).unwrap();
    assert_eq!(count, 0);
    let messages: i64 = connection
        .query_row("SELECT COUNT(*) FROM session_messages", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(messages, 3);
}

#[test]
fn claude_native_two_sources_cannot_merge_the_same_session_uuid() {
    let (root, database, source, _) = setup();
    SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    let duplicate = root.root.join("native/projects/another-project");
    fs::create_dir_all(&duplicate).unwrap();
    fs::copy(&source.path, duplicate.join(format!("{SESSION_ID}.jsonl"))).unwrap();
    let source_list = sessions::discover_claude(&root.root.join("native/projects")).unwrap();
    let duplicate = source_list
        .iter()
        .find(|item| item.source_id != source.source_id)
        .unwrap();
    let error = SessionIndexService::index_native(&database, &store(), duplicate, Uuid::new_v4())
        .unwrap_err();
    assert!(matches!(error.code, ErrorCode::Conflict));
    assert_eq!(
        database.list_sessions(&query()).unwrap().items[0].message_count,
        9
    );
}

#[test]
fn claude_native_expanded_line_stays_atomic_at_batch_boundary() {
    let (_root, database, source, line_list) = setup();
    let mut event_list = Vec::new();
    for index in 0..999 {
        event_list
            .push(json!({"type":"queue-operation", "sessionId":SESSION_ID, "operation":index}));
    }
    let mut assistant = line_list[3].clone();
    assistant["message"]["content"] =
        json!([{"type":"thinking","thinking":"reasoning"},{"type":"text","text":"answer"}]);
    event_list.push(assistant);
    write_lines(&source.path, &event_list);
    let first =
        SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    assert_eq!(first.indexed_message_count, 999);
    assert!(first.has_more);
    assert_eq!(
        database
            .usage_summary(&usage_query())
            .unwrap()
            .request_count,
        0
    );
    let second =
        SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    assert_eq!(second.indexed_message_count, 2);
    assert!(!second.has_more);
    assert_eq!(
        database
            .usage_summary(&usage_query())
            .unwrap()
            .request_count,
        1
    );
}

#[test]
fn claude_native_image_unknown_and_tool_result_preserve_each_block_without_loading_references() {
    let (_root, database, source, line_list) = setup();
    let mut user = line_list[2].clone();
    user["message"]["content"] = json!([
        {"type":"text","text":"image question"},
        {"type":"image","source":{"type":"base64","media_type":"image/png","data":"aGVsbG8="}},
        {"type":"tool_result","tool_use_id":"safe-call","is_error":false,"content":"safe result"},
        {"type":"future-block","text":"unknown semantics"}
    ]);
    write_lines(&source.path, &[user]);
    SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    let session = database.list_sessions(&query()).unwrap().items.remove(0);
    let message_list = SessionService::get(&database, session.session_id)
        .unwrap()
        .message_list;
    assert_eq!(
        message_list
            .iter()
            .map(|message| message.message_type.as_str())
            .collect::<Vec<_>>(),
        ["text", "image", "tool_result", "system"]
    );
    assert_eq!(message_list[1].metadata_json["source"]["data"], "aGVsbG8=");
    assert_eq!(message_list[2].metadata_json["status"], "success");
    assert_eq!(message_list[3].metadata_json["type"], "future-block");
    assert_eq!(
        database
            .usage_summary(&usage_query())
            .unwrap()
            .request_count,
        0
    );
}

#[cfg(windows)]
#[test]
#[ignore = "仅由原生 CLI 隔离脚本提供 CLAUDE_CONFIG_DIR 和唯一 PATH 后执行"]
fn windows_claude_native_sessions_use_production_discovery_index_and_restore_command() {
    let config = std::env::var_os("AGENT_DOCK_CLAUDE_SESSION_ROOT")
        .map(std::path::PathBuf::from)
        .expect("脚本根目录");
    assert_eq!(
        std::env::var_os("CLAUDE_CONFIG_DIR").map(std::path::PathBuf::from),
        Some(config.clone())
    );
    let paths = crate::platform::AppPaths::from_root(config.join("session-agent-dock")).unwrap();
    let database = Database::open(&paths).unwrap();
    let store = crate::platform::credential::SystemCredentialStore;
    let file_list = SessionIndexService::discover(&database, &paths.sessions_dir).unwrap();
    assert_eq!(file_list.len(), 1);
    if std::env::var_os("AGENT_DOCK_CLAUDE_SESSION_DUPLICATE_CHECK").is_some() {
        let session = SessionService::search(&database, &query())
            .unwrap()
            .items
            .remove(0);
        let error =
            SessionService::restore_command(&database, &paths, session.session_id).unwrap_err();
        assert!(matches!(error.code, ErrorCode::UnsupportedVersion));
        let request = SessionIndexRequest {
            operation_id: Uuid::new_v4(),
            tool_id: ToolId::ClaudeCode,
            relative_path: file_list[0].file_path.clone(),
            confirm: true,
        };
        let error = SessionIndexService::index(&database, &store, &paths, &request).unwrap_err();
        assert!(matches!(error.code, ErrorCode::UnsupportedVersion));
        assert_eq!(
            SessionService::get(&database, session.session_id)
                .unwrap()
                .message_count,
            9
        );
        fs::write(
            config.join("session-duplicate-report.json"),
            b"{\"indexRejected\":true,\"restoreRejected\":true,\"messageCount\":9}",
        )
        .unwrap();
        return;
    }
    let request = SessionIndexRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::ClaudeCode,
        relative_path: file_list[0].file_path.clone(),
        confirm: true,
    };
    let indexed = SessionIndexService::index(&database, &store, &paths, &request).unwrap();
    assert_eq!(indexed.status, "indexed");
    let page = SessionService::search(&database, &query()).unwrap();
    assert_eq!(page.items.len(), 1);
    let session = &page.items[0];
    let full = SessionService::get(&database, session.session_id).unwrap();
    assert!(
        full.message_list
            .iter()
            .any(|message| message.message_type == "thinking")
    );
    assert!(
        full.message_list
            .iter()
            .any(|message| message.message_type == "tool_call")
    );
    assert!(
        full.message_list
            .iter()
            .any(|message| message.message_type == "error")
    );
    assert_eq!(
        database
            .usage_summary(&usage_query())
            .unwrap()
            .request_count,
        2
    );
    let restore = SessionService::restore_command(&database, &paths, session.session_id).unwrap();
    assert_eq!(restore.tool_version, "2.1.220");
    assert_eq!(
        restore.argument_list,
        ["--resume", &session.source_session_id]
    );
    assert_eq!(restore.working_directory.as_deref(), config.to_str());
    let export = SessionService::export_markdown(
        &database,
        &store,
        &SessionExportRequest {
            session_id: session.session_id,
        },
    )
    .unwrap();
    assert!(export.content.contains("agent-dock-native-fixture-ok"));
    let report = json!({"status":indexed.status,"messageCount":full.message_count,"requestCount":2,"inputTokens":session.input_tokens,"outputTokens":session.output_tokens,"restoreArguments":restore.argument_list,"hasThinking":true,"hasToolCall":true,"hasToolError":true,"exportByteSize":export.byte_size});
    fs::write(
        config.join("session-index-report.json"),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .unwrap();
    let view = json!({"session":full,"fileList":SessionIndexService::discover(&database, &paths.sessions_dir).unwrap(),"restoreCommand":restore,"exportArtifact":export});
    fs::write(
        config.join("session-ui.json"),
        serde_json::to_vec_pretty(&view).unwrap(),
    )
    .unwrap();
}

#[test]
fn claude_native_managed_secret_and_missing_keychain_fail_before_persistence() {
    use crate::application::provider_service::ProviderService;
    use base64::Engine;
    for use_base64 in [false, true] {
        let (_root, database, source, mut line_list) = setup();
        let provider = ProviderService::save(
            &database,
            &super::create_request("session-security-fixture"),
        )
        .unwrap();
        let account = format!(
            "provider/{}/api_key/{}",
            provider.provider_id,
            Uuid::new_v4()
        );
        database.connection.lock().unwrap().execute("INSERT INTO provider_credentials(provider_id,credential_kind,slot,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','','agent-dock',?2,0)", rusqlite::params![provider.provider_id.to_string(), account]).unwrap();
        let store = store();
        let error = SessionIndexService::index_native(&database, &store, &source, Uuid::new_v4())
            .unwrap_err();
        assert!(matches!(error.code, ErrorCode::KeychainUnavailable));
        assert!(database.list_sessions(&query()).unwrap().items.is_empty());
        let secret = b"opaque-session-fixture-value-734620";
        store.0.lock().unwrap().insert(account, secret.to_vec());
        let text = if use_base64 {
            base64::engine::general_purpose::STANDARD.encode(secret)
        } else {
            String::from_utf8(secret.to_vec()).unwrap()
        };
        line_list[3]["message"]["content"][0]["thinking"] = text.clone().into();
        write_lines(&source.path, &line_list[..4]);
        let before = fs::read(&source.path).unwrap();
        let error = SessionIndexService::index_native(&database, &store, &source, Uuid::new_v4())
            .unwrap_err();
        assert!(matches!(error.code, ErrorCode::ParseFailed));
        assert!(!serde_json::to_string(&error).unwrap().contains(&text));
        assert_eq!(fs::read(&source.path).unwrap(), before);
        let persisted: i64 = database.connection.lock().unwrap().query_row("SELECT COUNT(*) FROM session_messages WHERE instr(metadata_json||COALESCE(content,''),?1)>0", [&text], |row| row.get(0)).unwrap();
        assert_eq!(persisted, 0);
    }
}

#[test]
fn claude_native_same_size_early_rewrite_is_detected_beyond_old_tail_window() {
    let (_root, database, source, mut line_list) = setup();
    line_list[2]["message"]["content"] = "first-version-A".into();
    for _ in 0..200 {
        line_list.push(
            json!({"type":"future-event", "sessionId":SESSION_ID, "payload":"x".repeat(600)}),
        );
    }
    write_lines(&source.path, &line_list);
    SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    let old = fs::read(&source.path).unwrap();
    line_list[2]["message"]["content"] = "first-version-B".into();
    write_lines(&source.path, &line_list);
    let current = fs::read(&source.path).unwrap();
    assert_eq!(old.len(), current.len());
    assert_eq!(old[old.len() - 65536..], current[current.len() - 65536..]);
    let updated =
        SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    assert!(updated.indexed_message_count > 0);
    let session = database.list_sessions(&query()).unwrap().items.remove(0);
    assert_eq!(session.title.as_deref(), Some("first-version-B"));
    assert_eq!(
        database
            .usage_summary(&usage_query())
            .unwrap()
            .request_count,
        2
    );
}

#[test]
fn claude_native_database_failure_rolls_back_messages_usage_cursor_and_marks_operation_failed() {
    let (_root, database, source, _) = setup();
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_native_message BEFORE INSERT ON session_messages WHEN NEW.message_type='tool_call' BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    let operation_id = Uuid::new_v4();
    SessionIndexService::index_native(&database, &store(), &source, operation_id).unwrap_err();
    assert!(database.list_sessions(&query()).unwrap().items.is_empty());
    assert!(
        database
            .session_file_cursor(&source.source_id)
            .unwrap()
            .is_none()
    );
    assert_eq!(
        database
            .usage_summary(&usage_query())
            .unwrap()
            .request_count,
        0
    );
    let status: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT status FROM operations WHERE operation_id=?1",
            [operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(status, "failed");
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_native_message;")
        .unwrap();
    SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    assert_eq!(
        database
            .usage_summary(&usage_query())
            .unwrap()
            .request_count,
        2
    );
}

#[test]
fn claude_native_hard_links_and_expansion_over_budget_are_rejected() {
    let (root, database, source, mut line_list) = setup();
    let link = root.root.join("linked-log.jsonl");
    fs::hard_link(&source.path, &link).unwrap();
    let error = SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4())
        .unwrap_err();
    assert!(matches!(error.code, ErrorCode::PathConflict));
    fs::remove_file(link).unwrap();
    line_list[3]["message"]["content"] = Value::Array(
        (0..1001)
            .map(|_| json!({"type":"text","text":"a"}))
            .collect(),
    );
    write_lines(&source.path, &line_list[..4]);
    let error = SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4())
        .unwrap_err();
    assert!(matches!(error.code, ErrorCode::ParseFailed));
    assert_eq!(
        database.list_sessions(&query()).unwrap().items[0].message_count,
        3
    );
}

#[test]
fn claude_native_cancellation_finishes_operation_without_committing_messages() {
    let (_root, database, source, _) = setup();
    let operation_id = Uuid::new_v4();
    database
        .begin_session_index(operation_id, &source.source_id, &ToolId::ClaudeCode)
        .unwrap();
    database.request_operation_cancel(operation_id).unwrap();
    let error =
        SessionIndexService::index_native(&database, &store(), &source, operation_id).unwrap_err();
    assert!(matches!(error.code, ErrorCode::Cancelled));
    assert!(database.list_sessions(&query()).unwrap().items.is_empty());
    let status: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT status FROM operations WHERE operation_id=?1",
            [operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(status, "cancelled");
}
