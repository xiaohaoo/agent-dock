use super::*;
use crate::{
    application::project_preparation_runtime::{ProjectNativeAction, ProjectPreparationRuntime},
    domain::project::ProjectNativeCancellationSource,
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

#[test]
fn project_preparation_runtime_bounds_active_calls_releases_leases_and_isolates_stale_ids() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let runtime = ProjectPreparationRuntime::default();
    let project_id = Uuid::new_v4();
    let operation_id = Uuid::new_v4();
    let preparation_id = Uuid::new_v4();
    assert!(matches!(
        runtime
            .reserve(
                Uuid::nil(),
                operation_id,
                project_id,
                ProjectNativeAction::Preview
            )
            .err()
            .unwrap()
            .code,
        ErrorCode::InvalidInput
    ));
    let lease = runtime
        .reserve(
            preparation_id,
            operation_id,
            project_id,
            ProjectNativeAction::Preview,
        )
        .unwrap();
    assert!(matches!(
        runtime
            .reserve(
                preparation_id,
                Uuid::new_v4(),
                project_id,
                ProjectNativeAction::Preview
            )
            .err()
            .unwrap()
            .code,
        ErrorCode::OperationIdConflict
    ));
    assert!(matches!(
        runtime
            .reserve(
                Uuid::new_v4(),
                operation_id,
                Uuid::new_v4(),
                ProjectNativeAction::Publish
            )
            .err()
            .unwrap()
            .code,
        ErrorCode::LockBusy
    ));
    let mut other_leases = Vec::new();
    for _ in 0..7 {
        other_leases.push(
            runtime
                .reserve(
                    Uuid::new_v4(),
                    Uuid::new_v4(),
                    project_id,
                    ProjectNativeAction::Preview,
                )
                .unwrap(),
        );
    }
    assert!(matches!(
        runtime
            .reserve(
                Uuid::new_v4(),
                Uuid::new_v4(),
                project_id,
                ProjectNativeAction::Preview
            )
            .err()
            .unwrap()
            .code,
        ErrorCode::LockBusy
    ));
    for _ in 0..2 {
        let acknowledgement = runtime.cancel(&database, preparation_id).unwrap();
        assert_eq!(acknowledgement.preparation_id, preparation_id);
        assert_eq!(acknowledgement.operation_id, operation_id);
        assert_eq!(acknowledgement.project_id, project_id);
        assert_eq!(
            acknowledgement.source,
            ProjectNativeCancellationSource::Preparation
        );
    }
    assert!(lease.cancellation().is_cancelled());
    drop(lease);
    let next = runtime
        .reserve(
            Uuid::new_v4(),
            operation_id,
            project_id,
            ProjectNativeAction::Publish,
        )
        .unwrap();
    assert!(matches!(
        runtime
            .cancel(&database, preparation_id)
            .err()
            .unwrap()
            .code,
        ErrorCode::NotFound
    ));
    assert!(!next.cancellation().is_cancelled());
    assert_eq!(
        database
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM operations", [], |row| row
                .get::<_, usize>(0))
            .unwrap(),
        0
    );
    drop(other_leases);
    drop(next);
}

#[test]
fn project_preparation_cancel_before_pending_stops_preview_and_first_publish_without_writes() {
    let fixture = ProjectionFixture::new(ToolId::Codex);
    let (plan, file_list, request) = prepared(&fixture);
    let runtime = ProjectPreparationRuntime::default();
    let before = fixture.state();
    for action in [ProjectNativeAction::Preview, ProjectNativeAction::Publish] {
        let preparation_id = Uuid::new_v4();
        let lease = runtime
            .reserve(
                preparation_id,
                plan.operation_id(),
                request.application.project_id,
                action,
            )
            .unwrap();
        assert_eq!(
            runtime
                .cancel(&fixture.database, preparation_id)
                .unwrap()
                .source,
            ProjectNativeCancellationSource::Preparation
        );
        let failure = match action {
            ProjectNativeAction::Preview => {
                ProjectProjectionService::preview_publication_in_isolation(
                    &fixture.database,
                    &fixture.root.paths,
                    &fixture.store,
                    &plan,
                    file_list.clone(),
                    lease.cancellation(),
                )
                .err()
                .unwrap()
            }
            ProjectNativeAction::Publish => {
                publish(&fixture, &request, &file_list, lease.cancellation())
                    .err()
                    .unwrap()
            }
        };
        assert!(matches!(failure.code, ErrorCode::Cancelled));
        assert_eq!(fixture.state(), before);
        assert!(
            fixture
                .database
                .pending_project_publications()
                .unwrap()
                .is_empty()
        );
        drop(lease);
    }
}

