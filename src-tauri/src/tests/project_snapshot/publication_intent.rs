use super::*;
use crate::{
    domain::operation::OperationStatus,
    platform::{
        filesystem::{FilePublishPlan, sha256_bytes},
        lock,
    },
    repository::{
        ProjectApplyPlan, ProjectPublicationFile, config_operation_repository::ConfigFileRebase,
    },
};
use rusqlite::params;

struct PublicationFixture {
    root: TestRoot,
    database: Database,
    fixture: Fixture,
    request: ProjectApplyRequest,
    plan: ProjectApplyPlan,
    file_list: Vec<ProjectPublicationFile>,
    account: String,
}

impl PublicationFixture {
    fn new() -> Self {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let fixture = seed(&database);
        let account = format!(
            "provider/{}/api_key/{}",
            fixture.provider_id,
            Uuid::new_v4()
        );
        database.transaction(|transaction| {
            transaction.execute("INSERT INTO tool_bindings(tool_id,mode,current_provider_id,revision,updated_at) VALUES('claude_code','direct',?1,2,0)", [fixture.provider_id.to_string()])?;
            transaction.execute("INSERT INTO provider_credentials(provider_id,credential_kind,slot,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','','agent-dock',?2,0)", params![fixture.provider_id.to_string(),account])?;
            Ok(())
        }).unwrap();
        let mut snapshot =
            ProjectService::capture(&database, &[ToolId::Codex, ToolId::ClaudeCode]).unwrap();
        snapshot.tool_list[0].resource_snapshot_list[0].enabled = true;
        let project = save(&database, snapshot);
        let request = ProjectApplyRequest {
            operation_id: Uuid::new_v4(),
            project_id: project.project_id,
            snapshot_id: project.snapshot_id,
            expected_project_revision: None,
            expected_current_state_hash: None,
            resolution_list: Vec::new(),
            conflict_policy: ProjectConflictPolicy::ReplaceLocal,
            confirm: true,
        };
        let plan = ProjectService::prepare_apply(&database, &request).unwrap();
        let file_list = [
            (ToolId::Codex, "a-config.toml"),
            (ToolId::ClaudeCode, "b-settings.json"),
        ]
        .into_iter()
        .map(|(tool_id, name)| {
            let path = root.root.join(name);
            fs::write(&path, b"ORIGINAL-PRIVATE-FILE-CONTENT").unwrap();
            let contract = contract::catalog()
                .unwrap()
                .into_iter()
                .find(|entry| entry.tool_id == tool_id)
                .unwrap();
            ProjectPublicationFile {
                path_id: format!("{}.config", tool_id.as_str()),
                tool_id,
                file_path: lock::normalize_target_path(&path).unwrap(),
                before_exists: true,
                before_hash: sha256_bytes(b"ORIGINAL-PRIVATE-FILE-CONTENT"),
                after_exists: true,
                after_hash: sha256_bytes(b"PROJECTED-PRIVATE-FILE-CONTENT"),
                contract_version: contract.contract_version,
                observed_version: contract.verified_versions[0].clone(),
                cli_revision: Some(4),
            }
        })
        .collect();
        Self {
            root,
            database,
            fixture,
            request,
            plan,
            file_list,
            account,
        }
    }

    fn register(&self) -> Result<(), CommandError> {
        ProjectService::register_publication(&self.database, &self.plan, &self.file_list)
    }

    fn rows(&self) -> serde_json::Value {
        self.database.transaction(|transaction| {
            let mut query = transaction.prepare("SELECT o.cursor_json,p.target_state_json,p.source_versions_json,p.tool_id,p.expected_revision,(SELECT COUNT(*) FROM pending_operation_files f WHERE f.operation_id=p.operation_id) FROM operations o JOIN pending_operations p USING(operation_id) WHERE o.operation_id=?1")?;
            let row = query.query_row([self.request.operation_id.to_string()], |row| {
                Ok(serde_json::json!({"cursor":row.get::<_,String>(0)?,"target":row.get::<_,String>(1)?,"source":row.get::<_,String>(2)?,"tool":row.get::<_,Option<String>>(3)?,"revision":row.get::<_,u64>(4)?,"fileCount":row.get::<_,u64>(5)?}))
            })?;
            Ok(row)
        }).unwrap()
    }

