use super::*;
use crate::{
    application::session_index_service::SessionIndexService,
    domain::{ToolId, session::SessionQuery},
};
use std::{fs, io::Write};

#[test]
fn session_index_resumes_incomplete_tail_and_does_not_duplicate_messages() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let path = root.paths.sessions_dir.join("codex.jsonl");
    fs::write(
        &path,
        r#"{"sessionId":"s-1","type":"user","content":"第一条"}"#.as_bytes(),
    )
    .unwrap();
    let first = SessionIndexService::index_jsonl(
        &database,
        &ToolId::Codex,
        "codex.jsonl",
        &path,
        Uuid::new_v4(),
    )
    .unwrap();
    assert_eq!(first.status, "pending");
    assert_eq!(first.indexed_message_count, 0);

    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"\n")
        .unwrap();
    let second = SessionIndexService::index_jsonl(
        &database,
        &ToolId::Codex,
        "codex.jsonl",
        &path,
        Uuid::new_v4(),
    )
    .unwrap();
    assert_eq!(second.indexed_message_count, 1);
    assert_eq!(second.status, "indexed");

    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(
            r#"{"sessionId":"s-1","type":"assistant","content":"第二条"}
"#
            .as_bytes(),
        )
        .unwrap();
    let third = SessionIndexService::index_jsonl(
        &database,
        &ToolId::Codex,
        "codex.jsonl",
        &path,
        Uuid::new_v4(),
    )
    .unwrap();
    assert_eq!(third.indexed_message_count, 1);
    let page = database
        .list_sessions(&SessionQuery {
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
        })
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].message_count, 2);
    assert_eq!(
        page.items[0].message_list[1].content.as_deref(),
        Some("第二条")
    );
}

#[test]
fn session_index_commits_valid_prefix_and_retains_parse_error_offset() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let path = root.paths.sessions_dir.join("bad.jsonl");
    fs::write(
        &path,
        b"{\"sessionId\":\"s-2\",\"type\":\"user\",\"content\":\"ok\"}\nnot-json\n",
    )
    .unwrap();
    let error = SessionIndexService::index_jsonl(
        &database,
        &ToolId::Codex,
        "bad.jsonl",
        &path,
        Uuid::new_v4(),
    )
    .unwrap_err();
    assert!(matches!(error.code, crate::domain::ErrorCode::ParseFailed));
    let cursor = database.session_file_cursor("bad.jsonl").unwrap().unwrap();
    assert_eq!(cursor.4, "error");
    assert!(cursor.2 > 0);
    let page = database
        .list_sessions(&SessionQuery {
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
        })
        .unwrap();
    assert_eq!(page.items[0].message_count, 1);
}

#[test]
fn session_index_command_keeps_unverified_tool_contract_read_only() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let error = SessionIndexService::index(
        &database,
        &MemoryCredentialStore(std::sync::Mutex::new(std::collections::HashMap::new())),
        &root.paths,
        &crate::domain::session::SessionIndexRequest {
            operation_id: Uuid::new_v4(),
            tool_id: ToolId::Codex,
            relative_path: "codex.jsonl".into(),
            confirm: true,
        },
    )
    .unwrap_err();
    assert!(matches!(
        error.code,
        crate::domain::ErrorCode::UnsupportedVersion
    ));
    assert!(
        database
            .session_file_cursor("codex.jsonl")
            .unwrap()
            .is_none()
    );
}

#[test]
fn session_index_records_missing_file_state() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let error = SessionIndexService::index_jsonl(
        &database,
        &ToolId::Codex,
        "missing.jsonl",
        &root.paths.sessions_dir.join("missing.jsonl"),
        Uuid::new_v4(),
    )
    .unwrap_err();
    assert!(matches!(error.code, crate::domain::ErrorCode::NotFound));
    assert_eq!(
        database
            .session_file_cursor("missing.jsonl")
            .unwrap()
            .unwrap()
            .4,
        "missing"
    );
}

