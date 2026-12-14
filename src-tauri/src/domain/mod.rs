pub mod account;
pub mod backup;
pub mod billing;
pub mod cli;
pub(crate) mod cli_activation;
pub(crate) mod cli_artifact;
pub(crate) mod cli_batch;
pub(crate) mod cli_install;
pub mod cli_managed;
pub mod credential;
pub mod deep_link;
pub(crate) mod export_safety;
pub mod hermes;
pub(crate) mod incoming_cleanup;
pub mod mcp;
pub mod operation;
pub(crate) mod portable_commit;
pub(crate) mod portable_execution;
pub(crate) mod portable_export;
pub(crate) mod portable_import;
pub mod portable_preview;
pub(crate) mod portable_resource_backup;
pub(crate) mod portable_resource_publish;
pub(crate) mod portable_resource_stage;
pub(crate) mod portable_snapshot;
pub mod preset;
pub mod pricing;
pub mod pricing_import;
pub mod project;
pub mod prompt;
pub(crate) mod prompt_sync;
pub(crate) mod provider_network;
pub mod provider_probe;
pub mod provider_qualification;
pub mod provider_switch;
pub mod quota;
pub(crate) mod remote_archive_cleanup;
pub(crate) mod remote_index;
pub mod route_token;
pub mod routing;
pub mod routing_log;
pub(crate) mod routing_takeover;
pub mod s3_probe;
pub mod session;
pub(crate) mod session_time;
pub mod settings;
pub mod skill;
pub mod skill_sync;
pub mod snapshot;
pub(crate) mod snapshot_read;
pub(crate) mod strict_json;
pub mod sync;
pub(crate) mod sync_archive;
pub(crate) mod sync_execution;
pub mod sync_target;
pub mod usage;
pub mod webdav_probe;
pub(crate) mod webdav_snapshot;
pub(crate) mod webdav_upload;
pub mod wsl;

use serde::{
    Deserialize, Serialize,
    ser::{SerializeStruct, Serializer},
};
use serde_json::{Map, Value};
use uuid::Uuid;

pub type EntityId = Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolId {
    ClaudeCode,
    ClaudeDesktop,
    Codex,
    GeminiCli,
    GrokBuild,
    OpenCode,
    OpenClaw,
    Hermes,
    Pi,
    #[serde(rename = "minimax_code")]
    MiniMaxCode,
}

