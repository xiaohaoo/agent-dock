use super::*;
use crate::{
    application::{
        skill_install_service::SkillInstallService, skill_recovery_service::SkillRecoveryService,
        skill_service::SkillService,
    },
    domain::{operation::OperationStatus, skill::*},
    platform::filesystem::sha256_bytes,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::io::{Cursor, Write};
use zip::{ZipWriter, write::SimpleFileOptions};

fn interrupted_install(database: &Database, paths: &AppPaths) -> SkillInstallRequest {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for (path, bytes) in [
        ("SKILL.md", b"# Restore Skill".as_slice()),
        ("scripts/tool.txt", b"version-one"),
    ] {
        writer
            .start_file(path, SimpleFileOptions::default())
            .unwrap();
        writer.write_all(bytes).unwrap();
    }
    let bytes = writer.finish().unwrap().into_inner();
    let request = SkillInstallRequest {
        operation_id: Uuid::new_v4(),
        skill_id: Uuid::new_v4(),
        confirm: true,
        origin: SkillInstallOrigin::ZipArchive {
            archive_base64: STANDARD.encode(&bytes),
            archive_sha256: sha256_bytes(&bytes),
            root_path: None,
        },
    };
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_install BEFORE INSERT ON skills BEGIN SELECT RAISE(FAIL, 'injected'); END;").unwrap();
    let error = tauri::async_runtime::block_on(SkillInstallService::install(
        database,
        paths,
        request.clone(),
    ))
    .unwrap_err();
    assert!(matches!(error.code, ErrorCode::RecoveryRequired));
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_install;")
        .unwrap();
    request
}

fn action(request: &SkillInstallRequest, action: SkillRecoveryAction) -> SkillRecoveryRequest {
    SkillRecoveryRequest {
        operation_id: Uuid::new_v4(),
        install_operation_id: request.operation_id,
        action,
        confirm: true,
    }
}

fn view(database: &Database, paths: &AppPaths) -> SkillRecoveryView {
    SkillRecoveryService::list(
        database,
        paths,
        &SkillRecoveryQuery {
            cursor: None,
            limit: 20,
        },
    )
    .unwrap()
    .items
    .remove(0)
}

fn move_to_stage(paths: &AppPaths, request: &SkillInstallRequest) -> PathBuf {
    let stage_root = paths
        .skills_dir
        .join(format!(".agent-dock-install-{}", request.operation_id));
    fs::create_dir_all(&stage_root).unwrap();
    let stage = stage_root.join(request.skill_id.to_string());
    fs::rename(paths.skills_dir.join(request.skill_id.to_string()), &stage).unwrap();
    stage
}

#[test]
fn skill_recovery_commits_published_files_after_restart_and_replays_both_operations() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let request = interrupted_install(&database, &root.paths);
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    let listed = view(&database, &root.paths);
    assert!(matches!(listed.state, SkillRecoveryState::Published));
    assert!(listed.can_complete && !listed.can_discard);
    let recovery = action(&request, SkillRecoveryAction::Complete);
    let result = SkillRecoveryService::recover(&database, &root.paths, recovery.clone()).unwrap();
    assert_eq!(result.outcome, "completed");
    assert_eq!(
        SkillRecoveryService::recover(&database, &root.paths, recovery.clone())
            .unwrap()
            .outcome,
        "completed"
    );
    assert!(
        database
            .request_operation_cancel(recovery.operation_id)
            .is_err()
    );
    let original = tauri::async_runtime::block_on(SkillInstallService::install(
        &database,
        &root.paths,
        request.clone(),
    ))
    .unwrap();
    let page = database
        .search_skills(&SkillSearchRequest {
            query: None,
            cursor: None,
            limit: 20,
        })
        .unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(
        page.items[0].content_hash.as_deref(),
        Some(original.content_hash.as_str())
    );
    assert_eq!(
        page.items[0].installed_version.as_deref(),
        Some(original.installed_version.as_str())
    );
    let mut conflicting = recovery;
    conflicting.action = SkillRecoveryAction::Discard;
    assert!(matches!(
        SkillRecoveryService::recover(&database, &root.paths, conflicting)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
}

#[test]
fn skill_recovery_publishes_complete_stage_and_discards_partial_stage_only_on_confirmation() {
    for is_partial in [false, true] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let request = interrupted_install(&database, &root.paths);
        let stage = move_to_stage(&root.paths, &request);
        if is_partial {
            fs::remove_file(stage.join("scripts/tool.txt")).unwrap();
        }
        let listed = view(&database, &root.paths);
        assert_eq!(listed.can_complete, !is_partial);
        assert!(listed.can_discard);
        let mut recovery = action(
            &request,
            if is_partial {
                SkillRecoveryAction::Discard
            } else {
                SkillRecoveryAction::Complete
            },
        );
        recovery.confirm = false;
        assert!(SkillRecoveryService::recover(&database, &root.paths, recovery.clone()).is_err());
        assert!(stage.join("SKILL.md").exists());
        recovery.confirm = true;
        let result = SkillRecoveryService::recover(&database, &root.paths, recovery).unwrap();
        assert_eq!(
            result.outcome,
            if is_partial {
                "not_published"
            } else {
                "completed"
            }
        );
        assert_eq!(
            root.paths
                .skills_dir
                .join(request.skill_id.to_string())
                .exists(),
            !is_partial
        );
        assert!(!stage.parent().unwrap().exists());
    }
}

#[test]
fn skill_recovery_preserves_external_changes_unknown_files_and_duplicate_entities() {
    for change in ["content", "extra_file", "extra_directory", "both_entities"] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let request = interrupted_install(&database, &root.paths);
        let stage = move_to_stage(&root.paths, &request);
        match change {
            "content" => fs::write(stage.join("SKILL.md"), b"# User edit").unwrap(),
            "extra_file" => fs::write(stage.join("user.txt"), b"keep").unwrap(),
            "extra_directory" => fs::create_dir(stage.join("user-directory")).unwrap(),
            _ => {
                let target = root.paths.skills_dir.join(request.skill_id.to_string());
                fs::create_dir(&target).unwrap();
                fs::write(target.join("SKILL.md"), b"# User").unwrap();
            }
        }
        let listed = view(&database, &root.paths);
        assert!(matches!(listed.state, SkillRecoveryState::Conflict));
        assert!(!listed.can_complete && !listed.can_discard);
        assert!(
            SkillRecoveryService::recover(
                &database,
                &root.paths,
                action(&request, SkillRecoveryAction::Discard)
            )
            .is_err()
        );
        assert!(stage.exists());
        assert_eq!(
            fs::read(stage.join("SKILL.md")).unwrap(),
            if change == "content" {
                b"# User edit".as_slice()
            } else {
                b"# Restore Skill"
            }
        );
    }
}

