-- 与《实现方案》第 5 章一致；版本号在迁移事务内提交。
CREATE TABLE settings
(
    key        TEXT NOT NULL PRIMARY KEY,
    value_json TEXT    NOT NULL CHECK (json_valid(value_json)),
    revision   INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_at INTEGER NOT NULL
);

CREATE TABLE backup_records
(
    id           TEXT NOT NULL PRIMARY KEY,
    backup_type  TEXT    NOT NULL CHECK (backup_type IN
        ('database', 'tool_first_write', 'tool_takeover', 'operation_rollback', 'prompt')),
    operation_id TEXT,
    tool_id      TEXT,
    source_path_id TEXT,
    backup_path  TEXT    NOT NULL UNIQUE,
    content_hash TEXT    NOT NULL,
    file_size    INTEGER NOT NULL CHECK (file_size >= 0),
    storage_format TEXT NOT NULL CHECK (storage_format IN ('plain', 'encrypted')),
    envelope_version INTEGER CHECK (envelope_version IS NULL OR envelope_version >= 1),
    key_wrap_mode TEXT NOT NULL CHECK (key_wrap_mode IN ('none', 'keychain', 'recovery_password')),
    keychain_ref_json TEXT CHECK (keychain_ref_json IS NULL OR json_valid(keychain_ref_json)),
    verified_at  INTEGER,
    created_at   INTEGER NOT NULL,
    CHECK (
        (backup_type = 'operation_rollback' AND operation_id IS NOT NULL)
        OR backup_type <> 'operation_rollback'
    ),
    CHECK (
        (storage_format = 'plain' AND key_wrap_mode = 'none' AND envelope_version IS NULL AND keychain_ref_json IS NULL)
        OR (storage_format = 'encrypted' AND key_wrap_mode = 'keychain' AND envelope_version IS NOT NULL AND keychain_ref_json IS NOT NULL)
        OR (storage_format = 'encrypted' AND key_wrap_mode = 'recovery_password' AND envelope_version IS NOT NULL AND keychain_ref_json IS NULL)
    )
);

CREATE TABLE providers
(
    id             TEXT NOT NULL PRIMARY KEY,
    name           TEXT    NOT NULL,
    name_zh        TEXT,
    category       TEXT    NOT NULL CHECK (category IN ('official', 'custom', 'local', 'preset')),
    protocol       TEXT    NOT NULL CHECK (protocol IN ('anthropic_messages', 'openai_chat', 'openai_responses', 'gemini_native')),
    base_url       TEXT    NOT NULL,
    auth_type      TEXT    NOT NULL CHECK (auth_type IN ('api_key', 'oauth', 'custom_header', 'none')),
    route_eligibility TEXT NOT NULL DEFAULT 'unknown' CHECK (route_eligibility IN ('allowed', 'denied', 'unknown')),
    verification_state TEXT NOT NULL DEFAULT 'unverified' CHECK (verification_state IN ('verified', 'unverified', 'expired', 'invalid')),
    verified_at    INTEGER,
    verification_source TEXT,
    enabled        INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    sort_order     INTEGER NOT NULL DEFAULT 0,
    metadata_json  TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(metadata_json)),
    revision       INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    created_at     INTEGER NOT NULL,
    updated_at     INTEGER NOT NULL
);

CREATE TABLE provider_models
(
    id                                     TEXT NOT NULL PRIMARY KEY,
    provider_id                            TEXT    NOT NULL,
    model_id                               TEXT    NOT NULL,
    display_name                           TEXT,
    context_window                         INTEGER CHECK (context_window >= 0),
    supports_tools                         INTEGER NOT NULL DEFAULT 0 CHECK (supports_tools IN (0, 1)),
    supports_thinking                      INTEGER NOT NULL DEFAULT 0 CHECK (supports_thinking IN (0, 1)),
    supports_vision                        INTEGER NOT NULL DEFAULT 0 CHECK (supports_vision IN (0, 1)),
    input_price_per_million_nano_usd        INTEGER CHECK (input_price_per_million_nano_usd >= 0),
    output_price_per_million_nano_usd       INTEGER CHECK (output_price_per_million_nano_usd >= 0),
    cache_read_price_per_million_nano_usd   INTEGER CHECK (cache_read_price_per_million_nano_usd >= 0),
    cache_write_price_per_million_nano_usd  INTEGER CHECK (cache_write_price_per_million_nano_usd >= 0),
    metadata_json                          TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(metadata_json)),
    revision                               INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    UNIQUE (provider_id, model_id),
    FOREIGN KEY (provider_id) REFERENCES providers (id) ON DELETE CASCADE
);

