use crate::domain::{CommandError, ErrorCode, OperationFileState};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};
use uuid::Uuid;

#[cfg(windows)]
mod name_case;
#[cfg(windows)]
pub(crate) use name_case::set_file_name_case;

pub fn sha256_file(path: &Path) -> Result<String, CommandError> {
    let file = File::open(path)
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法读取文件"))?;
    sha256_open_file(file)
}

fn sha256_open_file(mut file: File) -> Result<String, CommandError> {
    let expected_size = file
        .metadata()
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法读取文件元数据"))?
        .len();
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    let mut total = 0_u64;
    loop {
        let count = file
            .read(&mut buffer)
            .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法计算文件哈希"))?;
        if count == 0 {
            break;
        }
        total += count as u64;
        if total > expected_size {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "文件在计算哈希时发生外部修改",
            ));
        }
        hasher.update(&buffer[..count]);
    }
    if total != expected_size {
        return Err(CommandError::new(
            ErrorCode::ExternalModified,
            "文件在计算哈希时发生外部修改",
        ));
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub fn sha256_bytes(content: &[u8]) -> String {
    format!("{:x}", Sha256::digest(content))
}

/// 以创建时的私有权限写入下载暂存文件，并刷新正文和文件元数据。
pub fn write_private_file(path: &Path, content: &[u8]) -> Result<(), CommandError> {
    let mut file = super::private_file::create(path)
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法创建私有暂存文件"))?;
    super::private_file::verify(&file)
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法确认暂存文件权限"))?;
    file.write_all(content)
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法写入 Skill 暂存文件"))?;
    file.sync_all()
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法刷新 Skill 暂存文件"))?;
    Ok(())
}

/// 在 Unix 暂存文件上恢复来源声明的可执行能力；Windows 没有等价的文件模式位。
pub fn mark_executable(path: &Path) -> Result<(), CommandError> {
    set_executable(path, true)
}

/// 设置受管文件的执行位；正文发布后调用，确保原生 Skill 脚本保留来源权限。
pub fn set_executable(path: &Path, is_executable: bool) -> Result<(), CommandError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            path,
            fs::Permissions::from_mode(if is_executable { 0o700 } else { 0o600 }),
        )
        .map_err(|_| {
            CommandError::new(ErrorCode::PermissionDenied, "无法恢复 Skill 文件执行权限")
        })?;
    }
    #[cfg(windows)]
    let _ = (path, is_executable);
    Ok(())
}

pub fn sync_directory(path: &Path) -> Result<(), CommandError> {
    #[cfg(unix)]
    File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法刷新 Skill 目录"))?;
    #[cfg(windows)]
    let _ = path;
    Ok(())
}

/// 受限读取敏感文件；所有失败路径的已读正文均在释放时清零。
pub fn read_sensitive_file(
    path: &Path,
    maximum_size: usize,
) -> Result<super::credential::SecretValue, CommandError> {
    let file = open_checked_file(path, false, false)?;
    if file
        .metadata()
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法核实文件大小"))?
        .len()
        > maximum_size as u64
    {
        return Err(CommandError::invalid("文件超过读取上限"));
    }
    let mut content = zeroize::Zeroizing::new(Vec::new());
    file.take(maximum_size as u64 + 1)
        .read_to_end(&mut content)
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法读取敏感文件"))?;
    if content.len() > maximum_size {
        return Err(CommandError::invalid("文件在读取时超过上限"));
    }
    Ok(super::credential::SecretValue::new(std::mem::take(
        &mut *content,
    )))
}

