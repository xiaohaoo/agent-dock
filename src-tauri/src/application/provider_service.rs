use super::export_safety_service::ExportSafetyService;
use crate::{
    domain::{credential::*, *},
    platform::credential::CredentialStore,
    repository::Database,
};
use reqwest::header::{HeaderName, HeaderValue};
use std::collections::HashSet;
use std::time::Instant;
pub struct ProviderService;

impl ProviderService {
    pub fn presets(query: Option<&str>) -> Result<Vec<preset::ProviderPresetView>, CommandError> {
        if query.is_some_and(|value| value.chars().count() > 200) {
            return Err(CommandError::invalid("预设搜索最多 200 个字符"));
        }
        let normalized_query = query.unwrap_or_default().to_lowercase();
        Ok(preset::provider_presets()
            .iter()
            .filter(|item| {
                normalized_query.is_empty()
                    || [
                        item.preset_id.as_str(),
                        item.name.as_str(),
                        item.name_zh.as_str(),
                        item.base_url.as_str(),
                    ]
                    .iter()
                    .any(|value| value.to_lowercase().contains(&normalized_query))
            })
            .cloned()
            .collect())
    }

    pub fn apply_preset(
        database: &Database,
        request: &preset::ProviderPresetApplyRequest,
    ) -> Result<ProviderView, CommandError> {
        request.validate()?;
        let item = preset::provider_presets()
            .iter()
            .find(|item| item.preset_id == request.preset_id)
            .ok_or_else(|| CommandError::not_found("Provider 预设不存在"))?;
        item.patch().validate()?;
        database.apply_provider_preset(request, item)
    }

    pub fn preset_update_preview(
        database: &Database,
        provider_id: uuid::Uuid,
    ) -> Result<Option<preset::ProviderPresetUpdatePreview>, CommandError> {
        if provider_id.is_nil() {
            return Err(CommandError::invalid("Provider ID 无效"));
        }
        database.provider_preset_preview(provider_id, preset::provider_presets())
    }

    pub fn update_preset(
        database: &Database,
        request: &preset::ProviderPresetUpdateRequest,
    ) -> Result<ProviderView, CommandError> {
        request.validate()?;
        database.update_provider_preset(request, preset::provider_presets())
    }

    pub fn get(database: &Database, provider_id: uuid::Uuid) -> Result<ProviderView, CommandError> {
        database.get_provider(provider_id)
    }
    pub fn list(
        database: &Database,
        query: Option<&str>,
        cursor: Option<&str>,
        limit: u32,
    ) -> Result<Page<ProviderView>, CommandError> {
        database.list_providers(query, cursor, limit)
    }
    pub fn export(
        database: &Database,
        store: &dyn CredentialStore,
    ) -> Result<ProviderExport, CommandError> {
        ExportSafetyService::json(database, store, || {
            let mut cursor = None;
            let mut item_list = Vec::new();
            loop {
                let page = database.list_providers(None, cursor.as_deref(), 200)?;
                item_list.extend(page.items);
                if item_list.len() > 10_000 {
                    return Err(CommandError::invalid("Provider 数量超过导出上限"));
                }
                cursor = page.next_cursor;
                if cursor.is_none() {
                    break;
                }
            }
            Ok(ProviderExport {
                format: "agent-dock-provider-snapshot".into(),
                version: 1,
                providers: item_list
                    .into_iter()
                    .map(|item| ProviderExportItem {
                        name: item.name,
                        name_zh: item.name_zh,
                        category: item.category,
                        protocol: item.protocol,
                        base_url: item.base_url,
                        auth_type: item.auth_type,
                        models: item.models,
                        enabled: item.enabled,
                    })
                    .collect(),
            })
        })
    }

    pub fn import(
        database: &Database,
        request: &ProviderImportRequest,
    ) -> Result<ProviderImportResult, CommandError> {
        let patch_list = Self::prepare_import(request)?;
        database.import_providers(request.operation_id, &patch_list)
    }

