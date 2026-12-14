use super::Database;
use crate::domain::{CommandError, routing_log::RoutingLogIntegrity};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

fn read_integrity(connection: &Connection) -> Result<Option<RoutingLogIntegrity>, CommandError> {
    let text: Option<String> = connection
        .query_row(
            "SELECT value_json FROM settings WHERE key='routing.log_integrity'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    text.map(|text| {
        serde_json::from_str(&text).map_err(|_| CommandError::internal("日志完整性记录损坏"))
    })
    .transpose()
}

fn save_integrity(
    connection: &Connection,
    integrity: &RoutingLogIntegrity,
) -> Result<(), CommandError> {
    let text = serde_json::to_string(integrity)
        .map_err(|_| CommandError::internal("日志完整性编码失败"))?;
    connection.execute("INSERT INTO settings(key,value_json,revision,updated_at) VALUES('routing.log_integrity',?1,0,?2) ON CONFLICT(key) DO UPDATE SET value_json=excluded.value_json,revision=settings.revision+1,updated_at=excluded.updated_at",params![text,crate::domain::unix_millis()?])?;
    Ok(())
}

impl Database {
    pub fn routing_log_integrity(&self) -> Result<RoutingLogIntegrity, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        Ok(read_integrity(&connection)?.unwrap_or_default())
    }

    pub(super) fn recover_routing_log_run(&self) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let existing = read_integrity(transaction)?;
            let mut integrity = existing.unwrap_or_default();
            let legacy_logs: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM request_logs WHERE data_source='routing')",
                [],
                |row| row.get(0),
            )?;
            if integrity.active || (integrity.run_id.is_none() && legacy_logs && !integrity.has_gap)
            {
                integrity.active = false;
                integrity.has_gap = true;
                save_integrity(transaction, &integrity)?;
            }
            Ok(())
        })
    }

    pub fn begin_routing_log_run(&self, run_id: Uuid) -> Result<bool, CommandError> {
        self.transaction(|transaction| {
            let mut integrity = read_integrity(transaction)?.unwrap_or_default();
            if integrity.active {
                return Err(CommandError::conflict("日志采集运行尚未结束"));
            }
            integrity.run_id = Some(run_id);
            integrity.active = true;
            save_integrity(transaction, &integrity)?;
            Ok(integrity.has_gap)
        })
    }

    pub fn finish_routing_log_run(&self, run_id: Uuid, has_gap: bool) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let mut integrity = read_integrity(transaction)?
                .ok_or_else(|| CommandError::conflict("日志采集运行记录缺失"))?;
            if integrity.run_id != Some(run_id) || !integrity.active {
                return Err(CommandError::conflict("日志采集运行已变化"));
            }
            integrity.has_gap |= has_gap;
            integrity.active = false;
            save_integrity(transaction, &integrity)
        })
    }
}