#[test]
fn skill_recovery_metadata_failure_keeps_source_pending_and_allows_same_action_retry_after_restart()
{
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let request = interrupted_install(&database, &root.paths);
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_recovery BEFORE INSERT ON skills BEGIN SELECT RAISE(FAIL, 'recovery injected'); END;").unwrap();
    let recovery = action(&request, SkillRecoveryAction::Complete);
    assert!(SkillRecoveryService::recover(&database, &root.paths, recovery.clone()).is_err());
    assert!(matches!(
        database
            .operation_status(request.operation_id)
            .unwrap()
            .status,
        OperationStatus::RecoveryRequired
    ));
    assert!(matches!(
        database
            .operation_status(recovery.operation_id)
            .unwrap()
            .status,
        OperationStatus::Failed
    ));
    assert_eq!(
        database
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM skills", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_recovery;")
        .unwrap();
    assert_eq!(
        SkillRecoveryService::recover(&database, &root.paths, recovery)
            .unwrap()
            .outcome,
        "completed"
    );
}

#[test]
fn skill_recovery_scan_does_not_register_pending_published_skill_as_local_source() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let request = interrupted_install(&database, &root.paths);
    let scanned = SkillService::scan(
        &database,
        &root.paths,
        &SkillScanRequest {
            operation_id: Uuid::new_v4(),
            confirm: true,
        },
    )
    .unwrap();
    assert_eq!(scanned.updated_count, 0);
    assert!(
        scanned
            .issue_list
            .iter()
            .any(|issue| issue.code == "install_pending")
    );
    assert!(view(&database, &root.paths).can_complete);
    SkillRecoveryService::recover(
        &database,
        &root.paths,
        action(&request, SkillRecoveryAction::Complete),
    )
    .unwrap();
    assert!(
        database
            .search_skills(&SkillSearchRequest {
                query: None,
                cursor: None,
                limit: 20
            })
            .unwrap()
            .items[0]
            .source_url
            .as_ref()
            .unwrap()
            .starts_with("urn:sha256:")
    );
}

