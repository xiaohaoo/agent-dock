use super::{
    Database,
    provider_repository::{find_provider, operation_result, request_hash, store_operation},
};
use crate::domain::{preset::*, *};
use rusqlite::{Connection, params};
use serde_json::{Map, Value};
use uuid::Uuid;

impl Database {
    pub(crate) fn apply_provider_preset(
        &self,
        request: &ProviderPresetApplyRequest,
        preset: &ProviderPresetView,
    ) -> Result<ProviderView, CommandError> {
        self.transaction(|transaction| {
            let hash = request_hash(&("provider_preset_apply", request))?;
            let write = ProviderWriteRequest {
                operation_id: request.operation_id,
                provider_id: None,
                expected_revision: 0,
                patch: preset.patch(),
                credential_changes: Vec::new(),
                confirm: true,
            };
            match operation_result::<ProviderView>(transaction, request.operation_id, &hash) {
                Ok(Some(view)) => return Ok(view),
                Ok(None) => (),
                // 旧摘要只能用不可变历史模板重建，不能把新版字段当成旧请求。
                Err(error) if matches!(error.code, ErrorCode::OperationIdConflict) => {
                    let Some(legacy) = provider_presets_seed_zero()
                        .iter()
                        .find(|item| item.preset_id == request.preset_id)
                    else {
                        return Err(error);
                    };
                    return operation_result(
                        transaction,
                        request.operation_id,
                        &request_hash(&ProviderWriteRequest {
                            patch: legacy.patch(),
                            ..write
                        })?,
                    )?
                    .ok_or(error);
                }
                Err(error) => return Err(error),
            }
            let view = Self::write_provider_in_transaction(transaction, &write)?;
            write_source(
                transaction,
                view.provider_id,
                &ProviderPresetSource {
                    format_version: 1,
                    preset_id: preset.preset_id.clone(),
                    seed_version: preset.seed_version,
                    baseline: preset.patch(),
                    user_field_set: Default::default(),
                },
            )?;
            store_operation(
                transaction,
                request.operation_id,
                "provider",
                Some(view.provider_id),
                &hash,
                &view,
                unix_millis()?,
            )?;
            Ok(view)
        })
    }

    pub(crate) fn provider_preset_preview(
        &self,
        provider_id: Uuid,
        preset_list: &[ProviderPresetView],
    ) -> Result<Option<ProviderPresetUpdatePreview>, CommandError> {
        self.transaction(|transaction| {
            Ok(prepare_update(transaction, provider_id, preset_list)?
                .map(|(preview, _, _)| preview))
        })
    }

    pub(crate) fn update_provider_preset(
        &self,
        request: &ProviderPresetUpdateRequest,
        preset_list: &[ProviderPresetView],
    ) -> Result<ProviderView, CommandError> {
        self.transaction(|transaction| {
            let hash = request_hash(&("provider_preset_update", request))?;
            if let Some(view) = operation_result(transaction, request.operation_id, &hash)? {
                return Ok(view);
            }
            let (preview, source, patch) =
                prepare_update(transaction, request.provider_id, preset_list)?.ok_or_else(
                    || CommandError::conflict("Provider 没有可核实的预设来源，不能自动更新"),
                )?;
            if preview.provider_revision != request.expected_revision
                || preview.preview_hash != request.preview_hash
            {
                return Err(CommandError::conflict("Provider 或预设已变化，请重新预览"));
            }
            if !preview.can_update {
                return Err(CommandError::conflict("当前预设没有新版本"));
            }
            let view = Self::write_provider_in_transaction(
                transaction,
                &ProviderWriteRequest {
                    operation_id: request.operation_id,
                    provider_id: Some(request.provider_id),
                    expected_revision: request.expected_revision,
                    patch,
                    credential_changes: Vec::new(),
                    confirm: true,
                },
            )?;
            // 系统更新不能被普通编辑钩子误记为用户改动；冻结来源在同一事务中替换。
            write_source(transaction, request.provider_id, &source)?;
            store_operation(
                transaction,
                request.operation_id,
                "provider",
                Some(view.provider_id),
                &hash,
                &view,
                unix_millis()?,
            )?;
            Ok(view)
        })
    }
}

fn prepare_update(
    connection: &Connection,
    provider_id: Uuid,
    preset_list: &[ProviderPresetView],
) -> Result<
    Option<(
        ProviderPresetUpdatePreview,
        ProviderPresetSource,
        ProviderPatch,
    )>,
    CommandError,
