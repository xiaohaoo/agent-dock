use super::export_safety_service::ExportSafetyService;
use super::portable_snapshot_service::{
    PortableSnapshotArchive, PortableSnapshotContent, PortableSnapshotService,
};
use crate::{
    domain::{CommandError, ErrorCode, portable_export::*, unix_millis},
    platform::{AppPaths, credential::CredentialStore},
    repository::Database,
};
use sha2::{Digest, Sha256};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Clone, Default)]
pub(crate) struct PortableExportRuntime {
    active: Arc<Mutex<Option<(Uuid, CancellationToken)>>>,
}
pub(crate) struct ExportLease {
    runtime: PortableExportRuntime,
    operation_id: Uuid,
    cancel: CancellationToken,
}
impl PortableExportRuntime {
    pub fn reserve(&self, operation_id: Uuid) -> Result<ExportLease, CommandError> {
        validate_id(operation_id)?;
        let mut active = self.active.lock().map_err(|_| unavailable())?;
        if active.is_some() {
            return Err(CommandError::new(
                ErrorCode::LockBusy,
                "已有完整快照导出任务运行，请等待或取消",
            ));
        }
        let cancel = CancellationToken::new();
        *active = Some((operation_id, cancel.clone()));
        Ok(ExportLease {
            runtime: self.clone(),
            operation_id,
            cancel,
        })
    }
    pub fn cancel_registered(&self, operation_id: Uuid) -> Result<(), CommandError> {
        if let Some((id, cancel)) = self.active.lock().map_err(|_| unavailable())?.as_ref() {
            if *id == operation_id {
                cancel.cancel();
            }
        }
        Ok(())
    }
}
impl Drop for ExportLease {
    fn drop(&mut self) {
        if let Ok(mut active) = self.runtime.active.lock() {
            if active
                .as_ref()
                .is_some_and(|(id, _)| *id == self.operation_id)
            {
                *active = None;
            }
        }
    }
}
impl ExportLease {
    pub(crate) fn cancellation(
        &self,
        operation_id: Uuid,
    ) -> Result<CancellationToken, CommandError> {
        if self.operation_id != operation_id {
            return Err(CommandError::invalid("上传操作与导出租约不匹配"));
        }
        Ok(self.cancel.clone())
    }
    fn run<T>(
        &self,
        database: &Database,
        action: &str,
        build: impl FnOnce(&CancellationToken) -> Result<(T, PortableExportReceipt), CommandError>,
    ) -> Result<T, CommandError> {
        database.portable_export_prepare(self.operation_id, action)?;
        let attempted = database
            .portable_export_progress(self.operation_id, 1)
            .and_then(|_| checkpoint(&self.cancel))
            .and_then(|_| build(&self.cancel))
            .and_then(|value| {
                checkpoint(&self.cancel)?;
                Ok(value)
            });
        match attempted {
            Ok((value, receipt)) => {
                database.portable_export_finish(self.operation_id, Some(&receipt), None)?;
                Ok(value)
            }
            Err(mut error) => {
                database.portable_export_finish(self.operation_id, None, Some(&error))?;
                error.operation_id = Some(self.operation_id);
                Err(error)
            }
        }
    }
}

pub(crate) struct PortableExportService;
impl PortableExportService {
    pub fn review(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        lease: ExportLease,
    ) -> Result<PortableExportReview, CommandError> {
        // 与应用内凭据变更互斥到终态提交；外部密钥链修改仍需前后核对。
        let credential_guard = database
            .credential_write_lock
            .try_lock()
            .map_err(|_| CommandError::new(ErrorCode::LockBusy, "凭据正在变更，请稍后导出"))?;
        lease.run(database, "portable_export_review", |cancel| {
            let content = capture_checked(database, paths, store, &credential_guard, cancel)?;
            database.portable_export_progress(lease.operation_id, 2)?;
            let snapshot = &content.snapshot;
            let created_at = unix_millis()?;
            let review = PortableExportReview {
                operation_id: lease.operation_id,
                content_sha256: content_hash(&content)?,
                object_count: [
                    snapshot.provider_list.len(),
                    snapshot.tool_binding_list.len(),
                    snapshot.tool_provider_binding_list.len(),
                    snapshot.mcp_list.len(),
                    snapshot.prompt_list.len(),
                    snapshot.skill_repo_list.len(),
                    snapshot.skill_list.len(),
                    snapshot.project_list.len(),
                    snapshot.pricing_list.len(),
                    snapshot.routing_list.len(),
                ]
                .iter()
                .sum::<usize>() as u32,
                resource_count: content.resource_map.len() as u32,
                resource_bytes: content
                    .resource_map
                    .values()
                    .map(|value| value.len() as u64)
                    .sum(),
                created_at,
                expires_at: created_at + 600_000,
            };
            Ok((review.clone(), PortableExportReceipt::Review(review)))
        })
    }