#[test]
fn skill_recovery_missing_legacy_plan_preserves_artifacts_and_only_finishes_absent_install() {
    for keep_artifact in [false, true] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let request = interrupted_install(&database, &root.paths);
        database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_remove(cursor_json,'$.installPlan') WHERE operation_id=?1", [request.operation_id.to_string()]).unwrap();
        if !keep_artifact {
            fs::remove_dir_all(root.paths.skills_dir.join(request.skill_id.to_string())).unwrap();
        }
        let listed = view(&database, &root.paths);
        assert!(matches!(listed.state, SkillRecoveryState::PlanMissing));
        assert!(!listed.can_complete);
        assert_eq!(listed.can_discard, !keep_artifact);
        let result = SkillRecoveryService::recover(
            &database,
            &root.paths,
            action(&request, SkillRecoveryAction::Discard),
        );
        assert_eq!(result.is_ok(), !keep_artifact);
    }
}

#[test]
fn skill_recovery_rejects_corrupted_plan_and_never_trusts_cursor_absolute_paths() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let request = interrupted_install(&database, &root.paths);
    let stage = move_to_stage(&root.paths, &request);
    database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.stagePath','C:/outside','$.targetPath','C:/outside') WHERE operation_id=?1", [request.operation_id.to_string()]).unwrap();
    assert!(view(&database, &root.paths).can_complete);
    database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.installPlan.fileList[0].relativePath','../outside') WHERE operation_id=?1", [request.operation_id.to_string()]).unwrap();
    let listed = view(&database, &root.paths);
    assert_eq!(listed.issue_code.as_deref(), Some("plan_invalid"));
    assert!(
        SkillRecoveryService::recover(
            &database,
            &root.paths,
            action(&request, SkillRecoveryAction::Discard)
        )
        .is_err()
    );
    assert!(stage.join("SKILL.md").exists());
}

#[test]
fn skill_recovery_marks_malformed_plan_and_pending_request_as_invalid() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let request = interrupted_install(&database, &root.paths);
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE operations SET cursor_json=json_set(cursor_json,'$.installPlan',json(?2)) WHERE operation_id=?1",
            rusqlite::params![request.operation_id.to_string(), serde_json::json!("损坏").to_string()],
        )
        .unwrap();
    let listed = view(&database, &root.paths);
    assert_eq!(listed.issue_code.as_deref(), Some("plan_invalid"));
    assert!(matches!(listed.state, SkillRecoveryState::Conflict));
    assert!(!listed.can_complete && !listed.can_discard);

    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let request = interrupted_install(&database, &root.paths);
    let recovery = action(&request, SkillRecoveryAction::Complete);
    database.begin_skill_install_recovery(&recovery).unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE operations SET cursor_json=json_set(cursor_json,'$.activeRecoveryRequest',json(?2)) WHERE operation_id=?1",
            rusqlite::params![request.operation_id.to_string(), serde_json::json!("损坏").to_string()],
        )
        .unwrap();
    let listed = view(&database, &root.paths);
    assert_eq!(
        listed.issue_code.as_deref(),
        Some("recovery_request_invalid")
    );
    assert!(!listed.can_complete && !listed.can_discard);
}

#[test]
fn skill_recovery_serializes_actions_and_retains_pending_request_across_restart() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let request = interrupted_install(&database, &root.paths);
    let recovery = action(&request, SkillRecoveryAction::Complete);
    database.begin_skill_install_recovery(&recovery).unwrap();
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    assert_eq!(
        view(&database, &root.paths)
            .pending_request
            .unwrap()
            .operation_id,
        recovery.operation_id
    );
    assert!(matches!(
        SkillRecoveryService::recover(
            &database,
            &root.paths,
            action(&request, SkillRecoveryAction::Complete)
        )
        .unwrap_err()
        .code,
        ErrorCode::OperationInProgress
    ));
    assert_eq!(
        SkillRecoveryService::recover(&database, &root.paths, recovery)
            .unwrap()
            .outcome,
        "completed"
    );
}

