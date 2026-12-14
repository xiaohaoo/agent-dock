use super::{
    CommandError, ErrorCode,
    portable_commit::{PortableMetadataCommitReceipt, PortableMetadataCommitRequest},
    portable_import::PortableImportPlanRequest,
    portable_preview::{PortableObjectKind, PortablePreviewItem, fingerprint},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PortableImportExecuteRequest {
    pub operation_id: Uuid,
    pub plan: PortableImportPlanRequest,
    pub review_sha256: String,
    pub credential_owner_set: BTreeSet<(PortableObjectKind, Uuid)>,
    pub project_directory_map: BTreeMap<Uuid, String>,
    pub accept_unlinked_credentials: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_source: Option<RemoteImportSource>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RemoteImportSource {
    pub protocol: super::snapshot_read::SnapshotReadKind,
    pub download: super::snapshot_read::SnapshotDownloadRequest,
    pub snapshot_id: Uuid,
    pub manifest_sha256: String,
}

impl RemoteImportSource {
    pub fn validate(&self) -> Result<(), CommandError> {
        self.download.validate()?;
        if self.snapshot_id.get_version_num() != 4 || !valid_hash(&self.manifest_sha256) {
            return Err(CommandError::invalid("云端导入来源身份无效"));
        }
        Ok(())
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PortableImportReview {
    pub review_sha256: String,
    pub object_count: usize,
    pub credential_owner_set: BTreeSet<(PortableObjectKind, Uuid)>,
    pub project_directory_map: BTreeMap<Uuid, String>,
    pub unlinked_item_list: Vec<PortablePreviewItem>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PortableImportExecution {
    pub action: String,
    pub identity_sha256: String,
    pub request: PortableImportExecuteRequest,
    pub commit_request: PortableMetadataCommitRequest,
    pub credential_inventory_sha256: String,
    pub backup_id: Uuid,
    pub stage_id: Uuid,
    pub publication_id: Uuid,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PortableImportExecutionView {
    pub operation_id: Uuid,
    pub remote_source: Option<RemoteImportSource>,
    pub archive_sha256: String,
    pub backup_id: Uuid,
    pub stage_id: Uuid,
    pub publication_id: Uuid,
    pub needs_archive: bool,
    pub publication_started: bool,
    pub status: super::operation::OperationStatusResponse,
    pub receipt: Option<PortableMetadataCommitReceipt>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PortableImportResumeRequest {
    pub operation_id: Uuid,
}

impl PortableImportExecuteRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        self.plan.validate()?;
        if let Some(source) = &self.remote_source {
            source.validate()?;
            if [self.operation_id, self.plan.preview_operation_id]
                .iter()
                .any(|id| {
                    *id == source.download.source.operation_id
                        || *id == source.download.review_operation_id
                })
            {
                return Err(CommandError::invalid(
                    "云端读取与本机导入必须使用不同操作 ID",
                ));
            }
        }
        if self.operation_id.get_version_num() != 4
            || self.operation_id == self.plan.preview_operation_id
            || !valid_hash(&self.review_sha256)
            || self.credential_owner_set.len() > 10_000
            || self.project_directory_map.len() > 10_000
        {
            return Err(CommandError::invalid(
                "导入执行身份、审查摘要或授权数量无效",
            ));
        }
        Ok(())
    }
}

impl PortableImportExecution {
    pub fn identity(&self) -> Result<String, CommandError> {
        fingerprint(&(
            &self.action,
            &self.request,
            &self.commit_request,
            &self.credential_inventory_sha256,
            self.backup_id,
            self.stage_id,
            self.publication_id,
        ))
    }
    pub fn validate(&self) -> Result<(), CommandError> {
        self.request.validate()?;
        self.commit_request.validate()?;
        let id_set = [
            self.request.operation_id,
            self.backup_id,
            self.stage_id,
            self.publication_id,
        ]
        .into_iter()
        .collect::<BTreeSet<_>>();
        if self.request.remote_source.as_ref().is_some_and(|source| {
            id_set.contains(&source.download.source.operation_id)
                || id_set.contains(&source.download.review_operation_id)
        }) {
            return Err(CommandError::conflict("云端读取与导入子操作身份冲突"));
        }
        if self.action != "portable_import_execute"
            || id_set.len() != 4
            || id_set.iter().any(|id| id.get_version_num() != 4)
            || id_set.contains(&self.request.plan.preview_operation_id)
            || !valid_hash(&self.credential_inventory_sha256)
            || self.identity_sha256 != self.identity()?
            || fingerprint(&self.request.plan.selection_list)?
                != fingerprint(&self.commit_request.selection_list)?
            || self.request.credential_owner_set != self.commit_request.credential_owner_set
            || self.request.project_directory_map != self.commit_request.project_directory_map
        {
            return Err(CommandError::conflict("导入执行持久身份或授权不一致"));
        }
        Ok(())
    }
}

fn valid_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|ch| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch))
}

/// 参数与 ZIP 各自有界；长度检查完成后才反序列化，不从归档名称构造本机路径。
pub(crate) fn decode_import_frame<T: DeserializeOwned>(
    bytes: &[u8],
) -> Result<(T, &[u8]), CommandError> {
    if bytes.len() < 4 {
        return Err(CommandError::invalid("完整导入缺少参数长度"));
    }
    let length = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if length == 0 || length > 4 * 1024 * 1024 || length > bytes.len() - 4 {
        return Err(CommandError::new(
            ErrorCode::BodyTooLarge,
            "完整导入参数长度无效或超过 4 MiB",
        ));
    }
    let (json, archive) = bytes[4..].split_at(length);
    if archive.len() > 64 * 1024 * 1024 {
        return Err(CommandError::new(
            ErrorCode::BodyTooLarge,
            "完整导入归档超过 64 MiB",
        ));
    }
    let request =
        serde_json::from_slice(json).map_err(|_| CommandError::invalid("完整导入参数格式无效"))?;
    Ok((request, archive))
}
