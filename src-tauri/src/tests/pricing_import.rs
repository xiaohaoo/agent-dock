use super::*;
use crate::{
    application::pricing_import_service::{PricingImporter, parse_catalog},
    domain::{pricing::PricingQuery, pricing_import::*},
};
use rusqlite::params;

fn preview(database: &Database) -> PriceImportPreview {
    database
        .prepare_pricing_preview(
            parse_catalog(
                Uuid::new_v4(),
                include_bytes!("../../contracts/fixtures/models_dev_fixed_prices.json"),
            )
            .unwrap(),
        )
        .unwrap()
}

fn request(preview: &PriceImportPreview) -> PriceImportRequest {
    PriceImportRequest {
        operation_id: Uuid::new_v4(),
        preview_id: preview.operation_id,
        source_hash: preview.source_hash.clone(),
        selection_list: vec![PriceImportSelection {
            source_provider_id: "deepinfra".into(),
            model_id: "tencent/Hy3".into(),
        }],
        confirm: true,
    }
}

#[test]
fn models_dev_receipts_survive_reopen_and_later_prices_without_reapplying() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let preview = preview(&database);
    let request = request(&preview);
    let imported = database.import_pricing(&request).unwrap();
    database
        .transaction(|transaction| {
            transaction.execute("DELETE FROM model_pricing WHERE model_id='tencent/Hy3'", [])?;
            Ok(())
        })
        .unwrap();
    drop(database);
    let database = Database::open(&root.paths).unwrap();
    assert_eq!(
        database
            .pricing_import_preview_status(preview.operation_id)
            .unwrap()
            .result
            .source_hash,
        preview.source_hash
    );
    let task = database
        .pricing_import_status(request.operation_id)
        .unwrap();
    assert_eq!(task.request, Some(request.clone()));
    assert_eq!(
        task.result.imported_list[0].revision,
        imported.imported_list[0].revision
    );
    assert_eq!(
        database
            .import_pricing(&request)
            .unwrap()
            .imported_list
            .len(),
        1
    );
    assert!(
        database
            .get_pricing(&PricingQuery {
                provider_id: None,
                model_id: "tencent/Hy3".into()
            })
            .is_err()
    );
}

#[test]
fn models_dev_receipts_reject_corruption_and_legacy_requests_cannot_retry() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let preview = preview(&database);
    let request = request(&preview);
    database.import_pricing(&request).unwrap();
    let original: String = database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1",
            [request.operation_id.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    for expression in [
        "json_set(cursor_json,'$.result.skippedCount',999)",
        "json_set(cursor_json,'$.importRequest.selectionList[0].sourceProviderId','wrong')",
        "json_set(cursor_json,'$.result.importedList[0].revision',2)",
        "json_set(cursor_json,'$.version',2)",
        "json_remove(cursor_json,'$.importRequest')",
        "json_set(cursor_json,'$.command','models_dev_preview')",
        "json_set(cursor_json,'$.result.previewId','11111111-1111-4111-8111-111111111111')",
    ] {
        {
            let connection = database.connection.lock().unwrap();
            connection
                .execute(
                    "UPDATE operations SET cursor_json=?2 WHERE operation_id=?1",
                    params![request.operation_id.to_string(), original],
                )
                .unwrap();
            connection
                .execute(
                    &format!(
                        "UPDATE operations SET cursor_json={expression} WHERE operation_id=?1"
                    ),
                    [request.operation_id.to_string()],
                )
                .unwrap();
        }
        assert!(
            database
                .pricing_import_status(request.operation_id)
                .is_err(),
            "{expression}"
        );
        assert!(database.import_pricing(&request).is_err(), "{expression}");
    }
    {
        let connection = database.connection.lock().unwrap();
        connection.execute("UPDATE operations SET cursor_json=json_remove(?2,'$.version','$.importRequest','$.resultHash') WHERE operation_id=?1",params![request.operation_id.to_string(),original]).unwrap();
    }
    assert!(
        database
            .pricing_import_status(request.operation_id)
            .unwrap()
            .request
            .is_none()
    );
    assert!(matches!(
        database.import_pricing(&request).unwrap_err().code,
        ErrorCode::OperationIdConflict
    ));
}

