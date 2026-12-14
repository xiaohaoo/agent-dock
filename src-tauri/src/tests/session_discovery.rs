use super::TestRoot;
use crate::{
    application::session_index_service::SessionIndexService,
    domain::{CommandError, ErrorCode, session::SessionDiscoverySource},
    repository::Database,
};
use std::fs;

#[test]
fn session_discovery_entry_failure_keeps_same_tool_candidates_and_index_state() {
    use super::MemoryCredentialStore;
    use crate::{domain::ToolId, platform::sessions};
    use std::{collections::HashMap, sync::Mutex};
    use uuid::Uuid;

    for (source, tool, directory, healthy_name, oversized_name, fixture) in [
        (
            SessionDiscoverySource::ClaudeCode,
            ToolId::ClaudeCode,
            "project",
            "11111111-1111-4111-8111-000000000001.jsonl",
            "11111111-1111-4111-8111-000000000002.jsonl",
            include_str!("../../tests/fixtures/claude_code/3/main-session/input.jsonl"),
        ),
        (
            SessionDiscoverySource::Codex,
            ToolId::Codex,
            "2026/10/18",
            "rollout-2026-10-18T11-09-02-11111111-1111-4111-8111-000000000001.jsonl",
            "rollout-2026-10-18T11-09-02-11111111-1111-4111-8111-000000000002.jsonl",
            include_str!("../../tests/fixtures/codex/3/main-session/input.jsonl"),
        ),
        (
            SessionDiscoverySource::GeminiCli,
            ToolId::GeminiCli,
            "project/chats",
            "session-2026-10-18T03-37-11111111.jsonl",
            "session-2026-10-18T03-37-22222222.jsonl",
            include_str!("../../tests/fixtures/gemini_cli/4/main-session/input.jsonl"),
        ),
    ] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let native_root = root.root.join("native");
        let log_directory = native_root.join(directory);
        fs::create_dir_all(&log_directory).unwrap();
        fs::create_dir_all(root.root.join("work")).unwrap();
        if tool == ToolId::GeminiCli {
            fs::write(
                log_directory.parent().unwrap().join(".project_root"),
                root.root.join("work").to_str().unwrap(),
            )
            .unwrap();
        }
        let oversized = fs::File::create(log_directory.join(oversized_name)).unwrap();
        oversized.set_len(sessions::MAX_FILE_SIZE + 1).unwrap();
        let healthy_path = log_directory.join(healthy_name);
        let content = fixture
            .lines()
            .map(|line| {
                let mut event: serde_json::Value = serde_json::from_str(line).unwrap();
                if event.get("cwd").is_some() {
                    event["cwd"] = root.root.join("work").display().to_string().into();
                }
                if event["payload"].get("cwd").is_some() {
                    event["payload"]["cwd"] = root.root.join("work").display().to_string().into();
                }
                event.to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        fs::write(&healthy_path, &content).unwrap();
        let native_report = match tool {
            ToolId::ClaudeCode => sessions::discover_claude_report(&native_root),
            ToolId::Codex => sessions::discover_codex_report(&native_root),
            ToolId::GeminiCli => sessions::discover_gemini_report(&native_root),
            _ => unreachable!(),
        }
        .unwrap();
        assert_eq!(native_report.file_list.len(), 1);
        assert_eq!(native_report.failure_list.len(), 1);
        assert!(matches!(
            native_report.failure_list[0].error_code,
            ErrorCode::BodyTooLarge
        ));
        let entry_id = native_report.failure_list[0].entry_id.as_ref().unwrap();
        assert!(entry_id.starts_with(&format!("native:{}:", tool.as_str())));
        let strict = match tool {
            ToolId::ClaudeCode => sessions::discover_claude(&native_root),
            ToolId::Codex => sessions::discover_codex(&native_root),
            ToolId::GeminiCli => sessions::discover_gemini(&native_root),
            _ => unreachable!(),
        };
        assert!(matches!(
            strict,
            Err(CommandError {
                code: ErrorCode::BodyTooLarge,
                ..
            })
        ));
        let candidate = &native_report.file_list[0];
        let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
        let indexed =
            SessionIndexService::index_native(&database, &store, candidate, Uuid::new_v4())
                .unwrap();
        assert_eq!(indexed.status, "indexed");
        database.transaction(|transaction| {
            transaction.execute("INSERT INTO session_files(file_path,tool_id,file_size,byte_offset,index_status) VALUES(?1,?2,3,2,'indexed')", rusqlite::params![format!("native:{}:unobserved",tool.as_str()),tool.as_str()])?;
            Ok(())
        }).unwrap();
        let mut root_list = [Ok(None), Ok(None), Ok(None)];
        let slot = match source {
            SessionDiscoverySource::ClaudeCode => 0,
            SessionDiscoverySource::Codex => 1,
            SessionDiscoverySource::GeminiCli => 2,
            _ => unreachable!(),
        };
        root_list[slot] = Ok(Some(native_root.clone()));
        let report = SessionIndexService::discover_report_in_roots(
            &database,
            &root.paths.sessions_dir,
            root_list,
        )
        .unwrap();
        assert_eq!(report.file_list.len(), 1);
        assert_eq!(report.file_list[0].index_status, "indexed");
        assert_eq!(report.file_list[0].byte_offset, indexed.byte_offset);
        assert_eq!(report.failure_list[0].source, source);
        assert_eq!(report.failure_list[0].entry_id.as_ref(), Some(entry_id));
        let encoded = serde_json::to_string(&report).unwrap();
        assert!(!encoded.contains(oversized_name));
        assert!(!encoded.contains(root.root.to_str().unwrap()));
        assert_eq!(fs::read(&healthy_path).unwrap(), content.as_bytes());
        // 同源其他候选仍经安全句柄读取，不能因容错枚举放过硬链接。
        fs::hard_link(&healthy_path, root.root.join("external-link")).unwrap();
        assert!(matches!(
            SessionIndexService::index_native(&database, &store, candidate, Uuid::new_v4()),
            Err(CommandError {
                code: ErrorCode::PathConflict,
                ..
            })
        ));
        drop(oversized);
    }
}

#[test]
fn session_discovery_report_keeps_healthy_native_source_and_hides_failed_history() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let codex_root = root.root.join("codex-sessions");
    let day = codex_root.join("2026/10/18");
    fs::create_dir_all(&day).unwrap();
    let native = day.join("rollout-2026-10-18T11-09-02-11111111-1111-4111-8111-000000000001.jsonl");
    fs::write(&native, b"not valid JSON; discovery must not parse content").unwrap();
    fs::write(
        root.paths.sessions_dir.join("valid.jsonl"),
        b"also not JSON",
    )
    .unwrap();
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO session_files(file_path,tool_id,file_size,byte_offset,index_status) VALUES('native:claude_code:old','claude_code',10,4,'indexed'),('gone.jsonl','codex',10,4,'indexed')", [])?;
        Ok(())
    }).unwrap();
    let changes = database.connection.lock().unwrap().total_changes();
    let report = SessionIndexService::discover_report_in_roots(
        &database,
        &root.paths.sessions_dir,
        [
            Err(CommandError::invalid("secret-root-path-and-token")),
            Ok(Some(codex_root)),
            Ok(None),
        ],
    )
    .unwrap();
    assert_eq!(report.failure_list.len(), 1);
    assert_eq!(
        report.failure_list[0].source,
        SessionDiscoverySource::ClaudeCode
    );
    assert_eq!(report.file_list.len(), 3);
    assert!(
        report
            .file_list
            .iter()
            .any(|item| item.file_path.starts_with("native:codex:") && item.exists)
    );
    assert!(
        report
            .file_list
            .iter()
            .any(|item| item.file_path == "valid.jsonl" && item.exists)
    );
    assert!(
        !report
            .file_list
            .iter()
            .find(|item| item.file_path == "gone.jsonl")
            .unwrap()
            .exists
    );
    assert!(
        !report
            .file_list
            .iter()
            .any(|item| item.file_path.starts_with("native:claude_code:"))
    );
    let json = serde_json::to_string(&report).unwrap();
    assert!(!json.contains("secret-root-path-and-token"));
    assert!(!json.contains(root.root.to_str().unwrap()));
    assert_eq!(database.connection.lock().unwrap().total_changes(), changes);
    assert_eq!(
        fs::read(native).unwrap(),
        b"not valid JSON; discovery must not parse content"
    );
    let retry = SessionIndexService::discover_report_in_roots(
        &database,
        &root.paths.sessions_dir,
        [Ok(None), Ok(None), Ok(None)],
    )
    .unwrap();
    assert!(retry.failure_list.is_empty());
    assert!(
        retry
            .file_list
            .iter()
            .any(|item| item.file_path == "native:claude_code:old" && !item.exists)
    );
}

