use super::{
    Database,
    provider_repository::{operation_result, request_hash, store_operation},
};
use crate::domain::{CommandError, settings::*, unix_millis};
use rusqlite::{OptionalExtension, params};

impl Database {
    pub fn settings(&self) -> Result<SettingsView, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let row: Option<(String, u64)> = connection
            .query_row(
                "SELECT value_json,revision FROM settings WHERE key='app.preferences'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let mut view = if let Some((json, revision)) = row {
            let mut view: SettingsView =
                serde_json::from_str(&json).map_err(|_| CommandError::internal("设置格式无效"))?;
            view.revision = revision;
            view
        } else {
            SettingsView::default()
        };
        let port: Option<String> = connection
            .query_row(
                "SELECT value_json FROM settings WHERE key='routing.listen_port'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(port) = port {
            view.listen_port = serde_json::from_str(&port)
                .map_err(|_| CommandError::internal("监听端口配置无效"))?;
        }
        Ok(view)
    }

    pub fn update_settings(
        &self,
        request: &SettingsWriteRequest,
    ) -> Result<SettingsView, CommandError> {
        self.transaction(|transaction| {
            let request_hash = request_hash(request)?;
            if let Some(view) = operation_result::<SettingsView>(transaction,request.operation_id,&request_hash)? { return Ok(view); }
            let old: Option<u64> = transaction.query_row("SELECT revision FROM settings WHERE key='app.preferences'",[],|row|row.get(0)).optional()?;
            if old.unwrap_or(0) != request.expected_revision { return Err(CommandError::conflict("设置已被其他操作修改，请重新加载")); }
            let old_port: Option<String> = transaction.query_row("SELECT value_json FROM settings WHERE key='routing.listen_port'",[],|row|row.get(0)).optional()?;
            let old_port = old_port.map(|json|serde_json::from_str::<u16>(&json)).transpose().map_err(|_|CommandError::conflict("监听端口配置无效"))?.unwrap_or(15721);
            if request.patch.listen_port != old_port {
                super::routing_takeover_repository::ensure_no_native_takeover(transaction, None)?;
            }
            let view = SettingsView { theme:request.patch.theme.clone(),language:request.patch.language.clone(),listen_port:request.patch.listen_port,backup_policy:request.patch.backup_policy.clone(),allow_local_provider:request.patch.allow_local_provider,revision:request.expected_revision+1 };
            let now = unix_millis()?;
            // 端口只有 routing.listen_port 一个来源，不复制进界面设置 JSON。
            let json = serde_json::json!({"theme":view.theme,"language":view.language,"backupPolicy":view.backup_policy,"allowLocalProvider":view.allow_local_provider}).to_string();
            transaction.execute("INSERT INTO settings(key,value_json,revision,updated_at) VALUES('app.preferences',?1,?2,?3) ON CONFLICT(key) DO UPDATE SET value_json=excluded.value_json,revision=excluded.revision,updated_at=excluded.updated_at WHERE settings.revision=?4",params![json,view.revision,now,request.expected_revision])?;
            transaction.execute("INSERT INTO settings(key,value_json,revision,updated_at) VALUES('routing.listen_port',?1,0,?2) ON CONFLICT(key) DO UPDATE SET value_json=excluded.value_json,revision=settings.revision+1,updated_at=excluded.updated_at WHERE settings.value_json<>excluded.value_json",params![view.listen_port.to_string(),now])?;
            store_operation(transaction,request.operation_id,"app",None,&request_hash,&view,now)?;
            Ok(view)
        })
    }
}
