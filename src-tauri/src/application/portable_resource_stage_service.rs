use super::{
    export_safety_service::ExportSafetyService, portable_snapshot_service::PortableSnapshotService,
};
use crate::{
    domain::{
        CommandError, ErrorCode, portable_import::PortableImportPlan,
        portable_preview::fingerprint, portable_resource_stage::PortableResourceStagePlan,
        portable_snapshot::PortableSnapshot,
    },
    platform::{
        AppPaths, credential::CredentialStore, filesystem::sha256_bytes,
        portable_resource_stage::ResourceStageWorkspace,
    },
    repository::Database,
};
use std::collections::BTreeMap;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeroize::Zeroize;

pub(crate) struct PortableResourceStageService;
impl PortableResourceStageService {
    pub fn prepare(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        operation_id: Uuid,
        local: &PortableSnapshot,
        target: &PortableImportPlan,
        resource_map: &BTreeMap<String, Vec<u8>>,
        cancel: &CancellationToken,
    ) -> Result<PortableResourceStagePlan, CommandError> {
        checkpoint(cancel)?;
        let credential_guard = database.credential_write_lock.try_lock().map_err(|_| {
            CommandError::new(ErrorCode::LockBusy, "凭据正在变更，请稍后暂存导入资源")
        })?;
        let safety = ExportSafetyService::new(database, store, cancel, &credential_guard)?;
        let candidate = PortableResourceStagePlan::build(
            operation_id,
            local,
            target,
            fingerprint(&database.export_credential_inventory()?)?,
        )?;
        safety.guard.inspect_json(
            &serde_json::to_value(&candidate)
                .map_err(|_| CommandError::internal("资源暂存计划检查编码失败"))?,
        )?;
        // 完整检查全部所选字节后才登记计划、创建资源文件；不持久化未选择的资源。
        for skill in &candidate.skill_list {
            for file in &skill.file_list {
                checkpoint(cancel)?;
                let content = resource_map
                    .get(&file.source.archive_path(skill.skill_id))
                    .ok_or_else(|| CommandError::invalid("所选资源缺少已核验字节"))?;
                if content.len() as u64 != file.source.size
                    || sha256_bytes(content) != file.source.sha256
                {
                    return Err(CommandError::new(
                        ErrorCode::ExternalModified,
                        "资源内容与所选清单不一致",
                    ));
                }
                safety.guard.inspect_bytes(content)?;
            }
        }
        verify_source(database, paths, &candidate, cancel)?;
        safety.verify(cancel)?;
        let plan = database.begin_portable_resource_stage(&candidate)?;
        Self::run(database, paths, plan, Some(resource_map), &safety, cancel)
    }

    pub fn resume(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        operation_id: Uuid,
        cancel: &CancellationToken,
    ) -> Result<PortableResourceStagePlan, CommandError> {
        let credential_guard = database.credential_write_lock.try_lock().map_err(|_| {
            CommandError::new(ErrorCode::LockBusy, "凭据正在变更，请稍后恢复资源暂存")
        })?;
        let plan = database.portable_resource_stage_plan(operation_id)?;
        let safety = ExportSafetyService::new(database, store, cancel, &credential_guard).and_then(
            |safety| {
                safety.guard.inspect_json(
                    &serde_json::to_value(&plan)
                        .map_err(|_| CommandError::internal("资源暂存计划检查编码失败"))?,
                )?;
                Ok(safety)
            },
        );
        let safety = match safety {
            Ok(safety) => safety,
            Err(error) => {
                database.finish_portable_resource_stage(operation_id, Some(&error))?;
                return Err(error);
            }
        };
        Self::run(database, paths, plan, None, &safety, cancel)
    }

    fn run(
        database: &Database,
        paths: &AppPaths,
        mut plan: PortableResourceStagePlan,
        resource_map: Option<&BTreeMap<String, Vec<u8>>>,
        safety: &ExportSafetyService<'_>,
        cancel: &CancellationToken,
    ) -> Result<PortableResourceStagePlan, CommandError> {
        let preflight = checkpoint(cancel)
            .and_then(|()| database.portable_resource_stage_checkpoint(plan.operation_id))
            .and_then(|()| verify_source(database, paths, &plan, cancel));
        if let Err(error) = preflight {
            database.finish_portable_resource_stage(plan.operation_id, Some(&error))?;
            return Err(error);
        }
        let mut workspace = match ResourceStageWorkspace::open(paths, &plan) {
            Ok(workspace) => workspace,
            Err(error) => {
                database.finish_portable_resource_stage(plan.operation_id, Some(&error))?;
                return Err(error);
            }
        };
        let attempted = (|| {
            for skill in &mut plan.skill_list {
                for file in &mut skill.file_list {
                    checkpoint(cancel)?;
                    database.portable_resource_stage_checkpoint(plan.operation_id)?;
                    let content = resource_map
                        .and_then(|map| map.get(&file.source.archive_path(skill.skill_id)))
                        .map(Vec::as_slice);
                    // 一份资源的临时写入、原子发布及进度登记之间不强行取消。
                    let staged = workspace.ensure_file(skill.skill_id, file, content)?;
                    safety.guard.inspect_bytes(staged.bytes())?;
                    database.mark_portable_resource_staged(
                        plan.operation_id,
                        skill.skill_id,
                        file,
                    )?;
                    file.is_ready = true;
                }
            }
            workspace.verify_inventory(&plan)?;
            for skill in &plan.skill_list {
                for file in &skill.file_list {
                    checkpoint(cancel)?;
                    let content = workspace.read_file(skill.skill_id, file)?;
                    safety.guard.inspect_bytes(content.bytes())?;
                }
            }
            verify_source(database, paths, &plan, cancel)?;
            safety.verify(cancel)?;
            checkpoint(cancel)?;
            database.portable_resource_stage_checkpoint(plan.operation_id)
        })();
        // workspace 的预算锁覆盖最终状态事务；ready 仅表示可核验的暂存来源。
        database.finish_portable_resource_stage(plan.operation_id, attempted.as_ref().err())?;
        attempted?;
        Ok(plan)
    }
}

fn verify_source(
    database: &Database,
    paths: &AppPaths,
    plan: &PortableResourceStagePlan,
    cancel: &CancellationToken,
) -> Result<(), CommandError> {
    let mut current = PortableSnapshotService::capture(database, paths, cancel, |_, _| {})?;
    for content in current.resource_map.values_mut() {
        content.zeroize();
    }
    if fingerprint(&current.snapshot)? != plan.source_snapshot_sha256 {
        return Err(CommandError::new(
            ErrorCode::ExternalModified,
            "资源暂存的本机快照已变化，请重新预览",
        ));
    }
    Ok(())
}

fn checkpoint(cancel: &CancellationToken) -> Result<(), CommandError> {
    if cancel.is_cancelled() {
        Err(CommandError::new(
            ErrorCode::Cancelled,
            "资源暂存已取消，已保存文件继续保留",
        ))
    } else {
        Ok(())
    }
}
