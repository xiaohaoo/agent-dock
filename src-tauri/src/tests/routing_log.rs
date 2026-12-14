use super::*;
use crate::{
    application::routing_log_queue::RoutingLogQueue,
    domain::routing_log::{RoutingAttempt, RoutingLogEvent},
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

#[test]
fn routing_log_drain_waits_for_existing_producer_and_rejects_new_producers() {
    tauri::async_runtime::block_on(async {
        let harness = LogHarness::new().await;
        let producer = harness.queue.producer().unwrap();
        let queue = harness.queue.clone();
        let drain = tokio::spawn(async move { queue.close_and_drain().await });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(!drain.is_finished());
        assert!(harness.queue.producer().is_err());
        assert!(
            harness
                .queue
                .write(harness.event(0), harness.queue.ticket())
                .await
        );
        assert!(!drain.is_finished());
        drop(producer);
        drain.await.unwrap().unwrap();
        assert_eq!(harness.count(), 1);
        assert!(!harness.database.routing_log_integrity().unwrap().has_gap);
    });
}

#[test]
fn routing_log_accepted_probe_keeps_lease_when_confirmation_wait_is_cancelled() {
    tauri::async_runtime::block_on(async {
        let harness = LogHarness::new().await;
        harness.database.transaction(|transaction|{
            transaction.execute("UPDATE providers SET route_eligibility='allowed',verification_state='verified' WHERE id=?1",[harness.provider_id.to_string()])?;
            transaction.execute("INSERT INTO tool_bindings(tool_id,mode,updated_at) VALUES('codex','routing',0)",[])?;
            transaction.execute("INSERT INTO routing_members(tool_id,provider_id,member_type) VALUES('codex',?1,'failover')",[harness.provider_id.to_string()])?;
            Ok(())
        }).unwrap();
        for sequence in 0..3 {
            let mut event = harness.event(sequence);
            if let RoutingLogEvent::Attempt(attempt) = &mut event {
                attempt.status_code = Some(503);
                attempt.is_success = Some(false);
                attempt.error_code = Some("upstream_rejected".into());
            }
            harness.database.record_routing_log_batch(&[event]).unwrap();
        }
        harness
            .database
            .transaction(|transaction| {
                transaction.execute("UPDATE provider_health SET opened_at=0", [])?;
                Ok(())
            })
            .unwrap();
        let (route, guard) = crate::application::routing_runtime::select_attempt_provider(
            harness.database.clone(),
            ToolId::Codex,
            "model-a".into(),
            Vec::new(),
            harness.queue.clone(),
        )
        .await
        .unwrap();
        let mut event = harness.event(3);
        if let RoutingLogEvent::Attempt(attempt) = &mut event {
            attempt.circuit_permit = Some(route.circuit_permit);
        }
        let connection = harness.database.connection.lock().unwrap();
        let mut ticket = harness.queue.ticket();
        ticket.hold_probe(guard);
        let queue = harness.queue.clone();
        let write = tokio::spawn(async move { queue.write(event, ticket).await });
        wait_pending(&harness.pending, 1).await;
        write.abort();
        assert!(write.await.unwrap_err().is_cancelled());
        assert!(
            connection
                .query_row(
                    "SELECT probe_token IS NOT NULL FROM provider_health",
                    [],
                    |row| row.get::<_, bool>(0),
                )
                .unwrap()
        );
        drop(connection);
        harness.queue.close_and_drain().await.unwrap();
        let health = harness
            .database
            .list_provider_health(&ToolId::Codex)
            .unwrap()
            .remove(0);
        assert_eq!(health.state, "half_open");
        assert_eq!(health.consecutive_successes, 1);
        assert!(!health.probe_in_flight);
        assert_eq!(harness.failures.load(Ordering::Relaxed), 0);
    });
}

#[test]
fn routing_log_keeps_price_quote_selected_before_queue_wait() {
    tauri::async_runtime::block_on(async {
        let harness = LogHarness::new().await;
        harness.database.transaction(|transaction|{
            transaction.execute("INSERT INTO model_pricing(model_id,display_name,input_price_per_million_nano_usd,output_price_per_million_nano_usd,cache_read_price_per_million_nano_usd,cache_write_price_per_million_nano_usd,price_source,updated_at) VALUES('model-a','报价快照',1000000000,2000000000,0,0,'user',0)",[])?;
            Ok(())
        }).unwrap();
        let billing = crate::application::usage_service::UsageService::price_attempt(
            &harness.database,
            harness.provider_id,
            "model-a",
            &PricingModelSource::Request,
            crate::domain::billing::ResponseMeasurement {
                actual_model: Some("model-a".into()),
                usage: crate::domain::billing::UsageSnapshot {
                    input_tokens: Some(10),
                    output_tokens: Some(2),
                    cache_read_tokens: Some(0),
                    cache_write_tokens: Some(0),
                },
                unsupported_pricing: false,
            },
        )
        .unwrap();
        assert_eq!(billing.cost_nano_usd, Some(14000));
        let mut event = harness.event(0);
        if let RoutingLogEvent::Attempt(attempt) = &mut event {
            attempt.billing = Some(billing);
        }
        let connection = harness.database.connection.lock().unwrap();
        let queue = harness.queue.clone();
        let write = tokio::spawn(async move {
            let ticket = queue.ticket();
            queue.write(event, ticket).await
        });
        wait_pending(&harness.pending, 1).await;
        connection.execute("UPDATE model_pricing SET input_price_per_million_nano_usd=9000000000,revision=revision+1",[]).unwrap();
        drop(connection);
        assert!(write.await.unwrap());
        let (cost, snapshot): (u64, String) = harness
            .database
            .connection
            .lock()
            .unwrap()
            .query_row(
                "SELECT cost_nano_usd,pricing_snapshot_json FROM request_logs",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(cost, 14000);
        let snapshot: serde_json::Value = serde_json::from_str(&snapshot).unwrap();
        assert_eq!(snapshot["quote"]["inputPriceNanoUsd"], 1000000000);
        harness.queue.close_and_drain().await.unwrap();
    });
}

struct LogHarness {
    database: Arc<Database>,
    provider_id: Uuid,
    queue: RoutingLogQueue,
    failures: Arc<AtomicU64>,
    pending: Arc<AtomicU64>,
    incomplete: Arc<AtomicBool>,
    root: TestRoot,
}
impl LogHarness {
    async fn new() -> Self {
        let root = TestRoot::new();
        let database = Arc::new(Database::open(&root.paths).unwrap());
        let provider = ProviderService::save(&database, &create_request("log-queue")).unwrap();
        let failures = Arc::new(AtomicU64::new(0));
        let pending = Arc::new(AtomicU64::new(0));
        let incomplete = Arc::new(AtomicBool::new(false));
        let queue = RoutingLogQueue::start(
            database.clone(),
            failures.clone(),
            pending.clone(),
            incomplete.clone(),
        )
        .await
        .unwrap();
        Self {
            database,
            provider_id: provider.provider_id,
            queue,
            failures,
            pending,
            incomplete,
            root,
        }
    }
    fn event(&self, sequence: u64) -> RoutingLogEvent {
        event(self.provider_id, sequence)
    }
    fn count(&self) -> u32 {
        self.database
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM request_logs", [], |row| row.get(0))
            .unwrap()
    }
}

fn event(provider_id: Uuid, sequence: u64) -> RoutingLogEvent {
    RoutingLogEvent::Attempt(RoutingAttempt {
        attempt_id: Uuid::new_v4(),
        request_id: Uuid::new_v4(),
        tool_id: ToolId::Codex,
        provider_id,
        requested_model: "model-a".into(),
        status_code: Some(200),
        latency_ms: 5,
        first_byte_ms: Some(1),
        is_success: Some(true),
        error_code: None,
        billing: None,
        circuit_permit: None,
        metadata: None,
        created_at: 100 + sequence as i64,
    })
}

async fn wait_pending(pending: &AtomicU64, count: u64) {
    for _ in 0..2000 {
        if pending.load(Ordering::Relaxed) == count {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
    panic!(
        "日志 pending 未达到 {count}，当前 {}",
        pending.load(Ordering::Relaxed)
    );
}

#[test]
fn routing_log_timer_commits_before_ack_and_preserves_producer_timestamp() {
    tauri::async_runtime::block_on(async {
        let harness = LogHarness::new().await;
        let queue = harness.queue.clone();
        let event = harness.event(7);
        let started = std::time::Instant::now();
        let task = tokio::spawn(async move {
            let ticket = queue.ticket();
            queue.write(event, ticket).await
        });
        wait_pending(&harness.pending, 1).await;
        assert_eq!(harness.count(), 0);
        assert!(harness.database.routing_log_integrity().unwrap().active);
        assert!(task.await.unwrap());
        assert!(started.elapsed() >= std::time::Duration::from_millis(200));
        assert_eq!(harness.pending.load(Ordering::Relaxed), 0);
        assert_eq!(harness.count(), 1);
        assert_eq!(
            harness
                .database
                .connection
                .lock()
                .unwrap()
                .query_row("SELECT created_at FROM request_logs", [], |row| row
                    .get::<_, i64>(0),)
                .unwrap(),
            107
        );
        harness.queue.close_and_drain().await.unwrap();
        harness.queue.close_and_drain().await.unwrap();
        let integrity = harness.database.routing_log_integrity().unwrap();
        assert!(!integrity.active && !integrity.has_gap);
        assert_eq!(harness.failures.load(Ordering::Relaxed), 0);
    });
}

#[test]
fn routing_log_batch_of_100_rolls_back_all_logs_and_preserves_all_health_facts() {
    tauri::async_runtime::block_on(async {
        let harness = LogHarness::new().await;
        harness.database.transaction(|transaction|{
            transaction.execute_batch("CREATE TRIGGER reject_last_log BEFORE INSERT ON request_logs WHEN NEW.created_at=199 BEGIN SELECT RAISE(ABORT,'injected'); END;")?;
            Ok(())
        }).unwrap();
        let future_list: Vec<_> = (0..100)
            .map(|sequence| {
                let queue = harness.queue.clone();
                let event = harness.event(sequence);
                async move {
                    let ticket = queue.ticket();
                    queue.write(event, ticket).await
                }
            })
            .collect();
        let result_list = futures_util::future::join_all(future_list).await;
        assert!(result_list.iter().all(|success| !*success));
        assert_eq!(harness.count(), 0);
        assert_eq!(harness.pending.load(Ordering::Relaxed), 0);
        assert_eq!(harness.failures.load(Ordering::Relaxed), 100);
        assert!(harness.incomplete.load(Ordering::Relaxed));
        assert_eq!(
            harness
                .database
                .list_provider_health(&ToolId::Codex)
                .unwrap()[0]
                .total_requests,
            100
        );
        harness.queue.close_and_drain().await.unwrap();
        assert!(harness.database.routing_log_integrity().unwrap().has_gap);
        let LogHarness { database, root, .. } = harness;
        drop(database);
        let reopened = Database::open(&root.paths).unwrap();
        assert!(reopened.routing_log_integrity().unwrap().has_gap);
        assert!(!reopened.routing_log_integrity().unwrap().active);
    });
}

#[test]
fn routing_log_bounded_queue_times_out_after_five_seconds_and_cancelled_admission_reports_gap() {
    tauri::async_runtime::block_on(async {
        let harness = LogHarness::new().await;
        // 真实阻塞 SQLite 消费者，容量仍使用生产的 1024 缓冲 + 最多 100 个当前批次。
        let connection_guard = harness.database.connection.lock().unwrap();
        let task_list: Vec<_> = (0..1124)
            .map(|sequence| {
                let queue = harness.queue.clone();
                let event = harness.event(sequence);
                tokio::spawn(async move {
                    let ticket = queue.ticket();
                    queue.write(event, ticket).await
                })
            })
            .collect();
        wait_pending(&harness.pending, 1124).await;
        let started = std::time::Instant::now();
        assert!(
            !harness
                .queue
                .write(harness.event(2000), harness.queue.ticket())
                .await
        );
        assert!(started.elapsed() >= std::time::Duration::from_millis(4900));
        assert_eq!(harness.pending.load(Ordering::Relaxed), 1124);
        assert_eq!(harness.failures.load(Ordering::Relaxed), 1);
        let queue = harness.queue.clone();
        let event = harness.event(2001);
        let (ready, receiver) = tokio::sync::oneshot::channel();
        let cancelled = tokio::spawn(async move {
            let ticket = queue.ticket();
            let _ = ready.send(());
            queue.write(event, ticket).await
        });
        receiver.await.unwrap();
        tokio::task::yield_now().await;
        cancelled.abort();
        assert!(cancelled.await.unwrap_err().is_cancelled());
        assert_eq!(harness.failures.load(Ordering::Relaxed), 2);
        assert_eq!(harness.pending.load(Ordering::Relaxed), 1124);
        drop(connection_guard);
        harness.queue.close_and_drain().await.unwrap();
        for task in task_list {
            assert!(task.await.unwrap());
        }
        assert_eq!(harness.pending.load(Ordering::Relaxed), 0);
        assert_eq!(harness.count(), 1124);
        assert!(harness.database.routing_log_integrity().unwrap().has_gap);
    });
}

#[test]
fn routing_log_cancelled_commit_wait_keeps_accepted_record_and_drain_wait_is_resumable() {
    tauri::async_runtime::block_on(async {
        let harness = LogHarness::new().await;
        let connection_guard = harness.database.connection.lock().unwrap();
        let queue = harness.queue.clone();
        let event = harness.event(0);
        let write = tokio::spawn(async move {
            let ticket = queue.ticket();
            queue.write(event, ticket).await
        });
        wait_pending(&harness.pending, 1).await;
        write.abort();
        assert!(write.await.unwrap_err().is_cancelled());
        let queue = harness.queue.clone();
        let drain = tokio::spawn(async move { queue.close_and_drain().await });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(!drain.is_finished());
        drain.abort();
        assert!(drain.await.unwrap_err().is_cancelled());
        drop(connection_guard);
        harness.queue.close_and_drain().await.unwrap();
        assert_eq!(harness.count(), 1);
        assert_eq!(harness.failures.load(Ordering::Relaxed), 0);
        assert_eq!(harness.pending.load(Ordering::Relaxed), 0);
        assert!(!harness.database.routing_log_integrity().unwrap().has_gap);
    });
}

#[test]
fn routing_log_unclean_run_and_legacy_history_stay_incomplete_after_restart() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let run_id = Uuid::new_v4();
    database.begin_routing_log_run(run_id).unwrap();
    assert!(database.begin_routing_log_run(Uuid::new_v4()).is_err());
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    let integrity = database.routing_log_integrity().unwrap();
    assert_eq!(integrity.run_id, Some(run_id));
    assert!(!integrity.active && integrity.has_gap);
    let next_id = Uuid::new_v4();
    assert!(database.begin_routing_log_run(next_id).unwrap());
    assert!(database.finish_routing_log_run(run_id, false).is_err());
    database.finish_routing_log_run(next_id, false).unwrap();
    assert!(database.routing_log_integrity().unwrap().has_gap);
    drop(database);

    let legacy_root = TestRoot::new();
    let database = Database::open(&legacy_root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("legacy-log")).unwrap();
    database
        .record_routing_log_batch(&[event(provider.provider_id, 0)])
        .unwrap();
    drop(database);
    let database = Database::open(&legacy_root.paths).unwrap();
    assert!(database.routing_log_integrity().unwrap().has_gap);
}

#[test]
fn routing_log_failed_drain_marker_never_becomes_success_on_repeated_close() {
    tauri::async_runtime::block_on(async {
        let harness = LogHarness::new().await;
        assert!(
            harness
                .queue
                .write(harness.event(0), harness.queue.ticket())
                .await
        );
        harness.database.transaction(|transaction|{
            transaction.execute_batch("CREATE TRIGGER reject_log_marker BEFORE UPDATE ON settings WHEN NEW.key='routing.log_integrity' BEGIN SELECT RAISE(ABORT,'injected'); END;")?;
            Ok(())
        }).unwrap();
        assert!(harness.queue.close_and_drain().await.is_err());
        assert!(harness.queue.close_and_drain().await.is_err());
        assert!(harness.incomplete.load(Ordering::Relaxed));
        assert!(harness.database.routing_log_integrity().unwrap().active);
        assert_eq!(harness.count(), 1);
        harness
            .database
            .transaction(|transaction| {
                transaction.execute_batch("DROP TRIGGER reject_log_marker;")?;
                Ok(())
            })
            .unwrap();
        let LogHarness { database, root, .. } = harness;
        drop(database);
        let database = Database::open(&root.paths).unwrap();
        assert!(database.routing_log_integrity().unwrap().has_gap);
    });
}

#[test]
fn routing_log_batch_validation_does_not_create_health_or_usage_for_invalid_metadata() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("invalid-log")).unwrap();
    assert!(database.record_routing_log_batch(&[]).is_err());
    let invalid = RoutingLogEvent::Finalize {
        request_id: Uuid::new_v4(),
        attempt_id: Uuid::new_v4(),
        metadata: crate::domain::routing::RoutingAttemptMetadata {
            attempt_number: 1,
            dispatch_state: crate::domain::routing::DispatchState::Unknown,
            is_final_attempt: false,
            request_latency_ms: None,
            request_first_byte_ms: None,
            request_outcome: None,
            request_error_code: None,
        },
    };
    assert!(
        database
            .record_routing_log_batch(&[event(provider.provider_id, 0), invalid])
            .is_err()
    );
    assert!(
        database
            .list_provider_health(&ToolId::Codex)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        database
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM request_logs", [], |row| row
                .get::<_, u32>(0),)
            .unwrap(),
        0
    );
}

#[test]
fn routing_log_rejects_latency_values_that_do_not_fit_sqlite_integer() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let provider = ProviderService::save(&database, &create_request("overflow-log")).unwrap();
    let mut invalid_latency = event(provider.provider_id, 0);
    if let RoutingLogEvent::Attempt(attempt) = &mut invalid_latency {
        attempt.latency_ms = i64::MAX as u64 + 1;
    }
    assert!(
        database
            .record_routing_log_batch(&[invalid_latency])
            .is_err()
    );

    let mut invalid_first_byte = event(provider.provider_id, 1);
    if let RoutingLogEvent::Attempt(attempt) = &mut invalid_first_byte {
        attempt.first_byte_ms = Some(i64::MAX as u64 + 1);
    }
    assert!(
        database
            .record_routing_log_batch(&[invalid_first_byte])
            .is_err()
    );
    assert_eq!(
        database
            .connection
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM request_logs", [], |row| row
                .get::<_, u32>(0))
            .unwrap(),
        0
    );
}