#[test]
fn session_index_rejects_unbounded_incomplete_tail() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let path = root.paths.sessions_dir.join("large-tail.jsonl");
    fs::write(&path, vec![b'x'; 64 * 1024 + 1]).unwrap();
    let error = SessionIndexService::index_jsonl(
        &database,
        &ToolId::Codex,
        "large-tail.jsonl",
        &path,
        Uuid::new_v4(),
    )
    .unwrap_err();
    assert!(matches!(error.code, crate::domain::ErrorCode::ParseFailed));
}

#[test]
fn session_index_operation_is_atomic_and_idempotent() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let path = root.paths.sessions_dir.join("replay.jsonl");
    fs::write(
        &path,
        "{\"sessionId\":\"s-replay\",\"type\":\"user\",\"content\":\"once\"}\n",
    )
    .unwrap();
    let operation_id = Uuid::new_v4();
    let first = SessionIndexService::index_jsonl(
        &database,
        &ToolId::Codex,
        "replay.jsonl",
        &path,
        operation_id,
    )
    .unwrap();
    let replay = SessionIndexService::index_jsonl(
        &database,
        &ToolId::Codex,
        "replay.jsonl",
        &path,
        operation_id,
    )
    .unwrap();
    assert_eq!(first.indexed_message_count, 1);
    assert_eq!(replay.indexed_message_count, first.indexed_message_count);
    assert!(matches!(
        database.operation_status(operation_id).unwrap().status,
        crate::domain::operation::OperationStatus::Completed
    ));
    let page = database
        .list_sessions(&SessionQuery {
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
        })
        .unwrap();
    assert_eq!(page.items[0].message_count, 1);
}

#[test]
fn session_index_deduplicates_usage_events_after_source_rewrite() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let path = root.paths.sessions_dir.join("usage.jsonl");
    let content = r#"{"sessionId":"s-usage","type":"assistant","model":"model-a","request_id":"request-usage","usage":{"input_tokens":3,"output_tokens":5,"cache_read_input_tokens":1},"content":"完成"}
"#;
    fs::write(&path, content).unwrap();
    SessionIndexService::index_jsonl(
        &database,
        &ToolId::Codex,
        "usage.jsonl",
        &path,
        Uuid::new_v4(),
    )
    .unwrap();

    fs::write(&path, content).unwrap();
    SessionIndexService::index_jsonl(
        &database,
        &ToolId::Codex,
        "usage.jsonl",
        &path,
        Uuid::new_v4(),
    )
    .unwrap();

    let connection = database.connection.lock().unwrap();
    let request_log_count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM request_logs WHERE data_source='codex_session'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let dedup_count: i64 = connection
        .query_row("SELECT COUNT(*) FROM usage_dedup", [], |row| row.get(0))
        .unwrap();
    assert_eq!(request_log_count, 1);
    assert_eq!(dedup_count, 1);
    drop(connection);

    let summary = database
        .usage_summary(&crate::domain::usage::UsageQuery {
            cursor: None,
            limit: 20,
            from_utc: None,
            to_utc: None,
            tool: Some(ToolId::Codex),
            provider_id: None,
            model_id: Some("model-a".into()),
            data_source: Some(crate::domain::usage::UsageDataSource::CodexSession),
        })
        .unwrap();
    assert_eq!(summary.request_count, 1);
    assert_eq!(summary.input_tokens, Some(3));
    assert_eq!(summary.output_tokens, Some(5));
    assert_eq!(summary.cache_read_tokens, Some(1));
    assert_eq!(summary.cost_nano_usd, None);
    assert_eq!(summary.unpriced_attempt_count, 1);
    let (pricing_model, pricing_status): (Option<String>, String) = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT pricing_model,pricing_status FROM request_logs WHERE request_id='request-usage'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(pricing_model.as_deref(), Some("model-a"));
    assert_eq!(pricing_status, "unpriced");
}

