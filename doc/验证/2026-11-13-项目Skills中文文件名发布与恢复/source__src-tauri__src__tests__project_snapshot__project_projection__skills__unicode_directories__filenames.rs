use super::*;

#[test]
fn unicode_filenames_resume_update_and_rollback_with_exact_encrypted_identity() {
    isolated(
        "unicode_directories::filenames::unicode_filenames_resume_update_and_rollback_with_exact_encrypted_identity",
        || {
            let (fixture, id) = unicode_skill();
            let relative = "参考资料/嵌套目录/说明.md";
            let empty = "参考资料/空白.txt";
            let emoji = "参考资料/📚.md";
            let source = fixture.root.paths.skills_dir.join(id.to_string());
            fs::write(source.join(relative), ORIGINAL).unwrap();
            fs::write(source.join(empty), b"").unwrap();
            fs::write(source.join(emoji), b"emoji resource").unwrap();
            refresh_source(&fixture, id);
            let path = target(id).join(relative);
            let (_, projection, request) = prepare(&fixture, &[]);
            assert!(!target(id).exists());
            let operation_id = request.application.operation_id;
            fixture.database.connection.lock().unwrap().execute_batch(&format!("CREATE TRIGGER reject_filename_publish BEFORE UPDATE ON operations WHEN NEW.operation_id='{operation_id}' AND NEW.phase='publishing' BEGIN SELECT RAISE(ABORT,'isolated Unicode filename staging');END;")).unwrap();
            assert!(publish(&fixture, &projection, &request).is_err());
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute_batch("DROP TRIGGER reject_filename_publish")
                .unwrap();
            let file_list = files(&projection);
            drop(projection);
            let fixture = super::super::super::recovery::reopen(fixture);
            let temporary = FilePublishPlan::temporary_path_for(&path, operation_id).unwrap();
            assert_eq!(fs::read(&temporary).unwrap(), ORIGINAL);
            assert!(!path.exists());
            let recovery = ConfigRecoveryRequest {
                operation_id,
                confirm: true,
            };
            let resume = || {
                ProjectProjectionService::resume_in_isolation(
                    &fixture.database,
                    &fixture.root.paths,
                    &fixture.store,
                    &recovery,
                    &CancellationToken::new(),
                    file_list.clone(),
                )
            };
            fs::write(&temporary, b"tampered filename staging").unwrap();
            assert!(resume().is_err());
            assert!(!path.exists());
            assert_eq!(fs::read(&temporary).unwrap(), b"tampered filename staging");
            fs::write(&temporary, ORIGINAL).unwrap();
            assert_eq!(resume().unwrap().status, "committed");
            assert_eq!(resume().unwrap().status, "committed");
            assert!(!temporary.exists());
            assert_eq!(fs::read(&path).unwrap(), ORIGINAL);
            assert!(fs::read(target(id).join(empty)).unwrap().is_empty());
            assert_eq!(fs::read(target(id).join(emoji)).unwrap(), b"emoji resource");

            fs::write(source.join(relative), UPDATED).unwrap();
            refresh_source(&fixture, id);
            let (_, projection, request) = prepare(&fixture, &[]);
            publish(&fixture, &projection, &request).unwrap();
            assert_eq!(fs::read(&path).unwrap(), UPDATED);
            let path_id = format!("codex.skill.{id}.{relative}");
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

            let (_, projection, request) = prepare(&fixture, &[id]);
            // 预览后中文文件的外改也必须在删除前被拒绝。
            fs::write(&path, b"external filename content").unwrap();
            assert!(publish(&fixture, &projection, &request).is_err());
            assert_eq!(fs::read(&path).unwrap(), b"external filename content");
            fs::write(&path, UPDATED).unwrap();
            let (_, projection, request) = prepare(&fixture, &[id]);
            let operation_id = request.application.operation_id;
            fixture.database.connection.lock().unwrap().execute_batch(&format!("CREATE TRIGGER reject_filename_complete BEFORE UPDATE ON operations WHEN NEW.operation_id='{operation_id}' AND NEW.phase='completed' BEGIN SELECT RAISE(ABORT,'isolated Unicode filename deletion');END;")).unwrap();
            assert!(publish(&fixture, &projection, &request).is_err());
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute_batch("DROP TRIGGER reject_filename_complete")
                .unwrap();
            assert!(!path.exists());
            assert!(!target(id).join(empty).exists());
            assert!(!target(id).join(emoji).exists());
            fs::remove_dir(target(id).join("参考资料/嵌套目录")).unwrap();
            fs::remove_dir(target(id).join("参考资料")).unwrap();
            drop(projection);
            let fixture = super::super::super::recovery::reopen(fixture);
            let recovery = ConfigRecoveryRequest {
                operation_id,
                confirm: true,
            };
            let rollback = || {
                ToolService::rollback_pending(
                    &fixture.database,
                    &fixture.root.paths,
                    &fixture.store,
                    &recovery,
                )
            };
            assert_eq!(rollback().unwrap().status, "rolled_back");
            assert_eq!(rollback().unwrap().status, "rolled_back");
            assert_eq!(fs::read(&path).unwrap(), UPDATED);
            assert!(fs::read(target(id).join(empty)).unwrap().is_empty());
            assert_eq!(fs::read(target(id).join(emoji)).unwrap(), b"emoji resource");
            let (_, projection, request) = prepare(&fixture, &[id]);
            publish(&fixture, &projection, &request).unwrap();
            assert!(!path.exists());
            assert_eq!(
                receipt(&fixture, request.application.operation_id)[0]["fileList"],
                serde_json::json!([])
            );
            let (_, projection, request) = prepare(&fixture, &[]);
            publish(&fixture, &projection, &request).unwrap();
            assert_eq!(fs::read(&path).unwrap(), UPDATED);
            assert!(fs::read(target(id).join(empty)).unwrap().is_empty());
            let file = projection
                .file_list
                .iter()
                .find(|file| file.plan.path_id == path_id)
                .unwrap();
            assert_eq!(
                fixture
                    .database
                    .project_first_restore_point(&file.plan)
                    .unwrap()
                    .unwrap(),
                first
            );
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
