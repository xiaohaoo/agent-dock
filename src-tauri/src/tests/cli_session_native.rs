use super::*;
use crate::{
    application::{
        cli_activation_service::CliActivationService, cli_service::CliService,
        session_index_service::SessionIndexService,
    },
    domain::{cli_activation::*, cli_artifact::*, session::SessionIndexRequest},
    platform::{cli_artifact::CliArtifactWorkspace, filesystem::sha256_bytes, lock::TargetLock},
};
use std::{io::Read, sync::Arc};

#[test]
#[ignore = "需要脚本提供官方完整摘要核实的0.162.1缓存与隔离CODEX_HOME/PATH；不使用真实账号、不启动交互恢复"]
fn cli_session_managed_native_version_indexes_and_renders_absolute_restore_without_path_fallback() {
    tauri::async_runtime::block_on(async {
        let root =
            PathBuf::from(std::env::var_os("AGENT_DOCK_CLI_SESSION_ROOT").expect("需要隔离根"));
        let source = PathBuf::from(
            std::env::var_os("AGENT_DOCK_CLI_SESSION_SOURCE").expect("需要只读发行目录"),
        );
        assert!(root.is_absolute() && source.is_absolute());
        assert_eq!(
            std::env::var_os("CODEX_HOME").map(PathBuf::from),
            Some(root.join("codex-home"))
        );
        let paths = AppPaths::from_root(root.join("dock")).unwrap();
        let database = Arc::new(Database::open(&paths).unwrap());
        let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
        let release =
            CodexWindowsRelease::parse(&fs::read(root.join("official-release.json")).unwrap())
                .unwrap();
        assert_eq!(release.version, "0.162.1");
        let id = Uuid::new_v4();
        database.begin_cli_artifacts(id, &release).unwrap();
        let workspace = CliArtifactWorkspace::open(&paths, id, &release.artifact_list).unwrap();
        for artifact in &release.artifact_list {
            let file = source
                .join(if artifact.kind == CliArtifactKind::Codex {
                    "bin"
                } else {
                    "codex-resources"
                })
                .join(artifact.kind.file_name());
            let mut input = fs::File::open(file).unwrap().take(artifact.size + 1);
            let mut writer = workspace.begin(artifact, id).unwrap();
            let mut byte_array = vec![0_u8; 64 * 1024];
            loop {
                let count = input.read(&mut byte_array).unwrap();
                if count == 0 {
                    break;
                }
                writer.append(&byte_array[..count]).await.unwrap();
            }
            assert_eq!(writer.received(), artifact.size);
            writer.finish().await.unwrap();
        }
        drop(workspace);
        database.finish_cli_artifacts(id, &Ok(())).unwrap();
        let selected = CliActivationService::activate(
            database.clone(),
            &paths,
            &CliActivationRequest {
                operation_id: Uuid::new_v4(),
                expected_revision: 0,
                confirm: true,
                action: CliActivationAction::Activate {
                    artifact_operation_id: id,
                },
            },
        )
        .await
        .unwrap();
        assert_eq!(selected.revision, 1);
        let file_list = SessionIndexService::discover(&database, &paths.sessions_dir).unwrap();
        assert_eq!(file_list.len(), 1);
        let request = SessionIndexRequest {
            operation_id: Uuid::new_v4(),
            tool_id: ToolId::Codex,
            relative_path: file_list[0].file_path.clone(),
            confirm: true,
        };
        let indexed = SessionIndexService::index(&database, &store, &paths, &request).unwrap();
        assert_eq!(indexed.status, "indexed");
        let query = crate::domain::session::SessionQuery {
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
        };
        let session = database.list_sessions(&query).unwrap().items.remove(0);
        let restore =
            SessionService::restore_command(&database, &paths, session.session_id).unwrap();
        let exe = paths
            .config_dir
            .join("cli/staging")
            .join(id.to_string())
            .join("codex.exe");
        assert_eq!(restore.tool_version, "0.162.1");
        assert_eq!(restore.executable, exe.to_str().unwrap());
        assert_eq!(restore.executable_source, "agent_dock");
        assert_eq!(restore.managed_revision, Some(1));
        assert_eq!(restore.managed_artifact_operation_id, Some(id));
        assert_eq!(
            restore.argument_list,
            ["resume", &session.source_session_id]
        );
        assert!(restore.command_line.contains("work''s folder"));
        assert!(!root.join("external-executed.txt").exists());
        let resolution = CliService::resolve_for_tool(&database, &paths, &ToolId::Codex).unwrap();
        assert!(matches!(
            TargetLock::acquire_for_path(
                &paths.lock_dir,
                &paths.config_dir.join("cli-codex-install")
            )
            .err()
            .unwrap()
            .code,
            ErrorCode::LockBusy
        ));
        assert!(matches!(
            TargetLock::acquire_for_path(
                &paths.lock_dir,
                &paths.config_dir.join("cli-codex-selection")
            )
            .err()
            .unwrap()
            .code,
            ErrorCode::LockBusy
        ));
        assert!(
            fs::OpenOptions::new().write(true).open(&exe).is_err(),
            "文件租约期间不能改写受管exe"
        );
        let original_plan: String = database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT cursor_json FROM operations WHERE operation_id=?1",
                [id.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.release.version','0.161.0') WHERE operation_id=?1", [id.to_string()]).unwrap();
        assert!(matches!(
            resolution.verify_current(&database).unwrap_err().code,
            ErrorCode::Conflict
        ));
        database
            .connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE operations SET cursor_json=?2 WHERE operation_id=?1",
                rusqlite::params![id.to_string(), original_plan],
            )
            .unwrap();
        resolution.verify_current(&database).unwrap();
        drop(resolution);
        database
            .connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE sessions SET directory=NULL,directory_id=NULL WHERE id=?1",
                [session.session_id.to_string()],
            )
            .unwrap();
        let no_directory =
            SessionService::restore_command(&database, &paths, session.session_id).unwrap();
        assert!(no_directory.command_line.starts_with("& '"));
        assert!(no_directory.working_directory.is_none());
        let helper = exe.with_file_name("codex-command-runner.exe");
        let parked = root.join("held-helper.exe");
        fs::rename(&helper, &parked).unwrap();
        let error =
            SessionService::restore_command(&database, &paths, session.session_id).unwrap_err();
        assert!(
            !matches!(error.code, ErrorCode::UnsupportedVersion),
            "损坏受管文件应返回文件核实失败"
        );
        assert!(CliService::resolve_for_tool(&database, &paths, &ToolId::Codex).is_err());
        assert!(!root.join("external-executed.txt").exists());
        assert_eq!(database.cli_selection().unwrap(), selected);
        fs::rename(&parked, &helper).unwrap();
        let source_path = crate::platform::sessions::discover(&ToolId::Codex)
            .unwrap()
            .remove(0)
            .path;
        let source_hash = sha256_bytes(&fs::read(&source_path).unwrap());
        let export = SessionService::export_markdown(
            &database,
            &store,
            &crate::domain::session::SessionExportRequest {
                session_id: session.session_id,
            },
        )
        .unwrap();
        fs::write(root.join("session-managed-report.json"), serde_json::to_vec_pretty(&serde_json::json!({
            "scope":"真实官方缓存精确版本与生产会话入口；日志来自已留证的规范化原生夹具，不代表新交互恢复或真实账号",
            "selection":selected,"indexed":indexed,"restoreCommand":restore,"withoutDirectory":no_directory,
            "session":session,"fileList":file_list,"exportArtifact":export,
            "sourceLogSha256":source_hash,"pathFallbackExecuted":false,"selectionAndFileLocksHeld":true,"snapshotMutationRejected":true,
            "missingHelperErrorCode":error.code,"sourceLogModified":false
        })).unwrap()).unwrap();
    });
}