#[test]
fn session_discovery_report_isolates_directory_failures_and_does_not_invent_empty_success() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let invalid_root = root.root.join("root-file");
    fs::write(&invalid_root, b"not a directory").unwrap();
    let report = SessionIndexService::discover_report_in_roots(
        &database,
        &invalid_root,
        [
            Ok(Some(invalid_root.clone())),
            Ok(Some(invalid_root.clone())),
            Ok(Some(invalid_root.clone())),
        ],
    )
    .unwrap();
    assert!(report.file_list.is_empty());
    assert_eq!(report.failure_list.len(), 4);
    assert_eq!(
        report.failure_list[0].source,
        SessionDiscoverySource::InternalSessions
    );
    let error = SessionIndexService::discover_in_roots(&database, &invalid_root, None, None, None)
        .unwrap_err();
    assert!(matches!(error.code, ErrorCode::PathConflict));
    let report = SessionIndexService::discover_report_in_roots(
        &database,
        &root.paths.sessions_dir,
        [Ok(None), Ok(None), Ok(None)],
    )
    .unwrap();
    assert!(report.file_list.is_empty() && report.failure_list.is_empty());
}

#[test]
fn session_discovery_report_does_not_hide_database_corruption_as_partial_success() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    database.transaction(|transaction| {
        transaction.execute_batch("PRAGMA ignore_check_constraints=ON; INSERT INTO session_files(file_path,tool_id,file_size,byte_offset,index_status) VALUES('corrupt.jsonl','codex',-1,0,'indexed'); PRAGMA ignore_check_constraints=OFF;")?;
        Ok(())
    }).unwrap();
    assert!(
        SessionIndexService::discover_report_in_roots(
            &database,
            &root.paths.sessions_dir,
            [
                Err(CommandError::invalid("source failed")),
                Ok(None),
                Ok(None)
            ]
        )
        .is_err()
    );
}

#[test]
fn session_discovery_report_discards_source_that_exceeds_shared_limit() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    for index in 0..2000 {
        fs::write(root.paths.sessions_dir.join(format!("{index}.jsonl")), b"").unwrap();
    }
    let codex_root = root.root.join("codex");
    let day = codex_root.join("2026/10/18");
    fs::create_dir_all(&day).unwrap();
    fs::write(
        day.join("rollout-2026-10-18T11-09-02-11111111-1111-4111-8111-000000000001.jsonl"),
        b"{}",
    )
    .unwrap();
    let report = SessionIndexService::discover_report_in_roots(
        &database,
        &root.paths.sessions_dir,
        [Ok(None), Ok(Some(codex_root)), Ok(None)],
    )
    .unwrap();
    assert_eq!(report.file_list.len(), 2000);
    assert_eq!(report.failure_list.len(), 1);
    assert_eq!(report.failure_list[0].source, SessionDiscoverySource::Codex);
    assert!(matches!(
        report.failure_list[0].error_code,
        ErrorCode::InvalidInput
    ));
}
