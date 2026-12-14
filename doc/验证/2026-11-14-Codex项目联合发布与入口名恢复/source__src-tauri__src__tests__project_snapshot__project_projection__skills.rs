use super::*;
use crate::{
    domain::{
        ConfigRecoveryRequest,
        portable_snapshot::skill_content_hash,
        project::{ProjectApplyResult, ProjectNativeApplyRequest, ProjectResourceKind},
    },
    platform::native_skills,
    repository::{ProjectPublicationFile, ProjectSkillOwnership},
};
use std::{collections::BTreeSet, path::Path};
use tokio_util::sync::CancellationToken;

mod cancellation;
mod long_paths;
mod missing_directories;
mod name_case;
mod rollback;
mod staging_budget;
mod unicode_directories;

// 通过独立测试进程设置显式工具目录，避免修改并发测试或真实用户进程的环境。
fn isolated(test_name: &str, scenario: impl FnOnce()) {
    if std::env::var("AGENT_DOCK_PROJECT_SKILL_CASE").as_deref() == Ok(test_name) {
        scenario();
        return;
    }
    let root = TestRoot::new();
    let target = root.root.join("codex");
    fs::create_dir_all(target.join("skills")).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            &format!("tests::project_snapshot::project_projection::skills::{test_name}"),
            "--nocapture",
            "--test-threads=1",
        ])
        .env("CODEX_HOME", &target)
        .env("AGENT_DOCK_PROJECT_SKILL_CASE", test_name)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn install(fixture: &ProjectionFixture) -> Uuid {
    let id = Uuid::new_v4();
    let source = fixture.root.paths.skills_dir.join(id.to_string());
    fs::create_dir_all(&source).unwrap();
    fs::write(
        source.join("SKILL.md"),
        b"---\nname: isolated\ndescription: project fixture\n---\n# Skill\n",
    )
    .unwrap();
    fs::write(source.join("extra.txt"), b"managed file").unwrap();
    fs::write(source.join("zero.txt"), b"").unwrap();
    let (file_list, _) = native_skills::capture(&source).unwrap();
    let content_hash = skill_content_hash(id, &file_list);
    fixture.database.transaction(|transaction| {
        transaction.execute("INSERT INTO skills(id,name,install_path,content_hash,enabled,revision,created_at,updated_at) VALUES(?1,'isolated',?2,?3,1,1,0,0)", params![id.to_string(), format!("config/skills/{id}"), content_hash])?;
        transaction.execute("INSERT INTO skill_bindings(skill_id,tool_id,target_path,enabled,revision) VALUES(?1,'codex',?2,1,1)", params![id.to_string(), format!("skills/agent-dock-{id}")])?;
        Ok(())
    }).unwrap();
    id
}

fn target(id: Uuid) -> std::path::PathBuf {
    Path::new(&std::env::var_os("CODEX_HOME").unwrap())
        .join("skills")
        .join(format!("agent-dock-{id}"))
}

