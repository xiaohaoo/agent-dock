use super::{
    CommandError,
    portable_execution::{
        PortableImportExecuteRequest, PortableImportExecution, PortableImportExecutionView,
        PortableImportReview, RemoteImportSource,
    },
    portable_import::PortableImportPlanRequest,
    portable_preview::fingerprint,
    remote_index::{PublicationJournal, RemotePublicationPlan},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SyncMergeReviewRequest {
    pub plan: PortableImportPlanRequest,
    pub remote_source: RemoteImportSource,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SyncMergeReview {
    pub import_review: PortableImportReview,
    pub merged_content_sha256: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SyncExecutionRequest {
    pub operation_id: Uuid,
    pub import_request: PortableImportExecuteRequest,
    pub expected_content_sha256: String,
    pub confirm_no_embedded_credentials: bool,
    pub confirm_replace_remote: bool,
}
impl SyncExecutionRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        self.import_request.validate()?;
        if self.operation_id.get_version_num() != 4
            || self.operation_id == self.import_request.operation_id
            || self.operation_id == self.import_request.plan.preview_operation_id
            || self.import_request.remote_source.is_none()
            || !valid_hash(&self.expected_content_sha256)
            || !self.confirm_no_embedded_credentials
            || !self.confirm_replace_remote
        {
            return Err(CommandError::invalid(
                "双向同步需要不同父子 ID、有效来源、合并摘要及明确上传确认",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SyncExecutionPlan {
    pub action: String,
    pub identity_sha256: String,
    pub request: SyncExecutionRequest,
    pub import_execution: PortableImportExecution,
    pub publication_plan: RemotePublicationPlan,
    pub expected_metadata_sha256: String,
}
impl SyncExecutionPlan {
    pub fn identity(&self) -> Result<String, CommandError> {
        fingerprint(&(
            &self.action,
            &self.request,
            &self.import_execution,
            &self.publication_plan,
            &self.expected_metadata_sha256,
        ))
    }
    pub fn source(&self) -> Result<&RemoteImportSource, CommandError> {
        self.request
            .import_request
            .remote_source
            .as_ref()
            .ok_or_else(|| CommandError::conflict("双向同步来源丢失"))
    }
    pub fn validate(&self) -> Result<(), CommandError> {
        self.request.validate()?;
        self.import_execution.validate()?;
        self.publication_plan.validate()?;
        let source = self.source()?;
        let id_set = [
            self.request.operation_id,
            self.import_execution.request.operation_id,
            self.import_execution.backup_id,
            self.import_execution.stage_id,
            self.import_execution.publication_id,
            self.publication_plan.operation_id,
            self.request.import_request.plan.preview_operation_id,
            source.download.source.operation_id,
            source.download.review_operation_id,
        ]
        .into_iter()
        .collect::<BTreeSet<_>>();
        if self.action != "sync_bidirectional_execute"
            || id_set.len() != 9
            || id_set.iter().any(|id| id.get_version_num() != 4)
            || !valid_hash(&self.expected_metadata_sha256)
            || self.identity_sha256 != self.identity()?
            || fingerprint(&self.request.import_request)?
                != fingerprint(&self.import_execution.request)?
            || self.publication_plan.target_id != source.download.source.target_id
            || self.publication_plan.target_revision != source.download.source.expected_revision
            || fingerprint(&self.publication_plan.base)? != source.download.expected_head_sha256
            || self
                .publication_plan
                .base
                .as_ref()
                .map(|head| head.index.snapshot_id)
                != Some(source.snapshot_id)
        {
            return Err(CommandError::conflict(
                "双向同步持久计划、来源或子身份不一致",
            ));
        }
        Ok(())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SyncExecutionView {
    pub operation_id: Uuid,
    pub remote_source: RemoteImportSource,
    pub expected_content_sha256: String,
    pub publication_operation_id: Uuid,
    pub archive_frozen: bool,
    pub archive_removed: bool,
    pub abandon_requested: bool,
    pub status: super::operation::OperationStatusResponse,
    pub local: PortableImportExecutionView,
    pub remote: Option<PublicationJournal>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SyncExecutionResumeRequest {
    pub operation_id: Uuid,
    pub confirm: bool,
}

fn valid_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|ch| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch))
}