CREATE TABLE model_pricing
(
    model_id                              TEXT NOT NULL PRIMARY KEY,
    display_name                          TEXT    NOT NULL,
    input_price_per_million_nano_usd       INTEGER CHECK (input_price_per_million_nano_usd >= 0),
    output_price_per_million_nano_usd      INTEGER CHECK (output_price_per_million_nano_usd >= 0),
    cache_read_price_per_million_nano_usd  INTEGER CHECK (cache_read_price_per_million_nano_usd >= 0),
    cache_write_price_per_million_nano_usd INTEGER CHECK (cache_write_price_per_million_nano_usd >= 0),
    price_source                          TEXT    NOT NULL CHECK (price_source IN ('builtin', 'imported', 'user')),
    revision                              INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_at                            INTEGER NOT NULL
);

CREATE TABLE provider_credentials
(
    provider_id      TEXT    NOT NULL,
    credential_kind  TEXT    NOT NULL CHECK (credential_kind IN ('api_key', 'oauth_access_token', 'oauth_refresh_token', 'custom_header')),
    slot             TEXT    NOT NULL DEFAULT '',
    credential_ref_version INTEGER NOT NULL DEFAULT 1 CHECK (credential_ref_version >= 1),
    keychain_service TEXT    NOT NULL,
    keychain_account TEXT    NOT NULL,
    account_label    TEXT,
    revision         INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_at       INTEGER NOT NULL,
    PRIMARY KEY (provider_id, credential_kind, slot),
    FOREIGN KEY (provider_id) REFERENCES providers (id) ON DELETE CASCADE
);

CREATE TABLE tool_bindings
(
    tool_id             TEXT NOT NULL PRIMARY KEY,
    mode                TEXT    NOT NULL CHECK (mode IN ('direct', 'routing', 'aggregation')),
    current_provider_id TEXT,
    direct_provider_id  TEXT,
    route_provider_id   TEXT,
    revision            INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_at          INTEGER NOT NULL,
    FOREIGN KEY (current_provider_id) REFERENCES providers (id),
    FOREIGN KEY (direct_provider_id) REFERENCES providers (id),
    FOREIGN KEY (route_provider_id) REFERENCES providers (id)
);

CREATE TABLE tool_provider_bindings
(
    tool_id            TEXT    NOT NULL,
    provider_id        TEXT    NOT NULL,
    enabled            INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    sort_order         INTEGER NOT NULL DEFAULT 0,
    config_patch_json  TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(config_patch_json)),
    model_mapping_json TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(model_mapping_json)),
    revision           INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_at         INTEGER NOT NULL,
    PRIMARY KEY (tool_id, provider_id),
    FOREIGN KEY (provider_id) REFERENCES providers (id) ON DELETE CASCADE
);

CREATE TABLE tool_snapshots
(
    tool_id          TEXT NOT NULL,
    file_path        TEXT NOT NULL,
    file_hash        TEXT,
    desired_hash     TEXT,
    projection_version TEXT,
    file_modified_at INTEGER,
    last_imported_at INTEGER,
    last_written_at  INTEGER,
    last_verified_at INTEGER,
    restart_required INTEGER CHECK (restart_required IN (0, 1)),
    revision         INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    restore_backup_id TEXT,
    sync_status      TEXT NOT NULL CHECK (sync_status IN
        ('pending', 'synced', 'external_drift', 'conflict', 'recovery_required', 'unsupported', 'error')),
    PRIMARY KEY (tool_id, file_path),
    FOREIGN KEY (restore_backup_id) REFERENCES backup_records (id)
);

