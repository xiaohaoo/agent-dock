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
use std::{collections::HashMap, fs, sync::Mutex};
use uuid::Uuid;

const SESSION_ID: &str = "11111111-1111-4111-8111-000000000001";
mod copy;
fn store() -> MemoryCredentialStore {
    MemoryCredentialStore(Mutex::new(HashMap::new()))
}
fn write_lines(path: &std::path::Path, line_list: &[Value]) {
    fs::write(
        path,
        format!(
            "{}\n",
            line_list
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        ),
    )
    .unwrap();
}
fn setup() -> (TestRoot, Database, NativeSessionFile, Vec<Value>) {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let directory = root.root.join("native/sessions/2026/10/18");
    fs::create_dir_all(&directory).unwrap();
    fs::create_dir_all(root.root.join("work")).unwrap();
    let line_list = include_str!("../../tests/fixtures/codex/3/main-session/input.jsonl")
        .lines()
        .map(|line| {
            let mut event: Value = serde_json::from_str(line).unwrap();
            if event["payload"].get("cwd").is_some() {
                event["payload"]["cwd"] = root.root.join("work").display().to_string().into();
            }
            event
        })
        .collect::<Vec<_>>();
    write_lines(
        &directory.join(format!("rollout-2026-10-18T11-09-02-{SESSION_ID}.jsonl")),
        &line_list,
    );
    let source = sessions::discover_codex(&root.root.join("native/sessions"))
        .unwrap()
        .remove(0);
    (root, database, source, line_list)
}
fn query() -> SessionQuery {
    SessionQuery {
        cursor: None,
        limit: 20,
        tool: Some(ToolId::Codex),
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
        tool: Some(ToolId::Codex),
        provider_id: None,
        model_id: None,
        data_source: Some(UsageDataSource::CodexSession),
    }
}

#[test]
fn codex_native_discovery_index_search_export_preserve_context_and_count_only_response_usage() {
    let (root, database, source, line_list) = setup();
    let file_list = SessionIndexService::discover_in_roots(
        &database,
        &root.paths.sessions_dir,
        None,
        Some(&root.root.join("native/sessions")),
        None,
    )
    .unwrap();
    assert_eq!(file_list.len(), 1);
    assert_eq!(file_list[0].tool_id, Some(ToolId::Codex));
    assert!(!file_list[0].file_path.contains(root.root.to_str().unwrap()));
    let request_id = Uuid::new_v4();
    let indexed =
        SessionIndexService::index_native(&database, &store(), &source, request_id).unwrap();
    assert_eq!(indexed.status, "indexed");
    assert_eq!(indexed.indexed_message_count, 17);
    let receipt = SessionIndexService::status(&database, request_id).unwrap();
    assert_eq!(receipt.request.relative_path, source.source_id);
    assert_eq!(receipt.request.tool_id, ToolId::Codex);
    assert_eq!(
        serde_json::to_value(receipt.result.unwrap()).unwrap(),
        serde_json::to_value(&indexed).unwrap()
    );
    assert_eq!(
        SessionIndexService::latest(&database, &ToolId::Codex, &source.source_id)
            .unwrap()
            .unwrap()
            .request
            .operation_id,
        request_id
    );
    assert_eq!(
        SessionIndexService::index_native(&database, &store(), &source, request_id)
            .unwrap()
            .indexed_message_count,
        17
    );
    let session = SessionService::search(&database, &query())
        .unwrap()
        .items
        .remove(0);
    let full = SessionService::get(&database, session.session_id).unwrap();
    let expected: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/codex/3/main-session/expected_projection.json"
    ))
    .unwrap();
    assert_eq!(json!(full.title), expected["title"]);
    assert_eq!(
        json!(
            full.message_list
                .iter()
                .map(|message| message.message_type.as_str())
                .collect::<Vec<_>>()
        ),
        expected["messageTypeList"]
    );
    let unknown: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/codex/3/main-session/expected_unknown_preservation.json"
    ))
    .unwrap();
    let unknown_event =
        &full.message_list[unknown["sequence"].as_u64().unwrap() as usize].metadata_json["event"];
    assert_eq!(unknown_event, &line_list[4]);
    assert_eq!(unknown_event["payload"], unknown["payload"]);
    let summary = database.usage_summary(&usage_query()).unwrap();
    assert_eq!(json!(summary.request_count), expected["requestCount"]);
    assert_eq!(json!(summary.input_tokens), expected["inputTokens"]);
    assert_eq!(json!(summary.output_tokens), expected["outputTokens"]);
    let (requested_model, actual_model, success, cached): (
        Option<String>,
        Option<String>,
        Option<bool>,
        Option<u64>,
    ) = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT requested_model,actual_model,is_success,cache_read_tokens FROM request_logs",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(json!(requested_model), expected["requestedModel"]);
    assert_eq!(json!(actual_model), expected["actualModel"]);
    assert_eq!(json!(cached), expected["cacheReadTokens"]);
    assert_eq!(success, None);
    let mut search = query();
    search.directory_id = full.directory_id.clone();
    search.message_query = Some("fixture-ok".into());
    assert_eq!(
        SessionService::search(&database, &search)
            .unwrap()
            .items
            .len(),
        1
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
    assert!(export.content.contains("agent-dock-native-fixture-ok"));
    assert_eq!(
        SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4())
            .unwrap()
            .indexed_message_count,
        0
    );
}

