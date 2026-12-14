use super::Database;
use crate::domain::{CommandError, ErrorCode, mcp::native::*, unix_millis};
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

impl Database {
    pub(crate) fn native_mcp_import_replay(
        &self,
        operation_id: Uuid,
        request_hash: &str,
    ) -> Result<Option<NativeMcpImportResult>, CommandError> {
        self.transaction(|transaction| {
            let record: Option<(Option<String>,Option<String>,Option<String>)> = transaction.query_row("SELECT json_extract(cursor_json,'$.action'),json_extract(cursor_json,'$.requestHash'),json_extract(cursor_json,'$.result') FROM operations WHERE operation_id=?1",[operation_id.to_string()],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?))).optional()?;
            let Some((action, hash, result)) = record else { return Ok(None); };
            if action.as_deref() != Some("native_mcp_import") || hash.as_deref() != Some(request_hash) { return Err(CommandError::new(ErrorCode::OperationIdConflict,"操作ID已用于其他请求")); }
            result.map(|result|serde_json::from_str(&result).map_err(|_|CommandError::internal("导入收据无法读取"))).transpose()?.map(Some).ok_or_else(||CommandError::new(ErrorCode::RecoveryRequired,"导入已登记，请按原ID核对状态并恢复；不会重新导入"))
        })
    }

    pub(crate) fn prepare_native_mcp_import(
        &self,
        plan: &NativeMcpImportPlan,
    ) -> Result<(), CommandError> {
        let cursor = serde_json::json!({"action":"native_mcp_import","requestHash":plan.request_hash,"plan":plan}).to_string();
        if cursor.len() > 1024 * 1024 {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "导入计划超过1MiB，请减少所选节点",
            ));
        }
        let reference_list = plan
            .item_list
            .iter()
            .flat_map(|item| item.reference_list.iter())
            .collect::<Vec<_>>();
        self.transaction(|transaction| {
            let occupied: bool=transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)",[plan.operation_id.to_string()],|row|row.get(0))?;
            if occupied { return Err(CommandError::new(ErrorCode::OperationIdConflict,"导入操作ID已存在")); }
            let now=unix_millis()?;
            transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,cancellable,progress_current,progress_total,recovery_state,cursor_json,created_at,updated_at) VALUES(?1,'credential','app','preparing','running',1,1,?2,'pending',?3,?4,?4)",params![plan.operation_id.to_string(),reference_list.len() as i64+2,cursor,now])?;
            transaction.execute("INSERT INTO credential_pending_operations(operation_id,owner_kind,owner_id,operation_type,previous_refs_json,target_refs_json,phase,created_at,updated_at) VALUES(?1,'mcp',?1,'update','[]',?2,'prepared',?3,?3)",params![plan.operation_id.to_string(),serde_json::to_string(&reference_list).map_err(|_|CommandError::internal("引用编码失败"))?,now])?;
            Ok(())
        })
    }

    pub(crate) fn native_mcp_import_progress(
        &self,
        operation_id: Uuid,
        current: u64,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let changed=transaction.execute("UPDATE operations SET progress_current=?2,phase='running',updated_at=?3,revision=revision+1 WHERE operation_id=?1 AND json_extract(cursor_json,'$.action')='native_mcp_import' AND status='running' AND cancel_requested=0 AND progress_current<=?2 AND ?2<progress_total",params![operation_id.to_string(),current,unix_millis()?])?;
            if changed!=1 { return Err(CommandError::new(ErrorCode::Cancelled,"导入已请求取消或状态变化")); }
            Ok(())
        })
    }

    pub(crate) fn commit_native_mcp_import(
        &self,
        plan: &NativeMcpImportPlan,
    ) -> Result<NativeMcpImportResult, CommandError> {
        self.transaction(|transaction| {
            let valid: bool = transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations o JOIN credential_pending_operations p USING(operation_id) WHERE operation_id=?1 AND json_extract(o.cursor_json,'$.action')='native_mcp_import' AND json_extract(o.cursor_json,'$.plan')=json(?2) AND o.status='running' AND o.cancel_requested=0 AND p.phase='prepared')",params![plan.operation_id.to_string(),serde_json::to_value(plan).map_err(|_|CommandError::internal("计划编码失败"))?.to_string()],|row|row.get(0))?;
            if !valid { return Err(CommandError::new(ErrorCode::Cancelled,"导入被取消或计划已变化，未提交对象")); }
            let now=unix_millis()?;
            for item in &plan.item_list {
                transaction.execute("INSERT INTO mcp_servers(id,name,config_json,description,revision,created_at,updated_at) VALUES(?1,?2,?3,NULL,0,?4,?4)",params![item.mcp_id.to_string(),item.name,serde_json::to_string(&item.config).map_err(|_|CommandError::internal("配置编码失败"))?,now])?;
                for binding in &item.reference_list {
                    binding.validate_mcp(item.mcp_id)?;
                    transaction.execute("INSERT INTO mcp_credentials(mcp_id,slot,credential_kind,keychain_service,keychain_account,updated_at) VALUES(?1,?2,?3,?4,?5,?6)",params![item.mcp_id.to_string(),binding.slot,binding.kind.as_str(),binding.reference.service,binding.reference.account,now])?;
                }
            }
            let result=NativeMcpImportResult{operation_id:plan.operation_id,imported_id_list:plan.item_list.iter().map(|item|item.mcp_id).collect()};
            transaction.execute("DELETE FROM credential_pending_operations WHERE operation_id=?1",[plan.operation_id.to_string()])?;
            transaction.execute("UPDATE operations SET phase='completed',status='completed',progress_current=progress_total,cancellable=0,recovery_state='completed',cursor_json=json_set(cursor_json,'$.result',json(?2)),updated_at=?3,completed_at=?3,revision=revision+1 WHERE operation_id=?1",params![plan.operation_id.to_string(),serde_json::to_string(&result).map_err(|_|CommandError::internal("收据编码失败"))?,now])?;
            Ok(result)
        })
    }

    pub(crate) fn pending_native_mcp_imports(
        &self,
    ) -> Result<Vec<NativeMcpImportPlan>, CommandError> {
        self.transaction(|transaction| {
            let mut statement=transaction.prepare("SELECT json_extract(o.cursor_json,'$.plan') FROM operations o JOIN credential_pending_operations p USING(operation_id) WHERE json_extract(o.cursor_json,'$.action')='native_mcp_import' ORDER BY o.created_at,o.operation_id")?;
            let record_list=statement.query_map([],|row|row.get::<_,String>(0))?.collect::<Result<Vec<_>,_>>()?;
            record_list.into_iter().map(|record|serde_json::from_str(&record).map_err(|_|CommandError::internal("导入恢复计划无法读取"))).collect()
        })
    }

    pub(crate) fn verify_native_mcp_import_terminal(
        &self,
        operation_id: Uuid,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let record: Option<(Option<String>, String)> = transaction.query_row("SELECT json_extract(cursor_json,'$.action'),status FROM operations WHERE operation_id=?1", [operation_id.to_string()], |row| Ok((row.get(0)?, row.get(1)?))).optional()?;
            match record {
                None => Err(CommandError::not_found("原生MCP导入操作不存在")),
                Some((action, _)) if action.as_deref() != Some("native_mcp_import") => Err(CommandError::new(ErrorCode::OperationIdConflict,"操作ID不属于原生MCP导入")),
                Some((_, status)) if ["completed","rolled_back","cancelled"].contains(&status.as_str()) => Ok(()),
                _ => Err(CommandError::new(ErrorCode::RecoveryRequired,"导入缺少可核实的待完成计划，请保留原操作ID")),
            }
        })
    }

    pub(crate) fn finish_native_mcp_import_rollback(
        &self,
        plan: &NativeMcpImportPlan,
        cleanup_failed: bool,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let valid:bool=transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations o JOIN credential_pending_operations p USING(operation_id) WHERE operation_id=?1 AND json_extract(o.cursor_json,'$.plan')=json(?2))",params![plan.operation_id.to_string(),serde_json::to_value(plan).map_err(|_|CommandError::internal("计划编码失败"))?.to_string()],|row|row.get(0))?;
            if !valid { return Err(CommandError::conflict("恢复计划已变化")); }
            if !cleanup_failed { transaction.execute("DELETE FROM credential_pending_operations WHERE operation_id=?1",[plan.operation_id.to_string()])?; }
            transaction.execute("UPDATE operations SET phase=CASE WHEN ?2 THEN 'recovery_required' ELSE 'completed' END,status=CASE WHEN ?2 THEN 'recovery_required' WHEN cancel_requested THEN 'cancelled' ELSE 'rolled_back' END,cancellable=0,recovery_state=CASE WHEN ?2 THEN 'required' ELSE 'completed' END,cleanup_status=CASE WHEN ?2 THEN 'failed' ELSE 'completed' END,error_code=CASE WHEN ?2 THEN 'keychain_unavailable' WHEN cancel_requested THEN 'cancelled' ELSE 'runtime_unconfirmed' END,updated_at=?3,completed_at=CASE WHEN ?2 THEN NULL ELSE ?3 END,revision=revision+1 WHERE operation_id=?1",params![plan.operation_id.to_string(),cleanup_failed,unix_millis()?])?;
            Ok(())
        })
    }

    pub(crate) fn native_mcp_import_can_rollback(
        &self,
        plan: &NativeMcpImportPlan,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let target:Option<String>=transaction.query_row("SELECT p.target_refs_json FROM operations o JOIN credential_pending_operations p USING(operation_id) WHERE operation_id=?1 AND o.operation_kind='credential' AND o.owner_kind='app' AND json_extract(o.cursor_json,'$.action')='native_mcp_import' AND json_extract(o.cursor_json,'$.plan')=json(?2)",params![plan.operation_id.to_string(),serde_json::to_value(plan).map_err(|_|CommandError::internal("计划编码失败"))?.to_string()],|row|row.get(0)).optional()?;
            let reference_list=plan.item_list.iter().flat_map(|item|item.reference_list.iter()).collect::<Vec<_>>();
            if target.as_deref()!=Some(serde_json::to_string(&reference_list).map_err(|_|CommandError::internal("引用编码失败"))?.as_str()) { return Err(CommandError::new(ErrorCode::RecoveryRequired,"导入恢复引用与原计划不符")); }
            for item in &plan.item_list {
                item.config.validate()?;
                let exists:bool=transaction.query_row("SELECT EXISTS(SELECT 1 FROM mcp_servers WHERE id=?1)",[item.mcp_id.to_string()],|row|row.get(0))?;
                if exists { return Err(CommandError::new(ErrorCode::RecoveryRequired,"导入对象已存在，不能清理其凭据")); }
                for binding in &item.reference_list { binding.validate_mcp(item.mcp_id)?; }
            }
            Ok(())
        })
    }
}
