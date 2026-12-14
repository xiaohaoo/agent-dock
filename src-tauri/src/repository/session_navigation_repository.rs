use super::{Database, session_repository::session_message_from_row};
use crate::domain::{CommandError, Page, session::*};
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

impl Database {
    pub fn session_outline(
        &self,
        query: &SessionOutlineQuery,
    ) -> Result<Page<SessionOutlineEntry>, CommandError> {
        query.validate()?;
        let cursor = query
            .cursor
            .as_deref()
            .map(str::parse::<i64>)
            .transpose()
            .map_err(|_| CommandError::invalid("会话大纲游标无效"))?;
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let transaction = connection.transaction()?;
        let exists: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1)",
            [query.session_id.to_string()],
            |row| row.get(0),
        )?;
        if !exists {
            return Err(CommandError::not_found("会话不存在"));
        }
        let mut item_list = {
            let mut statement = transaction.prepare(
                "SELECT id,sequence,message_type,substr(content,1,120),created_at FROM session_messages WHERE session_id=?1 AND (?2 IS NULL OR sequence>?2) ORDER BY sequence LIMIT ?3",
            )?;
            statement
                .query_map(
                    params![query.session_id.to_string(), cursor, query.limit + 1],
                    |row| {
                        let id: String = row.get(0)?;
                        let message_id = Uuid::parse_str(&id).map_err(|error| {
                            rusqlite::Error::FromSqlConversionFailure(
                                0,
                                rusqlite::types::Type::Text,
                                Box::new(error),
                            )
                        })?;
                        Ok(SessionOutlineEntry {
                            message_id,
                            sequence: row.get(1)?,
                            message_type: row.get(2)?,
                            summary: row.get(3)?,
                            created_at: row.get(4)?,
                        })
                    },
                )?
                .collect::<Result<Vec<_>, _>>()?
        };
        let has_more = item_list.len() > query.limit as usize;
        item_list.truncate(query.limit as usize);
        let next_cursor = has_more
            .then(|| item_list.last().map(|item| item.sequence.to_string()))
            .flatten();
        transaction.commit()?;
        Ok(Page {
            items: item_list,
            has_more,
            next_cursor,
        })
    }

    pub fn session_message_window(
        &self,
        request: &SessionMessageWindowRequest,
    ) -> Result<SessionMessageWindow, CommandError> {
        request.validate()?;
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let transaction = connection.transaction()?;
        let anchor_sequence: u64 = transaction.query_row(
            "SELECT m.sequence FROM session_messages m JOIN sessions s ON s.id=m.session_id WHERE m.session_id=?1 AND m.id=?2",
            params![request.session_id.to_string(),request.message_id.to_string()], |row| row.get(0),
        ).optional()?.ok_or_else(|| CommandError::not_found("事件不存在或不属于此会话，请重新读取大纲"))?;
        // sequence 可有间隙；按真实事件取上下文，不能减去固定序号猜测起点。
        let mut message_list = {
            let mut statement = transaction.prepare(
                "SELECT id,sequence,message_type,content,metadata_json,created_at FROM session_messages WHERE session_id=?1 AND sequence<?2 ORDER BY sequence DESC LIMIT 24",
            )?;
            statement
                .query_map(
                    params![request.session_id.to_string(), anchor_sequence],
                    session_message_from_row,
                )?
                .collect::<Result<Vec<_>, _>>()?
        };
        message_list.reverse();
        {
            let mut statement = transaction.prepare(
                "SELECT id,sequence,message_type,content,metadata_json,created_at FROM session_messages WHERE session_id=?1 AND sequence>=?2 ORDER BY sequence LIMIT 26",
            )?;
            let following_list = statement
                .query_map(
                    params![request.session_id.to_string(), anchor_sequence],
                    session_message_from_row,
                )?
                .collect::<Result<Vec<_>, _>>()?;
            message_list.extend(following_list);
        }
        let first = message_list
            .first()
            .ok_or_else(|| CommandError::internal("会话定位缺少锚点"))?;
        let last = message_list
            .last()
            .ok_or_else(|| CommandError::internal("会话定位缺少终点"))?;
        let (has_earlier, has_later): (bool,bool) = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM session_messages WHERE session_id=?1 AND sequence<?2),EXISTS(SELECT 1 FROM session_messages WHERE session_id=?1 AND sequence>?3)",
            params![request.session_id.to_string(),first.sequence,last.sequence], |row| Ok((row.get(0)?,row.get(1)?)),
        )?;
        transaction.commit()?;
        Ok(SessionMessageWindow {
            session_id: request.session_id,
            anchor_message_id: request.message_id,
            message_list,
            has_earlier,
            has_later,
        })
    }
}