fn prepare(
    fixture: &ProjectionFixture,
    disabled_id_list: &[Uuid],
) -> (
    ProjectApplyPlan,
    ProjectProjectionResult,
    ProjectNativeApplyRequest,
) {
    let mut snapshot = fixture.snapshot();
    for resource in &mut snapshot.tool_list[0].resource_snapshot_list {
        if resource.resource_kind == ProjectResourceKind::Skill {
            resource.enabled = !disabled_id_list.contains(&resource.resource_id);
        }
    }
    let plan = fixture.prepare(snapshot);
    let mut input_list = fixture.inputs();
    for input in &mut input_list {
        input.original = SecretValue::new(fs::read(&input.file_path).unwrap());
    }
    let source = &plan.publication_sources().unwrap().tool_list()[0];
    let template = &input_list[0];
    let contract_version = template.contract_version;
    let observed_version = template.observed_version.clone();
    let cli_revision = template.cli_revision;
    for resource in source
        .resource_list
        .iter()
        .filter(|item| item.desired.resource_kind == ProjectResourceKind::Skill)
    {
        let id = resource.desired.resource_id;
        let root = target(id);
        let mut path_set: BTreeSet<_> = native_skills::capture(&root)
            .unwrap()
            .0
            .into_iter()
            .map(|file| file.relative_path.to_ascii_lowercase())
            .collect();
        if resource.desired.enabled {
            path_set.extend(
                native_skills::capture(&fixture.root.paths.skills_dir.join(id.to_string()))
                    .unwrap()
                    .0
                    .into_iter()
                    .map(|file| file.relative_path.to_ascii_lowercase()),
            );
        }
        for receipt in source
            .ownership_list
            .iter()
            .filter(|item| item.resource_kind == "skill")
        {
            let ownership: ProjectSkillOwnership =
                serde_json::from_slice(receipt.receipt.bytes()).unwrap();
            if ownership.skill_id == id {
                path_set.extend(
                    ownership
                        .file_list
                        .into_iter()
                        .map(|file| file.relative_path.to_ascii_lowercase()),
                );
            }
        }
        for path in path_set {
            let file_path = lock::normalize_target_path(&root.join(&path)).unwrap();
            let (original, before_exists) = match fs::read(&file_path) {
                Ok(bytes) => (bytes, true),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Vec::new(), false),
                Err(error) => panic!("读取隔离 Skill 失败：{error}"),
            };
            input_list.push(ProjectProjectionInput {
                tool_id: ToolId::Codex,
                path_id: format!("codex.skill.{id}.{path}"),
                file_path,
                original: SecretValue::new(original),
                before_exists,
                contract_version,
                observed_version: observed_version.clone(),
                cli_revision,
            });
        }
    }
    let projection = ProjectProjectionService::compose(
        &fixture.database,
        &fixture.store,
        &plan,
        input_list,
        Some(&fixture.root.paths),
    )
    .unwrap();
    let preview = ProjectProjectionService::preview_publication_in_isolation(
        &fixture.database,
        &fixture.root.paths,
        &fixture.store,
        &plan,
        files(&projection),
        &CancellationToken::new(),
    )
    .unwrap();
    let request = ProjectNativeApplyRequest {
        application: ProjectApplyRequest {
            operation_id: plan.operation_id(),
            project_id: plan.review().project_id,
            snapshot_id: plan.review().snapshot_id,
            expected_project_revision: None,
            expected_current_state_hash: None,
            resolution_list: Vec::new(),
            conflict_policy: ProjectConflictPolicy::ReplaceLocal,
            confirm: true,
        },
        expected_intent_hash: preview.intent_hash,
    };
    (plan, projection, request)
}

fn files(projection: &ProjectProjectionResult) -> Vec<ProjectPublicationFile> {
    let mut file_list: Vec<_> = projection
        .file_list
        .iter()
        .map(|file| file.plan.clone())
        .collect();
    file_list.sort_by(|left, right| left.file_path.cmp(&right.file_path));
    file_list
}

fn publish(
    fixture: &ProjectionFixture,
    projection: &ProjectProjectionResult,
    request: &ProjectNativeApplyRequest,
) -> Result<ProjectApplyResult, CommandError> {
    ProjectProjectionService::publish_in_isolation(
        &fixture.database,
        &fixture.root.paths,
        &fixture.store,
        request,
        files(projection),
        &CancellationToken::new(),
    )
}

