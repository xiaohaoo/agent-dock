use crate::{
    domain::{CommandError, ErrorCode, backup::*},
    platform::{AppPaths, filesystem, lock::TargetLock},
};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const DATABASE_VERSION: u32 = 10;
const RECOVERY_INTENT_FILE: &str = "database-recovery.json";
const MAX_CANDIDATES: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RecoveryIntent {
    operation_id: Uuid,
    backup_id: Uuid,
    target: String,
    candidate_hash: String,
    candidate_size: u64,
    stage_relative_path: String,
    quarantine_relative_path: String,
    original_hash: Option<String>,
    original_existed: bool,
    phase: String,
    updated_at: i64,
}

pub fn list_candidates(paths: &AppPaths) -> Result<Vec<DatabaseRecoveryCandidate>, CommandError> {
    ensure_recovery_directories(paths)?;
    ensure_fixed_directory(&paths.database_backup_dir, "数据库恢复点目录")?;
    let mut candidate_list = Vec::new();
    let entry_list = fs::read_dir(&paths.database_backup_dir)
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法读取数据库恢复点目录"))?;
    for entry_result in entry_list.take(MAX_CANDIDATES) {
        let entry = match entry_result {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        let path = entry.path();
        let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some(id_text) = file_name.strip_suffix(".db") else {
            continue;
        };
        let Ok(backup_id) = Uuid::parse_str(id_text) else {
            continue;
        };
        if backup_id.get_version_num() != 4 {
            continue;
        }
        let relative_path = format!("backups/database/{file_name}");
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };
        let created_at = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .and_then(|duration| i64::try_from(duration.as_millis()).ok())
            .unwrap_or(0);
        let file_size = metadata.len();
        let mut candidate = DatabaseRecoveryCandidate {
            backup_id,
            relative_path,
            content_hash: None,
            file_size,
            created_at,
            status: "invalid".into(),
            reason: None,
        };
        match validate_candidate_file(&path) {
            Ok((content_hash, size)) => {
                candidate.content_hash = Some(content_hash);
                candidate.file_size = size;
                candidate.status = "valid".into();
            }
            Err(error) => candidate.reason = Some(error.message),
        }
        candidate_list.push(candidate);
    }
    candidate_list.sort_by(|left, right| {
        right
            .created_at
            .cmp(&left.created_at)
            .then_with(|| left.backup_id.cmp(&right.backup_id))
    });
    Ok(candidate_list)
}

pub fn recover_pending(paths: &AppPaths) -> Result<(), CommandError> {
    ensure_recovery_directories(paths)?;
    let intent_path = intent_path(paths);
    let intent = match read_intent(&intent_path)? {
        Some(intent) => intent,
        None => return Ok(()),
    };
    validate_intent(&intent)?;
    if intent.phase == "completed" {
        if database_matches(
            &paths.database_path,
            &intent.candidate_hash,
            intent.candidate_size,
        )? {
            remove_intent(&intent_path)?;
            return Ok(());
        }
        return Err(recovery_required("恢复意图已完成但主库校验不一致"));
    }
    let stage_path = stage_path(paths, &intent)?;
    let target_path = &paths.database_path;
    if target_path
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.file_type().is_symlink())
    {
        return Err(recovery_required("恢复目标数据库不能是符号链接"));
    }
    if database_matches(target_path, &intent.candidate_hash, intent.candidate_size)? {
        write_intent(
            &intent_path,
            &paths.lock_dir,
            &RecoveryIntent {
                phase: "completed".into(),
                updated_at: now_millis(),
                ..intent.clone()
            },
        )?;
        remove_intent(&intent_path)?;
        let _ = fs::remove_file(&stage_path);
        return Ok(());
    }
    let quarantine_dir = paths.config_dir.join(&intent.quarantine_relative_path);
    if regular_file(target_path) && intent.phase == "prepared" {
        let target_hash = filesystem::sha256_file(target_path)?;
        if intent.original_existed && intent.original_hash.as_deref() != Some(&target_hash) {
            return Err(recovery_required(
                "恢复意图对应的原数据库已被外部替换，停止覆盖",
            ));
        }
        if !quarantine_dir.exists() {
            fs::create_dir_all(&quarantine_dir)
                .map_err(|_| recovery_required("无法创建数据库恢复隔离目录"))?;
        }
        quarantine_original(paths, &quarantine_dir)?;
        write_intent(
            &intent_path,
            &paths.lock_dir,
            &RecoveryIntent {
                phase: "quarantined".into(),
                updated_at: now_millis(),
                ..intent.clone()
            },
        )?;
    }
    if !regular_file(target_path) {
        if regular_file(&stage_path) {
            let (hash, size) = validate_candidate_file(&stage_path)?;
            if hash != intent.candidate_hash || size != intent.candidate_size {
                return Err(recovery_required("数据库恢复暂存文件校验不一致"));
            }
            fs::rename(&stage_path, target_path)
                .map_err(|_| recovery_required("无法继续发布数据库恢复暂存文件"))?;
            filesystem::sync_directory(&paths.config_dir)?;
            if !database_matches(target_path, &intent.candidate_hash, intent.candidate_size)? {
                return Err(recovery_required("数据库恢复发布后校验不一致"));
            }
            write_intent(
                &intent_path,
                &paths.lock_dir,
                &RecoveryIntent {
                    phase: "completed".into(),
                    updated_at: now_millis(),
                    ..intent
                },
            )?;
            remove_intent(&intent_path)?;
            return Ok(());
        }
        return Err(recovery_required("数据库恢复暂存文件缺失，已保留恢复现场"));
    }
    Err(recovery_required("主库仍存在且未通过恢复校验，已停止覆盖"))
}

