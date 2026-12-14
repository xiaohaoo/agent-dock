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

fn store() -> MemoryCredentialStore {
    MemoryCredentialStore(Mutex::new(HashMap::new()))
}
fn write_lines(path: &std::path::Path, record_list: &[Value]) {
    fs::write(
        path,
        format!(
            "{}\n",
            record_list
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
    let directory = root.root.join("native/tmp/project/chats");
    fs::create_dir_all(&directory).unwrap();
    fs::write(
        directory.parent().unwrap().join(".project_root"),
        root.root.join("work").display().to_string(),
    )
    .unwrap();
    let record_list = include_str!("../../tests/fixtures/gemini_cli/4/main-session/input.jsonl")
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect::<Vec<_>>();
    write_lines(
        &directory.join("session-2026-10-18T03-37-11111111.jsonl"),
        &record_list,
    );
    let source = sessions::discover_gemini(&root.root.join("native/tmp"))
        .unwrap()
        .remove(0);
    (root, database, source, record_list)
}
fn query() -> SessionQuery {
    SessionQuery {
        cursor: None,
        limit: 100,
        tool: Some(ToolId::GeminiCli),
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
        limit: 100,
        from_utc: None,
        to_utc: None,
        tool: Some(ToolId::GeminiCli),
        provider_id: None,
        model_id: None,
        data_source: Some(UsageDataSource::GeminiSession),
    }
}
fn full(database: &Database) -> SessionView {
    let session = SessionService::search(database, &query())
        .unwrap()
        .items
        .remove(0);
    SessionService::get(database, session.session_id).unwrap()
}
fn index(database: &Database, source: &NativeSessionFile) -> SessionIndexResult {
    SessionIndexService::index_native(database, &store(), source, Uuid::new_v4()).unwrap()
}

#[test]
fn gemini_native_two_turns_apply_resume_patch_without_duplicate_thoughts_or_billing() {
    let (root, database, source, _) = setup();
    let expected: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/gemini_cli/4/main-session/expected_projection.json"
    ))
    .unwrap();
    let file_list = SessionIndexService::discover_in_roots(
        &database,
        &root.paths.sessions_dir,
        None,
        None,
        Some(&root.root.join("native/tmp")),
    )
    .unwrap();
    assert_eq!(file_list.len(), 1);
    assert_eq!(file_list[0].tool_id, Some(ToolId::GeminiCli));
    assert!(!file_list[0].file_path.contains(root.root.to_str().unwrap()));
    let operation_id = Uuid::new_v4();
    let result =
        SessionIndexService::index_native(&database, &store(), &source, operation_id).unwrap();
    assert_eq!(result.status, "indexed");
    assert_eq!(
        SessionIndexService::index_native(&database, &store(), &source, operation_id)
            .unwrap()
            .byte_offset,
        result.byte_offset
    );
    let session = full(&database);
    assert_eq!(json!(session.message_count), expected["messageCount"]);
    assert_eq!(json!(session.title), expected["title"]);
    assert_eq!(json!(session.input_tokens), expected["inputTokens"]);
    assert_eq!(json!(session.output_tokens), expected["outputTokens"]);
    for (kind, key) in [("text", "textCount"), ("thinking", "thinkingCount")] {
        assert_eq!(
            json!(
                session
                    .message_list
                    .iter()
                    .filter(|event| event.message_type == kind)
                    .count()
            ),
            expected[key]
        );
    }
    let summary = database.usage_summary(&usage_query()).unwrap();
    assert_eq!(json!(summary.request_count), expected["requestCount"]);
    let (cached,model,actual):(i64,String,Option<String>)=database.connection.lock().unwrap().query_row("SELECT SUM(cache_read_tokens),MIN(requested_model),MIN(actual_model) FROM request_logs",[],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?))).unwrap();
    assert_eq!(json!(cached), expected["cacheReadTokens"]);
    assert_eq!(json!(model), expected["requestedModel"]);
    assert!(actual.is_none());
    let unknown: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/gemini_cli/4/main-session/expected_unknown_preservation.json"
    ))
    .unwrap();
    assert_eq!(
        session.message_list[0].metadata_json["record"]["projectHash"],
        unknown["projectHash"]
    );
    assert!(session.message_list.iter().any(|event| {
        event
            .metadata_json
            .pointer("/record/$patch/updates")
            .is_some()
    }));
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
    assert_eq!(index(&database, &source).indexed_message_count, 0);
    assert_eq!(
        database
            .usage_summary(&usage_query())
            .unwrap()
            .request_count,
        2
    );
    assert_eq!(
        sessions::session_identity(&source).unwrap(),
        session.source_session_id
    );
}