CREATE TABLE routing_configs
(
    tool_id                    TEXT NOT NULL PRIMARY KEY,
    max_attempts               INTEGER NOT NULL DEFAULT 3 CHECK (max_attempts BETWEEN 1 AND 3),
    first_byte_timeout_seconds INTEGER NOT NULL DEFAULT 60 CHECK (first_byte_timeout_seconds BETWEEN 1 AND 3600),
    idle_timeout_seconds       INTEGER NOT NULL DEFAULT 120 CHECK (idle_timeout_seconds BETWEEN 1 AND 3600),
    request_timeout_seconds    INTEGER NOT NULL DEFAULT 600 CHECK (request_timeout_seconds BETWEEN 1 AND 86400),
    failover_enabled           INTEGER NOT NULL DEFAULT 0 CHECK (failover_enabled IN (0, 1)),
    circuit_failure_threshold  INTEGER NOT NULL DEFAULT 3 CHECK (circuit_failure_threshold >= 1),
    circuit_success_threshold  INTEGER NOT NULL DEFAULT 2 CHECK (circuit_success_threshold >= 1),
    circuit_cooldown_seconds   INTEGER NOT NULL DEFAULT 60 CHECK (circuit_cooldown_seconds >= 1),
    half_open_max_probes        INTEGER NOT NULL DEFAULT 1 CHECK (half_open_max_probes >= 1),
    pricing_model_source       TEXT    NOT NULL DEFAULT 'response' CHECK (pricing_model_source IN ('request', 'response')),
    revision                   INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_at                 INTEGER NOT NULL
);

CREATE TABLE route_credentials
(
    tool_id          TEXT NOT NULL PRIMARY KEY,
    auth_mode        TEXT NOT NULL CHECK (auth_mode IN ('header_token', 'api_key_token', 'loopback_untrusted')),
    keychain_service TEXT,
    keychain_account TEXT,
    revision         INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_at       INTEGER NOT NULL,
    CHECK (
        (auth_mode = 'loopback_untrusted' AND keychain_service IS NULL AND keychain_account IS NULL)
        OR (auth_mode IN ('header_token', 'api_key_token') AND keychain_service IS NOT NULL AND keychain_account IS NOT NULL)
    )
);

CREATE TABLE routing_members
(
    tool_id     TEXT    NOT NULL,
    provider_id TEXT    NOT NULL,
    member_type TEXT    NOT NULL CHECK (member_type IN ('failover', 'aggregation')),
    sort_order  INTEGER NOT NULL DEFAULT 0,
    enabled     INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    is_default  INTEGER NOT NULL DEFAULT 0 CHECK (is_default IN (0, 1)),
    revision    INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    PRIMARY KEY (tool_id, provider_id, member_type),
    FOREIGN KEY (provider_id) REFERENCES providers (id) ON DELETE CASCADE
);

CREATE TABLE routing_model_aliases
(
    tool_id     TEXT NOT NULL,
    alias       TEXT NOT NULL,
    provider_id TEXT NOT NULL,
    model_id    TEXT NOT NULL,
    revision    INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (tool_id, alias),
    FOREIGN KEY (provider_id, model_id)
        REFERENCES provider_models (provider_id, model_id) ON DELETE CASCADE
);