pub fn restore(
    paths: &AppPaths,
    request: &DatabaseRecoveryRequest,
) -> Result<DatabaseRecoveryResult, CommandError> {
    request.validate()?;
    ensure_recovery_directories(paths)?;
    if database_healthy(&paths.database_path) {
        return Err(CommandError::new(
            ErrorCode::OperationInProgress,
            "主数据库仍可读取，恢复操作必须在数据库未初始化时执行",
        ));
    }
    if read_intent(&intent_path(paths))?.is_some() {
        return Err(CommandError::new(
            ErrorCode::RecoveryRequired,
            "已有数据库恢复操作待处理，请重启应用后重试",
        ));
    }
    let candidate_path = paths
        .database_backup_dir
        .join(format!("{}.db", request.backup_id));
    let (candidate_hash, candidate_size) = validate_candidate_file(&candidate_path)?;
    let stage_path = paths
        .database_recovery_stage_dir
        .join(format!("{}.db", request.operation_id));
    copy_and_verify(
        &candidate_path,
        &stage_path,
        &candidate_hash,
        candidate_size,
    )?;
    let quarantine_dir = paths
        .database_recovery_quarantine_dir
        .join(request.operation_id.to_string());
    if quarantine_dir.exists() {
        return Err(CommandError::conflict("数据库恢复隔离目录已存在"));
    }
    fs::create_dir(&quarantine_dir)
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法创建数据库隔离目录"))?;
    if paths
        .database_path
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.file_type().is_symlink())
    {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "主数据库不能是符号链接",
        ));
    }
    let original_existed = regular_file(&paths.database_path);
    let original_hash = if original_existed {
        filesystem::sha256_file(&paths.database_path).ok()
    } else {
        None
    };
    let intent = RecoveryIntent {
        operation_id: request.operation_id,
        backup_id: request.backup_id,
        target: request.target.clone(),
        candidate_hash: candidate_hash.clone(),
        candidate_size,
        stage_relative_path: format!("recovery/stage/{}.db", request.operation_id),
        quarantine_relative_path: format!("recovery/quarantine/{}", request.operation_id),
        original_hash: original_hash.clone(),
        original_existed,
        phase: "prepared".into(),
        updated_at: now_millis(),
    };
    let intent_path = intent_path(paths);
    write_intent(&intent_path, &paths.lock_dir, &intent)?;
    if let Err(error) = quarantine_original(paths, &quarantine_dir) {
        write_intent(
            &intent_path,
            &paths.lock_dir,
            &RecoveryIntent {
                phase: "recovery_required".into(),
                updated_at: now_millis(),
                ..intent
            },
        )?;
        return Err(error);
    }
    let quarantined_intent = RecoveryIntent {
        phase: "quarantined".into(),
        updated_at: now_millis(),
        ..intent
    };
    write_intent(&intent_path, &paths.lock_dir, &quarantined_intent)?;
    if let Err(error) = fs::rename(&stage_path, &paths.database_path) {
        let _ = restore_original(paths, &quarantine_dir);
        write_intent(
            &intent_path,
            &paths.lock_dir,
            &RecoveryIntent {
                phase: "recovery_required".into(),
                updated_at: now_millis(),
                ..quarantined_intent
            },
        )?;
        return Err(CommandError::new(
            ErrorCode::BackupFailed,
            &format!("数据库恢复发布失败：{error}"),
        ));
    }
    filesystem::sync_directory(&paths.config_dir)?;
    if !database_matches(&paths.database_path, &candidate_hash, candidate_size)? {
        write_intent(
            &intent_path,
            &paths.lock_dir,
            &RecoveryIntent {
                phase: "recovery_required".into(),
                updated_at: now_millis(),
                ..quarantined_intent
            },
        )?;
        return Err(recovery_required(
            "数据库恢复发布后校验失败，已保留隔离原库",
        ));
    }
    write_intent(
        &intent_path,
        &paths.lock_dir,
        &RecoveryIntent {
            phase: "completed".into(),
            updated_at: now_millis(),
            ..quarantined_intent
        },
    )?;
    Ok(DatabaseRecoveryResult {
        operation_id: request.operation_id,
        backup_id: request.backup_id,
        status: "published".into(),
        requires_restart: true,
        candidate_hash,
        quarantined: original_existed,
    })
}