#[test]
fn gemini_native_usage_without_cache_write_count_remains_unpriced() {
    let (_root, database, source, _) = setup();
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO model_pricing(model_id,display_name,input_price_per_million_nano_usd,output_price_per_million_nano_usd,cache_read_price_per_million_nano_usd,cache_write_price_per_million_nano_usd,price_source,revision,updated_at) VALUES('gemini-2.5-flash','Gemini Fixture Model',2000000,5000000,1000000,3000000,'user',1,1)",
                [],
            )?;
            Ok(())
        })
        .unwrap();

    SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).unwrap();

    let (request_count, priced_count, model, cache_write_tokens, reason): (
        i64,
        i64,
        String,
        Option<i64>,
        Option<String>,
    ) = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*),COUNT(cost_nano_usd),MIN(pricing_model),MIN(cache_write_tokens),MIN(json_extract(pricing_snapshot_json,'$.reason')) FROM request_logs WHERE data_source='gemini_session'",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(request_count, 2);
    assert_eq!(priced_count, 0);
    assert_eq!(model, "gemini-2.5-flash");
    assert_eq!(cache_write_tokens, None);
    assert_eq!(reason.as_deref(), Some("unknown_usage"));
}

#[test]
fn gemini_native_patch_remove_reorder_and_rewind_change_visible_history_but_preserve_usage() {
    let (_root, database, source, mut record_list) = setup();
    index(&database, &source);
    let user_id = record_list[3]["id"].as_str().unwrap().to_owned();
    let first_assistant = record_list[5]["id"].as_str().unwrap().to_owned();
    let second_user = record_list[10]["id"].as_str().unwrap().to_owned();
    let second_assistant = record_list[12]["id"].as_str().unwrap().to_owned();
    record_list.push(json!({"$patch":{"updates":[{"id":first_assistant,"content":[{"text":"revised first answer"}]}],"removeIds":[second_user],"orderIds":[second_assistant,user_id,first_assistant]}}));
    write_lines(&source.path, &record_list);
    index(&database, &source);
    let session = full(&database);
    let content_list = session
        .message_list
        .iter()
        .filter(|event| event.message_type == "text")
        .map(|event| event.content.as_deref().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        content_list,
        [
            "agent-dock-native-fixture-ok",
            "configuration fixture",
            "revised first answer"
        ]
    );
    assert_eq!(
        database
            .usage_summary(&usage_query())
            .unwrap()
            .request_count,
        2
    );
    record_list.push(json!({"$rewindTo":user_id}));
    write_lines(&source.path, &record_list);
    index(&database, &source);
    let session = full(&database);
    assert!(session.title.is_none());
    assert!(
        !session
            .message_list
            .iter()
            .any(|event| event.content.as_deref() == Some("revised first answer"))
    );
    assert_eq!(
        database
            .usage_summary(&usage_query())
            .unwrap()
            .request_count,
        2
    );
    record_list.push(json!({"$rewindTo":"unknown-message"}));
    write_lines(&source.path, &record_list);
    index(&database, &source);
    assert!(
        full(&database)
            .message_list
            .iter()
            .all(|event| event.message_type == "system")
    );
    assert_eq!(
        database
            .usage_summary(&usage_query())
            .unwrap()
            .request_count,
        2
    );
}

#[test]
fn gemini_native_repeated_message_replaces_blocks_and_corrects_usage_once() {
    let (_root, database, source, mut record_list) = setup();
    index(&database, &source);
    let mut correction = record_list[12].clone();
    correction["content"] = json!([{ "text":"replacement one" },{ "text":"replacement two" }]);
    correction["thoughts"] = json!([]);
    correction["tokens"]["input"] = 12.into();
    correction["tokens"]["total"] = 17.into();
    record_list.push(correction);
    write_lines(&source.path, &record_list);
    index(&database, &source);
    let session = full(&database);
    assert_eq!(session.input_tokens, Some(14));
    assert_eq!(
        database
            .usage_summary(&usage_query())
            .unwrap()
            .request_count,
        2
    );
    assert_eq!(
        session
            .message_list
            .iter()
            .filter(|event| event.message_type == "thinking")
            .count(),
        1
    );
    assert_eq!(
        session
            .message_list
            .iter()
            .filter(|event| event.message_type == "text"
                && event.content.as_deref() == Some("agent-dock-native-fixture-ok"))
            .count(),
        1
    );
    assert!(
        session
            .message_list
            .iter()
            .any(|event| event.content.as_deref() == Some("replacement two"))
    );
}