    fn checkpoint(&self) -> Result<crate::repository::ProjectPublicationCheckpoint, CommandError> {
        ProjectService::publication_checkpoint(&self.database, self.request.operation_id)
    }

    fn assert_no_pending(&self) {
        let count: u64 = self.database.connection.lock().unwrap().query_row(
            "SELECT (SELECT COUNT(*) FROM operations WHERE operation_id=?1)+(SELECT COUNT(*) FROM pending_operations WHERE operation_id=?1)+(SELECT COUNT(*) FROM pending_operation_files WHERE operation_id=?1)",
            [self.request.operation_id.to_string()],|row|row.get(0),
        ).unwrap();
        assert_eq!(count, 0);
    }

    fn current(&self) -> serde_json::Value {
        serde_json::to_value(
            ProjectService::capture(&self.database, &[ToolId::Codex, ToolId::ClaudeCode]).unwrap(),
        )
        .unwrap()
    }
}

#[test]
fn project_publication_intent_registers_exact_sources_and_two_tools_without_binding_or_file_writes()
{
    let fixture = PublicationFixture::new();
    let before = fixture.current();
    fixture.register().unwrap();
    let stored = fixture.rows();
    assert_eq!(stored["tool"], serde_json::Value::Null);
    assert_eq!(stored["fileCount"], 2);
    let cursor: serde_json::Value =
        serde_json::from_str(stored["cursor"].as_str().unwrap()).unwrap();
    let intent = &cursor["targetState"]["projectPublicationIntent"];
    assert_eq!(
        intent["request"],
        serde_json::to_value(&fixture.request).unwrap()
    );
    assert_eq!(intent["projectRevision"], fixture.plan.project_revision());
    assert_eq!(
        intent["observedStateHash"],
        fixture.plan.source_state_hash()
    );
    assert_eq!(
        intent["publicationSourceHash"],
        fixture.plan.publication_sources().unwrap().source_sha256()
    );
    for secret in [
        &fixture.account,
        "PRIVATE-BODY-MUST-NOT-BE-CAPTURED",
        "PRIVATE-PATH-MUST-NOT-BE-CAPTURED",
        "ORIGINAL-PRIVATE-FILE-CONTENT",
        "PROJECTED-PRIVATE-FILE-CONTENT",
    ] {
        assert!(
            !stored.to_string().contains(secret),
            "unexpected source body/ref"
        );
    }
    for file in &fixture.file_list {
        assert_eq!(
            fs::read(&file.file_path).unwrap(),
            b"ORIGINAL-PRIVATE-FILE-CONTENT"
        );
        assert!(
            !FilePublishPlan::temporary_path_for(
                std::path::Path::new(&file.file_path),
                fixture.request.operation_id
            )
            .unwrap()
            .exists()
        );
    }
    let checkpoint = fixture.checkpoint().unwrap();
    assert_eq!(checkpoint.file_list.len(), 2);
    assert!(matches!(
        checkpoint.operation.status,
        OperationStatus::Accepted
    ));
    assert_eq!(
        checkpoint
            .plan
            .publication_sources()
            .unwrap()
            .source_sha256(),
        fixture.plan.publication_sources().unwrap().source_sha256()
    );
    assert_eq!(fixture.current(), before);
    assert!(
        ProjectService::pending_applies(&fixture.database)
            .unwrap()
            .is_empty()
    );
    assert!(
        fixture
            .database
            .list_pending_config_operations()
            .unwrap()
            .is_empty()
    );
    let mut reversed = fixture.file_list.clone();
    reversed.reverse();
    ProjectService::register_publication(&fixture.database, &fixture.plan, &reversed).unwrap();
    assert_eq!(fixture.rows(), stored);
    assert_eq!(fixture.current(), before);
}

