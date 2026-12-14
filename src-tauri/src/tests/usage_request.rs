use super::*;
use crate::application::usage_service::UsageService;

fn insert_attempt(
    database: &Database,
    request_id: &str,
    number: u32,
    is_final: bool,
    created_at: i64,
) -> Uuid {
    let attempt_id = Uuid::new_v4();
    database.transaction(|transaction| {
        transaction.execute("INSERT INTO request_logs(attempt_id,request_id,tool_id,data_source,provider_id,requested_model,actual_model,is_final_attempt,is_success,attempt_number,dispatch_state,input_tokens,output_tokens,cost_nano_usd,pricing_status,request_latency_ms,request_first_byte_ms,created_at) VALUES(?1,?2,'codex','routing',?3,'alias-model',?4,?5,?5,?6,'responded',10,20,9007199254740993,'priced',?7,?8,?9)", rusqlite::params![attempt_id.to_string(),request_id,Uuid::new_v4().to_string(),format!("actual-{number}"),is_final,number,is_final.then_some(3000),is_final.then_some(200),created_at])?;
        Ok(())
    }).unwrap();
    attempt_id
}

#[test]
fn usage_request_detail_reads_cross_provider_retries_in_attempt_order_and_preserves_cost() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let final_id = insert_attempt(&database, "logical-retry", 2, true, 1000);
    let first_id = insert_attempt(&database, "logical-retry", 1, false, 2000);
    insert_attempt(&database, "other-request", 1, true, 3000);
    let view = UsageService::request_detail(&database, final_id).unwrap();
    assert_eq!(view.request_id, "logical-retry");
    assert_eq!(view.anchor_attempt_id, final_id);
    assert_eq!(view.output_tokens_per_second, Some(40.0 / 3.0));
    assert!(view.has_final_attempt);
    assert_eq!(view.attempt_list.len(), 2);
    assert_eq!(view.attempt_list[0].attempt_id, first_id);
    assert_eq!(view.attempt_list[1].attempt_id, final_id);
    assert_ne!(
        view.attempt_list[0].provider_id,
        view.attempt_list[1].provider_id
    );
    assert_eq!(view.attempt_list[1].request_latency_ms, Some(3000));
    let json = serde_json::to_value(&view).unwrap();
    assert_eq!(json["attemptList"][0]["costNanoUsd"], "9007199254740993");
    assert!(json["attemptList"][0].get("pricingSnapshotJson").is_none());
    assert_eq!(
        UsageService::request_detail(&database, first_id)
            .unwrap()
            .attempt_list
            .len(),
        2
    );
}

#[test]
fn usage_request_detail_distinguishes_empty_missing_and_no_terminal_without_writing() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    assert!(matches!(
        UsageService::request_detail(&database, Uuid::nil())
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    ));
    assert!(matches!(
        UsageService::request_detail(&database, Uuid::new_v4())
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    ));
    let attempt_id = insert_attempt(&database, "unfinished", 1, false, 1000);
    let changes_before = database.connection.lock().unwrap().total_changes();
    let view = UsageService::request_detail(&database, attempt_id).unwrap();
    assert!(!view.has_final_attempt);
    assert_eq!(view.output_tokens_per_second, None);
    assert_eq!(view.attempt_list[0].request_outcome, None);
    assert_eq!(
        database.connection.lock().unwrap().total_changes(),
        changes_before
    );
    database
        .transaction(|transaction| {
            transaction.execute("DELETE FROM request_logs", [])?;
            Ok(())
        })
        .unwrap();
    assert!(matches!(
        UsageService::request_detail(&database, attempt_id)
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    ));
}

#[test]
fn usage_request_detail_keeps_output_rate_unknown_when_one_attempt_usage_is_missing() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let first_id = insert_attempt(&database, "missing-output", 1, false, 1000);
    let final_id = insert_attempt(&database, "missing-output", 2, true, 2000);
    database
        .transaction(|transaction| {
            transaction.execute(
                "UPDATE request_logs SET output_tokens=NULL WHERE attempt_id=?1",
                [first_id.to_string()],
            )?;
            Ok(())
        })
        .unwrap();
    let view = UsageService::request_detail(&database, final_id).unwrap();
    assert!(view.has_final_attempt);
    assert_eq!(view.output_tokens_per_second, None);
}

#[test]
fn usage_trend_counts_all_retry_output_tokens_on_live_daily_path() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let created_at = crate::domain::unix_millis().unwrap();
    insert_attempt(&database, "trend-retry", 1, false, created_at);
    insert_attempt(&database, "trend-retry", 2, true, created_at + 1);

    let trend = database
        .usage_trend(&crate::domain::usage::UsageQuery {
            cursor: None,
            limit: 20,
            from_utc: None,
            to_utc: None,
            tool: Some(crate::domain::ToolId::Codex),
            provider_id: None,
            model_id: None,
            data_source: Some(crate::domain::usage::UsageDataSource::Routing),
        })
        .unwrap();

    assert_eq!(trend.len(), 1);
    assert_eq!(trend[0].output_rate_sample_count, 1);
    assert_eq!(trend[0].output_tokens_per_second, Some(40.0 / 3.0));
}