CREATE TABLE provider_health
(
    tool_id               TEXT    NOT NULL,
    provider_id           TEXT    NOT NULL,
    state                 TEXT    NOT NULL DEFAULT 'closed' CHECK (state IN ('closed', 'open', 'half_open')),
    consecutive_failures  INTEGER NOT NULL DEFAULT 0 CHECK (consecutive_failures >= 0),
    consecutive_successes INTEGER NOT NULL DEFAULT 0 CHECK (consecutive_successes >= 0),
    total_requests        INTEGER NOT NULL DEFAULT 0 CHECK (total_requests >= 0),
    failed_requests       INTEGER NOT NULL DEFAULT 0 CHECK (failed_requests >= 0),
    opened_at             INTEGER,
    last_error            TEXT,
    updated_at            INTEGER NOT NULL,
    PRIMARY KEY (tool_id, provider_id),
    FOREIGN KEY (provider_id) REFERENCES providers (id) ON DELETE CASCADE
);

CREATE TABLE pending_operations
(
    operation_id       TEXT NOT NULL PRIMARY KEY,
    tool_id            TEXT    NOT NULL,
    operation_type     TEXT    NOT NULL,
    request_hash       TEXT    NOT NULL,
    target_provider_id TEXT,
    target_state_json  TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(target_state_json)),
    expected_revision  INTEGER NOT NULL CHECK (expected_revision >= 0),
    source_versions_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(source_versions_json)),
    recovery_action    TEXT NOT NULL DEFAULT 'forward' CHECK (recovery_action IN ('forward', 'rollback')),
    phase              TEXT    NOT NULL CHECK (phase IN
        ('preparing', 'prepared', 'publishing', 'files_published', 'rolling_back', 'recovery_required')),
    format_version     INTEGER NOT NULL DEFAULT 1 CHECK (format_version >= 1),
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL,
    FOREIGN KEY (operation_id) REFERENCES operations (operation_id)
);

CREATE TABLE pending_operation_files
(
    operation_id TEXT    NOT NULL,
    file_path    TEXT    NOT NULL,
    before_hash  TEXT,
    after_hash   TEXT NOT NULL,
    temp_path    TEXT,
    rollback_temp_path TEXT,
    backup_plan_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(backup_plan_json)),
    rollback_backup_id TEXT,
    phase        TEXT NOT NULL CHECK (phase IN ('planned', 'staged', 'published', 'recovery_required')),
    PRIMARY KEY (operation_id, file_path),
    FOREIGN KEY (operation_id) REFERENCES pending_operations (operation_id)
        ON DELETE CASCADE,
    FOREIGN KEY (rollback_backup_id) REFERENCES backup_records (id)
);

CREATE TABLE operations
(
    operation_id       TEXT NOT NULL PRIMARY KEY,
    operation_kind     TEXT NOT NULL CHECK (operation_kind IN
        ('config_publish', 'credential', 'mcp_sync', 'prompt_sync', 'skill_install',
         'skill_sync', 'session_delete', 'session_index', 'backup', 'sync', 'cli', 'quota')),
    owner_kind         TEXT NOT NULL CHECK (owner_kind IN ('app', 'tool', 'provider', 'mcp', 'prompt', 'skill', 'session', 'project', 'sync')),
    owner_id           TEXT,
    phase              TEXT NOT NULL CHECK (phase IN
        ('queued', 'preparing', 'running', 'transferring', 'indexing', 'publishing',
         'committing', 'cleaning', 'waiting_user', 'cancelling', 'files_published', 'rolling_back', 'completed', 'failed', 'recovery_required')),
    status             TEXT NOT NULL CHECK (status IN ('accepted', 'running', 'committed', 'completed', 'not_published', 'rolled_back', 'cancel_requested', 'cancelled', 'recovery_required', 'failed')),
    progress_current   INTEGER NOT NULL DEFAULT 0 CHECK (progress_current >= 0),
    progress_total     INTEGER CHECK (progress_total IS NULL OR progress_total >= 0),
    cancellable        INTEGER NOT NULL DEFAULT 0 CHECK (cancellable IN (0, 1)),
    cancel_requested   INTEGER NOT NULL DEFAULT 0 CHECK (cancel_requested IN (0, 1)),
    recovery_state     TEXT NOT NULL DEFAULT 'none' CHECK (recovery_state IN ('none', 'pending', 'required', 'completed')),
    error_code         TEXT,
    error_message      TEXT,
    cleanup_status     TEXT NOT NULL DEFAULT 'none' CHECK (cleanup_status IN ('none', 'pending', 'completed', 'failed')),
    remote_etag        TEXT,
    remote_manifest_hash TEXT,
    cursor_json        TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(cursor_json)),
    revision           INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL,
    completed_at       INTEGER
);