    pub(crate) fn prepare_import(
        request: &ProviderImportRequest,
    ) -> Result<Vec<ProviderPatch>, CommandError> {
        validate_operation_id(request.operation_id, 0, request.confirm)?;
        if request.snapshot.format != "agent-dock-provider-snapshot"
            || request.snapshot.version != 1
        {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "Provider 快照格式或版本不受支持",
            ));
        }
        if request.snapshot.providers.len() > 200 {
            return Err(CommandError::invalid("一次最多导入 200 个 Provider"));
        }
        let mut patch_list = Vec::with_capacity(request.snapshot.providers.len());
        for item in &request.snapshot.providers {
            let patch = ProviderPatch {
                name: item.name.clone(),
                name_zh: item.name_zh.clone(),
                category: item.category.clone(),
                protocol: item.protocol.clone(),
                base_url: item.base_url.clone(),
                auth_type: item.auth_type.clone(),
                models: item.models.clone(),
                enabled: item.enabled,
            };
            patch.validate()?;
            patch_list.push(patch);
        }
        Ok(patch_list)
    }
    pub fn save(
        database: &Database,
        request: &ProviderWriteRequest,
    ) -> Result<ProviderView, CommandError> {
        validate_operation_id(
            request.operation_id,
            request.expected_revision,
            request.confirm,
        )?;
        if request.provider_id.is_none() && request.expected_revision != 0 {
            return Err(CommandError::invalid("新增 Provider 的 revision 必须为 0"));
        }
        if request.provider_id.is_some_and(|id| id.is_nil()) {
            return Err(CommandError::invalid("Provider ID 无效"));
        }
        if !request.credential_changes.is_empty() {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "凭据变更需要独立密钥链操作流程",
            ));
        }
        let patch = &request.patch;
        patch.validate()?;
        database.save_provider(request)
    }
    pub fn delete(
        database: &Database,
        store: &dyn CredentialStore,
        request: &ProviderDeleteRequest,
    ) -> Result<(), CommandError> {
        super::credential_service::CredentialService::delete_provider(database, store, request)
    }
    pub fn reorder(
        database: &Database,
        request: &ProviderReorderRequest,
    ) -> Result<Vec<ProviderView>, CommandError> {
        validate_operation_id(request.operation_id, 0, request.confirm)?;
        let mut id_set = HashSet::new();
        if request.item_list.is_empty()
            || request.item_list.len() > 10000
            || request.item_list.iter().any(|item| {
                item.provider_id.is_nil()
                    || item.expected_revision > i64::MAX as u64
                    || !id_set.insert(item.provider_id)
            })
        {
            return Err(CommandError::invalid(
                "排序列表不能为空或包含重复 ID、无效版本",
            ));
        }
        database.reorder_providers(request)
    }

    pub async fn test_connection(
        database: &Database,
        store: &dyn CredentialStore,
        request: &ConnectionTestRequest,
    ) -> Result<ConnectionTestResult, CommandError> {
        request.validate()?;
        let provider = database.get_provider(request.provider_id)?;
        if provider.revision != request.expected_revision {
            return Err(CommandError::conflict("Provider 已变化，请重新加载后测试"));
        }
        if request.credential_operation_id.is_none()
            && database.credential_pending(provider.provider_id)?
        {
            return Err(CommandError::new(
                ErrorCode::RecoveryRequired,
                "Provider 有待恢复凭据，请先恢复或明确选择待测试操作",
            ));
        }
        let allow_local_provider = database.settings()?.allow_local_provider;
        let target = crate::domain::provider_network::parse_url(&provider.base_url)?;
        let client = super::provider_http::client_for(
            &target,
            &provider.category,
            allow_local_provider,
            std::time::Duration::from_secs(u64::from(request.timeout_seconds)),
        )
        .await?;
        let binding_list = if let Some(operation_id) = request.credential_operation_id {
            let Some((plan, phase, abort_required)) =
                database.credential_pending_plan(operation_id)?
            else {
                return Err(CommandError::not_found("凭据操作不存在"));
            };
            if plan.provider_id != request.provider_id {
                return Err(CommandError::conflict("凭据操作不属于当前 Provider"));
            }
            if abort_required || !matches!(phase.as_str(), "secrets_staged" | "database_committed")
            {
                return Err(CommandError::new(
                    ErrorCode::OperationInProgress,
                    "凭据尚未进入可测试阶段",
                ));
            }
            plan.target_ref_list
        } else {
            database.credential_refs(request.provider_id)?
        };
        let credential_binding =
            select_test_credential(&provider, request.credential_slot.as_deref(), &binding_list)?;
        if database.get_provider(provider.provider_id)?.revision != request.expected_revision {
            return Err(CommandError::conflict(
                "Provider 在连接准备期间变化，请重新加载",
            ));
        }
        let mut client_request = client.get(target);
        if let Some(binding) = credential_binding {
            let secret = match store.get(&binding.reference)? {
                Some(secret) => secret,
                None => {
                    return Ok(ConnectionTestResult {
                        provider_id: provider.provider_id,
                        revision: provider.revision,
                        status: "failed".into(),
                        status_code: None,
                        latency_ms: None,
                        error_code: Some("credential_missing".into()),
                    });
                }
            };
            let header_name = test_header_name(&provider, binding);
            let header_name = HeaderName::from_bytes(header_name.as_bytes())
                .map_err(|_| CommandError::invalid("连接测试认证 Header 无效"))?;
            let header_value = test_header_value(&provider, binding, secret.bytes())
                .map_err(|_| CommandError::invalid("连接测试凭据不是有效 Header 值"))?;
            client_request = client_request.header(header_name, header_value);
        }
        if database.get_provider(provider.provider_id)?.revision != request.expected_revision
            || database.settings()?.allow_local_provider != allow_local_provider
        {
            return Err(CommandError::conflict(
                "Provider 或网络许可在准备期间变化，请重新加载",
            ));
        }
        if request.credential_operation_id.is_none()
            && database.credential_pending(provider.provider_id)?
        {
            return Err(CommandError::new(
                ErrorCode::RecoveryRequired,
                "Provider 凭据在准备期间进入恢复状态",
            ));
        }
        let started_at = Instant::now();
        let response = client_request.send().await;
        let latency_ms = u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        match response {
            Ok(response) => Ok(ConnectionTestResult {
                provider_id: provider.provider_id,
                revision: provider.revision,
                status: "reachable".into(),
                status_code: Some(response.status().as_u16()),
                latency_ms: Some(latency_ms),
                error_code: None,
            }),
            Err(error) => Ok(ConnectionTestResult {
                provider_id: provider.provider_id,
                revision: provider.revision,
                status: "failed".into(),
                status_code: None,
                latency_ms: Some(latency_ms),
                error_code: Some(
                    if error.is_timeout() {
                        "upstream_timeout"
                    } else {
                        "upstream_unavailable"
                    }
                    .into(),
                ),
            }),
        }
    }
}

