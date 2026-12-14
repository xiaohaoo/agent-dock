use super::{AuthType, CommandError, Protocol, ProviderCategory, ProviderPatch, ProviderView};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderPresetView {
    pub preset_id: String,
    pub seed_version: u32,
    pub name: String,
    pub name_zh: String,
    pub category: ProviderCategory,
    pub protocol: Protocol,
    pub base_url: String,
    pub auth_type: AuthType,
    pub models: Vec<String>,
    pub note: String,
}

pub(crate) const PRESET_FIELD_LIST: [&str; 7] = [
    "name", "nameZh", "category", "protocol", "baseUrl", "authType", "models",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ProviderPresetSource {
    pub format_version: u32,
    pub preset_id: String,
    pub seed_version: u32,
    pub baseline: ProviderPatch,
    pub user_field_set: BTreeSet<String>,
}

impl ProviderPresetSource {
    pub(crate) fn validate(&self) -> Result<(), CommandError> {
        validate_preset_id(&self.preset_id)?;
        if self.format_version != 1
            || self
                .user_field_set
                .iter()
                .any(|field| !PRESET_FIELD_LIST.contains(&field.as_str()))
        {
            return Err(CommandError::new(
                super::ErrorCode::UnsupportedVersion,
                "Provider 预设来源版本或字段不受支持",
            ));
        }
        self.baseline.validate()
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderPresetFieldChange {
    pub field: String,
    pub current_value: serde_json::Value,
    pub proposed_value: serde_json::Value,
    pub is_user_owned: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderPresetUpdatePreview {
    pub provider_id: Uuid,
    pub provider_revision: u64,
    pub preset_id: String,
    pub current_seed_version: u32,
    pub available_seed_version: u32,
    pub can_update: bool,
    pub preview_hash: String,
    pub field_list: Vec<ProviderPresetFieldChange>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderPresetUpdateRequest {
    pub operation_id: Uuid,
    pub provider_id: Uuid,
    pub expected_revision: u64,
    pub preview_hash: String,
    pub confirm: bool,
}

impl ProviderPresetUpdateRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        super::validate_operation_id(self.operation_id, self.expected_revision, self.confirm)?;
        if self.provider_id.is_nil()
            || self.preview_hash.len() != 64
            || !self
                .preview_hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(CommandError::invalid("预设更新的 Provider 或预览摘要无效"));
        }
        Ok(())
    }
}

impl ProviderPresetView {
    pub(crate) fn patch(&self) -> ProviderPatch {
        ProviderPatch {
            name: self.name.clone(),
            name_zh: Some(self.name_zh.clone()),
            category: self.category.clone(),
            protocol: self.protocol.clone(),
            base_url: self.base_url.clone(),
            auth_type: self.auth_type.clone(),
            models: self.models.clone(),
            enabled: true,
        }
    }
}

pub(crate) fn provider_patch(provider: &ProviderView) -> ProviderPatch {
    ProviderPatch {
        name: provider.name.clone(),
        name_zh: provider.name_zh.clone(),
        category: provider.category.clone(),
        protocol: provider.protocol.clone(),
        base_url: provider.base_url.clone(),
        auth_type: provider.auth_type.clone(),
        models: provider.models.clone(),
        enabled: provider.enabled,
    }
}

pub(crate) fn field_map(
    patch: &ProviderPatch,
) -> Result<serde_json::Map<String, serde_json::Value>, CommandError> {
    let mut value =
        serde_json::to_value(patch).map_err(|_| CommandError::internal("预设字段无法编码"))?;
    // 模型是集合；数据库读取顺序和用户输入顺序不代表用户改动。
    if let Some(model_list) = value
        .get_mut("models")
        .and_then(serde_json::Value::as_array_mut)
    {
        model_list.sort_by(|left, right| left.as_str().cmp(&right.as_str()));
    }
    value
        .as_object()
        .cloned()
        .ok_or_else(|| CommandError::internal("预设字段格式无效"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderPresetApplyRequest {
    pub operation_id: Uuid,
    pub preset_id: String,
    pub confirm: bool,
}

impl ProviderPresetApplyRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4 || !self.confirm {
            return Err(CommandError::invalid(
                "应用 Provider 预设需要 UUID v4 和明确确认",
            ));
        }
        validate_preset_id(&self.preset_id)
    }
}

fn validate_preset_id(preset_id: &str) -> Result<(), CommandError> {
    if preset_id.len() > 64
        || preset_id.is_empty()
        || !preset_id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    {
        return Err(CommandError::invalid("Provider 预设标识无效"));
    }
    Ok(())
}

pub fn provider_presets() -> &'static [ProviderPresetView] {
    static PRESET_LIST: std::sync::OnceLock<Vec<ProviderPresetView>> = std::sync::OnceLock::new();
    PRESET_LIST.get_or_init(|| {
        let mut preset_list = provider_presets_seed_zero().to_vec();
        for preset in &mut preset_list {
            if preset.preset_id == "deepseek" {
                preset.seed_version = 1;
                preset.models = vec!["deepseek-flash".into(), "deepseek-v4-pro".into()];
                preset.note = "非敏感模板；模型目录来源：DeepSeek 官方文档 https://api-docs.deepseek.com/zh-cn/ （2026-10-28）；连接及路由兼容性仍需核实".into();
            }
        }
        preset_list
    })
}

/// 历史普通新增收据依赖完整模板摘要；此基线不可随当前目录更新。
pub(crate) fn provider_presets_seed_zero() -> &'static [ProviderPresetView] {
    static PRESET_LIST: std::sync::OnceLock<Vec<ProviderPresetView>> = std::sync::OnceLock::new();
    PRESET_LIST.get_or_init(|| {
        vec![
            preset(
                "anthropic",
                "Anthropic",
                "Anthropic",
                ProviderCategory::Official,
                Protocol::AnthropicMessages,
                "https://api.anthropic.com/v1",
                AuthType::ApiKey,
                &["claude-3-5-sonnet-latest"],
            ),
            preset(
                "deepseek",
                "DeepSeek",
                "DeepSeek",
                ProviderCategory::Preset,
                Protocol::OpenaiChat,
                "https://api.deepseek.com",
                AuthType::ApiKey,
                &["deepseek-chat", "deepseek-reasoner"],
            ),
            preset(
                "gemini",
                "Google Gemini",
                "Google Gemini",
                ProviderCategory::Official,
                Protocol::GeminiNative,
                "https://generativelanguage.googleapis.com/v1beta",
                AuthType::ApiKey,
                &["gemini-2.0-flash"],
            ),
            preset(
                "ollama",
                "Ollama",
                "Ollama（本地）",
                ProviderCategory::Local,
                Protocol::OpenaiChat,
                "http://127.0.0.1:11434/v1",
                AuthType::None,
                &["llama3.2"],
            ),
            preset(
                "openai",
                "OpenAI",
                "OpenAI",
                ProviderCategory::Official,
                Protocol::OpenaiChat,
                "https://api.openai.com/v1",
                AuthType::ApiKey,
                &["gpt-4o-mini"],
            ),
            preset(
                "openrouter",
                "OpenRouter",
                "OpenRouter",
                ProviderCategory::Preset,
                Protocol::OpenaiChat,
                "https://openrouter.ai/api/v1",
                AuthType::ApiKey,
                &["openai/gpt-4o-mini"],
            ),
        ]
    })
}

fn preset(
    preset_id: &str,
    name: &str,
    name_zh: &str,
    category: ProviderCategory,
    protocol: Protocol,
    base_url: &str,
    auth_type: AuthType,
    models: &[&str],
) -> ProviderPresetView {
    ProviderPresetView {
        preset_id: preset_id.into(),
        seed_version: 0,
        name: name.into(),
        name_zh: name_zh.into(),
        category,
        protocol,
        base_url: base_url.into(),
        auth_type,
        models: models.iter().map(|model| (*model).into()).collect(),
        note: "仅提供非敏感模板；版本、模型和路由兼容性需由用户确认".into(),
    }
}