CREATE TABLE config_operation_results
(
    operation_id TEXT NOT NULL PRIMARY KEY,
    tool_id      TEXT NOT NULL,
    request_hash TEXT NOT NULL,
    result       TEXT NOT NULL CHECK (result IN ('committed', 'not_published', 'rolled_back')),
    revision     INTEGER CHECK (revision >= 0),
    cleanup_plan_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(cleanup_plan_json)),
    cleanup_status TEXT NOT NULL DEFAULT 'pending' CHECK (cleanup_status IN ('pending', 'completed')),
    completed_at INTEGER NOT NULL
);

CREATE TABLE request_logs
(
    attempt_id         TEXT NOT NULL PRIMARY KEY,
    request_id         TEXT    NOT NULL,
    tool_id            TEXT    NOT NULL,
    data_source        TEXT    NOT NULL CHECK (data_source IN
        ('routing', 'claude_session', 'codex_session', 'gemini_session')),
    session_id         TEXT,
    provider_id        TEXT,
    requested_model    TEXT,
    actual_model       TEXT,
    pricing_model      TEXT,
    is_final_attempt   INTEGER NOT NULL DEFAULT 0 CHECK (is_final_attempt IN (0, 1)),
    is_success         INTEGER CHECK (is_success IN (0, 1)),
    status_code        INTEGER,
    input_tokens       INTEGER CHECK (input_tokens >= 0),
    output_tokens      INTEGER CHECK (output_tokens >= 0),
    cache_read_tokens  INTEGER CHECK (cache_read_tokens >= 0),
    cache_write_tokens INTEGER CHECK (cache_write_tokens >= 0),
    latency_ms         INTEGER CHECK (latency_ms >= 0),
    first_byte_ms      INTEGER CHECK (first_byte_ms >= 0),
    request_latency_ms INTEGER CHECK (request_latency_ms >= 0),
    request_first_byte_ms INTEGER CHECK (request_first_byte_ms >= 0),
    cost_nano_usd      INTEGER CHECK (cost_nano_usd >= 0),
    pricing_status     TEXT    NOT NULL DEFAULT 'unpriced' CHECK (pricing_status IN ('priced', 'unpriced', 'not_billable')),
    pricing_snapshot_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(pricing_snapshot_json)),
    error_code         TEXT,
    error_summary      TEXT,
    created_at         INTEGER NOT NULL,
    CHECK ((pricing_status = 'unpriced' AND cost_nano_usd IS NULL)
        OR (pricing_status = 'priced' AND cost_nano_usd IS NOT NULL AND cost_nano_usd >= 0)
        OR (pricing_status = 'not_billable' AND cost_nano_usd IS NOT NULL AND cost_nano_usd = 0))
);

CREATE TABLE usage_dedup
(
    tool_id         TEXT    NOT NULL,
    data_source     TEXT    NOT NULL,
    source_event_id TEXT    NOT NULL,
    semantic_id     TEXT,
    request_id      TEXT    NOT NULL,
    attempt_id      TEXT    NOT NULL,
    created_at      INTEGER NOT NULL,
    PRIMARY KEY (tool_id, data_source, source_event_id)
);

