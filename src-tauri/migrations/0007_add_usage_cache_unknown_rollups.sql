ALTER TABLE usage_daily_rollups
    ADD COLUMN cache_unknown_attempt_count INTEGER NOT NULL DEFAULT 0 CHECK (cache_unknown_attempt_count >= 0);