#[test]
fn session_index_updates_cumulative_usage_snapshot_without_duplicate_request() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO model_pricing(model_id,display_name,input_price_per_million_nano_usd,output_price_per_million_nano_usd,cache_read_price_per_million_nano_usd,cache_write_price_per_million_nano_usd,price_source,revision,updated_at) VALUES('model-a','Model A',2000000,5000000,1000000,3000000,'user',1,1)",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let path = root.paths.sessions_dir.join("usage-cumulative.jsonl");
    fs::write(
        &path,
        r#"{"sessionId":"s-cumulative","type":"assistant","model":"model-a","request_id":"request-cumulative","usage":{"input_tokens":3,"output_tokens":5,"cache_read_input_tokens":0,"cache_creation_input_tokens":0},"content":"阶段一"}
"#,
    )
    .unwrap();
    SessionIndexService::index_jsonl(
        &database,
        &ToolId::Codex,
        "usage-cumulative.jsonl",
        &path,
        Uuid::new_v4(),
    )
    .unwrap();
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE model_pricing SET input_price_per_million_nano_usd=100000000,output_price_per_million_nano_usd=100000000,revision=revision+1 WHERE model_id='model-a'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(
            br#"{"sessionId":"s-cumulative","type":"assistant","model":"model-a","request_id":"request-cumulative","usage":{"input_tokens":6,"output_tokens":8,"cache_read_input_tokens":0,"cache_creation_input_tokens":0},"content":"stage-two"}
"#,
        )
        .unwrap();
    SessionIndexService::index_jsonl(
        &database,
        &ToolId::Codex,
        "usage-cumulative.jsonl",
        &path,
        Uuid::new_v4(),
    )
    .unwrap();

    let summary = database
        .usage_summary(&crate::domain::usage::UsageQuery {
            cursor: None,
            limit: 20,
            from_utc: None,
            to_utc: None,
            tool: Some(ToolId::Codex),
            provider_id: None,
            model_id: Some("model-a".into()),
            data_source: Some(crate::domain::usage::UsageDataSource::CodexSession),
        })
        .unwrap();
    assert_eq!(summary.request_count, 1);
    assert_eq!(summary.attempt_count, 1);
    assert_eq!(summary.input_tokens, Some(6));
    assert_eq!(summary.output_tokens, Some(8));
    let connection = database.connection.lock().unwrap();
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM usage_dedup", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert_eq!(connection.query_row("SELECT input_tokens,output_tokens FROM sessions WHERE source_session_id='s-cumulative'", [], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))).unwrap(), (6, 8));
    let (cost_nano_usd, pricing_snapshot_json): (i64, String) = connection
        .query_row(
            "SELECT cost_nano_usd,pricing_snapshot_json FROM request_logs WHERE request_id='request-cumulative'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(cost_nano_usd, 52);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&pricing_snapshot_json).unwrap()["defaultRevision"],
        1
    );
}

#[test]
fn session_usage_is_priced_from_default_model_price_without_provider_attribution() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO model_pricing(model_id,display_name,input_price_per_million_nano_usd,output_price_per_million_nano_usd,cache_read_price_per_million_nano_usd,cache_write_price_per_million_nano_usd,price_source,revision,updated_at) VALUES('model-priced','Model Priced',2000000,5000000,1000000,3000000,'user',1,1)",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let path = root.paths.sessions_dir.join("usage-priced.jsonl");
    fs::write(
        &path,
        r#"{"sessionId":"s-priced","type":"assistant","model":"model-priced","request_id":"request-priced","usage":{"input_tokens":3,"output_tokens":5,"cache_read_input_tokens":1,"cache_creation_input_tokens":2},"content":"完成"}
"#,
    )
    .unwrap();
    SessionIndexService::index_jsonl(
        &database,
        &ToolId::Codex,
        "usage-priced.jsonl",
        &path,
        Uuid::new_v4(),
    )
    .unwrap();

    let connection = database.connection.lock().unwrap();
    let (provider_id, pricing_model, cost_nano_usd, pricing_status, snapshot_json): (
        Option<String>,
        String,
        i64,
        String,
        String,
    ) = connection
        .query_row(
            "SELECT provider_id,pricing_model,cost_nano_usd,pricing_status,pricing_snapshot_json FROM request_logs WHERE request_id='request-priced'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )
        .unwrap();
    assert_eq!(provider_id, None);
    assert_eq!(pricing_model, "model-priced");
    assert_eq!(cost_nano_usd, 38);
    assert_eq!(pricing_status, "priced");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&snapshot_json).unwrap()["providerOverrideArray"],
        serde_json::json!([false, false, false, false])
    );
}

