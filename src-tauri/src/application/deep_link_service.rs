use crate::{
    domain::{
        CommandError, ErrorCode, ProviderExport, deep_link::*, mcp::McpExport, prompt::PromptExport,
    },
    repository::Database,
};
use uuid::Uuid;

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeepLinkPreview {
    pub operation_id: Uuid,
    pub action: String,
    pub kind: Option<String>,
    pub nonce: Option<String>,
    pub expires_at: Option<i64>,
    pub payload_hash: Option<String>,
    pub affected_count: usize,
    pub resource: Option<String>,
    pub resource_id: Option<String>,
}

pub struct DeepLinkService;
impl DeepLinkService {
    pub fn preview(
        database: &Database,
        store: &dyn crate::platform::credential::CredentialStore,
        url: &str,
    ) -> Result<DeepLinkPreview, CommandError> {
        let parsed = ParsedDeepLink::parse(url)?;
        match &parsed.action {
            DeepLinkAction::Open { resource, id } => Ok(DeepLinkPreview {
                operation_id: Uuid::nil(),
                action: "open".into(),
                kind: None,
                nonce: None,
                expires_at: None,
                payload_hash: None,
                affected_count: 1,
                resource: Some(resource.clone()),
                resource_id: Some(id.clone()),
            }),
            DeepLinkAction::Import(kind) => {
                let operation_id = Uuid::new_v4();
                let affected_count = match kind {
                    DeepLinkKind::Provider => {
                        serde_json::from_value::<ProviderExport>(parsed.payload.clone())
                            .map(|s| s.providers.len())
                    }
                    DeepLinkKind::Mcp => {
                        serde_json::from_value::<McpExport>(parsed.payload.clone())
                            .map(|s| s.mcp_list.len())
                    }
                    DeepLinkKind::Prompt => {
                        serde_json::from_value::<PromptExport>(parsed.payload.clone())
                            .map(|s| s.prompt_list.len())
                    }
                }
                .map_err(|_| {
                    CommandError::new(ErrorCode::UnsupportedFormat, "深度链接载荷与类型不匹配")
                })?;
                super::export_safety_service::ExportSafetyService::write_json(
                    database,
                    store,
                    &serde_json::json!({"nonce": parsed.nonce, "payload": parsed.payload}),
                    |transaction, _guard| {
                        Database::reserve_deep_link_nonce_in_transaction(
                            transaction,
                            operation_id,
                            &parsed.nonce,
                            match kind {
                                DeepLinkKind::Provider => "provider",
                                DeepLinkKind::Mcp => "mcp",
                                DeepLinkKind::Prompt => "prompt",
                            },
                            &parsed.payload_hash,
                            parsed.expires_at,
                        )?;
                        Ok(DeepLinkPreview {
                            operation_id,
                            action: "import".into(),
                            kind: Some(
                                match kind {
                                    DeepLinkKind::Provider => "provider",
                                    DeepLinkKind::Mcp => "mcp",
                                    DeepLinkKind::Prompt => "prompt",
                                }
                                .into(),
                            ),
                            nonce: Some(parsed.nonce),
                            expires_at: Some(parsed.expires_at),
                            payload_hash: Some(parsed.payload_hash),
                            affected_count,
                            resource: None,
                            resource_id: None,
                        })
                    },
                )
            }
        }
    }
    pub fn import(
        database: &Database,
        store: &dyn crate::platform::credential::CredentialStore,
        operation_id: Uuid,
        url: &str,
        confirm: bool,
    ) -> Result<serde_json::Value, CommandError> {
        if !confirm {
            return Err(CommandError::invalid("深度链接导入需要明确确认"));
        }
        let parsed = ParsedDeepLink::parse(url)?;
        let DeepLinkAction::Import(kind) = parsed.action else {
            return Err(CommandError::invalid("open 深度链接不能执行导入"));
        };
        let Some((stored_nonce, stored_kind, stored_hash, status)) =
            database.deep_link_operation(operation_id)?
        else {
            return Err(CommandError::not_found("深度链接预览操作不存在"));
        };
        let kind_name = match kind {
            DeepLinkKind::Provider => "provider",
            DeepLinkKind::Mcp => "mcp",
            DeepLinkKind::Prompt => "prompt",
        };
        if stored_nonce != parsed.nonce
            || stored_kind != kind_name
            || stored_hash != parsed.payload_hash
        {
            return Err(CommandError::conflict("深度链接载荷已变化"));
        }
        if status == "completed" {
            return Ok(serde_json::json!({"operationId": operation_id, "status":"completed"}));
        }
        let result = match kind {
            DeepLinkKind::Provider => serde_json::to_value(
                crate::application::provider_service::ProviderService::import(
                    database,
                    &crate::domain::ProviderImportRequest {
                        operation_id: Uuid::new_v4(),
                        snapshot: serde_json::from_value(parsed.payload).map_err(|_| {
                            CommandError::new(ErrorCode::UnsupportedFormat, "Provider 载荷无效")
                        })?,
                        confirm: true,
                    },
                )?,
            )
            .map_err(|_| CommandError::internal("导入结果编码失败"))?,
            DeepLinkKind::Mcp => {
                serde_json::to_value(crate::application::mcp_service::McpService::import(
                    database,
                    store,
                    &crate::domain::mcp::McpImportRequest {
                        operation_id: Uuid::new_v4(),
                        snapshot: serde_json::from_value(parsed.payload).map_err(|_| {
                            CommandError::new(ErrorCode::UnsupportedFormat, "MCP 载荷无效")
                        })?,
                        confirm: true,
                    },
                )?)
                .map_err(|_| CommandError::internal("导入结果编码失败"))?
            }
            DeepLinkKind::Prompt => {
                serde_json::to_value(crate::application::prompt_service::PromptService::import(
                    database,
                    store,
                    &crate::domain::prompt::PromptImportRequest {
                        operation_id: Uuid::new_v4(),
                        snapshot: serde_json::from_value(parsed.payload).map_err(|_| {
                            CommandError::new(ErrorCode::UnsupportedFormat, "Prompt 载荷无效")
                        })?,
                        confirm: true,
                    },
                )?)
                .map_err(|_| CommandError::internal("导入结果编码失败"))?
            }
        };
        database.complete_deep_link_nonce(operation_id)?;
        Ok(result)
    }
}
