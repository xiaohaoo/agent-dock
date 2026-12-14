-- 路由令牌复用日志式凭据补偿；保留既有所有者和所有进行中记录。
CREATE TABLE credential_pending_operations_v9 (
    operation_id TEXT NOT NULL PRIMARY KEY,
    owner_kind TEXT NOT NULL CHECK (owner_kind IN ('provider', 'mcp', 'sync', 'tool')),
    owner_id TEXT NOT NULL,
    operation_type TEXT NOT NULL CHECK (operation_type IN ('create', 'update', 'delete')),
    previous_refs_json TEXT NOT NULL CHECK (json_valid(previous_refs_json)),
    target_refs_json TEXT NOT NULL CHECK (json_valid(target_refs_json)),
    phase TEXT NOT NULL CHECK (phase IN ('prepared', 'secrets_staged', 'database_committed', 'cleanup_required', 'recovery_required')),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    FOREIGN KEY (operation_id) REFERENCES operations (operation_id)
);
INSERT INTO credential_pending_operations_v9
    (operation_id, owner_kind, owner_id, operation_type, previous_refs_json, target_refs_json, phase, created_at, updated_at)
SELECT operation_id, owner_kind, owner_id, operation_type, previous_refs_json, target_refs_json, phase, created_at, updated_at
FROM credential_pending_operations;
DROP TABLE credential_pending_operations;
ALTER TABLE credential_pending_operations_v9 RENAME TO credential_pending_operations;
CREATE UNIQUE INDEX uidx_credential_pending_owner ON credential_pending_operations (owner_kind, owner_id);
