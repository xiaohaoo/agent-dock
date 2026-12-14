-- FTS5 只作为 session_messages 的检索索引，正文仍以主表为准。
CREATE VIRTUAL TABLE session_message_fts USING fts5(
    content,
    content='session_messages',
    content_rowid='rowid',
    tokenize='trigram'
);

INSERT INTO session_message_fts(rowid, content)
SELECT rowid, COALESCE(content, '')
FROM session_messages;

CREATE TRIGGER session_messages_fts_after_insert
AFTER INSERT ON session_messages
WHEN NEW.content IS NOT NULL
BEGIN
    INSERT INTO session_message_fts(rowid, content) VALUES (NEW.rowid, NEW.content);
END;

CREATE TRIGGER session_messages_fts_after_delete
AFTER DELETE ON session_messages
WHEN OLD.content IS NOT NULL
BEGIN
    INSERT INTO session_message_fts(session_message_fts, rowid, content)
    VALUES ('delete', OLD.rowid, OLD.content);
END;

CREATE TRIGGER session_messages_fts_after_update
AFTER UPDATE OF content ON session_messages
BEGIN
    INSERT INTO session_message_fts(session_message_fts, rowid, content)
    SELECT 'delete', OLD.rowid, OLD.content
    WHERE OLD.content IS NOT NULL;
    INSERT INTO session_message_fts(rowid, content)
    SELECT NEW.rowid, NEW.content
    WHERE NEW.content IS NOT NULL;
END;
