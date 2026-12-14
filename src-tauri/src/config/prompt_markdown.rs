use crate::{
    domain::{CommandError, ErrorCode, prompt_sync::*},
    platform::{credential::SecretValue, filesystem::sha256_bytes},
};
use std::ops::Range;
use uuid::Uuid;

const BEGIN: &str = "\n<!-- agent-dock:prompts:begin -->\n";
const END: &str = "<!-- agent-dock:prompts:end -->\n";
const RESERVED: &str = "agent-dock:prompt";

fn region(bytes: &[u8]) -> Result<Option<Range<usize>>, CommandError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "Prompt 文件必须为 UTF-8"))?;
    if text.contains('\0') {
        return Err(CommandError::invalid("Prompt 文件不能含 NUL"));
    }
    let begin = text.find(BEGIN);
    let end = text.find(END);
    match (begin, end) {
        (None, None) if !text.contains(RESERVED) => Ok(None),
        (Some(start), Some(end))
            if start < end
                && text.matches(BEGIN).count() == 1
                && text.matches(END).count() == 1 =>
        {
            let finish = end + END.len();
            if text[..start].contains(RESERVED) || text[finish..].contains(RESERVED) {
                return Err(CommandError::conflict("Prompt 区外存在未知受管标记"));
            }
            Ok(Some(start..finish))
        }
        _ => Err(CommandError::conflict("Prompt 标记重复、截断或归属不明")),
    }
}

pub(crate) fn fingerprint(bytes: &[u8]) -> Result<String, CommandError> {
    let range = region(bytes)?;
    Ok(match range {
        Some(range) => format!("present:{}", sha256_bytes(&bytes[range])),
        None => "absent".into(),
    })
}

/// 初次接管完整原文；已有或残缺标记不能借此重新认领。
pub(crate) fn read_native_source(bytes: &[u8]) -> Result<String, CommandError> {
    if bytes.len() > 1024 * 1024 + 3 {
        return Err(CommandError::invalid("初始 Prompt 正文超过 1 MiB"));
    }
    if region(bytes)?.is_some() {
        return Err(CommandError::conflict("文件已包含受管区，请使用来源审查"));
    }
    let body = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let text = std::str::from_utf8(body)
        .map_err(|_| CommandError::new(ErrorCode::ParseFailed, "Prompt 文件必须为 UTF-8"))?;
    if text.trim().is_empty()
        || body.len() > 1024 * 1024
        || text
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
    {
        return Err(CommandError::invalid(
            "初始 Prompt 为空、超限或包含控制字符",
        ));
    }
    Ok(text.to_owned())
}

pub(crate) fn merge_native(
    original: &[u8],
    selection: &PromptSyncSelection,
    file_path: &str,
    source_list: &[PromptSyncItem],
) -> Result<PromptProjection, CommandError> {
    read_native_source(original)?;
    // 原文已成为一个受管资源，区外只保留原文件的编码标记，避免加载两份指令。
    let prefix = if original.starts_with(b"\xef\xbb\xbf") {
        &original[..3]
    } else {
        &[]
    };
    let mut projection = merge(prefix, selection, file_path, source_list, None)?;
    projection.has_change = projection.content.bytes() != original;
    Ok(projection)
}