pub fn normalized_existing_file_path(path: &Path) -> Result<String, CommandError> {
    check_path(path)?;
    let mut parent = path
        .parent()
        .ok_or_else(|| CommandError::invalid("源文件缺少父目录"))?;
    let mut missing_name_list = Vec::new();
    let mut normalized = loop {
        match fs::canonicalize(parent) {
            Ok(existing_parent) => break existing_parent,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let name = parent.file_name().ok_or_else(|| {
                    CommandError::new(ErrorCode::PermissionDenied, "无法核实目标的真实祖先目录")
                })?;
                #[cfg(windows)]
                if !name.to_str().is_some_and(|text| {
                    text.to_lowercase() == text.to_ascii_lowercase()
                        && text.to_uppercase() == text.to_ascii_uppercase()
                }) {
                    return Err(CommandError::new(
                        ErrorCode::UnsupportedVersion,
                        "尚未核实缺失父目录的 Unicode 大小写身份",
                    ));
                }
                // 中文等无大小写映射分量可从真实祖先延伸；不猜测有大小写别名的Unicode目录。
                missing_name_list.push(name);
                parent = parent.parent().ok_or_else(|| {
                    CommandError::new(ErrorCode::PermissionDenied, "目标没有可核实的真实祖先目录")
                })?;
            }
            Err(_) => {
                return Err(CommandError::new(
                    ErrorCode::PermissionDenied,
                    "无法解析源文件真实目录",
                ));
            }
        }
    };
    // 只读计划允许缺失目录；以真实祖先为锚，不在规范化或取得目标锁时创建目录。
    for name in missing_name_list.into_iter().rev() {
        normalized.push(name);
    }
    normalized.push(
        path.file_name()
            .ok_or_else(|| CommandError::invalid("源文件缺少文件名"))?,
    );
    check_path(&normalized)?;
    let normalized = normalized
        .to_str()
        .ok_or_else(|| CommandError::invalid("源文件路径必须为有效 Unicode"))?;
    #[cfg(windows)]
    return Ok(normalized.to_lowercase());
    #[cfg(unix)]
    Ok(normalized.to_owned())
}