fn select_test_credential<'a>(
    provider: &ProviderView,
    requested_slot: Option<&str>,
    binding_list: &'a [CredentialBinding],
) -> Result<Option<&'a CredentialBinding>, CommandError> {
    let (kind, expected_slot) = match provider.auth_type {
        AuthType::ApiKey => (CredentialKind::ApiKey, ""),
        AuthType::OAuth => (CredentialKind::OauthAccessToken, ""),
        AuthType::CustomHeader => (CredentialKind::CustomHeader, requested_slot.unwrap_or("")),
        AuthType::None => {
            if requested_slot.is_some() {
                return Err(CommandError::invalid("无认证 Provider 不能指定凭据槽位"));
            }
            return Ok(None);
        }
    };
    if provider.auth_type == AuthType::CustomHeader && expected_slot.is_empty() {
        return Err(CommandError::invalid(
            "自定义 Header Provider 必须指定凭据槽位",
        ));
    }
    binding_list
        .iter()
        .find(|binding| binding.kind == kind && binding.slot == expected_slot)
        .map(Some)
        .ok_or_else(|| CommandError::new(ErrorCode::CredentialConflict, "未找到可用的凭据引用"))
}

fn test_header_name(provider: &ProviderView, binding: &CredentialBinding) -> String {
    if binding.kind == CredentialKind::CustomHeader {
        return binding.slot.clone();
    }
    match provider.protocol {
        Protocol::AnthropicMessages => "x-api-key".into(),
        Protocol::GeminiNative => "x-goog-api-key".into(),
        Protocol::OpenaiChat | Protocol::OpenaiResponses => "authorization".into(),
    }
}

fn test_header_value(
    provider: &ProviderView,
    binding: &CredentialBinding,
    secret: &[u8],
) -> Result<HeaderValue, reqwest::header::InvalidHeaderValue> {
    if binding.kind == CredentialKind::OauthAccessToken
        || (binding.kind == CredentialKind::ApiKey
            && matches!(
                provider.protocol,
                Protocol::OpenaiChat | Protocol::OpenaiResponses
            ))
    {
        let mut value = b"Bearer ".to_vec();
        value.extend_from_slice(secret);
        HeaderValue::from_bytes(&value)
    } else {
        HeaderValue::from_bytes(secret)
    }
}