#[test]
fn models_dev_preview_status_rejects_wrong_owner_state_and_changed_candidates() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let preview = preview(&database);
    for mutation in [
        "owner_kind='provider'",
        "operation_kind='quota'",
        "status='failed'",
        "phase='running'",
        "progress_current=1",
        "cursor_json=json_set(cursor_json,'$.result.candidateList[0].inputPriceNanoUsd','0')",
    ] {
        database
            .transaction(|transaction| {
                transaction.execute(
                    &format!("UPDATE operations SET {mutation} WHERE operation_id=?1"),
                    [preview.operation_id.to_string()],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(
            database
                .pricing_import_preview_status(preview.operation_id)
                .is_err(),
            "{mutation}"
        );
        assert!(
            database
                .pricing_preview_replay(preview.operation_id)
                .is_err(),
            "{mutation}"
        );
        // 还原元数据，避免前一个失败遮蔽后一个断言；候选损坏放在最后。
        database.connection.lock().unwrap().execute("UPDATE operations SET owner_kind='app',operation_kind='config_publish',status='committed',phase='completed',progress_current=0 WHERE operation_id=?1",[preview.operation_id.to_string()]).unwrap();
    }
    assert!(
        database
            .pricing_import_preview_status(Uuid::new_v4())
            .is_err()
    );
}

#[test]
fn models_dev_import_receipt_failure_rolls_back_all_prices_and_operation() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let preview = preview(&database);
    let request = request(&preview);
    database.connection.lock().unwrap().execute_batch("CREATE TRIGGER fail_import_receipt BEFORE UPDATE OF cursor_json ON operations WHEN json_extract(NEW.cursor_json,'$.command')='models_dev_import' BEGIN SELECT RAISE(ABORT,'receipt fixture'); END;").unwrap();
    assert!(database.import_pricing(&request).is_err());
    assert!(matches!(
        database
            .pricing_import_status(request.operation_id)
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    ));
    assert!(
        database
            .get_pricing(&PricingQuery {
                provider_id: None,
                model_id: "tencent/Hy3".into()
            })
            .is_err()
    );
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_import_receipt")
        .unwrap();
    assert_eq!(
        database
            .import_pricing(&request)
            .unwrap()
            .imported_list
            .len(),
        1
    );
}

#[test]
fn models_dev_import_is_exact_persistent_idempotent_and_has_queryable_source() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let preview = preview(&database);
    assert_eq!(preview.candidate_list.len(), 2);
    assert_eq!(
        preview.candidate_list[0].input_price_nano_usd,
        Some(130_000_000)
    );
    assert_eq!(preview.candidate_list[0].cache_write_price_nano_usd, None);
    let request = request(&preview);
    let imported = database.import_pricing(&request).unwrap();
    assert_eq!(imported.imported_list.len(), 1);
    let source = database
        .pricing_import_source("tencent/Hy3")
        .unwrap()
        .unwrap();
    assert_eq!(source.source_provider_id, "deepinfra");
    assert_eq!(source.source_hash, preview.source_hash);
    let saved = database
        .get_pricing(&PricingQuery {
            provider_id: None,
            model_id: "tencent/Hy3".into(),
        })
        .unwrap();
    assert_eq!(saved.price_source, "imported");
    assert_eq!(saved.input_price_nano_usd, Some(130_000_000));
    assert_eq!(
        database.import_pricing(&request).unwrap().imported_list[0].revision,
        saved.revision
    );
    let replay = database
        .import_pricing(&PriceImportRequest {
            operation_id: Uuid::new_v4(),
            ..request.clone()
        })
        .unwrap();
    assert_eq!(replay.skipped_count, 1);
    assert!(replay.imported_list.is_empty());
    let mut conflict = request.clone();
    conflict.selection_list[0].source_provider_id = "siliconflow".into();
    assert!(matches!(
        database.import_pricing(&conflict).unwrap_err().code,
        ErrorCode::OperationIdConflict
    ));
    drop(database);
    let reopened = Database::open(&root.paths).unwrap();
    assert_eq!(
        reopened
            .pricing_preview_replay(preview.operation_id)
            .unwrap()
            .unwrap()
            .source_hash,
        preview.source_hash
    );
    assert!(
        reopened
            .pricing_import_source("tencent/Hy3")
            .unwrap()
            .is_some()
    );
}