#[test]
fn project_publication_intent_database_reopen_rebuilds_source_but_preserves_recovery_state() {
    let fixture = PublicationFixture::new();
    fixture.register().unwrap();
    let PublicationFixture {
        database,
        root,
        request,
        plan,
        ..
    } = fixture;
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    database.recover_interrupted_config_operations().unwrap();
    let checkpoint =
        ProjectService::publication_checkpoint(&database, request.operation_id).unwrap();
    assert!(matches!(
        checkpoint.operation.status,
        OperationStatus::RecoveryRequired
    ));
    assert_eq!(checkpoint.operation.operation_id, request.operation_id);
    assert_eq!(
        checkpoint.plan.source_state_hash(),
        plan.source_state_hash()
    );
    assert_eq!(
        checkpoint
            .plan
            .publication_sources()
            .unwrap()
            .source_sha256(),
        plan.publication_sources().unwrap().source_sha256()
    );
    assert!(
        database
            .set_config_pending_phase(request.operation_id, "publishing")
            .is_err()
    );
    assert_eq!(database.tool_binding(&ToolId::Codex).unwrap().revision, 17);
}

#[test]
fn project_publication_intent_rejects_changed_file_hash_path_and_cli_identity_on_same_operation() {
    for scenario in ["before", "after", "path", "path_id", "cli"] {
        let mut fixture = PublicationFixture::new();
        fixture.register().unwrap();
        let before = fixture.rows();
        match scenario {
            "before" => fixture.file_list[0].before_hash = sha256_bytes(b"another-before"),
            "after" => fixture.file_list[0].after_hash = sha256_bytes(b"another-after"),
            "path" => {
                let path = fixture.root.root.join("other-config.toml");
                fs::write(&path, b"other").unwrap();
                fixture.file_list[0].file_path = lock::normalize_target_path(&path).unwrap();
            }
            "path_id" => fixture.file_list[0].path_id = "codex.prompt_user".into(),
            "cli" => fixture.file_list[0].cli_revision = Some(5),
            _ => unreachable!(),
        }
        assert!(
            matches!(
                fixture.register().unwrap_err().code,
                ErrorCode::OperationIdConflict
            ),
            "{scenario}"
        );
        assert_eq!(fixture.rows(), before);
    }
}

#[test]
fn project_publication_intent_rejects_preview_empty_tools_and_changed_original_request() {
    for scenario in ["preview", "empty", "request"] {
        let mut fixture = PublicationFixture::new();
        let before = fixture.current();
        match scenario {
            "preview" => fixture.request.conflict_policy = ProjectConflictPolicy::PreviewOnly,
            "empty" => {
                fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute_batch("UPDATE tool_bindings SET revision=revision+1")
                    .unwrap();
                fixture.request.conflict_policy = ProjectConflictPolicy::KeepLocal;
            }
            "request" => fixture.request.conflict_policy = ProjectConflictPolicy::KeepLocal,
            _ => unreachable!(),
        }
        if scenario == "request" {
            // 两个计划在零写入阶段沿用同 ID，原意图登记后不能改用另一原请求。
            let other = ProjectService::prepare_apply(&fixture.database, &fixture.request).unwrap();
            fixture.register().unwrap();
            // 公开 prepare 本身已拒绝复用已有 ID。
            assert!(ProjectService::prepare_apply(&fixture.database, &fixture.request).is_err());
            assert!(matches!(
                ProjectService::register_publication(&fixture.database, &other, &fixture.file_list)
                    .unwrap_err()
                    .code,
                ErrorCode::OperationIdConflict
            ));
            continue;
        }
        fixture.plan = ProjectService::prepare_apply(&fixture.database, &fixture.request).unwrap();
        assert!(matches!(
            fixture.register().unwrap_err().code,
            ErrorCode::InvalidInput
        ));
        fixture.assert_no_pending();
        if scenario == "preview" {
            assert_eq!(fixture.current(), before);
        }
    }
}