#[test]
fn session_usage_cost_survives_daily_refresh_and_expired_archive() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO model_pricing(model_id,display_name,input_price_per_million_nano_usd,output_price_per_million_nano_usd,cache_read_price_per_million_nano_usd,cache_write_price_per_million_nano_usd,price_source,revision,updated_at) VALUES('model-archive','Model Archive',2000000,5000000,1000000,3000000,'user',1,1)",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let old_timestamp = crate::domain::unix_millis().unwrap() - 40 * 86_400_000;
    let path = root.paths.sessions_dir.join("usage-archive.jsonl");
    let line = format!(
        r#"{{"sessionId":"s-archive","type":"assistant","model":"model-archive","request_id":"request-archive","usage":{{"input_tokens":3,"output_tokens":5,"cache_read_input_tokens":1,"cache_creation_input_tokens":2}},"created_at":{old_timestamp},"content":"完成"}}
"#
    );
    fs::write(&path, line).unwrap();
    SessionIndexService::index_jsonl(
        &database,
        &ToolId::Codex,
        "usage-archive.jsonl",
        &path,
        Uuid::new_v4(),
    )
    .unwrap();

    let query = crate::domain::usage::UsageQuery {
        cursor: None,
        limit: 20,
        from_utc: None,
        to_utc: None,
        tool: Some(ToolId::Codex),
        provider_id: None,
        model_id: Some("model-archive".into()),
        data_source: Some(crate::domain::usage::UsageDataSource::CodexSession),
    };
    let live_summary = database.usage_summary(&query).unwrap();
    let live_details = database.usage_details(&query).unwrap();
    assert_eq!(live_summary.request_count, 1);
    assert_eq!(live_summary.cost_nano_usd, Some(38));
    assert_eq!(live_summary.unpriced_attempt_count, 0);
    assert_eq!(live_details.items.len(), 1);
    assert_eq!(live_details.items[0].cost_nano_usd, Some(38));
    assert_eq!(live_details.items[0].pricing_status, "priced");
    let live_trend = database.usage_trend(&query).unwrap();
    assert_eq!(live_trend.len(), 1);
    assert_eq!(live_trend[0].cost_nano_usd, Some(38));

    database.archive_expired_usage().unwrap();
    database.archive_expired_usage().unwrap();
    let connection = database.connection.lock().unwrap();
    let (request_log_count, dedup_count): (i64, i64) = connection
        .query_row(
            "SELECT (SELECT COUNT(*) FROM request_logs WHERE request_id='request-archive'),(SELECT COUNT(*) FROM usage_dedup WHERE semantic_id='request-archive')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(request_log_count, 0);
    assert_eq!(dedup_count, 1);
    let (request_count, attempt_count, cost, unpriced_count): (i64, i64, i64, i64) = connection
        .query_row(
            "SELECT request_count,attempt_count,cost_nano_usd,unpriced_attempt_count FROM usage_daily_rollups WHERE data_source='codex_session' AND pricing_model='model-archive'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_eq!(
        (request_count, attempt_count, cost, unpriced_count),
        (1, 1, 38, 0)
    );
    drop(connection);

    let archived_summary = database.usage_summary(&query).unwrap();
    let archived_details = database.usage_details(&query).unwrap();
    let archived_trend = database.usage_trend(&query).unwrap();
    assert_eq!(archived_summary.request_count, live_summary.request_count);
    assert_eq!(archived_summary.cost_nano_usd, live_summary.cost_nano_usd);
    assert_eq!(archived_summary.unpriced_attempt_count, 0);
    assert!(archived_details.items.is_empty());
    assert_eq!(archived_trend.len(), live_trend.len());
    assert_eq!(archived_trend[0].cost_nano_usd, live_trend[0].cost_nano_usd);
}

