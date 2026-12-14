use super::{
    Database,
    config_operation_repository::{ConfigPendingFile, ConfigPendingPlan},
    provider_repository::{find_provider, request_hash},
    route_token_repository::read_current,
};
use crate::domain::{
    CommandError, ErrorCode, ToolId,
    backup::{ToolRestorePointKind, ToolRestorePointPlan},
    routing_takeover::{RoutingRestoreRequest, RoutingTakeoverRecord},
    unix_millis,
};
use rusqlite::{Connection, OptionalExtension, params};

const ACTIVE_KEY: &str = "routing.active_takeover.codex";

fn source_hash(
    connection: &Connection,
    record: &RoutingTakeoverRecord,
) -> Result<String, CommandError> {
    let stored: Option<String> = connection
        .query_row(
            "SELECT value_json FROM settings WHERE key=?1",
            [ACTIVE_KEY],
            |row| row.get(0),
        )
        .optional()?;
    let stored: RoutingTakeoverRecord =
        serde_json::from_str(&stored.ok_or_else(|| CommandError::conflict("活动接管不存在"))?)
            .map_err(|_| CommandError::conflict("活动接管记录无效"))?;
    if stored != *record || read_current(connection, &ToolId::Codex)? != Some(record.token.clone())
    {
        return Err(CommandError::conflict("活动接管或入口令牌已变化"));
    }
    let binding: (String,Option<String>,Option<String>,Option<String>,u64) = connection.query_row(
        "SELECT mode,current_provider_id,direct_provider_id,route_provider_id,revision FROM tool_bindings WHERE tool_id='codex'",[],
        |row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?)))?;
    if binding.0 != "routing"
        || binding.4 != record.binding_revision
        || binding.1.as_deref() != Some(record.request.provider_id.to_string().as_str())
        || binding.3 != binding.1
    {
        return Err(CommandError::conflict("恢复期间工具绑定已变化"));
    }
    let direct_id = binding
        .2
        .as_deref()
        .and_then(|id| uuid::Uuid::parse_str(id).ok())
        .ok_or_else(|| CommandError::conflict("直连Provider身份缺失"))?;
    let direct_provider = find_provider(connection, direct_id)?;
    let snapshot: (String,String,String,String,u64) = connection.query_row(
        "SELECT file_hash,desired_hash,projection_version,restore_backup_id,revision FROM tool_snapshots WHERE tool_id='codex' AND file_path=?1 AND sync_status='synced'",
        [&record.file_path],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?)))?;
    if snapshot.0 != record.after_hash
        || snapshot.1 != record.after_hash
        || snapshot.2 != format!("codex-routing-v1:{}", record.binding_revision)
        || snapshot.3 != record.restore_point.backup_id.to_string()
        || snapshot.4 >= i64::MAX as u64
    {
        return Err(CommandError::conflict("恢复期间文件快照已变化"));
    }
    super::routing_takeover_repository::verify_backup(connection, &record.restore_point)?;
    request_hash(&(&record, &binding, &direct_provider, &snapshot))
}

impl Database {
    pub(crate) fn routing_restore_source(
        &self,
        record: &RoutingTakeoverRecord,
    ) -> Result<String, CommandError> {
        self.transaction(|transaction| source_hash(transaction, record))
    }

    pub(crate) fn begin_routing_restore(
        &self,
        request: &RoutingRestoreRequest,
        record: &RoutingTakeoverRecord,
        source_sha256: &str,
        file: ConfigPendingFile,
    ) -> Result<(), CommandError> {
        request.validate()?;
        if record.request.operation_id != request.takeover_operation_id
            || request.expected_binding_revision != record.binding_revision
            || file.file_path != record.file_path
            || file.before_hash.as_deref() != Some(&request.expected_config_hash)
        {
            return Err(CommandError::conflict("恢复审查身份或文件基线不一致"));
        }
        self.transaction(|transaction| {
            if source_hash(transaction,record)?!=source_sha256 { return Err(CommandError::conflict("恢复来源已变化")); }
            Self::create_config_pending_in_transaction(transaction,&ConfigPendingPlan {
                operation_id:request.operation_id,owner: crate::repository::config_operation_repository::ConfigPendingOwner::Tool(crate::domain::ToolId::Codex),operation_type:"routing_restore".into(),request_hash:request_hash(request)?,
                target_provider_id:None,expected_revision:record.binding_revision,
                target_state_json:serde_json::json!({"routingRestoreRequest":request,"filePath":file.file_path,"afterHash":file.after_hash,"takeoverOperationId":record.request.operation_id}).to_string(),
                source_versions_json:serde_json::json!({"sourceSha256":source_sha256}).to_string(),file_list:vec![file]
            })
        })
    }

