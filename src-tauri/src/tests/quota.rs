use super::*;
use crate::{
    application::quota_service::{
        QuotaEndpoint, QuotaService, decode_deepseek_balance, decode_openrouter_key,
    },
    domain::quota::*,
};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const BALANCE: &str = r#"{"is_available":false,"balance_infos":[{"currency":"CNY","total_balance":"0.000000000000000001","granted_balance":"-1.20","topped_up_balance":"1.200000000000000001"},{"currency":"USD","total_balance":"0.00","granted_balance":"0","topped_up_balance":"0.00"}]}"#;
const OPENROUTER: &str = r#"{"data":{"label":"sk-or-v1-do-not-store","creator_user_id":"private-account","limit":100.000000000000000001,"limit_remaining":99.999999999999999999,"limit_reset":"monthly","include_byok_in_limit":false,"effective_budget":{"scope":"member","limit_usd":50,"remaining_usd":-0.000000000000000001,"spend_usd":50.000000000000000001,"reset_interval":"weekly","resets_at":"2026-10-26T00:00:00Z","include_byok":true,"guardrail_id":"private-budget"}}}"#;

#[test]
fn quota_openrouter_exact_numbers_effective_budget_and_source_reset_do_not_become_balance() {
    let fixture = QuotaFixture::for_url("https://openrouter.ai/api/v1");
    let quota = decode_openrouter_key(&fixture.provider(), OPENROUTER.as_bytes()).unwrap();
    assert_eq!(quota.quota_kind, "api_key_allowance");
    assert_eq!(quota.allowance_list.len(), 2);
    assert_eq!(
        quota.allowance_list[0].limit.as_deref(),
        Some("100.000000000000000001")
    );
    assert_eq!(
        quota.allowance_list[0].remaining.as_deref(),
        Some("99.999999999999999999")
    );
    assert!(quota.allowance_list[0].spent.is_none());
    assert!(quota.allowance_list[0].reset_at.is_none());
    assert_eq!(
        quota.allowance_list[1].remaining.as_deref(),
        Some("-0.000000000000000001")
    );
    assert_eq!(
        quota.remaining.as_deref(),
        Some("USD -0.000000000000000001")
    );
    assert_eq!(
        quota.reset_at,
        crate::domain::session_time::parse_rfc3339_millis("2026-10-26T00:00:00Z")
    );
    assert!(quota.balance_list.is_empty());
    assert!(quota.is_balance_sufficient.is_none());
    assert!(quota.account_id.is_none());
    let json = serde_json::to_string(&quota).unwrap();
    for forbidden in [
        "sk-or-v1-do-not-store",
        "private-account",
        "private-budget",
        "label",
        "guardrail",
    ] {
        assert!(!json.contains(forbidden));
    }
}

#[test]
fn quota_openrouter_unlimited_zero_and_exponents_preserve_meaning_without_rounding() {
    let fixture = QuotaFixture::for_url("https://openrouter.ai");
    let unlimited=br#"{"data":{"limit":null,"limit_remaining":null,"limit_reset":null,"include_byok_in_limit":false,"effective_budget":null}}"#;
    let quota = decode_openrouter_key(&fixture.provider(), unlimited).unwrap();
    assert!(quota.remaining.is_none());
    assert!(quota.reset_at.is_none());
    assert_eq!(quota.allowance_list.len(), 1);
    assert!(quota.allowance_list[0].limit.is_none());
    for (number, expected) in [
        ("1e-18", "0.000000000000000001"),
        ("1.20e2", "120"),
        ("-0.0", "0"),
        ("0", "0"),
        ("12.3400", "12.34"),
    ] {
        let json = format!(
            r#"{{"data":{{"limit":1000,"limit_remaining":{number},"limit_reset":null,"include_byok_in_limit":true,"effective_budget":null}}}}"#
        );
        assert_eq!(
            decode_openrouter_key(&fixture.provider(), json.as_bytes())
                .unwrap()
                .allowance_list[0]
                .remaining
                .as_deref(),
            Some(expected)
        );
    }
}

#[test]
fn quota_openrouter_rejects_missing_duplicate_precision_scope_and_reset_failures() {
    let fixture = QuotaFixture::for_url("https://openrouter.ai/api/v1");
    for (before, after) in [
        (
            "\"limit\":100.000000000000000001",
            "\"limit\":1,\"limit\":2",
        ),
        ("\"limit\":100.000000000000000001", "\"limit\":null"),
        ("\"limit_remaining\":99.999999999999999999,", ""),
        ("99.999999999999999999", "1e-19"),
        ("99.999999999999999999", "1e33"),
        ("99.999999999999999999", "\"99\""),
        ("\"limit\":100.000000000000000001", "\"limit\":-1"),
        ("\"scope\":\"member\"", "\"scope\":\"unknown\""),
        (
            "\"reset_interval\":\"weekly\"",
            "\"reset_interval\":\"hourly\"",
        ),
        (
            "\"resets_at\":\"2026-10-26T00:00:00Z\"",
            "\"resets_at\":null",
        ),
        ("2026-10-26T00:00:00Z", "2026-02-30T00:00:00Z"),
        ("2026-10-26T00:00:00Z", "2026-10-26T00:00:00"),
        ("2026-10-26T00:00:00Z", "2026-10-26T00:00:00+08:00"),
        ("\"spend_usd\":50.000000000000000001", "\"spend_usd\":-1"),
        ("\"include_byok\":true", "\"include_byok\":\"true\""),
    ] {
        let malformed = OPENROUTER.replace(before, after);
        assert_ne!(malformed, OPENROUTER);
        assert!(
            matches!(
                decode_openrouter_key(&fixture.provider(), malformed.as_bytes())
                    .unwrap_err()
                    .code,
                ErrorCode::ParseFailed
            ),
            "{before} → {after}"
        );
    }
}