#[test]
fn skill_recovery_paginates_without_omissions_and_rejects_invalid_queries() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let one = interrupted_install(&database, &root.paths);
    let two = interrupted_install(&database, &root.paths);
    let first = SkillRecoveryService::list(
        &database,
        &root.paths,
        &SkillRecoveryQuery {
            cursor: None,
            limit: 1,
        },
    )
    .unwrap();
    assert!(first.has_more);
    let second = SkillRecoveryService::list(
        &database,
        &root.paths,
        &SkillRecoveryQuery {
            cursor: first.next_cursor,
            limit: 1,
        },
    )
    .unwrap();
    let found = [
        first.items[0].install_operation_id,
        second.items[0].install_operation_id,
    ];
    assert!(found.contains(&one.operation_id) && found.contains(&two.operation_id));
    assert!(!second.has_more);
    assert!(
        SkillRecoveryService::list(
            &database,
            &root.paths,
            &SkillRecoveryQuery {
                cursor: None,
                limit: 0
            }
        )
        .is_err()
    );
    assert!(
        SkillRecoveryService::list(
            &database,
            &root.paths,
            &SkillRecoveryQuery {
                cursor: Some("invalid".into()),
                limit: 20
            }
        )
        .is_err()
    );
}

#[test]
fn skill_recovery_preserves_github_branch_subdirectory_and_commit_in_recovered_metadata() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let mut request = interrupted_install(&database, &root.paths);
    let mut plan: SkillInstallPlan = serde_json::from_value(
        database
            .read_skill_recovery(request.operation_id)
            .unwrap()
            .cursor["installPlan"]
            .clone(),
    )
    .unwrap();
    let repository_id = Uuid::new_v4();
    // 受控 GitHub 来源夹具复用真实暂存实体，不访问网络或替代真实账号验收。
    request.origin = SkillInstallOrigin::GithubRepository {
        repository_id,
        repository_url: "https://github.com/example/skill-pack".into(),
        branch: "release/v2".into(),
        repository_path: Some("skills/restore".into()),
        expected_tree_sha: None,
    };
    plan.result.source = SkillInstallSource::GithubRepository;
    plan.result.repository_id = Some(repository_id);
    plan.result.source_url = "https://github.com/example/skill-pack".into();
    plan.result.branch = Some("release/v2".into());
    plan.result.repository_path = Some("skills/restore".into());
    plan.result.installed_version = "a".repeat(40);
    database.connection.lock().unwrap().execute("UPDATE operations SET cursor_json=json_set(cursor_json,'$.installPlan',json(?2),'$.origin',json(?3),'$.requestHash',?4) WHERE operation_id=?1", rusqlite::params![request.operation_id.to_string(), serde_json::to_string(&plan).unwrap(), serde_json::to_string(&request.origin).unwrap(), crate::repository::skill_request_hash(&request).unwrap()]).unwrap();
    move_to_stage(&root.paths, &request);
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    SkillRecoveryService::recover(
        &database,
        &root.paths,
        action(&request, SkillRecoveryAction::Complete),
    )
    .unwrap();
    let original = tauri::async_runtime::block_on(SkillInstallService::install(
        &database,
        &root.paths,
        request,
    ))
    .unwrap();
    assert_eq!(original.installed_version, "a".repeat(40));
    let connection = database.connection.lock().unwrap();
    let saved: (String, String, String, String) = connection.query_row("SELECT r.repository_url,r.branch,s.repository_path,s.installed_version FROM skills s JOIN skill_repos r ON r.id=s.repository_id WHERE s.id=?1", [original.skill_id.to_string()], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))).unwrap();
    assert_eq!(
        saved,
        (
            original.source_url,
            "release/v2".into(),
            "skills/restore".into(),
            original.installed_version
        )
    );
}