#[test]
fn project_preparation_preview_never_cancels_existing_pending_and_publish_checks_owner_and_phase() {
    let fixture = ProjectionFixture::new(ToolId::Codex);
    let (plan, file_list, request) = prepared(&fixture);
    ProjectService::register_publication(&fixture.database, &plan, &file_list).unwrap();
    let runtime = ProjectPreparationRuntime::default();
    let operation_id = plan.operation_id();
    let project_id = request.application.project_id;
    let preview_id = Uuid::new_v4();
    let preview = runtime
        .reserve(
            preview_id,
            operation_id,
            project_id,
            ProjectNativeAction::Preview,
        )
        .unwrap();
    assert_eq!(
        runtime
            .cancel(&fixture.database, preview_id)
            .unwrap()
            .source,
        ProjectNativeCancellationSource::Preparation
    );
    assert!(
        !fixture
            .database
            .operation_status(operation_id)
            .unwrap()
            .cancel_requested
    );
    drop(preview);
    let wrong_id = Uuid::new_v4();
    let wrong = runtime
        .reserve(
            wrong_id,
            operation_id,
            Uuid::new_v4(),
            ProjectNativeAction::Publish,
        )
        .unwrap();
    assert!(matches!(
        runtime
            .cancel(&fixture.database, wrong_id)
            .err()
            .unwrap()
            .code,
        ErrorCode::OperationIdConflict
    ));
    assert!(!wrong.cancellation().is_cancelled());
    assert!(
        !fixture
            .database
            .operation_status(operation_id)
            .unwrap()
            .cancel_requested
    );
    drop(wrong);
    let preparation_id = Uuid::new_v4();
    let lease = runtime
        .reserve(
            preparation_id,
            operation_id,
            project_id,
            ProjectNativeAction::Publish,
        )
        .unwrap();
    for _ in 0..2 {
        assert_eq!(
            runtime
                .cancel(&fixture.database, preparation_id)
                .unwrap()
                .source,
            ProjectNativeCancellationSource::Operation
        );
    }
    assert!(!lease.cancellation().is_cancelled());
    assert!(
        fixture
            .database
            .operation_status(operation_id)
            .unwrap()
            .cancel_requested
    );
    assert!(
        fixture
            .database
            .begin_project_publication(&plan, &file_list, |_| Ok(()))
            .is_err()
    );
    fixture
        .database
        .mark_config_pending_recovery(
            operation_id,
            &CommandError::new(ErrorCode::Cancelled, "isolated cancellation"),
        )
        .unwrap();
    assert!(matches!(
        runtime
            .cancel(&fixture.database, preparation_id)
            .err()
            .unwrap()
            .code,
        ErrorCode::Conflict
    ));
    assert!(!lease.cancellation().is_cancelled());
}

#[test]
fn project_preparation_cancel_serializes_with_real_first_publication_and_atomic_boundary() {
    for boundary in [
        FilePublishBoundary::TemporarySynced,
        FilePublishBoundary::Published,
    ] {
        let fixture = ProjectionFixture::new(ToolId::Codex);
        let (_, file_list, request) = prepared(&fixture);
        let operation_id = request.application.operation_id;
        let runtime = ProjectPreparationRuntime::default();
        let preparation_id = Uuid::new_v4();
        let lease = runtime
            .reserve(
                preparation_id,
                operation_id,
                request.application.project_id,
                ProjectNativeAction::Publish,
            )
            .unwrap();
        let database_path = fixture.root.paths.database_path.clone();
        let expected_count = file_list
            .iter()
            .filter(|file| file.before_hash != file.after_hash)
            .count()
            * 2;
        let (ready_sender, ready_receiver) = mpsc::channel();
        let (done_sender, done_receiver) = mpsc::channel();
        let hit = Arc::new(AtomicBool::new(false));
        let hook_hit = hit.clone();
        struct HookGuard;
        impl Drop for HookGuard {
            fn drop(&mut self) {
                filesystem::FILE_PUBLISH_HOOK.with_borrow_mut(|hook| *hook = None);
            }
        }
        let guard = HookGuard;
        filesystem::FILE_PUBLISH_HOOK.with_borrow_mut(|hook| {
            *hook = Some(Box::new(move |value| {
                if value == boundary
                    && restore_points_ready(&database_path, operation_id, expected_count)
                    && !hook_hit.swap(true, Ordering::SeqCst)
                {
                    ready_sender.send(()).unwrap();
                    done_receiver.recv_timeout(Duration::from_secs(20)).unwrap();
                }
                Ok(())
            }))
        });
        let (attempt, cancellation) = std::thread::scope(|scope| {
            let runtime_ref = &runtime;
            let database_ref = &fixture.database;
            let cancelling = scope.spawn(move || {
                ready_receiver
                    .recv_timeout(Duration::from_secs(20))
                    .unwrap();
                let cancellation = runtime_ref.cancel(database_ref, preparation_id);
                done_sender.send(()).unwrap();
                cancellation
            });
            let attempt = publish(&fixture, &request, &file_list, lease.cancellation());
            (attempt, cancelling.join().unwrap())
        });
        drop(guard);
        assert!(hit.load(Ordering::SeqCst));
        assert!(!lease.cancellation().is_cancelled());
        if boundary == FilePublishBoundary::TemporarySynced {
            assert_eq!(
                cancellation.unwrap().source,
                ProjectNativeCancellationSource::Operation
            );
            assert!(matches!(attempt.unwrap_err().code, ErrorCode::Cancelled));
            assert!(
                fixture
                    .database
                    .operation_status(operation_id)
                    .unwrap()
                    .cancel_requested
            );
            for file in &file_list {
                assert_eq!(
                    filesystem::sha256_file(std::path::Path::new(&file.file_path)).unwrap(),
                    file.before_hash
                );
            }
            assert_eq!(
                ToolService::rollback_pending(
                    &fixture.database,
                    &fixture.root.paths,
                    &fixture.store,
                    &ConfigRecoveryRequest {
                        operation_id,
                        confirm: true
                    }
                )
                .unwrap()
                .status,
                "rolled_back"
            );
        } else {
            assert!(matches!(
                cancellation.err().unwrap().code,
                ErrorCode::Conflict
            ));
            assert_eq!(attempt.unwrap().status, "committed");
            for file in &file_list {
                assert_eq!(
                    filesystem::sha256_file(std::path::Path::new(&file.file_path)).unwrap(),
                    file.after_hash
                );
            }
        }
    }
}
