use super::{
    Database,
    sync_target_repository::{ensure_idle, read_record},
};
use crate::domain::{
    CommandError, ErrorCode, s3_probe::*, sync_target::SyncTargetConfig, unix_millis,
};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

pub(super) fn last_probe(
    connection: &Connection,
    target_id: Uuid,
    revision: u64,
) -> Result<Option<S3ProbeOutcome>, CommandError> {
    let json: Option<String> = connection.query_row("SELECT json_extract(cursor_json,'$.probeOutcome') FROM operations WHERE operation_kind='sync' AND owner_kind='sync' AND owner_id=?1 AND json_extract(cursor_json,'$.action')='s3_probe' AND json_extract(cursor_json,'$.targetRevision')=?2 AND status IN ('completed','failed','cancelled') AND json_type(cursor_json,'$.probeOutcome')='object' ORDER BY completed_at DESC,rowid DESC LIMIT 1",params![target_id.to_string(),revision],|row|row.get(0)).optional()?;
    json.map(|json| {
        serde_json::from_str(&json).map_err(|_| CommandError::internal("S3 检查结果无法读取"))
    })
    .transpose()
}

impl Database {
    pub fn s3_probe_prepare(
        &self,
        request: &S3ProbeRequest,
        hash: &str,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| {
            ensure_idle(transaction,request.target_id)?;
            let (record,revision)=read_record(transaction,request.target_id)?.ok_or_else(||CommandError::invalid("同步目标尚未登记"))?;
            if revision!=request.expected_revision {return Err(CommandError::conflict("同步目标已变化，请重新加载"));}
            if !matches!(record.config,SyncTargetConfig::S3 {..}) {return Err(CommandError::invalid("连接检查只支持 S3 目标"));}
            let exists:bool=transaction.query_row("SELECT EXISTS(SELECT 1 FROM operations WHERE operation_id=?1)",[request.operation_id.to_string()],|row|row.get(0))?;
            if exists {return Err(CommandError::new(ErrorCode::OperationIdConflict,"S3 检查操作 ID 已存在"));}
            let now=unix_millis()?;
            let cursor=serde_json::json!({"action":"s3_probe","requestHash":hash,"targetId":request.target_id,"targetRevision":request.expected_revision,"phase":"checking"});
            transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,progress_current,progress_total,cancellable,cursor_json,created_at,updated_at) VALUES(?1,'sync','sync',?2,'preparing','accepted',0,1,1,?3,?4,?4)",params![request.operation_id.to_string(),request.target_id.to_string(),cursor.to_string(),now])?;
            Ok(())
        })
    }

    pub fn s3_probe_start(&self, operation_id: Uuid) -> Result<bool, CommandError> {
        self.transaction(|transaction| {
            let cancelled:Option<bool>=transaction.query_row("SELECT cancel_requested FROM operations WHERE operation_id=?1 AND operation_kind='sync' AND json_extract(cursor_json,'$.action')='s3_probe' AND status IN ('accepted','cancel_requested')",[operation_id.to_string()],|row|row.get(0)).optional()?;
            let cancelled=cancelled.ok_or_else(||CommandError::conflict("S3 检查不在可开始状态"))?;
            if !cancelled {transaction.execute("UPDATE operations SET status='running',phase='transferring',updated_at=?2 WHERE operation_id=?1",params![operation_id.to_string(),unix_millis()?])?;}
            Ok(cancelled)
        })
    }

    pub fn s3_probe_cancel_requested(&self, operation_id: Uuid) -> Result<bool, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        connection.query_row("SELECT cancel_requested FROM operations WHERE operation_id=?1 AND operation_kind='sync' AND json_extract(cursor_json,'$.action')='s3_probe' AND status IN ('accepted','running','cancel_requested')",[operation_id.to_string()],|row|row.get(0)).optional()?.ok_or_else(||CommandError::conflict("S3 检查已结束或记录不可用"))
    }

    /// 外层 Result 表示结果持久化是否成功，内层 Result 是已持久化的业务结果。
    pub(crate) fn s3_probe_finish(
        &self,
        request: &S3ProbeRequest,
        result: Result<S3ProbeSummary, S3ProbeFailure>,
        duration_ms: u64,
    ) -> Result<Result<S3ProbeOutcome, CommandError>, CommandError> {
        self.transaction(|transaction| {
            let cancelled:Option<bool>=transaction.query_row("SELECT cancel_requested FROM operations WHERE operation_id=?1 AND operation_kind='sync' AND owner_id=?2 AND json_extract(cursor_json,'$.action')='s3_probe' AND json_extract(cursor_json,'$.targetRevision')=?3 AND status IN ('accepted','running','cancel_requested')",params![request.operation_id.to_string(),request.target_id.to_string(),request.expected_revision],|row|row.get(0)).optional()?;
            let cancelled=cancelled.ok_or_else(||CommandError::conflict("S3 检查已结束或参数不匹配"))?;
            let result=if cancelled {Err(CommandError::new(ErrorCode::Cancelled,"S3 索引检查已取消").into())} else {result};
            let now=unix_millis()?;
            let status=match &result {Ok(summary) if summary.index_revision.is_some()=>S3ProbeStatus::IndexAvailable,Ok(_)=>S3ProbeStatus::IndexAbsent,Err(error) if matches!(error.error.code,ErrorCode::Cancelled)=>S3ProbeStatus::Cancelled,_=>S3ProbeStatus::Failed};
            let outcome=S3ProbeOutcome {target_id:request.target_id,target_revision:request.expected_revision,status,checked_at:now,duration_ms:Some(duration_ms),response_status:match &result {Ok(summary)=>Some(summary.response_status),Err(failure)=>failure.response_status},error_code:result.as_ref().err().map(|failure|failure.error.code.clone()),index_revision:result.as_ref().ok().and_then(|summary|summary.index_revision),index_sha256:result.as_ref().ok().and_then(|summary|summary.index_sha256.clone())};
            let (status,error_code,error_json,result_json)=match &result {Ok(_)=>("completed",None,None,Some(serde_json::json!(outcome).to_string())),Err(error)=>(if matches!(error.error.code,ErrorCode::Cancelled){"cancelled"}else{"failed"},Some(serde_json::to_value(&error.error.code).map_err(|_|CommandError::internal("错误编码失败"))?.as_str().unwrap_or("internal").to_owned()),Some(serde_json::json!(error.error).to_string()),None)};
            transaction.execute("UPDATE operations SET status=?2,phase='completed',progress_current=1,cancellable=0,error_code=?3,completed_at=?4,updated_at=?4,cursor_json=json_set(cursor_json,'$.phase','completed','$.probeOutcome',json(?5),'$.error',json(?6),'$.result',json(?7)) WHERE operation_id=?1",params![request.operation_id.to_string(),status,error_code,now,serde_json::json!(outcome).to_string(),error_json,result_json])?;
            // 成功不能留下 $.error:null，通用幂等读取将已存在的 error 字段视为终态错误。
            if result.is_ok() {transaction.execute("UPDATE operations SET cursor_json=json_remove(cursor_json,'$.error') WHERE operation_id=?1",[request.operation_id.to_string()])?;}
            Ok(result.map(|_|outcome).map_err(|failure|failure.error))
        })
    }

    pub fn recover_s3_probes(&self) -> Result<usize, CommandError> {
        self.transaction(|transaction| {
            let mut statement=transaction.prepare("SELECT operation_id,owner_id,json_extract(cursor_json,'$.targetRevision') FROM operations WHERE operation_kind='sync' AND json_extract(cursor_json,'$.action')='s3_probe' AND status IN ('accepted','running','cancel_requested')")?;
            let row_list=statement.query_map([],|row|Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?,row.get::<_,u64>(2)?)))?.collect::<Result<Vec<_>,_>>()?;
            let now=unix_millis()?;
            for (operation_id,target_id,revision) in &row_list {
                let outcome=S3ProbeOutcome {target_id:Uuid::parse_str(target_id).map_err(|_|CommandError::internal("S3 检查目标 ID 无效"))?,target_revision:*revision,status:S3ProbeStatus::Interrupted,checked_at:now,duration_ms:None,response_status:None,error_code:Some(ErrorCode::UpstreamUnavailable),index_revision:None,index_sha256:None};
                let error=CommandError::new(ErrorCode::UpstreamUnavailable,"上次 S3 只读检查已中断，请重新检查");
                transaction.execute("UPDATE operations SET status='failed',phase='completed',cancellable=0,error_code='upstream_unavailable',completed_at=?2,updated_at=?2,cursor_json=json_set(cursor_json,'$.phase','interrupted','$.probeOutcome',json(?3),'$.error',json(?4)) WHERE operation_id=?1",params![operation_id,now,serde_json::json!(outcome).to_string(),serde_json::json!(error).to_string()])?;
            }
            Ok(row_list.len())
        })
    }
}
