use crate::{
    domain::{
        CommandError, ErrorCode, OperationAccepted, ProviderCategory, ProviderView,
        credential::CredentialBinding, quota::*, strict_json::StrictJSON, unix_millis,
    },
    platform::credential::CredentialStore,
    repository::{Database, quota_repository::QuotaSnapshot},
};
use futures_util::StreamExt;
use reqwest::{
    Url,
    header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue},
};
use serde::Deserialize;
use std::{sync::Arc, time::Duration};
use uuid::Uuid;

mod openrouter;
pub(crate) use openrouter::decode_openrouter_key;

pub(crate) enum QuotaEndpoint {
    Official,
    #[cfg(test)]
    HttpFixture(Url),
}

pub(crate) struct QuotaService;

impl QuotaService {
    pub(crate) fn get(database: &Database, provider_id: Uuid) -> Result<QuotaView, CommandError> {
        if provider_id.get_version_num() != 4 {
            return Err(CommandError::invalid("余额查询需要有效的 Provider 身份"));
        }
        database.quota_get(provider_id)
    }

    pub(crate) fn status(
        database: &Database,
        operation_id: Uuid,
    ) -> Result<QuotaRefreshView, CommandError> {
        if operation_id.get_version_num() != 4 {
            return Err(CommandError::invalid("余额状态查询需要有效的操作身份"));
        }
        database.quota_refresh_status(operation_id)
    }

    pub(crate) fn start(
        database: Arc<Database>,
        store: Arc<dyn CredentialStore>,
        request: QuotaRefreshRequest,
    ) -> Result<OperationAccepted, CommandError> {
        let _guard = database
            .credential_write_lock
            .try_lock()
            .map_err(|_| CommandError::new(ErrorCode::LockBusy, "凭据正在变更，请稍后刷新"))?;
        if let Some(snapshot) = database.quota_refresh_begin(&request)? {
            let worker_database = database.clone();
            let worker_request = request.clone();
            tauri::async_runtime::spawn(async move {
                let _ = Self::run(
                    worker_database,
                    store,
                    worker_request,
                    snapshot,
                    QuotaEndpoint::Official,
                )
                .await;
            });
        }
        let status = serde_json::to_value(database.operation_status(request.operation_id)?.status)
            .map_err(|_| CommandError::internal("余额状态编码失败"))?;
        Ok(OperationAccepted {
            operation_id: request.operation_id,
            status: status
                .as_str()
                .ok_or_else(|| CommandError::internal("余额状态无效"))?
                .into(),
        })
    }

    pub(crate) fn latest(
        database: &Database,
        provider_id: Uuid,
    ) -> Result<Option<QuotaRefreshView>, CommandError> {
        if provider_id.get_version_num() != 4 {
            return Err(CommandError::invalid(
                "余额任务查询需要有效的 Provider 身份",
            ));
        }
        database.quota_refresh_latest(provider_id)
    }