    pub fn download(
        database: &Database,
        paths: &AppPaths,
        store: &dyn CredentialStore,
        lease: ExportLease,
        request: &PortableExportRequest,
    ) -> Result<PortableSnapshotArchive, CommandError> {
        request.validate()?;
        if request.operation_id != lease.operation_id {
            return Err(CommandError::invalid("导出操作归属不匹配"));
        }
        let credential_guard = database
            .credential_write_lock
            .try_lock()
            .map_err(|_| CommandError::new(ErrorCode::LockBusy, "凭据正在变更，请稍后导出"))?;
        lease.run(database, "portable_export_download", |cancel| {
            let review = database.portable_export_review_receipt(request.review_operation_id)?;
            if review.content_sha256 != request.expected_content_sha256 {
                return Err(changed());
            }
            let content = capture_checked(database, paths, store, &credential_guard, cancel)?;
            if content_hash(&content)? != review.content_sha256 {
                return Err(changed());
            }
            database.portable_export_review_receipt(request.review_operation_id)?;
            database.portable_export_progress(lease.operation_id, 2)?;
            let archive = PortableSnapshotService::encode(&content, cancel)?;
            let receipt = PortableExportReceipt::Download {
                review_operation_id: review.operation_id,
                archive_sha256: archive.archive_sha256.clone(),
                manifest_sha256: archive.manifest_sha256.clone(),
                snapshot_id: archive.snapshot_id,
                file_size: archive.archive.len() as u64,
            };
            Ok((archive, receipt))
        })
    }
}

pub(crate) fn capture_checked(
    database: &Database,
    paths: &AppPaths,
    store: &dyn CredentialStore,
    credential_guard: &std::sync::MutexGuard<'_, ()>,
    cancel: &CancellationToken,
) -> Result<PortableSnapshotContent, CommandError> {
    checkpoint(cancel)?;
    let safety = ExportSafetyService::new(database, store, cancel, credential_guard)?;
    let content = PortableSnapshotService::capture(database, paths, cancel, |_, _| {})?;
    checkpoint(cancel)?;
    safety
        .guard
        .inspect_json(&serde_json::to_value(&content.snapshot).map_err(|_| unavailable())?)?;
    for (path, byte_array) in &content.resource_map {
        checkpoint(cancel)?;
        safety.guard.inspect_bytes(path.as_bytes())?;
        safety.guard.inspect_bytes(byte_array)?;
    }
    safety.verify(cancel)?;
    Ok(content)
}

pub(crate) fn content_hash(content: &PortableSnapshotContent) -> Result<String, CommandError> {
    let mut digest = Sha256::new();
    digest.update(b"portable-export-review/1\0");
    digest.update(serde_json::to_vec(&content.snapshot).map_err(|_| unavailable())?);
    Ok(format!("{:x}", digest.finalize()))
}
fn checkpoint(cancel: &CancellationToken) -> Result<(), CommandError> {
    if cancel.is_cancelled() {
        Err(CommandError::new(
            ErrorCode::Cancelled,
            "完整快照导出已取消",
        ))
    } else {
        Ok(())
    }
}
fn unavailable() -> CommandError {
    CommandError::internal("完整快照导出状态不可用")
}
fn changed() -> CommandError {
    CommandError::new(
        ErrorCode::ExternalModified,
        "导出审查后内容或凭据已变化，请重新生成清单并确认",
    )
}
