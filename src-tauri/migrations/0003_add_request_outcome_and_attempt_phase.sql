-- 逻辑终态独立于单次尝试事实，兼容旧记录的 NULL 终态。
ALTER TABLE request_logs ADD COLUMN request_outcome TEXT CHECK (request_outcome IN ('success','failure','unknown','cancelled'));
ALTER TABLE request_logs ADD COLUMN request_error_code TEXT;
ALTER TABLE request_logs ADD COLUMN attempt_number INTEGER NOT NULL DEFAULT 1 CHECK (attempt_number >= 1 AND (data_source <> 'routing' OR attempt_number <= 3));
ALTER TABLE request_logs ADD COLUMN dispatch_state TEXT NOT NULL DEFAULT 'unknown' CHECK (dispatch_state IN ('not_dispatched','dispatched','responded','unknown'));
