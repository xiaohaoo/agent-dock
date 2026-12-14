use super::{SessionMessageView, SessionView};
use crate::domain::{CommandError, ErrorCode, ToolId};
use serde_json::Value;
use uuid::Uuid;

/// 仅从已核实的原生起止事件确定轮次，不用相邻用户消息或工具调用猜测。
pub(crate) fn select_codex_turn(
    session: &SessionView,
    anchor_message_id: Uuid,
) -> Result<(&str, &[SessionMessageView]), CommandError> {
    let first = session.message_list.first().ok_or_else(unsupported)?;
    let metadata = &first.metadata_json["event"];
    if session.tool_id != ToolId::Codex
        || metadata["type"] != "session_meta"
        || metadata["ordinal"] != 0
        || metadata["payload"]["cli_version"] != "0.162.1"
        || metadata["payload"]["thread_source"] != "user"
        || metadata["payload"]["id"] != session.source_session_id
        || metadata["payload"]["session_id"] != session.source_session_id
    {
        return Err(unsupported());
    }
    let anchor = session
        .message_list
        .iter()
        .find(|message| message.message_id == anchor_message_id)
        .ok_or_else(|| CommandError::not_found("轮次锚点不属于此会话"))?;
    let selected_turn_id = turn_id(&anchor.metadata_json["event"])
        .filter(|value| !value.is_empty())
        .ok_or_else(unsupported)?;
    let mut start = None;
    let mut end = None;
    for (index, message) in session.message_list.iter().enumerate() {
        let event = &message.metadata_json["event"];
        if turn_id(event) != Some(selected_turn_id) || event["type"] != "event_msg" {
            continue;
        }
        let boundary = match event["payload"]["type"].as_str() {
            Some("task_started") => &mut start,
            Some("task_complete") => &mut end,
            _ => continue,
        };
        if boundary.replace(index).is_some() {
            return Err(unsupported());
        }
    }
    let (start, end) = start
        .zip(end)
        .filter(|(start, end)| start < end)
        .ok_or_else(unsupported)?;
    let mut previous_ordinal = None;
    let mut previous_event = None;
    for (index, message) in session.message_list.iter().enumerate() {
        let event = &message.metadata_json["event"];
        let event_turn_id = turn_id(event);
        if index < start || index > end {
            if event_turn_id == Some(selected_turn_id) {
                return Err(unsupported());
            }
            continue;
        }
        let ordinal = event["ordinal"].as_u64().ok_or_else(unsupported)?;
        if event_turn_id.is_some_and(|value| value != selected_turn_id)
            || previous_ordinal.is_some_and(|previous| ordinal < previous)
            || (previous_ordinal == Some(ordinal) && previous_event != Some(event))
            || (index != start
                && index != end
                && event["type"] == "event_msg"
                && matches!(
                    event["payload"]["type"].as_str(),
                    Some("task_started" | "task_complete")
                ))
        {
            return Err(unsupported());
        }
        previous_ordinal = Some(ordinal);
        previous_event = Some(event);
    }
    if !session.message_list[start..=end]
        .iter()
        .any(|message| message.message_id == anchor_message_id)
    {
        return Err(unsupported());
    }
    Ok((selected_turn_id, &session.message_list[start..=end]))
}

fn turn_id(event: &Value) -> Option<&str> {
    event["payload"]["turn_id"].as_str().or_else(|| {
        event["payload"]["internal_chat_message_metadata_passthrough"]["turn_id"].as_str()
    })
}

fn unsupported() -> CommandError {
    CommandError::new(
        ErrorCode::UnsupportedVersion,
        "完整轮次起止尚未核实或当前索引不完整，请重新索引；仍可复制单事件或完整已索引会话",
    )
}