#[test]
fn session_index_reads_usage_and_model_from_response_envelope() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let path = root.paths.sessions_dir.join("response-envelope.jsonl");
    fs::write(
        &path,
        "{\"sessionId\":\"s-response\",\"type\":\"assistant\",\"response\":{\"id\":\"resp-1\",\"model\":\"gpt-response\",\"usage\":{\"input_tokens\":7,\"output_tokens\":4,\"input_tokens_details\":{\"cached_tokens\":2}}},\"content\":\"完成\"}\n",
    )
    .unwrap();

    SessionIndexService::index_jsonl(
        &database,
        &ToolId::Codex,
        "response-envelope.jsonl",
        &path,
        Uuid::new_v4(),
    )
    .unwrap();

    let summary = database
        .usage_summary(&crate::domain::usage::UsageQuery {
            cursor: None,
            limit: 20,
            from_utc: None,
            to_utc: None,
            tool: Some(ToolId::Codex),
            provider_id: None,
            model_id: Some("gpt-response".into()),
            data_source: Some(crate::domain::usage::UsageDataSource::CodexSession),
        })
        .unwrap();
    assert_eq!(summary.request_count, 1);
    assert_eq!(summary.input_tokens, Some(7));
    assert_eq!(summary.output_tokens, Some(4));
    assert_eq!(summary.cache_read_tokens, Some(2));

    let connection = database.connection.lock().unwrap();
    let request_log = connection
        .query_row(
            "SELECT request_id,requested_model,actual_model,input_tokens,output_tokens,cache_read_tokens FROM request_logs WHERE data_source='codex_session'",
            [],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(
        request_log,
        (
            "resp-1".into(),
            "gpt-response".into(),
            "gpt-response".into(),
            7,
            4,
            2
        )
    );
}

#[test]
fn session_rescan_rejects_negative_previous_usage_instead_of_dropping_it() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let path = root.paths.sessions_dir.join("corrupt-previous-usage.jsonl");
    fs::write(
        &path,
        "{\"sessionId\":\"s-previous\",\"type\":\"assistant\",\"request_id\":\"semantic-previous\",\"model\":\"model-previous\",\"usage\":{\"input_tokens\":3,\"output_tokens\":2},\"content\":\"完成\"}\n",
    )
    .unwrap();
    SessionIndexService::index_jsonl(
        &database,
        &ToolId::Codex,
        "corrupt-previous-usage.jsonl",
        &path,
        Uuid::new_v4(),
    )
    .unwrap();
    let attempt_id: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT attempt_id FROM usage_dedup WHERE semantic_id='semantic-previous'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("PRAGMA ignore_check_constraints=ON")
        .unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE request_logs SET input_tokens=-1 WHERE attempt_id=?1",
            [attempt_id],
        )
        .unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"{\"sessionId\":\"s-previous\",\"type\":\"assistant\",\"request_id\":\"semantic-previous\",\"model\":\"model-previous\",\"usage\":{},\"content\":\"again\"}\n")
        .unwrap();

    let error = SessionIndexService::index_jsonl(
        &database,
        &ToolId::Codex,
        "corrupt-previous-usage.jsonl",
        &path,
        Uuid::new_v4(),
    )
    .unwrap_err();
    assert!(matches!(error.code, ErrorCode::Internal));
}

