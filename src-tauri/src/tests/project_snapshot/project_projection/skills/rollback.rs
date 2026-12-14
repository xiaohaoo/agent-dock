use super::*;
use crate::{
    application::tool_service::ToolService,
    domain::OperationAccepted,
    platform::filesystem::{self, FilePublishBoundary},
};

fn deleted(
    nested_count: usize,
) -> (
    ProjectionFixture,
    Uuid,
    ProjectProjectionResult,
    ProjectNativeApplyRequest,
) {
    let fixture = ProjectionFixture::new(ToolId::Codex);
    let id = install(&fixture);
    let source = fixture.root.paths.skills_dir.join(id.to_string());
    fs::create_dir(source.join("scripts")).unwrap();
    for index in 0..nested_count {
        fs::write(
            source.join(format!("scripts/run-{index}.sh")),
            b"#!/bin/sh\necho original\n",
        )
        .unwrap();
    }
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
    publish(&fixture, &projection, &request).unwrap();
    let (_, projection, request) = prepare(&fixture, &[id]);
    let operation_id = request.application.operation_id;
    fixture.database.connection.lock().unwrap().execute_batch(&format!("CREATE TRIGGER reject_deleted_commit BEFORE UPDATE ON operations WHEN NEW.operation_id='{operation_id}' AND NEW.phase='completed' BEGIN SELECT RAISE(ABORT,'isolated completion failure');END;")).unwrap();
    assert!(publish(&fixture, &projection, &request).is_err());
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_deleted_commit")
        .unwrap();
    assert!(native_skills::capture(&target(id)).unwrap().0.is_empty());
    (fixture, id, projection, request)
}

fn rollback(
    fixture: &ProjectionFixture,
    operation_id: Uuid,
) -> Result<OperationAccepted, CommandError> {
    ToolService::rollback_pending(
        &fixture.database,
        &fixture.root.paths,
        &fixture.store,
        &ConfigRecoveryRequest {
            operation_id,
            confirm: true,
        },
    )
}

#[test]
fn deleted_skill_rollback_recreates_nested_directories_and_replays_without_current_sources() {
    isolated(
        "rollback::deleted_skill_rollback_recreates_nested_directories_and_replays_without_current_sources",
        || {
            let (fixture, id, _, request) = deleted(8);
            let operation_id = request.application.operation_id;
            assert!(
                fixture
                    .database
                    .config_rollback_plan(operation_id)
                    .unwrap()
                    .file_list
                    .len()
                    > 9
            );
            let binding_before = serde_json::to_value(fixture.snapshot()).unwrap();
            fs::remove_dir(target(id).join("scripts")).unwrap();
            fs::remove_dir(target(id)).unwrap();
            fs::remove_dir(target(id).parent().unwrap()).unwrap();
            let fixture = super::super::recovery::reopen(fixture);
            let source = fixture.root.paths.skills_dir.join(id.to_string());
            fs::write(source.join("extra.txt"), b"changed internal source").unwrap();
            let provider_reference = fixture.database.connection.lock().unwrap().query_row("SELECT keychain_service,keychain_account FROM provider_credentials WHERE credential_kind='api_key' LIMIT 1", [], |row|Ok(CredentialRef { service:row.get(0)?, account:row.get(1)? })).unwrap();
            fixture.store.delete(&provider_reference).unwrap();
            assert!(
                ToolService::rollback_pending(
                    &fixture.database,
                    &fixture.root.paths,
                    &fixture.store,
                    &ConfigRecoveryRequest {
                        operation_id,
                        confirm: false
                    }
                )
                .is_err()
            );
            assert!(!target(id).exists());
            assert_eq!(
                rollback(&fixture, operation_id).unwrap().status,
                "rolled_back"
            );
            assert_eq!(
                fs::read(target(id).join("extra.txt")).unwrap(),
                b"managed file"
            );
            assert!(fs::read(target(id).join("zero.txt")).unwrap().is_empty());
            assert_eq!(native_skills::capture(&target(id)).unwrap().0.len(), 11);
            for index in 0..8 {
                assert_eq!(
                    fs::read(target(id).join(format!("scripts/run-{index}.sh"))).unwrap(),
                    b"#!/bin/sh\necho original\n"
                );
            }
            assert_eq!(
                serde_json::to_value(fixture.snapshot()).unwrap(),
                binding_before
            );
            assert!(
                fixture
                    .database
                    .pending_project_publications()
                    .unwrap()
                    .is_empty()
            );
            fs::write(
                target(id).join("extra.txt"),
                b"external edit after rollback",
            )
            .unwrap();
            assert_eq!(
                rollback(&fixture, operation_id).unwrap().status,
                "rolled_back"
            );
            assert_eq!(
                fs::read(target(id).join("extra.txt")).unwrap(),
                b"external edit after rollback"
            );
        },
    );
}