fn receipt(fixture: &ProjectionFixture, operation_id: Uuid) -> serde_json::Value {
    let connection = fixture.database.connection.lock().unwrap();
    let cursor: String = connection
        .query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1 AND status='committed'",
            [operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    serde_json::from_str::<serde_json::Value>(&cursor).unwrap()["projectNativeReceipts"]["skillOwnershipList"].clone()
}

#[test]
fn project_skills_disable_repeat_and_reenable_commit_independent_receipts() {
    isolated(
        "project_skills_disable_repeat_and_reenable_commit_independent_receipts",
        || {
            let fixture = ProjectionFixture::new(ToolId::Codex);
            let id = install(&fixture);
            let (_, projection, request) = prepare(&fixture, &[]);
            publish(&fixture, &projection, &request).unwrap();
            assert!(projection.skill_ownership_list[0].file_list.len() == 3);
            let source_hash = projection.skill_ownership_list[0].source_hash.clone();
            let (_, disabled, request) = prepare(&fixture, &[id]);
            assert_eq!(
                disabled
                    .file_list
                    .iter()
                    .filter(|file| !file.plan.after_exists)
                    .count(),
                3
            );
            publish(&fixture, &disabled, &request).unwrap();
            assert!(native_skills::capture(&target(id)).unwrap().0.is_empty());
            assert_eq!(
                receipt(&fixture, request.application.operation_id)[0]["fileList"],
                serde_json::json!([])
            );
            assert_eq!(
                receipt(&fixture, request.application.operation_id)[0]["sourceHash"],
                source_hash
            );
            let (_, repeated, request) = prepare(&fixture, &[id]);
            assert!(
                repeated
                    .file_list
                    .iter()
                    .all(|file| !file.plan.path_id.contains(".skill."))
            );
            assert_eq!(repeated.skill_ownership_list.len(), 1);
            publish(&fixture, &repeated, &request).unwrap();
            assert_eq!(
                receipt(&fixture, request.application.operation_id)[0]["fileList"],
                serde_json::json!([])
            );
            let (_, enabled, request) = prepare(&fixture, &[]);
            assert!(
                enabled
                    .file_list
                    .iter()
                    .filter(|file| file.plan.path_id.contains(".skill."))
                    .all(|file| !file.before_exists && file.plan.after_exists)
            );
            publish(&fixture, &enabled, &request).unwrap();
            assert_eq!(native_skills::capture(&target(id)).unwrap().0.len(), 3);
            assert!(target(id).join("zero.txt").is_file());
            assert!(fs::read(target(id).join("zero.txt")).unwrap().is_empty());
            assert!(
                fixture
                    .database
                    .pending_project_publications()
                    .unwrap()
                    .is_empty()
            );
        },
    );
}

#[test]
fn project_skills_source_shrink_deletes_only_previously_owned_files() {
    isolated(
        "project_skills_source_shrink_deletes_only_previously_owned_files",
        || {
            let fixture = ProjectionFixture::new(ToolId::Codex);
            let id = install(&fixture);
            let (_, projection, request) = prepare(&fixture, &[]);
            publish(&fixture, &projection, &request).unwrap();
            let original = fs::read(target(id).join("SKILL.md")).unwrap();
            let source = fixture.root.paths.skills_dir.join(id.to_string());
            fs::remove_file(source.join("extra.txt")).unwrap();
            let (file_list, _) = native_skills::capture(&source).unwrap();
            fixture
                .database
                .transaction(|transaction| {
                    transaction.execute(
                        "UPDATE skills SET content_hash=?2,revision=revision+1 WHERE id=?1",
                        params![id.to_string(), skill_content_hash(id, &file_list)],
                    )?;
                    Ok(())
                })
                .unwrap();
            let (_, projection, request) = prepare(&fixture, &[]);
            assert_eq!(
                projection
                    .file_list
                    .iter()
                    .filter(|file| !file.plan.after_exists)
                    .count(),
                1
            );
            publish(&fixture, &projection, &request).unwrap();
            assert!(!target(id).join("extra.txt").exists());
            assert_eq!(fs::read(target(id).join("SKILL.md")).unwrap(), original);
            assert!(target(id).join("zero.txt").is_file());
            assert_eq!(
                receipt(&fixture, request.application.operation_id)[0]["fileList"]
                    .as_array()
                    .unwrap()
                    .len(),
                2
            );
        },
    );
}

#[test]
fn project_skills_reenable_rejects_damaged_historical_restore_point_or_missing_key() {
    isolated(
        "project_skills_reenable_rejects_damaged_historical_restore_point_or_missing_key",
        || {
            for scenario in ["envelope", "key", "path_case"] {
                let fixture = ProjectionFixture::new(ToolId::Codex);
                let id = install(&fixture);
                let (_, projection, request) = prepare(&fixture, &[]);
                publish(&fixture, &projection, &request).unwrap();
                let (_, projection, request) = prepare(&fixture, &[id]);
                publish(&fixture, &projection, &request).unwrap();
                let (_, projection, request) = prepare(&fixture, &[]);
                let (backup_id, reference): (String, String) = fixture.database.connection.lock().unwrap().query_row(
                    "SELECT id,keychain_ref_json FROM backup_records WHERE backup_type='tool_first_write' AND source_path_id=?1",
                    [format!("codex.skill.{id}.extra.txt")], |row| Ok((row.get(0)?, row.get(1)?)),
                ).unwrap();
                if scenario == "path_case" {
                    fixture
                        .database
                        .connection
                        .lock()
                        .unwrap()
                        .execute(
                            "UPDATE backup_records SET source_path_id=?2 WHERE id=?1",
                            params![backup_id, format!("codex.skill.{id}.EXTRA.txt")],
                        )
                        .unwrap();
                } else if scenario == "key" {
                    fixture
                        .store
                        .delete(&serde_json::from_str::<CredentialRef>(&reference).unwrap())
                        .unwrap();
                } else {
                    fs::write(
                        fixture
                            .root
                            .paths
                            .encrypted_backup_path(Uuid::parse_str(&backup_id).unwrap()),
                        b"damaged first point",
                    )
                    .unwrap();
                }
                assert!(
                    matches!(
                        publish(&fixture, &projection, &request).unwrap_err().code,
                        ErrorCode::BackupUnavailable
                    ),
                    "{scenario}"
                );
                assert!(native_skills::capture(&target(id)).unwrap().0.is_empty());
                assert!(
                    fixture
                        .database
                        .pending_project_publications()
                        .unwrap()
                        .is_empty()
                );
            }
        },
    );
}

#[test]
fn project_skills_empty_and_missing_targets_keep_each_skills_ownership_separate() {
    isolated(
        "project_skills_empty_and_missing_targets_keep_each_skills_ownership_separate",
        || {
            let fixture = ProjectionFixture::new(ToolId::Codex);
            let first_id = install(&fixture);
            let second_id = install(&fixture);
            let (_, projection, request) = prepare(&fixture, &[]);
            publish(&fixture, &projection, &request).unwrap();
            let (_, projection, request) = prepare(&fixture, &[first_id]);
            publish(&fixture, &projection, &request).unwrap();
            for file in native_skills::capture(&target(second_id)).unwrap().0 {
                fs::remove_file(target(second_id).join(file.relative_path)).unwrap();
            }
            let (_, projection, request) = prepare(&fixture, &[first_id, second_id]);
            assert_eq!(projection.skill_ownership_list.len(), 2);
            assert!(
                projection
                    .skill_ownership_list
                    .iter()
                    .all(|ownership| ownership.file_list.is_empty())
            );
            assert!(
                projection
                    .file_list
                    .iter()
                    .filter(|file| file.plan.path_id.contains(".skill."))
                    .all(|file| !file.before_exists && !file.plan.after_exists)
            );
            publish(&fixture, &projection, &request).unwrap();
            let saved = receipt(&fixture, request.application.operation_id);
            assert_eq!(saved.as_array().unwrap().len(), 2);
            let id_set: BTreeSet<_> = saved
                .as_array()
                .unwrap()
                .iter()
                .map(|ownership| ownership["skillId"].as_str().unwrap().to_owned())
                .collect();
            assert_eq!(
                id_set,
                BTreeSet::from([first_id.to_string(), second_id.to_string()])
            );
        },
    );
}

#[test]
fn project_skills_deleted_files_resume_after_commit_failure_and_database_reopen() {
    isolated(
        "project_skills_deleted_files_resume_after_commit_failure_and_database_reopen",
        || {
            let fixture = ProjectionFixture::new(ToolId::Codex);
            let id = install(&fixture);
            let (_, projection, request) = prepare(&fixture, &[]);
            publish(&fixture, &projection, &request).unwrap();
            let (_, projection, request) = prepare(&fixture, &[id]);
            let operation_id = request.application.operation_id;
            fixture.database.connection.lock().unwrap().execute_batch(&format!("CREATE TRIGGER reject_skill_commit BEFORE UPDATE ON operations WHEN NEW.operation_id='{operation_id}' AND NEW.phase='completed' BEGIN SELECT RAISE(ABORT,'isolated commit failure');END;")).unwrap();
            assert!(publish(&fixture, &projection, &request).is_err());
            assert!(native_skills::capture(&target(id)).unwrap().0.is_empty());
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute_batch("DROP TRIGGER reject_skill_commit")
                .unwrap();
            fs::remove_dir(target(id)).unwrap();
            fs::remove_dir(target(id).parent().unwrap()).unwrap();
            let fixture = super::recovery::reopen(fixture);
            let result = ProjectProjectionService::resume_in_isolation(
                &fixture.database,
                &fixture.root.paths,
                &fixture.store,
                &ConfigRecoveryRequest {
                    operation_id,
                    confirm: true,
                },
                &CancellationToken::new(),
                files(&projection),
            )
            .unwrap();
            assert_eq!(result.status, "committed");
            assert!(!target(id).parent().unwrap().exists());
            assert_eq!(
                receipt(&fixture, operation_id)[0]["fileList"],
                serde_json::json!([])
            );
            let repeated = ProjectProjectionService::resume_in_isolation(
                &fixture.database,
                &fixture.root.paths,
                &fixture.store,
                &ConfigRecoveryRequest {
                    operation_id,
                    confirm: true,
                },
                &CancellationToken::new(),
                Vec::new(),
            )
            .unwrap();
            assert_eq!(repeated.status, "committed");
        },
    );
}

#[test]
fn project_skills_resume_reenable_before_publication_creates_empty_file() {
    isolated(
        "project_skills_resume_reenable_before_publication_creates_empty_file",
        || {
            let fixture = ProjectionFixture::new(ToolId::Codex);
            let id = install(&fixture);
            let (_, projection, request) = prepare(&fixture, &[]);
            publish(&fixture, &projection, &request).unwrap();
            let (_, projection, request) = prepare(&fixture, &[id]);
            publish(&fixture, &projection, &request).unwrap();
            let (_, projection, request) = prepare(&fixture, &[]);
            let operation_id = request.application.operation_id;
            fixture.database.connection.lock().unwrap().execute_batch(&format!("CREATE TRIGGER reject_skill_begin BEFORE UPDATE ON operations WHEN NEW.operation_id='{operation_id}' AND NEW.phase='publishing' BEGIN SELECT RAISE(ABORT,'isolated publication boundary');END;")).unwrap();
            assert!(publish(&fixture, &projection, &request).is_err());
            for name in ["SKILL.md", "extra.txt", "zero.txt"] {
                assert!(!target(id).join(name).exists());
            }
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute_batch("DROP TRIGGER reject_skill_begin")
                .unwrap();
            let fixture = super::recovery::reopen(fixture);
            let extra_path = target(id).join("extra.txt");
            let foreign_temporary =
                crate::platform::filesystem::FilePublishPlan::temporary_path_for(
                    &extra_path,
                    Uuid::new_v4(),
                )
                .unwrap();
            fs::write(&foreign_temporary, b"managed file").unwrap();
            assert!(matches!(
                ProjectProjectionService::resume_in_isolation(
                    &fixture.database,
                    &fixture.root.paths,
                    &fixture.store,
                    &ConfigRecoveryRequest {
                        operation_id,
                        confirm: true
                    },
                    &CancellationToken::new(),
                    files(&projection),
                )
                .unwrap_err()
                .code,
                ErrorCode::Conflict
            ));
            assert!(!extra_path.exists());
            assert_eq!(fs::read(&foreign_temporary).unwrap(), b"managed file");
            fs::remove_file(&foreign_temporary).unwrap();
            let own_temporary = crate::platform::filesystem::FilePublishPlan::temporary_path_for(
                &extra_path,
                operation_id,
            )
            .unwrap();
            fs::write(&own_temporary, b"tampered staging").unwrap();
            assert!(
                ProjectProjectionService::resume_in_isolation(
                    &fixture.database,
                    &fixture.root.paths,
                    &fixture.store,
                    &ConfigRecoveryRequest {
                        operation_id,
                        confirm: true
                    },
                    &CancellationToken::new(),
                    files(&projection),
                )
                .is_err()
            );
            assert!(!extra_path.exists());
            fs::write(&own_temporary, b"managed file").unwrap();
            let result = ProjectProjectionService::resume_in_isolation(
                &fixture.database,
                &fixture.root.paths,
                &fixture.store,
                &ConfigRecoveryRequest {
                    operation_id,
                    confirm: true,
                },
                &CancellationToken::new(),
                files(&projection),
            )
            .unwrap();
            assert_eq!(result.status, "committed");
            assert_eq!(native_skills::capture(&target(id)).unwrap().0.len(), 3);
            assert!(target(id).join("zero.txt").is_file());
            assert!(fs::read(target(id).join("zero.txt")).unwrap().is_empty());
            assert!(
                fixture
                    .database
                    .pending_project_publications()
                    .unwrap()
                    .is_empty()
            );
        },
    );
}

#[test]
fn project_skills_external_edits_and_new_directory_files_stop_before_deletion() {
    isolated(
        "project_skills_external_edits_and_new_directory_files_stop_before_deletion",
        || {
            let fixture = ProjectionFixture::new(ToolId::Codex);
            let id = install(&fixture);
            let (_, projection, request) = prepare(&fixture, &[]);
            // 同样的目标正文也不能让无归属的外部文件被首次发布接管。
            let skill_bytes = fs::read(
                fixture
                    .root
                    .paths
                    .skills_dir
                    .join(id.to_string())
                    .join("SKILL.md"),
            )
            .unwrap();
            fs::create_dir_all(target(id)).unwrap();
            fs::write(target(id).join("SKILL.md"), &skill_bytes).unwrap();
            assert!(matches!(
                publish(&fixture, &projection, &request).unwrap_err().code,
                ErrorCode::UnsupportedVersion
            ));
            assert_eq!(fs::read(target(id).join("SKILL.md")).unwrap(), skill_bytes);
            fs::remove_file(target(id).join("SKILL.md")).unwrap();
            publish(&fixture, &projection, &request).unwrap();
            let (_, projection, request) = prepare(&fixture, &[id]);
            fs::write(target(id).join("extra.txt"), b"external edit").unwrap();
            let error = publish(&fixture, &projection, &request).unwrap_err();
            assert!(matches!(error.code, ErrorCode::ExternalModified));
            assert_eq!(
                fs::read(target(id).join("extra.txt")).unwrap(),
                b"external edit"
            );
            assert!(target(id).join("SKILL.md").exists());
            fs::write(target(id).join("extra.txt"), b"managed file").unwrap();
            fs::write(target(id).join("unknown.txt"), b"keep me").unwrap();
            let error = publish(&fixture, &projection, &request).unwrap_err();
            assert!(matches!(error.code, ErrorCode::Conflict));
            assert_eq!(
                fs::read(target(id).join("unknown.txt")).unwrap(),
                b"keep me"
            );
            assert!(target(id).join("SKILL.md").exists());
            assert!(
                fixture
                    .database
                    .pending_project_publications()
                    .unwrap()
                    .is_empty()
            );
        },
    );
}
