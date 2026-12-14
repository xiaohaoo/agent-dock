use super::*;
use crate::{
    application::operation_service::OperationService,
    domain::{operation::OperationStatus, session::SessionExportTaskRequest},
    repository::Database,
    tests::TestRoot,
};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio::{sync::oneshot, task::JoinHandle};
use uuid::Uuid;

async fn pause_task(
    scheduler: Arc<TaskScheduler>,
    is_control: bool,
) -> (JoinHandle<Result<(), CommandError>>, oneshot::Sender<()>) {
    let (started, observed) = oneshot::channel();
    let (release, released) = oneshot::channel();
    let worker = tokio::spawn(async move {
        let action = move || {
            let _ = started.send(());
            released
                .blocking_recv()
                .map_err(|_| CommandError::internal("测试释放通道意外关闭"))?;
            Ok(())
        };
        if is_control {
            scheduler.execute_control(action).await
        } else {
            scheduler.execute(action).await
        }
    });
    tokio::time::timeout(Duration::from_secs(10), observed)
        .await
        .unwrap()
        .unwrap();
    (worker, release)
}

#[tokio::test]
async fn task_scheduler_full_work_queue_still_queries_and_persists_cancel() {
    let root = TestRoot::new();
    let database = Arc::new(Database::open(&root.paths).unwrap());
    let request = SessionExportTaskRequest {
        operation_id: Uuid::new_v4(),
        session_id: Uuid::new_v4(),
    };
    database.begin_session_export(&request).unwrap();
    let scheduler = Arc::new(TaskScheduler::default());
    let mut paused = Vec::new();
    for _ in 0..8 {
        paused.push(pause_task(scheduler.clone(), false).await);
    }
    let invoked = Arc::new(AtomicBool::new(false));
    let rejected_invoked = invoked.clone();
    assert!(matches!(
        scheduler
            .execute(move || {
                rejected_invoked.store(true, Ordering::SeqCst);
                Ok(())
            })
            .await
            .unwrap_err()
            .code,
        ErrorCode::LockBusy
    ));
    assert!(!invoked.load(Ordering::SeqCst));
    let read_database = database.clone();
    let id = request.operation_id;
    let status = scheduler
        .execute_control(move || OperationService::status(&read_database, id))
        .await
        .unwrap();
    assert!(matches!(status.status, OperationStatus::Running));
    let cancel_database = database.clone();
    let status = scheduler
        .execute_control(move || OperationService::cancel(&cancel_database, id))
        .await
        .unwrap();
    assert!(status.cancel_requested && matches!(status.status, OperationStatus::CancelRequested));
    let repeat_database = database.clone();
    assert!(
        scheduler
            .execute_control(move || OperationService::cancel(&repeat_database, id))
            .await
            .unwrap()
            .cancel_requested
    );
    assert!(matches!(
        database.finish_session_export(id, None).unwrap_err().code,
        ErrorCode::Cancelled
    ));
    assert!(matches!(
        database.operation_status(id).unwrap().status,
        OperationStatus::Cancelled
    ));
    for (worker, release) in paused {
        release.send(()).unwrap();
        worker.await.unwrap().unwrap();
    }
    scheduler.execute(|| Ok(())).await.unwrap();
}

#[tokio::test]
async fn task_scheduler_control_capacity_is_bounded_and_work_capacity_is_independent() {
    let scheduler = Arc::new(TaskScheduler::default());
    let mut paused = Vec::new();
    for _ in 0..4 {
        paused.push(pause_task(scheduler.clone(), true).await);
    }
    let invoked = Arc::new(AtomicBool::new(false));
    let rejected_invoked = invoked.clone();
    assert!(matches!(
        scheduler
            .execute_control(move || {
                rejected_invoked.store(true, Ordering::SeqCst);
                Ok(())
            })
            .await
            .unwrap_err()
            .code,
        ErrorCode::LockBusy
    ));
    assert!(!invoked.load(Ordering::SeqCst));
    assert_eq!(scheduler.execute(|| Ok(42)).await.unwrap(), 42);
    let (worker, release) = paused.pop().unwrap();
    release.send(()).unwrap();
    worker.await.unwrap().unwrap();
    scheduler.execute_control(|| Ok(())).await.unwrap();
    for (worker, release) in paused {
        release.send(()).unwrap();
        worker.await.unwrap().unwrap();
    }
    assert_eq!(scheduler.control_queue.available_permits(), 4);
    assert_eq!(scheduler.work_queue.available_permits(), 8);
}