#[test]
fn deleted_skill_rollback_reopens_preparation_partial_publication_and_completion_failures() {
    isolated(
        "rollback::deleted_skill_rollback_reopens_preparation_partial_publication_and_completion_failures",
        || {
            for scenario in ["preparing", "published", "sql"] {
                let (fixture, id, projection, request) = deleted(1);
                let operation_id = request.application.operation_id;
                if scenario == "sql" {
                    fixture.database.connection.lock().unwrap().execute_batch(&format!("CREATE TRIGGER reject_rollback_commit BEFORE UPDATE ON operations WHEN NEW.operation_id='{operation_id}' AND NEW.phase='completed' BEGIN SELECT RAISE(ABORT,'isolated rollback completion');END;")).unwrap();
                } else {
                    let expected_boundary = if scenario == "preparing" {
                        FilePublishBoundary::TemporarySynced
                    } else {
                        FilePublishBoundary::Published
                    };
                    filesystem::FILE_PUBLISH_HOOK.with_borrow_mut(|slot| {
                        *slot = Some(Box::new(move |boundary| {
                            if boundary == expected_boundary {
                                return Err(CommandError::internal("隔离：Skill回滚中断"));
                            }
                            Ok(())
                        }))
                    });
                }
                assert!(rollback(&fixture, operation_id).is_err(), "{scenario}");
                filesystem::FILE_PUBLISH_HOOK.with_borrow_mut(|slot| *slot = None);
                if scenario == "sql" {
                    fixture
                        .database
                        .connection
                        .lock()
                        .unwrap()
                        .execute_batch("DROP TRIGGER reject_rollback_commit")
                        .unwrap();
                }
                if scenario == "preparing" {
                    assert!(
                        files(&projection)
                            .iter()
                            .filter(|file| file.path_id.contains(".skill."))
                            .all(|file| !Path::new(&file.file_path).exists())
                    );
                }
                assert!(!fixture.database.pending_project_publications().unwrap()[0].can_resume);
                let fixture = super::super::recovery::reopen(fixture);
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
                        files(&projection)
                    )
                    .is_err()
                );
                assert_eq!(
                    rollback(&fixture, operation_id).unwrap().status,
                    "rolled_back",
                    "{scenario}"
                );
                assert_eq!(native_skills::capture(&target(id)).unwrap().0.len(), 4);
                assert_eq!(
                    fs::read(target(id).join("extra.txt")).unwrap(),
                    b"managed file"
                );
                assert!(fs::read(target(id).join("zero.txt")).unwrap().is_empty());
            }
        },
    );
}

#[test]
fn deleted_skill_rollback_rejects_external_empty_files_missing_keys_and_damaged_envelopes() {
    isolated(
        "rollback::deleted_skill_rollback_rejects_external_empty_files_missing_keys_and_damaged_envelopes",
        || {
            for scenario in ["empty", "external", "key", "envelope"] {
                let (fixture, id, _, request) = deleted(1);
                let operation_id = request.application.operation_id;
                if scenario == "empty" || scenario == "external" {
                    fs::write(
                        target(id).join("extra.txt"),
                        if scenario == "empty" {
                            b"".as_slice()
                        } else {
                            b"external".as_slice()
                        },
                    )
                    .unwrap();
                } else {
                    let point = fixture
                        .database
                        .config_rollback_plan(operation_id)
                        .unwrap()
                        .file_list
                        .into_iter()
                        .find(|file| {
                            file.path_id.as_deref() == Some(&format!("codex.skill.{id}.extra.txt"))
                        })
                        .unwrap()
                        .rollback_plan
                        .unwrap();
                    if scenario == "key" {
                        fixture.store.delete(&point.keychain_ref).unwrap();
                    } else {
                        fs::write(
                            fixture.root.paths.encrypted_backup_path(point.backup_id),
                            b"damaged cipher",
                        )
                        .unwrap();
                    }
                }
                let error = rollback(&fixture, operation_id).unwrap_err();
                if scenario == "empty" || scenario == "external" {
                    assert!(matches!(error.code, ErrorCode::ExternalModified));
                }
                let file_list = native_skills::capture(&target(id)).unwrap().0;
                assert_eq!(
                    file_list.len(),
                    if scenario == "empty" || scenario == "external" {
                        1
                    } else {
                        0
                    },
                    "{scenario}"
                );
                assert_eq!(
                    fixture
                        .database
                        .pending_project_publications()
                        .unwrap()
                        .len(),
                    1
                );
            }
        },
    );
}