#[test]
fn usage_aggregates_reject_negative_numeric_values_instead_of_using_zero() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let created_at = crate::domain::unix_millis().unwrap();
    let attempt_id = insert_attempt(&database, "corrupt-aggregate", 1, true, created_at);
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("PRAGMA ignore_check_constraints=ON;")
        .unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE request_logs SET input_tokens=-1 WHERE attempt_id=?1",
            [attempt_id.to_string()],
        )
        .unwrap();
    let query = crate::domain::usage::UsageQuery {
        cursor: None,
        limit: 20,
        from_utc: None,
        to_utc: None,
        tool: Some(crate::domain::ToolId::Codex),
        provider_id: None,
        model_id: None,
        data_source: Some(crate::domain::usage::UsageDataSource::Routing),
    };
    assert!(matches!(
        database.usage_trend(&query).unwrap_err().code,
        ErrorCode::Internal
    ));
    assert!(matches!(
        database.usage_summary(&query).unwrap_err().code,
        ErrorCode::Internal
    ));
}

#[test]
fn usage_trend_rejects_overflowing_rollup_latency_instead_of_saturating_to_u64_max() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("PRAGMA ignore_check_constraints=ON;")
        .unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO usage_daily_rollups(usage_date,tool_id,data_source,latency_sum_ms,latency_sample_count,updated_at) VALUES('2000-01-01','codex','routing',CAST('1e40' AS REAL),1,0)",
            [],
        )
        .unwrap();
    let query = crate::domain::usage::UsageQuery {
        cursor: None,
        limit: 20,
        from_utc: None,
        to_utc: None,
        tool: Some(crate::domain::ToolId::Codex),
        provider_id: None,
        model_id: None,
        data_source: Some(crate::domain::usage::UsageDataSource::Routing),
    };
    assert!(matches!(
        database.usage_trend(&query).unwrap_err().code,
        ErrorCode::Internal
    ));
}

#[test]
fn usage_trend_rounds_live_latency_without_float_saturation() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let created_at = crate::domain::unix_millis().unwrap();
    database
        .connection
        .lock()
        .unwrap()
        .execute(
            "INSERT INTO request_logs(attempt_id,request_id,tool_id,data_source,is_final_attempt,request_latency_ms,request_first_byte_ms,created_at) VALUES(?1,'live-overflow-average','codex','routing',1,?2,?2,?3)",
            rusqlite::params![Uuid::new_v4().to_string(), i64::MAX, created_at],
        )
        .unwrap();
    let trend = database
        .usage_trend(&crate::domain::usage::UsageQuery {
            cursor: None,
            limit: 20,
            from_utc: Some(created_at - 86_400_000),
            to_utc: Some(created_at + 86_400_000),
            tool: Some(crate::domain::ToolId::Codex),
            provider_id: None,
            model_id: None,
            data_source: Some(crate::domain::usage::UsageDataSource::Routing),
        })
        .unwrap();
    assert_eq!(trend.len(), 1);
    assert_eq!(trend[0].latency_average_ms, Some(i64::MAX as u64));
    assert_eq!(trend[0].first_byte_average_ms, Some(i64::MAX as u64));
}