pub fn regular_file_exists(path: &Path) -> Result<bool, CommandError> {
    check_path(path)?;
    match fs::symlink_metadata(path) {
        Ok(_) => {
            open_checked_file(path, false, false)?;
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(CommandError::new(
            ErrorCode::PermissionDenied,
            "无法核实文件是否存在",
        )),
    }
}

/// 读取普通文件的执行位；Windows 没有等价的 POSIX 模式位。
pub fn is_executable(path: &Path) -> Result<bool, CommandError> {
    let file = open_checked_file(path, false, false)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        return Ok(file
            .metadata()
            .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法读取文件权限"))?
            .permissions()
            .mode()
            & 0o111
            != 0);
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        Ok(false)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// 只描述本次文件调用，不代表同一配置操作此前未发布其他文件或本文件。
pub enum FilePublicationState {
    NotPublished,
    PublicationUncertain,
    Published,
}

#[derive(Debug)]
pub struct FilePublishFailure {
    pub error: CommandError,
    pub state: FilePublicationState,
}

impl From<CommandError> for FilePublishFailure {
    fn from(error: CommandError) -> Self {
        Self {
            error,
            state: FilePublicationState::NotPublished,
        }
    }
}

/// 不持有配置正文；上层必须先把本计划和恢复点计划持久化，再调用 prepare。
pub struct FilePublishPlan {
    target_path: PathBuf,
    temporary_path: PathBuf,
    before_hash: Option<String>,
    after_hash: String,
    _target_lock: Option<super::lock::TargetLock>,
}

impl FilePublishPlan {
    pub fn temporary_path_for(
        target_path: &Path,
        operation_id: Uuid,
    ) -> Result<PathBuf, CommandError> {
        if operation_id.get_version_num() != 4 {
            return Err(CommandError::invalid("文件发布计划需要 UUID v4"));
        }
        check_path(target_path)?;
        let parent = target_path
            .parent()
            .ok_or_else(|| CommandError::invalid("目标文件缺少父目录"))?;
        let file_name = target_path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| CommandError::invalid("目标文件名必须为有效 Unicode"))?;
        #[cfg(windows)]
        let file_name = file_name.to_lowercase();
        let path_hash = sha256_bytes(file_name.as_bytes());
        Ok(parent.join(format!(".agent-dock-{operation_id}-{path_hash}.tmp")))
    }

    pub fn new(
        target_path: &Path,
        before_hash: Option<&str>,
        after_hash: &str,
        operation_id: Uuid,
    ) -> Result<Self, CommandError> {
        let valid_hash = |hash: &str| {
            hash.len() == 64
                && hash
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        };
        if operation_id.get_version_num() != 4
            || !valid_hash(after_hash)
            || before_hash.is_some_and(|hash| !valid_hash(hash))
        {
            return Err(CommandError::invalid("文件发布计划的 ID 或哈希无效"));
        }
        let temporary_path = Self::temporary_path_for(target_path, operation_id)?;
        Ok(Self {
            target_path: target_path.to_path_buf(),
            temporary_path,
            before_hash: before_hash.map(str::to_owned),
            after_hash: after_hash.to_owned(),
            _target_lock: None,
        })
    }

    pub fn new_with_lock(
        target_path: &Path,
        before_hash: Option<&str>,
        after_hash: &str,
        operation_id: Uuid,
        lock_dir: &Path,
    ) -> Result<Self, CommandError> {
        let mut plan = Self::new(target_path, before_hash, after_hash, operation_id)?;
        plan._target_lock = Some(super::lock::TargetLock::acquire_for_path(
            lock_dir,
            target_path,
        )?);
        Ok(plan)
    }

    pub fn temporary_path(&self) -> &Path {
        &self.temporary_path
    }

    pub fn prepare(&self, content: &[u8]) -> Result<(), FilePublishFailure> {
        if sha256_bytes(content) != self.after_hash {
            return Err(CommandError::invalid("临时内容与发布计划不符").into());
        }
        self.verify_before()?;
        check_path(&self.temporary_path)?;
        let mut file = super::private_file::create(&self.temporary_path).map_err(|error| {
            CommandError::new(
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    ErrorCode::PathConflict
                } else {
                    ErrorCode::PermissionDenied
                },
                "无法排他创建私有发布临时文件",
            )
        })?;
        #[cfg(test)]
        boundary(FilePublishBoundary::TemporaryCreated)?;
        // 权限从创建时即受保护，写入正文前再次核实；失败时保留现场，不自动删除。
        super::private_file::verify(&file).map_err(|_| {
            CommandError::new(
                ErrorCode::PermissionDenied,
                "无法确认发布临时文件的私有权限",
            )
        })?;
        file.write_all(content)
            .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法写入发布临时文件"))?;
        file.sync_all()
            .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法刷新发布临时文件"))?;
        drop(file);
        self.verify_staged()?;
        sync_parent(&self.temporary_path)?;
        #[cfg(test)]
        boundary(FilePublishBoundary::TemporarySynced)?;
        Ok(())
    }

    pub fn verify_staged(&self) -> Result<(), CommandError> {
        let file = open_checked_file(&self.temporary_path, false, false)?;
        super::private_file::verify(&file).map_err(|_| {
            CommandError::new(ErrorCode::PermissionDenied, "发布临时文件的私有权限已变化")
        })?;
        if sha256_open_file(file)? != self.after_hash {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "发布临时文件内容已变化",
            ));
        }
        Ok(())
    }

    fn verify_before(&self) -> Result<(), CommandError> {
        if checked_hash(&self.target_path)? != self.before_hash {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "目标文件在发布前已变化",
            ));
        }
        Ok(())
    }

    pub fn publish(&self) -> Result<String, FilePublishFailure> {
        self.verify_staged()?;
        self.verify_before()?;
        #[cfg(test)]
        boundary(FilePublishBoundary::BeforePublish)?;
        publish_file(
            &self.temporary_path,
            &self.target_path,
            self.before_hash.is_some(),
        )?;
        let verify = || -> Result<(), CommandError> {
            #[cfg(test)]
            boundary(FilePublishBoundary::Published)?;
            if checked_hash(&self.target_path)?.as_deref() != Some(&self.after_hash) {
                return Err(CommandError::new(
                    ErrorCode::ExternalModified,
                    "已发布文件读回校验失败，请保留待完成操作并重新核验",
                ));
            }
            #[cfg(test)]
            boundary(FilePublishBoundary::Verified)?;
            sync_parent(&self.target_path)
        };
        verify().map_err(|error| FilePublishFailure {
            error,
            state: FilePublicationState::Published,
        })?;
        Ok(self.after_hash.clone())
    }

    /// 仅分类实际状态；不会根据旧阶段提示推断文件已经发布，也不会自动重写目标。
    pub fn inspect_target(&self) -> Result<(Option<String>, OperationFileState), CommandError> {
        let actual_hash = checked_hash(&self.target_path)?;
        let state = if actual_hash.as_deref() == Some(&self.after_hash) {
            OperationFileState::After
        } else if actual_hash == self.before_hash {
            OperationFileState::Before
        } else if actual_hash.is_none() {
            OperationFileState::Missing
        } else {
            OperationFileState::Conflict
        };
        Ok((actual_hash, state))
    }

    /// 仅供上层在持久化终态／清理计划后调用；无法核实内容归属时保留文件。
    pub fn cleanup_staged(&self) -> Result<(), CommandError> {
        check_path(&self.temporary_path)?;
        match fs::symlink_metadata(&self.temporary_path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) => {
                return Err(CommandError::new(
                    ErrorCode::PermissionDenied,
                    "无法核实临时文件状态",
                ));
            }
            Ok(_) => (),
        }
        let file = open_checked_file(&self.temporary_path, true, false)?;
        super::private_file::verify(&file).map_err(|_| {
            CommandError::new(ErrorCode::PermissionDenied, "无法核实待清理临时文件权限")
        })?;
        if sha256_open_file(file)? != self.after_hash {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "待清理临时文件内容不符，已保留",
            ));
        }
        fs::remove_file(&self.temporary_path).map_err(|_| {
            CommandError::new(ErrorCode::PermissionDenied, "无法清理已核实的发布临时文件")
        })?;
        sync_parent(&self.temporary_path)
    }
}