fn validate_candidate_file(path: &Path) -> Result<(String, u64), CommandError> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|_| CommandError::new(ErrorCode::BackupUnavailable, "数据库恢复点不存在"))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(CommandError::new(
            ErrorCode::BackupUnavailable,
            "数据库恢复点必须是普通文件",
        ));
    }
    let sidecar_list: Vec<PathBuf> = ["-wal", "-shm", "-journal"]
        .iter()
        .map(|suffix| PathBuf::from(format!("{}{}", path.display(), suffix)))
        .collect();
    for sidecar in &sidecar_list {
        if fs::symlink_metadata(sidecar).is_ok() {
            return Err(CommandError::new(
                ErrorCode::BackupUnavailable,
                "数据库恢复点存在未登记辅助文件",
            ));
        }
    }
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|_| CommandError::new(ErrorCode::BackupUnavailable, "无法打开数据库恢复点"))?;
    let integrity: String = connection
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .map_err(|_| {
            CommandError::new(ErrorCode::BackupUnavailable, "数据库恢复点完整性检查失败")
        })?;
    let version: u32 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|_| CommandError::new(ErrorCode::BackupUnavailable, "数据库恢复点版本无效"))?;
    let table_count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('backup_records','pending_operations','pending_operation_files','config_operation_results','credential_pending_operations','routing_model_aliases','session_files','usage_dedup','usage_daily_rollups')",
            [],
            |row| row.get(0),
        )
        .map_err(|_| CommandError::new(ErrorCode::BackupUnavailable, "数据库恢复点结构无效"))?;
    drop(connection);
    for sidecar in sidecar_list {
        let _ = fs::remove_file(sidecar);
    }
    if integrity != "ok" || !(5..=DATABASE_VERSION).contains(&version) || table_count != 9 {
        return Err(CommandError::new(
            ErrorCode::BackupUnavailable,
            "数据库恢复点版本或结构校验失败",
        ));
    }
    let hash = filesystem::sha256_file(path)?;
    Ok((hash, metadata.len()))
}

