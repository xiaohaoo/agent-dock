use super::{CommandError, ToolId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
pub(crate) mod claude;
pub(crate) mod codex;
pub(crate) mod gemini;
pub(crate) mod turn;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionIndexRequest {
    pub operation_id: Uuid,
    pub tool_id: ToolId,
    pub relative_path: String,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionIndexResult {
    pub operation_id: Uuid,
    pub file_path: String,
    pub status: String,
    pub indexed_message_count: u64,
    pub byte_offset: u64,
    pub has_more: bool,
    pub error_offset: Option<u64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionIndexTaskView {
    pub request: SessionIndexRequest,
    pub status: super::operation::OperationStatusResponse,
    pub result: Option<SessionIndexResult>,
}

/// 固定会话目录中的日志文件发现结果，不包含绝对路径和文件正文。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionFileView {
    pub file_path: String,
    pub tool_id: Option<ToolId>,
    pub file_size: u64,
    pub modified_at: Option<i64>,
    pub byte_offset: u64,
    pub index_status: String,
    pub last_error: Option<String>,
    pub exists: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionDiscoverySource {
    InternalSessions,
    ClaudeCode,
    Codex,
    GeminiCli,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDiscoveryFailure {
    pub source: SessionDiscoverySource,
    pub error_code: super::ErrorCode,
    pub entry_id: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDiscoveryReport {
    pub file_list: Vec<SessionFileView>,
    pub failure_list: Vec<SessionDiscoveryFailure>,
}

#[derive(Debug, Clone)]
pub struct SessionIndexEvent {
    pub message_mutation: Option<SessionMessageMutation>,
    pub source_session_id: String,
    pub source_event_id: Option<String>,
    pub source_message_id: Option<String>,
    pub semantic_id: Option<String>,
    pub request_id: Option<String>,
    pub title: Option<String>,
    pub working_directory: Option<String>,
    pub message_type: String,
    pub content: Option<String>,
    pub metadata_json: String,
    pub created_at: Option<i64>,
    pub usage_present: bool,
    pub requested_model: Option<String>,
    pub actual_model: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub is_success: Option<bool>,
}

/// 只修改原生会话的可见消息索引；历史用量与原始文件始终保留。
#[derive(Debug, Clone)]
pub struct SessionMessageMutation {
    pub remove_source_message_id_list: Vec<String>,
    pub ordered_source_message_id_list: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionMessageView {
    pub message_id: Uuid,
    pub sequence: u64,
    pub message_type: String,
    pub content: Option<String>,
    pub metadata_json: serde_json::Value,
    pub created_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionView {
    pub session_id: Uuid,
    pub tool_id: ToolId,
    pub source_session_id: String,
    pub project_id: Option<Uuid>,
    pub project_name: Option<String>,
    pub directory: Option<String>,
    pub directory_id: Option<String>,
    pub title: Option<String>,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub updated_at: i64,
    pub message_list: Vec<SessionMessageView>,
    pub message_count: u64,
    pub has_more_messages: bool,
    pub message_next_cursor: Option<String>,
}

/// 已索引会话的恢复命令预览。命令正文只在工具版本契约核实后生成。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRestoreCommandView {
    pub session_id: Uuid,
    pub tool_id: ToolId,
    pub tool_version: String,
    pub executable_source: String,
    pub managed_revision: Option<u64>,
    pub managed_artifact_operation_id: Option<Uuid>,
    pub executable: String,
    pub argument_list: Vec<String>,
    pub working_directory: Option<String>,
    pub command_line: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionExportRequest {
    pub session_id: Uuid,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionExportTaskRequest {
    pub operation_id: Uuid,
    pub session_id: Uuid,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionExportTaskResult {
    pub operation_id: Uuid,
    pub artifact: SessionExportArtifact,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionCopyRequest {
    pub session_id: Uuid,
    pub turn_anchor_message_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionEventCopyRequest {
    pub session_id: Uuid,
    pub message_id: Uuid,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionExportArtifact {
    pub file_name: String,
    pub content: String,
    pub content_hash: String,
    pub byte_size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionQuery {
    pub cursor: Option<String>,
    pub limit: u32,
    pub tool: Option<ToolId>,
    pub project_id: Option<Uuid>,
    pub from_utc: Option<i64>,
    pub to_utc: Option<i64>,
    pub title_query: Option<String>,
    pub directory_id: Option<String>,
    pub message_query: Option<String>,
    pub session_id: Option<Uuid>,
    pub source_session_id_query: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionDirectoryQuery {
    pub cursor: Option<String>,
    pub limit: u32,
    pub directory_query: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDirectoryView {
    pub directory_id: String,
    pub directory: String,
    pub session_count: u64,
}

impl SessionDirectoryQuery {
    pub fn validate(&self) -> Result<(), CommandError> {
        if !(1..=200).contains(&self.limit)
            || self.directory_query.as_ref().is_some_and(|value| {
                value.chars().count() > 200 || value.chars().any(char::is_control)
            })
            || self.cursor.as_ref().is_some_and(|value| {
                value.is_empty()
                    || value.chars().count() > 200
                    || value.chars().any(char::is_control)
                    || value.contains(['\\', '/', ':'])
            })
        {
            return Err(CommandError::invalid("目录候选分页或搜索条件无效"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionMessageQuery {
    pub session_id: Uuid,
    pub cursor: Option<String>,
    pub limit: u32,
    pub message_query: Option<String>,
    pub message_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionOutlineQuery {
    pub session_id: Uuid,
    pub cursor: Option<String>,
    pub limit: u32,
}

impl SessionOutlineQuery {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.session_id.is_nil()
            || !(1..=200).contains(&self.limit)
            || self.cursor.as_ref().is_some_and(|value| {
                value.is_empty()
                    || !value.bytes().all(|byte| byte.is_ascii_digit())
                    || value.parse::<i64>().is_err()
            })
        {
            return Err(CommandError::invalid(
                "会话大纲需要有效会话、整数游标和 1～200 条分页",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionOutlineEntry {
    pub message_id: Uuid,
    pub sequence: u64,
    pub message_type: String,
    pub summary: Option<String>,
    pub created_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionMessageWindowRequest {
    pub session_id: Uuid,
    pub message_id: Uuid,
}

impl SessionMessageWindowRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.session_id.is_nil() || self.message_id.is_nil() {
            return Err(CommandError::invalid("会话定位需要有效的会话和事件 ID"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionMessageWindow {
    pub session_id: Uuid,
    pub anchor_message_id: Uuid,
    pub message_list: Vec<SessionMessageView>,
    pub has_earlier: bool,
    pub has_later: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionDeleteScope {
    IndexedSessions,
    SourceFiles,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionDeleteRequest {
    pub operation_id: Uuid,
    pub session_id_list: Vec<Uuid>,
    pub index_scope: SessionDeleteScope,
    pub expected_scope_sha256: String,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionDeletePreviewRequest {
    pub session_id_list: Vec<Uuid>,
    pub index_scope: SessionDeleteScope,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionDeletePreview {
    pub index_scope: SessionDeleteScope,
    pub session_count: u64,
    pub message_count: u64,
    pub source_file_count: u64,
    pub source_path_list: Vec<String>,
    pub scope_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionDeleteResult {
    pub deleted_count: u64,
    pub index_scope: SessionDeleteScope,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDeleteTaskView {
    pub operation: crate::domain::operation::OperationStatusResponse,
    pub request: Option<SessionDeleteRequest>,
    pub preview: Option<SessionDeletePreview>,
    pub result: SessionDeleteResult,
}

impl SessionDeletePreviewRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.session_id_list.is_empty()
            || self.session_id_list.len() > 200
            || self.session_id_list.iter().any(Uuid::is_nil)
            || self
                .session_id_list
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
                != self.session_id_list.len()
        {
            return Err(CommandError::invalid("会话预览列表不能为空且最多 200 项"));
        }
        Ok(())
    }
}

impl SessionDeleteRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4 || !self.confirm {
            return Err(CommandError::invalid("会话删除需要 UUID v4 和明确确认"));
        }
        if self.session_id_list.is_empty()
            || self.session_id_list.len() > 200
            || self.session_id_list.iter().any(Uuid::is_nil)
            || self
                .session_id_list
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
                != self.session_id_list.len()
            || self.expected_scope_sha256.len() != 64
            || !self
                .expected_scope_sha256
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(CommandError::invalid(
                "会话删除列表不能为空且最多 200 项，并须包含有效预览摘要",
            ));
        }
        Ok(())
    }
}

impl SessionQuery {
    pub fn validate(&self) -> Result<(), CommandError> {
        if !(1..=200).contains(&self.limit)
            || self
                .from_utc
                .zip(self.to_utc)
                .is_some_and(|(from, to)| from > to)
        {
            return Err(CommandError::invalid("会话分页或时间范围无效"));
        }
        for value in [
            &self.title_query,
            &self.directory_id,
            &self.message_query,
            &self.source_session_id_query,
        ] {
            if value.as_ref().is_some_and(|item| {
                item.chars().count() > 200 || item.chars().any(char::is_control)
            }) {
                return Err(CommandError::invalid(
                    "会话搜索条件最多 200 个字符且不能包含控制字符",
                ));
            }
        }
        if self
            .directory_id
            .as_ref()
            .is_some_and(|value| value.contains(['\\', '/', ':']))
        {
            return Err(CommandError::invalid("目录筛选只能使用稳定目录 ID"));
        }
        Ok(())
    }
}

impl SessionMessageQuery {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.session_id.is_nil() || !(1..=200).contains(&self.limit) {
            return Err(CommandError::invalid(
                "会话消息分页需要有效会话 ID，且每页最多 200 条",
            ));
        }
        if self
            .cursor
            .as_deref()
            .is_some_and(|value| value.parse::<u64>().is_err())
        {
            return Err(CommandError::invalid("会话消息分页游标无效"));
        }
        if self
            .message_query
            .as_ref()
            .is_some_and(|value| value.chars().count() > 200 || value.chars().any(char::is_control))
        {
            return Err(CommandError::invalid(
                "会话消息搜索条件最多 200 个字符且不能包含控制字符",
            ));
        }
        if self
            .message_type
            .as_ref()
            .is_some_and(|value| value.chars().count() > 64 || value.chars().any(char::is_control))
        {
            return Err(CommandError::invalid(
                "会话事件类型最多 64 个字符且不能包含控制字符",
            ));
        }
        Ok(())
    }
}