/// 为 SQLite 等外部写入器排他创建受保护的暂存文件。
pub fn create_private_staging_file(path: &Path) -> Result<(), CommandError> {
    check_path(path)?;
    let file = super::private_file::create(path)
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法排他创建私有暂存文件"))?;
    super::private_file::verify(&file).map_err(|_| {
        CommandError::new(ErrorCode::PermissionDenied, "无法确认暂存文件的私有权限")
    })?;
    file.sync_all()
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法刷新暂存文件"))?;
    sync_parent(path)
}

/// 清理由同一 SQLite 暂存文件生成的固定辅助文件；不接受链接或特殊文件。
pub fn remove_sqlite_sidecars(path: &Path) -> Result<(), CommandError> {
    let file_name = path
        .file_name()
        .ok_or_else(|| CommandError::invalid("SQLite 暂存路径无效"))?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar_name = file_name.to_os_string();
        sidecar_name.push(suffix);
        let sidecar = path.with_file_name(sidecar_name);
        let metadata = match fs::symlink_metadata(&sidecar) {
            Ok(value) => value,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                return Err(CommandError::new(
                    ErrorCode::PermissionDenied,
                    "无法核实 SQLite 辅助文件",
                ));
            }
        };
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(CommandError::new(
                ErrorCode::PathConflict,
                "SQLite 辅助文件类型不安全",
            ));
        }
        fs::remove_file(&sidecar).map_err(|_| {
            CommandError::new(ErrorCode::PermissionDenied, "无法清理 SQLite 辅助文件")
        })?;
    }
    sync_parent(path)
}

/// 低层便利入口；完整工具操作必须使用 FilePublishPlan 分阶段登记 pending 和恢复点。
pub fn atomic_publish(
    path: &Path,
    content: &[u8],
    expected_hash: Option<&str>,
    operation_id: Uuid,
) -> Result<String, FilePublishFailure> {
    let plan = FilePublishPlan::new(path, expected_hash, &sha256_bytes(content), operation_id)?;
    plan.prepare(content)?;
    plan.publish()
}

