use super::{CommandError, ErrorCode, Page, ToolId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupView {
    pub backup_id: Uuid,
    pub backup_type: String,
    pub operation_id: Option<Uuid>,
    pub source_path_id: Option<String>,
    pub content_hash: String,
    pub file_size: u64,
    pub storage_format: String,
    pub key_wrap_mode: String,
    pub verified_at: Option<i64>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BackupListRequest {
    pub cursor: Option<String>,
    pub limit: u32,
    pub backup_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BackupCreateRequest {
    pub operation_id: Uuid,
    pub backup_type: String,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BackupCleanupRequest {
    pub operation_id: Uuid,
    pub confirm: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupCleanupResult {
    pub operation_id: Uuid,
    pub removed_count: u64,
    pub removed_bytes: u64,
    pub remaining_bytes: u64,
    pub protected_count: u64,
    pub failed_count: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolBackupCleanupResult {
    pub operation_id: Uuid,
    pub removed_count: u64,
    pub removed_bytes: u64,
    pub remaining_bytes: u64,
    pub protected_count: u64,
    pub failed_count: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupStorageUsage {
    pub total_bytes: u64,
    pub file_count: u64,
    pub issue_count: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseRecoveryCandidate {
    pub backup_id: Uuid,
    pub relative_path: String,
    pub content_hash: Option<String>,
    pub file_size: u64,
    pub created_at: i64,
    pub status: String,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DatabaseRecoveryRequest {
    pub operation_id: Uuid,
    pub backup_id: Uuid,
    pub target: String,
    pub confirm: bool,
}

impl DatabaseRecoveryRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4
            || self.backup_id.get_version_num() != 4
            || self.target != "primary_database"
            || !self.confirm
        {
            return Err(CommandError::invalid(
                "数据库恢复需要 UUID v4、primary_database 目标和明确确认",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseRecoveryResult {
    pub operation_id: Uuid,
    pub backup_id: Uuid,
    pub status: String,
    pub requires_restart: bool,
    pub candidate_hash: String,
    pub quarantined: bool,
}

#[derive(Debug, Clone)]
pub struct DatabaseBackupCleanupCandidate {
    pub backup_id: Uuid,
    pub relative_path: String,
    pub content_hash: String,
    pub file_size: u64,
    pub created_at: i64,
    pub protected: bool,
}

impl BackupCreateRequest {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.operation_id.get_version_num() != 4
            || !self.confirm
            || self.backup_type != "database"
        {
            return Err(CommandError::invalid(
                "当前只允许创建数据库恢复点，并需要明确确认",
            ));
        }
        Ok(())
    }
}

pub type BackupPage = Page<BackupView>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolRestorePointKind {
    ToolFirstWrite,
    ToolTakeover,
    OperationRollback,
}

impl ToolRestorePointKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ToolFirstWrite => "tool_first_write",
            Self::ToolTakeover => "tool_takeover",
            Self::OperationRollback => "operation_rollback",
        }
    }
}

/// pending 中只保存恢复点身份和密文指纹，禁止加入原文、绝对源路径或源哈希。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolRestorePointPlan {
    pub backup_id: Uuid,
    pub backup_type: ToolRestorePointKind,
    pub operation_id: Uuid,
    pub tool_id: ToolId,
    pub path_id: String,
    pub keychain_ref: super::credential::CredentialRef,
    pub envelope_hash: Option<String>,
    pub file_size: Option<u64>,
}

impl ToolRestorePointPlan {
    pub fn new(
        operation_id: Uuid,
        tool_id: ToolId,
        path_id: String,
        backup_type: ToolRestorePointKind,
    ) -> Self {
        let backup_id = Uuid::new_v4();
        Self {
            backup_id,
            backup_type,
            operation_id,
            tool_id,
            path_id,
            keychain_ref: super::credential::CredentialRef {
                service: "agent-dock".into(),
                account: format!("backup/{backup_id}/{}", Uuid::new_v4()),
            },
            envelope_hash: None,
            file_size: None,
        }
    }

    pub fn validate(&self) -> Result<(), CommandError> {
        let prefix = format!("backup/{}/", self.backup_id);
        // Skill 身份包含完整相对路径，沿用其既有预算；普通配置ID保持160字节限制。
        let is_valid_path = match self
            .path_id
            .strip_prefix(&format!("{}.skill.", self.tool_id.as_str()))
        {
            Some(suffix) => suffix
                .split_once('.')
                .is_some_and(|(skill_id, relative_path)| {
                    Uuid::parse_str(skill_id)
                        .is_ok_and(|id| !id.is_nil() && id.to_string() == skill_id)
                        && relative_path.is_ascii()
                        && super::portable_snapshot::validate_relative_path(relative_path).is_ok()
                }),
            None => {
                self.path_id.len() <= 160
                    && self
                        .path_id
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
            }
        };
        if self.backup_id.get_version_num() != 4
            || self.operation_id.get_version_num() != 4
            || !self
                .path_id
                .starts_with(&format!("{}.", self.tool_id.as_str()))
            || !is_valid_path
            || self.keychain_ref.service != "agent-dock"
            || !self
                .keychain_ref
                .account
                .strip_prefix(&prefix)
                .is_some_and(|generation| {
                    Uuid::parse_str(generation)
                        .is_ok_and(|id| id.get_version_num() == 4 && id.to_string() == generation)
                })
            || self.envelope_hash.is_some() != self.file_size.is_some()
            || self.envelope_hash.as_ref().is_some_and(|hash| {
                hash.len() != 64
                    || !hash
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
            || self
                .file_size
                .is_some_and(|size| size > 64 * 1024 * 1024 + 64 * 1024 || size < 82)
        {
            return Err(CommandError::new(
                ErrorCode::BackupUnavailable,
                "恢复点计划无效，已停止写入",
            ));
        }
        Ok(())
    }

    pub fn relative_path(&self) -> String {
        format!("backups/encrypted/{}.adbk", self.backup_id)
    }
}