    pub(crate) async fn run(
        database: Arc<Database>,
        store: Arc<dyn CredentialStore>,
        request: QuotaRefreshRequest,
        snapshot: QuotaSnapshot,
        endpoint: QuotaEndpoint,
    ) -> Result<QuotaRefreshView, CommandError> {
        let work = async {
            let Some(binding) = snapshot.binding else {
                return Err(CommandError::new(
                    ErrorCode::CredentialConflict,
                    "尚未设置余额查询 API Key",
                ));
            };
            let secret = Self::secret(store, binding).await?;
            let official_url = Url::parse(snapshot.source.url())
                .map_err(|_| CommandError::internal("余额数据源地址无效"))?;
            let (url, client) = match endpoint {
                QuotaEndpoint::Official => {
                    let client = super::provider_http::client_for(
                        &official_url,
                        &ProviderCategory::Official,
                        false,
                        Duration::from_secs(15),
                    )
                    .await?;
                    (official_url, client)
                }
                #[cfg(test)]
                QuotaEndpoint::HttpFixture(url) => {
                    if url.scheme() != "http"
                        || url.host_str() != Some("127.0.0.1")
                        || url.path() != official_url.path()
                    {
                        return Err(CommandError::invalid("隔离测试仅允许固定回环余额路径"));
                    }
                    let client = reqwest::Client::builder()
                        .no_proxy()
                        .retry(reqwest::retry::never())
                        .redirect(reqwest::redirect::Policy::none())
                        .build()
                        .map_err(|_| CommandError::internal("测试客户端初始化失败"))?;
                    (url, client)
                }
            };
            database.quota_refresh_checkpoint(request.operation_id)?;
            let response = client
                .get(url)
                .header(AUTHORIZATION, secret)
                .send()
                .await
                .map_err(|error| {
                    CommandError::new(
                        if error.is_timeout() {
                            ErrorCode::UpstreamTimeout
                        } else {
                            ErrorCode::UpstreamUnavailable
                        },
                        "余额数据源连接失败",
                    )
                })?;
            let provider = database.get_provider(request.provider_id)?;
            if matches!(response.status().as_u16(), 401 | 403) {
                return Err(CommandError::new(
                    ErrorCode::CredentialConflict,
                    "余额数据源拒绝认证",
                ));
            }
            if response.status() != reqwest::StatusCode::OK {
                return Err(CommandError::new(
                    ErrorCode::UpstreamRejected,
                    "余额数据源暂不可查询",
                ));
            }
            if !response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.split(';').next())
                .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"))
            {
                return Err(CommandError::new(
                    ErrorCode::UnsupportedFormat,
                    "余额响应不是 JSON",
                ));
            }
            if response
                .content_length()
                .is_some_and(|size| size > 64 * 1024)
            {
                return Err(CommandError::new(
                    ErrorCode::BodyTooLarge,
                    "余额响应超过 64 KiB",
                ));
            }
            let mut byte_array = Vec::new();
            let mut stream = response.bytes_stream();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|_| {
                    CommandError::new(ErrorCode::UpstreamUnavailable, "余额响应读取失败")
                })?;
                if byte_array.len().saturating_add(chunk.len()) > 64 * 1024 {
                    return Err(CommandError::new(
                        ErrorCode::BodyTooLarge,
                        "余额响应超过 64 KiB",
                    ));
                }
                byte_array.extend_from_slice(&chunk);
            }
            match snapshot.source {
                QuotaSource::DeepseekBalance => decode_deepseek_balance(&provider, &byte_array),
                QuotaSource::OpenrouterKey => decode_openrouter_key(&provider, &byte_array),
            }
        };
        let cancellation = async {
            loop {
                let check_database = database.clone();
                let id = request.operation_id;
                match tokio::task::spawn_blocking(move || {
                    check_database.quota_refresh_checkpoint(id)
                })
                .await
                {
                    Ok(Ok(())) => (),
                    Ok(Err(error)) => return error,
                    Err(_) => return CommandError::internal("余额状态核对中断"),
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        let result = tokio::select! {
            result=tokio::time::timeout(Duration::from_secs(15),work)=>match result { Ok(result)=>result, Err(_)=>Err(CommandError::new(ErrorCode::UpstreamTimeout,"余额刷新超过时间预算")) },
            error=cancellation=>Err(error),
        };
        let id = request.operation_id;
        tokio::task::spawn_blocking(move || {
            match database.quota_refresh_finish(id, result.map_err(|error| error.code)) {
                Ok(view) => Ok(view),
                Err(error) => {
                    let Ok(persisted) = database.quota_refresh_status(id) else {
                        return Err(error);
                    };
                    if matches!(
                        persisted.status.status,
                        crate::domain::operation::OperationStatus::Running
                            | crate::domain::operation::OperationStatus::CancelRequested
                    ) {
                        // 只补记本地收据失败；已经发出的余额查询不会再次发送。
                        database.quota_refresh_finish(id, Err(ErrorCode::DatabaseCommitFailed))
                    } else {
                        Ok(persisted)
                    }
                }
            }
        })
        .await
        .map_err(|_| CommandError::internal("余额结果保存任务中断"))?
    }

    async fn secret(
        store: Arc<dyn CredentialStore>,
        binding: CredentialBinding,
    ) -> Result<HeaderValue, CommandError> {
        let secret = tokio::task::spawn_blocking(move || store.get(&binding.reference))
            .await
            .map_err(|_| CommandError::new(ErrorCode::KeychainUnavailable, "余额凭据读取中断"))??
            .ok_or_else(|| {
                CommandError::new(ErrorCode::CredentialConflict, "余额 API Key 不可用")
            })?;
        let token = std::str::from_utf8(secret.bytes())
            .ok()
            .filter(|token| !token.is_empty() && token.len() <= 8192)
            .ok_or_else(|| {
                CommandError::new(ErrorCode::KeychainUnavailable, "余额 API Key 格式无效")
            })?;
        let mut header = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| {
            CommandError::new(
                ErrorCode::KeychainUnavailable,
                "余额 API Key 不能构成认证头",
            )
        })?;
        header.set_sensitive(true);
        Ok(header)
    }
}