#[test]
fn codex_native_session_delete_receipt_rescan_preserves_source_and_usage_dedup() {
    let (root, database, source, _line_list) = setup();
    let original_bytes = fs::read(&source.path).unwrap();
    let cache_path = root.paths.sessions_dir.join("delete-preserve-fixture.txt");
    fs::write(&cache_path, b"cache-preserved").unwrap();
    SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    let session_id = SessionService::search(&database, &query()).unwrap().items[0].session_id;
    let count_usage = || {
        database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT (SELECT COUNT(*) FROM request_logs),(SELECT COUNT(*) FROM usage_dedup)",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .unwrap()
    };
    let original_count = count_usage();
    assert!(original_count.0 > 0 && original_count.1 > 0);
    let preview = SessionService::preview_delete(
        &database,
        &SessionDeletePreviewRequest {
            session_id_list: vec![session_id],
            index_scope: SessionDeleteScope::SourceFiles,
        },
    )
    .unwrap();
    let request = SessionDeleteRequest {
        operation_id: Uuid::new_v4(),
        session_id_list: vec![session_id],
        index_scope: SessionDeleteScope::SourceFiles,
        expected_scope_sha256: preview.scope_sha256,
        confirm: true,
    };
    SessionService::delete(&database, &request).unwrap();
    let receipt = SessionService::delete_status(&database, request.operation_id).unwrap();
    assert_eq!(receipt.result.deleted_count, 1);
    assert_eq!(receipt.preview.unwrap().message_count, 17);
    assert_eq!(receipt.request.unwrap().operation_id, request.operation_id);
    assert!(
        SessionService::search(&database, &query())
            .unwrap()
            .items
            .is_empty()
    );
    assert_eq!(
        database
            .session_file_cursor(&source.source_id)
            .unwrap()
            .unwrap()
            .2,
        0
    );
    assert_eq!(fs::read(&source.path).unwrap(), original_bytes);
    assert_eq!(fs::read(&cache_path).unwrap(), b"cache-preserved");
    assert_eq!(count_usage(), original_count);
    let rescanned =
        SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    assert_eq!(rescanned.indexed_message_count, 17);
    // 索引行删除后重建使用新的内部 UUID，按原生会话身份核对而不假定旧行仍存在。
    let rescanned_session = SessionService::search(&database, &query())
        .unwrap()
        .items
        .remove(0);
    assert_eq!(rescanned_session.source_session_id, SESSION_ID);
    assert_eq!(
        SessionService::get(&database, rescanned_session.session_id)
            .unwrap()
            .message_count,
        17
    );
    assert_eq!(count_usage(), original_count);
    SessionService::delete(&database, &request).unwrap();
    assert_eq!(
        SessionService::get(&database, rescanned_session.session_id)
            .unwrap()
            .message_count,
        17
    );
    assert_eq!(fs::read(&source.path).unwrap(), original_bytes);
}