CREATE TABLE usage_daily_rollups
(
    id                     INTEGER PRIMARY KEY,
    usage_date             TEXT    NOT NULL,
    tool_id                TEXT    NOT NULL,
    data_source            TEXT    NOT NULL,
    provider_id            TEXT,
    requested_model        TEXT,
    actual_model           TEXT,
    pricing_model          TEXT,
    request_count          INTEGER NOT NULL DEFAULT 0 CHECK (request_count >= 0),
    success_count          INTEGER NOT NULL DEFAULT 0 CHECK (success_count >= 0),
    outcome_sample_count   INTEGER NOT NULL DEFAULT 0 CHECK (outcome_sample_count >= 0),
    attempt_count          INTEGER NOT NULL DEFAULT 0 CHECK (attempt_count >= 0),
    input_tokens           INTEGER NOT NULL DEFAULT 0 CHECK (input_tokens >= 0),
    output_tokens          INTEGER NOT NULL DEFAULT 0 CHECK (output_tokens >= 0),
    cache_read_tokens      INTEGER NOT NULL DEFAULT 0 CHECK (cache_read_tokens >= 0),
    cache_write_tokens     INTEGER NOT NULL DEFAULT 0 CHECK (cache_write_tokens >= 0),
    cost_nano_usd          INTEGER NOT NULL DEFAULT 0 CHECK (cost_nano_usd >= 0),
    unpriced_attempt_count INTEGER NOT NULL DEFAULT 0 CHECK (unpriced_attempt_count >= 0),
    unknown_usage_attempt_count INTEGER NOT NULL DEFAULT 0 CHECK (unknown_usage_attempt_count >= 0),
    latency_sum_ms         INTEGER NOT NULL DEFAULT 0 CHECK (latency_sum_ms >= 0),
    latency_sample_count   INTEGER NOT NULL DEFAULT 0 CHECK (latency_sample_count >= 0),
    updated_at             INTEGER NOT NULL
);

CREATE TABLE credential_pending_operations
(
    operation_id       TEXT NOT NULL PRIMARY KEY,
    owner_kind         TEXT NOT NULL CHECK (owner_kind IN ('provider', 'mcp', 'sync')),
    owner_id           TEXT NOT NULL,
    operation_type     TEXT NOT NULL CHECK (operation_type IN ('create', 'update', 'delete')),
    previous_refs_json TEXT NOT NULL CHECK (json_valid(previous_refs_json)),
    target_refs_json   TEXT NOT NULL CHECK (json_valid(target_refs_json)),
    phase              TEXT NOT NULL CHECK (phase IN
        ('prepared', 'secrets_staged', 'database_committed', 'cleanup_required', 'recovery_required')),
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL,
    FOREIGN KEY (operation_id) REFERENCES operations (operation_id)
);

CREATE TABLE mcp_servers
(
    id          TEXT NOT NULL PRIMARY KEY,
    name        TEXT    NOT NULL,
    config_json TEXT    NOT NULL CHECK (json_valid(config_json)),
    description TEXT,
    revision    INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);

CREATE TABLE mcp_credentials
(
    mcp_id           TEXT NOT NULL,
    slot             TEXT NOT NULL,
    credential_kind  TEXT NOT NULL CHECK (credential_kind IN ('api_key', 'oauth_access_token', 'oauth_refresh_token', 'custom_header')),
    keychain_service TEXT NOT NULL,
    keychain_account TEXT NOT NULL,
    revision         INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_at       INTEGER NOT NULL,
    PRIMARY KEY (mcp_id, slot),
    FOREIGN KEY (mcp_id) REFERENCES mcp_servers (id) ON DELETE CASCADE
);

CREATE TABLE mcp_bindings
(
    mcp_id  TEXT    NOT NULL,
    tool_id TEXT    NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 0 CHECK (enabled IN (0, 1)),
    revision INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    PRIMARY KEY (mcp_id, tool_id),
    FOREIGN KEY (mcp_id) REFERENCES mcp_servers (id) ON DELETE CASCADE
);

CREATE TABLE prompts
(
    id          TEXT NOT NULL PRIMARY KEY,
    name        TEXT    NOT NULL,
    prompt_type TEXT    NOT NULL,
    content     TEXT    NOT NULL,
    enabled     INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    source_path TEXT,
    source_hash TEXT,
    revision    INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);