/// 重新导入允许正文外改，但绝不凭标记接管未知 UUID 或区外原文。
pub(crate) fn read_source_blocks(
    original: &[u8],
    selection: &PromptSyncSelection,
    file_path: &str,
    previous: &PromptSyncManifest,
) -> Result<(Vec<PromptSourceBlock>, PromptSyncManifest), CommandError> {
    if previous.tool_id != selection.tool_id
        || previous.file_path != file_path
        || previous.item_list.is_empty()
        || previous.item_list.len() > 200
    {
        return Err(CommandError::conflict("此目标没有可重新导入的受管归属"));
    }
    let range = region(original)?
        .ok_or_else(|| CommandError::conflict("受管区已移除，不能自动重新认领"))?;
    let region_text = std::str::from_utf8(&original[range.clone()])
        .map_err(|_| CommandError::invalid("Prompt 必须为 UTF-8"))?;
    let mut remaining = &region_text[BEGIN.len()..region_text.len() - END.len()];
    let mut block_list = Vec::new();
    let mut receipt_list = Vec::new();
    let mut id_set = std::collections::HashSet::new();
    let previous_id_set = previous
        .item_list
        .iter()
        .map(|item| item.prompt_id)
        .collect::<std::collections::HashSet<_>>();
    if previous_id_set.len() != previous.item_list.len() {
        return Err(CommandError::conflict("旧归属包含重复段落"));
    }
    let mut total_size = 0;
    while !remaining.is_empty() {
        let id_text = remaining
            .strip_prefix("<!-- agent-dock:prompt:")
            .and_then(|text| text.get(..36))
            .ok_or_else(|| CommandError::conflict("受管段落起始标记无效"))?;
        let id =
            Uuid::parse_str(id_text).map_err(|_| CommandError::conflict("受管段落 UUID 无效"))?;
        if id.get_version_num() != 4 || !previous_id_set.contains(&id) || !id_set.insert(id) {
            return Err(CommandError::conflict("受管段落未知、重复或归属不明"));
        }
        let begin = format!("<!-- agent-dock:prompt:{id}:begin -->\n");
        let end = format!("<!-- agent-dock:prompt:{id}:end -->\n");
        let body = remaining
            .strip_prefix(&begin)
            .ok_or_else(|| CommandError::conflict("受管段落标记不完整"))?;
        let end_index = body
            .find(&end)
            .ok_or_else(|| CommandError::conflict("受管段落结束标记缺失"))?;
        let content = body[..end_index]
            .strip_suffix('\n')
            .ok_or_else(|| CommandError::conflict("受管段落缺少稳定分隔"))?;
        total_size += content.len();
        if content.is_empty()
            || content.len() > 1024 * 1024
            || total_size > 8 * 1024 * 1024
            || content.contains(RESERVED)
            || content
                .chars()
                .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
        {
            return Err(CommandError::invalid(
                "受管正文为空、超限或含不支持标记/控制字符",
            ));
        }
        let length = begin.len() + end_index + end.len();
        receipt_list.push(PromptBlockReceipt {
            prompt_id: id,
            block_hash: sha256_bytes(&remaining.as_bytes()[..length]),
        });
        block_list.push(PromptSourceBlock {
            prompt_id: id,
            content: content.into(),
        });
        remaining = &remaining[length..];
    }
    if id_set != previous_id_set {
        return Err(CommandError::conflict(
            "来源段落集合已变化，不能部分重新导入",
        ));
    }
    Ok((
        block_list,
        PromptSyncManifest {
            tool_id: selection.tool_id.clone(),
            file_path: file_path.into(),
            region_hash: Some(sha256_bytes(&original[range])),
            item_list: receipt_list,
        },
    ))
}

pub(crate) struct PromptProjection {
    pub content: SecretValue,
    pub manifest: PromptSyncManifest,
    pub change_list: Vec<PromptSyncChange>,
    pub has_change: bool,
    pub order_changed: bool,
}

