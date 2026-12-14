use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HermesMemoryKind {
    Memory,
    User,
}

impl HermesMemoryKind {
    pub fn file_name(self) -> &'static str {
        match self {
            Self::Memory => "MEMORY.md",
            Self::User => "USER.md",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HermesMemoryFileView {
    pub kind: HermesMemoryKind,
    pub path_id: String,
    pub exists: bool,
    pub content: Option<String>,
    pub content_hash: Option<String>,
    pub read_only: bool,
    pub read_only_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HermesMemoryView {
    pub file_list: Vec<HermesMemoryFileView>,
    pub write_supported: bool,
    pub write_block_reason: String,
}

/// Hermes 记忆文件写入请求。
///
/// `expected_hash` 是读取时观察到的正文哈希；缺失文件必须传 `None`，
/// 用于在发布前拒绝外部编辑覆盖。正文不会进入日志或操作状态详情。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HermesMemoryWriteRequest {
    pub operation_id: Uuid,
    pub kind: HermesMemoryKind,
    pub expected_hash: Option<String>,
    pub content: String,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HermesMemoryWriteResult {
    pub operation_id: Uuid,
    pub kind: HermesMemoryKind,
    pub path_id: String,
    pub status: String,
    pub existed_before: bool,
    pub content_hash: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HermesMemoryWriteStatus {
    pub operation: super::operation::OperationStatusResponse,
    pub kind: HermesMemoryKind,
    pub path_id: String,
    pub expected_hash: Option<String>,
    pub content_hash: String,
}