#[test]
fn skill_recovery_discard_transaction_rejects_changed_plan_or_owner() {
    for field in ["plan", "owner", "action"] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let request = interrupted_install(&database, &root.paths);
        let plan: SkillInstallPlan = serde_json::from_value(
            database
                .read_skill_recovery(request.operation_id)
                .unwrap()
                .cursor["installPlan"]
                .clone(),
        )
        .unwrap();
        fs::remove_dir_all(root.paths.skills_dir.join(request.skill_id.to_string())).unwrap();
        let recovery = action(&request, SkillRecoveryAction::Discard);
        database.begin_skill_install_recovery(&recovery).unwrap();
        let connection = database.connection.lock().unwrap();
        match field {
            "plan" => connection.execute("UPDATE operations SET cursor_json=json_remove(cursor_json,'$.installPlan') WHERE operation_id=?1", [request.operation_id.to_string()]).unwrap(),
            "owner" => connection.execute("UPDATE operations SET owner_id=?2 WHERE operation_id=?1", rusqlite::params![request.operation_id.to_string(), Uuid::new_v4().to_string()]).unwrap(),
            _ => connection.execute("UPDATE operations SET status='failed' WHERE operation_id=?1", [recovery.operation_id.to_string()]).unwrap(),
        };
        drop(connection);
        assert!(
            database
                .finish_skill_install_recovery(&recovery, Some(&plan), None)
                .is_err()
        );
        assert!(matches!(
            database
                .operation_status(request.operation_id)
                .unwrap()
                .status,
            OperationStatus::RecoveryRequired
        ));
    }
}

#[cfg(windows)]
#[test]
fn skill_recovery_rejects_windows_junction_without_touching_external_files() {
    use std::os::windows::process::CommandExt;
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let request = interrupted_install(&database, &root.paths);
    let stage = move_to_stage(&root.paths, &request);
    let outside = root.root.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("sentinel.txt"), b"keep outside").unwrap();
    let junction = stage.join("scripts");
    fs::remove_dir_all(&junction).unwrap();
    let output = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", "$ErrorActionPreference = 'Stop'; New-Item -ItemType Junction -Path $env:AGENT_DOCK_TEST_JUNCTION -Target $env:AGENT_DOCK_TEST_OUTSIDE | Out-Null"])
        .env("AGENT_DOCK_TEST_JUNCTION", &junction)
        .env("AGENT_DOCK_TEST_OUTSIDE", &outside)
        .creation_flags(0x08000000)
        .output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let listed = view(&database, &root.paths);
    assert_eq!(listed.issue_code.as_deref(), Some("reparse_point"));
    assert!(
        SkillRecoveryService::recover(
            &database,
            &root.paths,
            action(&request, SkillRecoveryAction::Discard)
        )
        .is_err()
    );
    assert_eq!(
        fs::read(outside.join("sentinel.txt")).unwrap(),
        b"keep outside"
    );
    fs::remove_dir(&junction).unwrap();
}

#[test]
fn skill_recovery_child_process_exit_is_classified_on_next_database_open() {
    let root = TestRoot::new();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tests::skill_recovery::skill_recovery_child",
            "--ignored",
            "--nocapture",
        ])
        .env("AGENT_DOCK_SKILL_RECOVERY_TEST_ROOT", &root.root)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(86));
    let database = Database::open(&root.paths).unwrap();
    let listed = view(&database, &root.paths);
    assert!(matches!(listed.state, SkillRecoveryState::Staged));
    let recovery = SkillRecoveryRequest {
        operation_id: Uuid::new_v4(),
        install_operation_id: listed.install_operation_id,
        action: SkillRecoveryAction::Complete,
        confirm: true,
    };
    assert_eq!(
        SkillRecoveryService::recover(&database, &root.paths, recovery)
            .unwrap()
            .outcome,
        "completed"
    );
}

#[test]
#[ignore = "由父测试在独立进程运行并模拟不执行析构的退出"]
fn skill_recovery_child() {
    let Some(root) = std::env::var_os("AGENT_DOCK_SKILL_RECOVERY_TEST_ROOT") else {
        return;
    };
    let paths = AppPaths::from_root(PathBuf::from(root)).unwrap();
    let database = Database::open(&paths).unwrap();
    let request = interrupted_install(&database, &paths);
    move_to_stage(&paths, &request);
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE operations SET status='running',phase='publishing' WHERE operation_id=?1",
            [request.operation_id.to_string()],
        )
        .unwrap();
    std::process::exit(86);
}