#[test]
fn quota_openrouter_source_scope_is_exact_and_never_uses_management_endpoint() {
    let fixture = QuotaFixture::for_url("https://openrouter.ai/api/v1");
    let mut provider = fixture.provider();
    for url in [
        "https://openrouter.ai",
        "https://openrouter.ai/",
        "https://openrouter.ai/api/v1",
        "https://openrouter.ai/api/v1/",
    ] {
        provider.base_url = url.into();
        assert_eq!(
            QuotaSource::for_provider(&provider).unwrap().url(),
            OPENROUTER_KEY_URL
        );
    }
    for url in [
        "http://openrouter.ai",
        "https://openrouter.ai:443/api/v1",
        "https://openrouter.ai/api/v1/credits",
        "https://openrouter.ai.evil.test",
        "https://openrouter.ai/api/v1?key=x",
        "https://openrouter.ai/api/v2",
    ] {
        provider.base_url = url.into();
        assert!(QuotaSource::for_provider(&provider).is_none());
    }
    provider.base_url = "https://openrouter.ai/api/v1".into();
    provider.enabled = false;
    assert!(QuotaSource::for_provider(&provider).is_none());
    provider.enabled = true;
    provider.auth_type = AuthType::OAuth;
    assert!(QuotaSource::for_provider(&provider).is_none());
    assert!(decode_openrouter_key(&provider, OPENROUTER.as_bytes()).is_err());
}

#[test]
fn quota_openrouter_cache_reopens_and_old_deepseek_receipts_remain_compatible() {
    let fixture = QuotaFixture::for_url("https://openrouter.ai/api/v1");
    fixture
        .database
        .quota_refresh_begin(&fixture.request)
        .unwrap();
    let quota = decode_openrouter_key(&fixture.provider(), OPENROUTER.as_bytes()).unwrap();
    fixture
        .database
        .quota_refresh_finish(fixture.request.operation_id, Ok(quota))
        .unwrap();
    let expected = serde_json::to_value(
        fixture
            .database
            .quota_get(fixture.request.provider_id)
            .unwrap(),
    )
    .unwrap();
    drop(fixture.database);
    let reopened = Database::open(&fixture.root.paths).unwrap();
    assert_eq!(
        serde_json::to_value(reopened.quota_get(fixture.request.provider_id).unwrap()).unwrap(),
        expected
    );
    let old = QuotaFixture::new();
    old.finish();
    old.database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE operations SET cursor_json=json_remove(cursor_json,'$.quota.allowanceList')",
            [],
        )
        .unwrap();
    assert!(
        old.database
            .quota_get(old.request.provider_id)
            .unwrap()
            .allowance_list
            .is_empty()
    );
}

#[test]
fn quota_receipt_rejects_foreign_source_provider_and_revision_without_fabricated_success() {
    for kind in 0..3 {
        let fixture = QuotaFixture::new();
        fixture
            .database
            .quota_refresh_begin(&fixture.request)
            .unwrap();
        let mut quota = fixture.success();
        match kind {
            0 => quota.source = Some(OPENROUTER_KEY_URL.into()),
            1 => quota.provider_id = Uuid::new_v4(),
            _ => quota.provider_revision = Some(999),
        };
        let view = fixture
            .database
            .quota_refresh_finish(fixture.request.operation_id, Ok(quota))
            .unwrap();
        assert!(matches!(
            view.status.status,
            crate::domain::operation::OperationStatus::Failed
        ));
        assert!(view.quota.unwrap().balance_list.is_empty());
    }
}

