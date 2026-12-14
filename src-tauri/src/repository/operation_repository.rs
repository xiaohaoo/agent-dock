use super::{Database, provider_repository::decode};
use crate::domain::{CommandError, ErrorCode, operation::*, sync::*};
use crate::{domain::OperationFileState, platform::filesystem};
use rusqlite::OptionalExtension;
use std::path::Path;
use uuid::Uuid;

impl Database {
    pub fn request_operation_cancel(
        &self,
        operation_id: Uuid,
    ) -> Result<OperationStatusResponse, CommandError> {
        self.transaction(|transaction| {
            let batch_owned:bool=transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1 AND operation_kind='cli' AND (json_extract(cursor_json,'$.action')='cli_batch_upgrade_v1' OR json_extract(cursor_json,'$.batchOperationId') IS NOT NULL))",[operation_id.to_string()],|row|row.get(0))?;
            if batch_owned {return Err(CommandError::conflict("批次及其升级子任务须从原批次取消"));}
            let row: Option<(String, bool, bool)> = transaction
                .query_row(
                    "SELECT status,cancellable,cancel_requested FROM operations WHERE operation_id=?1",
                    [operation_id.to_string()],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            let Some((status, cancellable, cancel_requested)) = row else {
                return Err(CommandError::not_found("操作记录不存在"));
            };
            if !cancellable {
                return Err(CommandError::conflict("该操作当前不可取消"));
            }
            if !cancel_requested
                && matches!(
                    status.as_str(),
                    "accepted" | "running" | "transferring" | "indexing" | "publishing" | "recovery_required"
                )
            {
                let now = crate::domain::unix_millis()?;
                transaction.execute(
                    "UPDATE operations SET status='cancel_requested',phase='cancelling',cancel_requested=1,revision=revision+1,updated_at=?2 WHERE operation_id=?1 AND cancel_requested=0",
                    rusqlite::params![operation_id.to_string(), now],
                )?;
            }
            read_operation_status(transaction, operation_id)
        })
    }

