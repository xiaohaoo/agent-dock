use super::*;
use crate::{
    application::tool_service::ToolService,
    domain::backup::{BackupListRequest, ToolRestorePointPlan},
    platform::{
        backup,
        filesystem::{self, FilePublishBoundary, FilePublishPlan},
    },
};

const ORIGINAL: &[u8] = b"original long-path skill content\n";
const UPDATED: &[u8] = b"updated long-path skill content\n";

fn long_skill() -> (ProjectionFixture, Uuid, String) {
    let fixture = ProjectionFixture::new(ToolId::Codex);
    let id = install(&fixture);
    let relative_path = format!(
        "{}/{}/{}",
        "a".repeat(180),
        "b".repeat(180),
        "c".repeat(150)
    );
    assert_eq!(relative_path.len(), 512);
    let source = fixture
        .root
        .paths
        .skills_dir
        .join(id.to_string())
        .join(&relative_path);
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(source, ORIGINAL).unwrap();
    refresh_source(&fixture, id);
    assert!(target(id).join(&relative_path).as_os_str().len() > 260);
    (fixture, id, relative_path)
}

fn refresh_source(fixture: &ProjectionFixture, id: Uuid) {
    let (file_list, _) =
        native_skills::capture(&fixture.root.paths.skills_dir.join(id.to_string())).unwrap();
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
}

#[test]
fn maximum_skill_path_updates_disables_and_reenables_with_exact_encrypted_restore_identity() {
    isolated(
        "long_paths::maximum_skill_path_updates_disables_and_reenables_with_exact_encrypted_restore_identity",
        || {
            let (fixture, id, relative_path) = long_skill();
            let path = target(id).join(&relative_path);
            let path_id = format!("codex.skill.{id}.{relative_path}");
            let (_, projection, request) = prepare(&fixture, &[]);
            let file = projection
                .file_list
                .iter()
                .find(|file| file.plan.path_id == path_id)
                .unwrap();
            assert!(!file.before_exists);
            assert!(
                fixture
                    .database
                    .project_first_restore_point(&file.plan)
                    .unwrap()
                    .is_none()
            );
            publish(&fixture, &projection, &request).unwrap();
            assert_eq!(fs::read(&path).unwrap(), ORIGINAL);
            fs::write(
                fixture
                    .root
                    .paths
                    .skills_dir
                    .join(id.to_string())
                    .join(&relative_path),
                UPDATED,
            )
            .unwrap();
            refresh_source(&fixture, id);
            let (_, projection, request) = prepare(&fixture, &[]);
            publish(&fixture, &projection, &request).unwrap();
            assert_eq!(fs::read(&path).unwrap(), UPDATED);
            let file = projection
                .file_list
                .iter()
                .find(|file| file.plan.path_id == path_id)
                .unwrap();
            let first = fixture
                .database
                .project_first_restore_point(&file.plan)
                .unwrap()
                .unwrap();
            assert_eq!(first.path_id, path_id);
            first.validate().unwrap();
            let envelope =
                fs::read(fixture.root.paths.encrypted_backup_path(first.backup_id)).unwrap();
            assert!(
                !envelope
                    .windows(ORIGINAL.len())
                    .any(|window| window == ORIGINAL)
            );
            let restored =
                backup::decrypt_with_keychain(&fixture.store, &first.keychain_ref, &envelope)
                    .unwrap();
            assert_eq!(restored.content.bytes(), ORIGINAL);
            assert_eq!(
                restored.normalized_path,
                lock::normalize_target_path(&path).unwrap()
            );
            let page = fixture
                .database
                .list_backups(&BackupListRequest {
                    cursor: None,
                    limit: 200,
                    backup_type: Some("tool_first_write".into()),
                })
                .unwrap();
            assert_eq!(
                page.items
                    .iter()
                    .filter(|entry| entry.source_path_id.as_deref() == Some(&path_id))
                    .count(),
                1
            );
            let (_, projection, request) = prepare(&fixture, &[id]);
            publish(&fixture, &projection, &request).unwrap();
            assert!(!path.exists());
            let (_, projection, request) = prepare(&fixture, &[]);
            publish(&fixture, &projection, &request).unwrap();
            assert_eq!(fs::read(&path).unwrap(), UPDATED);
            let file = projection
                .file_list
                .iter()
                .find(|file| file.plan.path_id == path_id)
                .unwrap();
            let reused = fixture
                .database
                .project_first_restore_point(&file.plan)
                .unwrap()
                .unwrap();
            assert_eq!(first, reused);
            let count: u64 = fixture.database.connection.lock().unwrap().query_row("SELECT COUNT(*) FROM backup_records WHERE backup_type='tool_first_write' AND source_path_id=?1", [&path_id], |row|row.get(0)).unwrap();
            assert_eq!(count, 1);
            assert_eq!(native_skills::capture(&target(id)).unwrap().0.len(), 4);
        },
    );
}