#[test]
fn quota_openrouter_real_http_success_and_failure_paths_keep_secrets_out_of_receipts() {
    tauri::async_runtime::block_on(async {
        let success = http_case_for_source(
            200,
            "application/json",
            OPENROUTER.into(),
            false,
            false,
            false,
            true,
        )
        .await;
        assert!(matches!(
            success.status.status,
            crate::domain::operation::OperationStatus::Completed
        ));
        let json = serde_json::to_string(&success).unwrap();
        for secret in ["sk-or-v1-do-not-store", "private-account", "private-budget"] {
            assert!(!json.contains(secret));
        }
        assert_eq!(success.quota.unwrap().allowance_list.len(), 2);
        for (status, mime, body, delay, cancel, receipt, error) in [
            (
                401,
                "application/json",
                "upstream-error-token".into(),
                false,
                false,
                false,
                ErrorCode::CredentialConflict,
            ),
            (
                302,
                "application/json",
                "upstream-error-token".into(),
                false,
                false,
                false,
                ErrorCode::UpstreamRejected,
            ),
            (
                200,
                "text/plain",
                OPENROUTER.into(),
                false,
                false,
                false,
                ErrorCode::UnsupportedFormat,
            ),
            (
                200,
                "application/json",
                "{}".into(),
                false,
                false,
                false,
                ErrorCode::ParseFailed,
            ),
            (
                200,
                "application/json",
                "x".repeat(65 * 1024),
                false,
                false,
                false,
                ErrorCode::BodyTooLarge,
            ),
            (
                200,
                "application/json",
                OPENROUTER.into(),
                true,
                true,
                false,
                ErrorCode::Cancelled,
            ),
            (
                200,
                "application/json",
                OPENROUTER.into(),
                false,
                false,
                true,
                ErrorCode::DatabaseCommitFailed,
            ),
        ] {
            let view = http_case_for_source(status, mime, body, delay, cancel, receipt, true).await;
            let quota = view.quota.unwrap();
            assert_eq!(
                serde_json::to_value(quota.error_code).unwrap(),
                serde_json::to_value(error).unwrap()
            );
            assert!(quota.allowance_list.is_empty());
        }
    });
}

struct QuotaFixture {
    root: TestRoot,
    database: Arc<Database>,
    store: Arc<MemoryCredentialStore>,
    request: QuotaRefreshRequest,
}

impl QuotaFixture {
    fn new() -> Self {
        Self::for_url("https://api.deepseek.com/v1")
    }
    fn for_url(url: &str) -> Self {
        let root = TestRoot::new();
        let database = Arc::new(Database::open(&root.paths).unwrap());
        let mut create = create_request("DeepSeek 余额");
        create.patch.base_url = url.into();
        create.patch.auth_type = AuthType::ApiKey;
        let provider = ProviderService::save(&database, &create).unwrap();
        let account = format!(
            "provider/{}/api_key/{}",
            provider.provider_id,
            Uuid::new_v4()
        );
        let store = Arc::new(MemoryCredentialStore(Mutex::new(HashMap::from([(
            account.clone(),
            b"isolated-quota-key".to_vec(),
        )]))));
        database.connection.lock().unwrap().execute("INSERT INTO provider_credentials(provider_id,credential_kind,keychain_service,keychain_account,updated_at) VALUES(?1,'api_key','agent-dock',?2,0)",rusqlite::params![provider.provider_id.to_string(),account]).unwrap();
        Self {
            root,
            database,
            store,
            request: QuotaRefreshRequest {
                operation_id: Uuid::new_v4(),
                provider_id: provider.provider_id,
                expected_revision: provider.revision,
                confirm: true,
            },
        }
    }
    fn provider(&self) -> ProviderView {
        self.database
            .get_provider(self.request.provider_id)
            .unwrap()
    }
    fn success(&self) -> QuotaView {
        decode_deepseek_balance(&self.provider(), BALANCE.as_bytes()).unwrap()
    }
    fn finish(&self) {
        self.database
            .quota_refresh_begin(&self.request)
            .unwrap()
            .unwrap();
        self.database
            .quota_refresh_finish(self.request.operation_id, Ok(self.success()))
            .unwrap();
    }
    fn age(&self, millis: i64) {
        self.database
            .connection
            .lock()
            .unwrap()
            .execute(
                "UPDATE operations SET created_at=created_at-?1 WHERE operation_id=?2",
                rusqlite::params![millis, self.request.operation_id.to_string()],
            )
            .unwrap();
    }
}

#[test]
fn quota_preserves_decimal_precision_zero_multiple_currencies_and_insufficient_balance() {
    let fixture = QuotaFixture::new();
    let quota = fixture.success();
    assert_eq!(quota.status, QuotaStatus::Available);
    assert_eq!(quota.is_balance_sufficient, Some(false));
    assert_eq!(quota.balance_list[0].total_balance, "0.000000000000000001");
    assert_eq!(quota.balance_list[0].granted_balance, "-1.20");
    assert_eq!(quota.balance_list[1].total_balance, "0.00");
    assert!(quota.reset_at.is_none());
    assert_eq!(
        decode_deepseek_balance(
            &fixture.provider(),
            br#"{"is_available":true,"balance_infos":[]}"#
        )
        .unwrap()
        .status,
        QuotaStatus::Unknown
    );
}