CREATE TABLE prompt_bindings
(
    prompt_id   TEXT    NOT NULL,
    tool_id     TEXT    NOT NULL,
    target_path TEXT    NOT NULL,
    enabled     INTEGER NOT NULL DEFAULT 0 CHECK (enabled IN (0, 1)),
    sort_order  INTEGER NOT NULL DEFAULT 0,
    revision    INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    PRIMARY KEY (prompt_id, tool_id, target_path),
    FOREIGN KEY (prompt_id) REFERENCES prompts (id) ON DELETE CASCADE
);

CREATE TABLE skill_repos
(
    id             TEXT NOT NULL PRIMARY KEY,
    repository_url TEXT    NOT NULL,
    branch         TEXT    NOT NULL DEFAULT 'main',
    enabled        INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    revision       INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    created_at     INTEGER NOT NULL,
    updated_at     INTEGER NOT NULL,
    UNIQUE (repository_url, branch)
);

CREATE TABLE skills
(
    id                TEXT NOT NULL PRIMARY KEY,
    name              TEXT    NOT NULL,
    repository_id     TEXT,
    repository_path   TEXT,
    source_url        TEXT,
    installed_version TEXT,
    install_path      TEXT    NOT NULL,
    content_hash      TEXT,
    enabled           INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    revision          INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    created_at        INTEGER NOT NULL,
    updated_at        INTEGER NOT NULL,
    FOREIGN KEY (repository_id) REFERENCES skill_repos (id)
);

CREATE TABLE skill_bindings
(
    skill_id         TEXT    NOT NULL,
    tool_id          TEXT    NOT NULL,
    target_path      TEXT    NOT NULL,
    enabled          INTEGER NOT NULL DEFAULT 0 CHECK (enabled IN (0, 1)),
    sync_status      TEXT    NOT NULL DEFAULT 'pending' CHECK (sync_status IN ('pending', 'synced', 'error')),
    last_synced_hash TEXT,
    last_synced_at   INTEGER,
    revision         INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    PRIMARY KEY (skill_id, tool_id, target_path),
    FOREIGN KEY (skill_id) REFERENCES skills (id) ON DELETE CASCADE
);

CREATE TABLE projects
(
    id         TEXT NOT NULL PRIMARY KEY,
    name       TEXT    NOT NULL,
    directory  TEXT    NOT NULL UNIQUE,
    revision   INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE project_snapshots
(
    project_id             TEXT NOT NULL PRIMARY KEY,
    provider_snapshot_json TEXT    NOT NULL CHECK (json_valid(provider_snapshot_json)),
    mcp_snapshot_json      TEXT    NOT NULL CHECK (json_valid(mcp_snapshot_json)),
    skill_snapshot_json    TEXT    NOT NULL CHECK (json_valid(skill_snapshot_json)),
    prompt_snapshot_json   TEXT    NOT NULL CHECK (json_valid(prompt_snapshot_json)),
    revision               INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0),
    updated_at             INTEGER NOT NULL,
    FOREIGN KEY (project_id) REFERENCES projects (id) ON DELETE CASCADE
);

CREATE TABLE session_files
(
    file_path        TEXT NOT NULL PRIMARY KEY,
    tool_id          TEXT    NOT NULL,
    file_size        INTEGER NOT NULL DEFAULT 0 CHECK (file_size >= 0),
    modified_at      INTEGER,
    byte_offset      INTEGER NOT NULL DEFAULT 0 CHECK (byte_offset >= 0),
    tail_fingerprint TEXT,
    last_scanned_at  INTEGER,
    index_status     TEXT    NOT NULL DEFAULT 'pending' CHECK (index_status IN ('pending', 'indexed', 'missing', 'error')),
    last_error       TEXT
);

