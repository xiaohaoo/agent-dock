mod backup_repository;
mod cli_activation_repository;
pub(crate) use cli_activation_repository::{CliActivationPlan, CliActivationRecord};
mod cli_artifact_repository;
mod cli_batch_repository;
mod cli_install_repository;
pub(crate) mod config_operation_repository;
mod credential_repository;
mod database;
mod deep_link_repository;
mod incoming_cleanup_repository;
mod mcp_native_import_repository;
mod mcp_repository;
pub(crate) mod mcp_tool_sync_repository;
mod operation_repository;
mod portable_execution_repository;
mod portable_export_repository;
mod portable_import_repository;
mod portable_preview_repository;
mod portable_resource_backup_repository;
mod portable_resource_publish_repository;
mod portable_resource_stage_repository;
pub(crate) mod provider_probe_repository;
pub(crate) mod provider_qualification_repository;
pub(crate) use portable_resource_publish_repository::ResourcePublishRecord;
mod portable_snapshot_repository;
mod pricing_import_repository;
mod pricing_repository;
mod project_diff_repository;
mod project_provider_repository;
mod project_source_repository;
pub(crate) use project_source_repository::{
    ProjectPublicationSources, ProjectResourceContent, ProjectToolPublicationSource,
};
mod project_repository;
pub(crate) use project_repository::{
    ProjectApplyPlan, ProjectNativeReceipts, ProjectPublicationCheckpoint, ProjectPublicationFile,
    ProjectSkillOwnership,
};
mod project_resolution_repository;
mod prompt_repository;
pub(crate) mod prompt_sync_repository;
mod provider_preset_repository;
mod provider_repository;
mod provider_switch_repository;
pub(crate) mod quota_repository;
pub(crate) use provider_switch_repository::{DirectProviderFileReceipt, DirectProviderSource};
mod remote_archive_cleanup_repository;
mod remote_publication_repository;
mod restore_point_repository;
mod route_token_repository;
mod routing_aggregation_repository;
mod routing_alias_repository;
mod routing_log_repository;
mod routing_queue_repository;
mod routing_repository;
mod routing_restore_repository;
mod routing_resume_repository;
pub(crate) mod routing_takeover_repository;
mod s3_probe_repository;
mod session_export_repository;
mod session_navigation_repository;
mod session_repository;
mod settings_repository;
mod skill_recovery_repository;
mod skill_repository;
mod skill_sync_repository;
mod snapshot_read_repository;
mod snapshot_repository;
mod sync_archive_repository;
mod sync_execution_repository;
mod sync_target_repository;
mod tool_repository;
mod usage_repository;
mod webdav_probe_repository;
mod webdav_upload_repository;
pub(crate) use backup_repository::ToolBackupCleanupCandidate;
pub use database::Database;
pub(crate) use operation_repository::read_operation_metadata;
pub(crate) use operation_repository::read_operation_status;
pub(crate) use remote_publication_repository::PublicationLease;
pub(crate) use skill_recovery_repository::SkillRecoveryRecord;
pub(crate) use skill_repository::SkillUpdateSource;

pub(crate) fn skill_request_hash<T: serde::Serialize>(
    request: &T,
) -> Result<String, crate::domain::CommandError> {
    skill_repository::skill_request_hash(request)
}

mod snapshot_upload_repository;