#[test]
fn gemini_native_batch_replay_half_tail_truncation_and_early_rewrite_do_not_double_count() {
    let (_root, database, source, mut record_list) = setup();
    let mut initial = record_list[..6].to_vec();
    for _ in 0..1000 {
        initial.push(json!({"$set":{"lastUpdated":"2026-10-18T03:37:13Z"}}));
    }
    initial.extend(record_list[6..].iter().cloned());
    write_lines(&source.path, &initial);
    let mut result = index(&database, &source);
    assert!(result.has_more);
    while result.has_more {
        result = index(&database, &source);
    }
    assert_eq!(full(&database).input_tokens, Some(12));
    assert_eq!(
        database
            .usage_summary(&usage_query())
            .unwrap()
            .request_count,
        2
    );
    write_lines(&source.path, &record_list);
    index(&database, &source);
    assert_eq!(full(&database).input_tokens, Some(12));
    record_list[3]["content"][0]["text"] = "changed title fixture".into();
    write_lines(&source.path, &record_list);
    index(&database, &source);
    assert_eq!(
        full(&database).title.as_deref(),
        Some("changed title fixture")
    );
    let partial = b"{\"$set\":{\"summary\":\"tail";
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(&source.path)
        .unwrap();
    file.write_all(partial).unwrap();
    drop(file);
    assert!(index(&database, &source).has_more);
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(&source.path)
        .unwrap();
    file.write_all(b"\"}}\n").unwrap();
    drop(file);
    assert!(!index(&database, &source).has_more);
    assert_eq!(
        database
            .usage_summary(&usage_query())
            .unwrap()
            .request_count,
        2
    );
}

#[test]
fn gemini_native_invalid_identity_control_tokens_and_duplicate_json_preserve_valid_prefix() {
    let mutation_list = [
        (0, "/kind", json!("subagent")),
        (
            0,
            "/sessionId",
            json!("22222222-2222-4222-8222-000000000001"),
        ),
        (5, "/tokens/input", json!(-1)),
        (5, "/tokens/cached", json!(11)),
        (5, "/tokens/total", json!(14)),
        (5, "/tokens/tool", json!(1)),
    ];
    for (index_position, pointer, value) in mutation_list {
        let (_root, database, source, mut record_list) = setup();
        *record_list[index_position].pointer_mut(pointer).unwrap() = value;
        write_lines(&source.path, &record_list);
        assert!(matches!(
            SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4())
                .unwrap_err()
                .code,
            ErrorCode::ParseFailed
        ));
        assert_eq!(
            database
                .usage_summary(&usage_query())
                .unwrap()
                .request_count,
            0
        );
    }
    for line in [
        r#"{"$patch":{"futureMutation":true}}"#,
        r#"{"$set":{},"$rewindTo":"unknown"}"#,
        r#"{"$set":{"summary":"a","summary":"b"}}"#,
    ] {
        let (_root, database, source, record_list) = setup();
        write_lines(&source.path, &record_list[..5]);
        fs::OpenOptions::new()
            .append(true)
            .open(&source.path)
            .unwrap()
            .write_all(format!("{line}\n").as_bytes())
            .unwrap();
        assert!(matches!(
            SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4())
                .unwrap_err()
                .code,
            ErrorCode::ParseFailed
        ));
        assert_eq!(
            full(&database).title.as_deref(),
            Some("configuration fixture")
        );
    }
}

#[test]
fn gemini_native_unknown_content_and_missing_usage_preserve_unknown_values() {
    let (_root, database, source, mut record_list) = setup();
    for index_position in [5, 12] {
        record_list[index_position]["tokens"] = json!({"cached":null});
    }
    record_list.push(json!({"futureEvent":{"field":"preserve this"}}));
    write_lines(&source.path, &record_list);
    index(&database, &source);
    let session = full(&database);
    assert!(session.input_tokens.is_none());
    assert!(session.output_tokens.is_none());
    assert!(session.message_list.iter().any(|event| {
        event
            .metadata_json
            .pointer("/record/futureEvent/field")
            .and_then(Value::as_str)
            == Some("preserve this")
    }));
    assert_eq!(
        database
            .usage_summary(&usage_query())
            .unwrap()
            .request_count,
        2
    );
}

