use super::*;
use crate::{
    application::tool_service::ToolService,
    domain::project::validate_skill_publication_path,
    platform::{backup, filesystem::FilePublishPlan},
};

const RELATIVE_PATH: &str = "参考资料/嵌套目录/run.sh";
const ORIGINAL: &[u8] = b"original Unicode-directory resource\n";
const UPDATED: &[u8] = b"updated Unicode-directory resource\n";

mod filenames;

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

fn unicode_skill() -> (ProjectionFixture, Uuid) {
    let fixture = ProjectionFixture::new(ToolId::Codex);
    let id = install(&fixture);
    let source = fixture.root.paths.skills_dir.join(id.to_string());
    fs::create_dir_all(source.join("参考资料/嵌套目录")).unwrap();
    fs::write(source.join(RELATIVE_PATH), ORIGINAL).unwrap();
    fs::write(source.join("参考资料/empty.txt"), b"").unwrap();
    refresh_source(&fixture, id);
    (fixture, id)
}

#[test]
fn unicode_skill_directory_path_keeps_byte_budgets_and_rejects_ambiguous_or_unsafe_identity() {
    for path in [
        "参考资料/run.sh",
        "资料.一/嵌套/SKILL.md",
        "📚/empty.txt",
        "资料/中文.md",
        "资料/空白.txt",
        "📚.md",
    ] {
        validate_skill_publication_path(path).unwrap();
    }
    for path in [
        "资料/é.md",
        "资料/Σ.md",
        "Ä/run.sh",
        "İ/run.sh",
        "Σ/run.sh",
        "é/run.sh",
    ] {
        assert!(matches!(
            validate_skill_publication_path(path).unwrap_err().code,
            ErrorCode::UnsupportedVersion
        ));
    }
    let maximum = format!("{}/{}/{}", "中".repeat(80), "文".repeat(80), "x".repeat(30));
    assert_eq!(maximum.len(), 512);
    validate_skill_publication_path(&maximum).unwrap();
    let unicode_file_maximum = format!(
        "{}/{}/{}",
        "中".repeat(80),
        "文".repeat(80),
        "名".repeat(10)
    );
    assert_eq!(unicode_file_maximum.len(), 512);
    validate_skill_publication_path(&unicode_file_maximum).unwrap();
    assert!(matches!(
        validate_skill_publication_path(&(unicode_file_maximum + "x"))
            .unwrap_err()
            .code,
        ErrorCode::PathConflict
    ));
    for path in [
        maximum + "x",
        "参考资料/../run.sh".into(),
        "参考资料/NUL.txt".into(),
        "参考资料//run.sh".into(),
        "参考资料/run.sh ".into(),
        "参考资料/run.sh:stream".into(),
        String::new(),
    ] {
        assert!(matches!(
            validate_skill_publication_path(&path).unwrap_err().code,
            ErrorCode::PathConflict
        ));
    }
}

#[test]
fn unicode_skill_directories_publish_update_disable_and_reenable_with_exact_encrypted_identity() {
    isolated(
        "unicode_directories::unicode_skill_directories_publish_update_disable_and_reenable_with_exact_encrypted_identity",
        || {
            let (fixture, id) = unicode_skill();
            let path = target(id).join(RELATIVE_PATH);
            let (_, projection, request) = prepare(&fixture, &[]);
            assert!(!target(id).exists());
            publish(&fixture, &projection, &request).unwrap();
            assert_eq!(fs::read(&path).unwrap(), ORIGINAL);
            assert!(
                fs::read(target(id).join("参考资料/empty.txt"))
                    .unwrap()
                    .is_empty()
            );
            fs::write(
                fixture
                    .root
                    .paths
                    .skills_dir
                    .join(id.to_string())
                    .join(RELATIVE_PATH),
                UPDATED,
            )
            .unwrap();
            refresh_source(&fixture, id);
            let (_, projection, request) = prepare(&fixture, &[]);
            publish(&fixture, &projection, &request).unwrap();
            assert_eq!(fs::read(&path).unwrap(), UPDATED);
            let path_id = format!("codex.skill.{id}.{RELATIVE_PATH}");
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
            publish(&fixture, &projection, &request).unwrap();
            assert!(!path.exists());
            assert_eq!(
                receipt(&fixture, request.application.operation_id)[0]["fileList"],
                serde_json::json!([])
            );
            let (_, projection, request) = prepare(&fixture, &[]);
            publish(&fixture, &projection, &request).unwrap();
            assert_eq!(fs::read(&path).unwrap(), UPDATED);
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
        },
    );
}