#[test]
fn project_publication_intent_rejects_incomplete_extra_duplicate_and_invalid_file_sets() {
    for scenario in [
        "missing",
        "extra",
        "same_path",
        "duplicate_id",
        "relative",
        "hash",
        "unknown_path_id",
        "contract",
        "version",
        "same_tool_cli",
        "nine",
    ] {
        let mut fixture = PublicationFixture::new();
        let before = fixture.current();
        match scenario {
            "missing" => {
                fixture.file_list.pop();
            }
            "extra" => {
                let mut file = fixture.file_list[0].clone();
                file.tool_id = ToolId::GeminiCli;
                file.path_id = "gemini_cli.config".into();
                file.observed_version = "0.64.0".into();
                file.contract_version = contract::catalog()
                    .unwrap()
                    .iter()
                    .find(|contract| contract.tool_id == file.tool_id)
                    .unwrap()
                    .contract_version;
                file.file_path =
                    lock::normalize_target_path(&fixture.root.root.join("extra.env")).unwrap();
                fixture.file_list.push(file);
            }
            "same_path" => fixture.file_list[1].file_path = fixture.file_list[0].file_path.clone(),
            "duplicate_id" => fixture.file_list.push(fixture.file_list[0].clone()),
            "relative" => fixture.file_list[0].file_path = "relative.toml".into(),
            "hash" => fixture.file_list[0].after_hash = "invalid".into(),
            "unknown_path_id" => fixture.file_list[0].path_id = "codex.arbitrary".into(),
            "contract" => fixture.file_list[0].contract_version += 1,
            "version" => fixture.file_list[0].observed_version = "unverified".into(),
            "same_tool_cli" => {
                let mut file = fixture.file_list[0].clone();
                file.path_id = "codex.prompt_user".into();
                file.cli_revision = Some(5);
                file.file_path =
                    lock::normalize_target_path(&fixture.root.root.join("AGENTS.md")).unwrap();
                fixture.file_list.push(file);
            }
            "nine" => fixture.file_list = vec![fixture.file_list[0].clone(); 9],
            _ => unreachable!(),
        }
        assert!(fixture.register().is_err(), "{scenario}");
        fixture.assert_no_pending();
        assert_eq!(fixture.current(), before);
    }
}

#[test]
fn project_publication_intent_registration_and_checkpoint_reject_all_frozen_source_drift() {
    for registered in [false, true] {
        for scenario in [
            "project",
            "snapshot",
            "prompt",
            "provider",
            "credential",
            "new_binding",
            "ownership",
        ] {
            let fixture = PublicationFixture::new();
            if registered {
                fixture.register().unwrap();
            }
            fixture.database.transaction(|transaction| {
                match scenario {
                    "project"=>{transaction.execute("UPDATE projects SET revision=revision+1 WHERE id=?1",[fixture.request.project_id.to_string()])?;}
                    "snapshot"=>{transaction.execute("UPDATE project_snapshots SET provider_snapshot_json=json_set(provider_snapshot_json,'$.toolList[0].resourceSnapshotList[0].enabled',json('false')) WHERE project_id=?1",[fixture.request.project_id.to_string()])?;}
                    "prompt"=>{transaction.execute_batch("UPDATE prompts SET content='OTHER-PRIVATE-BODY'")?;}
                    "provider"=>{transaction.execute_batch("UPDATE providers SET name='changed without revision'")?;}
                    "credential"=>{transaction.execute_batch("UPDATE provider_credentials SET keychain_account=replace(keychain_account,'api_key','api_key/changed')")?;}
                    "new_binding"=>{transaction.execute("INSERT INTO prompt_bindings(prompt_id,tool_id,target_path,enabled,revision) VALUES(?1,'codex','rules/AGENTS.md',1,0)",[fixture.fixture.prompt_id.to_string()])?;}
                    "ownership"=>{transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,status,phase,cursor_json,created_at,updated_at) VALUES(?1,'prompt_sync','tool','committed','completed',?2,0,0)",params![Uuid::new_v4().to_string(),serde_json::json!({"targetState":{"manifest":{"toolId":"codex","filePath":"PRIVATE-OWNERSHIP-TARGET"}}}).to_string()])?;}
                    _=>unreachable!(),
                }Ok(())
            }).unwrap();
            let error = if registered {
                fixture.checkpoint().err().unwrap()
            } else {
                fixture.register().unwrap_err()
            };
            let message = serde_json::to_string(&error).unwrap();
            assert!(!message.contains("PRIVATE"));
            assert!(!message.contains(&fixture.account));
            if registered {
                assert!(fixture.register().is_err());
                assert_eq!(fixture.rows()["fileCount"], 2);
            } else {
                fixture.assert_no_pending();
            }
            assert_eq!(
                fixture
                    .database
                    .tool_binding(&ToolId::Codex)
                    .unwrap()
                    .revision,
                17
            );
        }
    }
}

