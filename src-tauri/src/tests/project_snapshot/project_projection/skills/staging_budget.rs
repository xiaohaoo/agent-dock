use super::*;
use crate::platform::filesystem::{self, FilePublishPlan};

#[test]
fn project_skills_resume_large_business_directory_without_counting_original_staging_twice() {
    isolated(
        "staging_budget::project_skills_resume_large_business_directory_without_counting_original_staging_twice",
        || {
            let fixture = ProjectionFixture::new(ToolId::Codex);
            let id = install(&fixture);
            let source = fixture.root.paths.skills_dir.join(id.to_string());
            let original = vec![b'a'; 8 * 1024 * 1024];
            for index in 0..5 {
                fs::write(source.join(format!("large-{index}")), &original).unwrap();
            }
            let (file_list, _) = native_skills::capture(&source).unwrap();
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute(
                    "UPDATE skills SET content_hash=?2,revision=revision+1 WHERE id=?1",
                    params![id.to_string(), skill_content_hash(id, &file_list)],
                )
                .unwrap();
            let (_, projection, request) = prepare(&fixture, &[]);
            publish(&fixture, &projection, &request).unwrap();
            drop(projection);
            let updated = vec![b'b'; original.len()];
            for index in 0..5 {
                fs::write(source.join(format!("large-{index}")), &updated).unwrap();
            }
            let (file_list, _) = native_skills::capture(&source).unwrap();
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute(
                    "UPDATE skills SET content_hash=?2,revision=revision+1 WHERE id=?1",
                    params![id.to_string(), skill_content_hash(id, &file_list)],
                )
                .unwrap();
            let (_, projection, request) = prepare(&fixture, &[]);
            let operation_id = request.application.operation_id;
            fixture.database.connection.lock().unwrap().execute_batch(&format!("CREATE TRIGGER reject_large_skill_publish BEFORE UPDATE ON operations WHEN NEW.operation_id='{operation_id}' AND NEW.phase='publishing' BEGIN SELECT RAISE(ABORT,'isolated large staging');END;")).unwrap();
            assert!(publish(&fixture, &projection, &request).is_err());
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute_batch("DROP TRIGGER reject_large_skill_publish")
                .unwrap();
            let target_root = target(id);
            assert!(matches!(
                native_skills::capture(&target_root).err().unwrap().code,
                ErrorCode::BodyTooLarge
            ));
            let file_list = files(&projection);
            drop(projection);
            let fixture = super::super::recovery::reopen(fixture);
            let recovery_request = ConfigRecoveryRequest {
                operation_id,
                confirm: true,
            };
            let resume = || {
                ProjectProjectionService::resume_in_isolation(
                    &fixture.database,
                    &fixture.root.paths,
                    &fixture.store,
                    &recovery_request,
                    &CancellationToken::new(),
                    file_list.clone(),
                )
            };
            let own_temporary =
                FilePublishPlan::temporary_path_for(&target_root.join("large-0"), operation_id)
                    .unwrap();
            let foreign =
                FilePublishPlan::temporary_path_for(&target_root.join("large-0"), Uuid::new_v4())
                    .unwrap();
            fs::write(&foreign, b"foreign staging").unwrap();
            assert!(resume().is_err());
            assert_eq!(fs::read(&target_root.join("large-0")).unwrap(), original);
            assert_eq!(fs::read(&foreign).unwrap(), b"foreign staging");
            fs::remove_file(foreign).unwrap();
            fs::write(&own_temporary, &original).unwrap();
            assert!(resume().is_err());
            assert_eq!(fs::read(target_root.join("large-0")).unwrap(), original);
            fs::write(&own_temporary, &updated).unwrap();
            assert_eq!(resume().unwrap().status, "committed");
            for index in 0..5 {
                let path = target_root.join(format!("large-{index}"));
                assert_eq!(fs::read(&path).unwrap(), updated);
                assert!(
                    !FilePublishPlan::temporary_path_for(&path, operation_id)
                        .unwrap()
                        .exists()
                );
            }
            assert!(
                fixture
                    .database
                    .pending_project_publications()
                    .unwrap()
                    .is_empty()
            );
            let (final_files, _) = native_skills::capture(&target_root).unwrap();
            assert_eq!(final_files.len(), 8);
            assert_eq!(
                receipt(&fixture, operation_id)[0]["fileList"]
                    .as_array()
                    .unwrap()
                    .len(),
                8
            );
            assert_eq!(resume().unwrap().status, "committed");
            assert_eq!(
                filesystem::sha256_file(&target_root.join("large-0")).unwrap(),
                filesystem::sha256_bytes(&updated)
            );
        },
    );
}