#[test]
fn usage_request_detail_rejects_tool_source_and_session_identity_collisions() {
    for column in ["tool_id", "data_source", "session_id"] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let first_id = insert_attempt(&database, "collision", 1, false, 1000);
        let second_id = insert_attempt(&database, "collision", 2, true, 2000);
        let value = match column {
            "tool_id" => "claude_code".to_owned(),
            "data_source" => "claude_session".to_owned(),
            _ => Uuid::new_v4().to_string(),
        };
        database
            .transaction(|transaction| {
                transaction.execute(
                    &format!("UPDATE request_logs SET {column}=?1 WHERE attempt_id=?2"),
                    rusqlite::params![value, second_id.to_string()],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(matches!(
            UsageService::request_detail(&database, first_id)
                .unwrap_err()
                .code,
            ErrorCode::ParseFailed
        ));
    }
}

#[test]
fn usage_request_detail_accepts_limit_and_rejects_truncated_response() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let anchor = Uuid::new_v4();
    database.transaction(|transaction| {
        for number in 1..=200 {
            let id = if number == 1 { anchor } else { Uuid::new_v4() };
            transaction.execute("INSERT INTO request_logs(attempt_id,request_id,tool_id,data_source,attempt_number,created_at) VALUES(?1,'large','codex','codex_session',?2,0)",rusqlite::params![id.to_string(),number])?;
        }
        Ok(())
    }).unwrap();
    assert_eq!(
        UsageService::request_detail(&database, anchor)
            .unwrap()
            .attempt_list
            .len(),
        200
    );
    database.transaction(|transaction| { transaction.execute("INSERT INTO request_logs(attempt_id,request_id,tool_id,data_source,created_at) VALUES(?1,'large','codex','codex_session',0)",[Uuid::new_v4().to_string()])?; Ok(()) }).unwrap();
    assert!(matches!(
        UsageService::request_detail(&database, anchor)
            .unwrap_err()
            .code,
        ErrorCode::BodyTooLarge
    ));
}

#[test]
fn usage_request_detail_survives_database_reopen_with_same_anchor_and_terminal() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let anchor = insert_attempt(&database, "persistent", 1, true, 1000);
    let before =
        serde_json::to_value(UsageService::request_detail(&database, anchor).unwrap()).unwrap();
    drop(database);
    let reopened = Database::open(&root.paths).unwrap();
    let after =
        serde_json::to_value(UsageService::request_detail(&reopened, anchor).unwrap()).unwrap();
    assert_eq!(before, after);
}

#[test]
fn usage_details_rejects_cursor_that_cannot_advance() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let query = crate::domain::usage::UsageQuery {
        cursor: Some(u32::MAX.to_string()),
        limit: 1,
        from_utc: None,
        to_utc: None,
        tool: None,
        provider_id: None,
        model_id: None,
        data_source: None,
    };
    assert!(matches!(
        database.usage_details(&query).unwrap_err().code,
        ErrorCode::InvalidInput
    ));
}

#[test]
fn usage_details_rejects_corrupt_attempt_id_instead_of_returning_nil() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    database
        .transaction(|transaction| {
            transaction.execute(
                "INSERT INTO request_logs(attempt_id,request_id,tool_id,data_source,created_at) VALUES('not-a-uuid','corrupt-request','codex','routing',1)",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let query = crate::domain::usage::UsageQuery {
        cursor: None,
        limit: 1,
        from_utc: None,
        to_utc: None,
        tool: None,
        provider_id: None,
        model_id: None,
        data_source: None,
    };
    assert!(matches!(
        database.usage_details(&query).unwrap_err().code,
        ErrorCode::Internal
    ));
}

#[test]
fn usage_details_rejects_corrupt_optional_identity_instead_of_dropping_attribution() {
    for column in ["session_id", "provider_id"] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let attempt_id = Uuid::new_v4();
        database
            .transaction(|transaction| {
                transaction.execute(
                    &format!(
                        "INSERT INTO request_logs(attempt_id,request_id,tool_id,data_source,{column},created_at) VALUES(?1,'corrupt-identity','codex','routing','not-a-uuid',1)"
                    ),
                    [attempt_id.to_string()],
                )?;
                Ok(())
            })
            .unwrap();
        let query = crate::domain::usage::UsageQuery {
            cursor: None,
            limit: 1,
            from_utc: None,
            to_utc: None,
            tool: None,
            provider_id: None,
            model_id: None,
            data_source: None,
        };
        assert!(matches!(
            database.usage_details(&query).unwrap_err().code,
            ErrorCode::Internal
        ));
    }
}

#[test]
fn usage_details_rejects_corrupt_optional_numeric_values_instead_of_using_unknown() {
    for (column, value) in [
        ("status_code", 70_000_i64),
        ("input_tokens", -1),
        ("output_tokens", -1),
        ("latency_ms", -1),
        ("first_byte_ms", -1),
        ("cost_nano_usd", -1),
    ] {
        let root = TestRoot::new();
        let database = Database::open(&root.paths).unwrap();
        let connection = database.connection.lock().unwrap();
        connection
            .execute_batch("PRAGMA ignore_check_constraints = ON")
            .unwrap();
        let attempt_id = Uuid::new_v4();
        connection
            .execute(
                &format!(
                    "INSERT INTO request_logs(attempt_id,request_id,tool_id,data_source,{column},created_at) VALUES(?1,'corrupt-number','codex','routing',?2,1)"
                ),
                rusqlite::params![attempt_id.to_string(), value],
            )
            .unwrap();
        drop(connection);
        let query = crate::domain::usage::UsageQuery {
            cursor: None,
            limit: 1,
            from_utc: None,
            to_utc: None,
            tool: None,
            provider_id: None,
            model_id: None,
            data_source: None,
        };
        assert!(
            matches!(
                database.usage_details(&query).unwrap_err().code,
                ErrorCode::Internal
            ),
            "{column}"
        );
    }
}
