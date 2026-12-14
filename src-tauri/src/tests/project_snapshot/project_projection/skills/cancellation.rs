use super::*;
use crate::{application::tool_service::ToolService, platform::filesystem::FilePublishPlan};
use std::sync::atomic::{AtomicUsize, Ordering};

struct CancellingStore<'a> {
    inner: &'a dyn CredentialStore,
    cancel: &'a CancellationToken,
    pending: Option<(&'a Database, Uuid)>,
    provider_reads: AtomicUsize,
}

impl CredentialStore for CancellingStore<'_> {
    fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
        let secret = self.inner.get(reference)?;
        // 首次是安全库存读取，第二次是实际组合中的Provider读取；不用计时竞争触发取消。
        if reference.account.starts_with("provider/")
            && self.provider_reads.fetch_add(1, Ordering::SeqCst) == 1
        {
            if let Some((database, operation_id)) = self.pending {
                let status = database.request_operation_cancel(operation_id)?;
                assert!(status.cancel_requested);
            } else {
                self.cancel.cancel();
            }
        }
        Ok(secret)
    }

    fn set(&self, reference: &CredentialRef, secret: &SecretValue) -> Result<(), CommandError> {
        self.inner.set(reference, secret)
    }

    fn delete(&self, reference: &CredentialRef) -> Result<(), CommandError> {
        self.inner.delete(reference)
    }
}