#[test]
fn quota_service_validates_identity_and_status_rejects_foreign_operation_ownership() {
    let fixture = QuotaFixture::new();
    assert!(matches!(
        QuotaService::get(&fixture.database, Uuid::nil())
            .err()
            .unwrap()
            .code,
        ErrorCode::InvalidInput
    ));
    assert!(matches!(
        QuotaService::status(&fixture.database, Uuid::nil())
            .err()
            .unwrap()
            .code,
        ErrorCode::InvalidInput
    ));
    assert_eq!(
        QuotaService::get(&fixture.database, fixture.request.provider_id)
            .unwrap()
            .status,
        QuotaStatus::Unknown
    );
    fixture.finish();
    assert!(
        QuotaService::status(&fixture.database, fixture.request.operation_id)
            .unwrap()
            .quota
            .is_some()
    );
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE operations SET owner_kind='app',owner_id='' WHERE operation_id=?1",
            [fixture.request.operation_id.to_string()],
        )
        .unwrap();
    assert!(matches!(
        QuotaService::status(&fixture.database, fixture.request.operation_id)
            .err()
            .unwrap()
            .code,
        ErrorCode::NotFound
    ));
}

#[test]
fn quota_rejects_duplicate_json_currencies_unknown_currencies_numbers_and_invalid_amounts() {
    let fixture = QuotaFixture::new();
    for body in [
        BALANCE.replace("\"USD\"", "\"CNY\""),
        BALANCE.replace("\"USD\"", "\"EUR\""),
        BALANCE.replace(
            "\"is_available\":false",
            "\"is_available\":false,\"is_available\":true",
        ),
        BALANCE.replace("\"0.00\"", "0.00"),
        "{}".into(),
        "<html>upstream-error-token</html>".into(),
    ] {
        assert!(decode_deepseek_balance(&fixture.provider(), body.as_bytes()).is_err());
    }
    for invalid in [
        "",
        "1e2",
        "NaN",
        "+1",
        " 1",
        "1.",
        ".1",
        "1.2.3",
        "1\n",
        "123456789012345678901234567890123",
        "0.1234567890123456789",
    ] {
        let mut body: serde_json::Value = serde_json::from_str(BALANCE).unwrap();
        body["balance_infos"][0]["total_balance"] = invalid.into();
        assert!(
            decode_deepseek_balance(&fixture.provider(), body.to_string().as_bytes()).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn quota_source_scope_requires_exact_official_address_enabled_and_api_key() {
    let fixture = QuotaFixture::new();
    let mut provider = fixture.provider();
    for url in [
        "https://api.deepseek.com",
        "https://api.deepseek.com/",
        "https://api.deepseek.com/v1",
        "https://api.deepseek.com/v1/",
    ] {
        provider.base_url = url.into();
        assert!(matches!(
            QuotaSource::for_provider(&provider),
            Some(QuotaSource::DeepseekBalance)
        ));
    }
    for url in [
        "http://api.deepseek.com",
        "https://api.deepseek.com.evil.test/v1",
        "https://mirror.test",
        "https://api.deepseek.com:443/v1",
        "https://api.deepseek.com/v1?token=x",
        "https://api.deepseek.com/v1#x",
        "https://key@api.deepseek.com",
        "https://api.deepseek.com/v2",
    ] {
        provider.base_url = url.into();
        assert!(QuotaSource::for_provider(&provider).is_none());
    }
    provider.base_url = "https://api.deepseek.com".into();
    provider.enabled = false;
    assert!(QuotaSource::for_provider(&provider).is_none());
    provider.enabled = true;
    provider.auth_type = AuthType::OAuth;
    assert!(QuotaSource::for_provider(&provider).is_none());
}

#[test]
fn quota_refresh_validates_confirmation_revision_identity_replay_and_frequency() {
    let fixture = QuotaFixture::new();
    let mut request = fixture.request.clone();
    request.confirm = false;
    assert!(matches!(
        fixture
            .database
            .quota_refresh_begin(&request)
            .err()
            .unwrap()
            .code,
        ErrorCode::InvalidInput
    ));
    request = fixture.request.clone();
    request.expected_revision += 1;
    assert!(matches!(
        fixture
            .database
            .quota_refresh_begin(&request)
            .err()
            .unwrap()
            .code,
        ErrorCode::Conflict
    ));
    fixture
        .database
        .quota_refresh_begin(&fixture.request)
        .unwrap()
        .unwrap();
    assert!(
        fixture
            .database
            .quota_refresh_begin(&fixture.request)
            .unwrap()
            .is_none()
    );
    request = fixture.request.clone();
    request.expected_revision += 1;
    assert!(matches!(
        fixture
            .database
            .quota_refresh_begin(&request)
            .err()
            .unwrap()
            .code,
        ErrorCode::OperationIdConflict
    ));
    request = fixture.request.clone();
    request.operation_id = Uuid::new_v4();
    assert!(matches!(
        fixture
            .database
            .quota_refresh_begin(&request)
            .err()
            .unwrap()
            .code,
        ErrorCode::OperationInProgress
    ));
    fixture
        .database
        .quota_refresh_finish(fixture.request.operation_id, Ok(fixture.success()))
        .unwrap();
    assert!(
        fixture
            .database
            .quota_refresh_begin(&fixture.request)
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        fixture
            .database
            .quota_refresh_begin(&request)
            .err()
            .unwrap()
            .code,
        ErrorCode::LockBusy
    ));
    fixture.age(60_001);
    assert!(
        fixture
            .database
            .quota_refresh_begin(&request)
            .unwrap()
            .is_some()
    );
}

#[test]
fn quota_cache_expires_and_invalidates_after_provider_or_credential_changes() {
    let fixture = QuotaFixture::new();
    fixture.finish();
    assert_eq!(
        fixture
            .database
            .quota_get(fixture.request.provider_id)
            .unwrap()
            .status,
        QuotaStatus::Available
    );
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE operations SET cursor_json=json_set(cursor_json,'$.quota.collectedAt',0)",
            [],
        )
        .unwrap();
    assert!(
        fixture
            .database
            .quota_get(fixture.request.provider_id)
            .unwrap()
            .is_stale
    );
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute("DELETE FROM provider_credentials", [])
        .unwrap();
    assert_eq!(
        fixture
            .database
            .quota_get(fixture.request.provider_id)
            .unwrap()
            .status,
        QuotaStatus::Unknown
    );
    drop(fixture.database);
    let reopened = Database::open(&fixture.root.paths).unwrap();
    assert_eq!(
        reopened
            .quota_get(fixture.request.provider_id)
            .unwrap()
            .status,
        QuotaStatus::Unknown
    );
}

#[test]
fn quota_cancel_and_configuration_change_override_in_flight_success() {
    for cancel in [true, false] {
        let fixture = QuotaFixture::new();
        fixture
            .database
            .quota_refresh_begin(&fixture.request)
            .unwrap();
        if cancel {
            fixture
                .database
                .request_operation_cancel(fixture.request.operation_id)
                .unwrap();
        } else {
            fixture
                .database
                .connection
                .lock()
                .unwrap()
                .execute("UPDATE providers SET revision=revision+1", [])
                .unwrap();
        }
        let view = fixture
            .database
            .quota_refresh_finish(fixture.request.operation_id, Ok(fixture.success()))
            .unwrap();
        assert!(view.quota.unwrap().balance_list.is_empty());
        assert_eq!(
            serde_json::to_value(view.status.status).unwrap(),
            if cancel { "cancelled" } else { "failed" }
        );
        assert_eq!(
            fixture
                .database
                .quota_get(fixture.request.provider_id)
                .unwrap()
                .status,
            if cancel {
                QuotaStatus::Unavailable
            } else {
                QuotaStatus::Unknown
            }
        );
    }
}

#[test]
fn quota_interrupted_refresh_classifies_on_reopen_without_replay() {
    let fixture = QuotaFixture::new();
    fixture
        .database
        .quota_refresh_begin(&fixture.request)
        .unwrap();
    drop(fixture.database);
    let reopened = Database::open(&fixture.root.paths).unwrap();
    assert_eq!(reopened.recover_quota_refreshes().unwrap(), 1);
    assert_eq!(reopened.recover_quota_refreshes().unwrap(), 0);
    let view = reopened
        .quota_refresh_status(fixture.request.operation_id)
        .unwrap();
    assert!(matches!(
        view.quota.unwrap().error_code,
        Some(ErrorCode::RuntimeUnconfirmed)
    ));
    assert!(
        reopened
            .quota_refresh_begin(&fixture.request)
            .unwrap()
            .is_none()
    );
}

#[test]
fn quota_receipt_failure_rolls_back_and_remains_recoverable() {
    let fixture = QuotaFixture::new();
    fixture
        .database
        .quota_refresh_begin(&fixture.request)
        .unwrap();
    fixture.database.connection.lock().unwrap().execute_batch("CREATE TEMP TRIGGER fail_quota_result BEFORE UPDATE OF status ON operations WHEN NEW.status='completed' BEGIN SELECT RAISE(ABORT,'fixture commit failure'); END;").unwrap();
    assert!(
        fixture
            .database
            .quota_refresh_finish(fixture.request.operation_id, Ok(fixture.success()))
            .is_err()
    );
    assert!(
        fixture
            .database
            .quota_refresh_status(fixture.request.operation_id)
            .unwrap()
            .quota
            .is_none()
    );
    assert_eq!(fixture.database.recover_quota_refreshes().unwrap(), 1);
}

#[test]
fn quota_refresh_limits_global_concurrency_to_four_providers() {
    let fixture = QuotaFixture::new();
    fixture
        .database
        .quota_refresh_begin(&fixture.request)
        .unwrap();
    for index in 1..=4 {
        let mut create = create_request(&format!("DeepSeek {index}"));
        create.patch.base_url = "https://api.deepseek.com".into();
        create.patch.auth_type = AuthType::ApiKey;
        let provider = ProviderService::save(&fixture.database, &create).unwrap();
        let request = QuotaRefreshRequest {
            operation_id: Uuid::new_v4(),
            provider_id: provider.provider_id,
            expected_revision: provider.revision,
            confirm: true,
        };
        let accepted = fixture.database.quota_refresh_begin(&request);
        if index < 4 {
            assert!(accepted.unwrap().is_some());
        } else {
            assert!(matches!(
                accepted.err().unwrap().code,
                ErrorCode::OperationInProgress
            ));
        }
    }
}

#[test]
fn quota_credential_changes_or_pending_state_invalidate_results_and_cache() {
    for pending in [false, true] {
        let fixture = QuotaFixture::new();
        fixture
            .database
            .quota_refresh_begin(&fixture.request)
            .unwrap();
        {
            let connection = fixture.database.connection.lock().unwrap();
            if pending {
                connection.execute("INSERT INTO credential_pending_operations(operation_id,owner_kind,owner_id,operation_type,previous_refs_json,target_refs_json,phase,created_at,updated_at) VALUES(?1,'provider',?2,'update','[]','[]','prepared',0,0)",rusqlite::params![fixture.request.operation_id.to_string(),fixture.request.provider_id.to_string()]).unwrap();
            } else {
                connection
                    .execute("DELETE FROM provider_credentials", [])
                    .unwrap();
            }
        }
        assert!(
            fixture
                .database
                .quota_refresh_checkpoint(fixture.request.operation_id)
                .is_err()
        );
        let view = fixture
            .database
            .quota_refresh_finish(fixture.request.operation_id, Ok(fixture.success()))
            .unwrap();
        assert!(matches!(
            view.status.status,
            crate::domain::operation::OperationStatus::Failed
        ));
        assert!(view.quota.unwrap().balance_list.is_empty());
        assert_eq!(
            fixture
                .database
                .quota_get(fixture.request.provider_id)
                .unwrap()
                .status,
            QuotaStatus::Unknown
        );
    }
}

#[test]
fn quota_missing_binding_or_keychain_secret_records_authentication_failure() {
    tauri::async_runtime::block_on(async {
        for missing_binding in [true, false] {
            let fixture = QuotaFixture::new();
            if missing_binding {
                fixture
                    .database
                    .connection
                    .lock()
                    .unwrap()
                    .execute("DELETE FROM provider_credentials", [])
                    .unwrap();
            } else {
                fixture.store.0.lock().unwrap().clear();
            }
            let snapshot = fixture
                .database
                .quota_refresh_begin(&fixture.request)
                .unwrap()
                .unwrap();
            let view = QuotaService::run(
                fixture.database.clone(),
                fixture.store.clone(),
                fixture.request.clone(),
                snapshot,
                QuotaEndpoint::Official,
            )
            .await
            .unwrap();
            assert!(matches!(
                view.status.status,
                crate::domain::operation::OperationStatus::Failed
            ));
            assert_eq!(
                view.quota.unwrap().status,
                QuotaStatus::AuthenticationRequired
            );
        }
    });
}

async fn http_case(
    status: u16,
    mime: &'static str,
    body: String,
    delay: bool,
    cancel: bool,
    reject_success_receipt: bool,
) -> QuotaRefreshView {
    http_case_for_source(
        status,
        mime,
        body,
        delay,
        cancel,
        reject_success_receipt,
        false,
    )
    .await
}

async fn http_case_for_source(
    status: u16,
    mime: &'static str,
    body: String,
    delay: bool,
    cancel: bool,
    reject_success_receipt: bool,
    openrouter: bool,
) -> QuotaRefreshView {
    let fixture = if openrouter {
        QuotaFixture::for_url("https://openrouter.ai/api/v1")
    } else {
        QuotaFixture::new()
    };
    let path = if openrouter {
        "/api/v1/key"
    } else {
        "/user/balance"
    };
    if reject_success_receipt {
        fixture.database.connection.lock().unwrap().execute_batch("CREATE TEMP TRIGGER fail_quota_result BEFORE UPDATE OF status ON operations WHEN NEW.status='completed' BEGIN SELECT RAISE(ABORT,'fixture commit failure'); END;").unwrap();
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let counter = count.clone();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new().route(
                path,
                axum::routing::get(move |headers: axum::http::HeaderMap| {
                    counter.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(headers["authorization"], "Bearer isolated-quota-key");
                    let body = body.clone();
                    async move {
                        if delay {
                            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                        }
                        (
                            axum::http::StatusCode::from_u16(status).unwrap(),
                            [
                                ("content-type", mime),
                                ("location", "http://127.0.0.1:1/credential-trap"),
                            ],
                            body,
                        )
                    }
                }),
            ),
        )
        .await
        .unwrap();
    });
    let snapshot = fixture
        .database
        .quota_refresh_begin(&fixture.request)
        .unwrap()
        .unwrap();
    let run = QuotaService::run(
        fixture.database.clone(),
        fixture.store.clone(),
        fixture.request.clone(),
        snapshot,
        QuotaEndpoint::HttpFixture(format!("http://{address}{path}").parse().unwrap()),
    );
    let cancellation = async {
        if cancel {
            while count.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            fixture
                .database
                .request_operation_cancel(fixture.request.operation_id)
                .unwrap();
        }
    };
    let (view, ()) = tokio::join!(run, cancellation);
    server.abort();
    let view = view.unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 1);
    let json = fixture
        .database
        .connection
        .lock()
        .unwrap()
        .query_row(
            "SELECT cursor_json FROM operations WHERE operation_id=?1",
            [fixture.request.operation_id.to_string()],
            |row| row.get::<_, String>(0),
        )
        .unwrap();
    assert!(!json.contains("isolated-quota-key"));
    assert!(!json.contains("upstream-error-token"));
    assert!(!json.contains("authorization"));
    assert!(
        fixture
            .database
            .quota_refresh_begin(&fixture.request)
            .unwrap()
            .is_none()
    );
    view
}