#[derive(Deserialize)]
struct DeepseekBalanceResponse {
    is_available: bool,
    balance_infos: Vec<DeepseekBalance>,
}
#[derive(Deserialize)]
struct DeepseekBalance {
    currency: String,
    total_balance: String,
    granted_balance: String,
    topped_up_balance: String,
}

pub(crate) fn decode_deepseek_balance(
    provider: &ProviderView,
    bytes: &[u8],
) -> Result<QuotaView, CommandError> {
    let invalid = || CommandError::new(ErrorCode::ParseFailed, "余额响应字段或金额格式不受支持");
    let StrictJSON(json) = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    let response: DeepseekBalanceResponse = serde_json::from_value(json).map_err(|_| invalid())?;
    if response.balance_infos.len() > 2 {
        return Err(invalid());
    }
    let mut quota = QuotaView::unknown(provider);
    quota.collected_at = Some(unix_millis()?);
    quota.is_balance_sufficient = Some(response.is_available);
    for balance in response.balance_infos {
        if !matches!(balance.currency.as_str(), "CNY" | "USD")
            || quota
                .balance_list
                .iter()
                .any(|known| known.currency == balance.currency)
            || [
                &balance.total_balance,
                &balance.granted_balance,
                &balance.topped_up_balance,
            ]
            .iter()
            .any(|amount| !decimal_amount(amount))
        {
            return Err(invalid());
        }
        quota.balance_list.push(QuotaBalance {
            currency: balance.currency,
            total_balance: balance.total_balance,
            granted_balance: balance.granted_balance,
            topped_up_balance: balance.topped_up_balance,
        });
    }
    if !quota.balance_list.is_empty() {
        quota.status = QuotaStatus::Available;
        quota.remaining = Some(
            quota
                .balance_list
                .iter()
                .map(|balance| format!("{} {}", balance.currency, balance.total_balance))
                .collect::<Vec<_>>()
                .join(" · "),
        );
    }
    Ok(quota)
}

fn decimal_amount(amount: &str) -> bool {
    let unsigned = amount.strip_prefix('-').unwrap_or(amount);
    let (whole, fraction) = unsigned
        .split_once('.')
        .map_or((unsigned, None), |(whole, fraction)| {
            (whole, Some(fraction))
        });
    !whole.is_empty()
        && whole.len() <= 32
        && whole.bytes().all(|byte| byte.is_ascii_digit())
        && fraction.is_none_or(|fraction| {
            !fraction.is_empty()
                && fraction.len() <= 18
                && fraction.bytes().all(|byte| byte.is_ascii_digit())
        })
}
