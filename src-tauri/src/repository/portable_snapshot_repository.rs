use super::Database;
use crate::domain::{
    CommandError, ErrorCode, portable_snapshot::*, project::ProjectSnapshot,
    routing::RoutingConfigPatch,
};
use rusqlite::{Connection, Row, TransactionBehavior};
use serde::de::DeserializeOwned;
use std::collections::HashMap;
use uuid::Uuid;

impl Database {
    pub(crate) fn collect_portable_metadata(&self) -> Result<PortableSnapshot, CommandError> {
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Deferred)?;
        let snapshot = Self::collect_portable_metadata_in_transaction(&transaction)?;
        transaction.commit()?;
        Ok(snapshot)
    }

    pub(super) fn collect_portable_metadata_in_transaction(
        transaction: &Connection,
    ) -> Result<PortableSnapshot, CommandError> {
        let pending: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM operations WHERE operation_kind IN ('skill_install','skill_sync') AND status IN ('accepted','running','cancel_requested','recovery_required'))",
            [], |row| row.get(0))?;
        if pending {
            return Err(CommandError::new(
                ErrorCode::RecoveryRequired,
                "Skills 操作尚未结束，请先完成或恢复后再采集快照",
            ));
        }
        let mut provider_list = read_list(
            &transaction,
            "SELECT id,name,name_zh,category,protocol,base_url,auth_type,enabled,sort_order,revision,metadata_json FROM providers ORDER BY id LIMIT 10001",
            |row| {
                super::provider_preset_repository::validate_export_metadata(&json::<
                    serde_json::Value,
                >(
                    row, 10
                )?)?;
                Ok(PortableProvider {
                    id: uuid(row, 0)?,
                    name: row.get(1)?,
                    name_zh: row.get(2)?,
                    category: enumeration(row, 3)?,
                    protocol: enumeration(row, 4)?,
                    base_url: row.get(5)?,
                    auth_type: enumeration(row, 6)?,
                    enabled: row.get(7)?,
                    sort_order: row.get(8)?,
                    revision: row.get(9)?,
                    model_list: Vec::new(),
                })
            },
        )?;
        let model_list = read_list(
            &transaction,
            "SELECT provider_id,id,model_id,display_name,context_window,supports_tools,supports_thinking,supports_vision,input_price_per_million_nano_usd,output_price_per_million_nano_usd,cache_read_price_per_million_nano_usd,cache_write_price_per_million_nano_usd,revision,metadata_json FROM provider_models ORDER BY provider_id,model_id,id LIMIT 10001",
            |row| {
                empty_object(row, 13)?;
                Ok((
                    uuid(row, 0)?,
                    PortableModel {
                        id: uuid(row, 1)?,
                        model_id: row.get(2)?,
                        display_name: row.get(3)?,
                        context_window: row.get(4)?,
                        supports_tools: row.get(5)?,
                        supports_thinking: row.get(6)?,
                        supports_vision: row.get(7)?,
                        price: price(row, 8)?,
                        revision: row.get(12)?,
                    },
                ))
            },
        )?;
        attach(
            &mut provider_list,
            model_list,
            |p| p.id,
            |p, model| p.model_list.push(model),
        )?;
        let tool_binding_list = read_list(
            &transaction,
            "SELECT tool_id,mode,current_provider_id,direct_provider_id,route_provider_id,revision FROM tool_bindings ORDER BY tool_id LIMIT 10001",
            |row| {
                Ok(PortableToolBinding {
                    tool_id: enumeration(row, 0)?,
                    mode: enumeration(row, 1)?,
                    current_provider_id: optional_uuid(row, 2)?,
                    direct_provider_id: optional_uuid(row, 3)?,
                    route_provider_id: optional_uuid(row, 4)?,
                    revision: row.get(5)?,
                })
            },
        )?;
        let tool_provider_binding_list = read_list(
            &transaction,
            "SELECT tool_id,provider_id,enabled,sort_order,config_patch_json,model_mapping_json,revision FROM tool_provider_bindings ORDER BY tool_id,provider_id LIMIT 10001",
            |row| {
                let config_patch =
                    serde_json::from_str(&row.get::<_, String>(4)?).map_err(|_| {
                        CommandError::new(
                            ErrorCode::UnsupportedVersion,
                            "工具 patch 尚无可移植字段合同，快照未生成",
                        )
                    })?;
                let mapping_json: String = row.get(5)?;
                let mut deserializer = serde_json::Deserializer::from_str(&mapping_json);
                let model_mapping = unique_model_mapping(&mut deserializer).map_err(|_| {
                    CommandError::new(ErrorCode::UnsupportedVersion, "模型映射不是可移植 ID 映射")
                })?;
                deserializer
                    .end()
                    .map_err(|_| CommandError::internal("模型映射含额外内容"))?;
                Ok(PortableToolProviderBinding {
                    tool_id: enumeration(row, 0)?,
                    provider_id: uuid(row, 1)?,
                    enabled: row.get(2)?,
                    sort_order: row.get(3)?,
                    config_patch,
                    model_mapping,
                    revision: row.get(6)?,
                })
            },
        )?;
        let mut mcp_list = read_list(
            &transaction,
            "SELECT id,name,description,config_json,revision FROM mcp_servers ORDER BY id LIMIT 10001",
            |row| {
                Ok(PortableMcp {
                    id: uuid(row, 0)?,
                    name: row.get(1)?,
                    description: row.get(2)?,
                    config: json(row, 3)?,
                    revision: row.get(4)?,
                    binding_list: Vec::new(),
                })
            },
        )?;
        let mcp_binding_list = read_list(
            &transaction,
            "SELECT mcp_id,tool_id,enabled,revision FROM mcp_bindings ORDER BY mcp_id,tool_id LIMIT 10001",
            |row| {
                Ok((
                    uuid(row, 0)?,
                    PortableMcpBinding {
                        tool_id: enumeration(row, 1)?,
                        enabled: row.get(2)?,
                        revision: row.get(3)?,
                    },
                ))
            },
        )?;
        attach(
            &mut mcp_list,
            mcp_binding_list,
            |p| p.id,
            |p, binding| p.binding_list.push(binding),
        )?;
        let mut prompt_list = read_list(
            &transaction,
            "SELECT id,name,prompt_type,content,enabled,revision FROM prompts ORDER BY id LIMIT 10001",
            |row| {
                let content: String = row.get(3)?;
                let content_hash = crate::platform::filesystem::sha256_bytes(content.as_bytes());
                Ok(PortablePrompt {
                    id: uuid(row, 0)?,
                    name: row.get(1)?,
                    prompt_type: row.get(2)?,
                    content,
                    content_hash,
                    enabled: row.get(4)?,
                    revision: row.get(5)?,
                    binding_list: Vec::new(),
                })
            },
        )?;
        let prompt_binding_list = read_list(
            &transaction,
            "SELECT prompt_id,tool_id,target_path,enabled,sort_order,revision FROM prompt_bindings ORDER BY prompt_id,tool_id,target_path LIMIT 10001",
            |row| {
                Ok((
                    uuid(row, 0)?,
                    crate::domain::prompt::PromptBindingView {
                        tool_id: enumeration(row, 1)?,
                        target_path: row.get(2)?,
                        enabled: row.get(3)?,
                        sort_order: row.get(4)?,
                        revision: row.get(5)?,
                    },
                ))
            },
        )?;
        attach(
            &mut prompt_list,
            prompt_binding_list,
            |p| p.id,
            |p, binding| p.binding_list.push(binding),
        )?;
        let skill_repo_list = read_list(
            &transaction,
            "SELECT id,repository_url,branch,enabled,revision FROM skill_repos ORDER BY id LIMIT 10001",
            |row| {
                Ok(PortableSkillRepo {
                    id: uuid(row, 0)?,
                    repository_url: row.get(1)?,
                    branch: row.get(2)?,
                    enabled: row.get(3)?,
                    revision: row.get(4)?,
                })
            },
        )?;
        let mut skill_list = read_list(
            &transaction,
            "SELECT id,name,repository_id,repository_path,source_url,installed_version,content_hash,enabled,revision,install_path FROM skills ORDER BY id LIMIT 10001",
            |row| {
                let id = uuid(row, 0)?;
                // install_path 只参与固定布局核实，不序列化到快照。
                if row.get::<_, String>(9)? != format!("skills/{id}") {
                    return Err(CommandError::new(
                        ErrorCode::PathConflict,
                        "Skill 安装位置不符合固定目录",
                    ));
                }
                Ok(PortableSkill {
                    id,
                    name: row.get(1)?,
                    repository_id: optional_uuid(row, 2)?,
                    repository_path: row.get(3)?,
                    source_url: row.get(4)?,
                    installed_version: row.get(5)?,
                    content_hash: row
                        .get::<_, Option<String>>(6)?
                        .ok_or_else(|| CommandError::conflict("Skill 缺少内容哈希，请先扫描"))?,
                    enabled: row.get(7)?,
                    revision: row.get(8)?,
                    file_list: Vec::new(),
                    binding_list: Vec::new(),
                })
            },
        )?;
        let skill_binding_list = read_list(
            &transaction,
            "SELECT skill_id,tool_id,target_path,enabled,revision FROM skill_bindings ORDER BY skill_id,tool_id,target_path LIMIT 10001",
            |row| {
                Ok((
                    uuid(row, 0)?,
                    PortableSkillBinding {
                        tool_id: enumeration(row, 1)?,
                        target_path: row.get(2)?,
                        enabled: row.get(3)?,
                        revision: row.get(4)?,
                    },
                ))
            },
        )?;
        attach(
            &mut skill_list,
            skill_binding_list,
            |p| p.id,
            |p, binding| p.binding_list.push(binding),
        )?;
        let project_list = read_list(
            &transaction,
            "SELECT p.id,p.name,p.directory,p.revision,s.revision,s.provider_snapshot_json,s.mcp_snapshot_json,s.skill_snapshot_json,s.prompt_snapshot_json FROM projects p LEFT JOIN project_snapshots s ON s.project_id=p.id ORDER BY p.id LIMIT 10001",
            |row| {
                for index in 6..=8 {
                    if let Some(value) = row.get::<_, Option<String>>(index)? {
                        if serde_json::from_str::<PortableConfigPatch>(&value).is_err()
                            && !serde_json::from_str::<Vec<serde::de::IgnoredAny>>(&value)
                                .is_ok_and(|list| list.is_empty())
                        {
                            return Err(CommandError::new(
                                ErrorCode::UnsupportedVersion,
                                "项目包含旧版独立资源快照，请先迁移",
                            ));
                        }
                    }
                }
                let snapshot = row
                    .get::<_, Option<String>>(5)?
                    .map(|value| {
                        serde_json::from_str::<ProjectSnapshot>(&value)
                            .map_err(|_| CommandError::internal("项目快照无法读取"))
                    })
                    .transpose()?
                    .unwrap_or(ProjectSnapshot {
                        tool_list: Vec::new(),
                    });
                Ok(PortableProject {
                    id: uuid(row, 0)?,
                    name: row.get(1)?,
                    directory_id: row.get(2)?,
                    revision: row.get(3)?,
                    snapshot_revision: row.get::<_, Option<u64>>(4)?.unwrap_or(0),
                    snapshot,
                })
            },
        )?;
        let pricing_list = read_list(
            &transaction,
            "SELECT model_id,display_name,input_price_per_million_nano_usd,output_price_per_million_nano_usd,cache_read_price_per_million_nano_usd,cache_write_price_per_million_nano_usd,price_source,revision FROM model_pricing ORDER BY model_id LIMIT 10001",
            |row| {
                Ok(PortablePricing {
                    model_id: row.get(0)?,
                    display_name: row.get(1)?,
                    price: price(row, 2)?,
                    source: enumeration(row, 6)?,
                    revision: row.get(7)?,
                })
            },
        )?;
        let mut routing_list = read_list(
            &transaction,
            "SELECT tool_id,max_attempts,first_byte_timeout_seconds,idle_timeout_seconds,request_timeout_seconds,failover_enabled,circuit_failure_threshold,circuit_success_threshold,circuit_cooldown_seconds,half_open_max_probes,pricing_model_source,revision FROM routing_configs ORDER BY tool_id LIMIT 10001",
            |row| {
                Ok(PortableRouting {
                    tool_id: enumeration(row, 0)?,
                    policy: RoutingConfigPatch {
                        max_attempts: row.get(1)?,
                        first_byte_timeout_seconds: row.get(2)?,
                        idle_timeout_seconds: row.get(3)?,
                        logical_timeout_seconds: row.get(4)?,
                        failover_enabled: row.get(5)?,
                        circuit_failure_threshold: row.get(6)?,
                        circuit_success_threshold: row.get(7)?,
                        circuit_open_seconds: row.get(8)?,
                        half_open_max_probes: row.get(9)?,
                        pricing_model_source: enumeration(row, 10)?,
                    },
                    revision: row.get(11)?,
                    member_list: Vec::new(),
                    alias_list: Vec::new(),
                })
            },
        )?;
        let member_list = read_list(
            &transaction,
            "SELECT tool_id,provider_id,member_type,sort_order,enabled,is_default,revision FROM routing_members ORDER BY tool_id,member_type,sort_order,provider_id LIMIT 10001",
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    PortableRoutingMember {
                        provider_id: uuid(row, 1)?,
                        member_type: enumeration(row, 2)?,
                        sort_order: row.get(3)?,
                        enabled: row.get(4)?,
                        is_default: row.get(5)?,
                        revision: row.get(6)?,
                    },
                ))
            },
        )?;
        attach(
            &mut routing_list,
            member_list,
            |p| p.tool_id.as_str().to_owned(),
            |p, member| p.member_list.push(member),
        )?;
        let alias_list = read_list(
            &transaction,
            "SELECT tool_id,alias,provider_id,model_id,revision FROM routing_model_aliases ORDER BY tool_id,alias LIMIT 10001",
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    PortableRoutingAlias {
                        alias: row.get(1)?,
                        provider_id: uuid(row, 2)?,
                        model_id: row.get(3)?,
                        revision: row.get(4)?,
                    },
                ))
            },
        )?;
        attach(
            &mut routing_list,
            alias_list,
            |p| p.tool_id.as_str().to_owned(),
            |p, alias| p.alias_list.push(alias),
        )?;
        let snapshot = PortableSnapshot {
            format: "ADSN/1".into(),
            profile: "portable".into(),
            version: 1,
            provider_list,
            tool_binding_list,
            tool_provider_binding_list,
            mcp_list,
            prompt_list,
            skill_repo_list,
            skill_list,
            project_list,
            pricing_list,
            routing_list,
        };
        if serde_json::to_vec(&snapshot)
            .map_err(|_| CommandError::internal("完整快照元数据编码失败"))?
            .len()
            > MAX_DATABASE_BYTES
        {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "完整快照元数据超过 8 MiB",
            ));
        }
        Ok(snapshot)
    }
}