#[test]
fn session_list_cursor_paginates_each_filtered_result_without_duplicates() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let session_list = (0..5)
        .map(|index| (Uuid::new_v4(), index))
        .collect::<Vec<_>>();

    database
        .transaction(|transaction| {
            for (session_id, index) in &session_list {
                let tool_id = if *index < 3 { "codex" } else { "gemini_cli" };
                let title = if *index < 3 {
                    format!("release-{index}")
                } else {
                    format!("other-{index}")
                };
                let directory = if *index % 2 == 0 { "dir-a" } else { "dir-b" };
                transaction.execute(
                    "INSERT INTO sessions(id,tool_id,source_session_id,directory,title,source_path,started_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?7)",
                    rusqlite::params![
                        session_id.to_string(),
                        tool_id,
                        format!("source-{index}"),
                        directory,
                        title,
                        format!("sessions/{index}.jsonl"),
                        500_i64 - (*index as i64 * 100),
                    ],
                )?;
                transaction.execute(
                    "INSERT INTO session_messages(id,session_id,sequence,message_type,content,metadata_json,created_at) VALUES(?1,?2,0,'text',?3,'{}',?4)",
                    rusqlite::params![
                        Uuid::new_v4().to_string(),
                        session_id.to_string(),
                        if *index < 3 { format!("needle release {index}") } else { format!("other message {index}") },
                        500_i64 - (*index as i64 * 100),
                    ],
                )?;
            }
            Ok(())
        })
        .expect("写入会话分页样本");

    let query = |cursor: Option<String>,
                 tool: Option<ToolId>,
                 title: Option<&str>,
                 message: Option<&str>| {
        database
            .list_sessions(&SessionQuery {
                cursor,
                limit: 2,
                tool,
                project_id: None,
                from_utc: None,
                to_utc: None,
                title_query: title.map(str::to_owned),
                directory_id: None,
                message_query: message.map(str::to_owned),
                session_id: None,
                source_session_id_query: None,
            })
            .expect("查询会话分页")
    };

    let first_page = query(None, None, None, None);
    assert_eq!(first_page.items.len(), 2);
    assert!(first_page.has_more);
    assert_eq!(first_page.next_cursor.as_deref(), Some("2"));
    let second_page = query(first_page.next_cursor.clone(), None, None, None);
    assert_eq!(second_page.items.len(), 2);
    assert!(second_page.has_more);
    assert_eq!(second_page.next_cursor.as_deref(), Some("4"));
    let third_page = query(second_page.next_cursor.clone(), None, None, None);
    assert_eq!(third_page.items.len(), 1);
    assert!(!third_page.has_more);
    assert_eq!(third_page.next_cursor, None);
    let all_ids = first_page
        .items
        .iter()
        .chain(second_page.items.iter())
        .chain(third_page.items.iter())
        .map(|item| item.session_id)
        .collect::<Vec<_>>();
    assert_eq!(
        all_ids,
        session_list
            .iter()
            .map(|(session_id, _)| *session_id)
            .collect::<Vec<_>>()
    );

    let codex_first = query(None, Some(ToolId::Codex), None, None);
    assert_eq!(codex_first.items.len(), 2);
    assert!(codex_first.has_more);
    let codex_second = query(
        codex_first.next_cursor.clone(),
        Some(ToolId::Codex),
        None,
        None,
    );
    assert_eq!(codex_second.items.len(), 1);
    assert!(!codex_second.has_more);
    assert_eq!(codex_second.next_cursor, None);

    let title_first = query(None, None, Some("release"), None);
    assert_eq!(title_first.items.len(), 2);
    assert!(title_first.has_more);
    let title_second = query(title_first.next_cursor.clone(), None, Some("release"), None);
    assert_eq!(title_second.items.len(), 1);
    assert!(!title_second.has_more);

    let message_first = query(None, None, None, Some("needle"));
    assert_eq!(message_first.items.len(), 2);
    assert!(message_first.has_more);
    let message_second = query(
        message_first.next_cursor.clone(),
        None,
        None,
        Some("needle"),
    );
    assert_eq!(message_second.items.len(), 1);
    assert!(!message_second.has_more);
}

#[test]
fn session_list_rejects_malformed_cursor_without_touching_database() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let error = database
        .list_sessions(&SessionQuery {
            cursor: Some("not-a-number".into()),
            limit: 2,
            tool: None,
            project_id: None,
            from_utc: None,
            to_utc: None,
            title_query: None,
            directory_id: None,
            message_query: None,
            session_id: None,
            source_session_id_query: None,
        })
        .expect_err("无效游标应拒绝");
    assert!(matches!(error.code, crate::domain::ErrorCode::InvalidInput));
}

