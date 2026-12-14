use super::*;
use crate::domain::{
    operation::{OperationKind, OperationStatus, OwnerKind},
    session::SessionExportTaskRequest,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;

mod read_snapshot;
mod streaming;

#[test]
fn session_export_task_finishes_with_scoped_status_and_rejects_replay_without_persisting_content() {
    let (_root, database, store, event) = super::session_output::fixture();
    let request = SessionExportTaskRequest {
        operation_id: Uuid::new_v4(),
        session_id: event.session_id,
    };
    let result = SessionService::export_task(&database, &store, &request).unwrap();
    assert_eq!(result.operation_id, request.operation_id);
    assert!(result.artifact.content.contains("current-body"));
    let status = database.operation_status(request.operation_id).unwrap();
    assert!(matches!(status.status, OperationStatus::Completed));
    assert!(
        matches!(status.operation_kind, OperationKind::Sync)
            && matches!(status.owner_kind, OwnerKind::Session)
    );
    assert_eq!(status.owner_id, Some(event.session_id));
    assert_eq!(status.progress_total, Some(3));
    assert_eq!(status.progress_current, 3);
    assert!(!status.cancellable && !status.cancel_requested);
    let cursor: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1",
            [request.operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&cursor).unwrap(),
        serde_json::json!({"action":"session_markdown_export"})
    );
    assert!(matches!(
        SessionService::export_task(&database, &store, &request)
            .unwrap_err()
            .code,
        ErrorCode::OperationIdConflict
    ));
    assert!(
        database
            .request_operation_cancel(request.operation_id)
            .is_err()
    );
    assert_eq!(database.recover_session_exports().unwrap(), 0);
    assert!(serde_json::from_value::<SessionExportTaskRequest>(serde_json::json!({"operationId":request.operation_id,"sessionId":request.session_id,"content":"untrusted"})).is_err());
}

struct PausedStore<'a> {
    inner: &'a MemoryCredentialStore,
    started: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
    should_pause: AtomicBool,
}
impl CredentialStore for PausedStore<'_> {
    fn get(
        &self,
        reference: &crate::domain::credential::CredentialRef,
    ) -> Result<Option<SecretValue>, CommandError> {
        if self.should_pause.swap(false, Ordering::SeqCst) {
            self.started.send(()).unwrap();
            self.release
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(10))
                .unwrap();
        }
        self.inner.get(reference)
    }
    fn set(
        &self,
        reference: &crate::domain::credential::CredentialRef,
        value: &SecretValue,
    ) -> Result<(), CommandError> {
        self.inner.set(reference, value)
    }
    fn delete(
        &self,
        reference: &crate::domain::credential::CredentialRef,
    ) -> Result<(), CommandError> {
        self.inner.delete(reference)
    }
}

#[test]
fn session_export_task_cancellation_before_read_waits_for_worker_and_returns_no_artifact() {
    let (_root, database, store, event) = super::session_output::fixture();
    let request = SessionExportTaskRequest {
        operation_id: Uuid::new_v4(),
        session_id: event.session_id,
    };
    let (started, observed) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let paused = PausedStore {
        inner: &store,
        started,
        release: Mutex::new(released),
        should_pause: AtomicBool::new(true),
    };
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| SessionService::export_task(&database, &paused, &request));
        observed.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(database.credential_write_lock.try_lock().is_err());
        let status = database
            .request_operation_cancel(request.operation_id)
            .unwrap();
        assert!(matches!(status.status, OperationStatus::CancelRequested));
        assert!(status.cancel_requested && status.cancellable);
        assert!(
            database
                .request_operation_cancel(request.operation_id)
                .unwrap()
                .cancel_requested
        );
        release.send(()).unwrap();
        assert!(matches!(
            worker.join().unwrap().unwrap_err().code,
            ErrorCode::Cancelled
        ));
    });
    let status = database.operation_status(request.operation_id).unwrap();
    assert!(matches!(status.status, OperationStatus::Cancelled));
    assert!(!status.cancellable);
    assert!(database.credential_write_lock.try_lock().is_ok());
}

struct CancelAtVerificationStore<'a> {
    inner: &'a MemoryCredentialStore,
    database: &'a Database,
    operation_id: Uuid,
    initial_read_count: usize,
    read_count: std::sync::atomic::AtomicUsize,
}
impl CredentialStore for CancelAtVerificationStore<'_> {
    fn get(
        &self,
        reference: &crate::domain::credential::CredentialRef,
    ) -> Result<Option<SecretValue>, CommandError> {
        if self.read_count.fetch_add(1, Ordering::SeqCst) == self.initial_read_count {
            let status = self.database.operation_status(self.operation_id)?;
            assert_eq!(status.progress_current + 1, status.progress_total.unwrap());
            assert!(self.database.credential_write_lock.try_lock().is_err());
            self.database.request_operation_cancel(self.operation_id)?;
        }
        self.inner.get(reference)
    }
    fn set(
        &self,
        reference: &crate::domain::credential::CredentialRef,
        value: &SecretValue,
    ) -> Result<(), CommandError> {
        self.inner.set(reference, value)
    }
    fn delete(
        &self,
        reference: &crate::domain::credential::CredentialRef,
    ) -> Result<(), CommandError> {
        self.inner.delete(reference)
    }
}