#[test]
fn codex_native_session_usage_is_priced_from_normalized_request_model() {
    let (_root, database, source, _line_list) = setup();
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

    let connection = database.connection.lock().unwrap();
    let (
        requested_model,
        provider_id,
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_write_tokens,
        pricing_model,
        cost_nano_usd,
        pricing_status,
        snapshot_json,
    ): (
        Option<String>,
        Option<String>,
        i64,
        i64,
        i64,
        i64,
        String,
        i64,
        String,
        String,
    ) = connection
        .query_row(
            "SELECT requested_model,provider_id,input_tokens,output_tokens,cache_read_tokens,cache_write_tokens,pricing_model,cost_nano_usd,pricing_status,pricing_snapshot_json FROM request_logs WHERE data_source='codex_session'",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                    row.get(9)?,
                ))
            },
        )
        .unwrap();
    let snapshot: Value = serde_json::from_str(&snapshot_json).unwrap();
    assert_eq!(
        requested_model.as_deref(),
        Some("agent-dock-native-fixture-model")
    );
    assert_eq!(provider_id, None);
    assert_eq!(
        (
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens
        ),
        (6, 3, 4, 0)
    );
    assert_eq!(pricing_model, "agent-dock-native-fixture-model");
    assert_eq!(cost_nano_usd, 31);
    assert_eq!(pricing_status, "priced");
    assert_eq!(snapshot["defaultRevision"], 1);
    assert_eq!(
        snapshot["providerOverrideArray"],
        json!([false, false, false, false])
    );
}

#[test]
fn codex_native_partial_append_replays_context_and_response_correction_without_double_counting() {
    let (_root, database, source, mut line_list) = setup();
    let last = line_list.pop().unwrap();
    write_lines(&source.path, &line_list);
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(&source.path)
        .unwrap();
    file.write_all(b"{\"timestamp\":").unwrap();
    drop(file);
    let result =
        SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    assert!(result.has_more);
    line_list.push(last);
    let mut corrected = line_list[12].clone();
    corrected["ordinal"] = 15.into();
    corrected["payload"]["usage"]["input_tokens"] = 12.into();
    corrected["payload"]["usage"]["output_tokens"] = 5.into();
    corrected["payload"]["usage"]["total_tokens"] = 17.into();
    line_list.push(corrected);
    write_lines(&source.path, &line_list);
    SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    let summary = database.usage_summary(&usage_query()).unwrap();
    assert_eq!(summary.request_count, 1);
    assert_eq!(summary.input_tokens, Some(8));
    assert_eq!(summary.output_tokens, Some(5));
    let model: Option<String> = database
        .connection
        .lock()
        .unwrap()
        .query_row("SELECT requested_model FROM request_logs", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(model.as_deref(), Some("agent-dock-native-fixture-model"));
}

#[test]
fn codex_native_truncation_rebuild_and_batch_replay_keep_models_and_historical_usage() {
    let (_root, database, source, line_list) = setup();
    SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    let mut large_list = line_list[..6].to_vec();
    for index in 0..1000 {
        large_list.push(json!({"timestamp":"2026-10-18T03:09:02Z","ordinal":index+6,"type":"future_event","payload":{"n":index}}));
    }
    for original in &line_list[6..] {
        let mut event = original.clone();
        event["ordinal"] = (event["ordinal"].as_u64().unwrap() + 1000).into();
        large_list.push(event);
    }
    write_lines(&source.path, &large_list);
    let first =
        SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    assert!(first.has_more);
    let second =
        SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    assert!(!second.has_more);
    assert_eq!(
        database
            .usage_summary(&usage_query())
            .unwrap()
            .request_count,
        1
    );
    write_lines(&source.path, &line_list);
    SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    let session = SessionService::search(&database, &query())
        .unwrap()
        .items
        .remove(0);
    assert_eq!(session.message_count, 17);
    assert_eq!(session.input_tokens, Some(6));
    assert_eq!(
        database
            .usage_summary(&usage_query())
            .unwrap()
            .request_count,
        1
    );
}

#[test]
fn codex_native_invalid_identity_version_role_ordinal_and_usage_keep_valid_prefix() {
    for (line_index, path, value) in [
        (0, "/payload/cli_version", json!("0.162.2")),
        (0, "/payload/id", json!("another-session")),
        (0, "/payload/thread_source", json!("subagent")),
        (6, "/payload/role", json!("unknown")),
        (6, "/ordinal", json!(5)),
        (12, "/payload/session_id", json!("other")),
        (12, "/payload/turn_id", json!("other")),
        (12, "/payload/usage/input_tokens", json!(-1)),
        (12, "/payload/usage/cached_input_tokens", json!(11)),
        (12, "/payload/usage/reasoning_output_tokens", json!(4)),
        (12, "/payload/usage/cache_write_input_tokens", json!(1)),
        (12, "/payload/usage/total_tokens", json!(99)),
    ] {
        let (_root, database, source, mut line_list) = setup();
        *line_list[line_index].pointer_mut(path).unwrap() = value;
        write_lines(&source.path, &line_list);
        let error = SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4())
            .unwrap_err();
        assert!(matches!(error.code, ErrorCode::ParseFailed));
        assert!(error.details.get("errorOffset").is_some());
        assert_eq!(
            database
                .usage_summary(&usage_query())
                .unwrap()
                .request_count,
            0
        );
    }
}