#[test]
fn gemini_native_tool_result_patch_image_and_explicit_error_keep_structure_without_guessing_success()
 {
    let (_root, database, source, mut record_list) = setup();
    let id = record_list[12]["id"].clone();
    record_list[12]["toolCalls"] = json!([{"id":"call-fixture","name":"read_file","args":{"path":"fixture.txt"}},{"id":"call-null","name":"read_file","args":{},"result":[{"functionResponse":{"name":"read_file","response":{"error":null,"output":"null-error-array"}}}]},{"id":"call-null-object","name":"read_file","args":{},"result":{"functionResponse":{"name":"read_file","response":{"error":null,"output":"null-error-object"}}}}]);
    record_list.push(json!({"$patch":{"id":id,"toolCalls":[{"id":"call-fixture","result":[{"functionResponse":{"id":"call-fixture","name":"read_file","response":{"error":"synthetic denied"}}}]}]}}));
    record_list.push(json!({"id":"image-message","timestamp":"2026-10-18T03:38:00Z","type":"user","content":[{"inlineData":{"mimeType":"image/png","data":"ZmFrZQ=="}}]}));
    record_list.push(json!({"id":"error-message","timestamp":"2026-10-18T03:38:01Z","type":"error","content":"synthetic failure"}));
    record_list.push(json!({"id":"result-message","timestamp":"2026-10-18T03:38:02Z","type":"user","content":[{"functionResponse":{"id":"call-success","name":"read_file","response":{"output":"fixture"}}}]}));
    record_list.push(json!({"id":"null-error-message","timestamp":"2026-10-18T03:38:03Z","type":"user","content":[{"functionResponse":{"name":"read_file","response":{"error":null,"output":"null-error-content"}}}]}));
    write_lines(&source.path, &record_list);
    index(&database, &source);
    let session = full(&database);
    for kind in ["tool_call", "tool_result", "image", "error"] {
        assert!(
            session
                .message_list
                .iter()
                .any(|event| event.message_type == kind)
        );
    }
    assert!(session.message_list.iter().any(|event| {
        event.message_type == "error"
            && event
                .content
                .as_deref()
                .is_some_and(|content| content.contains("synthetic denied"))
    }));
    for marker in [
        "null-error-array",
        "null-error-object",
        "null-error-content",
    ] {
        assert!(session.message_list.iter().any(|event| {
            event.message_type == "tool_result"
                && event
                    .content
                    .as_deref()
                    .is_some_and(|content| content.contains(marker))
        }));
        assert!(!session.message_list.iter().any(|event| {
            event.message_type == "error"
                && event
                    .content
                    .as_deref()
                    .is_some_and(|content| content.contains(marker))
        }));
    }
    assert!(session.message_list.iter().any(|event| {
        event.message_type == "image"
            && event
                .metadata_json
                .pointer("/source/media_type")
                .and_then(Value::as_str)
                == Some("image/png")
    }));
    let success_count: i64 = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM request_logs WHERE is_success IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(success_count, 0);
}

#[test]
fn gemini_native_secret_row_is_not_persisted_and_marker_links_fail_closed() {
    let (root, database, source, mut record_list) = setup();
    record_list[3]["content"][0]["text"] = "Authorization: Bearer synthetic-session-secret".into();
    write_lines(&source.path, &record_list);
    assert!(matches!(
        SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4())
            .unwrap_err()
            .code,
        ErrorCode::ParseFailed
    ));
    let (message_count,leak_count):(i64,i64)=database.connection.lock().unwrap().query_row("SELECT COUNT(*),COALESCE(SUM(content LIKE '%synthetic-session-secret%' OR metadata_json LIKE '%synthetic-session-secret%'),0) FROM session_messages",[],|row|Ok((row.get(0)?,row.get(1)?))).unwrap();
    assert!(message_count > 0);
    assert_eq!(leak_count, 0);
    fs::hard_link(
        source
            .path
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join(".project_root"),
        root.root.join("marker-link"),
    )
    .unwrap();
    assert!(matches!(
        SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4())
            .unwrap_err()
            .code,
        ErrorCode::PathConflict
    ));
}

