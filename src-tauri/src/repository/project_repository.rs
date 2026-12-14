use super::{Database, read_operation_status};
use crate::domain::{CommandError, Page, project::*, unix_millis};
use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

mod publication;
pub(super) use publication::read_publication_rollback_files;
pub(crate) use publication::{
    ProjectNativeReceipts, ProjectPublicationCheckpoint, ProjectPublicationFile,
    ProjectSkillOwnership,
};

/// 进程内计划含发布来源正文及凭据引用；字段私有，禁止 IPC 序列化或持久化。
pub(crate) struct ProjectApplyPlan {
    request: ProjectApplyRequest,
    request_hash: String,
    project_revision: u64,
    source_snapshot_hash: String,
    observed_state_hash: String,
    effective_snapshot_hash: String,
    effective_snapshot: ProjectSnapshot,
    review: ProjectApplyResult,
    publication_sources: Option<super::ProjectPublicationSources>,
}

impl ProjectApplyPlan {
    pub(crate) fn operation_id(&self) -> Uuid {
        self.request.operation_id
    }

    pub(crate) fn snapshot(&self) -> &ProjectSnapshot {
        &self.effective_snapshot
    }

    pub(crate) fn review(&self) -> &ProjectApplyResult {
        &self.review
    }

    pub(crate) fn source_state_hash(&self) -> &str {
        &self.observed_state_hash
    }

    pub(crate) fn project_revision(&self) -> u64 {
        self.project_revision
    }

