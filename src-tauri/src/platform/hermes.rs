use crate::{
    domain::{CommandError, ErrorCode, hermes::*},
    platform::{AppPaths, filesystem::FilePublishPlan},
    platform::{filesystem::sha256_bytes, tool_paths},
};
use std::{
    env, fs,
    io::Read,
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const MAX_MEMORY_BYTES: u64 = 2 * 1024 * 1024;
const VERIFIED_WRITE_VERSION: &str = "0.22.2";
const VERSION_CHECK_TIMEOUT: Duration = Duration::from_secs(3);
const VERSION_OUTPUT_LIMIT: usize = 64 * 1024;

pub fn read_memory() -> Result<HermesMemoryView, CommandError> {
    let root = hermes_root()?;
    read_memory_from_root(&root, write_supported())
}

fn read_memory_from_root(
    root: &std::path::Path,
    write_supported: bool,
) -> Result<HermesMemoryView, CommandError> {
    let write_block_reason = (!write_supported)
        .then(|| format!("Hermes 目标版本未核实为 v{VERIFIED_WRITE_VERSION}，当前仅允许只读导入"));
    let mut file_list = Vec::with_capacity(2);
    for kind in [HermesMemoryKind::Memory, HermesMemoryKind::User] {
        file_list.push(read_file(root, kind, write_supported)?);
    }
    Ok(HermesMemoryView {
        file_list,
        write_supported,
        write_block_reason: write_block_reason.unwrap_or_default(),
    })
}

/// 只有固定版本的原生 CLI 已在当前 PATH 中被唯一核实时，才允许编辑记忆文件。
/// Hermes 的记忆文件是 CLI 的内置整文件存储，不能把任意同名 Markdown 文件视为已核实目标。
pub(crate) fn write_supported() -> bool {
    hermes_cli_version().is_some_and(|version| version == VERIFIED_WRITE_VERSION)
}

pub(crate) fn validate_write_request(
    request: &HermesMemoryWriteRequest,
) -> Result<(), CommandError> {
    if request.operation_id.get_version_num() != 4 || !request.confirm {
        return Err(CommandError::invalid(
            "Hermes 记忆文件写入需要 UUID v4 和明确确认",
        ));
    }
    if request
        .expected_hash
        .as_deref()
        .is_some_and(|hash| hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        return Err(CommandError::invalid("Hermes 原文件哈希必须是 SHA-256"));
    }
    if request.content.len() as u64 > MAX_MEMORY_BYTES
        || request.content.as_bytes().contains(&0)
        || request
            .content
            .chars()
            .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'))
    {
        return Err(CommandError::invalid(
            "Hermes 记忆正文超过 2 MiB 或包含不允许的控制字符",
        ));
    }
    Ok(())
}

fn hermes_cli_version() -> Option<String> {
    let mut candidate_list = Vec::new();
    let command_name_list: &[&str] = if cfg!(windows) {
        &["hermes.exe"]
    } else {
        &["hermes"]
    };
    let path_value = env::var_os("PATH")?;
    for directory in env::split_paths(&path_value) {
        if !directory.is_absolute() {
            continue;
        }
        for command_name in command_name_list {
            let candidate = directory.join(command_name);
            let metadata = match fs::symlink_metadata(&candidate) {
                Ok(metadata) => metadata,
                Err(_) => continue,
            };
            if !metadata.is_file() {
                continue;
            }
            let canonical = match fs::canonicalize(&candidate) {
                Ok(path) => path,
                Err(_) => continue,
            };
            if !candidate_list
                .iter()
                .any(|path: &PathBuf| path == &canonical)
            {
                candidate_list.push(canonical);
            }
        }
    }
    if candidate_list.len() != 1 {
        return None;
    }
    let mut child = Command::new(&candidate_list[0])
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + VERSION_CHECK_TIMEOUT;
    loop {
        if let Some(status) = child.try_wait().ok()? {
            if !status.success() {
                return None;
            }
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        thread::sleep(Duration::from_millis(25));
    }
    let mut output = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        let _ = stdout
            .take((VERSION_OUTPUT_LIMIT + 1) as u64)
            .read_to_end(&mut output);
    }
    if output.len() > VERSION_OUTPUT_LIMIT {
        return None;
    }
    if output.is_empty() {
        if let Some(stderr) = child.stderr.take() {
            let _ = stderr
                .take((VERSION_OUTPUT_LIMIT + 1) as u64)
                .read_to_end(&mut output);
        }
    }
    let text = String::from_utf8(output).ok()?;
    text.split(|character: char| !character.is_ascii_alphanumeric() && character != '.')
        .find(|token| *token == VERIFIED_WRITE_VERSION)
        .map(str::to_owned)
}

/// 按固定路径和读取时哈希安全发布一个 Hermes 记忆文件。
///
/// 该函数只在上层完成版本与文件归属门禁后调用；它本身仍重复校验路径、
/// CAS 和正文边界，避免调用方遗漏安全边界。失败时保留发布临时文件，
/// 由上层 pending/recovery 流程接管清理或重放。
pub fn write_memory(
    paths: &AppPaths,
    request: &HermesMemoryWriteRequest,
) -> Result<HermesMemoryWriteResult, CommandError> {
    let root = hermes_root()?;
    let target = root.join(request.kind.file_name());
    let target_lock =
        crate::platform::lock::TargetLock::acquire_for_path(&paths.lock_dir, &target)?;
    write_memory_with_lock(paths, request, &target_lock)
}

/// 在上层已经持有目标锁时发布，供带 pending/恢复点的应用服务复用。
pub(crate) fn write_memory_with_lock(
    paths: &AppPaths,
    request: &HermesMemoryWriteRequest,
    target_lock: &crate::platform::lock::TargetLock,
) -> Result<HermesMemoryWriteResult, CommandError> {
    validate_write_request(request)?;
    if !write_supported() {
        return Err(CommandError::new(
            ErrorCode::UnsupportedVersion,
            "Hermes 目标版本未核实为 v0.22.2，当前仅允许只读导入",
        ));
    }
    let root = hermes_root()?;
    let target = root.join(request.kind.file_name());
    target_lock.verify_target(&target)?;
    write_file_with_lock(
        &root,
        &paths.lock_dir,
        Some(target_lock),
        request.kind,
        request.operation_id,
        request.expected_hash.as_deref(),
        request.content.as_bytes(),
    )
}

fn write_file(
    root: &std::path::Path,
    lock_dir: &std::path::Path,
    kind: HermesMemoryKind,
    operation_id: uuid::Uuid,
    expected_hash: Option<&str>,
    content: &[u8],
) -> Result<HermesMemoryWriteResult, CommandError> {
    write_file_with_lock(
        root,
        lock_dir,
        None,
        kind,
        operation_id,
        expected_hash,
        content,
    )
}

fn write_file_with_lock(
    root: &std::path::Path,
    lock_dir: &std::path::Path,
    target_lock: Option<&crate::platform::lock::TargetLock>,
    kind: HermesMemoryKind,
    operation_id: uuid::Uuid,
    expected_hash: Option<&str>,
    content: &[u8],
) -> Result<HermesMemoryWriteResult, CommandError> {
    let root_metadata = fs::symlink_metadata(root).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            CommandError::not_found("Hermes 配置目录不存在，不会自动创建目录")
        } else {
            CommandError::new(ErrorCode::PermissionDenied, "无法访问 Hermes 配置目录")
        }
    })?;
    if root_metadata.file_type().is_symlink() || !root_metadata.is_dir() {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "Hermes 配置目录不能是链接或文件",
        ));
    }
    let path = root.join(kind.file_name());
    let current = read_file(root, kind, true)?;
    let current_hash = current.content_hash.as_deref();
    if current_hash != expected_hash {
        return Err(CommandError::new(
            ErrorCode::ExternalModified,
            "Hermes 记忆文件已发生外部变化，请重新读取后再保存",
        ));
    }
    let content_hash = sha256_bytes(content);
    if current_hash == Some(content_hash.as_str()) {
        return Ok(HermesMemoryWriteResult {
            operation_id,
            kind,
            path_id: format!("hermes/{}", kind.file_name()),
            status: "unchanged".into(),
            existed_before: current.exists,
            content_hash,
        });
    }
    let plan = target_lock
        .map(|_| FilePublishPlan::new(&path, current_hash, &content_hash, operation_id))
        .unwrap_or_else(|| {
            FilePublishPlan::new_with_lock(
                &path,
                current_hash,
                &content_hash,
                operation_id,
                lock_dir,
            )
        })
        .map_err(|error| {
            if matches!(error.code, ErrorCode::NotFound) {
                CommandError::not_found("Hermes 记忆文件父目录不存在")
            } else {
                error
            }
        })?;
    if let Some(target_lock) = target_lock {
        target_lock.verify_target(&path)?;
    }
    plan.prepare(content).map_err(|failure| {
        let mut error = failure.error;
        error.operation_id = Some(operation_id);
        error.details = serde_json::json!({
            "operation_status": { "publication_state": match failure.state {
                crate::platform::filesystem::FilePublicationState::NotPublished => "not_published",
                crate::platform::filesystem::FilePublicationState::PublicationUncertain => "publication_uncertain",
                crate::platform::filesystem::FilePublicationState::Published => "published",
            }},
        });
        error
    })?;
    if let Some(target_lock) = target_lock {
        target_lock.verify_target(&path)?;
    }
    plan.publish().map_err(|failure| {
        let mut error = failure.error;
        error.operation_id = Some(operation_id);
        error.details = serde_json::json!({
            "operation_status": { "publication_state": match failure.state {
                crate::platform::filesystem::FilePublicationState::NotPublished => "not_published",
                crate::platform::filesystem::FilePublicationState::PublicationUncertain => "publication_uncertain",
                crate::platform::filesystem::FilePublicationState::Published => "published",
            }},
        });
        error
    })?;
    Ok(HermesMemoryWriteResult {
        operation_id,
        kind,
        path_id: format!("hermes/{}", kind.file_name()),
        status: "published".into(),
        existed_before: current.exists,
        content_hash,
    })
}