/// 在目标仍保持预期哈希时删除原子发布产生的新文件；删除后刷新父目录。
pub fn remove_file_if_hash(path: &Path, expected_hash: &str) -> Result<(), CommandError> {
    if checked_hash(path)?.as_deref() != Some(expected_hash) {
        return Err(CommandError::new(
            ErrorCode::ExternalModified,
            "待回滚文件在删除前已变化",
        ));
    }
    let metadata = fs::symlink_metadata(path)
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法核实待回滚文件"))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "待回滚目标不是普通文件",
        ));
    }
    fs::remove_file(path)
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法删除待回滚文件"))?;
    sync_parent(path)
}

fn publish_file(temporary: &Path, target: &Path, replace: bool) -> Result<(), FilePublishFailure> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{
            MOVEFILE_WRITE_THROUGH, MoveFileExW, ReplaceFileW,
        };
        let source = super::windows_path::encode_file_path(temporary).map_err(|_| {
            CommandError::new(ErrorCode::PermissionDenied, "无法解析原子发布源文件路径")
        })?;
        let destination = super::windows_path::encode_file_path(target).map_err(|_| {
            CommandError::new(ErrorCode::PermissionDenied, "无法解析原子发布目标路径")
        })?;
        let succeeded = unsafe {
            if replace {
                ReplaceFileW(
                    destination.as_ptr(),
                    source.as_ptr(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                )
            } else {
                MoveFileExW(
                    source.as_ptr(),
                    destination.as_ptr(),
                    MOVEFILE_WRITE_THROUGH,
                )
            }
        };
        if succeeded == 0 {
            let collision = !replace
                && matches!(
                    std::io::Error::last_os_error().raw_os_error(),
                    Some(80 | 183)
                );
            return Err(FilePublishFailure {
                error: CommandError::new(
                    if collision {
                        ErrorCode::ExternalModified
                    } else {
                        ErrorCode::PermissionDenied
                    },
                    "原子发布未确认成功，请保留恢复记录并核验目标",
                ),
                state: if collision {
                    FilePublicationState::NotPublished
                } else {
                    FilePublicationState::PublicationUncertain
                },
            });
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        if replace {
            fs::rename(temporary, target).map_err(|_| {
                CommandError::new(ErrorCode::PermissionDenied, "原子替换目标文件失败")
            })?;
        } else {
            fs::hard_link(temporary, target).map_err(|error| {
                CommandError::new(
                    if error.kind() == std::io::ErrorKind::AlreadyExists {
                        ErrorCode::ExternalModified
                    } else {
                        ErrorCode::PermissionDenied
                    },
                    "不覆盖式发布失败",
                )
            })?;
            fs::remove_file(temporary).map_err(|_| FilePublishFailure {
                error: CommandError::new(
                    ErrorCode::PermissionDenied,
                    "目标已发布，临时目录项尚待清理",
                ),
                state: FilePublicationState::Published,
            })?;
        }
        Ok(())
    }
}

fn sync_parent(path: &Path) -> Result<(), CommandError> {
    #[cfg(unix)]
    File::open(
        path.parent()
            .ok_or_else(|| CommandError::invalid("目标缺少父目录"))?,
    )
    .and_then(|directory| directory.sync_all())
    .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法刷新发布目录"))?;
    #[cfg(windows)]
    let _ = path;
    Ok(())
}