    pub fn operation_status(&self, id: Uuid) -> Result<OperationStatusResponse, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        read_operation_status(&connection, id)
    }

    /// 返回仍需用户关注的数据库备份操作，供设置页展示恢复状态。
    pub fn pending_backup_operations(&self) -> Result<Vec<OperationStatusResponse>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare(
            "SELECT operation_id FROM operations WHERE operation_kind='backup' AND status IN ('accepted','running','cancel_requested','recovery_required') ORDER BY created_at,operation_id LIMIT 50",
        )?;
        let operation_id_list = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        operation_id_list
            .into_iter()
            .map(|value| {
                let operation_id = Uuid::parse_str(&value)
                    .map_err(|_| CommandError::internal("备份操作 ID 无效"))?;
                read_operation_status(&connection, operation_id)
            })
            .collect()
    }

    pub fn sync_status(&self, id: Uuid) -> Result<SyncStatusView, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let row = connection
            .query_row(
                "SELECT operation_kind,status,progress_current,progress_total,error_code,remote_etag,remote_manifest_hash,cursor_json FROM operations WHERE operation_id=?1",
                [id.to_string()],
                |row| {
                    let operation_kind: String = row.get(0)?;
                    let status: String = row.get(1)?;
                    let progress_current: u64 = row.get(2)?;
                    let progress_total: Option<u64> = row.get(3)?;
                    let error_code: Option<String> = row.get(4)?;
                    let cursor_json: String = row.get(7)?;
                    Ok((
                        operation_kind,
                        status,
                        progress_current,
                        progress_total,
                        error_code,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, Option<String>>(6)?,
                        cursor_json,
                    ))
                },
            )
            .optional()?;
        let Some((
            operation_kind,
            status,
            progress_current,
            progress_total,
            error_code,
            remote_etag,
            manifest_hash,
            cursor_json,
        )) = row
        else {
            return Err(CommandError::not_found("同步操作记录不存在"));
        };
        if operation_kind != "sync" {
            return Err(CommandError::not_found("同步操作记录不存在"));
        }
        let cursor: serde_json::Value = serde_json::from_str(&cursor_json)
            .map_err(|_| CommandError::internal("同步操作游标无法读取"))?;
        let direction = match cursor.get("direction") {
            None | Some(serde_json::Value::Null) => None,
            Some(value) => Some(match value.as_str() {
                Some("pull") => SyncDirection::Pull,
                Some("push") => SyncDirection::Push,
                Some("bidirectional") => SyncDirection::Bidirectional,
                _ => return Err(CommandError::internal("同步方向收据无效")),
            }),
        };
        let target_value = cursor.get("targetId").or_else(|| cursor.get("target_id"));
        let target_id = match target_value {
            None | Some(serde_json::Value::Null) => None,
            Some(value) => {
                let target_id = value
                    .as_str()
                    .filter(|value| {
                        !value.is_empty()
                            && value.len() <= 128
                            && value.chars().all(|character| {
                                character.is_ascii_alphanumeric() || "_-".contains(character)
                            })
                    })
                    .ok_or_else(|| CommandError::internal("同步目标标识收据无效"))?;
                Some(target_id.to_owned())
            }
        };
        let conflict_count = match cursor
            .get("conflictCount")
            .or_else(|| cursor.get("conflict_count"))
        {
            None => 0,
            Some(value) => value
                .as_u64()
                .and_then(|value| u32::try_from(value).ok())
                .ok_or_else(|| CommandError::internal("同步冲突数量无效"))?,
        };
        let phase = match cursor.get("phase") {
            None | Some(serde_json::Value::Null) => None,
            Some(value) => {
                let phase = value
                    .as_str()
                    .filter(|value| {
                        value.len() <= 64
                            && value
                                .chars()
                                .all(|character| character.is_ascii_graphic() || character == ' ')
                    })
                    .ok_or_else(|| CommandError::internal("同步阶段收据无效"))?;
                Some(phase.to_owned())
            }
        };
        let resumable = matches!(
            status.as_str(),
            "accepted" | "running" | "recovery_required"
        );
        let last_error = error_code.filter(|code| {
            serde_json::from_value::<ErrorCode>(serde_json::Value::String(code.clone())).is_ok()
        });
        Ok(SyncStatusView {
            sync_id: id,
            direction,
            target_id,
            status,
            remote_etag,
            manifest_hash,
            cursor_summary: SyncCursorSummary {
                phase,
                progress_current,
                progress_total,
                resumable,
            },
            conflict_count,
            last_error,
        })
    }
}

pub(crate) fn read_operation_status(
    connection: &rusqlite::Connection,
    id: Uuid,
) -> Result<OperationStatusResponse, CommandError> {
    read_operation_status_inner(connection, id, true)
}

/// 专用收据核验只读数据库，不访问 pending 中的外部文件路径。
pub(crate) fn read_operation_metadata(
    connection: &rusqlite::Connection,
    id: Uuid,
) -> Result<OperationStatusResponse, CommandError> {
    read_operation_status_inner(connection, id, false)
}

