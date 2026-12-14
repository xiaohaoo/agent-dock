use super::{AuthType, CommandError, Protocol, ToolId, credential::CredentialRef};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PricingModelSource {
    Request,
    Response,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingConfigView {
    pub tool_id: ToolId,
    pub max_attempts: u32,
    pub first_byte_timeout_seconds: u32,
    pub idle_timeout_seconds: u32,
    pub logical_timeout_seconds: u32,
    pub failover_enabled: bool,
    pub circuit_failure_threshold: u32,
    pub circuit_success_threshold: u32,
    pub circuit_open_seconds: u32,
    pub half_open_max_probes: u32,
    pub pricing_model_source: PricingModelSource,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoutingConfigPatch {
    pub max_attempts: u32,
    pub first_byte_timeout_seconds: u32,
    pub idle_timeout_seconds: u32,
    pub logical_timeout_seconds: u32,
    pub failover_enabled: bool,
    pub circuit_failure_threshold: u32,
    pub circuit_success_threshold: u32,
    pub circuit_open_seconds: u32,
    pub half_open_max_probes: u32,
    pub pricing_model_source: PricingModelSource,
}

impl RoutingConfigPatch {
    pub fn validate(&self) -> Result<(), CommandError> {
        if !(1..=3).contains(&self.max_attempts)
            || !(1..=3600).contains(&self.first_byte_timeout_seconds)
            || !(1..=3600).contains(&self.idle_timeout_seconds)
            || !(1..=86400).contains(&self.logical_timeout_seconds)
            || self.first_byte_timeout_seconds > self.idle_timeout_seconds
            || self.idle_timeout_seconds > self.logical_timeout_seconds
            || !(1..=100).contains(&self.circuit_failure_threshold)
            || !(1..=100).contains(&self.circuit_success_threshold)
            || !(1..=86400).contains(&self.circuit_open_seconds)
            || self.half_open_max_probes != 1
        {
            return Err(CommandError::invalid("路由策略范围或超时顺序无效"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoutingConfigWriteRequest {
    pub operation_id: Uuid,
    pub tool_id: ToolId,
    pub expected_revision: u64,
    pub patch: RoutingConfigPatch,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingQueueMember {
    pub provider: super::ProviderView,
    pub enabled: bool,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingQueueView {
    pub config: RoutingConfigView,
    pub member_list: Vec<RoutingQueueMember>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoutingQueueMemberPatch {
    pub provider_id: Uuid,
    pub expected_provider_revision: u64,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoutingQueueWriteRequest {
    pub operation_id: Uuid,
    pub tool_id: ToolId,
    pub expected_revision: u64,
    pub member_list: Vec<RoutingQueueMemberPatch>,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingAggregationView {
    pub config: RoutingConfigView,
    pub member_list: Vec<RoutingQueueMember>,
    pub default_provider_id: Option<Uuid>,
    pub mode: super::ToolMode,
    pub binding_revision: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoutingAggregationWriteRequest {
    pub operation_id: Uuid,
    pub tool_id: ToolId,
    pub expected_revision: u64,
    pub expected_binding_revision: Option<u64>,
    pub member_list: Vec<RoutingQueueMemberPatch>,
    pub default_provider_id: Option<Uuid>,
    pub confirm: bool,
}

impl RoutingAggregationWriteRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        super::validate_operation_id(self.operation_id, self.expected_revision, self.confirm)?;
        if !matches!(self.tool_id, ToolId::ClaudeCode | ToolId::Codex) {
            return Err(CommandError::new(
                super::ErrorCode::UnsupportedFormat,
                "此工具不支持聚合成员",
            ));
        }
        let mut provider_id_set = std::collections::HashSet::new();
        if self
            .expected_binding_revision
            .is_some_and(|revision| revision > i64::MAX as u64)
            || self.default_provider_id.is_some_and(|id| id.is_nil())
            || self.member_list.len() > 200
            || self.member_list.iter().any(|member| {
                member.provider_id.is_nil()
                    || member.expected_provider_revision > i64::MAX as u64
                    || !provider_id_set.insert(member.provider_id)
            })
        {
            return Err(CommandError::invalid(
                "聚合最多200个唯一成员，Provider及版本必须有效",
            ));
        }
        let has_enabled = self.member_list.iter().any(|member| member.enabled);
        let has_default = self.default_provider_id.is_some_and(|id| {
            self.member_list
                .iter()
                .any(|member| member.provider_id == id && member.enabled)
        });
        if has_enabled != has_default || (!has_enabled && self.default_provider_id.is_some()) {
            return Err(CommandError::invalid(
                "有启用成员时必须选择其中一个作为默认项，无启用成员时默认项须为空",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingModelAliasView {
    pub tool_id: ToolId,
    pub alias: String,
    pub provider_id: Uuid,
    pub model_id: String,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoutingModelAliasSuggestionRequest {
    pub tool_id: ToolId,
    pub provider_id: Uuid,
    pub expected_provider_revision: u64,
    pub model_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingModelAliasSuggestion {
    pub tool_id: ToolId,
    pub provider_id: Uuid,
    pub model_id: String,
    pub alias: String,
    pub is_existing: bool,
}

impl RoutingModelAliasSuggestionRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if !matches!(self.tool_id, ToolId::ClaudeCode | ToolId::Codex) {
            return Err(CommandError::new(
                super::ErrorCode::UnsupportedFormat,
                "此工具不支持模型聚合别名",
            ));
        }
        if self.provider_id.is_nil()
            || self.expected_provider_revision > i64::MAX as u64
            || self.model_id.is_empty()
            || self.model_id.trim() != self.model_id
            || self.model_id.chars().count() > 200
            || self
                .model_id
                .chars()
                .any(|value| value.is_control() || value == '/')
        {
            return Err(CommandError::invalid(
                "候选别名的 Provider、版本或目标模型无效",
            ));
        }
        Ok(())
    }

    pub(crate) fn suggest(
        &self,
        provider_name: &str,
        alias_list: &[RoutingModelAliasView],
        default_model_list: &[String],
    ) -> Result<RoutingModelAliasSuggestion, CommandError> {
        use sha2::{Digest, Sha256};
        self.validate()?;
        let namespace_set: std::collections::HashSet<&str> = alias_list
            .iter()
            .filter(|item| item.tool_id == self.tool_id)
            .map(|item| item.alias.as_str())
            .chain(default_model_list.iter().map(String::as_str))
            .collect();
        let existing = alias_list
            .iter()
            .filter(|item| {
                item.tool_id == self.tool_id
                    && item.provider_id == self.provider_id
                    && item.model_id == self.model_id
            })
            .min_by(|left, right| left.alias.cmp(&right.alias));
        let alias = if let Some(existing) = existing {
            if default_model_list.contains(&existing.alias) {
                return Err(CommandError::new(
                    super::ErrorCode::PathConflict,
                    "已保存别名与默认模型重名，请先解决冲突",
                ));
            }
            existing.alias.clone()
        } else {
            let base = format!(
                "ad-{}-{}",
                model_alias_slug(provider_name, 40, "provider"),
                model_alias_slug(&self.model_id, 90, "model")
            );
            if !namespace_set.contains(base.as_str()) {
                base
            } else {
                // 后缀仅依赖稳定身份，不使用名称、集合顺序或随机数重新分配别名。
                let identity =
                    serde_json::to_vec(&(&self.tool_id, self.provider_id, &self.model_id))
                        .map_err(|_| CommandError::internal("模型别名身份编码失败"))?;
                let hash = format!("{:x}", Sha256::digest(identity));
                [12, 20, 32, 64]
                    .into_iter()
                    .map(|length| format!("{base}-{}", &hash[..length]))
                    .find(|candidate| !namespace_set.contains(candidate.as_str()))
                    .ok_or_else(|| {
                        CommandError::new(
                            super::ErrorCode::PathConflict,
                            "候选别名均已占用，请手动选择其他名称",
                        )
                    })?
            }
        };
        Ok(RoutingModelAliasSuggestion {
            tool_id: self.tool_id.clone(),
            provider_id: self.provider_id,
            model_id: self.model_id.clone(),
            alias,
            is_existing: existing.is_some(),
        })
    }
}

fn model_alias_slug(value: &str, limit: usize, fallback: &str) -> String {
    let mut slug = String::new();
    for character in value.chars() {
        if slug.len() == limit {
            break;
        }
        if character.is_ascii_alphanumeric() {
            slug.push(character.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.truncate(slug.trim_end_matches('-').len());
    if slug.is_empty() {
        fallback.into()
    } else {
        slug
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoutingModelAliasWriteRequest {
    pub operation_id: Uuid,
    pub tool_id: ToolId,
    pub alias: String,
    pub provider_id: Uuid,
    pub model_id: String,
    pub expected_revision: u64,
    pub confirm: bool,
}

impl RoutingModelAliasWriteRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        super::validate_operation_id(self.operation_id, self.expected_revision, self.confirm)?;
        if !matches!(self.tool_id, ToolId::ClaudeCode | ToolId::Codex) {
            return Err(CommandError::new(
                super::ErrorCode::UnsupportedFormat,
                "此工具不支持模型聚合别名",
            ));
        }
        if self.provider_id.is_nil()
            || self.alias.is_empty()
            || self.alias.chars().count() > 200
            || self.alias.chars().any(char::is_control)
            || self.model_id.is_empty()
            || self.model_id.chars().count() > 200
            || self
                .model_id
                .chars()
                .any(|character| character.is_control() || character == '/')
        {
            return Err(CommandError::invalid("模型别名或目标模型无效"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoutingModelAliasDeleteRequest {
    pub operation_id: Uuid,
    pub tool_id: ToolId,
    pub alias: String,
    pub expected_revision: u64,
    pub confirm: bool,
}

impl RoutingModelAliasDeleteRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        super::validate_operation_id(self.operation_id, self.expected_revision, self.confirm)?;
        if !matches!(self.tool_id, ToolId::ClaudeCode | ToolId::Codex) {
            return Err(CommandError::new(
                super::ErrorCode::UnsupportedFormat,
                "此工具不支持模型聚合别名",
            ));
        }
        if self.alias.is_empty()
            || self.alias.chars().count() > 200
            || self.alias.chars().any(char::is_control)
        {
            return Err(CommandError::invalid("模型别名无效"));
        }
        Ok(())
    }
}

impl RoutingQueueWriteRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        super::validate_operation_id(self.operation_id, self.expected_revision, self.confirm)?;
        if !self.tool_id.supports_routing() {
            return Err(CommandError::new(
                super::ErrorCode::UnsupportedFormat,
                "此工具不支持本地路由队列",
            ));
        }
        let mut provider_id_set = std::collections::HashSet::new();
        if self.member_list.len() > 200
            || self.member_list.iter().any(|member| {
                member.provider_id.is_nil()
                    || member.expected_provider_revision > i64::MAX as u64
                    || !provider_id_set.insert(member.provider_id)
            })
        {
            return Err(CommandError::invalid(
                "队列最多 200 项，不能包含重复 Provider 或无效版本",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutingAction {
    Start,
    Stop,
    ResetCircuit,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoutingControlRequest {
    pub operation_id: Uuid,
    pub tool_id: ToolId,
    pub expected_revision: u64,
    pub action: RoutingAction,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderHealthView {
    pub tool_id: ToolId,
    pub provider_id: Uuid,
    pub state: String,
    pub consecutive_failures: u64,
    pub consecutive_successes: u64,
    pub total_requests: u64,
    pub failed_requests: u64,
    pub opened_at: Option<i64>,
    pub last_error: Option<String>,
    pub updated_at: i64,
    pub probe_in_flight: bool,
}

#[derive(Debug, Clone)]
pub struct CircuitPermit {
    pub epoch: u64,
    pub probe_token: Option<Uuid>,
}

#[derive(Debug, Clone)]
pub struct RouteProvider {
    pub provider_id: Uuid,
    pub model_id: String,
    pub protocol: Protocol,
    pub base_url: String,
    pub category: super::ProviderCategory,
    pub auth_type: AuthType,
    pub credential_ref: Option<CredentialRef>,
    pub circuit_permit: CircuitPermit,
    pub is_failover_member: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RequestOutcome {
    Success,
    Failure,
    Unknown,
    Cancelled,
}

impl RequestOutcome {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failure => "failure",
            Self::Unknown => "unknown",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum DispatchState {
    NotDispatched,
    Dispatched,
    Responded,
    Unknown,
}

impl DispatchState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotDispatched => "not_dispatched",
            Self::Dispatched => "dispatched",
            Self::Responded => "responded",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone)]
pub struct RoutingAttemptMetadata {
    pub attempt_number: u32,
    pub dispatch_state: DispatchState,
    pub is_final_attempt: bool,
    pub request_latency_ms: Option<u64>,
    pub request_first_byte_ms: Option<u64>,
    pub request_outcome: Option<RequestOutcome>,
    pub request_error_code: Option<String>,
}

impl RoutingAttemptMetadata {
    pub fn validate(&self) -> Result<(), CommandError> {
        if !(1..=3).contains(&self.attempt_number)
            || self.is_final_attempt != self.request_outcome.is_some()
            || (!self.is_final_attempt
                && (self.request_latency_ms.is_some()
                    || self.request_first_byte_ms.is_some()
                    || self.request_error_code.is_some()))
            || self
                .request_latency_ms
                .is_some_and(|value| value > i64::MAX as u64)
            || self
                .request_first_byte_ms
                .is_some_and(|value| value > i64::MAX as u64)
        {
            return Err(CommandError::invalid("路由尝试与逻辑终态不一致"));
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct RouteCredential {
    pub auth_mode: String,
    pub credential_ref: Option<CredentialRef>,
}