#[test]
fn quota_real_http_success_records_exact_balances_and_sensitive_headers_never_persist() {
    tauri::async_runtime::block_on(async {
        let view = http_case(
            200,
            "application/json; charset=utf-8",
            BALANCE.into(),
            false,
            false,
            false,
        )
        .await;
        assert_eq!(
            view.quota.unwrap().balance_list[0].total_balance,
            "0.000000000000000001"
        );
        assert!(matches!(
            view.status.status,
            crate::domain::operation::OperationStatus::Completed
        ));
    });
}

#[test]
fn quota_real_http_auth_errors_redirects_invalid_json_mime_and_oversized_bodies_fail_safely() {
    tauri::async_runtime::block_on(async {
        for (status, mime, body, code) in [
            (
                401,
                "text/plain",
                "upstream-error-token".into(),
                ErrorCode::CredentialConflict,
            ),
            (
                403,
                "text/plain",
                "upstream-error-token".into(),
                ErrorCode::CredentialConflict,
            ),
            (
                500,
                "text/plain",
                "upstream-error-token".into(),
                ErrorCode::UpstreamRejected,
            ),
            (
                302,
                "text/plain",
                String::new(),
                ErrorCode::UpstreamRejected,
            ),
            (
                200,
                "text/html",
                BALANCE.into(),
                ErrorCode::UnsupportedFormat,
            ),
            (200, "application/json", "{}".into(), ErrorCode::ParseFailed),
            (
                200,
                "application/json",
                "x".repeat(65537),
                ErrorCode::BodyTooLarge,
            ),
        ] {
            let view = http_case(status, mime, body, false, false, false).await;
            let quota = view.quota.unwrap();
            assert_eq!(
                quota.status,
                if matches!(code, ErrorCode::CredentialConflict) {
                    QuotaStatus::AuthenticationRequired
                } else {
                    QuotaStatus::Unavailable
                }
            );
            assert_eq!(
                serde_json::to_value(quota.error_code).unwrap(),
                serde_json::to_value(Some(code)).unwrap()
            );
            assert!(quota.balance_list.is_empty());
            assert!(matches!(
                view.status.status,
                crate::domain::operation::OperationStatus::Failed
            ));
        }
    });
}