#[test]
fn project_publication_intent_detects_cursor_pending_file_or_owner_corruption_without_repairing_it()
{
    for scenario in [
        "cursor",
        "pending",
        "source",
        "hash",
        "parent_revision",
        "owner",
        "request",
        "file_hash",
        "file_tool",
        "temp",
        "extra_owner",
        "missing_file",
        "version",
    ] {
        let fixture = PublicationFixture::new();
        fixture.register().unwrap();
        fixture.database.transaction(|transaction| {
            let id=fixture.request.operation_id.to_string();
            match scenario {
                "cursor"=>{transaction.execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.targetState.projectPublicationIntent.projectRevision',44) WHERE operation_id=?1",[&id])?;}
                "pending"=>{transaction.execute("UPDATE pending_operations SET target_state_json=json_remove(target_state_json,'$.projectPublicationIntent') WHERE operation_id=?1",[&id])?;}
                "source"=>{transaction.execute("UPDATE pending_operations SET source_versions_json='{}' WHERE operation_id=?1",[&id])?;}
                "hash"=>{transaction.execute("UPDATE pending_operations SET request_hash=?2 WHERE operation_id=?1",params![id,sha256_bytes(b"other")])?;}
                "parent_revision"=>{transaction.execute("UPDATE pending_operations SET expected_revision=44 WHERE operation_id=?1",[&id])?;}
                "owner"=>{transaction.execute("UPDATE operations SET owner_id=?2 WHERE operation_id=?1",params![id,Uuid::new_v4().to_string()])?;}
                "request"=>{transaction.execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.requestHash','wrong') WHERE operation_id=?1",[&id])?;}
                "file_hash"=>{transaction.execute("UPDATE pending_operation_files SET after_hash=?2 WHERE operation_id=?1",params![id,sha256_bytes(b"changed")])?;}
                "file_tool"=>{transaction.execute("UPDATE pending_operation_files SET tool_id='gemini_cli' WHERE operation_id=?1",[&id])?;}
                "temp"=>{transaction.execute("UPDATE pending_operation_files SET temp_path='unexpected-temp' WHERE operation_id=?1",[&id])?;}
                "extra_owner"=>{transaction.execute("UPDATE operations SET cursor_json=json_insert(cursor_json,'$.fileOwnerList[#]',json('{\"filePath\":\"extra\",\"toolId\":\"codex\"}')) WHERE operation_id=?1",[&id])?;}
                "missing_file"=>{transaction.execute("DELETE FROM pending_operation_files WHERE operation_id=?1 AND tool_id='codex'",[&id])?;}
                "version"=>{transaction.execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.publicationFormatVersion',3) WHERE operation_id=?1",[&id])?;}
                _=>unreachable!(),
            }Ok(())
        }).unwrap();
        let before = fixture.rows();
        assert!(fixture.checkpoint().is_err(), "{scenario}");
        assert!(fixture.register().is_err(), "{scenario}");
        assert_eq!(fixture.rows(), before);
    }
}

#[test]
fn project_publication_intent_sql_and_outer_commit_failures_leave_no_partial_rows_then_retry_original_id()
 {
    for commit_failure in [false, true] {
        let fixture = PublicationFixture::new();
        let before = fixture.current();
        {
            let connection = fixture.database.connection.lock().unwrap();
            if commit_failure {
                connection.execute_batch("CREATE TABLE publication_commit_parent(id INTEGER PRIMARY KEY);CREATE TABLE publication_commit_failure(id INTEGER REFERENCES publication_commit_parent(id) DEFERRABLE INITIALLY DEFERRED);CREATE TRIGGER reject_publication AFTER INSERT ON pending_operation_files BEGIN INSERT INTO publication_commit_failure(id) VALUES(1);END;").unwrap();
            } else {
                connection.execute_batch("CREATE TRIGGER reject_publication BEFORE INSERT ON pending_operation_files WHEN NEW.tool_id='claude_code' BEGIN SELECT RAISE(ABORT,'isolated file statement failure');END;").unwrap();
            }
        }
        let error = fixture.register().unwrap_err();
        if commit_failure {
            assert!(matches!(error.code, ErrorCode::DatabaseCommitFailed));
        }
        fixture.assert_no_pending();
        assert_eq!(fixture.current(), before);
        fixture
            .database
            .connection
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER reject_publication")
            .unwrap();
        fixture.register().unwrap();
        assert_eq!(fixture.rows()["fileCount"], 2);
    }
}

#[test]
fn project_publication_intent_concurrent_registration_is_one_group_and_blocks_internal_apply_or_generic_commit()
 {
    let fixture = PublicationFixture::new();
    std::thread::scope(|scope| {
        let first = scope.spawn(|| fixture.register());
        let second = scope.spawn(|| fixture.register());
        first.join().unwrap().unwrap();
        second.join().unwrap().unwrap();
    });
    assert_eq!(fixture.rows()["fileCount"], 2);
    assert!(matches!(
        ProjectService::apply_prepared(&fixture.database, &fixture.plan)
            .unwrap_err()
            .code,
        ErrorCode::OperationInProgress
    ));
    assert!(ProjectService::apply(&fixture.database, &fixture.request).is_err());
    let hash = sha256_bytes(&serde_json::to_vec(&fixture.request).unwrap());
    assert!(matches!(
        fixture
            .database
            .complete_config_pending(fixture.request.operation_id, &hash, "committed", None)
            .unwrap_err()
            .code,
        ErrorCode::UnsupportedVersion
    ));
    fixture.checkpoint().unwrap();
    assert_eq!(
        fixture
            .database
            .tool_binding(&ToolId::Codex)
            .unwrap()
            .revision,
        17
    );
}

#[test]
fn project_publication_intent_frozen_file_plan_cannot_be_changed_by_generic_rebase() {
    let fixture = PublicationFixture::new();
    fixture.register().unwrap();
    fixture
        .database
        .set_config_pending_phase(fixture.request.operation_id, "publishing")
        .unwrap();
    let before = fixture.rows();
    let file_list: Vec<_> = fixture
        .file_list
        .iter()
        .map(|file| ConfigFileRebase {
            file_path: &file.file_path,
            before_hash: &file.before_hash,
            after_hash: &file.after_hash,
        })
        .collect();
    assert!(matches!(
        fixture
            .database
            .rebase_config_pending_files(fixture.request.operation_id, 2, &file_list)
            .unwrap_err()
            .code,
        ErrorCode::UnsupportedVersion
    ));
    assert_eq!(fixture.rows(), before);
    fixture.checkpoint().unwrap();
}

#[test]
fn project_publication_intent_other_project_same_tool_and_same_project_other_operation_are_reserved()
 {
    for same_project in [false, true] {
        let fixture = PublicationFixture::new();
        let mut second_request = fixture.request.clone();
        second_request.operation_id = Uuid::new_v4();
        if !same_project {
            let project = ProjectService::save(
                &fixture.database,
                &ProjectSaveRequest {
                    operation_id: Uuid::new_v4(),
                    project_id: None,
                    expected_revision: 0,
                    name: "另一个项目".into(),
                    directory_id: "projects/other-publication".into(),
                    snapshot: fixture.plan.snapshot().clone(),
                    confirm: true,
                },
            )
            .unwrap();
            second_request.project_id = project.project_id;
            second_request.snapshot_id = project.snapshot_id;
        }
        let second_plan =
            ProjectService::prepare_apply(&fixture.database, &second_request).unwrap();
        fixture.register().unwrap();
        let before = fixture.rows();
        assert!(matches!(
            ProjectService::register_publication(
                &fixture.database,
                &second_plan,
                &fixture.file_list
            )
            .unwrap_err()
            .code,
            ErrorCode::RecoveryRequired
        ));
        assert_eq!(fixture.rows(), before);
        let count: u64 = fixture
            .database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM operations WHERE operation_id=?1",
                [second_request.operation_id.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
    }
}

#[test]
fn project_publication_intent_rejects_existing_non_native_operation_and_terminal_native_receipt() {
    for terminal in [false, true] {
        let fixture = PublicationFixture::new();
        if terminal {
            fixture.register().unwrap();
            let hash = sha256_bytes(&serde_json::to_vec(&fixture.request).unwrap());
            fixture
                .database
                .complete_config_pending(fixture.request.operation_id, &hash, "not_published", None)
                .unwrap();
        } else {
            fixture.database.connection.lock().unwrap().execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,status,phase,cursor_json,created_at,updated_at) VALUES(?1,'backup','app','completed','completed','{}',0,0)",[fixture.request.operation_id.to_string()]).unwrap();
        }
        assert!(matches!(
            fixture.register().unwrap_err().code,
            ErrorCode::OperationIdConflict
        ));
        assert!(fixture.checkpoint().is_err());
        let count: u64 = fixture
            .database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM pending_operations WHERE operation_id=?1",
                [fixture.request.operation_id.to_string()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
        assert_eq!(
            fixture
                .database
                .tool_binding(&ToolId::Codex)
                .unwrap()
                .revision,
            17
        );
    }
}

#[test]
fn project_publication_intent_limits_corrupt_json_and_refuses_unknown_intent_version() {
    for scenario in ["size", "version"] {
        let fixture = PublicationFixture::new();
        fixture.register().unwrap();
        fixture
            .database
            .transaction(|transaction| {
                let mut target: serde_json::Value =
                    serde_json::from_str(&transaction.query_row::<String, _, _>(
                        "SELECT target_state_json FROM pending_operations WHERE operation_id=?1",
                        [fixture.request.operation_id.to_string()],
                        |row| row.get(0),
                    )?)
                    .unwrap();
                if scenario == "size" {
                    target["oversized"] = serde_json::Value::String("x".repeat(8 * 1024 * 1024));
                } else {
                    target["projectPublicationIntent"]["version"] = 2.into();
                }
                transaction.execute(
                    "UPDATE pending_operations SET target_state_json=?2 WHERE operation_id=?1",
                    params![fixture.request.operation_id.to_string(), target.to_string()],
                )?;
                Ok(())
            })
            .unwrap();
        let error = fixture.checkpoint().err().unwrap();
        assert!(matches!(
            error.code,
            ErrorCode::Conflict | ErrorCode::UnsupportedVersion
        ));
        assert!(fixture.register().is_err());
    }
}

#[test]
fn project_publication_intent_typed_plan_partial_files_reopen_then_encrypted_rollback_is_real() {
    use crate::{
        application::{backup_service::BackupService, tool_service::ToolService},
        domain::{
            ConfigRecoveryRequest,
            backup::{ToolRestorePointKind, ToolRestorePointPlan},
        },
        platform::lock::TargetLock,
    };
    use std::path::Path;
    let fixture = PublicationFixture::new();
    let before = fixture.current();
    fixture.register().unwrap();
    let store = MemoryCredentialStore(Mutex::new(HashMap::new()));
    for file in &fixture.file_list {
        for kind in [
            ToolRestorePointKind::ToolFirstWrite,
            ToolRestorePointKind::OperationRollback,
        ] {
            let plan = ToolRestorePointPlan::new(
                fixture.request.operation_id,
                file.tool_id.clone(),
                file.path_id.clone(),
                kind,
            );
            BackupService::capture_tool_file(
                &fixture.database,
                &fixture.root.paths,
                &store,
                &plan,
                Path::new(&file.file_path),
            )
            .unwrap();
        }
    }
    {
        let _lock_list: Vec<_> = fixture
            .file_list
            .iter()
            .map(|file| {
                TargetLock::acquire_for_path(
                    &fixture.root.paths.lock_dir,
                    Path::new(&file.file_path),
                )
                .unwrap()
            })
            .collect();
        fixture
            .database
            .set_config_pending_phase(fixture.request.operation_id, "publishing")
            .unwrap();
        for (index, file) in fixture.file_list.iter().enumerate() {
            let plan = FilePublishPlan::new(
                Path::new(&file.file_path),
                Some(&file.before_hash),
                &file.after_hash,
                fixture.request.operation_id,
            )
            .unwrap();
            plan.prepare(b"PROJECTED-PRIVATE-FILE-CONTENT").unwrap();
            fixture
                .database
                .set_config_file_phase(fixture.request.operation_id, &file.file_path, "staged")
                .unwrap();
            if index == 0 {
                plan.publish().unwrap();
                fixture
                    .database
                    .mark_config_file_published(
                        fixture.request.operation_id,
                        &file.file_path,
                        &file.after_hash,
                    )
                    .unwrap();
            }
        }
    }
    fixture.checkpoint().unwrap();
    let PublicationFixture {
        database,
        root,
        request,
        file_list,
        ..
    } = fixture;
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    let checkpoint =
        ProjectService::publication_checkpoint(&database, request.operation_id).unwrap();
    assert!(matches!(
        checkpoint.operation.status,
        OperationStatus::RecoveryRequired
    ));
    assert_eq!(
        fs::read(&file_list[0].file_path).unwrap(),
        b"PROJECTED-PRIVATE-FILE-CONTENT"
    );
    assert_eq!(
        fs::read(&file_list[1].file_path).unwrap(),
        b"ORIGINAL-PRIVATE-FILE-CONTENT"
    );
    for _ in 0..2 {
        let result = ToolService::rollback_pending(
            &database,
            &root.paths,
            &store,
            &ConfigRecoveryRequest {
                operation_id: request.operation_id,
                confirm: true,
            },
        )
        .unwrap();
        assert_eq!(result.status, "rolled_back");
    }
    for file in &file_list {
        assert_eq!(
            fs::read(&file.file_path).unwrap(),
            b"ORIGINAL-PRIVATE-FILE-CONTENT"
        );
        assert!(
            !FilePublishPlan::temporary_path_for(Path::new(&file.file_path), request.operation_id)
                .unwrap()
                .exists()
        );
    }
    assert_eq!(
        serde_json::to_value(
            ProjectService::capture(&database, &[ToolId::Codex, ToolId::ClaudeCode]).unwrap()
        )
        .unwrap(),
        before
    );
    assert!(ProjectService::publication_checkpoint(&database, request.operation_id).is_err());
}