#[tokio::test]
async fn task_scheduler_aborted_caller_keeps_permit_until_real_worker_returns() {
    for is_control in [false, true] {
        let scheduler = Arc::new(TaskScheduler::default());
        let capacity = if is_control { 4 } else { 8 };
        let mut paused = Vec::new();
        for _ in 0..capacity {
            paused.push(pause_task(scheduler.clone(), is_control).await);
        }
        let (worker, release) = paused.pop().unwrap();
        worker.abort();
        assert!(worker.await.unwrap_err().is_cancelled());
        let action = || Ok(());
        let rejected = if is_control {
            scheduler.execute_control(action).await
        } else {
            scheduler.execute(action).await
        };
        assert!(matches!(rejected.unwrap_err().code, ErrorCode::LockBusy));
        // 只有真实闭包退出才释放；acquire在此仅作为测试完成通知，不改变生产不排队合同。
        release.send(()).unwrap();
        let queue = if is_control {
            &scheduler.control_queue
        } else {
            &scheduler.work_queue
        };
        let permit = tokio::time::timeout(Duration::from_secs(10), queue.acquire())
            .await
            .unwrap()
            .unwrap();
        drop(permit);
        for (worker, release) in paused {
            release.send(()).unwrap();
            worker.await.unwrap().unwrap();
        }
        assert_eq!(queue.available_permits(), capacity);
    }
}

#[tokio::test]
async fn task_scheduler_failure_and_panic_release_permits_without_exposing_payload() {
    for is_control in [false, true] {
        let scheduler = TaskScheduler::default();
        let failure = || Err::<(), _>(CommandError::new(ErrorCode::NotFound, "缺失操作"));
        let error = if is_control {
            scheduler.execute_control(failure).await
        } else {
            scheduler.execute(failure).await
        }
        .unwrap_err();
        assert!(matches!(error.code, ErrorCode::NotFound));
        let panic = || -> Result<(), CommandError> { panic!("private-test-panic-payload") };
        let error = if is_control {
            scheduler.execute_control(panic).await
        } else {
            scheduler.execute(panic).await
        }
        .unwrap_err();
        assert!(matches!(error.code, ErrorCode::Internal));
        assert!(
            !serde_json::to_string(&error)
                .unwrap()
                .contains("private-test-panic-payload")
        );
        assert_eq!(scheduler.work_queue.available_permits(), 8);
        assert_eq!(scheduler.control_queue.available_permits(), 4);
        scheduler.execute_control(|| Ok(())).await.unwrap();
        scheduler.execute(|| Ok(())).await.unwrap();
    }
}

#[tokio::test]
async fn task_scheduler_control_lane_preserves_non_cancellable_and_invalid_operation_guards() {
    let root = TestRoot::new();
    let database = Arc::new(Database::open(&root.paths).unwrap());
    let request = SessionExportTaskRequest {
        operation_id: Uuid::new_v4(),
        session_id: Uuid::new_v4(),
    };
    database.begin_session_export(&request).unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE operations SET cancellable=0 WHERE operation_id=?1",
            [request.operation_id.to_string()],
        )
        .unwrap();
    let scheduler = TaskScheduler::default();
    let check_database = database.clone();
    let error = scheduler
        .execute_control(move || OperationService::cancel(&check_database, request.operation_id))
        .await
        .unwrap_err();
    assert!(matches!(error.code, ErrorCode::Conflict));
    let status = database.operation_status(request.operation_id).unwrap();
    assert!(!status.cancel_requested && matches!(status.status, OperationStatus::Running));
    let check_database = database.clone();
    let error = scheduler
        .execute_control(move || OperationService::cancel(&check_database, Uuid::nil()))
        .await
        .unwrap_err();
    assert!(matches!(error.code, ErrorCode::InvalidInput));
    let error = scheduler
        .execute_control(move || OperationService::status(&database, Uuid::new_v4()))
        .await
        .unwrap_err();
    assert!(matches!(error.code, ErrorCode::NotFound));
}