#[test]
fn session_export_task_final_cancellation_wins_over_generated_content() {
    let (_root, database, store, event) = super::session_output::fixture();
    let request = SessionExportTaskRequest {
        operation_id: Uuid::new_v4(),
        session_id: event.session_id,
    };
    let cancelling = CancelAtVerificationStore {
        inner: &store,
        database: &database,
        operation_id: request.operation_id,
        initial_read_count: store.0.lock().unwrap().len(),
        read_count: std::sync::atomic::AtomicUsize::new(0),
    };
    assert!(matches!(
        SessionService::export_task(&database, &cancelling, &request)
            .unwrap_err()
            .code,
        ErrorCode::Cancelled
    ));
    assert!(matches!(
        database
            .operation_status(request.operation_id)
            .unwrap()
            .status,
        OperationStatus::Cancelled
    ));
}

#[test]
fn session_export_task_receipt_failure_returns_no_artifact_and_reopen_marks_only_interrupted_exports()
 {
    let (root, database, store, event) = super::session_output::fixture();
    let request = SessionExportTaskRequest {
        operation_id: Uuid::new_v4(),
        session_id: event.session_id,
    };
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER reject_session_export_receipt BEFORE UPDATE OF status ON operations WHEN NEW.status='completed' AND json_extract(NEW.cursor_json,'$.action')='session_markdown_export' BEGIN SELECT RAISE(ABORT,'receipt-fixture'); END;").unwrap();
    assert!(SessionService::export_task(&database, &store, &request).is_err());
    assert!(matches!(
        database
            .operation_status(request.operation_id)
            .unwrap()
            .status,
        OperationStatus::Running
    ));
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_session_export_receipt;")
        .unwrap();
    let cancelled = SessionExportTaskRequest {
        operation_id: Uuid::new_v4(),
        session_id: event.session_id,
    };
    database.begin_session_export(&cancelled).unwrap();
    database
        .request_operation_cancel(cancelled.operation_id)
        .unwrap();
    let unrelated = Uuid::new_v4();
    database.connection.lock().unwrap().execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,created_at,updated_at) VALUES(?1,'sync','session','running','running',0,0)",[unrelated.to_string()]).unwrap();
    drop(database);
    let reopened = Database::open(&root.paths).unwrap();
    assert_eq!(reopened.recover_session_exports().unwrap(), 2);
    let failed = reopened.operation_status(request.operation_id).unwrap();
    assert!(matches!(failed.status, OperationStatus::Failed));
    assert!(matches!(
        failed.error_code,
        Some(ErrorCode::RuntimeUnconfirmed)
    ));
    assert!(matches!(
        reopened
            .operation_status(cancelled.operation_id)
            .unwrap()
            .status,
        OperationStatus::Cancelled
    ));
    assert!(matches!(
        reopened.operation_status(unrelated).unwrap().status,
        OperationStatus::Running
    ));
    assert_eq!(reopened.recover_session_exports().unwrap(), 0);
}

#[test]
fn session_export_task_failures_are_terminal_and_progress_rejects_regression_and_cancelled_work() {
    let (_root, database, store, event) = super::session_output::fixture();
    for session_id in [event.session_id, Uuid::new_v4()] {
        store.0.lock().unwrap().clear();
        let request = SessionExportTaskRequest {
            operation_id: Uuid::new_v4(),
            session_id,
        };
        assert!(matches!(
            SessionService::export_task(&database, &store, &request)
                .unwrap_err()
                .code,
            ErrorCode::KeychainUnavailable
        ));
        let status = database.operation_status(request.operation_id).unwrap();
        assert!(matches!(status.status, OperationStatus::Failed));
        assert!(matches!(
            status.error_code,
            Some(ErrorCode::KeychainUnavailable)
        ));
        assert!(!status.cancellable);
    }
    let request = SessionExportTaskRequest {
        operation_id: Uuid::new_v4(),
        session_id: event.session_id,
    };
    database.begin_session_export(&request).unwrap();
    database
        .session_export_progress(request.operation_id, 1, Some(10))
        .unwrap();
    assert!(
        database
            .session_export_progress(request.operation_id, 0, Some(10))
            .is_err()
    );
    assert!(
        database
            .session_export_progress(request.operation_id, 2, Some(11))
            .is_err()
    );
    database
        .request_operation_cancel(request.operation_id)
        .unwrap();
    assert!(
        database
            .session_export_progress(request.operation_id, 2, Some(10))
            .is_err()
    );
    assert!(matches!(
        database
            .finish_session_export(request.operation_id, None)
            .unwrap_err()
            .code,
        ErrorCode::Cancelled
    ));
    assert!(
        database
            .finish_session_export(request.operation_id, None)
            .is_err()
    );
    assert!(
        database
            .begin_session_export(&SessionExportTaskRequest {
                operation_id: Uuid::nil(),
                ..request
            })
            .is_err()
    );
}