> {
    let provider = find_provider(connection, provider_id)?;
    let (_, Some(mut source)) = read_source(connection, provider_id)? else {
        return Ok(None);
    };
    let preset = preset_list
        .iter()
        .find(|item| item.preset_id == source.preset_id)
        .ok_or_else(|| {
            CommandError::new(ErrorCode::UnsupportedVersion, "当前程序不包含该预设模板")
        })?;
    if preset.seed_version < source.seed_version {
        return Err(CommandError::new(
            ErrorCode::UnsupportedVersion,
            "预设来源版本高于当前程序，不能降级",
        ));
    }
    let baseline_map = field_map(&source.baseline)?;
    let target_map = field_map(&preset.patch())?;
    if preset.seed_version == source.seed_version
        && PRESET_FIELD_LIST
            .iter()
            .any(|field| baseline_map.get(*field) != target_map.get(*field))
    {
        return Err(CommandError::conflict(
            "同版本预设模板内容发生变化，请核实模板版本",
        ));
    }
    let preview_hash = request_hash(&(&provider, &source, preset))?;
    let mut merged_map = field_map(&provider_patch(&provider))?;
    let mut field_list = Vec::new();
    for field in PRESET_FIELD_LIST {
        let current_value = merged_map
            .get(field)
            .cloned()
            .ok_or_else(|| CommandError::internal("预设字段缺失"))?;
        let is_user_owned = source.user_field_set.contains(field)
            || baseline_map.get(field) != Some(&current_value);
        if is_user_owned {
            source.user_field_set.insert(field.into());
        }
        let proposed_value = if is_user_owned {
            current_value.clone()
        } else {
            target_map
                .get(field)
                .cloned()
                .ok_or_else(|| CommandError::internal("预设字段缺失"))?
        };
        merged_map.insert(field.into(), proposed_value.clone());
        field_list.push(ProviderPresetFieldChange {
            field: field.into(),
            current_value,
            proposed_value,
            is_user_owned,
        });
    }
    let patch: ProviderPatch = serde_json::from_value(Value::Object(merged_map))
        .map_err(|_| CommandError::internal("预设更新字段无法解析"))?;
    patch.validate()?;
    let preview = ProviderPresetUpdatePreview {
        provider_id,
        provider_revision: provider.revision,
        preset_id: source.preset_id.clone(),
        current_seed_version: source.seed_version,
        available_seed_version: preset.seed_version,
        can_update: preset.seed_version > source.seed_version,
        preview_hash,
        field_list,
    };
    source.seed_version = preset.seed_version;
    source.baseline = preset.patch();
    Ok(Some((preview, source, patch)))
}

pub(super) fn mark_user_fields(
    connection: &Connection,
    current: &ProviderView,
    patch: &ProviderPatch,
) -> Result<(), CommandError> {
    let (_, Some(mut source)) = read_source(connection, current.provider_id)? else {
        return Ok(());
    };
    let current_map = field_map(&provider_patch(current))?;
    let patch_map = field_map(patch)?;
    for field in PRESET_FIELD_LIST {
        if current_map.get(field) != patch_map.get(field) {
            source.user_field_set.insert(field.into());
        }
    }
    write_source(connection, current.provider_id, &source)
}

fn read_source(
    connection: &Connection,
    provider_id: Uuid,
) -> Result<(Map<String, Value>, Option<ProviderPresetSource>), CommandError> {
    let metadata: String = connection.query_row(
        "SELECT metadata_json FROM providers WHERE id=?1",
        [provider_id.to_string()],
        |row| row.get(0),
    )?;
    let value: Value = serde_json::from_str(&metadata)
        .map_err(|_| CommandError::conflict("Provider 元数据无法解析"))?;
    let metadata_map = value
        .as_object()
        .cloned()
        .ok_or_else(|| CommandError::conflict("Provider 元数据格式无效"))?;
    let source = metadata_map
        .get("presetSource")
        .map(decode_source)
        .transpose()?;
    Ok((metadata_map, source))
}

fn decode_source(value: &Value) -> Result<ProviderPresetSource, CommandError> {
    let source: ProviderPresetSource = serde_json::from_value(value.clone())
        .map_err(|_| CommandError::conflict("Provider 预设来源记录无效"))?;
    source.validate()?;
    Ok(source)
}

fn write_source(
    connection: &Connection,
    provider_id: Uuid,
    source: &ProviderPresetSource,
) -> Result<(), CommandError> {
    let (mut metadata_map, _) = read_source(connection, provider_id)?;
    metadata_map.insert(
        "presetSource".into(),
        serde_json::to_value(source).map_err(|_| CommandError::internal("预设来源无法编码"))?,
    );
    connection.execute(
        "UPDATE providers SET metadata_json=?2 WHERE id=?1",
        params![
            provider_id.to_string(),
            Value::Object(metadata_map).to_string()
        ],
    )?;
    Ok(())
}

/// ADSN 不传递本机来源；其他未知元数据仍须拒绝，不能悄悄丢失。
pub(super) fn validate_export_metadata(value: &Value) -> Result<(), CommandError> {
    let metadata_map = value
        .as_object()
        .ok_or_else(|| CommandError::conflict("Provider 元数据格式无效"))?;
    if metadata_map.keys().any(|key| key != "presetSource") {
        return Err(CommandError::new(
            ErrorCode::UnsupportedVersion,
            "Provider 包含尚未支持导出的元数据",
        ));
    }
    if let Some(source) = metadata_map.get("presetSource") {
        decode_source(source)?;
    }
    Ok(())
}