/// 区外原文字节保持不变；只有最新成功收据能证明整个受管区归属。
pub(crate) fn merge(
    original: &[u8],
    selection: &PromptSyncSelection,
    file_path: &str,
    source_list: &[PromptSyncItem],
    previous: Option<&PromptSyncManifest>,
) -> Result<PromptProjection, CommandError> {
    let range = region(original)?;
    if let Some(range) = &range {
        let owned = previous.is_some_and(|receipt| {
            receipt.tool_id == selection.tool_id
                && receipt.file_path == file_path
                && receipt.region_hash.as_deref()
                    == Some(sha256_bytes(&original[range.clone()]).as_str())
        });
        if !owned {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "Prompt 受管区没有归属收据或已被外部修改，请人工核对",
            ));
        }
    }
    let mut managed = String::new();
    let mut item_list = Vec::new();
    let mut change_list = Vec::new();
    for source in source_list {
        if source.enabled {
            if source.content.contains(RESERVED)
                || source
                    .content
                    .chars()
                    .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
            {
                return Err(CommandError::invalid(
                    "Prompt 正文包含保留标记或不支持的控制字符",
                ));
            }
            let content = source.content.replace("\r\n", "\n");
            let block = format!(
                "<!-- agent-dock:prompt:{}:begin -->\n{}\n<!-- agent-dock:prompt:{}:end -->\n",
                source.prompt_id,
                content.trim_end_matches('\n'),
                source.prompt_id
            );
            let block_hash = sha256_bytes(block.as_bytes());
            let old = previous.and_then(|receipt| {
                receipt
                    .item_list
                    .iter()
                    .find(|item| item.prompt_id == source.prompt_id)
            });
            change_list.push(PromptSyncChange {
                prompt_id: source.prompt_id,
                name: Some(source.name.clone()),
                action: if range.is_none() || old.is_none() {
                    "add"
                } else if old.is_some_and(|item| item.block_hash == block_hash) {
                    "unchanged"
                } else {
                    "update"
                }
                .into(),
            });
            item_list.push(PromptBlockReceipt {
                prompt_id: source.prompt_id,
                block_hash,
            });
            managed.push_str(&block);
        }
    }
    if let Some(previous) = previous {
        for old in &previous.item_list {
            if !item_list.iter().any(|item| item.prompt_id == old.prompt_id) {
                change_list.push(PromptSyncChange {
                    prompt_id: old.prompt_id,
                    name: source_list
                        .iter()
                        .find(|item| item.prompt_id == old.prompt_id)
                        .map(|item| item.name.clone()),
                    action: if range.is_some() {
                        "remove"
                    } else {
                        "unchanged"
                    }
                    .into(),
                });
            }
        }
    }
    let desired = if item_list.is_empty() {
        String::new()
    } else {
        format!("{BEGIN}{managed}{END}")
    };
    let region_hash = (!desired.is_empty()).then(|| sha256_bytes(desired.as_bytes()));
    let order_changed = previous.is_some_and(|receipt| {
        receipt
            .item_list
            .iter()
            .map(|item| item.prompt_id)
            .collect::<Vec<_>>()
            != item_list
                .iter()
                .map(|item| item.prompt_id)
                .collect::<Vec<_>>()
    });
    let mut output = Vec::with_capacity(original.len() + desired.len());
    if let Some(range) = &range {
        output.extend_from_slice(&original[..range.start]);
        output.extend_from_slice(&original[range.end..]);
    } else {
        output.extend_from_slice(original);
    }
    // 已有受管区也统一移到区外正文末尾；字节一致时原地返回，避免重复同步重写。
    if let Some(range) = range {
        if original[range.clone()] == *desired.as_bytes() {
            output.clear();
            output.extend_from_slice(original);
        } else {
            output.extend_from_slice(desired.as_bytes());
        }
    } else {
        output.extend_from_slice(desired.as_bytes());
    }
    if matches!(
        selection.tool_id,
        crate::domain::ToolId::Codex | crate::domain::ToolId::GeminiCli
    ) && output.len() > 1024 * 1024
    {
        return Err(CommandError::new(
            ErrorCode::BodyTooLarge,
            "用户指令完整文件超过当前工具的 1 MiB 预算，请减少正文后重新预览",
        ));
    }
    let has_change = output != original;
    Ok(PromptProjection {
        content: SecretValue::new(output),
        manifest: PromptSyncManifest {
            tool_id: selection.tool_id.clone(),
            file_path: file_path.into(),
            region_hash,
            item_list,
        },
        change_list,
        has_change,
        order_changed,
    })
}
