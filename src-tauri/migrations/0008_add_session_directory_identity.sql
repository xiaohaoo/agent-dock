-- 本机工作目录与用于筛选的稳定身份分开保存，不把任意路径作为查询参数。
ALTER TABLE sessions ADD COLUMN directory_id TEXT;
CREATE INDEX idx_sessions_directory_id ON sessions(directory_id);
ALTER TABLE session_messages ADD COLUMN source_message_id TEXT;
CREATE UNIQUE INDEX uidx_session_messages_session_id_source_message_id ON session_messages(session_id,source_message_id);