#[test]
fn quota_real_http_cancel_drops_pending_request_and_clears_balance() {
    tauri::async_runtime::block_on(async {
        let view = http_case(200, "application/json", BALANCE.into(), true, true, false).await;
        assert!(matches!(
            view.status.status,
            crate::domain::operation::OperationStatus::Cancelled
        ));
        assert!(view.quota.unwrap().balance_list.is_empty());
    });
}

#[test]
fn quota_recent_task_can_be_reentered_cancelled_and_read_after_reopen() {
    let fixture = QuotaFixture::new();
    assert!(
        QuotaService::latest(&fixture.database, fixture.request.provider_id)
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        QuotaService::latest(&fixture.database, Uuid::nil())
            .err()
            .unwrap()
            .code,
        ErrorCode::InvalidInput
    ));
    fixture
        .database
        .quota_refresh_begin(&fixture.request)
        .unwrap();
    let view = QuotaService::latest(&fixture.database, fixture.request.provider_id)
        .unwrap()
        .unwrap();
    assert_eq!(view.request.operation_id, fixture.request.operation_id);
    assert!(view.quota.is_none());
    fixture
        .database
        .request_operation_cancel(view.request.operation_id)
        .unwrap();
    let cancelled = QuotaService::latest(&fixture.database, fixture.request.provider_id)
        .unwrap()
        .unwrap();
    assert!(cancelled.status.cancel_requested);
    drop(fixture.database);
    let reopened = Database::open(&fixture.root.paths).unwrap();
    reopened.recover_quota_refreshes().unwrap();
    let recovered = QuotaService::latest(&reopened, fixture.request.provider_id)
        .unwrap()
        .unwrap();
    assert_eq!(recovered.request.operation_id, fixture.request.operation_id);
    assert!(matches!(
        recovered.status.status,
        crate::domain::operation::OperationStatus::Cancelled
    ));
}