fn read_operation_status_inner(
    connection: &rusqlite::Connection,
    id: Uuid,
    inspect_files: bool,
) -> Result<OperationStatusResponse, CommandError> {
    let row = connection
        .query_row(
            "SELECT operation_kind,owner_kind,owner_id,status,phase,progress_current,progress_total,cancellable,cancel_requested,recovery_state,error_code,cleanup_status,remote_etag,remote_manifest_hash,cursor_json FROM operations WHERE operation_id=?1",
            [id.to_string()],
            |row| {
                let owner_id: Option<String> = row.get(2)?;
                let error: Option<String> = row.get(10)?;
                let cursor: serde_json::Value = serde_json::from_str(&row.get::<_, String>(14)?)
                    .map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            14,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })?;
                let revision = cursor
                    .get("result")
                    .and_then(|value| value.get("revision"))
                    .filter(|value| !value.is_null())
                    .map(|value| {
                        value.as_u64().ok_or_else(|| {
                            rusqlite::Error::FromSqlConversionFailure(
                                14,
                                rusqlite::types::Type::Text,
                                Box::new(std::io::Error::new(
                                    std::io::ErrorKind::InvalidData,
                                    "操作结果版本无效",
                                )),
                            )
                        })
                    })
                    .transpose()?;
                let parse_optional = |index: usize, value: Option<String>| {
                    value
                        .map(|value| serde_json::from_value(serde_json::Value::String(value)))
                        .transpose()
                        .map_err(|error| {
                            rusqlite::Error::FromSqlConversionFailure(
                                index,
                                rusqlite::types::Type::Text,
                                Box::new(error),
                            )
                        })
                };
                let status: OperationStatus = decode(row, 3)?;
                let result = match status {
                    OperationStatus::Committed => Some(OperationResult::Committed),
                    OperationStatus::NotPublished => Some(OperationResult::NotPublished),
                    OperationStatus::RolledBack => Some(OperationResult::RolledBack),
                    _ => None,
                };
                let mut file_list = Vec::new();
                let mut file_statement = connection.prepare(
                    "SELECT file_path,before_hash,after_hash,phase FROM pending_operation_files WHERE operation_id=?1 ORDER BY file_path",
                )?;
                let file_row_list = file_statement
                    .query_map([id.to_string()], |file_row| {
                        Ok((
                            file_row.get::<_, String>(0)?,
                            file_row.get::<_, Option<String>>(1)?,
                            file_row.get::<_, String>(2)?,
                            file_row.get::<_, String>(3)?,
                        ))
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                for (file_path, before_hash, after_hash, phase) in file_row_list {
                    let actual_hash = if inspect_files { filesystem::sha256_file(Path::new(&file_path)).ok() } else { None };
                    let state = match actual_hash.as_deref() {
                        Some(hash) if hash == after_hash => OperationFileState::After,
                        Some(hash) if before_hash.as_deref() == Some(hash) => {
                            OperationFileState::Before
                        }
                        Some(_) => OperationFileState::Conflict,
                        None => OperationFileState::Missing,
                    };
                    let state = if !inspect_files {
                        match phase.as_str() {
                            "published" => OperationFileState::Published,
                            "staged" => OperationFileState::Staged,
                            "recovery_required" => OperationFileState::RecoveryRequired,
                            _ => OperationFileState::Planned,
                        }
                    } else if matches!(phase.as_str(), "recovery_required") {
                        OperationFileState::RecoveryRequired
                    } else {
                        state
                    };
                    // 绝对路径不跨 IPC 暴露；契约相对标识保留原值便于恢复入口识别。
                    let path_id = if Path::new(&file_path).is_absolute() {
                        format!("path-{}", filesystem::sha256_bytes(file_path.as_bytes()))
                    } else {
                        file_path
                    };
                    file_list.push(crate::domain::OperationFileStatus {
                        path_id,
                        before_hash,
                        actual_hash,
                        after_hash,
                        state,
                    });
                }
                Ok(OperationStatusResponse {
                    operation_id: id,
                    operation_kind: decode(row, 0)?,
                    owner_kind: decode(row, 1)?,
                    owner_id: owner_id
                        .map(|value| Uuid::parse_str(&value))
                        .transpose()
                        .map_err(|error| {
                            rusqlite::Error::FromSqlConversionFailure(
                                2,
                                rusqlite::types::Type::Text,
                                Box::new(error),
                            )
                        })?,
                    status,
                    phase: Some(decode(row, 4)?),
                    result,
                    progress_current: row.get(5)?,
                    progress_total: row.get(6)?,
                    cancellable: row.get(7)?,
                    cancel_requested: row.get(8)?,
                    recovery_state: decode(row, 9)?,
                    error_code: parse_optional(10, error)?,
                    files: file_list,
                    revision,
                    cleanup_status: decode(row, 11)?,
                    remote_etag: row.get(12)?,
                    remote_manifest_hash: row.get(13)?,
                    runtime_status: RuntimeStatus::Unknown,
                })
            },
        )
        .optional()?;
    row.ok_or_else(|| CommandError::not_found("操作记录不存在"))
}