CREATE TABLE sessions
(
    id            TEXT NOT NULL PRIMARY KEY,
    tool_id       TEXT    NOT NULL,
    source_session_id TEXT NOT NULL,
    project_id    TEXT,
    directory     TEXT,
    title         TEXT,
    source_path   TEXT    NOT NULL,
    started_at    INTEGER,
    ended_at      INTEGER,
    input_tokens  INTEGER CHECK (input_tokens >= 0),
    output_tokens INTEGER CHECK (output_tokens >= 0),
    updated_at    INTEGER NOT NULL,
    UNIQUE (tool_id, source_session_id)
);

CREATE TABLE session_messages
(
    id            TEXT NOT NULL PRIMARY KEY,
    session_id    TEXT    NOT NULL,
    sequence      INTEGER NOT NULL CHECK (sequence >= 0),
    message_type  TEXT    NOT NULL,
    content       TEXT,
    metadata_json TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(metadata_json)),
    created_at    INTEGER,
    FOREIGN KEY (session_id) REFERENCES sessions (id) ON DELETE CASCADE,
    UNIQUE (session_id, sequence)
);



CREATE INDEX idx_tool_provider_bindings_provider_id_tool_id
    ON tool_provider_bindings (provider_id, tool_id);
CREATE INDEX idx_mcp_bindings_tool_id_enabled
    ON mcp_bindings (tool_id, enabled);
CREATE INDEX idx_prompt_bindings_tool_id_target_path_enabled_sort_order
    ON prompt_bindings (tool_id, target_path, enabled, sort_order);
CREATE INDEX idx_routing_members_tool_id_member_type_enabled_sort_order
    ON routing_members (tool_id, member_type, enabled, sort_order);
CREATE UNIQUE INDEX uidx_routing_members_tool_id_default_aggregation
    ON routing_members (tool_id)
    WHERE member_type = 'aggregation' AND is_default = 1 AND enabled = 1;
CREATE INDEX idx_request_logs_tool_id_created_at
    ON request_logs (tool_id, created_at DESC);
CREATE INDEX idx_request_logs_provider_id_created_at
    ON request_logs (provider_id, created_at DESC);
CREATE INDEX idx_request_logs_created_at
    ON request_logs (created_at);
CREATE INDEX idx_request_logs_session_id_created_at
    ON request_logs (session_id, created_at);
CREATE INDEX idx_request_logs_request_id
    ON request_logs (request_id);
CREATE UNIQUE INDEX uidx_request_logs_request_id_final
    ON request_logs (request_id) WHERE is_final_attempt = 1;
CREATE INDEX idx_usage_dedup_tool_id_semantic_id
    ON usage_dedup (tool_id, semantic_id) WHERE semantic_id IS NOT NULL;
CREATE INDEX idx_usage_dedup_attempt_id
    ON usage_dedup (attempt_id);
CREATE UNIQUE INDEX uidx_usage_daily_rollups_dimensions
    ON usage_daily_rollups (
        usage_date, tool_id, data_source, COALESCE(provider_id, ''),
        COALESCE(requested_model, ''), COALESCE(actual_model, ''), COALESCE(pricing_model, '')
    );
CREATE INDEX idx_sessions_tool_id_started_at
    ON sessions (tool_id, started_at DESC);
CREATE UNIQUE INDEX uidx_skill_bindings_tool_id_target_path
    ON skill_bindings (tool_id, target_path);
CREATE INDEX idx_backup_records_backup_type_created_at
    ON backup_records (backup_type, created_at DESC);
CREATE INDEX idx_pending_operations_tool_id_phase_updated_at
    ON pending_operations (tool_id, phase, updated_at);
CREATE INDEX idx_pending_operation_files_file_path_phase
    ON pending_operation_files (file_path, phase);
CREATE INDEX idx_operations_status_updated_at
    ON operations (status, updated_at);
CREATE INDEX idx_operations_owner_kind_owner_id_status
    ON operations (owner_kind, owner_id, status);
CREATE UNIQUE INDEX uidx_credential_pending_owner
    ON credential_pending_operations (owner_kind, owner_id);
CREATE INDEX idx_config_operation_results_cleanup_status
    ON config_operation_results (cleanup_status, completed_at);