#[test]
fn session_index_cancel_request_blocks_commit() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let path = root.paths.sessions_dir.join("cancel.jsonl");
    fs::write(
        &path,
        "{\"sessionId\":\"s-cancel\",\"type\":\"user\",\"content\":\"cancel\"}\n",
    )
    .unwrap();
    let operation_id = Uuid::new_v4();
    database
        .begin_session_index(operation_id, "cancel.jsonl", &ToolId::Codex)
        .unwrap();
    database.request_operation_cancel(operation_id).unwrap();
    let error = SessionIndexService::index_jsonl(
        &database,
        &ToolId::Codex,
        "cancel.jsonl",
        &path,
        operation_id,
    )
    .unwrap_err();
    assert!(matches!(error.code, crate::domain::ErrorCode::Cancelled));
    assert!(matches!(
        database.operation_status(operation_id).unwrap().status,
        crate::domain::operation::OperationStatus::CancelRequested
    ));
}

#[test]
fn session_index_operation_id_cannot_be_reused_for_another_file() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let first_path = root.paths.sessions_dir.join("first.jsonl");
    let second_path = root.paths.sessions_dir.join("second.jsonl");
    fs::write(
        &first_path,
        "{\"sessionId\":\"s-first\",\"type\":\"user\"}\n",
    )
    .unwrap();
    fs::write(
        &second_path,
        "{\"sessionId\":\"s-second\",\"type\":\"user\"}\n",
    )
    .unwrap();
    let operation_id = Uuid::new_v4();
    SessionIndexService::index_jsonl(
        &database,
        &ToolId::Codex,
        "first.jsonl",
        &first_path,
        operation_id,
    )
    .unwrap();
    let error = SessionIndexService::index_jsonl(
        &database,
        &ToolId::Codex,
        "second.jsonl",
        &second_path,
        operation_id,
    )
    .unwrap_err();
    assert!(matches!(
        error.code,
        crate::domain::ErrorCode::OperationIdConflict
    ));
}

#[test]
fn session_discovery_lists_fixed_directory_files_without_exposing_absolute_paths() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    fs::create_dir_all(root.paths.sessions_dir.join("nested")).unwrap();
    fs::write(root.paths.sessions_dir.join("nested/events.jsonl"), b"{}").unwrap();
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO session_files(file_path,tool_id,file_size,byte_offset,index_status,last_error) VALUES('missing.jsonl','codex',10,3,'missing','文件不存在')",
                [],
            )?;
            Ok(())
        })
        .unwrap();

    let file_list = SessionIndexService::discover_in_roots(
        &database,
        &root.paths.sessions_dir,
        None,
        None,
        None,
    )
    .unwrap();
    let discovered = file_list
        .iter()
        .find(|item| item.file_path == "nested/events.jsonl")
        .unwrap();
    assert!(discovered.exists);
    assert_eq!(discovered.index_status, "unindexed");
    assert!(discovered.tool_id.is_none());
    assert!(
        !discovered
            .file_path
            .starts_with(root.paths.sessions_dir.to_string_lossy().as_ref())
    );
    let missing = file_list
        .iter()
        .find(|item| item.file_path == "missing.jsonl")
        .unwrap();
    assert!(!missing.exists);
    assert_eq!(missing.index_status, "missing");
}

#[test]
fn session_discovery_rejects_non_directory_root() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let file_root = root.paths.config_dir.join("sessions-file");
    fs::write(&file_root, b"not a directory").unwrap();
    let error = SessionIndexService::discover_in_roots(&database, &file_root, None, None, None)
        .unwrap_err();
    assert!(matches!(error.code, crate::domain::ErrorCode::PathConflict));
}

#[cfg(unix)]
#[test]
fn session_discovery_rejects_symlink_root() {
    use std::os::unix::fs::symlink;

    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let target = root.paths.config_dir.join("real-sessions");
    let link = root.paths.config_dir.join("sessions-link");
    fs::create_dir_all(&target).unwrap();
    symlink(&target, &link).unwrap();
    let error =
        SessionIndexService::discover_in_roots(&database, &link, None, None, None).unwrap_err();
    assert!(matches!(error.code, crate::domain::ErrorCode::PathConflict));
}