#[test]
fn codex_native_missing_first_metadata_and_duplicate_json_keys_do_not_advance_cursor() {
    let (_root, database, source, line_list) = setup();
    write_lines(&source.path, &line_list[1..]);
    assert!(
        SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).is_err()
    );
    let duplicate =
        line_list[0]
            .to_string()
            .replacen("\"ordinal\":0", "\"ordinal\":0,\"ordinal\":0", 1);
    fs::write(&source.path, format!("{duplicate}\n")).unwrap();
    let error = SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4())
        .unwrap_err();
    assert_eq!(error.details["errorOffset"], 0);
    assert!(
        SessionService::search(&database, &query())
            .unwrap()
            .items
            .is_empty()
    );
}

#[test]
fn codex_native_unknown_usage_stays_unknown_and_cumulative_counter_is_not_a_request() {
    let (_root, database, source, mut line_list) = setup();
    line_list[12]["payload"]["usage"] = json!({});
    write_lines(&source.path, &line_list);
    SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    let summary = database.usage_summary(&usage_query()).unwrap();
    assert_eq!(summary.request_count, 1);
    assert_eq!(summary.input_tokens, None);
    assert_eq!(summary.output_tokens, None);
    let (_root, database, source, line_list) = setup();
    let mut no_usage = line_list
        .into_iter()
        .filter(|event| event["type"] != "token_usage_record")
        .collect::<Vec<_>>();
    for (index, event) in no_usage.iter_mut().enumerate() {
        event["ordinal"] = index.into();
    }
    write_lines(&source.path, &no_usage);
    SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();
    assert_eq!(
        database
            .usage_summary(&usage_query())
            .unwrap()
            .request_count,
        0
    );
}

#[test]
fn codex_native_authentication_text_is_rejected_before_message_persistence() {
    let (_root, database, source, mut line_list) = setup();
    line_list[6]["payload"]["content"][0]["text"] =
        "Authorization: Bearer synthetic-forbidden-authentication".into();
    write_lines(&source.path, &line_list);
    let error = SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4())
        .unwrap_err();
    assert!(matches!(error.code, ErrorCode::ParseFailed));
    let session = SessionService::search(&database, &query())
        .unwrap()
        .items
        .remove(0);
    assert!(
        !SessionService::get(&database, session.session_id)
            .unwrap()
            .message_list
            .iter()
            .any(|message| message
                .metadata_json
                .to_string()
                .contains("synthetic-forbidden-authentication"))
    );
}

#[test]
fn codex_native_discovery_rejects_wrong_date_names_nested_paths_and_hard_links() {
    let (root, database, source, _line_list) = setup();
    let directory = source.path.parent().unwrap();
    for name in [
        format!("rollout-2026-10-19T11-09-02-{SESSION_ID}.jsonl"),
        format!("rollout-2026-10-18T25-09-02-{SESSION_ID}.jsonl"),
        format!("{SESSION_ID}.jsonl"),
    ] {
        fs::copy(&source.path, directory.join(name)).unwrap();
    }
    fs::create_dir_all(directory.join("nested")).unwrap();
    fs::copy(
        &source.path,
        directory
            .join("nested")
            .join(source.path.file_name().unwrap()),
    )
    .unwrap();
    assert_eq!(
        sessions::discover_codex(&root.root.join("native/sessions"))
            .unwrap()
            .len(),
        1
    );
    fs::hard_link(&source.path, root.root.join("hard-link")).unwrap();
    let error = SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4())
        .unwrap_err();
    assert!(matches!(error.code, ErrorCode::PathConflict));
}