fn copy_and_verify(
    source: &Path,
    target: &Path,
    expected_hash: &str,
    expected_size: u64,
) -> Result<(), CommandError> {
    if target.exists() {
        return Err(CommandError::conflict("数据库恢复暂存文件已存在"));
    }
    let mut source_file = File::open(source)
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法读取数据库恢复点"))?;
    let mut target_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)
        .map_err(|_| {
            CommandError::new(ErrorCode::PermissionDenied, "无法创建数据库恢复暂存文件")
        })?;
    let mut buffer = [0_u8; 64 * 1024];
    let mut copied = 0_u64;
    loop {
        let count = source_file
            .read(&mut buffer)
            .map_err(|_| CommandError::new(ErrorCode::BackupFailed, "读取数据库恢复点失败"))?;
        if count == 0 {
            break;
        }
        target_file
            .write_all(&buffer[..count])
            .map_err(|_| CommandError::new(ErrorCode::BackupFailed, "写入数据库恢复暂存失败"))?;
        copied += count as u64;
    }
    target_file
        .sync_all()
        .map_err(|_| CommandError::new(ErrorCode::BackupFailed, "刷新数据库恢复暂存失败"))?;
    if copied != expected_size || filesystem::sha256_file(target)? != expected_hash {
        let _ = fs::remove_file(target);
        return Err(CommandError::new(
            ErrorCode::ExternalModified,
            "数据库恢复点在复制时发生外部变化",
        ));
    }
    let _ = validate_candidate_file(target)?;
    Ok(())
}

fn quarantine_original(paths: &AppPaths, quarantine_dir: &Path) -> Result<(), CommandError> {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let source = if suffix.is_empty() {
            paths.database_path.clone()
        } else {
            PathBuf::from(format!("{}{}", paths.database_path.display(), suffix))
        };
        if !source.exists() {
            continue;
        }
        if source
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            return Err(CommandError::new(
                ErrorCode::PathConflict,
                "数据库或辅助文件不能是符号链接",
            ));
        }
        let target_name = if suffix.is_empty() {
            "config.db".to_owned()
        } else {
            format!("config.db{suffix}")
        };
        let target = quarantine_dir.join(target_name);
        fs::rename(&source, target).map_err(|_| {
            CommandError::new(ErrorCode::BackupFailed, "无法隔离原数据库，未发布恢复点")
        })?;
    }
    Ok(())
}

fn restore_original(paths: &AppPaths, quarantine_dir: &Path) -> Result<(), CommandError> {
    if paths.database_path.exists() {
        return Err(recovery_required("恢复原数据库前发现新的目标文件"));
    }
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let name = if suffix.is_empty() {
            "config.db".to_owned()
        } else {
            format!("config.db{suffix}")
        };
        let source = quarantine_dir.join(&name);
        if source.exists() {
            fs::rename(source, paths.config_dir.join(&name))
                .map_err(|_| recovery_required("无法恢复隔离中的原数据库"))?;
        }
    }
    Ok(())
}

fn ensure_recovery_directories(paths: &AppPaths) -> Result<(), CommandError> {
    ensure_fixed_directory(&paths.config_dir, "配置目录")?;
    ensure_fixed_directory(&paths.database_backup_dir, "数据库恢复点目录")?;
    for path in [
        &paths.recovery_dir,
        &paths.database_recovery_stage_dir,
        &paths.database_recovery_quarantine_dir,
    ] {
        ensure_fixed_directory(path, "数据库恢复目录")?;
    }
    Ok(())
}

fn ensure_fixed_directory(path: &Path, label: &str) -> Result<(), CommandError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(CommandError::new(
            ErrorCode::PathConflict,
            &format!("{label}不能是符号链接"),
        )),
        Ok(metadata) if !metadata.is_dir() => Err(CommandError::new(
            ErrorCode::PathConflict,
            &format!("{label}不是目录"),
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(path).map_err(|_| {
                CommandError::new(ErrorCode::PermissionDenied, &format!("无法创建{label}"))
            })?;
            let metadata = fs::symlink_metadata(path).map_err(|_| {
                CommandError::new(ErrorCode::PermissionDenied, &format!("无法核实{label}"))
            })?;
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Err(CommandError::new(
                    ErrorCode::PathConflict,
                    &format!("{label}类型不安全"),
                ));
            }
            Ok(())
        }
        Err(_) => Err(CommandError::new(
            ErrorCode::PermissionDenied,
            &format!("无法访问{label}"),
        )),
    }
}

fn intent_path(paths: &AppPaths) -> PathBuf {
    paths.recovery_dir.join(RECOVERY_INTENT_FILE)
}

