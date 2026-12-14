-- 项目发布不借用某个工具作为父所有者；每份文件独立保存工具身份。
CREATE TABLE pending_operations_v10 (
    operation_id TEXT NOT NULL PRIMARY KEY,
    tool_id TEXT,
    operation_type TEXT NOT NULL,
    request_hash TEXT NOT NULL,
    target_provider_id TEXT,
    target_state_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(target_state_json)),
    expected_revision INTEGER NOT NULL CHECK (expected_revision >= 0),
    source_versions_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(source_versions_json)),
    recovery_action TEXT NOT NULL DEFAULT 'forward' CHECK (recovery_action IN ('forward', 'rollback')),
    phase TEXT NOT NULL CHECK (phase IN ('preparing', 'prepared', 'publishing', 'files_published', 'rolling_back', 'recovery_required')),
    format_version INTEGER NOT NULL DEFAULT 1 CHECK (format_version >= 1),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    CHECK ((operation_type = 'project_native_apply' AND tool_id IS NULL) OR (operation_type <> 'project_native_apply' AND tool_id IS NOT NULL)),
    FOREIGN KEY (operation_id) REFERENCES operations (operation_id)
);
INSERT INTO pending_operations_v10
    (operation_id,tool_id,operation_type,request_hash,target_provider_id,target_state_json,expected_revision,source_versions_json,recovery_action,phase,format_version,created_at,updated_at)
SELECT operation_id,tool_id,operation_type,request_hash,target_provider_id,target_state_json,expected_revision,source_versions_json,recovery_action,phase,format_version,created_at,updated_at
FROM pending_operations;

CREATE TABLE pending_operation_files_v10 (
    operation_id TEXT NOT NULL,
    file_path TEXT NOT NULL,
    tool_id TEXT NOT NULL CHECK (length(tool_id) > 0),
    before_hash TEXT,
    after_hash TEXT NOT NULL,
    temp_path TEXT,
    rollback_temp_path TEXT,
    backup_plan_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(backup_plan_json)),
    rollback_backup_id TEXT,
    phase TEXT NOT NULL CHECK (phase IN ('planned', 'staged', 'published', 'recovery_required')),
    PRIMARY KEY (operation_id,file_path),
    FOREIGN KEY (operation_id) REFERENCES pending_operations_v10 (operation_id) ON DELETE CASCADE,
    FOREIGN KEY (rollback_backup_id) REFERENCES backup_records (id)
);
INSERT INTO pending_operation_files_v10
    (operation_id,file_path,tool_id,before_hash,after_hash,temp_path,rollback_temp_path,backup_plan_json,rollback_backup_id,phase)
SELECT f.operation_id,f.file_path,p.tool_id,f.before_hash,f.after_hash,f.temp_path,f.rollback_temp_path,f.backup_plan_json,f.rollback_backup_id,f.phase
FROM pending_operation_files f JOIN pending_operations p ON p.operation_id=f.operation_id;
DROP TABLE pending_operation_files;
DROP TABLE pending_operations;
ALTER TABLE pending_operations_v10 RENAME TO pending_operations;
ALTER TABLE pending_operation_files_v10 RENAME TO pending_operation_files;
CREATE INDEX idx_pending_operations_tool_id_phase_updated_at ON pending_operations (tool_id,phase,updated_at);
CREATE INDEX idx_pending_operation_files_file_path_phase ON pending_operation_files (file_path,phase);
CREATE INDEX idx_pending_operation_files_tool_id_operation_id ON pending_operation_files (tool_id,operation_id);

CREATE TABLE config_operation_results_v10 (
    operation_id TEXT NOT NULL PRIMARY KEY,
    tool_id TEXT,
    request_hash TEXT NOT NULL,
    result TEXT NOT NULL CHECK (result IN ('committed', 'not_published', 'rolled_back')),
    revision INTEGER CHECK (revision >= 0),
    cleanup_plan_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(cleanup_plan_json)),
    cleanup_status TEXT NOT NULL DEFAULT 'pending' CHECK (cleanup_status IN ('pending', 'completed')),
    completed_at INTEGER NOT NULL
);
INSERT INTO config_operation_results_v10
    (operation_id,tool_id,request_hash,result,revision,cleanup_plan_json,cleanup_status,completed_at)
SELECT operation_id,tool_id,request_hash,result,revision,cleanup_plan_json,cleanup_status,completed_at FROM config_operation_results;
DROP TABLE config_operation_results;
ALTER TABLE config_operation_results_v10 RENAME TO config_operation_results;
CREATE INDEX idx_config_operation_results_cleanup_status ON config_operation_results (cleanup_status,completed_at);