#[cfg(windows)]
#[test]
#[ignore = "仅由原生 CLI 脚本提供隔离 CODEX_HOME、持久日志和唯一 PATH 时执行"]
fn windows_codex_native_sessions_use_production_discovery_index_and_restore() {
    let request_count: u64 = std::env::var("AGENT_DOCK_CODEX_SESSION_REQUEST_COUNT")
        .unwrap_or_else(|_| "1".into())
        .parse()
        .unwrap();
    let root = std::env::var_os("AGENT_DOCK_CODEX_SESSION_ROOT")
        .map(std::path::PathBuf::from)
        .expect("脚本隔离根");
    assert_eq!(
        std::env::var_os("CODEX_HOME").map(std::path::PathBuf::from),
        Some(root.clone())
    );
    let paths = crate::platform::AppPaths::from_root(root.join("session-agent-dock")).unwrap();
    let database = Database::open(&paths).unwrap();
    let store = crate::platform::credential::SystemCredentialStore;
    let file_list = SessionIndexService::discover(&database, &paths.sessions_dir).unwrap();
    assert_eq!(file_list.len(), 1);
    let request = SessionIndexRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::Codex,
        relative_path: file_list[0].file_path.clone(),
        confirm: true,
    };
    if std::env::var_os("AGENT_DOCK_CODEX_SESSION_DUPLICATE_CHECK").is_some() {
        let session = SessionService::search(&database, &query())
            .unwrap()
            .items
            .remove(0);
        assert!(matches!(
            SessionIndexService::index(&database, &store, &paths, &request)
                .unwrap_err()
                .code,
            ErrorCode::UnsupportedVersion
        ));
        assert!(matches!(
            SessionService::restore_command(&database, &paths, session.session_id)
                .unwrap_err()
                .code,
            ErrorCode::UnsupportedVersion
        ));
        fs::write(
            root.join("session-duplicate-report.json"),
            b"{\"indexRejected\":true,\"restoreRejected\":true}",
        )
        .unwrap();
        return;
    }
    let result = SessionIndexService::index(&database, &store, &paths, &request).unwrap();
    assert_eq!(result.status, "indexed");
    let session = SessionService::search(&database, &query())
        .unwrap()
        .items
        .remove(0);
    let full = SessionService::get(&database, session.session_id).unwrap();
    assert_eq!(full.title.as_deref(), Some("configuration fixture"));
    assert_eq!(full.input_tokens, Some(6 * request_count));
    assert_eq!(full.output_tokens, Some(3 * request_count));
    assert_eq!(
        full.message_list
            .iter()
            .filter(|message| message.message_type == "thinking")
            .count(),
        request_count as usize
    );
    assert_eq!(
        full.message_list
            .iter()
            .filter(|message| message.message_type == "text"
                && message.content.as_deref() == Some("agent-dock-native-fixture-ok"))
            .count(),
        request_count as usize
    );
    let summary = database.usage_summary(&usage_query()).unwrap();
    assert_eq!(summary.request_count, request_count);
    let restore = SessionService::restore_command(&database, &paths, session.session_id).unwrap();
    assert_eq!(restore.tool_version, "0.162.1");
    assert_eq!(restore.argument_list, ["resume", &full.source_session_id]);
    let mut search = query();
    search.directory_id = full.directory_id.clone();
    search.message_query = Some("fixture-ok".into());
    assert_eq!(
        SessionService::search(&database, &search)
            .unwrap()
            .items
            .len(),
        1
    );
    let export = SessionService::export_markdown(
        &database,
        &store,
        &SessionExportRequest {
            session_id: session.session_id,
        },
    )
    .unwrap();
    assert!(export.content.contains("Synthetic session reasoning."));
    assert!(export.content.contains("agent-dock-native-fixture-ok"));
    let copied_session = SessionService::copy_markdown(
        &database,
        &store,
        &SessionCopyRequest {
            session_id: session.session_id,
            turn_anchor_message_id: None,
        },
    )
    .unwrap();
    let exported_event_list = |content: &str| {
        content
            .split("### 原始事件元数据（已脱敏）\n\n```json\n")
            .skip(1)
            .map(|block| {
                serde_json::from_str::<Value>(block.split("\n```").next().unwrap()).unwrap()
                    ["event"]
                    .clone()
            })
            .collect::<Vec<_>>()
    };
    let mut copied_turn_list = Vec::new();
    for start in full
        .message_list
        .iter()
        .filter(|message| message.metadata_json["event"]["payload"]["type"] == "task_started")
    {
        let (turn_id, message_list) = turn::select_codex_turn(&full, start.message_id).unwrap();
        assert_eq!(message_list.first().unwrap().message_id, start.message_id);
        assert_eq!(
            message_list.last().unwrap().metadata_json["event"]["payload"]["type"],
            "task_complete"
        );
        let copied = SessionService::copy_markdown(
            &database,
            &store,
            &SessionCopyRequest {
                session_id: session.session_id,
                turn_anchor_message_id: Some(start.message_id),
            },
        )
        .unwrap();
        assert!(copied.content.contains("Synthetic session reasoning."));
        assert!(copied.content.contains("agent-dock-native-fixture-ok"));
        let event_list = exported_event_list(&copied.content);
        assert_eq!(event_list.len(), message_list.len());
        assert_eq!(
            event_list
                .iter()
                .filter(|event| event["payload"]["type"] == "task_started")
                .count(),
            1
        );
        assert_eq!(
            event_list
                .iter()
                .filter(|event| event["payload"]["type"] == "task_complete")
                .count(),
            1
        );
        assert!(
            event_list
                .iter()
                .any(|event| event["payload"]["type"] == "token_count")
        );
        copied_turn_list.push(json!({"turnId":turn_id,"eventCount":message_list.len(),"byteSize":copied.byte_size,"sha256":copied.content_hash}));
    }
    assert_eq!(copied_turn_list.len(), request_count as usize);
    assert_eq!(
        exported_event_list(&copied_session.content)
            .iter()
            .filter(|event| event["payload"]["type"] == "task_started")
            .count(),
        request_count as usize
    );
    let export_operation_id = Uuid::new_v4();
    let export_task = SessionService::export_task(
        &database,
        &store,
        &SessionExportTaskRequest {
            operation_id: export_operation_id,
            session_id: session.session_id,
        },
    )
    .unwrap();
    assert_eq!(export_task.operation_id, export_operation_id);
    assert_eq!(export_task.artifact.content_hash, export.content_hash);
    let export_status = database.operation_status(export_operation_id).unwrap();
    assert!(matches!(
        export_status.status,
        crate::domain::operation::OperationStatus::Completed
    ));
    assert_eq!(export_status.progress_current, full.message_count + 2);
    assert!(!export_status.cancellable);
    let report = json!({"status":result.status,"messageCount":full.message_count,"requestCount":summary.request_count,"inputTokens":full.input_tokens,"outputTokens":full.output_tokens,"restoreArguments":restore.argument_list,"hasThinking":true,"exportByteSize":export.byte_size,"copySessionByteSize":copied_session.byte_size,"copiedTurnList":copied_turn_list,"exportTaskOperationId":export_operation_id,"exportTaskProgress":export_status.progress_current,"exportTaskHashMatches":true});
    fs::write(
        root.join("session-index-report.json"),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .unwrap();
    let view = json!({"session":full,"fileList":SessionIndexService::discover(&database,&paths.sessions_dir).unwrap(),"restoreCommand":restore,"exportArtifact":export});
    fs::write(
        root.join("session-ui.json"),
        serde_json::to_vec_pretty(&view).unwrap(),
    )
    .unwrap();
}