#[test]
fn quota_clock_rollback_does_not_hide_active_task_or_replace_newer_cache_with_old_result() {
    let fixture = QuotaFixture::new();
    fixture.finish();
    fixture.age(60_001);
    let next = QuotaRefreshRequest {
        operation_id: Uuid::new_v4(),
        ..fixture.request.clone()
    };
    fixture.database.quota_refresh_begin(&next).unwrap();
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE operations SET created_at=0 WHERE operation_id=?1",
            [next.operation_id.to_string()],
        )
        .unwrap();
    let latest = fixture
        .database
        .quota_refresh_latest(next.provider_id)
        .unwrap()
        .unwrap();
    assert_eq!(latest.request.operation_id, next.operation_id);
    let third = QuotaRefreshRequest {
        operation_id: Uuid::new_v4(),
        ..next.clone()
    };
    assert!(matches!(
        fixture
            .database
            .quota_refresh_begin(&third)
            .err()
            .unwrap()
            .code,
        ErrorCode::OperationInProgress
    ));
    let mut quota = fixture.success();
    quota.balance_list[0].total_balance = "2.00".into();
    fixture
        .database
        .quota_refresh_finish(next.operation_id, Ok(quota))
        .unwrap();
    assert_eq!(
        fixture
            .database
            .quota_refresh_latest(next.provider_id)
            .unwrap()
            .unwrap()
            .request
            .operation_id,
        next.operation_id
    );
    assert_eq!(
        fixture
            .database
            .quota_get(next.provider_id)
            .unwrap()
            .balance_list[0]
            .total_balance,
        "2.00"
    );
}

