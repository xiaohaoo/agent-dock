use super::{
    CommandError, ErrorCode,
    portable_import::{PortableImportPlan, PortableImportSelection},
    portable_preview::{PortableObjectKind, fingerprint, metadata_fingerprint},
    portable_resource_publish::PortableResourcePublishPlan,
    portable_resource_stage::PortableResourceStagePlan,
    portable_snapshot::PortableSnapshot,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PortableMetadataCommitRequest {
    pub incoming: PortableSnapshot,
    pub selection_list: Vec<PortableImportSelection>,
    pub credential_owner_set: BTreeSet<(PortableObjectKind, Uuid)>,
    pub project_directory_map: BTreeMap<Uuid, String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PortableMetadataCommitIntent {
    pub request: PortableMetadataCommitRequest,
    pub request_sha256: String,
    pub target_metadata_sha256: String,
    pub object_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PortableMetadataCommitReceipt {
    pub operation_id: Uuid,
    pub request_sha256: String,
    pub target_metadata_sha256: String,
    pub object_count: u32,
    pub committed_at: i64,
}

impl PortableMetadataCommitRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        self.incoming.validate()?;
        if self.selection_list.len() > 10_000
            || self.credential_owner_set.len() > 10_000
            || self.project_directory_map.len() > 10_000
        {
            return Err(CommandError::invalid("导入提交选择或授权数量超限"));
        }
        if self.credential_owner_set.iter().any(|(kind, id)| {
            id.is_nil() || !matches!(kind, PortableObjectKind::Provider | PortableObjectKind::Mcp)
        }) {
            return Err(CommandError::invalid("导入凭据保留授权身份无效"));
        }
        for (id, directory) in &self.project_directory_map {
            if id.is_nil() {
                return Err(CommandError::invalid("项目目录确认身份无效"));
            }
            super::portable_snapshot::validate_relative_path(directory)?;
        }
        Ok(())
    }
    pub fn identity_sha256(&self) -> Result<String, CommandError> {
        self.validate()?;
        fingerprint(self)
    }
}

impl PortableMetadataCommitIntent {
    pub fn build(
        request: PortableMetadataCommitRequest,
        local: &PortableSnapshot,
        resource: &PortableResourcePublishPlan,
    ) -> Result<Self, CommandError> {
        request.validate()?;
        if fingerprint(local)? != resource.stage.source_snapshot_sha256
            || metadata_fingerprint(local)? != resource.stage.source_metadata_sha256
        {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "导入联合提交来源快照已变化",
            ));
        }
        let mut plan =
            PortableImportPlan::build(&request.incoming, local, &request.selection_list)?;
        if plan.plan_sha256 != resource.stage.import_plan_sha256 {
            return Err(CommandError::conflict("元数据选择与资源发布计划不一致"));
        }
        let stage = PortableResourceStagePlan::build(
            resource.stage.operation_id,
            local,
            &plan,
            resource.stage.credential_inventory_sha256.clone(),
        )?;
        if stage.request_sha256()? != resource.stage.request_sha256()? {
            return Err(CommandError::conflict(
                "元数据目标 Skill 与持久资源清单不一致",
            ));
        }
        for (kind, id) in &request.credential_owner_set {
            if !plan.applied_key_set.contains(&(*kind, id.to_string())) {
                return Err(CommandError::invalid("凭据保留授权包含未选入对象"));
            }
        }
        let required_directory_map = plan
            .snapshot
            .project_list
            .iter()
            .filter(|project| {
                plan.applied_key_set
                    .contains(&(PortableObjectKind::Project, project.id.to_string()))
            })
            .map(|project| (project.id, project.directory_id.clone()))
            .collect::<BTreeMap<_, _>>();
        if request.project_directory_map != required_directory_map {
            return Err(CommandError::conflict(
                "请逐项确认所选项目的本机逻辑目录标识",
            ));
        }
        let object_count = plan.applied_key_set.len() as u32;
        plan.rebase_versions(local, &request.incoming)?;
        Ok(Self {
            request_sha256: request.identity_sha256()?,
            target_metadata_sha256: metadata_fingerprint(&plan.snapshot)?,
            request,
            object_count,
        })
    }

    pub fn validate(&self) -> Result<(), CommandError> {
        if self.request.identity_sha256()? != self.request_sha256
            || self.object_count > 10_000
            || self.target_metadata_sha256.len() != 64
            || !self
                .target_metadata_sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(CommandError::conflict("导入提交意图摘要或预算无效"));
        }
        Ok(())
    }

    pub fn verify_source(
        &self,
        local: &PortableSnapshot,
        resource: &PortableResourcePublishPlan,
    ) -> Result<(), CommandError> {
        let rebuilt = Self::build(self.request.clone(), local, resource)?;
        if fingerprint(self)? != fingerprint(&rebuilt)? {
            return Err(CommandError::conflict("导入提交意图与当前来源不一致"));
        }
        Ok(())
    }
}