fn hermes_root() -> Result<PathBuf, CommandError> {
    let root = tool_paths::resolve(&crate::domain::ToolId::Hermes, "{hermes_home}/memories")?;
    match fs::symlink_metadata(&root) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => Err(
            CommandError::new(ErrorCode::PathConflict, "Hermes 目录不能是链接或文件"),
        ),
        Ok(_) => Ok(root),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(root),
        Err(_) => Err(CommandError::new(
            ErrorCode::PermissionDenied,
            "无法访问 Hermes 目录",
        )),
    }
}

fn read_file(
    root: &std::path::Path,
    kind: HermesMemoryKind,
    write_supported: bool,
) -> Result<HermesMemoryFileView, CommandError> {
    let path = root.join(kind.file_name());
    let path_id = format!("hermes/{}", kind.file_name());
    let read_only_reason =
        (!write_supported).then(|| "Hermes 文件写入仍需核实固定 CLI 版本和整文件归属".into());
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(HermesMemoryFileView {
                kind,
                path_id,
                exists: false,
                content: None,
                content_hash: None,
                read_only: !write_supported,
                read_only_reason,
            });
        }
        Err(_) => {
            return Err(CommandError::new(
                ErrorCode::PermissionDenied,
                "无法核实 Hermes 记忆文件",
            ));
        }
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "Hermes 记忆文件不是普通文件",
        ));
    }
    if metadata.len() > MAX_MEMORY_BYTES {
        return Err(CommandError::new(
            ErrorCode::BodyTooLarge,
            "Hermes 记忆文件超过 2 MiB 读取上限",
        ));
    }
    let bytes = fs::read(&path)
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法读取 Hermes 记忆文件"))?;
    let after_metadata = fs::symlink_metadata(&path).map_err(|_| {
        CommandError::new(
            ErrorCode::ExternalModified,
            "Hermes 记忆文件在读取期间发生变化",
        )
    })?;
    let changed_timestamp = match (metadata.modified(), after_metadata.modified()) {
        (Ok(before), Ok(after)) => before != after,
        _ => false,
    };
    if after_metadata.file_type().is_symlink()
        || !after_metadata.is_file()
        || bytes.len() as u64 != metadata.len()
        || bytes.len() as u64 > MAX_MEMORY_BYTES
        || changed_timestamp
    {
        return Err(CommandError::new(
            ErrorCode::ExternalModified,
            "Hermes 记忆文件在读取期间发生变化",
        ));
    }
    let content = String::from_utf8(bytes.clone()).map_err(|_| {
        CommandError::new(
            ErrorCode::UnsupportedFormat,
            "Hermes 记忆文件不是 UTF-8 文本",
        )
    })?;
    Ok(HermesMemoryFileView {
        kind,
        path_id,
        exists: true,
        content: Some(content),
        content_hash: Some(sha256_bytes(&bytes)),
        read_only: !write_supported,
        read_only_reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use uuid::Uuid;

    fn temp_root() -> PathBuf {
        let root = std::env::temp_dir().join(format!("agent-dock-hermes-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).expect("创建 Hermes 测试目录");
        root
    }

    #[test]
    fn missing_file_is_reported_without_content() {
        let root = temp_root();
        let view = read_file(&root, HermesMemoryKind::Memory, false).expect("读取缺失文件");
        assert!(!view.exists);
        assert!(view.content.is_none());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn utf8_file_returns_hash_and_content() {
        let root = temp_root();
        let path = root.join("MEMORY.md");
        fs::write(&path, "# 记忆\n").expect("写入测试文件");
        let view = read_file(&root, HermesMemoryKind::Memory, false).expect("读取 UTF-8 文件");
        let expected_hash = sha256_bytes("# 记忆\n".as_bytes());
        assert_eq!(view.content.as_deref(), Some("# 记忆\n"));
        assert_eq!(view.content_hash.as_deref(), Some(expected_hash.as_str()));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn invalid_utf8_file_is_rejected() {
        let root = temp_root();
        fs::write(root.join("USER.md"), [0xff, 0xfe]).expect("写入非 UTF-8 文件");
        let error = read_file(&root, HermesMemoryKind::User, false).expect_err("应拒绝非 UTF-8");
        assert!(matches!(error.code, ErrorCode::UnsupportedFormat));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn oversized_file_is_rejected() {
        let root = temp_root();
        let file = fs::File::create(root.join("MEMORY.md")).expect("创建大文件");
        file.set_len(MAX_MEMORY_BYTES + 1).expect("设置文件大小");
        let error = read_file(&root, HermesMemoryKind::Memory, false).expect_err("应拒绝超大文件");
        assert!(matches!(error.code, ErrorCode::BodyTooLarge));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn write_file_uses_hash_cas_and_atomic_publish() {
        let root = temp_root();
        let lock_dir = root.join("locks");
        fs::create_dir_all(&lock_dir).expect("创建锁目录");
        let operation_id = Uuid::new_v4();
        let first = write_file(
            &root,
            &lock_dir,
            HermesMemoryKind::Memory,
            operation_id,
            None,
            b"# first\n",
        )
        .expect("首次发布 Hermes 记忆");
        assert_eq!(first.status, "published");
        let current_hash = first.content_hash.clone();
        let unchanged = write_file(
            &root,
            &lock_dir,
            HermesMemoryKind::Memory,
            Uuid::new_v4(),
            Some(&current_hash),
            b"# first\n",
        )
        .expect("相同正文应幂等");
        assert_eq!(unchanged.status, "unchanged");
        let error = write_file(
            &root,
            &lock_dir,
            HermesMemoryKind::Memory,
            Uuid::new_v4(),
            Some(&sha256_bytes(b"stale\n")),
            b"# second\n",
        )
        .expect_err("旧哈希必须拒绝覆盖");
        assert!(matches!(error.code, ErrorCode::ExternalModified));
        assert_eq!(
            fs::read(root.join("MEMORY.md")).expect("读取结果"),
            b"# first\n"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn write_file_rejects_missing_hermes_directory() {
        let root = temp_root();
        let nested = root.join("missing");
        let error = write_file(
            &nested,
            &root,
            HermesMemoryKind::User,
            Uuid::new_v4(),
            None,
            b"user\n",
        )
        .expect_err("缺失目录不得隐式创建");
        assert!(matches!(error.code, ErrorCode::NotFound));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn write_request_requires_confirmation_and_rejects_control_characters() {
        let request = HermesMemoryWriteRequest {
            operation_id: Uuid::new_v4(),
            kind: HermesMemoryKind::Memory,
            expected_hash: None,
            content: "bad\u{0001}".into(),
            confirm: true,
        };
        let error = validate_write_request(&request).expect_err("控制字符必须拒绝");
        assert!(matches!(error.code, ErrorCode::InvalidInput));

        let mut request = request;
        request.content = "ok\n".into();
        request.confirm = false;
        let error = validate_write_request(&request).expect_err("未确认写入必须拒绝");
        assert!(matches!(error.code, ErrorCode::InvalidInput));
    }

    #[test]
    fn hermes_memory_files_use_the_documented_memories_directory() {
        let root = tool_paths::resolve(&crate::domain::ToolId::Hermes, "{hermes_home}/memories")
            .expect("解析官方文档中的记忆目录");
        assert!(root.ends_with("memories"));
        if let Some(home) = std::env::var_os("HERMES_HOME") {
            assert_eq!(root, std::path::PathBuf::from(home).join("memories"));
        }
    }

    #[test]
    fn memory_read_loads_both_files_from_the_documented_directory() {
        let root = temp_root().join(".hermes").join("memories");
        fs::create_dir_all(&root).expect("创建官方记忆目录夹具");
        fs::write(root.join("MEMORY.md"), "project notes\n").expect("写入记忆夹具");
        fs::write(root.join("USER.md"), "user preferences\n").expect("写入用户夹具");

        let view = read_memory_from_root(&root, false).expect("读取默认profile的记忆文件");

        assert_eq!(view.file_list.len(), 2);
        assert_eq!(
            view.file_list[0].content.as_deref(),
            Some("project notes\n")
        );
        assert_eq!(
            view.file_list[1].content.as_deref(),
            Some("user preferences\n")
        );
        assert!(view.file_list.iter().all(|file| file.read_only));
        assert!(!view.write_supported);
        let _ = fs::remove_dir_all(root.parent().unwrap().parent().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_file_is_rejected() {
        use std::os::unix::fs::symlink;
        let root = temp_root();
        fs::write(root.join("target.md"), "secret").expect("写入目标文件");
        symlink(root.join("target.md"), root.join("MEMORY.md")).expect("创建符号链接");
        let error = read_file(&root, HermesMemoryKind::Memory, false).expect_err("应拒绝符号链接");
        assert!(matches!(error.code, ErrorCode::PathConflict));
        let _ = fs::remove_dir_all(root);
    }
}