#[test]
fn mixed_skill_rollback_keeps_added_file_until_all_deleted_originals_are_ready() {
    isolated(
        "rollback::mixed_skill_rollback_keeps_added_file_until_all_deleted_originals_are_ready",
        || {
            let fixture = ProjectionFixture::new(ToolId::Codex);
            let id = install(&fixture);
            let (_, projection, request) = prepare(&fixture, &[]);
            publish(&fixture, &projection, &request).unwrap();
            let source = fixture.root.paths.skills_dir.join(id.to_string());
            fs::remove_file(source.join("extra.txt")).unwrap();
            fs::write(source.join("aaa-new.txt"), b"new managed file").unwrap();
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
            let operation_id = request.application.operation_id;
            fixture.database.connection.lock().unwrap().execute_batch(&format!("CREATE TRIGGER reject_mixed_commit BEFORE UPDATE ON operations WHEN NEW.operation_id='{operation_id}' AND NEW.phase='completed' BEGIN SELECT RAISE(ABORT,'isolated mixed completion');END;")).unwrap();
            assert!(publish(&fixture, &projection, &request).is_err());
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute_batch("DROP TRIGGER reject_mixed_commit")
                .unwrap();
            fs::write(
                target(id).join("zero.txt"),
                b"external conflict on last file",
            )
            .unwrap();
            assert!(matches!(
                rollback(&fixture, operation_id).unwrap_err().code,
                ErrorCode::ExternalModified
            ));
            assert_eq!(
                fs::read(target(id).join("aaa-new.txt")).unwrap(),
                b"new managed file"
            );
            assert!(!target(id).join("extra.txt").exists());
            fs::write(target(id).join("zero.txt"), b"").unwrap();
            let fixture = super::super::recovery::reopen(fixture);
            assert_eq!(
                rollback(&fixture, operation_id).unwrap().status,
                "rolled_back"
            );
            assert!(!target(id).join("aaa-new.txt").exists());
            assert_eq!(
                fs::read(target(id).join("extra.txt")).unwrap(),
                b"managed file"
            );
        },
    );
}

#[test]
fn deleted_skill_rollback_rejects_replaced_parent_and_tampered_frozen_intent() {
    isolated(
        "rollback::deleted_skill_rollback_rejects_replaced_parent_and_tampered_frozen_intent",
        || {
            for scenario in ["intent", "junction"] {
                let (fixture, id, _, request) = deleted(1);
                let operation_id = request.application.operation_id;
                let foreign = fixture.root.root.join("foreign-rollback");
                fs::create_dir(&foreign).unwrap();
                fs::write(foreign.join("sentinel"), b"keep foreign").unwrap();
                if scenario == "intent" {
                    // 随机临时根会改变首项排序；反转原值，不能把原本false的删除目标当作已篡改。
                    fixture.database.connection.lock().unwrap().execute("UPDATE pending_operations SET target_state_json=json_set(target_state_json,'$.projectPublicationIntent.fileList[0].afterExists',json(CASE json_extract(target_state_json,'$.projectPublicationIntent.fileList[0].afterExists') WHEN 1 THEN 'false' ELSE 'true' END)) WHERE operation_id=?1",[operation_id.to_string()]).unwrap();
                } else {
                    use std::os::windows::process::CommandExt;
                    fs::remove_dir(target(id).join("scripts")).unwrap();
                    fs::remove_dir(target(id)).unwrap();
                    let output=std::process::Command::new("powershell.exe").args(["-NoProfile","-NonInteractive","-Command","$ErrorActionPreference='Stop'; New-Item -ItemType Junction -Path $env:AGENT_DOCK_ROLLBACK_LINK -Target $env:AGENT_DOCK_ROLLBACK_FOREIGN | Out-Null"]).env("AGENT_DOCK_ROLLBACK_LINK",target(id)).env("AGENT_DOCK_ROLLBACK_FOREIGN",&foreign).creation_flags(0x08000000).output().unwrap();
                    assert!(output.status.success());
                }
                assert!(rollback(&fixture, operation_id).is_err(), "{scenario}");
                assert_eq!(fs::read(foreign.join("sentinel")).unwrap(), b"keep foreign");
                assert_eq!(fs::read_dir(&foreign).unwrap().count(), 1);
                if scenario == "junction" {
                    fs::remove_dir(target(id)).unwrap();
                }
                assert!(matches!(
                    fixture
                        .database
                        .operation_status(operation_id)
                        .unwrap()
                        .status,
                    crate::domain::operation::OperationStatus::RecoveryRequired
                ));
            }
        },
    );
}