#[test]
fn quota_recent_task_does_not_leak_other_provider_or_mismatched_operation() {
    let fixture = QuotaFixture::new();
    fixture.finish();
    let other = ProviderService::save(&fixture.database, &create_request("其他连接")).unwrap();
    assert!(
        fixture
            .database
            .quota_refresh_latest(other.provider_id)
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        fixture
            .database
            .quota_refresh_latest(Uuid::new_v4())
            .err()
            .unwrap()
            .code,
        ErrorCode::NotFound
    ));
    fixture
        .database
        .connection
        .lock()
        .unwrap()
        .execute(
            "UPDATE operations SET owner_id=?1 WHERE operation_id=?2",
            rusqlite::params![
                other.provider_id.to_string(),
                fixture.request.operation_id.to_string()
            ],
        )
        .unwrap();
    assert!(
        fixture
            .database
            .quota_refresh_latest(other.provider_id)
            .is_err()
    );
}

#[test]
fn quota_real_http_receipt_failure_records_failure_without_repeating_network_query() {
    tauri::async_runtime::block_on(async {
        let view = http_case(200, "application/json", BALANCE.into(), false, false, true).await;
        assert!(matches!(
            view.status.status,
            crate::domain::operation::OperationStatus::Failed
        ));
        let quota = view.quota.unwrap();
        assert!(matches!(
            quota.error_code,
            Some(ErrorCode::DatabaseCommitFailed)
        ));
        assert!(quota.balance_list.is_empty());
    });
}

#[test]
fn quota_receipt_fallback_preserves_existing_terminal_result() {
    tauri::async_runtime::block_on(async {
        let fixture = QuotaFixture::new();
        let mut snapshot = fixture
            .database
            .quota_refresh_begin(&fixture.request)
            .unwrap()
            .unwrap();
        snapshot.binding = None;
        fixture
            .database
            .quota_refresh_finish(fixture.request.operation_id, Ok(fixture.success()))
            .unwrap();
        let original = fixture
            .database
            .operation_status(fixture.request.operation_id)
            .unwrap()
            .revision;
        let view = QuotaService::run(
            fixture.database.clone(),
            fixture.store.clone(),
            fixture.request.clone(),
            snapshot,
            QuotaEndpoint::Official,
        )
        .await
        .unwrap();
        assert!(matches!(
            view.status.status,
            crate::domain::operation::OperationStatus::Completed
        ));
        assert_eq!(view.status.revision, original);
        assert_eq!(
            view.quota.unwrap().balance_list[0].total_balance,
            "0.000000000000000001"
        );
    });
}

#[test]
fn quota_double_receipt_failure_keeps_record_for_startup_recovery() {
    tauri::async_runtime::block_on(async {
        let fixture = QuotaFixture::new();
        let mut snapshot = fixture
            .database
            .quota_refresh_begin(&fixture.request)
            .unwrap()
            .unwrap();
        snapshot.binding = None;
        fixture.database.connection.lock().unwrap().execute_batch("CREATE TEMP TRIGGER fail_quota_all BEFORE UPDATE OF status ON operations BEGIN SELECT RAISE(ABORT,'fixture unavailable'); END;").unwrap();
        assert!(
            QuotaService::run(
                fixture.database.clone(),
                fixture.store.clone(),
                fixture.request.clone(),
                snapshot,
                QuotaEndpoint::Official
            )
            .await
            .is_err()
        );
        let pending = fixture
            .database
            .quota_refresh_status(fixture.request.operation_id)
            .unwrap();
        assert!(matches!(
            pending.status.status,
            crate::domain::operation::OperationStatus::Running
        ));
        assert!(pending.quota.is_none());
        fixture
            .database
            .connection
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_quota_all;")
            .unwrap();
        assert_eq!(fixture.database.recover_quota_refreshes().unwrap(), 1);
        assert!(matches!(
            fixture
                .database
                .quota_refresh_status(fixture.request.operation_id)
                .unwrap()
                .status
                .error_code,
            Some(ErrorCode::RuntimeUnconfirmed)
        ));
    });
}