#[test]
fn codex_native_managed_secret_encoding_and_unavailable_keychain_fail_closed() {
    use crate::application::provider_service::ProviderService;
    use base64::Engine;
    for encoded in [false, true] {
        let (_root, database, source, mut line_list) = setup();
        let provider =
            ProviderService::save(&database, &super::create_request("codex-session-security"))
                .unwrap();
        let account = format!(
            "provider/{}/api_key/{}",
            provider.provider_id,
            Uuid::new_v4()
        );
        database.connection.lock().unwrap().execute("INSERT INTO provider_credentials(provider_id,credential_kind,slot,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','','agent-dock',?2,0)",rusqlite::params![provider.provider_id.to_string(),account]).unwrap();
        let store = store();
        assert!(matches!(
            SessionIndexService::index_native(&database, &store, &source, Uuid::new_v4())
                .unwrap_err()
                .code,
            ErrorCode::KeychainUnavailable
        ));
        assert!(
            SessionService::search(&database, &query())
                .unwrap()
                .items
                .is_empty()
        );
        let secret = b"opaque-native-session-secret-467832";
        store.0.lock().unwrap().insert(account, secret.to_vec());
        let text = if encoded {
            base64::engine::general_purpose::STANDARD.encode(secret)
        } else {
            String::from_utf8(secret.to_vec()).unwrap()
        };
        line_list[6]["payload"]["content"][0]["text"] = text.clone().into();
        write_lines(&source.path, &line_list);
        let before = fs::read(&source.path).unwrap();
        let error = SessionIndexService::index_native(&database, &store, &source, Uuid::new_v4())
            .unwrap_err();
        assert!(matches!(error.code, ErrorCode::ParseFailed));
        assert!(!serde_json::to_string(&error).unwrap().contains(&text));
        assert_eq!(before, fs::read(&source.path).unwrap());
        let count:i64=database.connection.lock().unwrap().query_row("SELECT COUNT(*) FROM session_messages WHERE instr(metadata_json||COALESCE(content,''),?1)>0",[text],|row|row.get(0)).unwrap();
        assert_eq!(count, 0);
    }
}

