use super::{
    Database,
    credential_repository::read_refs,
    provider_repository::{ensure_no_credential_pending, find_provider, request_hash},
};
use crate::domain::{credential::CredentialBinding, provider_probe::*, *};
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

pub(crate) struct ProviderProbeSnapshot {
    pub provider: ProviderView,
    pub binding_list: Vec<CredentialBinding>,
    pub allow_local_provider: bool,
}

impl Database {
    pub(crate) fn prepare_provider_probe(
        &self,
        request: &ProviderProbeRequest,
    ) -> Result<Option<ProviderProbeSnapshot>, CommandError> {
        request.validate()?;
        let hash = request_hash(
            &serde_json::json!({"action":"provider_protocol_probe","request":request}),
        )?;
        let allow_local_provider = self.settings()?.allow_local_provider;
        self.transaction(|transaction| {
            let old: Option<String> = transaction.query_row("SELECT cursor_json FROM operations WHERE operation_id=?1",[request.operation_id.to_string()],|row|row.get(0)).optional()?;
            if let Some(old) = old {
                let old: serde_json::Value=serde_json::from_str(&old).map_err(|_|CommandError::internal("协议检查记录无效"))?;
                if old["requestHash"].as_str()!=Some(&hash) || old["action"]!="provider_protocol_probe" { return Err(CommandError::new(ErrorCode::OperationIdConflict,"操作 ID 已用于不同请求")); }
                return Ok(None);
            }
            ensure_no_credential_pending(transaction,request.provider_id)?;
            let provider=find_provider(transaction,request.provider_id)?;
            if provider.revision!=request.expected_revision {return Err(CommandError::conflict("Provider 已变化，请重新加载"));}
            if !provider.enabled || !provider.models.contains(&request.model_id) {return Err(CommandError::invalid("请选择已启用 Provider 中登记的模型"));}
            if !matches!(provider.auth_type,AuthType::ApiKey|AuthType::None) {return Err(CommandError::new(ErrorCode::UnsupportedVersion,"协议检查当前只支持 API Key 或无认证服务"));}
            let busy:bool=transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE owner_kind='provider' AND owner_id=?1 AND json_extract(cursor_json,'$.action')='provider_protocol_probe' AND status IN ('accepted','running','cancel_requested'))",[request.provider_id.to_string()],|row|row.get(0))?;
            let active_count:u32=transaction.query_row("SELECT count(*) FROM operations WHERE json_extract(cursor_json,'$.action')='provider_protocol_probe' AND status IN ('accepted','running','cancel_requested')",[],|row|row.get(0))?;
            if busy || active_count>=4 {return Err(CommandError::new(ErrorCode::OperationInProgress,"已有协议检查进行中，请等待或取消"));}
            let binding_list=read_refs(transaction,request.provider_id)?;
            let now=unix_millis()?;
            let qualification_identity=super::provider_qualification_repository::probe_identity(transaction,request.provider_id,&request.model_id)?;
            let cursor=serde_json::json!({"action":"provider_protocol_probe","requestHash":hash,"request":request,"protocol":provider.protocol,"qualificationIdentity":qualification_identity});
            transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,status,phase,progress_total,cancellable,cursor_json,created_at,updated_at) VALUES(?1,'config_publish','provider',?2,'accepted','preparing',?5,1,?3,?4,?4)",params![request.operation_id.to_string(),request.provider_id.to_string(),cursor.to_string(),now,request.profile.step_count()])?;
            Ok(Some(ProviderProbeSnapshot {provider,binding_list,allow_local_provider}))
        })
    }

    pub(crate) fn provider_probe_is_cancelled(&self, id: Uuid) -> Result<bool, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        connection.query_row("SELECT cancel_requested FROM operations WHERE operation_id=?1 AND json_extract(cursor_json,'$.action')='provider_protocol_probe' AND status IN ('accepted','running','cancel_requested')",[id.to_string()],|row|row.get(0)).optional()?.ok_or_else(||CommandError::conflict("协议检查不在活动状态"))
    }

    pub(crate) fn provider_probe_progress(
        &self,
        id: Uuid,
        count: u8,
        status: u16,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            let changed=transaction.execute("UPDATE operations SET status='running',phase='running',progress_current=?2,cursor_json=json_set(cursor_json,'$.responseStatus',?3),revision=revision+1,updated_at=?4 WHERE operation_id=?1 AND json_extract(cursor_json,'$.action')='provider_protocol_probe' AND status IN ('accepted','running') AND cancel_requested=0",params![id.to_string(),count,status,unix_millis()?])?;
            if changed!=1 {return Err(CommandError::new(ErrorCode::Cancelled,"协议检查已取消或结束"));}
            Ok(())
        })
    }

    pub fn provider_probe_result(
        &self,
        id: Uuid,
    ) -> Result<Option<ProviderProbeOutcome>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let json:Option<Option<String>>=connection.query_row("SELECT json_extract(cursor_json,'$.probeOutcome') FROM operations WHERE operation_id=?1 AND operation_kind='config_publish' AND owner_kind='provider' AND json_extract(cursor_json,'$.action')='provider_protocol_probe'",[id.to_string()],|row|row.get(0)).optional()?;
        json.ok_or_else(|| CommandError::not_found("协议检查不存在"))?
            .map(|json| {
                serde_json::from_str(&json).map_err(|_| CommandError::internal("协议检查结果无效"))
            })
            .transpose()
    }

    pub(crate) fn finish_provider_probe(
        &self,
        request: &ProviderProbeRequest,
        protocol: &Protocol,
        result: Result<(), ErrorCode>,
        duration_ms: Option<u64>,
        interrupted: bool,
    ) -> Result<ProviderProbeOutcome, CommandError> {
        self.transaction(|transaction| {
            let row:Option<(bool,u8,Option<u16>,String)>=transaction.query_row("SELECT cancel_requested,progress_current,json_extract(cursor_json,'$.responseStatus'),cursor_json FROM operations WHERE operation_id=?1 AND owner_id=?2 AND json_extract(cursor_json,'$.action')='provider_protocol_probe' AND status IN ('accepted','running','cancel_requested')",params![request.operation_id.to_string(),request.provider_id.to_string()],|row|Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?))).optional()?;
            let (cancelled,count,response_status,cursor)=row.ok_or_else(||CommandError::conflict("协议检查已结束或归属不符"))?;
            let cursor:serde_json::Value=serde_json::from_str(&cursor).map_err(|_|CommandError::internal("协议检查记录无效"))?;
            if cursor["request"]!=serde_json::to_value(request).map_err(|_|CommandError::internal("协议检查参数无效"))? || cursor["protocol"]!=serde_json::to_value(protocol).map_err(|_|CommandError::internal("协议无效"))? {return Err(CommandError::conflict("协议检查参数不匹配"));}
            let (status,error_code)=if cancelled {(ProviderProbeStatus::Cancelled,Some(ErrorCode::Cancelled))} else if interrupted {(ProviderProbeStatus::Interrupted,Some(ErrorCode::UpstreamUnavailable))} else {match result {Ok(()) if count==request.profile.step_count()=>(ProviderProbeStatus::Passed,None),Ok(())=>(ProviderProbeStatus::Failed,Some(ErrorCode::ParseFailed)),Err(code)=>(ProviderProbeStatus::Failed,Some(code))}};
            let now=unix_millis()?;
            let outcome=ProviderProbeOutcome {operation_id:request.operation_id,provider_id:request.provider_id,provider_revision:request.expected_revision,model_id:request.model_id.clone(),protocol:protocol.clone(),profile:request.profile,status,checked_at:now,duration_ms,completed_step_count:count,response_status,error_code};
            let state=match outcome.status {ProviderProbeStatus::Passed=>"completed",ProviderProbeStatus::Cancelled=>"cancelled",_=>"failed"};
            let error_code=outcome.error_code.as_ref().map(|code| {
                let value=serde_json::to_value(code).map_err(|_|CommandError::internal("协议检查错误码编码失败"))?;
                value.as_str().map(str::to_owned).ok_or_else(||CommandError::internal("协议检查错误码无效"))
            }).transpose()?;
            transaction.execute("UPDATE operations SET status=?2,phase='completed',cancellable=0,error_code=?3,completed_at=?4,updated_at=?4,revision=revision+1,cursor_json=json_set(cursor_json,'$.probeOutcome',json(?5)) WHERE operation_id=?1",params![request.operation_id.to_string(),state,error_code,now,serde_json::to_string(&outcome).map_err(|_|CommandError::internal("协议检查结果编码失败"))?])?;
            Ok(outcome)
        })
    }

    pub fn recover_provider_probes(&self) -> Result<usize, CommandError> {
        let row_list = {
            let connection = self
                .connection
                .lock()
                .map_err(|_| CommandError::internal("数据库锁不可用"))?;
            let mut statement=connection.prepare("SELECT json_extract(cursor_json,'$.request'),json_extract(cursor_json,'$.protocol') FROM operations WHERE json_extract(cursor_json,'$.action')='provider_protocol_probe' AND status IN ('accepted','running','cancel_requested')")?;
            statement
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<Result<Vec<_>, _>>()?
        };
        for (request, protocol) in &row_list {
            let request = serde_json::from_str(request)
                .map_err(|_| CommandError::internal("协议检查请求无效"))?;
            let protocol = serde_json::from_value(serde_json::Value::String(protocol.clone()))
                .map_err(|_| CommandError::internal("协议检查协议无效"))?;
            self.finish_provider_probe(
                &request,
                &protocol,
                Err(ErrorCode::UpstreamUnavailable),
                None,
                true,
            )?;
        }
        Ok(row_list.len())
    }
}
