use super::Database;
use crate::{
    domain::{CommandError, ErrorCode, backup::*, unix_millis},
    platform::{
        AppPaths,
        filesystem::{self, FilePublishPlan, sha256_file},
    },
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use uuid::Uuid;

pub(crate) struct ToolBackupCleanupCandidate {
    pub backup_id: Uuid,
    pub backup_type: String,
    pub relative_path: String,
    pub content_hash: String,
    pub file_size: u64,
    pub created_at: i64,
    pub keychain_ref: crate::domain::credential::CredentialRef,
    pub protected: bool,
}

pub(crate) struct DatabaseBackupRecoveryCandidate {
    pub operation_id: Uuid,
    pub backup_id: Uuid,
    pub phase: String,
    pub stage_path: Option<String>,
    pub content_hash: Option<String>,
    pub file_size: Option<u64>,
    pub created_at: i64,
}

impl Database {
    pub(crate) fn pending_database_backup_recoveries(
        &self,
    ) -> Result<Vec<DatabaseBackupRecoveryCandidate>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare(
            "SELECT operation_id,cursor_json,phase,created_at FROM operations WHERE operation_kind='backup' AND status IN ('accepted','running','recovery_required') ORDER BY created_at,operation_id",
        )?;
        let row_list = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        row_list
            .into_iter()
            .map(|(operation_id, cursor_json, phase, created_at)| {
                let operation_id = Uuid::parse_str(&operation_id)
                    .map_err(|_| CommandError::internal("备份操作 ID 无效"))?;
                let cursor_value: serde_json::Value =
                    serde_json::from_str(&cursor_json).map_err(|_| {
                        CommandError::new(ErrorCode::BackupUnavailable, "备份恢复计划无效")
                    })?;
                let backup_id = cursor_value
                    .get("backupId")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|value| Uuid::parse_str(value).ok())
                    .filter(|value| value.get_version_num() == 4)
                    .ok_or_else(|| {
                        CommandError::new(ErrorCode::BackupUnavailable, "备份恢复计划缺少有效 ID")
                    })?;
                let stage_path = cursor_value
                    .get("stagePath")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
                let content_hash = cursor_value
                    .get("contentHash")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned);
                let file_size = cursor_value
                    .get("fileSize")
                    .and_then(serde_json::Value::as_u64);
                Ok(DatabaseBackupRecoveryCandidate {
                    operation_id,
                    backup_id,
                    phase,
                    stage_path,
                    content_hash,
                    file_size,
                    created_at,
                })
            })
            .collect()
    }

    pub(crate) fn complete_database_backup_recovery(
        &self,
        candidate: &DatabaseBackupRecoveryCandidate,
        content_hash: &str,
        file_size: u64,
    ) -> Result<(), CommandError> {
        let sqlite_file_size = sqlite_file_size(file_size)?;
        if candidate
            .content_hash
            .as_deref()
            .is_some_and(|expected| expected != content_hash)
            || candidate
                .file_size
                .is_some_and(|expected| expected != file_size)
        {
            return Err(CommandError::new(
                ErrorCode::BackupUnavailable,
                "数据库备份恢复文件与 operation 预期不一致",
            ));
        }
        self.transaction(|transaction| {
            let cursor_json: String = transaction.query_row(
                "SELECT cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='backup' AND status IN ('accepted','running','recovery_required')",
                [candidate.operation_id.to_string()],
                |row| row.get(0),
            )?;
            let cursor_value: serde_json::Value = serde_json::from_str(&cursor_json)
                .map_err(|_| CommandError::new(ErrorCode::BackupUnavailable, "备份恢复计划无效"))?;
            if cursor_value.get("backupId").and_then(serde_json::Value::as_str)
                != Some(candidate.backup_id.to_string().as_str())
            {
                return Err(CommandError::conflict("备份操作计划已变化"));
            }
            let backup_path = format!("backups/database/{}.db", candidate.backup_id);
            let existing: Option<(String, i64)> = transaction
                .query_row(
                    "SELECT content_hash,file_size FROM backup_records WHERE id=?1 AND backup_type='database' AND backup_path=?2",
                    params![candidate.backup_id.to_string(), backup_path],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            if let Some((existing_hash, existing_size)) = existing {
                if existing_hash != content_hash || existing_size != sqlite_file_size {
                    return Err(CommandError::new(
                        ErrorCode::BackupUnavailable,
                        "已登记备份与恢复文件不一致",
                    ));
                }
            } else {
                transaction.execute(
                    "INSERT INTO backup_records(id,backup_type,operation_id,source_path_id,backup_path,content_hash,file_size,storage_format,key_wrap_mode,verified_at,created_at) VALUES(?1,'database',?2,'config.db',?3,?4,?5,'plain','none',?6,?6)",
                    params![
                        candidate.backup_id.to_string(),
                        candidate.operation_id.to_string(),
                        backup_path,
                        content_hash,
                        sqlite_file_size,
                        candidate.created_at,
                    ],
                )?;
            }
            let now = unix_millis()?;
            transaction.execute(
                "UPDATE operations SET phase='completed',status='completed',recovery_state='completed',cursor_json=?2,completed_at=?3,updated_at=?3,error_code=NULL,error_message=NULL WHERE operation_id=?1",
                params![
                    candidate.operation_id.to_string(),
                    serde_json::json!({"backupId": candidate.backup_id, "phase": "completed"}).to_string(),
                    now,
                ],
            )?;
            Ok(())
        })
    }

    pub(crate) fn require_database_backup_recovery(
        &self,
        operation_id: Uuid,
        message: &str,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            transaction.execute(
                "UPDATE operations SET phase='recovery_required',status='recovery_required',recovery_state='required',cancellable=0,error_code='backup_unavailable',error_message=?2,completed_at=NULL,updated_at=?3 WHERE operation_id=?1 AND operation_kind='backup' AND status IN ('accepted','running','recovery_required')",
                params![operation_id.to_string(), message, unix_millis()?],
            )?;
            Ok(())
        })
    }

    pub fn database_backup_cleanup_candidates(
        &self,
    ) -> Result<Vec<DatabaseBackupCleanupCandidate>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare(
            "SELECT b.id,b.backup_path,b.content_hash,b.file_size,b.created_at,EXISTS(SELECT 1 FROM tool_snapshots t WHERE t.restore_backup_id=b.id) OR EXISTS(SELECT 1 FROM pending_operation_files f WHERE f.rollback_backup_id=b.id) FROM backup_records b WHERE b.backup_type='database' AND b.verified_at IS NOT NULL ORDER BY b.created_at DESC,b.id DESC",
        )?;
        let list = statement
            .query_map([], |row| {
                let id = Uuid::parse_str(&row.get::<_, String>(0)?).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        0,
                        rusqlite::types::Type::Text,
                        Box::new(error),
                    )
                })?;
                Ok(DatabaseBackupCleanupCandidate {
                    backup_id: id,
                    relative_path: row.get(1)?,
                    content_hash: row.get(2)?,
                    file_size: u64::try_from(row.get::<_, i64>(3)?).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            3,
                            rusqlite::types::Type::Integer,
                            Box::new(error),
                        )
                    })?,
                    created_at: row.get(4)?,
                    protected: row.get(5)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(list)
    }

    pub fn delete_database_backup_record(&self, backup_id: Uuid) -> Result<bool, CommandError> {
        self.transaction(|transaction| {
            let protected: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM tool_snapshots WHERE restore_backup_id=?1) OR EXISTS(SELECT 1 FROM pending_operation_files WHERE rollback_backup_id=?1)",
                [backup_id.to_string()],
                |row| row.get(0),
            )?;
            if protected {
                return Ok(false);
            }
            let changed = transaction.execute(
                "DELETE FROM backup_records WHERE id=?1 AND backup_type='database' AND verified_at IS NOT NULL",
                [backup_id.to_string()],
            )?;
            Ok(changed == 1)
        })
    }

    pub(crate) fn tool_backup_cleanup_candidates(
        &self,
    ) -> Result<Vec<ToolBackupCleanupCandidate>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare(
            "SELECT b.id,b.backup_type,b.backup_path,b.content_hash,b.file_size,b.created_at,b.keychain_ref_json,b.backup_type IN ('tool_first_write','tool_takeover') OR EXISTS(SELECT 1 FROM tool_snapshots t WHERE t.restore_backup_id=b.id) OR EXISTS(SELECT 1 FROM pending_operation_files f WHERE f.rollback_backup_id=b.id) OR EXISTS(SELECT 1 FROM operations o WHERE o.operation_id=b.operation_id AND ((o.operation_kind='sync' AND json_extract(o.cursor_json,'$.action')='portable_resource_backups') OR (o.operation_kind='skill_sync' AND json_extract(o.cursor_json,'$.action')='skill_native_sync'))) FROM backup_records b WHERE b.storage_format='encrypted' AND b.key_wrap_mode='keychain' AND b.backup_type IN ('tool_first_write','tool_takeover','operation_rollback') AND b.verified_at IS NOT NULL ORDER BY b.created_at DESC,b.id DESC",
        )?;
        let row_list = statement
            .query_map([], |row| {
                let backup_id = Uuid::parse_str(&row.get::<_, String>(0)?).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        0,
                        rusqlite::types::Type::Text,
                        Box::new(error),
                    )
                })?;
                let keychain_ref =
                    serde_json::from_str(&row.get::<_, String>(6)?).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            6,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })?;
                Ok(ToolBackupCleanupCandidate {
                    backup_id,
                    backup_type: row.get(1)?,
                    relative_path: row.get(2)?,
                    content_hash: row.get(3)?,
                    file_size: u64::try_from(row.get::<_, i64>(4)?).map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            4,
                            rusqlite::types::Type::Integer,
                            Box::new(error),
                        )
                    })?,
                    created_at: row.get(5)?,
                    keychain_ref,
                    protected: row.get(7)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(row_list)
    }

    pub(crate) fn delete_tool_backup_record(&self, backup_id: Uuid) -> Result<bool, CommandError> {
        self.transaction(|transaction| {
            let protected: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM backup_records WHERE id=?1 AND backup_type IN ('tool_first_write','tool_takeover')) OR EXISTS(SELECT 1 FROM tool_snapshots WHERE restore_backup_id=?1) OR EXISTS(SELECT 1 FROM pending_operation_files WHERE rollback_backup_id=?1) OR EXISTS(SELECT 1 FROM backup_records b JOIN operations o ON o.operation_id=b.operation_id WHERE b.id=?1 AND ((o.operation_kind='sync' AND json_extract(o.cursor_json,'$.action')='portable_resource_backups') OR (o.operation_kind='skill_sync' AND json_extract(o.cursor_json,'$.action')='skill_native_sync')))",
                [backup_id.to_string()],
                |row| row.get(0),
            )?;
            if protected {
                return Ok(false);
            }
            let changed = transaction.execute(
                "DELETE FROM backup_records WHERE id=?1 AND storage_format='encrypted' AND key_wrap_mode='keychain' AND backup_type='operation_rollback'",
                [backup_id.to_string()],
            )?;
            Ok(changed == 1)
        })
    }

    pub fn backup_schedule_state(&self) -> Result<(Option<i64>, i64), CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let latest_backup: Option<i64> = connection
            .query_row(
                "SELECT MAX(created_at) FROM backup_records WHERE backup_type='database' AND verified_at IS NOT NULL",
                [],
                |row| row.get(0),
            )?;
        // 备份自身会写入 operations；排除 backup 类型并只观察已提交业务操作，
        // 避免后台备份或清理动作再次触发 on_change 备份。
        let latest_operation: Option<i64> = connection.query_row(
            "SELECT MAX(updated_at) FROM operations WHERE operation_kind <> 'backup' AND status IN ('committed','completed')",
            [],
            |row| row.get(0),
        )?;
        Ok((latest_backup, latest_operation.unwrap_or(0)))
    }

    pub fn list_backups(&self, request: &BackupListRequest) -> Result<BackupPage, CommandError> {
        if !(1..=200).contains(&request.limit)
            || request
                .backup_type
                .as_ref()
                .is_some_and(|value| value.len() > 40)
        {
            return Err(CommandError::invalid("备份分页参数无效"));
        }
        let offset = request
            .cursor
            .as_deref()
            .unwrap_or("0")
            .parse::<u32>()
            .map_err(|_| CommandError::invalid("备份分页游标无效"))?;
        let next_offset = offset
            .checked_add(request.limit)
            .ok_or_else(|| CommandError::invalid("备份分页游标超出范围"))?;
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare("SELECT id,backup_type,operation_id,source_path_id,content_hash,file_size,storage_format,key_wrap_mode,verified_at,created_at FROM backup_records WHERE (?1 IS NULL OR backup_type=?1) ORDER BY created_at DESC,id DESC LIMIT ?2 OFFSET ?3")?;
        let item_list = statement
            .query_map(
                params![request.backup_type, request.limit + 1, offset],
                read_backup,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        let has_more = item_list.len() > request.limit as usize;
        let items = item_list.into_iter().take(request.limit as usize).collect();
        let next_cursor = has_more.then(|| next_offset.to_string());
        Ok(BackupPage {
            items,
            has_more,
            next_cursor,
        })
    }

    pub fn create_database_backup(
        &self,
        paths: &AppPaths,
        request: &BackupCreateRequest,
    ) -> Result<BackupView, CommandError> {
        let existing: Option<String> = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?
            .query_row(
                "SELECT cursor_json FROM operations WHERE operation_id=?1",
                [request.operation_id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        if existing.is_some() {
            return Err(CommandError::new(
                ErrorCode::OperationIdConflict,
                "备份操作 ID 已存在",
            ));
        }
        let now = unix_millis()?;
        let backup_id = Uuid::new_v4();
        let path = paths.database_backup_dir.join(format!("{backup_id}.db"));
        let temporary_path = FilePublishPlan::temporary_path_for(&path, request.operation_id)?;
        let temporary_name = temporary_path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| CommandError::invalid("数据库备份暂存名无效"))?;
        let initial_cursor = serde_json::json!({
            "backupId": backup_id,
            "phase": "preparing",
            "stagePath": format!("backups/database/{temporary_name}"),
        });
        self.transaction(|transaction| {
            transaction.execute(
                "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,cursor_json,created_at,updated_at) VALUES(?1,'backup','app','preparing','accepted',?2,?3,?3)",
                params![request.operation_id.to_string(), initial_cursor.to_string(), now],
            )?;
            Ok(())
        })?;
        if let Err(error) = filesystem::create_private_staging_file(&temporary_path) {
            let _ = self.transaction(|transaction| {
                transaction.execute(
                    "UPDATE operations SET phase='failed',status='failed',error_code='backup_failed',updated_at=?2 WHERE operation_id=?1",
                    params![request.operation_id.to_string(), unix_millis()?],
                )?;
                Ok(())
            });
            return Err(error);
        }
        let backup_result = (|| {
            let mut destination =
                Connection::open_with_flags(&temporary_path, OpenFlags::SQLITE_OPEN_READ_WRITE)
                    .map_err(|_| {
                        CommandError::new(ErrorCode::BackupFailed, "无法打开数据库备份暂存文件")
                    })?;
            destination.execute_batch("PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL;")?;
            {
                let connection = self
                    .connection
                    .lock()
                    .map_err(|_| CommandError::internal("数据库锁不可用"))?;
                let backup =
                    rusqlite::backup::Backup::new(&connection, &mut destination).map_err(|_| {
                        CommandError::new(ErrorCode::BackupFailed, "数据库一致性备份失败")
                    })?;
                backup
                    .run_to_completion(128, std::time::Duration::from_millis(10), None)
                    .map_err(|_| {
                        CommandError::new(ErrorCode::BackupFailed, "数据库一致性备份失败")
                    })?;
            }
            drop(destination);
            filesystem::remove_sqlite_sidecars(&temporary_path)?;
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&temporary_path)
                .and_then(|file| file.sync_all())
                .map_err(|_| CommandError::new(ErrorCode::BackupFailed, "无法刷新数据库备份"))?;
            let verify = rusqlite::Connection::open_with_flags(
                &temporary_path,
                OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .map_err(|_| CommandError::new(ErrorCode::BackupFailed, "无法打开数据库恢复点"))?;
            let integrity: String = verify
                .query_row("PRAGMA integrity_check", [], |row| row.get(0))
                .map_err(|_| CommandError::new(ErrorCode::BackupFailed, "数据库恢复点校验失败"))?;
            if integrity != "ok" {
                return Err(CommandError::new(
                    ErrorCode::BackupFailed,
                    "数据库恢复点完整性检查失败",
                ));
            }
            let size = std::fs::metadata(&temporary_path)
                .map_err(|_| {
                    CommandError::new(ErrorCode::BackupFailed, "无法读取数据库恢复点大小")
                })?
                .len();
            let hash = sha256_file(&temporary_path)?;
            Ok((size, hash))
        })();
        let (size, hash) = match backup_result {
            Ok(value) => value,
            Err(error) => {
                let _ = self.transaction(|transaction| { transaction.execute("UPDATE operations SET phase='failed',status='failed',error_code='backup_failed',updated_at=?2 WHERE operation_id=?1", params![request.operation_id.to_string(), unix_millis()?])?; Ok(()) });
                return Err(error);
            }
        };
        let sqlite_size = sqlite_file_size(size)?;
        let publish_plan = FilePublishPlan::new_with_lock(
            &path,
            None,
            &hash,
            request.operation_id,
            &paths.lock_dir,
        )?;
        if publish_plan.temporary_path() != temporary_path {
            return Err(CommandError::internal("数据库备份暂存路径不一致"));
        }
        self.transaction(|transaction| {
            transaction.execute(
                "UPDATE operations SET phase='preparing',status='running',cursor_json=?2,updated_at=?3 WHERE operation_id=?1",
                params![
                    request.operation_id.to_string(),
                    serde_json::json!({
                        "backupId": backup_id,
                        "phase": "prepared",
                        "stagePath": format!("backups/database/{temporary_name}"),
                        "contentHash": hash,
                        "fileSize": size,
                    }).to_string(),
                    unix_millis()?,
                ],
            )?;
            Ok(())
        })?;
        if let Err(failure) = publish_plan.publish() {
            let (phase, status, cursor_phase) = match failure.state {
                filesystem::FilePublicationState::NotPublished => {
                    ("failed", "failed", "publish_failed")
                }
                filesystem::FilePublicationState::PublicationUncertain
                | filesystem::FilePublicationState::Published => (
                    "recovery_required",
                    "recovery_required",
                    "publish_uncertain",
                ),
            };
            let _ = self.transaction(|transaction| {
                transaction.execute(
                    "UPDATE operations SET phase=?2,status=?3,error_code='backup_failed',cursor_json=?4,updated_at=?5 WHERE operation_id=?1",
                    params![
                        request.operation_id.to_string(),
                        phase,
                        status,
                        serde_json::json!({
                            "backupId": backup_id,
                            "phase": cursor_phase,
                            "stagePath": format!("backups/database/{temporary_name}"),
                            "contentHash": hash,
                            "fileSize": size,
                        }).to_string(),
                        unix_millis()?,
                    ],
                )?;
                Ok(())
            });
            return Err(failure.error);
        }
        self.transaction(|transaction| {
            transaction.execute(
                "UPDATE operations SET phase='files_published',status='running',cursor_json=?2,updated_at=?3 WHERE operation_id=?1",
                params![
                    request.operation_id.to_string(),
                    serde_json::json!({
                        "backupId": backup_id,
                        "phase": "files_published",
                        "contentHash": hash,
                        "fileSize": size,
                    })
                    .to_string(),
                    unix_millis()?,
                ],
            )?;
            Ok(())
        })?;
        self.transaction(|transaction| {
            transaction.execute("INSERT INTO backup_records(id,backup_type,operation_id,source_path_id,backup_path,content_hash,file_size,storage_format,key_wrap_mode,verified_at,created_at) VALUES(?1,'database',?2,'config.db',?3,?4,?5,'plain','none',?6,?6)", params![backup_id.to_string(), request.operation_id.to_string(), format!("backups/database/{backup_id}.db"), hash, sqlite_size, now])?;
            transaction.execute("UPDATE operations SET phase='completed',status='completed',cursor_json=?2,completed_at=?3,updated_at=?3 WHERE operation_id=?1", params![request.operation_id.to_string(), serde_json::json!({"backupId": backup_id}).to_string(), now])?;
            Ok(BackupView { backup_id, backup_type: "database".into(), operation_id: Some(request.operation_id), source_path_id: Some("config.db".into()), content_hash: hash, file_size: size, storage_format: "plain".into(), key_wrap_mode: "none".into(), verified_at: Some(now), created_at: now })
        })
    }
}

fn sqlite_file_size(size: u64) -> Result<i64, CommandError> {
    i64::try_from(size).map_err(|_| {
        CommandError::new(
            ErrorCode::BackupFailed,
            "数据库备份文件大小超出 SQLite 范围",
        )
    })
}

pub(super) fn read_backup(row: &rusqlite::Row<'_>) -> rusqlite::Result<BackupView> {
    let id: String = row.get(0)?;
    let operation_id: Option<String> = row.get(2)?;
    let backup_id = Uuid::parse_str(&id).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })?;
    let operation_id = operation_id
        .map(|value| {
            Uuid::parse_str(&value).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    2,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })
        })
        .transpose()?;
    let file_size = u64::try_from(row.get::<_, i64>(5)?).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            5,
            rusqlite::types::Type::Integer,
            Box::new(error),
        )
    })?;
    Ok(BackupView {
        backup_id,
        backup_type: row.get(1)?,
        operation_id,
        source_path_id: row.get(3)?,
        content_hash: row.get(4)?,
        file_size,
        storage_format: row.get(6)?,
        key_wrap_mode: row.get(7)?,
        verified_at: row.get(8)?,
        created_at: row.get(9)?,
    })
}

#[cfg(test)]
mod tests {
    use super::sqlite_file_size;

    #[test]
    fn database_backup_size_rejects_values_outside_sqlite_integer_range() {
        assert_eq!(sqlite_file_size(i64::MAX as u64).unwrap(), i64::MAX);
        assert!(sqlite_file_size(i64::MAX as u64 + 1).is_err());
    }
}