fn check_path(path: &Path) -> Result<(), CommandError> {
    if !path.is_absolute()
        || path.file_name().is_none()
        || path.to_str().is_none_or(|value| value.contains('\0'))
        || path
            .components()
            .any(|component| matches!(component, Component::ParentDir | Component::CurDir))
    {
        return Err(CommandError::invalid(
            "发布只接受没有相对分量的绝对文件路径",
        ));
    }
    #[cfg(windows)]
    for component in path.components() {
        match component {
            Component::Prefix(prefix)
                if !matches!(
                    prefix.kind(),
                    std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
                ) =>
            {
                return Err(CommandError::new(
                    ErrorCode::PathConflict,
                    "共享卷和设备路径尚不支持发布",
                ));
            }
            Component::Normal(name) => {
                let name = name
                    .to_str()
                    .ok_or_else(|| CommandError::invalid("发布路径必须为有效 Unicode"))?;
                let device_name = name
                    .split('.')
                    .next()
                    .unwrap_or("")
                    .trim_end_matches(' ')
                    .to_ascii_uppercase();
                let reserved_device = matches!(device_name.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                    || ["COM", "LPT"].iter().any(|prefix| {
                        device_name.strip_prefix(prefix).is_some_and(|number| {
                            matches!(
                                number,
                                "1" | "2"
                                    | "3"
                                    | "4"
                                    | "5"
                                    | "6"
                                    | "7"
                                    | "8"
                                    | "9"
                                    | "¹"
                                    | "²"
                                    | "³"
                            )
                        })
                    });
                if name.contains(':') || name.ends_with(['.', ' ']) || reserved_device {
                    return Err(CommandError::new(
                        ErrorCode::PathConflict,
                        "拒绝设备名、路径别名或备用数据流",
                    ));
                }
            }
            _ => (),
        }
    }
    for ancestor in path.ancestors() {
        let metadata = match fs::symlink_metadata(ancestor) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                continue;
            }
            Err(_) => {
                return Err(CommandError::new(
                    ErrorCode::PermissionDenied,
                    "无法核实目标及父目录，必须先准备真实目录",
                ));
            }
        };
        if is_link(&metadata)
            || (ancestor != path && !metadata.is_dir())
            || (ancestor == path && !metadata.is_file())
        {
            return Err(CommandError::new(
                ErrorCode::PathConflict,
                "拒绝链接、重解析点和非普通文件目标",
            ));
        }
    }
    Ok(())
}

pub(super) fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(unix)]
    {
        metadata.file_type().is_symlink()
    }
}

pub(super) fn open_checked_file(
    path: &Path,
    allow_hard_link: bool,
    writable: bool,
) -> Result<File, CommandError> {
    check_path(path)?;
    let mut options = OpenOptions::new();
    options.read(true).write(writable);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        options
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options
        .open(path)
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法独占核实发布文件"))?;
    let metadata = file
        .metadata()
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法核实发布文件身份"))?;
    if !metadata.is_file() || is_link(&metadata) {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "发布文件身份已变化",
        ));
    }
    #[cfg(windows)]
    let link_count = {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let mut identity = BY_HANDLE_FILE_INFORMATION::default();
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut identity) } == 0 {
            return Err(CommandError::new(
                ErrorCode::PermissionDenied,
                "无法核实发布文件链接数量",
            ));
        }
        identity.nNumberOfLinks as u64
    };
    #[cfg(unix)]
    let link_count = {
        use std::os::unix::fs::MetadataExt;
        metadata.nlink()
    };
    if !allow_hard_link && link_count != 1 {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "硬链接文件不能直接发布",
        ));
    }
    Ok(file)
}

fn checked_hash(path: &Path) -> Result<Option<String>, CommandError> {
    check_path(path)?;
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(CommandError::new(
            ErrorCode::PermissionDenied,
            "无法核实目标文件状态",
        )),
        Ok(_) => sha256_open_file(open_checked_file(path, false, false)?).map(Some),
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FilePublishBoundary {
    TemporaryCreated,
    TemporarySynced,
    BeforePublish,
    Published,
    Verified,
}

#[cfg(test)]
type FilePublishHook = Box<dyn FnMut(FilePublishBoundary) -> Result<(), CommandError>>;
#[cfg(test)]
thread_local! {
    pub(crate) static FILE_PUBLISH_HOOK: std::cell::RefCell<Option<FilePublishHook>> = const { std::cell::RefCell::new(None) };
}
#[cfg(test)]
fn boundary(value: FilePublishBoundary) -> Result<(), CommandError> {
    FILE_PUBLISH_HOOK.with_borrow_mut(|hook| match hook {
        Some(hook) => hook(value),
        None => Ok(()),
    })
}