#[test]
fn models_dev_duplicate_sources_and_changed_user_price_cannot_partially_import() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let preview = preview(&database);
    let mut duplicate = request(&preview);
    duplicate.selection_list.push(PriceImportSelection {
        source_provider_id: "siliconflow".into(),
        model_id: "tencent/Hy3".into(),
    });
    assert!(database.import_pricing(&duplicate).is_err());
    assert!(
        database
            .get_pricing(&PricingQuery {
                provider_id: None,
                model_id: "tencent/Hy3".into()
            })
            .is_err()
    );
    crate::application::pricing_service::PricingService::save(
        &database,
        Uuid::new_v4(),
        &PricingPatch {
            provider_id: None,
            model_record_id: None,
            model_id: "tencent/Hy3".into(),
            display_name: "我的价格".into(),
            input_price_nano_usd: Some(0),
            output_price_nano_usd: None,
            cache_read_price_nano_usd: None,
            cache_write_price_nano_usd: None,
            expected_revision: 0,
            confirm: true,
        },
    )
    .unwrap();
    assert!(matches!(
        database
            .import_pricing(&request(&preview))
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    ));
    let refreshed = parse_catalog(
        Uuid::new_v4(),
        include_bytes!("../../contracts/fixtures/models_dev_fixed_prices.json"),
    )
    .unwrap();
    let refreshed = database.prepare_pricing_preview(refreshed).unwrap();
    assert!(
        refreshed
            .candidate_list
            .iter()
            .all(|candidate| candidate.state == PriceImportState::Protected)
    );
    assert!(database.import_pricing(&request(&refreshed)).is_err());
    assert_eq!(
        database
            .get_pricing(&PricingQuery {
                provider_id: None,
                model_id: "tencent/Hy3".into()
            })
            .unwrap()
            .input_price_nano_usd,
        Some(0)
    );
    assert!(
        database
            .pricing_import_source("tencent/Hy3")
            .unwrap()
            .is_none()
    );
}

#[test]
fn models_dev_stale_preview_and_invalid_selections_cannot_publish_a_partial_batch() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let raw = br#"{"source":{"models":{"x":{"id":"x","name":"x","cost":{"input":1}},"y":{"id":"y","name":"y","cost":{"input":1}}}}}"#;
    let prepared = database
        .prepare_pricing_preview(parse_catalog(Uuid::new_v4(), raw).unwrap())
        .unwrap();
    let mut batch = PriceImportRequest {
        operation_id: Uuid::new_v4(),
        preview_id: prepared.operation_id,
        source_hash: prepared.source_hash.clone(),
        selection_list: vec![
            PriceImportSelection {
                source_provider_id: "source".into(),
                model_id: "x".into(),
            },
            PriceImportSelection {
                source_provider_id: "source".into(),
                model_id: "y".into(),
            },
        ],
        confirm: true,
    };
    let query = |model_id: &str| PricingQuery {
        provider_id: None,
        model_id: model_id.into(),
    };
    batch.confirm = false;
    assert!(database.import_pricing(&batch).is_err());
    batch.confirm = true;
    batch.source_hash = "0".repeat(64);
    assert!(matches!(
        database.import_pricing(&batch).unwrap_err().code,
        ErrorCode::Conflict
    ));
    batch.source_hash = prepared.source_hash.clone();
    batch.selection_list[1].source_provider_id = "unknown".into();
    assert!(database.import_pricing(&batch).is_err());
    assert!(database.get_pricing(&query("x")).is_err());
    batch.selection_list[1].source_provider_id = "source".into();

    // 另一份公开预览先提交 y，旧预览对 x 的写入也必须随 y 的冲突回滚。
    let changed_raw = br#"{"other":{"models":{"y":{"id":"y","name":"y","cost":{"input":2}}}}}"#;
    let changed = database
        .prepare_pricing_preview(parse_catalog(Uuid::new_v4(), changed_raw).unwrap())
        .unwrap();
    database
        .import_pricing(&PriceImportRequest {
            operation_id: Uuid::new_v4(),
            preview_id: changed.operation_id,
            source_hash: changed.source_hash,
            selection_list: vec![PriceImportSelection {
                source_provider_id: "other".into(),
                model_id: "y".into(),
            }],
            confirm: true,
        })
        .unwrap();
    assert!(matches!(
        database.import_pricing(&batch).unwrap_err().code,
        ErrorCode::Conflict
    ));
    assert!(database.get_pricing(&query("x")).is_err());
    assert_eq!(
        database
            .get_pricing(&query("y"))
            .unwrap()
            .input_price_nano_usd,
        Some(2_000_000_000)
    );
    assert_eq!(
        database
            .pricing_import_source("y")
            .unwrap()
            .unwrap()
            .source_provider_id,
        "other"
    );

    let refreshed = database
        .prepare_pricing_preview(parse_catalog(Uuid::new_v4(), raw).unwrap())
        .unwrap();
    batch.preview_id = refreshed.operation_id;
    // 结果日志提交失败不能留下已修改的价格，重试仍能按原预览完成。
    database.connection.lock().unwrap().execute_batch(&format!(
        "CREATE TRIGGER reject_import_result BEFORE INSERT ON operations WHEN NEW.operation_id='{}' BEGIN SELECT RAISE(ABORT,'injected'); END;",
        batch.operation_id
    )).unwrap();
    assert!(database.import_pricing(&batch).is_err());
    assert!(database.get_pricing(&query("x")).is_err());
    assert_eq!(
        database
            .get_pricing(&query("y"))
            .unwrap()
            .input_price_nano_usd,
        Some(2_000_000_000)
    );
    database
        .connection
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER reject_import_result")
        .unwrap();
    let result = database.import_pricing(&batch).unwrap();
    assert_eq!(result.imported_list.len(), 2);
    assert_eq!(database.get_pricing(&query("y")).unwrap().revision, 2);
    assert_eq!(
        database
            .pricing_import_source("y")
            .unwrap()
            .unwrap()
            .source_hash,
        refreshed.source_hash
    );
}

