use super::{
    export_safety_service::ExportSafetyService,
    portable_preview_service::{PortablePreviewStore, attach_reassociations},
    portable_snapshot_service::{PortableSnapshotContent, PortableSnapshotService},
};
use crate::{
    domain::{
        CommandError, ErrorCode,
        portable_import::{PortableImportPlan, PortableImportPlanRequest},
        portable_preview::{
            PortableObjectKind, PortablePreviewItem, PortablePreviewQuery, compare_snapshots,
            fingerprint,
        },
    },
    platform::{AppPaths, credential::CredentialStore, filesystem::sha256_bytes},
    repository::Database,
};
use std::collections::BTreeMap;
use tokio_util::sync::CancellationToken;

/// 只在当前调用内持有核验后的完整内容；不是已提交或可跨重启恢复的导入收据。
pub(crate) struct PortableImportPreparation {
    pub incoming_snapshot: crate::domain::portable_snapshot::PortableSnapshot,
    pub content: PortableSnapshotContent,
    pub plan_sha256: String,
    pub selection_sha256: String,
    pub selected_item_list: Vec<PortablePreviewItem>,
}

pub(crate) struct PortableImportService;
impl PortableImportService {
    pub fn prepare(
        database: &Database,
        paths: &AppPaths,
        credentials: &dyn CredentialStore,
        previews: &PortablePreviewStore,
        request: &PortableImportPlanRequest,
        archive: &[u8],
        cancel: &CancellationToken,
    ) -> Result<PortableImportPreparation, CommandError> {
        request.validate()?;
        checkpoint(cancel)?;
        let query = PortablePreviewQuery {
            operation_id: request.preview_operation_id,
            cursor: None,
            limit: 1,
            kind: None,
            state: None,
        };
        let preview = previews.page(&query)?;
        if preview.archive_sha256 != request.archive_sha256
            || preview.preview_sha256 != request.expected_preview_sha256
            || preview.local_snapshot_sha256 != request.expected_local_snapshot_sha256
        {
            return Err(changed());
        }
        let credential_guard = database
            .credential_write_lock
            .try_lock()
            .map_err(|_| CommandError::new(ErrorCode::LockBusy, "凭据正在变更，请稍后准备导入"))?;
        let safety = ExportSafetyService::new(database, credentials, cancel, &credential_guard)?;
        let (manifest, mut incoming) =
            PortableSnapshotService::decode(archive, &request.archive_sha256, cancel)?;
        if manifest.manifest_sha256 != preview.manifest_sha256
            || manifest.snapshot_id != preview.snapshot_id
        {
            return Err(changed());
        }
        let inventory = database.portable_preview_credentials()?;
        let credential_hash = fingerprint(&inventory)?;
        let mut local = PortableSnapshotService::capture(database, paths, cancel, |_, _| {})?;
        let local_hash = fingerprint(&local.snapshot)?;
        if local_hash != request.expected_local_snapshot_sha256 {
            return Err(changed());
        }
        let mut item_list = compare_snapshots(&incoming.snapshot, &local.snapshot)?;
        attach_reassociations(
            &mut item_list,
            &incoming.snapshot,
            &local.snapshot,
            &inventory,
        )?;
        if fingerprint(&(
            &request.archive_sha256,
            &manifest.manifest_sha256,
            &local_hash,
            &credential_hash,
            &item_list,
        ))? != request.expected_preview_sha256
        {
            return Err(changed());
        }
        // 即便对象选择保留本机，也不接受夹带凭据的归档作为后续恢复/暂存输入。
        safety.guard.inspect_json(
            &serde_json::to_value(&incoming.snapshot)
                .map_err(|_| CommandError::internal("导入内容检查编码失败"))?,
        )?;
        for content in incoming.resource_map.values() {
            checkpoint(cancel)?;
            safety.guard.inspect_bytes(content)?;
        }
        let plan = PortableImportPlan::build(
            &incoming.snapshot,
            &local.snapshot,
            &request.selection_list,
        )?;
        let mut resource_map = BTreeMap::new();
        for skill in &plan.snapshot.skill_list {
            let source = if plan
                .applied_key_set
                .contains(&(PortableObjectKind::Skill, skill.id.to_string()))
            {
                &mut incoming.resource_map
            } else {
                &mut local.resource_map
            };
            for file in &skill.file_list {
                checkpoint(cancel)?;
                let path = file.archive_path(skill.id);
                let content = source.remove(&path).ok_or_else(changed)?;
                if content.len() as u64 != file.size || sha256_bytes(&content) != file.sha256 {
                    return Err(changed());
                }
                resource_map.insert(path, content);
            }
        }
        safety.guard.inspect_json(
            &serde_json::to_value(&plan.snapshot)
                .map_err(|_| CommandError::internal("导入内容检查编码失败"))?,
        )?;
        for content in resource_map.values() {
            checkpoint(cancel)?;
            safety.guard.inspect_bytes(content)?;
        }
        let final_snapshot = PortableSnapshotService::capture(database, paths, cancel, |_, _| {})?;
        if fingerprint(&final_snapshot.snapshot)? != local_hash
            || fingerprint(&database.portable_preview_credentials()?)? != credential_hash
        {
            return Err(changed());
        }
        safety.verify(cancel)?;
        previews.page(&query)?;
        checkpoint(cancel)?;
        let selected_item_list = item_list
            .into_iter()
            .filter(|item| {
                plan.applied_key_set
                    .contains(&(item.kind, item.identity.clone()))
            })
            .collect();
        // 这里只返回内存计划；发布与提交由独立的审查授权及可恢复编排入口执行。
        Ok(PortableImportPreparation {
            incoming_snapshot: incoming.snapshot,
            content: PortableSnapshotContent {
                snapshot: plan.snapshot,
                resource_map,
            },
            plan_sha256: fingerprint(&(
                &request.archive_sha256,
                &request.expected_preview_sha256,
                &plan.plan_sha256,
                &credential_hash,
            ))?,
            selection_sha256: plan.selection_sha256,
            selected_item_list,
        })
    }
}

fn changed() -> CommandError {
    CommandError::new(
        ErrorCode::ExternalModified,
        "导入归档、预览或本机配置已变化，请重新预览",
    )
}
fn checkpoint(cancel: &CancellationToken) -> Result<(), CommandError> {
    if cancel.is_cancelled() {
        Err(CommandError::new(
            ErrorCode::Cancelled,
            "快照导入准备已取消",
        ))
    } else {
        Ok(())
    }
}