#[test]
fn maximum_skill_path_update_resumes_original_staging_and_backup_after_database_reopen() {
    isolated(
        "long_paths::maximum_skill_path_update_resumes_original_staging_and_backup_after_database_reopen",
        || {
            let (fixture, id, relative_path) = long_skill();
            let path = target(id).join(&relative_path);
            let (_, projection, request) = prepare(&fixture, &[]);
            publish(&fixture, &projection, &request).unwrap();
            fs::write(
                fixture
                    .root
                    .paths
                    .skills_dir
                    .join(id.to_string())
                    .join(&relative_path),
                UPDATED,
            )
            .unwrap();
            refresh_source(&fixture, id);
            let (_, projection, request) = prepare(&fixture, &[]);
            let operation_id = request.application.operation_id;
            fixture.database.connection.lock().unwrap().execute_batch(&format!("CREATE TRIGGER reject_long_publish BEFORE UPDATE ON operations WHEN NEW.operation_id='{operation_id}' AND NEW.phase='publishing' BEGIN SELECT RAISE(ABORT,'isolated long publish');END;")).unwrap();
            assert!(publish(&fixture, &projection, &request).is_err());
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute_batch("DROP TRIGGER reject_long_publish")
                .unwrap();
            assert_eq!(fs::read(&path).unwrap(), ORIGINAL);
            let temporary = FilePublishPlan::temporary_path_for(&path, operation_id).unwrap();
            assert!(temporary.as_os_str().len() > 260);
            assert_eq!(fs::read(&temporary).unwrap(), UPDATED);
            let point_list = fixture
                .database
                .config_rollback_plan(operation_id)
                .unwrap()
                .file_list
                .into_iter()
                .filter_map(|file| file.rollback_plan)
                .collect::<Vec<ToolRestorePointPlan>>();
            assert!(
                point_list
                    .iter()
                    .any(|point| point.path_id.ends_with(&relative_path))
            );
            let fixture = super::super::recovery::reopen(fixture);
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
            assert_eq!(fs::read(&path).unwrap(), UPDATED);
            assert!(!temporary.exists());
            for point in point_list {
                assert!(
                    fixture
                        .root
                        .paths
                        .encrypted_backup_path(point.backup_id)
                        .is_file()
                );
                let envelope =
                    fs::read(fixture.root.paths.encrypted_backup_path(point.backup_id)).unwrap();
                backup::decrypt_with_keychain(&fixture.store, &point.keychain_ref, &envelope)
                    .unwrap();
            }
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
fn maximum_skill_path_deleted_file_rollback_rejects_bad_evidence_and_resumes_original_intent() {
    isolated(
        "long_paths::maximum_skill_path_deleted_file_rollback_rejects_bad_evidence_and_resumes_original_intent",
        || {
            let (fixture, id, relative_path) = long_skill();
            let path = target(id).join(&relative_path);
            let (_, projection, request) = prepare(&fixture, &[]);
            publish(&fixture, &projection, &request).unwrap();
            let (_, projection, request) = prepare(&fixture, &[id]);
            let operation_id = request.application.operation_id;
            fixture.database.connection.lock().unwrap().execute_batch(&format!("CREATE TRIGGER reject_long_completion BEFORE UPDATE ON operations WHEN NEW.operation_id='{operation_id}' AND NEW.phase='completed' BEGIN SELECT RAISE(ABORT,'isolated long completion');END;")).unwrap();
            assert!(publish(&fixture, &projection, &request).is_err());
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute_batch("DROP TRIGGER reject_long_completion")
                .unwrap();
            assert!(!path.exists());
            let point = fixture
                .database
                .config_rollback_plan(operation_id)
                .unwrap()
                .file_list
                .into_iter()
                .find(|file| file.file_path == lock::normalize_target_path(&path).unwrap())
                .unwrap()
                .rollback_plan
                .unwrap();
            let key = fixture.store.get(&point.keychain_ref).unwrap().unwrap();
            fixture.store.delete(&point.keychain_ref).unwrap();
            let recovery_request = ConfigRecoveryRequest {
                operation_id,
                confirm: true,
            };
            assert!(
                ToolService::rollback_pending(
                    &fixture.database,
                    &fixture.root.paths,
                    &fixture.store,
                    &recovery_request
                )
                .is_err()
            );
            assert!(!path.exists());
            fixture.store.set(&point.keychain_ref, &key).unwrap();
            let envelope_path = fixture.root.paths.encrypted_backup_path(point.backup_id);
            let envelope = fs::read(&envelope_path).unwrap();
            fs::write(&envelope_path, b"damaged original envelope").unwrap();
            assert!(matches!(
                ToolService::rollback_pending(
                    &fixture.database,
                    &fixture.root.paths,
                    &fixture.store,
                    &recovery_request
                )
                .unwrap_err()
                .code,
                ErrorCode::BackupUnavailable
            ));
            assert!(!path.exists());
            fs::write(&envelope_path, &envelope).unwrap();
            filesystem::FILE_PUBLISH_HOOK.with_borrow_mut(|slot| {
                *slot = Some(Box::new(|boundary| {
                    if boundary == FilePublishBoundary::TemporarySynced {
                        return Err(CommandError::internal("隔离：长路径回滚准备中断"));
                    }
                    Ok(())
                }))
            });
            assert!(
                ToolService::rollback_pending(
                    &fixture.database,
                    &fixture.root.paths,
                    &fixture.store,
                    &recovery_request
                )
                .is_err()
            );
            filesystem::FILE_PUBLISH_HOOK.with_borrow_mut(|slot| *slot = None);
            assert!(!path.exists());
            let fixture = super::super::recovery::reopen(fixture);
            assert_eq!(
                ToolService::rollback_pending(
                    &fixture.database,
                    &fixture.root.paths,
                    &fixture.store,
                    &recovery_request
                )
                .unwrap()
                .status,
                "rolled_back"
            );
            assert_eq!(fs::read(&path).unwrap(), ORIGINAL);
            assert!(fs::read(target(id).join("zero.txt")).unwrap().is_empty());
            assert_eq!(point.path_id, format!("codex.skill.{id}.{relative_path}"));
        },
    );
}