    pub(crate) fn commit_routing_restore(
        &self,
        request: &RoutingRestoreRequest,
        record: &RoutingTakeoverRecord,
        source_sha256: &str,
        after_hash: &str,
    ) -> Result<(), CommandError> {
        request.validate()?;
        self.transaction(|transaction| {
            if source_hash(transaction,record)?!=source_sha256 { return Err(CommandError::conflict("恢复来源已变化，保留待完成文件")); }
            let row: Option<(String,Option<String>,String)> = transaction.query_row(
                "SELECT f.backup_plan_json,f.rollback_backup_id,p.target_state_json FROM pending_operations p JOIN pending_operation_files f USING(operation_id) JOIN operations o USING(operation_id) WHERE p.operation_id=?1 AND p.tool_id='codex' AND p.operation_type='routing_restore' AND p.request_hash=?2 AND p.expected_revision=?3 AND p.phase='files_published' AND o.status='running' AND f.phase='published' AND f.file_path=?4 AND f.after_hash=?5 AND json_extract(p.source_versions_json,'$.sourceSha256')=?6 AND (SELECT COUNT(*) FROM pending_operation_files WHERE operation_id=p.operation_id)=1",
                params![request.operation_id.to_string(),request_hash(request)?,record.binding_revision,record.file_path,after_hash,source_sha256],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?))).optional()?;
            let (plan_json,rollback_id,target_json)=row.ok_or_else(||CommandError::conflict("直连恢复发布收据不完整"))?;
            let target:serde_json::Value=serde_json::from_str(&target_json).map_err(|_|CommandError::conflict("恢复目标无效"))?;
            if target["routingRestoreRequest"]!=serde_json::to_value(request).map_err(|_|CommandError::internal("恢复请求无法编码"))?
                || target["filePath"]!=record.file_path || target["afterHash"]!=after_hash || request.takeover_operation_id!=record.request.operation_id {
                return Err(CommandError::conflict("恢复收据与原计划不一致"));
            }
            let plan_list:Vec<ToolRestorePointPlan>=serde_json::from_str(&plan_json).map_err(|_|CommandError::new(ErrorCode::BackupUnavailable,"恢复回滚计划无效"))?;
            if plan_list.len()!=1 { return Err(CommandError::new(ErrorCode::BackupUnavailable,"恢复回滚计划不唯一")); }
            let plan=&plan_list[0];
            if plan.backup_type!=ToolRestorePointKind::OperationRollback || plan.operation_id!=request.operation_id || plan.tool_id!=ToolId::Codex
                || plan.path_id!="codex.config" || rollback_id!=Some(plan.backup_id.to_string()) {
                return Err(CommandError::new(ErrorCode::BackupUnavailable,"恢复回滚点归属无效"));
            }
            super::routing_takeover_repository::verify_backup(transaction,plan)?;
            super::routing_resume_repository::prepare_resume_plan(transaction,request,record,after_hash)?;
            let now=unix_millis()?;
            let revision = record
                .binding_revision
                .checked_add(1)
                .ok_or_else(|| CommandError::conflict("工具绑定修订达到上限"))?;
            transaction.execute("UPDATE tool_bindings SET mode='direct',current_provider_id=direct_provider_id,revision=?1,updated_at=?2 WHERE tool_id='codex'",params![revision,now])?;
            transaction.execute("UPDATE tool_snapshots SET file_hash=?2,desired_hash=?2,projection_version=?3,last_written_at=?4,last_verified_at=?4,restart_required=NULL,revision=revision+1,restore_backup_id=?5,sync_status='synced' WHERE tool_id='codex' AND file_path=?1",params![record.file_path,after_hash,format!("codex-direct-restored-v1:{revision}"),now,record.restore_point.backup_id.to_string()])?;
            transaction.execute("DELETE FROM settings WHERE key=?1",[ACTIVE_KEY])?;
            Self::complete_config_pending_in_transaction(transaction,request.operation_id,&request_hash(request)?,"committed",Some(revision))
        })
    }
}