fn stage_path(paths: &AppPaths, intent: &RecoveryIntent) -> Result<PathBuf, CommandError> {
    let relative = Path::new(&intent.stage_relative_path);
    let valid_parent = relative
        .parent()
        .map(|parent| {
            let mut component_list = parent.components();
            matches!(component_list.next(), Some(Component::Normal(value)) if value == "recovery")
                && matches!(component_list.next(), Some(Component::Normal(value)) if value == "stage")
                && component_list.next().is_none()
        })
        .unwrap_or(false);
    if relative.is_absolute()
        || relative.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
        || !valid_parent
        || relative.file_name().and_then(|name| name.to_str())
            != Some(&format!("{}.db", intent.operation_id))
    {
        return Err(recovery_required("数据库恢复暂存路径不属于固定目录"));
    }
    Ok(paths.config_dir.join(relative))
}

fn validate_intent(intent: &RecoveryIntent) -> Result<(), CommandError> {
    if intent.operation_id.get_version_num() != 4
        || intent.backup_id.get_version_num() != 4
        || intent.target != "primary_database"
        || !["prepared", "quarantined", "completed", "recovery_required"]
            .contains(&intent.phase.as_str())
        || intent.candidate_hash.len() != 64
        || !intent
            .candidate_hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        || intent.candidate_size == 0
        || !valid_quarantine_path(intent)
    {
        return Err(recovery_required("数据库恢复意图无效，已保留恢复现场"));
    }
    Ok(())
}

fn valid_quarantine_path(intent: &RecoveryIntent) -> bool {
    let relative = Path::new(&intent.quarantine_relative_path);
    let operation_id = intent.operation_id.to_string();
    let mut component_list = relative.components();
    matches!(component_list.next(), Some(Component::Normal(value)) if value == "recovery")
        && matches!(component_list.next(), Some(Component::Normal(value)) if value == "quarantine")
        && matches!(component_list.next(), Some(Component::Normal(value)) if value.to_str() == Some(operation_id.as_str()))
        && component_list.next().is_none()
}

fn database_matches(
    path: &Path,
    expected_hash: &str,
    expected_size: u64,
) -> Result<bool, CommandError> {
    if !regular_file(path) {
        return Ok(false);
    }
    let metadata = fs::metadata(path)
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法读取主数据库大小"))?;
    if metadata.len() != expected_size || filesystem::sha256_file(path)? != expected_hash {
        return Ok(false);
    }
    Ok(validate_candidate_file(path).is_ok())
}

fn regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && !metadata.file_type().is_symlink())
}

fn read_intent(path: &Path) -> Result<Option<RecoveryIntent>, CommandError> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| recovery_required("数据库恢复意图无法解析")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(recovery_required("无法读取数据库恢复意图")),
    }
}

fn write_intent(path: &Path, lock_dir: &Path, intent: &RecoveryIntent) -> Result<(), CommandError> {
    let bytes =
        serde_json::to_vec(intent).map_err(|_| CommandError::internal("数据库恢复意图编码失败"))?;
    let before_hash = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(CommandError::new(
                ErrorCode::PathConflict,
                "数据库恢复意图不能是符号链接",
            ));
        }
        Ok(_) => Some(filesystem::sha256_file(path)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => {
            return Err(CommandError::new(
                ErrorCode::PermissionDenied,
                "无法核实数据库恢复意图",
            ));
        }
    };
    let _target_lock = TargetLock::acquire_for_path(lock_dir, path)?;
    filesystem::atomic_publish(path, &bytes, before_hash.as_deref(), intent.operation_id)
        .map_err(|failure| failure.error)?;
    Ok(())
}

fn database_healthy(path: &Path) -> bool {
    let Ok(connection) = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY) else {
        return false;
    };
    connection
        .query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))
        .is_ok_and(|integrity| integrity == "ok")
}

fn remove_intent(path: &Path) -> Result<(), CommandError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(recovery_required("数据库恢复已完成但无法清理恢复意图")),
    }
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        .unwrap_or(0)
}

fn recovery_required(message: &str) -> CommandError {
    CommandError::new(ErrorCode::RecoveryRequired, message)
}