#[test]
fn codex_native_index_duplicate_and_wrong_owner_calls_preserve_active_original() {
    let (_root, database, source, _) = setup();
    let operation_id = Uuid::new_v4();
    database
        .begin_session_index(operation_id, &source.source_id, &ToolId::Codex)
        .unwrap();
    for id in [operation_id, Uuid::new_v4()] {
        let error =
            SessionIndexService::index_native(&database, &store(), &source, id).unwrap_err();
        assert!(matches!(error.code, ErrorCode::LockBusy));
        assert!(matches!(
            SessionIndexService::status(&database, operation_id)
                .unwrap()
                .status
                .status,
            crate::domain::operation::OperationStatus::Running
        ));
        if id != operation_id {
            assert!(matches!(
                SessionIndexService::status(&database, id).unwrap_err().code,
                ErrorCode::NotFound
            ));
        }
    }
    database.transaction(|transaction| {
        transaction.execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.toolId','claude_code') WHERE operation_id=?1", [operation_id.to_string()])?;
        Ok(())
    }).unwrap();
    let error =
        SessionIndexService::index_native(&database, &store(), &source, operation_id).unwrap_err();
    assert!(matches!(error.code, ErrorCode::OperationIdConflict));
    let view = SessionIndexService::status(&database, operation_id).unwrap();
    assert_eq!(view.request.tool_id, ToolId::ClaudeCode);
    assert!(matches!(
        view.status.status,
        crate::domain::operation::OperationStatus::Running
    ));
    assert!(view.result.is_none());
    assert!(
        SessionService::search(&database, &query())
            .unwrap()
            .items
            .is_empty()
    );
}

#[test]
fn codex_native_batch_sql_failure_and_cancellation_leave_no_partial_messages_or_usage() {
    for cancelled in [false, true] {
        let (_root, database, source, _) = setup();
        let operation_id = Uuid::new_v4();
        if cancelled {
            database
                .begin_session_index(operation_id, &source.source_id, &ToolId::Codex)
                .unwrap();
            database.request_operation_cancel(operation_id).unwrap();
        } else {
            database.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_codex_usage BEFORE INSERT ON request_logs BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
        }
        SessionIndexService::index_native(&database, &store(), &source, operation_id).unwrap_err();
        assert!(
            SessionService::search(&database, &query())
                .unwrap()
                .items
                .is_empty()
        );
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
        assert_eq!(status, if cancelled { "cancelled" } else { "failed" });
    }
}
