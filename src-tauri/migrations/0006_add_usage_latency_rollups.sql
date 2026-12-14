ALTER TABLE usage_daily_rollups
    ADD COLUMN first_byte_sum_ms INTEGER NOT NULL DEFAULT 0 CHECK (first_byte_sum_ms >= 0);
ALTER TABLE usage_daily_rollups
    ADD COLUMN first_byte_sample_count INTEGER NOT NULL DEFAULT 0 CHECK (first_byte_sample_count >= 0);
ALTER TABLE usage_daily_rollups
    ADD COLUMN output_rate_token_sum INTEGER NOT NULL DEFAULT 0 CHECK (output_rate_token_sum >= 0);
ALTER TABLE usage_daily_rollups
    ADD COLUMN output_rate_duration_sum_ms INTEGER NOT NULL DEFAULT 0 CHECK (output_rate_duration_sum_ms >= 0);
ALTER TABLE usage_daily_rollups
    ADD COLUMN output_rate_sample_count INTEGER NOT NULL DEFAULT 0 CHECK (output_rate_sample_count >= 0);