#[test]
fn models_dev_decimal_precision_and_unsupported_rules_are_not_silently_flattened() {
    let raw=br#"{"source":{"models":{"exact":{"id":"exact","name":"exact","cost":{"input":9007199.254740993,"output":1e-9,"cache_read":0}},"tiered":{"id":"tiered","name":"tiered","cost":{"input":1,"output":2,"tiers":[]}},"bad":{"id":"bad","name":"bad","cost":{"input":-1}},"small":{"id":"small","name":"small","cost":{"input":1e-10}},"large":{"id":"large","name":"large","cost":{"input":9223372036.854775808}}}}}"#;
    let parsed = parse_catalog(Uuid::new_v4(), raw).unwrap();
    let exact = parsed
        .candidate_list
        .iter()
        .find(|candidate| candidate.model_id == "exact")
        .unwrap();
    assert_eq!(exact.input_price_nano_usd, Some(9_007_199_254_740_993));
    assert_eq!(exact.output_price_nano_usd, Some(1));
    assert_eq!(exact.cache_read_price_nano_usd, Some(0));
    let json = serde_json::to_value(exact).unwrap();
    assert_eq!(json["inputPriceNanoUsd"], "9007199254740993");
    assert_eq!(
        parsed
            .candidate_list
            .iter()
            .filter(|candidate| candidate.state == PriceImportState::Unsupported)
            .count(),
        4
    );
    let duplicate =
        br#"{"source":{"models":{"x":{"id":"x","name":"x","cost":{"input":1,"input":2}}}}}"#;
    assert!(parse_catalog(Uuid::new_v4(), duplicate).is_err());
    let mismatched = br#"{"source":{"models":{"x":{"id":"y","name":"y","cost":{"input":1}}}}}"#;
    assert!(parse_catalog(Uuid::new_v4(), mismatched).is_err());
    assert!(parse_catalog(Uuid::new_v4(), b"{}").is_err());
    // 公开目录的显示名称存在尾随空格，只规范化名称，不修剪模型标识。
    let padded =
        br#"{"source":{"models":{"x":{"id":"x","name":" UI-TARS 7B ","cost":{"input":1}}}}}"#;
    assert_eq!(
        parse_catalog(Uuid::new_v4(), padded)
            .unwrap()
            .candidate_list[0]
            .display_name,
        "UI-TARS 7B"
    );
    let padded_id = br#"{"source":{"models":{"x ":{"id":"x ","name":"x","cost":{"input":1}}}}}"#;
    assert!(parse_catalog(Uuid::new_v4(), padded_id).is_err());
}

#[test]
#[ignore = "显式调用：下载真实公开 models.dev 数据并写入隔离测试数据库"]
fn models_dev_live_download_preview_and_import_use_real_public_catalog() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let importer = PricingImporter::default();
    let operation_id = Uuid::new_v4();
    let byte_array = runtime
        .block_on(importer.download(operation_id))
        .expect("真实 HTTPS 下载");
    let parsed = parse_catalog(operation_id, &byte_array).expect("真实格式解析");
    let root = TestRoot::new();
    let database = Database::open(&root.paths).unwrap();
    let prepared = database.prepare_pricing_preview(parsed).unwrap();
    let selected = prepared
        .candidate_list
        .iter()
        .find(|candidate| candidate.state == PriceImportState::Ready)
        .expect("至少有一项兼容的真实价格");
    let request = PriceImportRequest {
        operation_id: Uuid::new_v4(),
        preview_id: operation_id,
        source_hash: prepared.source_hash.clone(),
        selection_list: vec![PriceImportSelection {
            source_provider_id: selected.source_provider_id.clone(),
            model_id: selected.model_id.clone(),
        }],
        confirm: true,
    };
    let result = database
        .import_pricing(&request)
        .expect("真实价格导入隔离数据库");
    assert_eq!(result.imported_list.len(), 1);
    let source = database
        .pricing_import_source(&selected.model_id)
        .unwrap()
        .unwrap();
    assert_eq!(source.source_hash, prepared.source_hash);
    assert_eq!(source.source_provider_id, selected.source_provider_id);
    eprintln!(
        "catalog_models={} compatible={} source_hash={}",
        prepared.candidate_list.len(),
        prepared
            .candidate_list
            .iter()
            .filter(|candidate| candidate.state == PriceImportState::Ready)
            .count(),
        prepared.source_hash
    );
}
