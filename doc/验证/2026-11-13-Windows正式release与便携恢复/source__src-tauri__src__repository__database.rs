use crate::{
    domain::{CommandError, ErrorCode, unix_millis},
    platform::{AppPaths, filesystem::sha256_file, lock::InstanceLock},
};
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};
use std::{fs, path::Path, sync::Mutex};
use uuid::Uuid;

pub struct Database {
    pub(crate) connection: Mutex<Connection>,
    pub(crate) credential_write_lock: Mutex<()>,
    pub(crate) backup_write_lock: Mutex<()>,
    pub(crate) skill_recovery_lock: Mutex<()>,
    pub(crate) pending_circuit_health_map: Mutex<
        std::collections::HashMap<(String, Uuid), super::routing_repository::PendingCircuitHealth>,
    >,
    _instance_lock: InstanceLock,
}

impl Database {
    pub fn open(paths: &AppPaths) -> Result<Self, CommandError> {
        let instance_lock =
            InstanceLock::acquire(&paths.lock_dir.join("agent-dock.instance.lock"))?;
        crate::platform::database_recovery::recover_pending(paths)?;
        if paths
            .database_path
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            return Err(CommandError::new(
                ErrorCode::PathConflict,
                "数据库不能是符号链接",
            ));
        }
        if paths.database_path.exists() {
            let probe = Connection::open_with_flags(
                &paths.database_path,
                OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            let version: u32 = probe.query_row("PRAGMA user_version", [], |row| row.get(0))?;
            if version > 10 {
                return Err(CommandError::new(
                    ErrorCode::UnsupportedVersion,
                    "数据库版本高于当前程序，请升级 Agent Dock",
                ));
            }
        }
        let mut connection = Connection::open(&paths.database_path)?;
        connection.execute_batch("PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA busy_timeout=2000; PRAGMA temp_store=MEMORY;")?;
        let version: u32 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version > 10 {
            return Err(CommandError::new(
                ErrorCode::UnsupportedVersion,
                "数据库版本高于当前程序，请升级 Agent Dock",
            ));
        }
        if version < 10 {
            // Online Backup 包含当前 WAL 状态，备份成功前绝不运行迁移。
            let backup_id = Uuid::new_v4();
            let backup_path = paths.database_backup_dir.join(format!("{backup_id}.db"));
            let backup_result = (|| -> Result<(), rusqlite::Error> {
                let mut destination = Connection::open(&backup_path)?;
                destination
                    .execute_batch("PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL;")?;
                {
                    let backup = rusqlite::backup::Backup::new(&connection, &mut destination)?;
                    backup.run_to_completion(128, std::time::Duration::from_millis(10), None)?;
                }
                // 迁移恢复点必须是完整单文件；不能留下会被恢复入口拒绝的WAL/SHM。
                destination
                    .execute_batch("PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL;")?;
                Ok(())
            })();
            backup_result.map_err(|_| {
                CommandError::new(
                    ErrorCode::BackupFailed,
                    "迁移前一致性备份失败，数据库未迁移",
                )
            })?;
            verify_database_file(&backup_path)?;
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&backup_path)
                .and_then(|file| file.sync_all())
                .map_err(|_| CommandError::new(ErrorCode::BackupFailed, "无法刷新迁移前备份"))?;
            let backup_hash = sha256_file(&backup_path)?;
            crate::platform::filesystem::sync_directory(&paths.database_backup_dir)?;
            let backup_size = fs::metadata(&backup_path)
                .map_err(|_| CommandError::new(ErrorCode::BackupFailed, "无法校验备份大小"))?
                .len();
            let now = unix_millis()?;
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if version == 0 {
                transaction
                    .execute_batch(include_str!("../../migrations/0001_initial.sql"))
                    .map_err(|_| {
                        CommandError::new(ErrorCode::MigrationFailed, "初始数据库迁移失败，已回滚")
                    })?;
            }
            if version < 2 {
                transaction
                    .execute_batch(include_str!(
                        "../../migrations/0002_add_circuit_probe_generation.sql"
                    ))
                    .map_err(|_| {
                        CommandError::new(
                            ErrorCode::MigrationFailed,
                            "熔断状态数据库迁移失败，已回滚",
                        )
                    })?;
            }
            if version < 3 {
                transaction
                    .execute_batch(include_str!(
                        "../../migrations/0003_add_request_outcome_and_attempt_phase.sql"
                    ))
                    .map_err(|_| {
                        CommandError::new(
                            ErrorCode::MigrationFailed,
                            "请求终态数据库迁移失败，已回滚",
                        )
                    })?;
            }
            if version < 4 {
                transaction
                    .execute_batch(include_str!(
                        "../../migrations/0004_add_deep_link_nonces.sql"
                    ))
                    .map_err(|_| {
                        CommandError::new(
                            ErrorCode::MigrationFailed,
                            "深度链接去重表迁移失败，已回滚",
                        )
                    })?;
            }
            let fts5_enabled: i64 = transaction.query_row(
                "SELECT sqlite_compileoption_used('ENABLE_FTS5')",
                [],
                |row| row.get(0),
            )?;
            if version < 5 && fts5_enabled == 1 {
                transaction
                    .execute_batch(include_str!(
                        "../../migrations/0005_add_session_message_fts.sql"
                    ))
                    .map_err(|_| {
                        CommandError::new(
                            ErrorCode::MigrationFailed,
                            "会话全文索引迁移失败，已回滚",
                        )
                    })?;
            }
            if version < 6 {
                transaction
                    .execute_batch(include_str!(
                        "../../migrations/0006_add_usage_latency_rollups.sql"
                    ))
                    .map_err(|_| {
                        CommandError::new(
                            ErrorCode::MigrationFailed,
                            "用量日归档字段迁移失败，已回滚",
                        )
                    })?;
            }
            if version < 7 {
                transaction
                    .execute_batch(include_str!(
                        "../../migrations/0007_add_usage_cache_unknown_rollups.sql"
                    ))
                    .map_err(|_| {
                        CommandError::new(
                            ErrorCode::MigrationFailed,
                            "用量缓存未知字段迁移失败，已回滚",
                        )
                    })?;
            }
            if version < 8 {
                transaction
                    .execute_batch(include_str!(
                        "../../migrations/0008_add_session_directory_identity.sql"
                    ))
                    .map_err(|_| {
                        CommandError::new(
                            ErrorCode::MigrationFailed,
                            "会话目录身份迁移失败，已回滚",
                        )
                    })?;
            }
            if version < 9 {
                transaction
                    .execute_batch(include_str!(
                        "../../migrations/0009_add_tool_credential_pending.sql"
                    ))
                    .map_err(|_| {
                        CommandError::new(
                            ErrorCode::MigrationFailed,
                            "工具凭据恢复表迁移失败，已回滚",
                        )
                    })?;
            }
            if version < 10 {
                transaction
                    .execute_batch(include_str!(
                        "../../migrations/0010_add_config_file_ownership.sql"
                    ))
                    .map_err(|_| {
                        CommandError::new(
                            ErrorCode::MigrationFailed,
                            "配置文件归属迁移失败，已回滚",
                        )
                    })?;
            }
            let integrity: String =
                transaction.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
            if integrity != "ok" {
                return Err(CommandError::new(
                    ErrorCode::DatabaseCorrupt,
                    "数据库迁移完整性检查失败",
                ));
            }
            transaction.execute("INSERT INTO backup_records (id,backup_type,backup_path,content_hash,file_size,storage_format,key_wrap_mode,verified_at,created_at) VALUES (?1,'database',?2,?3,?4,'plain','none',?5,?5)",
                rusqlite::params![backup_id.to_string(),format!("backups/database/{backup_id}.db"),backup_hash,backup_size,now])?;
            transaction.pragma_update(None, "user_version", 10)?;
            transaction.commit().map_err(|_| {
                CommandError::new(
                    ErrorCode::DatabaseCommitFailed,
                    "数据库迁移提交失败，保留迁移前备份",
                )
            })?;
        }
        // 拒绝上轮原型的残缺 v1 结构，不能悄悄标为兼容或覆盖已有数据。
        let table_count: i64 = connection.query_row("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('backup_records','pending_operations','pending_operation_files','config_operation_results','credential_pending_operations','routing_model_aliases','session_files','usage_dedup','usage_daily_rollups')", [], |row| row.get(0))?;
        if table_count != 9 {
            return Err(CommandError::new(
                ErrorCode::MigrationFailed,
                "检测到不完整的旧版原型数据库；请先保留备份再使用新配置目录",
            ));
        }
        // 独占实例启动时不存在仍在运行的旧探测；未知结果重新冷却，不伪造成功。
        connection.execute(
            "UPDATE provider_health SET state='open',opened_at=?1,consecutive_successes=0,circuit_epoch=circuit_epoch+1,probe_token=NULL,updated_at=?1 WHERE state='half_open'",
            [unix_millis()?],
        )?;
        connection.execute(
            "WITH interrupted AS (SELECT attempt_id,ROW_NUMBER() OVER(PARTITION BY request_id ORDER BY attempt_number DESC,created_at DESC,attempt_id DESC) AS sequence FROM request_logs r WHERE data_source='routing' AND NOT EXISTS(SELECT 1 FROM request_logs f WHERE f.request_id=r.request_id AND f.is_final_attempt=1)) UPDATE request_logs SET is_final_attempt=1,request_outcome='unknown',request_error_code='interrupted' WHERE attempt_id IN (SELECT attempt_id FROM interrupted WHERE sequence=1)",
            [],
        )?;
        // 监听器随进程消失；仅恢复本应用监听控制记录，不重放工具文件发布操作。
        let interrupted = crate::domain::CommandError::new(
            ErrorCode::Cancelled,
            "进程中断了监听控制操作，请刷新运行状态后使用新的操作 ID",
        );
        connection.execute(
            "UPDATE operations SET phase='failed',status='failed',error_code='cancelled',cursor_json=json_set(cursor_json,'$.error',json(?1)),completed_at=?2,updated_at=?2 WHERE status IN ('accepted','running') AND json_extract(cursor_json,'$.command')='routing_listener'",
            rusqlite::params![serde_json::to_string(&interrupted).map_err(|_| CommandError::internal("中断操作结果编码失败"))?, unix_millis()?],
        )?;
        connection.execute(
            "UPDATE operations SET phase='failed',status='failed',cancellable=0,error_code='cancelled',error_message='进程中断了会话索引，重试将复用原操作 ID',completed_at=?1,updated_at=?1 WHERE operation_kind='session_index' AND status IN ('accepted','running','cancel_requested')",
            [unix_millis()?],
        )?;
        // 原子快照的资源和完成结果在同一事务中；缺少完成结果意味着整批未提交。
        // 旧版逐阶段导入没有此标记，不能据此清除旧版的半提交恢复依据。
        connection.execute(
            "UPDATE operations SET phase='failed',status='failed',cancellable=0,error_code='cancelled',error_message='进程中断了快照导入，重试将复用原操作 ID',completed_at=?1,updated_at=?1 WHERE operation_kind='sync' AND owner_kind='app' AND status IN ('accepted','running','cancel_requested') AND json_extract(cursor_json,'$.commitMode')='atomic' AND json_extract(cursor_json,'$.result') IS NULL",
            [unix_millis()?],
        )?;
        let database = Self {
            connection: Mutex::new(connection),
            credential_write_lock: Mutex::new(()),
            backup_write_lock: Mutex::new(()),
            skill_recovery_lock: Mutex::new(()),
            pending_circuit_health_map: Mutex::new(std::collections::HashMap::new()),
            _instance_lock: instance_lock,
        };
        // 配置发布无法安全重放；启动时保留 pending 和恢复点，交给用户确认后处理。
        database.recover_interrupted_config_operations()?;
        database.recover_routing_log_run()?;
        database.classify_interrupted_skill_installs()?;
        database.recover_portable_resource_backups()?;
        database.recover_portable_resource_stages()?;
        database.recover_portable_resource_publications()?;
        database.recover_import_executions()?;
        database.recover_sync_executions()?;
        Ok(database)
    }

    pub fn transaction<T>(
        &self,
        action: impl FnOnce(&Transaction<'_>) -> Result<T, CommandError>,
    ) -> Result<T, CommandError> {
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = action(&transaction)?;
        transaction.commit().map_err(|_| {
            CommandError::new(
                ErrorCode::DatabaseCommitFailed,
                "数据库事务提交失败，未报告成功",
            )
        })?;
        Ok(value)
    }
}

fn verify_database_file(path: &Path) -> Result<(), CommandError> {
    let backup = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| CommandError::new(ErrorCode::BackupFailed, "无法打开迁移前备份"))?;
    let integrity: String = backup
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .map_err(|_| CommandError::new(ErrorCode::BackupFailed, "迁移前备份无法校验"))?;
    if integrity != "ok" {
        return Err(CommandError::new(
            ErrorCode::BackupFailed,
            "迁移前备份不完整",
        ));
    }
    Ok(())
}