impl ToolId {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude_code",
            Self::ClaudeDesktop => "claude_desktop",
            Self::Codex => "codex",
            Self::GeminiCli => "gemini_cli",
            Self::GrokBuild => "grok_build",
            Self::OpenCode => "open_code",
            Self::OpenClaw => "open_claw",
            Self::Hermes => "hermes",
            Self::Pi => "pi",
            Self::MiniMaxCode => "minimax_code",
        }
    }

    pub fn supports_routing(&self) -> bool {
        matches!(
            self,
            Self::ClaudeCode | Self::Codex | Self::GeminiCli | Self::GrokBuild
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderCategory {
    Official,
    Custom,
    Local,
    Preset,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthType {
    ApiKey,
    #[serde(rename = "oauth")]
    OAuth,
    CustomHeader,
    None,
}

/// 官方 OAuth/订阅账号的路由兼容性必须单独核实，默认禁止进入本地路由。
pub fn is_official_subscription(category: &ProviderCategory, auth_type: AuthType) -> bool {
    matches!(category, ProviderCategory::Official) && matches!(auth_type, AuthType::OAuth)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    AnthropicMessages,
    OpenaiChat,
    OpenaiResponses,
    GeminiNative,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RouteEligibility {
    Allowed,
    Denied,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationState {
    Verified,
    Unverified,
    Expired,
    Invalid,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityState {
    Verified,
    Unverified,
    Unsupported,
    Invalid,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDetection {
    pub tool_id: ToolId,
    pub path_id: Option<String>,
    pub version: Option<String>,
    pub version_source: Option<String>,
    pub contract_version: u32,
    pub capability_state: CapabilityState,
    pub config_hash: Option<String>,
    pub detected: bool,
    pub read_only_reason: Option<String>,
    pub restart_required: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolManagedValue {
    pub key_path: Vec<String>,
    pub value: Option<String>,
    pub present: bool,
    pub redacted: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolConfigReadView {
    pub tool_id: ToolId,
    pub path_id: String,
    pub config_hash: String,
    pub cli_revision: Option<u64>,
    pub format: String,
    pub managed_value_list: Vec<ToolManagedValue>,
    pub read_only: bool,
    pub read_only_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolConfigFieldDiff {
    pub key_path: Vec<String>,
    pub before: Option<String>,
    pub after: Option<String>,
    pub changed: bool,
    pub redacted: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolConfigPreviewView {
    pub tool_id: ToolId,
    pub path_id: String,
    pub config_hash: String,
    pub cli_revision: Option<u64>,
    pub format: String,
    pub diff_list: Vec<ToolConfigFieldDiff>,
    pub read_only: bool,
    pub read_only_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolConfigFieldPatch {
    pub key_path: Vec<String>,
    pub value: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolConfigPreviewRequest {
    pub tool_id: ToolId,
    pub expected_config_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_cli_revision: Option<u64>,
    pub patch_list: Vec<ToolConfigFieldPatch>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolConfigPublishRequest {
    pub operation_id: Uuid,
    pub tool_id: ToolId,
    pub mode: ToolMode,
    pub expected_config_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_cli_revision: Option<u64>,
    pub patch_list: Vec<ToolConfigFieldPatch>,
    pub confirm: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolMode {
    Direct,
    Routing,
    Aggregation,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolBindingView {
    pub tool_id: ToolId,
    pub mode: ToolMode,
    pub current_provider_id: Option<Uuid>,
    pub direct_provider_id: Option<Uuid>,
    pub route_provider_id: Option<Uuid>,
    pub revision: u64,
    pub runtime_status: String,
    pub restart_required: Option<bool>,
    pub config_hash: Option<String>,
    pub native_projection_pending: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolPendingOperationView {
    pub operation: operation::OperationStatusResponse,
    pub tool_id: ToolId,
    pub operation_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FileHashExpectation {
    pub path_id: String,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationFileState {
    Planned,
    Staged,
    Published,
    Before,
    After,
    Missing,
    Conflict,
    RecoveryRequired,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationFileStatus {
    pub path_id: String,
    pub before_hash: Option<String>,
    pub actual_hash: Option<String>,
    pub after_hash: String,
    pub state: OperationFileState,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindingKind {
    Provider,
    Mcp,
    Prompt,
    Skill,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BindingTarget {
    pub kind: BindingKind,
    pub id: Uuid,
    pub enabled: bool,
    pub sort_order: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ConfigIntent {
    SetMode { mode: ToolMode },
    SetProvider { provider_id: Uuid },
    SetBindings { bindings: Vec<BindingTarget> },
    SyncResources { resource_ids: Vec<Uuid> },
    Restore { backup_id: Uuid },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigWriteRequest {
    pub operation_id: Uuid,
    pub tool_id: ToolId,
    pub expected_revision: u64,
    pub expected_file_hashes: Vec<FileHashExpectation>,
    pub intent: ConfigIntent,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigRecoveryRequest {
    pub operation_id: Uuid,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderView {
    pub provider_id: EntityId,
    pub name: String,
    pub name_zh: Option<String>,
    pub category: ProviderCategory,
    pub protocol: Protocol,
    pub base_url: String,
    pub auth_type: AuthType,
    pub route_eligibility: RouteEligibility,
    pub verification_state: VerificationState,
    pub models: Vec<String>,
    pub enabled: bool,
    pub sort_order: i32,
    pub revision: u64,
}

/// Provider 的可移植快照只包含非敏感连接信息，不包含凭据引用、路由状态或版本号。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderExport {
    pub format: String,
    pub version: u32,
    pub providers: Vec<ProviderExportItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderExportItem {
    pub name: String,
    pub name_zh: Option<String>,
    pub category: ProviderCategory,
    pub protocol: Protocol,
    pub base_url: String,
    pub auth_type: AuthType,
    pub models: Vec<String>,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderImportRequest {
    pub operation_id: Uuid,
    pub snapshot: ProviderExport,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderImportResult {
    pub operation_id: Uuid,
    pub imported_list: Vec<ProviderView>,
    pub skipped_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderPatch {
    pub name: String,
    pub name_zh: Option<String>,
    pub category: ProviderCategory,
    pub protocol: Protocol,
    pub base_url: String,
    pub auth_type: AuthType,
    pub models: Vec<String>,
    pub enabled: bool,
}

impl ProviderPatch {
    pub(crate) fn validate(&self) -> Result<(), CommandError> {
        if self.name.trim().is_empty()
            || self.name.chars().count() > 120
            || self
                .name_zh
                .as_ref()
                .is_some_and(|name| name.chars().count() > 120)
        {
            return Err(CommandError::invalid("Provider 名称必填且最多 120 个字符"));
        }
        if self.base_url.len() > 2048 {
            return Err(CommandError::invalid("Base URL 太长"));
        }
        let url = reqwest::Url::parse(&self.base_url)
            .map_err(|_| CommandError::invalid("Base URL 无效"))?;
        if !["http", "https"].contains(&url.scheme())
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(CommandError::invalid(
                "Base URL 必须是 HTTP(S) 地址，不能包含凭据、查询参数或片段",
            ));
        }
        let mut model_set = std::collections::HashSet::new();
        if self.models.is_empty() || self.models.len() > 200 {
            return Err(CommandError::invalid("模型数量必须为 1～200"));
        }
        for model in &self.models {
            if model.is_empty()
                || model.trim() != model
                || model.chars().count() > 200
                || model.chars().any(char::is_control)
                || !model_set.insert(model)
            {
                return Err(CommandError::invalid(
                    "模型 ID 不能为空、重复或超过 200 个字符",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderWriteRequest {
    pub operation_id: Uuid,
    pub provider_id: Option<EntityId>,
    pub expected_revision: u64,
    pub patch: ProviderPatch,
    #[serde(default)]
    pub credential_changes: Vec<CredentialSlotChange>,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderDeleteRequest {
    pub operation_id: Uuid,
    pub provider_id: EntityId,
    pub expected_revision: u64,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConnectionTestRequest {
    pub provider_id: Uuid,
    pub expected_revision: u64,
    pub timeout_seconds: u32,
    pub credential_slot: Option<String>,
    pub credential_operation_id: Option<Uuid>,
}

impl ConnectionTestRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.provider_id.is_nil()
            || !(1..=60).contains(&self.timeout_seconds)
            || self.expected_revision > i64::MAX as u64
            || self.credential_slot.as_ref().is_some_and(|slot| {
                slot.is_empty()
                    || slot.len() > 80
                    || slot
                        .chars()
                        .any(|value| !value.is_ascii_alphanumeric() && value != '_' && value != '-')
            })
            || self.credential_slot.is_some() && self.credential_operation_id.is_some()
        {
            return Err(CommandError::invalid("连接测试参数或凭据槽位无效"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionTestResult {
    pub provider_id: Uuid,
    pub revision: u64,
    pub status: String,
    pub status_code: Option<u16>,
    pub latency_ms: Option<u64>,
    pub error_code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidInput,
    NotFound,
    AlreadyExists,
    Conflict,
    UnsupportedVersion,
    UnsupportedFormat,
    PermissionDenied,
    OperationIdConflict,
    PathConflict,
    ParseFailed,
    ExternalModified,
    BackupFailed,
    BackupUnavailable,
    KeychainUnavailable,
    CredentialConflict,
    LockBusy,
    DatabaseCorrupt,
    MigrationFailed,
    DatabaseCommitFailed,
    OperationInProgress,
    RecoveryRequired,
    RuntimeUnconfirmed,
    RouteNotFound,
    RouteUnauthorized,
    PortUnavailable,
    BodyTooLarge,
    UpstreamTimeout,
    UpstreamUnavailable,
    UpstreamRejected,
    UpstreamResultUnknown,
    Cancelled,
    Internal,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandError {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
    pub operation_id: Option<Uuid>,
    pub details: serde_json::Value,
}

fn sanitize_error_details(details: &Value) -> Value {
    let Some(source) = details.as_object() else {
        return Value::Object(Map::new());
    };
    let mut target = Map::new();
    for key in [
        "current_revision",
        "expected_revision",
        "retry_after_seconds",
    ] {
        if let Some(value) = source.get(key).filter(|value| value.is_number()) {
            target.insert(key.to_owned(), value.clone());
        }
    }
    if let Some(path_id) = source
        .get("path_id")
        .and_then(Value::as_str)
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 256
                && !value.starts_with('/')
                && !value.contains("..")
                && value.chars().all(|character| {
                    !character.is_control() && character != '\\' && character != ':'
                })
        })
    {
        target.insert("path_id".into(), Value::String(path_id.into()));
    }
    if let Some(field_errors) = source.get("field_errors").and_then(Value::as_object) {
        let mut safe_errors = Map::new();
        for (field, message) in field_errors {
            if field.len() <= 128
                && field.chars().all(|character| !character.is_control())
                && message.as_str().is_some_and(|value| value.len() <= 512)
            {
                safe_errors.insert(field.clone(), message.clone());
            }
        }
        target.insert("field_errors".into(), Value::Object(safe_errors));
    }
    if let Some(operation_status) = source.get("operation_status").and_then(Value::as_object) {
        let mut safe_status = Map::new();
        for key in [
            "publication_state",
            "status",
            "phase",
            "recovery_state",
            "cleanup_status",
            "error_code",
        ] {
            if let Some(value) = operation_status
                .get(key)
                .and_then(Value::as_str)
                .filter(|value| {
                    value.len() <= 128 && value.chars().all(|character| !character.is_control())
                })
            {
                safe_status.insert(key.to_owned(), Value::String(value.into()));
            }
        }
        for key in [
            "progress_current",
            "progress_total",
            "before_hash",
            "actual_hash",
            "after_hash",
            "cancellable",
            "cancel_requested",
        ] {
            if let Some(value) = operation_status
                .get(key)
                .filter(|value| value.is_number() || value.is_boolean())
            {
                safe_status.insert(key.to_owned(), value.clone());
            }
        }
        target.insert("operation_status".into(), Value::Object(safe_status));
    }
    Value::Object(target)
}

impl Serialize for CommandError {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut state = serializer.serialize_struct("CommandError", 5)?;
        state.serialize_field("code", &self.code)?;
        state.serialize_field("message", &self.message)?;
        state.serialize_field("retryable", &self.retryable)?;
        state.serialize_field("operationId", &self.operation_id)?;
        state.serialize_field("details", &sanitize_error_details(&self.details))?;
        state.end()
    }
}

impl CommandError {
    pub fn new(code: ErrorCode, message: &str) -> Self {
        Self {
            code,
            message: message.chars().take(512).collect(),
            retryable: false,
            operation_id: None,
            details: serde_json::json!({}),
        }
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self {
            code: ErrorCode::InvalidInput,
            message: message.into(),
            retryable: false,
            operation_id: None,
            details: serde_json::json!({}),
        }
    }
    pub fn not_found(message: impl Into<String>) -> Self {
        Self {
            code: ErrorCode::NotFound,
            message: message.into(),
            retryable: false,
            operation_id: None,
            details: serde_json::json!({}),
        }
    }
    pub fn conflict(message: impl Into<String>) -> Self {
        Self {
            code: ErrorCode::Conflict,
            message: message.into(),
            retryable: true,
            operation_id: None,
            details: serde_json::json!({}),
        }
    }
    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            code: ErrorCode::Internal,
            message: message.into(),
            retryable: false,
            operation_id: None,
            details: serde_json::json!({}),
        }
    }
}

impl From<rusqlite::Error> for CommandError {
    fn from(_: rusqlite::Error) -> Self {
        // SQLite 底层异常可能包含用户输入或本机路径，不能直接通过 IPC 返回。
        Self::internal("数据库操作失败，请重新加载或检查恢复状态")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialChangeIntent {
    Set,
    Clear,
    Keep,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CredentialSlotChange {
    pub slot: String,
    pub intent: CredentialChangeIntent,
    pub credential_operation_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderReorderItem {
    pub provider_id: Uuid,
    pub expected_revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderReorderRequest {
    pub operation_id: Uuid,
    pub item_list: Vec<ProviderReorderItem>,
    pub confirm: bool,
}

pub fn unix_millis() -> Result<i64, CommandError> {
    let duration = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| CommandError::internal("系统时间早于 UTC 时间起点"))?;
    i64::try_from(duration.as_millis()).map_err(|_| CommandError::internal("系统时间超出存储范围"))
}

pub fn validate_operation_id(id: Uuid, revision: u64, confirm: bool) -> Result<(), CommandError> {
    if id.get_version_num() != 4 || revision > i64::MAX as u64 || !confirm {
        return Err(CommandError::invalid(
            "操作需要 UUID v4、有效版本和明确确认",
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next_cursor: Option<String>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationAccepted {
    pub operation_id: Uuid,
    pub status: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppPathsView {
    pub config_dir: String,
    pub database_path: String,
    pub backup_dir: String,
    pub log_dir: String,
    pub skills_dir: String,
    pub sessions_dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppDirectory {
    Config,
    Backups,
    Logs,
    Skills,
    Sessions,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeStatusView {
    pub listening: bool,
    pub address: String,
    pub port: u16,
    pub active_tools: Vec<String>,
    pub status: String,
    #[serde(default)]
    pub log_write_failures: u64,
    #[serde(default)]
    pub log_queue_pending: u64,
    #[serde(default)]
    pub log_collection_incomplete: bool,
    #[serde(default)]
    pub restore_intent_pending: bool,
    #[serde(default)]
    pub restore_error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_error_serialization_keeps_only_safe_detail_fields() {
        let error = CommandError {
            code: ErrorCode::Conflict,
            message: "冲突".into(),
            retryable: true,
            operation_id: None,
            details: serde_json::json!({
                "path_id": "skills/example",
                "filePath": "C:\\Users\\secret\\config.json",
                "conflictList": [{"absolutePath": "C:\\Users\\secret"}],
                "operation_status": {"publication_state": "publication_uncertain", "filePath": "C:\\Users\\secret"},
            }),
        };
        let value = serde_json::to_value(error).expect("编码 CommandError");
        assert_eq!(value["details"]["path_id"], "skills/example");
        assert_eq!(
            value["details"]["operation_status"]["publication_state"],
            "publication_uncertain"
        );
        assert!(value["details"].get("filePath").is_none());
        assert!(value["details"].get("conflictList").is_none());
        assert!(
            value["details"]["operation_status"]
                .get("filePath")
                .is_none()
        );
    }
}

pub(crate) mod snapshot_upload;
