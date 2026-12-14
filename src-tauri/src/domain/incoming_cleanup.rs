use super::{
    CommandError, ErrorCode, operation::OperationStatusResponse, portable_preview::fingerprint,
    portable_resource_stage::PortableResourceStagePlan, sync_archive::ArchivePageCursor,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub(crate) type IncomingPageCursor = ArchivePageCursor;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct IncomingCleanupRequest {
    pub operation_id: Uuid,
    pub import_operation_id: Uuid,
    pub stage_id: Uuid,
    pub expected_stage_sha256: String,
    pub confirm: bool,
}
impl IncomingCleanupRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if [self.operation_id, self.import_operation_id, self.stage_id]
            .iter()
            .any(|id| id.get_version_num() != 4)
            || self.operation_id == self.import_operation_id
            || self.operation_id == self.stage_id
            || self.import_operation_id == self.stage_id
            || !self.confirm
            || self.expected_stage_sha256.len() != 64
            || !self
                .expected_stage_sha256
                .bytes()
                .all(|ch| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch))
        {
            return Err(CommandError::invalid(
                "暂存清理需要新操作 ID、原导入与暂存身份、完整摘要及确认",
            ));
        }
        Ok(())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct IncomingEntry {
    pub import_operation_id: Uuid,
    pub stage_id: Uuid,
    pub stage_sha256: String,
    pub created_at: i64,
    pub file_count: usize,
    pub planned_bytes: u64,
    pub cleanup_status: String,
    pub can_cleanup: bool,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct IncomingPage {
    pub item_list: Vec<IncomingEntry>,
    pub next_cursor: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum IncomingFileOutcome {
    Removed,
    AlreadyAbsent,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct IncomingCleanupCursor {
    pub action: String,
    pub request: IncomingCleanupRequest,
    pub request_sha256: String,
    pub deletion_started: bool,
    pub outcome_list: Vec<IncomingFileOutcome>,
}
impl IncomingCleanupCursor {
    pub fn validate(&self, id: Uuid) -> Result<(), CommandError> {
        self.request.validate()?;
        if self.action != "incoming_cleanup"
            || self.request.operation_id != id
            || self.request_sha256 != fingerprint(&self.request)?
            || self.outcome_list.len() > 40_000
            || (!self.deletion_started && !self.outcome_list.is_empty())
        {
            return Err(CommandError::new(
                ErrorCode::OperationIdConflict,
                "暂存清理记录身份或进度无效",
            ));
        }
        Ok(())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct IncomingCleanupView {
    pub request: IncomingCleanupRequest,
    pub status: OperationStatusResponse,
    pub confirmed_removed_count: usize,
    pub confirmed_removed_bytes: u64,
    pub already_absent_count: usize,
}

pub(crate) struct IncomingCleanupFile<'a> {
    pub storage_name: String,
    pub source: &'a super::portable_resource_stage::PortableStagedFile,
    pub is_temporary: bool,
}

// 顺序固定；只有尚未就绪的项允许同操作临时文件，不接受调用方提供文件名。
pub(crate) fn cleanup_file_list(
    plan: &PortableResourceStagePlan,
) -> Result<Vec<IncomingCleanupFile<'_>>, CommandError> {
    let mut file_list = Vec::new();
    for skill in &plan.skill_list {
        for file in &skill.file_list {
            file_list.push(IncomingCleanupFile {
                storage_name: file.storage_name(skill.skill_id)?,
                source: file,
                is_temporary: false,
            });
            if !file.is_ready {
                // 临时名的真实构造留在 Platform，这里只固定槽位顺序。
                file_list.push(IncomingCleanupFile {
                    storage_name: file.storage_name(skill.skill_id)?,
                    source: file,
                    is_temporary: true,
                });
            }
        }
    }
    Ok(file_list)
}
