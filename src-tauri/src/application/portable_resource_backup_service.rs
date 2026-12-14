use crate::{
    domain::{
        CommandError, ErrorCode, portable_import::PortableImportPlan,
        portable_resource_backup::PortableResourceBackupPlan, portable_snapshot::*,
    },
    platform::{
        AppPaths, backup, credential::CredentialStore, filesystem::sha256_bytes,
        portable_resource_backup, snapshot_resources,
    },
    repository::Database,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeroize::Zeroize;

pub(crate) struct PortableResourceBackupService;
impl PortableResourceBackupService {
    pub fn prepare(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        operation_id: Uuid,
        local: &PortableSnapshot,
        target: &PortableImportPlan,
        cancel: &CancellationToken,
    ) -> Result<PortableResourceBackupPlan, CommandError> {
        let candidate = PortableResourceBackupPlan::build(operation_id, local, target)?;
        let _guard = database
            .backup_write_lock
            .try_lock()
            .map_err(|_| CommandError::new(ErrorCode::LockBusy, "备份正在执行"))?;
        let plan = database.begin_portable_resource_backups(&candidate)?;
        Self::run(database, paths, store, plan, cancel)
    }

    pub fn resume(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        operation_id: Uuid,
        cancel: &CancellationToken,
    ) -> Result<PortableResourceBackupPlan, CommandError> {
        let _guard = database
            .backup_write_lock
            .try_lock()
            .map_err(|_| CommandError::new(ErrorCode::LockBusy, "备份正在执行"))?;
        Self::run(
            database,
            paths,
            store,
            database.portable_resource_backup_plan(operation_id)?,
            cancel,
        )
    }

    fn run(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        mut plan: PortableResourceBackupPlan,
        cancel: &CancellationToken,
    ) -> Result<PortableResourceBackupPlan, CommandError> {
        let attempted = (|| {
            checkpoint(database, plan.operation_id, cancel)?;
            verify_sources(paths, &plan)?;
            let usage = backup::storage_usage(paths);
            if usage.issue_count != 0
                || usage.total_bytes > 2 * 1024 * 1024 * 1024
                || (usage.total_bytes == 2 * 1024 * 1024 * 1024
                    && plan
                        .file_list
                        .iter()
                        .any(|file| file.envelope_sha256.is_none()))
            {
                return Err(CommandError::new(
                    ErrorCode::BackupUnavailable,
                    "备份目录占用或完整性无法通过预检",
                ));
            }
            let mut remaining_bytes = 2 * 1024 * 1024 * 1024 - usage.total_bytes;
            for index in 0..plan.file_list.len() {
                checkpoint(database, plan.operation_id, cancel)?;
                let mut file = plan.file_list[index].clone();
                let generated = if file.envelope_sha256.is_none() {
                    let generated =
                        portable_resource_backup::generate(paths, store, plan.operation_id, &file)?;
                    file.envelope_sha256 = Some(sha256_bytes(&generated.envelope));
                    file.envelope_size = Some(generated.envelope.len() as u64);
                    database.seal_portable_resource_backup(plan.operation_id, &file)?;
                    Some(generated)
                } else {
                    None
                };
                // 单份密文从密钥写入到原子发布及索引登记期间不强行取消。
                portable_resource_backup::ensure_published(
                    paths,
                    store,
                    plan.operation_id,
                    &file,
                    generated.as_ref(),
                    &mut remaining_bytes,
                )?;
                database.commit_portable_resource_backup(plan.operation_id, &file)?;
                file.is_ready = true;
                plan.file_list[index] = file;
            }
            verify_sources(paths, &plan)?;
            checkpoint(database, plan.operation_id, cancel)?;
            Ok(())
        })();
        database.finish_portable_resource_backups(plan.operation_id, attempted.as_ref().err())?;
        attempted?;
        Ok(plan)
    }
}

fn checkpoint(
    database: &Database,
    operation_id: Uuid,
    cancel: &CancellationToken,
) -> Result<(), CommandError> {
    if cancel.is_cancelled() {
        return Err(CommandError::new(
            ErrorCode::Cancelled,
            "资源恢复点准备已取消",
        ));
    }
    database.portable_resource_backup_checkpoint(operation_id)
}
fn verify_sources(paths: &AppPaths, plan: &PortableResourceBackupPlan) -> Result<(), CommandError> {
    for source in &plan.source_list {
        let mut captured = snapshot_resources::capture_skill(
            paths,
            source.skill_id,
            &source.content_hash,
            MAX_RESOURCE_FILES,
            MAX_RESOURCE_BYTES,
            || Ok(()),
        )?;
        for body in captured.content_map.values_mut() {
            body.zeroize();
        }
        if captured.file_list != source.file_list {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "资源恢复点源清单已变化",
            ));
        }
    }
    Ok(())
}