#[test]
fn unicode_skill_staging_reopens_and_resumes_original_operation_without_accepting_tampering() {
    isolated(
        "unicode_directories::unicode_skill_staging_reopens_and_resumes_original_operation_without_accepting_tampering",
        || {
            let (fixture, id) = unicode_skill();
            let (_, projection, request) = prepare(&fixture, &[]);
            let operation_id = request.application.operation_id;
            fixture.database.connection.lock().unwrap().execute_batch(&format!("CREATE TRIGGER reject_unicode_publish BEFORE UPDATE ON operations WHEN NEW.operation_id='{operation_id}' AND NEW.phase='publishing' BEGIN SELECT RAISE(ABORT,'isolated Unicode preparation');END;")).unwrap();
            assert!(publish(&fixture, &projection, &request).is_err());
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute_batch("DROP TRIGGER reject_unicode_publish")
                .unwrap();
            let file_list = files(&projection);
            drop(projection);
            let fixture = super::super::recovery::reopen(fixture);
            let path = target(id).join(RELATIVE_PATH);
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
            fs::write(&temporary, b"tampered Unicode staging").unwrap();
            assert!(resume().is_err());
            assert!(!path.exists());
            assert_eq!(fs::read(&temporary).unwrap(), b"tampered Unicode staging");
            fs::write(&temporary, ORIGINAL).unwrap();
            assert_eq!(resume().unwrap().status, "committed");
            assert_eq!(fs::read(&path).unwrap(), ORIGINAL);
            assert!(!temporary.exists());
            assert!(
                fixture
                    .database
                    .pending_project_publications()
                    .unwrap()
                    .is_empty()
            );
            assert_eq!(resume().unwrap().status, "committed");
        },
    );
}

#[test]
fn unicode_skill_deleted_files_rollback_recreates_directories_and_refuses_external_changes() {
    isolated(
        "unicode_directories::unicode_skill_deleted_files_rollback_recreates_directories_and_refuses_external_changes",
        || {
            let (fixture, id) = unicode_skill();
            let (_, projection, request) = prepare(&fixture, &[]);
            publish(&fixture, &projection, &request).unwrap();
            let (_, projection, request) = prepare(&fixture, &[id]);
            let path = target(id).join(RELATIVE_PATH);
            // 预览后外改必须在任何删除发布前停止。
            fs::write(&path, b"external change").unwrap();
            assert!(publish(&fixture, &projection, &request).is_err());
            assert_eq!(fs::read(&path).unwrap(), b"external change");
            fs::write(&path, ORIGINAL).unwrap();
            let (_, projection, request) = prepare(&fixture, &[id]);
            let operation_id = request.application.operation_id;
            fixture.database.connection.lock().unwrap().execute_batch(&format!("CREATE TRIGGER reject_unicode_complete BEFORE UPDATE ON operations WHEN NEW.operation_id='{operation_id}' AND NEW.phase='completed' BEGIN SELECT RAISE(ABORT,'isolated Unicode commit');END;")).unwrap();
            assert!(publish(&fixture, &projection, &request).is_err());
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute_batch("DROP TRIGGER reject_unicode_complete")
                .unwrap();
            assert!(!path.exists());
            fs::remove_dir(target(id).join("参考资料/嵌套目录")).unwrap();
            fs::remove_dir(target(id).join("参考资料")).unwrap();
            let fixture = super::super::recovery::reopen(fixture);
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
            assert_eq!(fs::read(&path).unwrap(), ORIGINAL);
            assert!(
                fs::read(target(id).join("参考资料/empty.txt"))
                    .unwrap()
                    .is_empty()
            );
            assert_eq!(rollback().unwrap().status, "rolled_back");
        },
    );
}