fn read_list<T>(
    connection: &Connection,
    sql: &str,
    mut read: impl FnMut(&Row<'_>) -> Result<T, CommandError>,
) -> Result<Vec<T>, CommandError> {
    let mut statement = connection.prepare(sql)?;
    let mut row_list = statement.query([])?;
    let mut item_list = Vec::new();
    while let Some(row) = row_list.next()? {
        if item_list.len() == 10_000 {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "完整快照集合数量超限",
            ));
        }
        item_list.push(read(row)?);
    }
    Ok(item_list)
}
fn uuid(row: &Row<'_>, index: usize) -> Result<Uuid, CommandError> {
    Uuid::parse_str(&row.get::<_, String>(index)?)
        .map_err(|_| CommandError::internal("快照资源 ID 无效"))
}
fn optional_uuid(row: &Row<'_>, index: usize) -> Result<Option<Uuid>, CommandError> {
    row.get::<_, Option<String>>(index)?
        .map(|value| {
            Uuid::parse_str(&value).map_err(|_| CommandError::internal("快照资源引用无效"))
        })
        .transpose()
}
fn enumeration<T: DeserializeOwned>(row: &Row<'_>, index: usize) -> Result<T, CommandError> {
    serde_json::from_value(serde_json::Value::String(row.get(index)?))
        .map_err(|_| CommandError::internal("快照枚举值无效"))
}
fn json<T: DeserializeOwned>(row: &Row<'_>, index: usize) -> Result<T, CommandError> {
    serde_json::from_str(&row.get::<_, String>(index)?)
        .map_err(|_| CommandError::internal("快照结构化配置无法读取"))
}
fn empty_object(row: &Row<'_>, index: usize) -> Result<(), CommandError> {
    let value: PortableConfigPatch =
        serde_json::from_str(&row.get::<_, String>(index)?).map_err(|_| {
            CommandError::new(
                ErrorCode::UnsupportedVersion,
                "Provider 或模型包含尚无可移植合同的 metadata，快照未生成",
            )
        })?;
    let _ = value;
    Ok(())
}
fn price(row: &Row<'_>, index: usize) -> Result<PortablePrice, CommandError> {
    Ok(PortablePrice {
        input_per_million_nano_usd: row.get(index)?,
        output_per_million_nano_usd: row.get(index + 1)?,
        cache_read_per_million_nano_usd: row.get(index + 2)?,
        cache_write_per_million_nano_usd: row.get(index + 3)?,
    })
}
fn attach<K: Eq + std::hash::Hash, T, C>(
    parent_list: &mut [T],
    child_list: Vec<(K, C)>,
    key: impl Fn(&T) -> K,
    mut append: impl FnMut(&mut T, C),
) -> Result<(), CommandError> {
    let index_map = parent_list
        .iter()
        .enumerate()
        .map(|(index, parent)| (key(parent), index))
        .collect::<HashMap<_, _>>();
    for (id, child) in child_list {
        let index = index_map
            .get(&id)
            .ok_or_else(|| CommandError::conflict("完整快照包含缺失父资源的关联"))?;
        append(&mut parent_list[*index], child);
    }
    Ok(())
}