#[test]
fn project_skills_preparation_propagates_caller_cancel_before_scanning_invalid_source() {
    isolated(
        "cancellation::project_skills_preparation_propagates_caller_cancel_before_scanning_invalid_source",
        || {
            for is_preview in [true, false] {
                let fixture = ProjectionFixture::new(ToolId::Codex);
                let id = install(&fixture);
                let (plan, projection, request) = prepare(&fixture, &[]);
                // 保持数据库来源不变，制造后续源扫描会失败的真实输入，证明取消在扫描前被观察。
                fs::write(
                    fixture
                        .root
                        .paths
                        .skills_dir
                        .join(id.to_string())
                        .join("extra.txt"),
                    b"external edit",
                )
                .unwrap();
                let cancel = CancellationToken::new();
                let store = CancellingStore {
                    inner: &fixture.store,
                    cancel: &cancel,
                    pending: None,
                    provider_reads: AtomicUsize::new(0),
                };
                let before = fixture.state();
                let failure = if is_preview {
                    ProjectProjectionService::preview_publication_in_isolation(
                        &fixture.database,
                        &fixture.root.paths,
                        &store,
                        &plan,
                        files(&projection),
                        &cancel,
                    )
                    .err()
                    .unwrap()
                } else {
                    ProjectProjectionService::publish_in_isolation(
                        &fixture.database,
                        &fixture.root.paths,
                        &store,
                        &request,
                        files(&projection),
                        &cancel,
                    )
                    .err()
                    .unwrap()
                };
                assert!(
                    matches!(failure.code, ErrorCode::Cancelled),
                    "{:?}",
                    failure.code
                );
                assert!(cancel.is_cancelled());
                assert_eq!(store.provider_reads.load(Ordering::SeqCst), 2);
                assert_eq!(fixture.state(), before);
                assert!(!target(id).exists());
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
fn project_skills_resume_observes_durable_cancel_during_composition_and_keeps_rollback_evidence() {
    isolated(
        "cancellation::project_skills_resume_observes_durable_cancel_during_composition_and_keeps_rollback_evidence",
        || {
            let fixture = ProjectionFixture::new(ToolId::Codex);
            let id = install(&fixture);
            let (_, projection, request) = prepare(&fixture, &[]);
            let operation_id = request.application.operation_id;
            fixture.database.connection.lock().unwrap().execute_batch(&format!("CREATE TRIGGER reject_cancel_preparation BEFORE UPDATE ON operations WHEN NEW.operation_id='{operation_id}' AND NEW.phase='publishing' BEGIN SELECT RAISE(ABORT,'isolated preparation');END;")).unwrap();
            assert!(publish(&fixture, &projection, &request).is_err());
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute_batch("DROP TRIGGER reject_cancel_preparation")
                .unwrap();
            let file_list = files(&projection);
            drop(projection);
            let fixture = super::super::recovery::reopen(fixture);
            assert!(fixture.database.pending_project_publications().unwrap()[0].can_resume);
            assert!(
                !fixture
                    .database
                    .operation_status(operation_id)
                    .unwrap()
                    .cancellable
            );
            let before: Vec<_> = file_list
                .iter()
                .map(|file| {
                    let temporary = FilePublishPlan::temporary_path_for(
                        Path::new(&file.file_path),
                        operation_id,
                    )
                    .unwrap();
                    (fs::read(&file.file_path).ok(), fs::read(&temporary).ok())
                })
                .collect();
            assert!(before.iter().any(|(_, temporary)| temporary.is_some()));
            fs::write(
                fixture
                    .root
                    .paths
                    .skills_dir
                    .join(id.to_string())
                    .join("extra.txt"),
                b"external edit",
            )
            .unwrap();
            let cancel = CancellationToken::new();
            let store = CancellingStore {
                inner: &fixture.store,
                cancel: &cancel,
                pending: Some((&fixture.database, operation_id)),
                provider_reads: AtomicUsize::new(0),
            };
            let recovery = ConfigRecoveryRequest {
                operation_id,
                confirm: true,
            };
            let failure = ProjectProjectionService::resume_in_isolation(
                &fixture.database,
                &fixture.root.paths,
                &store,
                &recovery,
                &cancel,
                file_list.clone(),
            )
            .err()
            .unwrap();
            assert!(
                matches!(failure.code, ErrorCode::Cancelled),
                "{:?}",
                failure.code
            );
            assert!(!cancel.is_cancelled(), "仅由真实通用API登记持久取消");
            assert_eq!(store.provider_reads.load(Ordering::SeqCst), 2);
            for (file, (original, temporary)) in file_list.iter().zip(&before) {
                assert_eq!(&fs::read(&file.file_path).ok(), original);
                assert_eq!(
                    &fs::read(
                        FilePublishPlan::temporary_path_for(
                            Path::new(&file.file_path),
                            operation_id
                        )
                        .unwrap()
                    )
                    .ok(),
                    temporary
                );
            }
            assert!(
                fixture
                    .database
                    .operation_status(operation_id)
                    .unwrap()
                    .cancel_requested
            );
            assert!(!fixture.database.pending_project_publications().unwrap()[0].can_resume);
            drop(store);
            let fixture = super::super::recovery::reopen(fixture);
            // 已持久取消在读取密钥或坏源前拒绝；取消不可通过新令牌解除。
            let failure = ProjectProjectionService::resume_in_isolation(
                &fixture.database,
                &fixture.root.paths,
                &fixture.store,
                &recovery,
                &CancellationToken::new(),
                file_list.clone(),
            )
            .err()
            .unwrap();
            assert!(matches!(failure.code, ErrorCode::Cancelled));
            assert_eq!(
                ToolService::rollback_pending(
                    &fixture.database,
                    &fixture.root.paths,
                    &fixture.store,
                    &recovery
                )
                .unwrap()
                .status,
                "rolled_back"
            );
            assert_eq!(
                ToolService::rollback_pending(
                    &fixture.database,
                    &fixture.root.paths,
                    &fixture.store,
                    &recovery
                )
                .unwrap()
                .status,
                "rolled_back"
            );
            for (file, (original, _)) in file_list.iter().zip(&before) {
                assert_eq!(&fs::read(&file.file_path).ok(), original);
                assert!(
                    !FilePublishPlan::temporary_path_for(Path::new(&file.file_path), operation_id)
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
        },
    );
}

#[test]
fn project_skills_resume_review_closes_cancel_after_failure_restart_and_commit() {
    isolated(
        "cancellation::project_skills_resume_review_closes_cancel_after_failure_restart_and_commit",
        || {
            let fixture = ProjectionFixture::new(ToolId::Codex);
            let id = install(&fixture);
            let (_, projection, request) = prepare(&fixture, &[]);
            let operation_id = request.application.operation_id;
            fixture.database.connection.lock().unwrap().execute_batch(&format!("CREATE TRIGGER reject_review_preparation BEFORE UPDATE ON operations WHEN NEW.operation_id='{operation_id}' AND NEW.phase='publishing' BEGIN SELECT RAISE(ABORT,'isolated preparation');END;")).unwrap();
            assert!(publish(&fixture, &projection, &request).is_err());
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute_batch("DROP TRIGGER reject_review_preparation")
                .unwrap();
            let file_list = files(&projection);
            drop(projection);
            let saved = fixture
                .database
                .read_project_publication_checkpoint(operation_id)
                .unwrap();
            fixture
                .database
                .enable_project_publication_review_cancel(&saved.plan, &saved.file_list)
                .unwrap();
            assert!(
                fixture
                    .database
                    .operation_status(operation_id)
                    .unwrap()
                    .cancellable
            );
            drop(saved);
            let fixture = super::super::recovery::reopen(fixture);
            assert!(
                !fixture
                    .database
                    .operation_status(operation_id)
                    .unwrap()
                    .cancellable
            );
            assert!(fixture.database.pending_project_publications().unwrap()[0].can_resume);
            let source = fixture
                .root
                .paths
                .skills_dir
                .join(id.to_string())
                .join("extra.txt");
            fs::write(&source, b"external edit").unwrap();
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
            assert!(matches!(
                resume().err().unwrap().code,
                ErrorCode::ExternalModified
            ));
            assert!(
                !fixture
                    .database
                    .operation_status(operation_id)
                    .unwrap()
                    .cancellable
            );
            assert!(fixture.database.pending_project_publications().unwrap()[0].can_resume);
            for file in &file_list {
                assert_eq!(fs::read(&file.file_path).is_ok(), file.before_exists);
                if file.before_exists {
                    assert_eq!(
                        sha256_bytes(&fs::read(&file.file_path).unwrap()),
                        file.before_hash
                    );
                }
            }
            fs::write(&source, b"managed file").unwrap();
            assert_eq!(resume().unwrap().status, "committed");
            assert!(
                !fixture
                    .database
                    .operation_status(operation_id)
                    .unwrap()
                    .cancellable
            );
            assert!(
                fixture
                    .database
                    .request_operation_cancel(operation_id)
                    .is_err()
            );
            assert_eq!(resume().unwrap().status, "committed");
        },
    );
}