#[test]
fn gemini_native_file_discovery_ignores_invalid_names_old_json_subagents_and_rejects_hard_links() {
    let (root, database, source, _) = setup();
    let directory = source.path.parent().unwrap();
    for name in [
        "session-2026-99-18T03-37-11111111.jsonl",
        "session-2026-10-18T25-37-11111111.jsonl",
        "session-2026-10-18T03-37-11111111.json",
        "session-2026-10-18T03-37-arbitrary.jsonl",
    ] {
        fs::copy(&source.path, directory.join(name)).unwrap();
    }
    fs::create_dir(directory.join("subagent")).unwrap();
    fs::copy(&source.path, directory.join("subagent/nested.jsonl")).unwrap();
    assert_eq!(
        sessions::discover_gemini(&root.root.join("native/tmp"))
            .unwrap()
            .len(),
        1
    );
    fs::hard_link(&source.path, root.root.join("hard-link")).unwrap();
    assert!(matches!(
        SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4())
            .unwrap_err()
            .code,
        ErrorCode::PathConflict
    ));
}

#[test]
fn gemini_native_sql_failure_rolls_back_history_mutations_usage_and_cursor_together() {
    let (_root, database, source, mut record_list) = setup();
    index(&database, &source);
    let before = full(&database);
    let cursor = database.session_file_cursor(&source.source_id).unwrap();
    record_list.push(json!({"$rewindTo":record_list[3]["id"]}));
    write_lines(&source.path, &record_list);
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_gemini_cursor BEFORE UPDATE ON session_files BEGIN SELECT RAISE(FAIL,'fixture failure');END;").unwrap();
    assert!(
        SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4()).is_err()
    );
    let after = full(&database);
    assert_eq!(after.message_count, before.message_count);
    assert_eq!(after.title, before.title);
    assert_eq!(
        database.session_file_cursor(&source.source_id).unwrap(),
        cursor
    );
    assert_eq!(
        database
            .usage_summary(&usage_query())
            .unwrap()
            .request_count,
        2
    );
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_gemini_cursor;")
        .unwrap();
    index(&database, &source);
    assert!(full(&database).title.is_none());
}

