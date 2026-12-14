use super::*;
use crate::application::tool_service::ToolService;

fn assert_exact_metadata_name(root: &Path) {
    let names: Vec<_> = fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert!(names.iter().any(|name| name == "SKILL.md"));
    assert!(!names.iter().any(|name| name == "skill.md"));
}

#[test]
fn project_skill_name_case_repairs_old_lowercase_on_unchanged_publication() {
    isolated(
        "name_case::project_skill_name_case_repairs_old_lowercase_on_unchanged_publication",
        || {
            let fixture = ProjectionFixture::new(ToolId::Codex);
            let id = install(&fixture);
            let (_, projection, request) = prepare(&fixture, &[]);
            publish(&fixture, &projection, &request).unwrap();
            let root = target(id);
            assert_exact_metadata_name(&root);
            let before = fs::read(root.join("SKILL.md")).unwrap();
            let identity = lock::normalize_target_path(&root.join("SKILL.md")).unwrap();
            // 模拟已发布旧版本的目录项，不改正文或快照；新预览仍必须走真实同哈希发布。
            fs::rename(root.join("SKILL.md"), root.join("skill.md")).unwrap();
            let (_, projection, request) = prepare(&fixture, &[]);
            let file = projection
                .file_list
                .iter()
                .find(|file| file.plan.path_id.ends_with(".skill.md"))
                .unwrap();
            assert_eq!(file.plan.before_hash, file.plan.after_hash);
            publish(&fixture, &projection, &request).unwrap();
            assert_exact_metadata_name(&root);
            assert_eq!(fs::read(root.join("SKILL.md")).unwrap(), before);
            assert_eq!(
                lock::normalize_target_path(&root.join("SKILL.md")).unwrap(),
                identity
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

#[test]
fn project_skill_name_case_resumes_already_published_body_after_database_reopen() {
    isolated(
        "name_case::project_skill_name_case_resumes_already_published_body_after_database_reopen",
        || {
            let fixture = ProjectionFixture::new(ToolId::Codex);
            let id = install(&fixture);
            let (_, projection, request) = prepare(&fixture, &[]);
            let operation_id = request.application.operation_id;
            fixture.database.connection.lock().unwrap().execute_batch(&format!("CREATE TRIGGER reject_case_complete BEFORE UPDATE ON operations WHEN NEW.operation_id='{operation_id}' AND NEW.phase='completed' BEGIN SELECT RAISE(ABORT,'isolated case completion');END;")).unwrap();
            assert!(publish(&fixture, &projection, &request).is_err());
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute_batch("DROP TRIGGER reject_case_complete")
                .unwrap();
            let root = target(id);
            assert_exact_metadata_name(&root);
            // 模拟正文已原子发布、入口名称校正尚未完成的中断现场。
            fs::rename(root.join("SKILL.md"), root.join("skill.md")).unwrap();
            let file_list = files(&projection);
            drop(projection);
            let fixture = super::super::recovery::reopen(fixture);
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
            assert_eq!(resume().unwrap().status, "committed");
            assert_exact_metadata_name(&root);
            assert_eq!(resume().unwrap().status, "committed");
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
fn project_skill_name_case_delete_rollback_recreates_exact_native_entry() {
    isolated(
        "name_case::project_skill_name_case_delete_rollback_recreates_exact_native_entry",
        || {
            let fixture = ProjectionFixture::new(ToolId::Codex);
            let id = install(&fixture);
            let (_, projection, request) = prepare(&fixture, &[]);
            publish(&fixture, &projection, &request).unwrap();
            let root = target(id);
            let before = fs::read(root.join("SKILL.md")).unwrap();
            let (_, projection, request) = prepare(&fixture, &[id]);
            let operation_id = request.application.operation_id;
            fixture.database.connection.lock().unwrap().execute_batch(&format!("CREATE TRIGGER reject_case_delete BEFORE UPDATE ON operations WHEN NEW.operation_id='{operation_id}' AND NEW.phase='completed' BEGIN SELECT RAISE(ABORT,'isolated case deletion');END;")).unwrap();
            assert!(publish(&fixture, &projection, &request).is_err());
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute_batch("DROP TRIGGER reject_case_delete")
                .unwrap();
            assert!(!root.join("SKILL.md").exists());
            drop(projection);
            let fixture = super::super::recovery::reopen(fixture);
            let rollback = ConfigRecoveryRequest {
                operation_id,
                confirm: true,
            };
            assert_eq!(
                ToolService::rollback_pending(
                    &fixture.database,
                    &fixture.root.paths,
                    &fixture.store,
                    &rollback
                )
                .unwrap()
                .status,
                "rolled_back"
            );
            assert_exact_metadata_name(&root);
            assert_eq!(fs::read(root.join("SKILL.md")).unwrap(), before);
            assert_eq!(
                ToolService::rollback_pending(
                    &fixture.database,
                    &fixture.root.paths,
                    &fixture.store,
                    &rollback
                )
                .unwrap()
                .status,
                "rolled_back"
            );
        },
    );
}
