use super::{ProviderExport, mcp::McpExport, project::ProjectExport, prompt::PromptExport};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const SNAPSHOT_FORMAT: &str = "ADSN/1";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) struct SnapshotManifest {
    pub format: String,
    pub snapshot_id: Uuid,
    pub created_at: i64,
    pub app_version: String,
    pub contains_device_paths: bool,
    pub objects: Vec<SnapshotManifestObject>,
    pub manifest_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) struct SnapshotManifestObject {
    pub kind: String,
    pub id: String,
    pub relative_path: String,
    pub size: u64,
    pub sha256: String,
    pub deleted: bool,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigSnapshot {
    pub format: String,
    pub version: u32,
    pub provider_snapshot: ProviderExport,
    pub mcp_snapshot: McpExport,
    pub prompt_snapshot: PromptExport,
    pub project_snapshot: ProjectExport,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotExportArtifact {
    pub format: String,
    pub version: u32,
    pub archive_base64: String,
    pub archive_sha256: String,
    pub file_size: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotConflictPolicy {
    PreviewOnly,
    KeepLocal,
    AskEach,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotResolutionChoice {
    KeepLocal,
    ReplaceLocal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnapshotResolution {
    pub resource_kind: String,
    pub identity: String,
    pub incoming_hash: String,
    pub existing_hash: String,
    pub choice: SnapshotResolutionChoice,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnapshotConflict {
    pub resource_kind: String,
    pub identity: String,
    pub incoming_hash: String,
    pub existing_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotPreview {
    pub operation_id: Uuid,
    pub format: String,
    pub version: u32,
    pub provider_count: u32,
    pub mcp_count: u32,
    pub prompt_count: u32,
    pub skill_count: u32,
    pub project_count: u32,
    pub conflict_list: Vec<SnapshotConflict>,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnapshotImportRequest {
    pub operation_id: Uuid,
    pub archive_base64: String,
    pub archive_sha256: String,
    pub conflict_policy: SnapshotConflictPolicy,
    #[serde(default)]
    pub resolution_list: Vec<SnapshotResolution>,
    pub preview_only: bool,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotImportResult {
    pub operation_id: Uuid,
    pub status: String,
    pub imported_provider_count: u32,
    pub imported_mcp_count: u32,
    pub imported_prompt_count: u32,
    pub imported_project_count: u32,
    pub skipped_conflict_count: u32,
    #[serde(default)]
    pub replaced_count: u32,
    pub preview: SnapshotPreview,
}

/// 已通过领域校验的非敏感导入计划；由 Repository 在统一事务内应用。
pub(crate) struct SnapshotImportPlan {
    pub replacement_identity_set: std::collections::HashSet<(String, String)>,
    pub skipped_conflict_count: u32,
    pub provider_operation_id: Uuid,
    pub provider_patch_list: Vec<super::ProviderPatch>,
    pub mcp_request: super::mcp::McpImportRequest,
    pub prompt_write_list: Vec<super::prompt::PromptWriteRequest>,
    pub project_request: super::project::ProjectImportRequest,
}