#[cfg(windows)]
#[test]
#[ignore = "仅由原生脚本提供隔离GEMINI_CLI_HOME与唯一npm入口时执行"]
fn windows_gemini_native_sessions_use_production_discovery_index_and_restore() {
    let root =
        std::path::PathBuf::from(std::env::var_os("AGENT_DOCK_GEMINI_FIXTURE_ROOT").unwrap());
    assert_eq!(
        std::env::var_os("GEMINI_CLI_HOME").map(std::path::PathBuf::from),
        Some(root.join("home"))
    );
    let request_count = std::env::var("AGENT_DOCK_GEMINI_SESSION_REQUEST_COUNT")
        .unwrap()
        .parse::<u64>()
        .unwrap();
    let paths = crate::platform::AppPaths::from_root(root.join("session-agent-dock")).unwrap();
    let database = Database::open(&paths).unwrap();
    let store = crate::platform::credential::SystemCredentialStore;
    let file_list = SessionIndexService::discover(&database, &paths.sessions_dir).unwrap();
    assert_eq!(file_list.len(), 1);
    let request = SessionIndexRequest {
        operation_id: Uuid::new_v4(),
        tool_id: ToolId::GeminiCli,
        relative_path: file_list[0].file_path.clone(),
        confirm: true,
    };
    if std::env::var_os("AGENT_DOCK_GEMINI_SESSION_DUPLICATE_CHECK").is_some() {
        assert!(matches!(
            SessionIndexService::index(&database, &store, &paths, &request)
                .unwrap_err()
                .code,
            ErrorCode::UnsupportedVersion
        ));
        assert!(matches!(
            SessionService::restore_command(&database, &paths, full(&database).session_id)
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
    let session = full(&database);
    assert_eq!(session.title.as_deref(), Some("configuration fixture"));
    assert_eq!(session.input_tokens, Some(6 * request_count));
    assert_eq!(session.output_tokens, Some(5 * request_count));
    assert_eq!(
        session
            .message_list
            .iter()
            .filter(|event| event.message_type == "thinking")
            .count(),
        request_count as usize
    );
    assert_eq!(
        session
            .message_list
            .iter()
            .filter(|event| event.message_type == "text"
                && event.content.as_deref() == Some("agent-dock-native-fixture-ok"))
            .count(),
        request_count as usize
    );
    let summary = database.usage_summary(&usage_query()).unwrap();
    assert_eq!(summary.request_count, request_count);
    let cached: i64 = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT SUM(cache_read_tokens) FROM request_logs",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(cached, 4 * request_count as i64);
    let restore = SessionService::restore_command(&database, &paths, session.session_id).unwrap();
    assert_eq!(restore.tool_version, "0.64.0");
    assert_eq!(
        restore.argument_list,
        ["--resume", &session.source_session_id]
    );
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
    let export = SessionService::export_markdown(
        &database,
        &store,
        &SessionExportRequest {
            session_id: session.session_id,
        },
    )
    .unwrap();
    assert!(export.content.contains("Synthetic session reasoning."));
    fs::write(root.join("session-index-report.json"),serde_json::to_vec_pretty(&json!({"status":result.status,"messageCount":session.message_count,"requestCount":summary.request_count,"inputTokens":session.input_tokens,"outputTokens":session.output_tokens,"cacheReadTokens":cached,"restoreArguments":restore.argument_list,"exportByteSize":export.byte_size})).unwrap()).unwrap();
    fs::write(root.join("session-ui.json"),serde_json::to_vec_pretty(&json!({"session":session,"fileList":SessionIndexService::discover(&database,&paths.sessions_dir).unwrap(),"restoreCommand":restore,"exportArtifact":export})).unwrap()).unwrap();
}

#[test]
fn gemini_native_cancel_before_commit_does_not_apply_history_mutations() {
    let (_root, database, source, mut record_list) = setup();
    index(&database, &source);
    let before = full(&database);
    record_list.push(json!({"$rewindTo":record_list[3]["id"]}));
    write_lines(&source.path, &record_list);
    let operation_id = Uuid::new_v4();
    database
        .begin_session_index(operation_id, &source.source_id, &ToolId::GeminiCli)
        .unwrap();
    database.request_operation_cancel(operation_id).unwrap();
    let error =
        SessionIndexService::index_native(&database, &store(), &source, operation_id).unwrap_err();
    assert!(matches!(error.code, ErrorCode::Cancelled));
    assert_eq!(full(&database).message_count, before.message_count);
    assert_eq!(full(&database).title, before.title);
    assert_eq!(
        database
            .usage_summary(&usage_query())
            .unwrap()
            .request_count,
        2
    );
}

#[test]
fn gemini_native_changed_project_marker_rebuilds_directory_even_when_log_did_not_change() {
    let (root, database, source, _) = setup();
    index(&database, &source);
    let previous = full(&database);
    let next_directory = root.root.join("moved-work").display().to_string();
    fs::write(
        source
            .path
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join(".project_root"),
        &next_directory,
    )
    .unwrap();
    let result = index(&database, &source);
    assert!(result.indexed_message_count > 0);
    let current = full(&database);
    assert_eq!(current.directory.as_deref(), Some(next_directory.as_str()));
    assert_ne!(current.directory_id, previous.directory_id);
    assert_eq!(current.title, previous.title);
    assert_eq!(
        database
            .usage_summary(&usage_query())
            .unwrap()
            .request_count,
        2
    );
    assert_eq!(current.input_tokens, Some(12));
}

#[test]
fn gemini_native_oversized_projection_and_identity_stop_at_the_bad_record() {
    for change in [
        json!({"content":(0..1000).map(|_|json!({"text":"bounded block"})).collect::<Vec<_>>()}),
        json!({"id":"x".repeat(513)}),
        json!({"content":"x".repeat(1024*1024+1)}),
    ] {
        let (_root, database, source, mut record_list) = setup();
        for (key, value) in change.as_object().unwrap() {
            record_list[5][key] = value.clone();
        }
        write_lines(&source.path, &record_list);
        assert!(matches!(
            SessionIndexService::index_native(&database, &store(), &source, Uuid::new_v4())
                .unwrap_err()
                .code,
            ErrorCode::ParseFailed
        ));
        assert_eq!(
            full(&database).title.as_deref(),
            Some("configuration fixture")
        );
        assert_eq!(
            database
                .usage_summary(&usage_query())
                .unwrap()
                .request_count,
            0
        );
    }
}