    pub(crate) fn publication_sources(&self) -> Option<&super::ProjectPublicationSources> {
        self.publication_sources.as_ref()
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectRollbackPlan {
    tool_list: Vec<ProjectToolRollback>,
    resource_list: Vec<ProjectResourceRollback>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    provider_binding_list: Vec<super::project_provider_repository::ProjectProviderRollback>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectToolRollback {
    tool_id: crate::domain::ToolId,
    mode: String,
    current_provider_id: Option<Uuid>,
    direct_provider_id: Option<Uuid>,
    route_provider_id: Option<Uuid>,
    before_revision: u64,
    after_revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectResourceRollback {
    resource_id: Uuid,
    resource_kind: ProjectResourceKind,
    tool_id: crate::domain::ToolId,
    target_path: Option<String>,
    enabled: bool,
    sort_order: Option<i64>,
    sync_status: Option<String>,
    last_synced_hash: Option<String>,
    last_synced_at: Option<i64>,
    before_revision: u64,
    after_revision: u64,
}

impl Database {
    pub fn get_project(&self, project_id: Uuid) -> Result<ProjectView, CommandError> {
        self.transaction(|transaction| read_project(transaction, project_id))
    }

    pub fn capture_project_snapshot(
        &self,
        tool_id_list: &[crate::domain::ToolId],
    ) -> Result<ProjectSnapshot, CommandError> {
        self.transaction(|transaction| {
            let mut tool_list = Vec::with_capacity(tool_id_list.len());
            for tool_id in tool_id_list {
                let (mode, provider_id, source_revision): (String, Option<String>, u64) = transaction.query_row(
                    "SELECT mode,current_provider_id,revision FROM tool_bindings WHERE tool_id=?1",
                    [tool_id.as_str()], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                ).optional()?.ok_or_else(|| CommandError::not_found("所选工具没有配置绑定，请先配置工具"))?;
                let mode = match mode.as_str() {
                    "direct" => crate::domain::ToolMode::Direct,
                    "routing" => crate::domain::ToolMode::Routing,
                    "aggregation" => crate::domain::ToolMode::Aggregation,
                    _ => return Err(CommandError::internal("工具绑定模式无效")),
                };
                let provider_revision = provider_id.as_ref().map(|id| {
                    transaction.query_row("SELECT revision FROM providers WHERE id=?1", [id], |row| row.get::<_, u64>(0))
                        .optional()?.ok_or_else(|| CommandError::conflict("工具引用的 Provider 已不存在"))
                }).transpose()?;
                let provider_id = provider_id.map(|id| Uuid::parse_str(&id).map_err(|_| CommandError::internal("工具 Provider ID 无效"))).transpose()?;
                let mut resource_snapshot_list = Vec::new();
                for (kind, sql) in [
                    (ProjectResourceKind::Mcp, "SELECT b.mcp_id,r.revision,b.revision,b.enabled,NULL,0 FROM mcp_bindings b LEFT JOIN mcp_servers r ON r.id=b.mcp_id WHERE b.tool_id=?1 ORDER BY b.mcp_id"),
                    (ProjectResourceKind::Prompt, "SELECT b.prompt_id,r.revision,b.revision,b.enabled,b.target_path,b.sort_order FROM prompt_bindings b LEFT JOIN prompts r ON r.id=b.prompt_id WHERE b.tool_id=?1 ORDER BY b.sort_order,b.prompt_id,b.target_path"),
                    (ProjectResourceKind::Skill, "SELECT b.skill_id,r.revision,b.revision,b.enabled,b.target_path,0 FROM skill_bindings b LEFT JOIN skills r ON r.id=b.skill_id WHERE b.tool_id=?1 ORDER BY b.skill_id,b.target_path"),
                ] {
                    let mut statement = transaction.prepare(sql)?;
                    let mut row_list = statement.query([tool_id.as_str()])?;
                    while let Some(row) = row_list.next()? {
                        if resource_snapshot_list.len() >= 512 {
                            return Err(CommandError::invalid("工具资源数量超过快照上限"));
                        }
                        let resource_id: String = row.get(0)?;
                        resource_snapshot_list.push(ProjectResourceSnapshot {
                            resource_id: Uuid::parse_str(&resource_id).map_err(|_| CommandError::internal("工具资源 ID 无效"))?,
                            resource_kind: kind,
                            revision: row.get::<_, Option<u64>>(1)?.ok_or_else(|| CommandError::conflict("工具引用的资源已不存在"))?,
                            binding_revision: row.get(2)?,
                            enabled: row.get(3)?,
                            target_path: row.get(4)?,
                            sort_order: row.get(5)?,
                        });
                    }
                }
                tool_list.push(ProjectToolSnapshot {
                    tool_id: tool_id.clone(), mode, provider_id, provider_revision,
                    provider_binding: provider_id.map(|id| super::project_provider_repository::read_binding(transaction, tool_id, id)).transpose()?,
                    resource_snapshot_list, resource_id_list: Vec::new(), source_revision,
                });
            }
            let snapshot = ProjectSnapshot { tool_list };
            snapshot.validate()?;
            for tool in &snapshot.tool_list {
                super::project_provider_repository::validate_models(transaction, tool)?;
            }
            Ok(snapshot)
        })
    }

    pub fn list_projects(&self, request: &ProjectQuery) -> Result<Page<ProjectView>, CommandError> {
        if !(1..=200).contains(&request.limit)
            || request
                .query
                .as_ref()
                .is_some_and(|value| value.chars().count() > 200)
        {
            return Err(CommandError::invalid(
                "项目分页大小必须为 1～200，搜索最多 200 个字符",
            ));
        }
        let offset = request
            .cursor
            .as_deref()
            .unwrap_or("0")
            .parse::<u32>()
            .map_err(|_| CommandError::invalid("项目分页游标无效"))?;
        let next_offset = offset
            .checked_add(request.limit)
            .ok_or_else(|| CommandError::invalid("项目分页游标超出范围"))?;
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare("SELECT id FROM projects WHERE (?1 IS NULL OR id=?1) AND (?2 IS NULL OR instr(lower(name),lower(?2))>0 OR instr(lower(directory),lower(?2))>0) ORDER BY name,id LIMIT ?3 OFFSET ?4")?;
        let id_filter = request.project_id.map(|id| id.to_string());
        let id_list = statement
            .query_map(
                params![id_filter, request.query, request.limit + 1, offset],
                |row| row.get::<_, String>(0),
            )?
            .collect::<Result<Vec<_>, _>>()?;
        let has_more = id_list.len() > request.limit as usize;
        let item_list = id_list
            .into_iter()
            .take(request.limit as usize)
            .map(|value| {
                Uuid::parse_str(&value)
                    .map_err(|_| CommandError::internal("项目 ID 无效"))
                    .and_then(|id| read_project(&connection, id))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let next_cursor = has_more.then(|| next_offset.to_string());
        Ok(Page {
            items: item_list,
            has_more,
            next_cursor,
        })
    }

    pub fn export_projects(&self) -> Result<ProjectExport, CommandError> {
        let mut cursor = None;
        let mut project_list = Vec::new();
        loop {
            let page = self.list_projects(&ProjectQuery {
                project_id: None,
                query: None,
                cursor,
                limit: 200,
            })?;
            project_list.extend(page.items.into_iter().map(|item| ProjectExportItem {
                name: item.name,
                directory_id: item.directory_id,
                snapshot: item.snapshot,
            }));
            if project_list.len() > 10_000 {
                return Err(CommandError::invalid("项目数量超过导出上限"));
            }
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        Ok(ProjectExport {
            format: "agent-dock-project-snapshot".into(),
            version: 3,
            project_list,
        })
    }

    pub fn import_projects(
        &self,
        request: &ProjectImportRequest,
    ) -> Result<ProjectImportResult, CommandError> {
        self.transaction(|transaction| Self::import_projects_in_transaction(transaction, request))
    }

    pub(crate) fn import_projects_in_transaction(
        transaction: &Transaction<'_>,
        request: &ProjectImportRequest,
    ) -> Result<ProjectImportResult, CommandError> {
        let request_hash = request_hash(request)?;
        if let Some(result) = super::provider_repository::operation_result::<ProjectImportResult>(
            transaction,
            request.operation_id,
            &request_hash,
        )? {
            return Ok(result);
        }
        let now = unix_millis()?;
        let mut imported_list = Vec::new();
        let mut skipped_count = 0_u32;
        for item in &request.snapshot.project_list {
            let snapshot_json = serde_json::to_string(&item.snapshot)
                .map_err(|_| CommandError::internal("项目快照编码失败"))?;
            let existing: Option<(String, String)> = transaction
                .query_row(
                    "SELECT p.id,s.provider_snapshot_json FROM projects p JOIN project_snapshots s ON s.project_id=p.id WHERE p.directory=?1",
                    params![item.directory_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            if let Some((_existing_id, existing_snapshot_json)) = existing {
                if existing_snapshot_json == snapshot_json {
                    skipped_count = skipped_count.saturating_add(1);
                    continue;
                }
                return Err(CommandError::conflict(
                    "项目目录已有不同快照，请先重新加载或选择其他目录",
                ));
            }
            let project_id = Uuid::new_v4();
            let id = project_id.to_string();
            transaction.execute(
                "INSERT INTO projects(id,name,directory,revision,created_at,updated_at) VALUES(?1,?2,?3,0,?4,?4)",
                params![id, item.name, item.directory_id, now],
            )?;
            transaction.execute(
                "INSERT INTO project_snapshots(project_id,provider_snapshot_json,mcp_snapshot_json,skill_snapshot_json,prompt_snapshot_json,revision,updated_at) VALUES(?1,?2,'{}','{}','{}',0,?3)",
                params![id, snapshot_json, now],
            )?;
            imported_list.push(read_project(transaction, project_id)?);
        }
        let result = ProjectImportResult {
            operation_id: request.operation_id,
            imported_list,
            skipped_count,
        };
        let cursor = serde_json::json!({"requestHash": request_hash, "result": result}).to_string();
        transaction.execute(
            "INSERT INTO operations(operation_id,operation_kind,owner_kind,phase,status,cursor_json,created_at,updated_at,completed_at) VALUES(?1,'config_publish','app','completed','committed',?2,?3,?3,?3)",
            params![request.operation_id.to_string(), cursor, now],
        )?;
        Ok(result)
    }

    pub fn save_project(&self, request: &ProjectSaveRequest) -> Result<ProjectView, CommandError> {
        self.transaction(|transaction| Self::save_project_in_transaction(transaction, request))
    }

    pub(crate) fn save_project_in_transaction(
        transaction: &Transaction<'_>,
        request: &ProjectSaveRequest,
    ) -> Result<ProjectView, CommandError> {
        let request_hash = request_hash(request)?;
        if let Some(result) = super::provider_repository::operation_result::<ProjectView>(
            transaction,
            request.operation_id,
            &request_hash,
        )? {
            return Ok(result);
        }
        let now = unix_millis()?;
        let project_id = request.project_id.unwrap_or_else(Uuid::new_v4);
        let id = project_id.to_string();
        let snapshot_json = serde_json::to_string(&request.snapshot)
            .map_err(|_| CommandError::internal("项目快照编码失败"))?;
        if request.project_id.is_some() {
            if transaction.execute("UPDATE projects SET name=?2,directory=?3,revision=revision+1,updated_at=?4 WHERE id=?1 AND revision=?5", params![id, request.name, request.directory_id, now, request.expected_revision as i64])? != 1 {
                    ensure_project_exists(transaction, project_id)?;
                    return Err(CommandError::conflict("项目已被其他操作修改，请重新加载"));
                }
            transaction.execute("INSERT INTO project_snapshots(project_id,provider_snapshot_json,mcp_snapshot_json,skill_snapshot_json,prompt_snapshot_json,revision,updated_at) VALUES(?1,?2,'{}','{}','{}',0,?3) ON CONFLICT(project_id) DO UPDATE SET provider_snapshot_json=excluded.provider_snapshot_json,mcp_snapshot_json=excluded.mcp_snapshot_json,skill_snapshot_json=excluded.skill_snapshot_json,prompt_snapshot_json=excluded.prompt_snapshot_json,revision=project_snapshots.revision+1,updated_at=excluded.updated_at", params![id, snapshot_json, now])?;
        } else {
            if request.expected_revision != 0 {
                return Err(CommandError::invalid("新增项目的 revision 必须为 0"));
            }
            transaction.execute("INSERT INTO projects(id,name,directory,revision,created_at,updated_at) VALUES(?1,?2,?3,0,?4,?4)", params![id, request.name, request.directory_id, now])?;
            transaction.execute("INSERT INTO project_snapshots(project_id,provider_snapshot_json,mcp_snapshot_json,skill_snapshot_json,prompt_snapshot_json,revision,updated_at) VALUES(?1,?2,'{}','{}','{}',0,?3)", params![id, snapshot_json, now])?;
        }
        let view = read_project(transaction, project_id)?;
        let cursor = serde_json::json!({"requestHash": request_hash, "result": view}).to_string();
        transaction.execute("INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,cursor_json,created_at,updated_at,completed_at) VALUES(?1,'config_publish','project',?2,'completed','committed',?3,?4,?4,?4)", params![request.operation_id.to_string(), id, cursor, now])?;
        Ok(view)
    }

    pub fn apply_project(
        &self,
        request: &ProjectApplyRequest,
    ) -> Result<ProjectApplyResult, CommandError> {
        self.transaction(|transaction| {
            let request_hash = request_hash(request)?;
            if let Some(result) = super::provider_repository::operation_result::<ProjectApplyResult>(
                transaction, request.operation_id, &request_hash,
            )? {
                return Ok(result);
            }
            let plan = read_project_apply_plan(transaction, request)?;
            commit_internal_project_apply_plan(transaction, &plan)
        })
    }

    pub(crate) fn prepare_project_apply_plan(
        &self,
        request: &ProjectApplyRequest,
    ) -> Result<ProjectApplyPlan, CommandError> {
        self.transaction(|transaction| {
            let request_hash = request_hash(request)?;
            if super::provider_repository::operation_result::<ProjectApplyResult>(
                transaction,
                request.operation_id,
                &request_hash,
            )?
            .is_some()
            {
                return Err(CommandError::new(
                    crate::domain::ErrorCode::OperationIdConflict,
                    "项目操作已有持久收据，请读取原结果，不得重新准备发布",
                ));
            }
            let mut plan = read_project_apply_plan(transaction, request)?;
            plan.publication_sources =
                Some(super::project_source_repository::read_project_sources(
                    transaction,
                    &plan.effective_snapshot,
                )?);
            Ok(plan)
        })
    }

    /// 仅提交内部配置，不能用作原生文件已发布的证明；未来发布编排需联合实际 pending。
    pub(crate) fn apply_prepared_project_plan(
        &self,
        plan: &ProjectApplyPlan,
    ) -> Result<ProjectApplyResult, CommandError> {
        self.transaction(|transaction| {
            if let Some(result) = super::provider_repository::operation_result::<ProjectApplyResult>(
                transaction, plan.request.operation_id, &plan.request_hash,
            )? {
                return Ok(result);
            }
            let current = revalidate_prepared_plan(transaction, plan)?;
            commit_internal_project_apply_plan(transaction, &current)
        })
    }

    pub(crate) fn revalidate_project_apply_plan(
        &self,
        plan: &ProjectApplyPlan,
    ) -> Result<(), CommandError> {
        self.transaction(|transaction| revalidate_prepared_plan(transaction, plan).map(|_| ()))
    }

    pub fn rollback_project_apply(
        &self,
        request: &ProjectApplyRollbackRequest,
    ) -> Result<ProjectApplyRollbackResult, CommandError> {
        self.transaction(|transaction| {
            let row: Option<(String, String, String, String)> = transaction
                .query_row(
                    "SELECT owner_kind,status,phase,cursor_json FROM operations WHERE operation_id=?1 AND operation_kind='config_publish'",
                    [request.operation_id.to_string()],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()?;
            let Some((owner_kind, status, phase, cursor_json)) = row else {
                return Err(CommandError::not_found("项目应用操作不存在"));
            };
            if owner_kind != "project" {
                return Err(CommandError::conflict("该操作不是项目应用操作"));
            }
            let cursor: serde_json::Value = serde_json::from_str(&cursor_json)
                .map_err(|_| CommandError::internal("项目应用操作游标无法读取"))?;
            if status == "rolled_back" {
                return serde_json::from_value(
                    cursor
                        .get("rollbackResult")
                        .cloned()
                        .ok_or_else(|| CommandError::internal("项目回滚结果缺失"))?,
                )
                .map_err(|_| CommandError::internal("项目回滚结果无法读取"));
            }
            if status != "accepted" || phase != "waiting_user" {
                return Err(CommandError::conflict("项目应用当前不在可回滚状态"));
            }
            let plan: ProjectRollbackPlan = serde_json::from_value(
                cursor
                    .get("rollbackPlan")
                    .cloned()
                    .ok_or_else(|| CommandError::conflict("项目应用没有可用的内部回滚点"))?,
            )
            .map_err(|_| CommandError::internal("项目内部回滚点无法读取"))?;
            let conflict_list = collect_project_rollback_conflicts(transaction, &plan)?;
            if !conflict_list.is_empty() {
                let mut error = CommandError::conflict("项目内部绑定已被其他操作修改，无法安全回滚");
                error.operation_id = Some(request.operation_id);
                error.details = serde_json::json!({ "conflictList": conflict_list });
                return Err(error);
            }
            let now = unix_millis()?;
            let restored_tool_count = rollback_project_tools(transaction, &plan, now)?;
            let restored_resource_count = rollback_project_resources(transaction, &plan)?
                + super::project_provider_repository::rollback_bindings(transaction, &plan.provider_binding_list, now)?;
            let result = ProjectApplyRollbackResult {
                operation_id: request.operation_id,
                status: "rolled_back".into(),
                restored_tool_count,
                restored_resource_count,
                conflict_list: Vec::new(),
            };
            let cursor = serde_json::json!({
                "requestHash": cursor.get("requestHash").cloned().unwrap_or(serde_json::Value::Null),
                "result": cursor.get("result").cloned().unwrap_or(serde_json::Value::Null),
                "rollbackPlan": cursor.get("rollbackPlan").cloned().unwrap_or(serde_json::Value::Null),
                "rollbackResult": result,
            });
            transaction.execute(
                "UPDATE operations SET phase='completed',status='rolled_back',recovery_state='completed',cleanup_status='completed',cursor_json=?2,completed_at=?3,updated_at=?3 WHERE operation_id=?1 AND status='accepted' AND phase='waiting_user'",
                params![request.operation_id.to_string(), cursor.to_string(), now],
            )?;
            Ok(result)
        })
    }

    pub fn list_pending_project_applies(
        &self,
    ) -> Result<Vec<ProjectPendingApplyView>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare(
            "SELECT o.operation_id,o.owner_id,o.cursor_json,p.name FROM operations o LEFT JOIN projects p ON p.id=o.owner_id WHERE o.operation_kind='config_publish' AND o.owner_kind='project' AND o.status='accepted' AND o.phase='waiting_user' AND o.recovery_state='pending' ORDER BY o.updated_at,o.operation_id",
        )?;
        let rows = statement.query_map([], |row| {
            let operation_id: String = row.get(0)?;
            let project_id: String = row.get(1)?;
            let cursor_json: String = row.get(2)?;
            let project_name: Option<String> = row.get(3)?;
            Ok((operation_id, project_id, cursor_json, project_name))
        })?;
        let row_list = rows.collect::<Result<Vec<_>, _>>()?;
        drop(statement);
        let mut pending_list = Vec::new();
        for (operation_id, project_id, cursor_json, project_name) in row_list {
            let operation_id = Uuid::parse_str(&operation_id)
                .map_err(|_| CommandError::internal("项目操作 ID 无效"))?;
            let project_id =
                Uuid::parse_str(&project_id).map_err(|_| CommandError::internal("项目 ID 无效"))?;
            let project_name = project_name.ok_or_else(|| {
                CommandError::conflict("待处理项目所属项目不存在，请先清理操作记录")
            })?;
            let cursor: serde_json::Value = serde_json::from_str(&cursor_json)
                .map_err(|_| CommandError::internal("项目应用游标无法读取"))?;
            let result: ProjectApplyResult = serde_json::from_value(
                cursor
                    .get("result")
                    .cloned()
                    .ok_or_else(|| CommandError::internal("项目应用结果缺失"))?,
            )
            .map_err(|_| CommandError::internal("项目应用结果无法读取"))?;
            let operation = read_operation_status(&connection, operation_id)?;
            pending_list.push(ProjectPendingApplyView {
                project_id,
                project_name,
                result,
                operation,
            });
        }
        Ok(pending_list)
    }
}

fn read_project_apply_plan(
    transaction: &Transaction<'_>,
    request: &ProjectApplyRequest,
) -> Result<ProjectApplyPlan, CommandError> {
    if request.snapshot_id != request.project_id {
        return Err(CommandError::conflict("项目快照不属于当前项目"));
    }
    let (snapshot_json, project_revision): (String, u64) = transaction
        .query_row(
            "SELECT s.provider_snapshot_json,p.revision FROM project_snapshots s JOIN projects p ON p.id=s.project_id WHERE s.project_id=?1",
            [request.project_id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| CommandError::not_found("项目快照不存在"))?;
    if request
        .expected_project_revision
        .is_some_and(|revision| revision != project_revision)
    {
        return Err(CommandError::conflict(
            "项目快照已变化，请刷新项目列表后重新预检",
        ));
    }
    let project_snapshot: ProjectSnapshot = serde_json::from_str(&snapshot_json)
        .map_err(|_| CommandError::internal("项目快照无法读取"))?;
    project_snapshot.validate()?;
    let mut conflict_list = Vec::new();
    let mut tool_conflict_list = Vec::new();
    let mut validated_tool_list = Vec::new();
    for tool_snapshot in &project_snapshot.tool_list {
        let tool_name = tool_snapshot.tool_id.as_str();
        let binding: Option<(String, i64)> = transaction
            .query_row(
                "SELECT mode,revision FROM tool_bindings WHERE tool_id=?1",
                [tool_name],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        match binding {
            None => tool_conflict_list.push(ProjectToolConflict {
                tool_id: tool_snapshot.tool_id.clone(),
                source_revision: tool_snapshot.source_revision,
                current_revision: None,
                state: ProjectConflictState::Missing,
            }),
            Some((mode, revision)) => {
                let expected_mode = serde_json::to_value(&tool_snapshot.mode)
                    .map_err(|_| CommandError::internal("项目模式编码失败"))?
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                let current_revision =
                    u64::try_from(revision).map_err(|_| CommandError::internal("工具版本无效"))?;
                if mode != expected_mode || current_revision != tool_snapshot.source_revision {
                    tool_conflict_list.push(ProjectToolConflict {
                        tool_id: tool_snapshot.tool_id.clone(),
                        source_revision: tool_snapshot.source_revision,
                        current_revision: Some(current_revision),
                        state: ProjectConflictState::RevisionMismatch,
                    });
                } else {
                    validated_tool_list.push(tool_snapshot.tool_id.clone());
                }
            }
        }
        if let Some(provider_id) = tool_snapshot.provider_id {
            collect_project_resource_conflict(
                transaction,
                provider_id,
                &tool_snapshot.tool_id,
                tool_snapshot.provider_revision,
                "provider",
                &mut conflict_list,
            )?;
        }
        super::project_provider_repository::collect_conflict(
            transaction,
            tool_snapshot,
            &mut conflict_list,
        )?;
        for resource_id in &tool_snapshot.resource_id_list {
            collect_project_resource_conflict(
                transaction,
                *resource_id,
                &tool_snapshot.tool_id,
                None,
                "resource",
                &mut conflict_list,
            )?;
        }
        for resource in &tool_snapshot.resource_snapshot_list {
            collect_project_resource_conflict(
                transaction,
                resource.resource_id,
                &tool_snapshot.tool_id,
                Some(resource.revision),
                resource.resource_kind.as_str(),
                &mut conflict_list,
            )?;
            let (sql, target_path) = match resource.resource_kind {
                ProjectResourceKind::Mcp => (
                    "SELECT revision FROM mcp_bindings WHERE mcp_id=?1 AND tool_id=?2 AND ?3 IS NULL",
                    None,
                ),
                ProjectResourceKind::Prompt => (
                    "SELECT revision FROM prompt_bindings WHERE prompt_id=?1 AND tool_id=?2 AND target_path=?3",
                    resource.target_path.as_deref(),
                ),
                ProjectResourceKind::Skill => (
                    "SELECT revision FROM skill_bindings WHERE skill_id=?1 AND tool_id=?2 AND target_path=?3",
                    resource.target_path.as_deref(),
                ),
            };
            let current_revision: Option<u64> = transaction
                .query_row(
                    sql,
                    params![resource.resource_id.to_string(), tool_name, target_path],
                    |row| row.get(0),
                )
                .optional()?;
            if current_revision != Some(resource.binding_revision) {
                conflict_list.push(ProjectResourceConflict {
                    resource_id: resource.resource_id,
                    tool_id: Some(tool_snapshot.tool_id.clone()),
                    target_path: resource.target_path.clone(),
                    resource_kind: format!("{}_binding", resource.resource_kind.as_str()),
                    source_revision: resource.binding_revision,
                    current_revision,
                    state: if current_revision.is_some() {
                        ProjectConflictState::RevisionMismatch
                    } else {
                        ProjectConflictState::Missing
                    },
                });
            }
        }
    }
    let configuration_diff = super::project_diff_repository::collect_project_diff(
        transaction,
        &project_snapshot,
        &conflict_list,
        &tool_conflict_list,
    )?;
    if request
        .expected_current_state_hash
        .as_ref()
        .is_some_and(|expected| expected != &configuration_diff.current_state_hash)
    {
        return Err(CommandError::conflict(
            "当前工具配置已变化，请重新预检配置差异",
        ));
    }
    let observed_state_hash = configuration_diff.current_state_hash.clone();
    let mut result = ProjectApplyResult {
        operation_id: request.operation_id,
        project_id: request.project_id,
        snapshot_id: request.snapshot_id,
        status: "preview".into(),
        native_projection_pending: false,
        native_projection_block_reason: None,
        configuration_diff: Some(configuration_diff),
        resolution_option_list: super::project_resolution_repository::collect_resolution_options(
            &project_snapshot,
            &tool_conflict_list,
            &conflict_list,
        )?,
        resolution_list: request.resolution_list.clone(),
        resolutions_reviewed: !request.resolution_list.is_empty(),
        conflict_list: conflict_list.clone(),
        tool_conflict_list: tool_conflict_list.clone(),
        validated_tool_list,
    };
    let resolved_snapshot = if result.resolutions_reviewed {
        let effective = super::project_resolution_repository::prepare_resolved_snapshot(
            transaction,
            &project_snapshot,
            &result.resolution_option_list,
            &request.resolution_list,
        )?;
        let original_hash = result
            .configuration_diff
            .as_ref()
            .ok_or_else(|| CommandError::internal("项目预检差异缺失"))?
            .current_state_hash
            .clone();
        let mut diff = super::project_diff_repository::collect_project_diff(
            transaction,
            &effective,
            &conflict_list,
            &tool_conflict_list,
        )?;
        // 处理后差异可能跳过工具，但确认仍须锁定最初预检的完整观察范围。
        diff.current_state_hash = original_hash;
        result.configuration_diff = Some(diff);
        result.validated_tool_list = effective
            .tool_list
            .iter()
            .map(|tool| tool.tool_id.clone())
            .collect();
        Some(effective)
    } else {
        None
    };
    if !matches!(request.conflict_policy, ProjectConflictPolicy::PreviewOnly)
        && (!conflict_list.is_empty() || !tool_conflict_list.is_empty())
        && !matches!(request.conflict_policy, ProjectConflictPolicy::KeepLocal)
        && !result.resolutions_reviewed
    {
        let mut error = CommandError::conflict("项目资源或工具版本已变化，请先处理冲突");
        error.operation_id = Some(request.operation_id);
        error.details = serde_json::json!({
            "conflictList": conflict_list,
            "toolConflictList": tool_conflict_list,
        });
        return Err(error);
    }
    let effective_snapshot = if let Some(effective) = resolved_snapshot {
        effective
    } else if matches!(request.conflict_policy, ProjectConflictPolicy::KeepLocal) {
        prepare_keep_local_snapshot(
            transaction,
            &project_snapshot,
            &tool_conflict_list,
            &conflict_list,
        )?
    } else {
        project_snapshot.clone()
    };
    if matches!(request.conflict_policy, ProjectConflictPolicy::KeepLocal) {
        result.configuration_diff = Some(super::project_diff_repository::collect_project_diff(
            transaction,
            &effective_snapshot,
            &conflict_list,
            &tool_conflict_list,
        )?);
    }
    if !matches!(request.conflict_policy, ProjectConflictPolicy::PreviewOnly) {
        for tool in &effective_snapshot.tool_list {
            super::project_provider_repository::validate_models(transaction, tool)?;
            super::routing_takeover_repository::ensure_no_native_takeover(
                transaction,
                Some(&tool.tool_id),
            )?;
        }
    }
    Ok(ProjectApplyPlan {
        request: request.clone(),
        request_hash: request_hash(request)?,
        project_revision,
        source_snapshot_hash: request_hash(&project_snapshot)?,
        observed_state_hash,
        effective_snapshot_hash: request_hash(&effective_snapshot)?,
        effective_snapshot,
        review: result,
        publication_sources: None,
    })
}

fn revalidate_prepared_plan(
    transaction: &Transaction<'_>,
    plan: &ProjectApplyPlan,
) -> Result<ProjectApplyPlan, CommandError> {
    let mut current = read_project_apply_plan(transaction, &plan.request)?;
    if current.project_revision != plan.project_revision
        || current.source_snapshot_hash != plan.source_snapshot_hash
        || current.observed_state_hash != plan.observed_state_hash
        || current.effective_snapshot_hash != plan.effective_snapshot_hash
    {
        return Err(CommandError::conflict(
            "项目准备计划的来源已变化，请重新预检并准备",
        ));
    }
    if let Some(sources) = &plan.publication_sources {
        let current_sources = super::project_source_repository::read_project_sources(
            transaction,
            &current.effective_snapshot,
        )?;
        if sources.source_sha256() != current_sources.source_sha256() {
            return Err(CommandError::conflict(
                "项目发布正文、凭据引用或归属已变化，请重新准备",
            ));
        }
        current.publication_sources = Some(current_sources);
    }
    Ok(current)
}

fn commit_internal_project_apply_plan(
    transaction: &Transaction<'_>,
    plan: &ProjectApplyPlan,
) -> Result<ProjectApplyResult, CommandError> {
    let request = &plan.request;
    let request_hash = plan.request_hash.as_str();
    let effective_snapshot = &plan.effective_snapshot;
    let result = plan.review.clone();
    if matches!(request.conflict_policy, ProjectConflictPolicy::PreviewOnly) {
        store_project_apply_operation(
            transaction,
            request,
            request_hash,
            &result,
            None,
            unix_millis()?,
        )?;
        return Ok(result);
    }
    if effective_snapshot.tool_list.is_empty() {
        let committed = ProjectApplyResult {
            status: "committed".into(),
            native_projection_pending: false,
            native_projection_block_reason: None,
            ..result
        };
        store_project_apply_operation(
            transaction,
            request,
            request_hash,
            &committed,
            None,
            unix_millis()?,
        )?;
        return Ok(committed);
    }
    let rollback_plan = capture_project_rollback_plan(transaction, effective_snapshot)?;
    apply_internal_project_snapshot(transaction, effective_snapshot)?;
    let committed = ProjectApplyResult {
        status: "committed_pending_native_projection".into(),
        native_projection_pending: true,
        native_projection_block_reason: Some(
            "Agent Dock 内部绑定已提交；原生工具文件投影仍需版本契约核实".into(),
        ),
        ..result
    };
    store_project_apply_operation(
        transaction,
        request,
        request_hash,
        &committed,
        Some(&rollback_plan),
        unix_millis()?,
    )?;
    Ok(committed)
}

fn capture_project_rollback_plan(
    transaction: &Transaction<'_>,
    project_snapshot: &ProjectSnapshot,
) -> Result<ProjectRollbackPlan, CommandError> {
    let mut tool_list = Vec::with_capacity(project_snapshot.tool_list.len());
    let mut resource_list = Vec::new();
    for tool_snapshot in &project_snapshot.tool_list {
        let (mode, current_provider_id, direct_provider_id, route_provider_id, revision): (
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            u64,
        ) = transaction
            .query_row(
                "SELECT mode,current_provider_id,direct_provider_id,route_provider_id,revision FROM tool_bindings WHERE tool_id=?1",
                [tool_snapshot.tool_id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
            )
            .optional()?
            .ok_or_else(|| CommandError::conflict("工具绑定在项目应用期间不存在"))?;
        let parse_provider = |value: Option<String>| {
            value
                .map(|value| {
                    Uuid::parse_str(&value)
                        .map_err(|_| CommandError::internal("工具 Provider ID 无效"))
                })
                .transpose()
        };
        let after_revision = revision
            .checked_add(1)
            .ok_or_else(|| CommandError::conflict("工具绑定版本已达到上限"))?;
        tool_list.push(ProjectToolRollback {
            tool_id: tool_snapshot.tool_id.clone(),
            mode,
            current_provider_id: parse_provider(current_provider_id)?,
            direct_provider_id: parse_provider(direct_provider_id)?,
            route_provider_id: parse_provider(route_provider_id)?,
            before_revision: revision,
            after_revision,
        });

        let tool_id = tool_snapshot.tool_id.as_str();
        let mut mcp_statement = transaction.prepare(
            "SELECT mcp_id,enabled,revision FROM mcp_bindings WHERE tool_id=?1 ORDER BY mcp_id",
        )?;
        let mcp_rows = mcp_statement.query_map([tool_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, bool>(1)?,
                row.get::<_, u64>(2)?,
            ))
        })?;
        for row in mcp_rows {
            let (resource_id, enabled, before_revision) = row?;
            resource_list.push(ProjectResourceRollback {
                resource_id: Uuid::parse_str(&resource_id)
                    .map_err(|_| CommandError::internal("MCP ID 无效"))?,
                resource_kind: ProjectResourceKind::Mcp,
                tool_id: tool_snapshot.tool_id.clone(),
                target_path: None,
                enabled,
                sort_order: None,
                sync_status: None,
                last_synced_hash: None,
                last_synced_at: None,
                before_revision,
                after_revision: before_revision
                    .checked_add(1)
                    .ok_or_else(|| CommandError::conflict("MCP 绑定版本已达到上限"))?,
            });
        }
        let mut prompt_statement = transaction.prepare(
            "SELECT prompt_id,target_path,enabled,sort_order,revision FROM prompt_bindings WHERE tool_id=?1 ORDER BY prompt_id,target_path",
        )?;
        let prompt_rows = prompt_statement.query_map([tool_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, bool>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, u64>(4)?,
            ))
        })?;
        for row in prompt_rows {
            let (resource_id, target_path, enabled, sort_order, before_revision) = row?;
            resource_list.push(ProjectResourceRollback {
                resource_id: Uuid::parse_str(&resource_id)
                    .map_err(|_| CommandError::internal("Prompt ID 无效"))?,
                resource_kind: ProjectResourceKind::Prompt,
                tool_id: tool_snapshot.tool_id.clone(),
                target_path: Some(target_path),
                enabled,
                sort_order: Some(sort_order),
                sync_status: None,
                last_synced_hash: None,
                last_synced_at: None,
                before_revision,
                after_revision: before_revision
                    .checked_add(1)
                    .ok_or_else(|| CommandError::conflict("Prompt 绑定版本已达到上限"))?,
            });
        }
        let mut skill_statement = transaction.prepare(
            "SELECT skill_id,target_path,enabled,sync_status,last_synced_hash,last_synced_at,revision FROM skill_bindings WHERE tool_id=?1 ORDER BY skill_id,target_path",
        )?;
        let skill_rows = skill_statement.query_map([tool_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, bool>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<i64>>(5)?,
                row.get::<_, u64>(6)?,
            ))
        })?;
        for row in skill_rows {
            let (
                resource_id,
                target_path,
                enabled,
                sync_status,
                last_synced_hash,
                last_synced_at,
                before_revision,
            ) = row?;
            resource_list.push(ProjectResourceRollback {
                resource_id: Uuid::parse_str(&resource_id)
                    .map_err(|_| CommandError::internal("Skill ID 无效"))?,
                resource_kind: ProjectResourceKind::Skill,
                tool_id: tool_snapshot.tool_id.clone(),
                target_path: Some(target_path),
                enabled,
                sort_order: None,
                sync_status: Some(sync_status),
                last_synced_hash,
                last_synced_at,
                before_revision,
                after_revision: before_revision
                    .checked_add(1)
                    .ok_or_else(|| CommandError::conflict("Skill 绑定版本已达到上限"))?,
            });
        }
    }
    Ok(ProjectRollbackPlan {
        tool_list,
        resource_list,
        provider_binding_list: super::project_provider_repository::capture_rollback(
            transaction,
            project_snapshot,
        )?,
    })
}

fn collect_project_rollback_conflicts(
    transaction: &Transaction<'_>,
    plan: &ProjectRollbackPlan,
) -> Result<Vec<ProjectRollbackConflict>, CommandError> {
    let mut conflict_list = Vec::new();
    for item in &plan.tool_list {
        let current_revision: Option<u64> = transaction
            .query_row(
                "SELECT revision FROM tool_bindings WHERE tool_id=?1",
                [item.tool_id.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        if current_revision != Some(item.after_revision) {
            conflict_list.push(ProjectRollbackConflict {
                target_id: item.tool_id.as_str().into(),
                resource_kind: "tool_binding".into(),
                target_path: None,
                expected_revision: Some(item.after_revision),
                current_revision,
            });
        }
    }
    for item in &plan.resource_list {
        let (sql, params): (&str, Vec<String>) = match (&item.resource_kind, &item.target_path) {
            (ProjectResourceKind::Mcp, None) => (
                "SELECT revision FROM mcp_bindings WHERE mcp_id=?1 AND tool_id=?2",
                vec![item.resource_id.to_string(), item.tool_id.as_str().into()],
            ),
            (ProjectResourceKind::Prompt, Some(target_path)) => (
                "SELECT revision FROM prompt_bindings WHERE prompt_id=?1 AND tool_id=?2 AND target_path=?3",
                vec![
                    item.resource_id.to_string(),
                    item.tool_id.as_str().into(),
                    target_path.clone(),
                ],
            ),
            (ProjectResourceKind::Skill, Some(target_path)) => (
                "SELECT revision FROM skill_bindings WHERE skill_id=?1 AND tool_id=?2 AND target_path=?3",
                vec![
                    item.resource_id.to_string(),
                    item.tool_id.as_str().into(),
                    target_path.clone(),
                ],
            ),
            _ => return Err(CommandError::internal("项目回滚点绑定类型无效")),
        };
        let current_revision: Option<u64> = match params.len() {
            2 => transaction
                .query_row(sql, params![params[0], params[1]], |row| row.get(0))
                .optional()?,
            3 => transaction
                .query_row(sql, params![params[0], params[1], params[2]], |row| {
                    row.get(0)
                })
                .optional()?,
            _ => return Err(CommandError::internal("项目回滚点参数无效")),
        };
        if current_revision != Some(item.after_revision) {
            conflict_list.push(ProjectRollbackConflict {
                target_id: item.resource_id.to_string(),
                resource_kind: item.resource_kind.as_str().into(),
                target_path: item.target_path.clone(),
                expected_revision: Some(item.after_revision),
                current_revision,
            });
        }
    }
    super::project_provider_repository::collect_rollback_conflicts(
        transaction,
        &plan.provider_binding_list,
        &mut conflict_list,
    )?;
    Ok(conflict_list)
}

fn rollback_project_tools(
    transaction: &Transaction<'_>,
    plan: &ProjectRollbackPlan,
    now: i64,
) -> Result<u32, CommandError> {
    for item in &plan.tool_list {
        super::routing_takeover_repository::ensure_no_native_takeover(
            transaction,
            Some(&item.tool_id),
        )?;
        match item.mode.as_str() {
            "direct" => {}
            "routing" | "aggregation" => {
                super::routing_repository::validate_restore_intent_tool(
                    item.tool_id.as_str(),
                    &item.mode,
                )?;
            }
            _ => return Err(CommandError::internal("项目回滚点工具模式无效")),
        }
        let changed = transaction.execute(
            "UPDATE tool_bindings SET mode=?1,current_provider_id=?2,direct_provider_id=?3,route_provider_id=?4,revision=revision+1,updated_at=?5 WHERE tool_id=?6 AND revision=?7",
            params![
                item.mode,
                item.current_provider_id.map(|id| id.to_string()),
                item.direct_provider_id.map(|id| id.to_string()),
                item.route_provider_id.map(|id| id.to_string()),
                now,
                item.tool_id.as_str(),
                item.after_revision as i64,
            ],
        )?;
        if changed != 1 {
            return Err(CommandError::conflict("工具绑定在回滚期间发生变化"));
        }
    }
    u32::try_from(plan.tool_list.len()).map_err(|_| CommandError::internal("回滚工具数量溢出"))
}

fn rollback_project_resources(
    transaction: &Transaction<'_>,
    plan: &ProjectRollbackPlan,
) -> Result<u32, CommandError> {
    for item in &plan.resource_list {
        let changed = match (&item.resource_kind, &item.target_path) {
            (ProjectResourceKind::Mcp, None) => transaction.execute(
                "UPDATE mcp_bindings SET enabled=?1,revision=revision+1 WHERE mcp_id=?2 AND tool_id=?3 AND revision=?4",
                params![item.enabled, item.resource_id.to_string(), item.tool_id.as_str(), item.after_revision as i64],
            )?,
            (ProjectResourceKind::Prompt, Some(target_path)) => transaction.execute(
                "UPDATE prompt_bindings SET enabled=?1,sort_order=?2,revision=revision+1 WHERE prompt_id=?3 AND tool_id=?4 AND target_path=?5 AND revision=?6",
                params![item.enabled, item.sort_order.unwrap_or(0), item.resource_id.to_string(), item.tool_id.as_str(), target_path, item.after_revision as i64],
            )?,
            (ProjectResourceKind::Skill, Some(target_path)) => transaction.execute(
                "UPDATE skill_bindings SET enabled=?1,sync_status=?2,last_synced_hash=?3,last_synced_at=?4,revision=revision+1 WHERE skill_id=?5 AND tool_id=?6 AND target_path=?7 AND revision=?8",
                params![item.enabled, item.sync_status.as_deref().unwrap_or("pending"), item.last_synced_hash, item.last_synced_at, item.resource_id.to_string(), item.tool_id.as_str(), target_path, item.after_revision as i64],
            )?,
            _ => return Err(CommandError::internal("项目回滚点绑定类型无效")),
        };
        if changed != 1 {
            return Err(CommandError::conflict("资源绑定在回滚期间发生变化"));
        }
    }
    u32::try_from(plan.resource_list.len()).map_err(|_| CommandError::internal("回滚资源数量溢出"))
}

fn prepare_keep_local_snapshot(
    transaction: &Transaction<'_>,
    project_snapshot: &ProjectSnapshot,
    tool_conflict_list: &[ProjectToolConflict],
    conflict_list: &[ProjectResourceConflict],
) -> Result<ProjectSnapshot, CommandError> {
    let mut tool_list = Vec::with_capacity(project_snapshot.tool_list.len());
    for tool_snapshot in &project_snapshot.tool_list {
        if tool_conflict_list
            .iter()
            .any(|conflict| conflict.tool_id.as_str() == tool_snapshot.tool_id.as_str())
        {
            continue;
        }
        let mut effective_tool = tool_snapshot.clone();
        if let Some(provider_id) = effective_tool.provider_id {
            if conflict_list.iter().any(|conflict| {
                conflict.tool_id.as_ref().is_some_and(|tool| {
                    tool.as_str() == tool_snapshot.tool_id.as_str()
                        && conflict.resource_kind == "provider"
                        && conflict.resource_id == provider_id
                })
            }) {
                let current_provider_id: Option<String> = transaction
                    .query_row(
                        "SELECT current_provider_id FROM tool_bindings WHERE tool_id=?1",
                        [tool_snapshot.tool_id.as_str()],
                        |row| row.get(0),
                    )
                    .optional()?;
                effective_tool.provider_id = current_provider_id
                    .as_deref()
                    .map(Uuid::parse_str)
                    .transpose()
                    .map_err(|_| CommandError::internal("当前 Provider ID 无效"))?;
                effective_tool.provider_revision = if let Some(id) = current_provider_id.as_deref()
                {
                    transaction
                        .query_row("SELECT revision FROM providers WHERE id=?1", [id], |row| {
                            row.get::<_, u64>(0)
                        })
                        .optional()?
                } else {
                    None
                };
                effective_tool.provider_binding = None;
            }
        }
        if conflict_list.iter().any(|conflict| {
            conflict.tool_id.as_ref() == Some(&tool_snapshot.tool_id)
                && conflict.resource_kind == "provider_binding"
        }) {
            effective_tool.provider_binding = None;
        }
        let mut resource_snapshot_list =
            Vec::with_capacity(effective_tool.resource_snapshot_list.len());
        for resource in &effective_tool.resource_snapshot_list {
            let resource_conflict = conflict_list.iter().find(|conflict| {
                conflict.tool_id.as_ref().is_some_and(|tool| {
                    tool.as_str() == tool_snapshot.tool_id.as_str()
                        && conflict.resource_id == resource.resource_id
                        && matches!(
                            conflict.resource_kind.as_str(),
                            "mcp"
                                | "prompt"
                                | "skill"
                                | "mcp_binding"
                                | "prompt_binding"
                                | "skill_binding"
                        )
                        && (conflict.target_path.is_none()
                            || conflict.target_path == resource.target_path)
                })
            });
            if resource_conflict.is_some() {
                if let Some(current) =
                    read_current_project_resource_binding(transaction, tool_snapshot, resource)?
                {
                    resource_snapshot_list.push(current);
                }
            } else {
                resource_snapshot_list.push(resource.clone());
            }
        }
        effective_tool.resource_snapshot_list = resource_snapshot_list;
        tool_list.push(effective_tool);
    }
    Ok(ProjectSnapshot { tool_list })
}

fn read_current_project_resource_binding(
    transaction: &Transaction<'_>,
    tool_snapshot: &ProjectToolSnapshot,
    resource: &ProjectResourceSnapshot,
) -> Result<Option<ProjectResourceSnapshot>, CommandError> {
    let tool_id = tool_snapshot.tool_id.as_str();
    let row: Option<(bool, u64, Option<i64>)> = match resource.resource_kind {
        ProjectResourceKind::Mcp => transaction
            .query_row(
                "SELECT enabled,revision FROM mcp_bindings WHERE mcp_id=?1 AND tool_id=?2",
                params![resource.resource_id.to_string(), tool_id],
                |row| Ok((row.get(0)?, row.get(1)?, None)),
            )
            .optional()?,
        ProjectResourceKind::Prompt => transaction
            .query_row(
                "SELECT enabled,revision,sort_order FROM prompt_bindings WHERE prompt_id=?1 AND tool_id=?2 AND target_path=?3",
                params![
                    resource.resource_id.to_string(),
                    tool_id,
                    resource.target_path.as_deref().unwrap_or_default()
                ],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?,
        ProjectResourceKind::Skill => transaction
            .query_row(
                "SELECT enabled,revision FROM skill_bindings WHERE skill_id=?1 AND tool_id=?2 AND target_path=?3",
                params![
                    resource.resource_id.to_string(),
                    tool_id,
                    resource.target_path.as_deref().unwrap_or_default()
                ],
                |row| Ok((row.get(0)?, row.get(1)?, None)),
            )
            .optional()?,
    };
    Ok(row.map(
        |(enabled, binding_revision, sort_order)| ProjectResourceSnapshot {
            resource_id: resource.resource_id,
            resource_kind: resource.resource_kind,
            revision: resource.revision,
            binding_revision,
            enabled,
            target_path: resource.target_path.clone(),
            sort_order: sort_order.unwrap_or(resource.sort_order),
        },
    ))
}

fn apply_internal_project_snapshot(
    transaction: &Transaction<'_>,
    project_snapshot: &ProjectSnapshot,
) -> Result<(), CommandError> {
    let now = unix_millis()?;
    for tool_snapshot in &project_snapshot.tool_list {
        super::routing_takeover_repository::ensure_no_native_takeover(
            transaction,
            Some(&tool_snapshot.tool_id),
        )?;
        let tool_id = tool_snapshot.tool_id.as_str();
        let mode = match tool_snapshot.mode {
            crate::domain::ToolMode::Direct => "direct",
            crate::domain::ToolMode::Routing => "routing",
            crate::domain::ToolMode::Aggregation => "aggregation",
        };
        let provider_id = tool_snapshot.provider_id.map(|id| id.to_string());
        let direct_provider_id = (mode == "direct").then(|| provider_id.clone()).flatten();
        let route_provider_id = (mode != "direct").then(|| provider_id.clone()).flatten();
        let changed = transaction.execute(
            "UPDATE tool_bindings SET mode=?1,current_provider_id=?2,direct_provider_id=?3,route_provider_id=?4,revision=revision+1,updated_at=?5 WHERE tool_id=?6 AND revision=?7",
            params![
                mode,
                provider_id,
                direct_provider_id,
                route_provider_id,
                now,
                tool_id,
                tool_snapshot.source_revision as i64,
            ],
        )?;
        if changed != 1 {
            return Err(CommandError::conflict(
                "工具绑定在项目应用期间发生变化，请重新预检",
            ));
        }
        super::project_provider_repository::apply_binding(transaction, tool_snapshot, now)?;
        apply_resource_bindings(transaction, tool_snapshot)?;
    }
    Ok(())
}

fn apply_resource_bindings(
    transaction: &Transaction<'_>,
    tool_snapshot: &ProjectToolSnapshot,
) -> Result<(), CommandError> {
    let tool_id = tool_snapshot.tool_id.as_str();
    let resource_snapshot_list = &tool_snapshot.resource_snapshot_list;
    let mut mcp_rows = Vec::new();
    {
        let mut statement = transaction
            .prepare("SELECT mcp_id,revision FROM mcp_bindings WHERE tool_id=?1 ORDER BY mcp_id")?;
        let rows = statement.query_map([tool_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, u64>(1)?))
        })?;
        for row in rows {
            mcp_rows.push(row?);
        }
    }
    for (resource_id, current_revision) in mcp_rows {
        let desired = resource_snapshot_list.iter().find(|resource| {
            resource.resource_kind == ProjectResourceKind::Mcp
                && resource.resource_id.to_string() == resource_id
        });
        let (enabled, expected_revision) = desired
            .map(|resource| (resource.enabled, resource.binding_revision))
            .unwrap_or((false, current_revision));
        if desired.is_some() && expected_revision != current_revision {
            return Err(CommandError::conflict("MCP 绑定版本在项目应用期间发生变化"));
        }
        transaction.execute(
            "UPDATE mcp_bindings SET enabled=?1,revision=revision+1 WHERE mcp_id=?2 AND tool_id=?3 AND revision=?4",
            params![enabled, resource_id, tool_id, current_revision as i64],
        )?;
    }
    apply_path_bindings(transaction, tool_snapshot, "prompt")?;
    apply_path_bindings(transaction, tool_snapshot, "skill")?;
    Ok(())
}

fn apply_path_bindings(
    transaction: &Transaction<'_>,
    tool_snapshot: &ProjectToolSnapshot,
    resource_kind: &str,
) -> Result<(), CommandError> {
    let (table, id_column) = match resource_kind {
        "prompt" => ("prompt_bindings", "prompt_id"),
        "skill" => ("skill_bindings", "skill_id"),
        _ => return Err(CommandError::internal("项目资源绑定类型无效")),
    };
    let tool_id = tool_snapshot.tool_id.as_str();
    let query = format!(
        "SELECT {id_column},target_path,revision FROM {table} WHERE tool_id=?1 ORDER BY {id_column},target_path"
    );
    let mut row_list = Vec::new();
    {
        let mut statement = transaction.prepare(&query)?;
        let rows = statement.query_map([tool_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, u64>(2)?,
            ))
        })?;
        for row in rows {
            row_list.push(row?);
        }
    }
    for (resource_id, target_path, current_revision) in row_list {
        let desired = tool_snapshot
            .resource_snapshot_list
            .iter()
            .find(|resource| {
                resource.resource_kind.as_str() == resource_kind
                    && resource.resource_id.to_string() == resource_id
                    && resource.target_path.as_deref() == Some(target_path.as_str())
            });
        let (enabled, sort_order, expected_revision) = desired
            .map(|resource| {
                (
                    resource.enabled,
                    resource.sort_order,
                    resource.binding_revision,
                )
            })
            .unwrap_or((false, 0, current_revision));
        if desired.is_some() && expected_revision != current_revision {
            return Err(CommandError::conflict("资源绑定版本在项目应用期间发生变化"));
        }
        let sql = if resource_kind == "prompt" {
            "UPDATE prompt_bindings SET enabled=?1,sort_order=?2,revision=revision+1 WHERE prompt_id=?3 AND tool_id=?4 AND target_path=?5 AND revision=?6"
        } else {
            "UPDATE skill_bindings SET enabled=?1,revision=revision+1,sync_status='pending' WHERE skill_id=?3 AND tool_id=?4 AND target_path=?5 AND revision=?6"
        };
        transaction.execute(
            sql,
            params![
                enabled,
                sort_order,
                resource_id,
                tool_id,
                target_path,
                current_revision as i64
            ],
        )?;
    }
    Ok(())
}

fn collect_project_resource_conflict(
    transaction: &Transaction<'_>,
    resource_id: Uuid,
    tool_id: &crate::domain::ToolId,
    expected_revision: Option<u64>,
    preferred_kind: &str,
    conflict_list: &mut Vec<ProjectResourceConflict>,
) -> Result<(), CommandError> {
    let resource_id = resource_id.to_string();
    let mut match_list = Vec::new();
    for (table, kind) in [
        ("providers", "provider"),
        ("mcp_servers", "mcp"),
        ("prompts", "prompt"),
        ("skills", "skill"),
    ] {
        if preferred_kind != "resource" && preferred_kind != kind {
            continue;
        }
        let sql = format!("SELECT revision FROM {table} WHERE id=?1");
        if let Some(revision) = transaction
            .query_row(&sql, [&resource_id], |row| row.get::<_, i64>(0))
            .optional()?
        {
            match_list.push((
                kind,
                u64::try_from(revision).map_err(|_| CommandError::internal("资源版本无效"))?,
            ));
        }
    }
    if match_list.is_empty() {
        conflict_list.push(ProjectResourceConflict {
            resource_id: Uuid::parse_str(&resource_id)
                .map_err(|_| CommandError::internal("资源 ID 无效"))?,
            resource_kind: preferred_kind.into(),
            tool_id: Some(tool_id.clone()),
            target_path: None,
            source_revision: expected_revision.unwrap_or(0),
            current_revision: None,
            state: ProjectConflictState::Missing,
        });
    } else if match_list.len() > 1 {
        conflict_list.push(ProjectResourceConflict {
            resource_id: Uuid::parse_str(&resource_id)
                .map_err(|_| CommandError::internal("资源 ID 无效"))?,
            resource_kind: "ambiguous".into(),
            tool_id: Some(tool_id.clone()),
            target_path: None,
            source_revision: expected_revision.unwrap_or(0),
            current_revision: None,
            state: ProjectConflictState::Ambiguous,
        });
    } else {
        let (kind, revision) = match_list[0];
        if expected_revision != Some(revision) {
            conflict_list.push(ProjectResourceConflict {
                resource_id: Uuid::parse_str(&resource_id)
                    .map_err(|_| CommandError::internal("资源 ID 无效"))?,
                resource_kind: kind.into(),
                tool_id: Some(tool_id.clone()),
                target_path: None,
                source_revision: expected_revision.unwrap_or(0),
                current_revision: Some(revision),
                state: if expected_revision.is_some() {
                    ProjectConflictState::RevisionMismatch
                } else {
                    ProjectConflictState::VersionUnknown
                },
            });
        }
    }
    Ok(())
}

fn store_project_apply_operation(
    transaction: &Transaction<'_>,
    request: &ProjectApplyRequest,
    request_hash: &str,
    result: &ProjectApplyResult,
    rollback_plan: Option<&ProjectRollbackPlan>,
    now: i64,
) -> Result<(), CommandError> {
    let cursor = serde_json::json!({
        "requestHash": request_hash,
        "result": result,
        "rollbackPlan": rollback_plan,
    })
    .to_string();
    let native_projection_pending = result.native_projection_pending;
    let phase = if native_projection_pending {
        "waiting_user"
    } else {
        "completed"
    };
    let status = if native_projection_pending {
        "accepted"
    } else {
        "committed"
    };
    let recovery_state = if native_projection_pending {
        "pending"
    } else {
        "none"
    };
    transaction.execute(
        "INSERT INTO operations(operation_id,operation_kind,owner_kind,owner_id,phase,status,recovery_state,cursor_json,created_at,updated_at,completed_at) VALUES(?1,'config_publish','project',?2,?3,?4,?5,?6,?7,?7,CASE WHEN ?8=1 THEN NULL ELSE ?7 END)",
        params![
            request.operation_id.to_string(),
            request.project_id.to_string(),
            phase,
            status,
            recovery_state,
            cursor,
            now,
            native_projection_pending,
        ],
    )?;
    Ok(())
}

fn ensure_project_exists(
    transaction: &Transaction<'_>,
    project_id: Uuid,
) -> Result<(), CommandError> {
    if transaction
        .query_row(
            "SELECT 1 FROM projects WHERE id=?1",
            [project_id.to_string()],
            |_| Ok(()),
        )
        .optional()?
        .is_none()
    {
        return Err(CommandError::not_found("项目不存在"));
    }
    Ok(())
}

pub(super) fn read_project(
    connection: &rusqlite::Connection,
    project_id: Uuid,
) -> Result<ProjectView, CommandError> {
    let (name, directory_id, revision, created_at, updated_at): (String, String, i64, i64, i64) =
        connection
            .query_row(
                "SELECT name,directory,revision,created_at,updated_at FROM projects WHERE id=?1",
                [project_id.to_string()],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()?
            .ok_or_else(|| CommandError::not_found("项目不存在"))?;
    let snapshot_json: Option<String> = connection
        .query_row(
            "SELECT provider_snapshot_json FROM project_snapshots WHERE project_id=?1",
            [project_id.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    let snapshot = snapshot_json
        .map(|value| serde_json::from_str(&value))
        .transpose()
        .map_err(|_| CommandError::internal("项目快照无法读取"))?
        .unwrap_or(ProjectSnapshot {
            tool_list: Vec::new(),
        });
    Ok(ProjectView {
        project_id,
        name,
        directory_id,
        snapshot_id: project_id,
        snapshot,
        revision: u64::try_from(revision).map_err(|_| CommandError::internal("项目版本无效"))?,
        created_at,
        updated_at,
    })
}

fn request_hash<T: Serialize>(value: &T) -> Result<String, CommandError> {
    super::provider_repository::request_hash(value)
}
