use super::{
    AppPaths,
    filesystem::{self, FilePublishPlan},
    lock::TargetLock,
    snapshot_resources::executable,
};
use crate::domain::{
    CommandError, ErrorCode,
    portable_resource_backup::PortableResourceBackupPlan,
    portable_resource_publish::{PortableResourcePublishPlan, ResourcePublishDirection},
    portable_resource_stage::PortableResourceStagePlan,
    portable_snapshot::*,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
};
use uuid::Uuid;
use zeroize::Zeroizing;

pub(crate) struct ResourcePublishSession<'a> {
    paths: &'a AppPaths,
    _lock_list: Vec<TargetLock>,
}

struct Tree {
    directory_set: BTreeSet<String>,
    file_map: BTreeMap<String, PortableSkillFile>,
}

impl<'a> ResourcePublishSession<'a> {
    pub fn acquire(
        paths: &'a AppPaths,
        backup: &PortableResourceBackupPlan,
        stage: &PortableResourceStagePlan,
    ) -> Result<Self, CommandError> {
        backup.validate()?;
        stage.validate()?;
        if paths.config_dir != paths.executable_dir.join("config")
            || paths.skills_dir != paths.config_dir.join("skills")
            || paths.lock_dir != paths.config_dir.join("locks")
        {
            return Err(conflict());
        }
        for ancestor in paths.skills_dir.ancestors() {
            verify_directory(ancestor)?;
        }
        let mut lock_list = Vec::new();
        for skill in &stage.skill_list {
            lock_list.push(TargetLock::acquire_for_path(
                &paths.lock_dir,
                &paths
                    .skills_dir
                    .join(format!(".agent-dock-resource-{}", skill.skill_id)),
            )?);
        }
        let mut path_set = BTreeSet::new();
        for source in &backup.source_list {
            for file in &source.file_list {
                path_set.insert(format!("{}/{}", source.skill_id, file.relative_path));
            }
        }
        for skill in &stage.skill_list {
            for file in &skill.file_list {
                path_set.insert(format!("{}/{}", skill.skill_id, file.source.relative_path));
            }
        }
        // Windows 保守折叠后相同的路径只取得一次；整棵 Skill 根锁仍覆盖形状/别名转换。
        #[cfg(windows)]
        let path_set = path_set
            .into_iter()
            .map(|path| path.to_lowercase())
            .collect::<BTreeSet<_>>();
        for path in path_set {
            lock_list.push(TargetLock::acquire_managed_resource(
                &paths.lock_dir,
                &paths.skills_dir,
                &path,
            )?);
        }
        Ok(Self {
            paths,
            _lock_list: lock_list,
        })
    }

    pub fn source_directories(
        &self,
        backup: &PortableResourceBackupPlan,
        stage: &PortableResourceStagePlan,
    ) -> Result<BTreeMap<Uuid, Vec<String>>, CommandError> {
        let mut directory_map = BTreeMap::new();
        for skill in &stage.skill_list {
            let source = backup
                .source_list
                .iter()
                .find(|source| source.skill_id == skill.skill_id);
            match (source, scan(&self.root(skill.skill_id))?) {
                (None, None) => (),
                (Some(source), Some(tree)) => {
                    if tree.file_map.len() != source.file_list.len()
                        || source.file_list.iter().any(|file| {
                            !tree
                                .file_map
                                .get(&file.relative_path)
                                .is_some_and(|actual| matches_file(actual, file))
                        })
                    {
                        return Err(conflict());
                    }
                    directory_map.insert(skill.skill_id, tree.directory_set.into_iter().collect());
                }
                _ => return Err(conflict()),
            }
        }
        Ok(directory_map)
    }

    pub fn verify_current(&self, plan: &PortableResourcePublishPlan) -> Result<(), CommandError> {
        for skill in &plan.stage.skill_list {
            let before = plan.before_file_map(skill.skill_id);
            let after = plan.after_file_map(skill.skill_id);
            let before_dirs = plan
                .source_directory_map
                .get(&skill.skill_id)
                .into_iter()
                .flatten()
                .cloned()
                .collect::<BTreeSet<_>>();
            let after_dirs = plan.after_directory_set(skill.skill_id);
            let Some(tree) = scan(&self.root(skill.skill_id))? else {
                if plan.source_directory_map.contains_key(&skill.skill_id) {
                    return Err(conflict());
                }
                continue;
            };
            if tree
                .directory_set
                .iter()
                .any(|path| !before_dirs.contains(path) && !after_dirs.contains(path))
                || before_dirs
                    .intersection(&after_dirs)
                    .any(|path| !tree.directory_set.contains(path))
            {
                return Err(conflict());
            }
            let temporary_map = self.temporary_map(plan, skill.skill_id, &tree)?;
            for (path, actual) in &tree.file_map {
                let known = before.get(path.as_str()).is_some_and(|file| {
                    matches_bytes(actual, file)
                        && (matches_file(actual, file) || !actual.is_executable)
                }) || after.get(path.as_str()).is_some_and(|file| {
                    matches_bytes(actual, file)
                        && (matches_file(actual, file) || !actual.is_executable)
                }) || temporary_map
                    .get(path)
                    .is_some_and(|file| matches_bytes(actual, file) && !actual.is_executable);
                if !known {
                    return Err(conflict());
                }
            }
            if before
                .keys()
                .any(|path| after.contains_key(*path) && !tree.file_map.contains_key(*path))
            {
                return Err(conflict());
            }
        }
        Ok(())
    }

    pub fn cleanup_temporaries(
        &self,
        plan: &PortableResourcePublishPlan,
    ) -> Result<(), CommandError> {
        for skill in &plan.stage.skill_list {
            let Some(tree) = scan(&self.root(skill.skill_id))? else {
                continue;
            };
            for (relative, descriptor) in self.temporary_map(plan, skill.skill_id, &tree)? {
                let path = self.root(skill.skill_id).join(relative);
                if let Some(actual) = descriptor_at(&path)? {
                    if !matches_bytes(&actual, &descriptor) || actual.is_executable {
                        return Err(conflict());
                    }
                    let handle = filesystem::open_checked_file(&path, false, false)?;
                    super::private_file::verify(&handle).map_err(|_| conflict())?;
                    drop(handle);
                    filesystem::remove_file_if_hash(&path, &descriptor.sha256)?;
                }
            }
        }
        Ok(())
    }

    pub fn remove_file(
        &self,
        skill_id: Uuid,
        descriptor: &PortableSkillFile,
    ) -> Result<(), CommandError> {
        let path = self.root(skill_id).join(&descriptor.relative_path);
        if let Some(actual) = descriptor_at(&path)? {
            if !matches_bytes(&actual, descriptor) {
                return Err(conflict());
            }
            filesystem::remove_file_if_hash(&path, &descriptor.sha256)?;
        }
        Ok(())
    }

    pub fn prepare_directories(
        &self,
        plan: &PortableResourcePublishPlan,
        direction: ResourcePublishDirection,
    ) -> Result<(), CommandError> {
        for skill in &plan.stage.skill_list {
            let root = self.root(skill.skill_id);
            let desired = if direction == ResourcePublishDirection::Forward {
                plan.after_directory_set(skill.skill_id)
            } else {
                plan.source_directory_map
                    .get(&skill.skill_id)
                    .into_iter()
                    .flatten()
                    .cloned()
                    .collect()
            };
            if let Some(tree) = scan(&root)? {
                let mut removed_list = tree.directory_set.difference(&desired).collect::<Vec<_>>();
                removed_list.sort_by_key(|path| std::cmp::Reverse(path.split('/').count()));
                for relative in removed_list {
                    let path = root.join(relative);
                    verify_directory(&path)?;
                    fs::remove_dir(&path).map_err(|_| conflict())?;
                    filesystem::sync_directory(path.parent().ok_or_else(conflict)?)?;
                }
            }
            if direction == ResourcePublishDirection::Rollback
                && !plan.source_directory_map.contains_key(&skill.skill_id)
            {
                if exists(&root)? {
                    verify_directory(&root)?;
                    fs::remove_dir(&root).map_err(|_| conflict())?;
                    filesystem::sync_directory(&self.paths.skills_dir)?;
                }
                continue;
            }
            create_directory(&root)?;
            let mut created_list = desired.iter().collect::<Vec<_>>();
            created_list.sort_by_key(|path| path.split('/').count());
            for path in created_list {
                create_directory(&root.join(path))?;
            }
        }
        Ok(())
    }

    pub fn write_file(
        &self,
        plan: &PortableResourcePublishPlan,
        direction: ResourcePublishDirection,
        skill_id: Uuid,
        before: Option<&PortableSkillFile>,
        after: &PortableSkillFile,
        content: &[u8],
    ) -> Result<(), CommandError> {
        if content.len() as u64 != after.size || filesystem::sha256_bytes(content) != after.sha256 {
            return Err(conflict());
        }
        let path = self.root(skill_id).join(&after.relative_path);
        let current = descriptor_at(&path)?;
        if !current
            .as_ref()
            .is_some_and(|file| matches_bytes(file, after))
        {
            if !match (&current, before) {
                (None, None) => true,
                (Some(actual), Some(expected)) => matches_bytes(actual, expected),
                _ => false,
            } {
                return Err(conflict());
            }
            let operation_id = if direction == ResourcePublishDirection::Forward {
                plan.operation_id
            } else {
                plan.rollback_file_operation_id
            };
            let publish = FilePublishPlan::new(
                &path,
                before.map(|file| file.sha256.as_str()),
                &after.sha256,
                operation_id,
            )?;
            publish.prepare(content).map_err(|failure| failure.error)?;
            publish.publish().map_err(|failure| failure.error)?;
        }
        set_execution(&path, after.is_executable)?;
        if !descriptor_at(&path)?.is_some_and(|actual| matches_file(&actual, after)) {
            return Err(conflict());
        }
        Ok(())
    }

    pub fn verify_final(
        &self,
        plan: &PortableResourcePublishPlan,
        direction: ResourcePublishDirection,
    ) -> Result<(), CommandError> {
        for skill in &plan.stage.skill_list {
            let file_map = if direction == ResourcePublishDirection::Forward {
                plan.after_file_map(skill.skill_id)
            } else {
                plan.before_file_map(skill.skill_id)
            };
            let directory_set = if direction == ResourcePublishDirection::Forward {
                plan.after_directory_set(skill.skill_id)
            } else {
                plan.source_directory_map
                    .get(&skill.skill_id)
                    .into_iter()
                    .flatten()
                    .cloned()
                    .collect()
            };
            match scan(&self.root(skill.skill_id))? {
                None if direction == ResourcePublishDirection::Rollback
                    && !plan.source_directory_map.contains_key(&skill.skill_id) =>
                {
                    ()
                }
                Some(tree)
                    if tree.directory_set == directory_set
                        && tree.file_map.len() == file_map.len()
                        && file_map.iter().all(|(path, file)| {
                            tree.file_map
                                .get(*path)
                                .is_some_and(|actual| matches_file(actual, file))
                        }) =>
                {
                    ()
                }
                _ => return Err(conflict()),
            }
        }
        Ok(())
    }

    fn root(&self, skill_id: Uuid) -> PathBuf {
        self.paths.skills_dir.join(skill_id.to_string())
    }

    fn temporary_map(
        &self,
        plan: &PortableResourcePublishPlan,
        skill_id: Uuid,
        tree: &Tree,
    ) -> Result<BTreeMap<String, PortableSkillFile>, CommandError> {
        let mut temporary_map = BTreeMap::new();
        let before = plan.before_file_map(skill_id);
        let after = plan.after_file_map(skill_id);
        let permanent_path_set = before
            .keys()
            .chain(after.keys())
            .copied()
            .chain(tree.directory_set.iter().map(String::as_str))
            .map(|path| {
                if cfg!(windows) {
                    path.to_lowercase()
                } else {
                    path.to_owned()
                }
            })
            .collect::<BTreeSet<_>>();
        for (operation_id, file_map) in [
            (plan.operation_id, after),
            (plan.rollback_file_operation_id, before),
        ] {
            for (relative, file) in file_map {
                let parent = relative.rsplit_once('/').map_or("", |(parent, _)| parent);
                if (!parent.is_empty() && !tree.directory_set.contains(parent))
                    || tree.directory_set.contains(relative)
                {
                    continue;
                }
                let path = self.root(skill_id).join(relative);
                let temporary = FilePublishPlan::temporary_path_for(&path, operation_id)?;
                let relative = temporary
                    .strip_prefix(self.root(skill_id))
                    .ok()
                    .and_then(Path::to_str)
                    .ok_or_else(conflict)?
                    .replace('\\', "/");
                let identity = if cfg!(windows) {
                    relative.to_lowercase()
                } else {
                    relative.clone()
                };
                if permanent_path_set.contains(&identity) {
                    return Err(conflict());
                }
                temporary_map.insert(relative, file.clone());
            }
        }
        Ok(temporary_map)
    }
}

fn scan(root: &Path) -> Result<Option<Tree>, CommandError> {
    if !exists(root)? {
        return Ok(None);
    }
    let mut tree = Tree {
        directory_set: BTreeSet::new(),
        file_map: BTreeMap::new(),
    };
    let mut pending_list = vec![root.to_path_buf()];
    let mut bytes = 0_u64;
    while let Some(directory) = pending_list.pop() {
        verify_directory(&directory)?;
        for entry in fs::read_dir(directory).map_err(|_| conflict())? {
            let path = entry.map_err(|_| conflict())?.path();
            let relative = path
                .strip_prefix(root)
                .ok()
                .and_then(Path::to_str)
                .ok_or_else(conflict)?
                .replace('\\', "/");
            let metadata = fs::symlink_metadata(&path).map_err(|_| conflict())?;
            reject_link(&metadata)?;
            if let Err(error) = validate_relative_path(&relative) {
                // 内部确定性暂名可能比原文件名长；只为真实文件的受控暂名放宽总长度。
                let (parent, name) = relative.rsplit_once('/').ok_or(error)?;
                validate_relative_path(parent)?;
                validate_relative_path(name)?;
                let (id, hash) = name
                    .strip_prefix(".agent-dock-")
                    .and_then(|name| name.strip_suffix(".tmp"))
                    .and_then(|name| name.rsplit_once('-'))
                    .ok_or_else(conflict)?;
                if metadata.is_dir()
                    || !Uuid::parse_str(id).is_ok_and(|parsed| {
                        parsed.get_version_num() == 4 && parsed.to_string() == id
                    })
                    || hash.len() != 64
                    || !hash
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                {
                    return Err(conflict());
                }
            }
            if metadata.is_dir() {
                tree.directory_set.insert(relative);
                pending_list.push(path);
            } else {
                let mut descriptor = descriptor_at(&path)?.ok_or_else(conflict)?;
                bytes = bytes.checked_add(descriptor.size).ok_or_else(conflict)?;
                descriptor.relative_path = relative.clone();
                tree.file_map.insert(relative, descriptor);
            }
            if tree.directory_set.len() + tree.file_map.len() > 60_000
                || bytes > MAX_RESOURCE_BYTES * 2
            {
                return Err(conflict());
            }
        }
    }
    Ok(Some(tree))
}

fn descriptor_at(path: &Path) -> Result<Option<PortableSkillFile>, CommandError> {
    if !exists(path)? {
        return Ok(None);
    }
    let metadata = fs::symlink_metadata(path).map_err(|_| conflict())?;
    reject_link(&metadata)?;
    if metadata.is_dir() {
        return Ok(None);
    }
    // 正文、大小和执行位取自同一核实句柄，失败时释放的正文也会清零。
    let mut handle = filesystem::open_checked_file(path, false, false)?;
    let before = handle.metadata().map_err(|_| conflict())?;
    if before.len() > MAX_RESOURCE_FILE_BYTES {
        return Err(conflict());
    }
    let mut content = Zeroizing::new(Vec::new());
    (&mut handle)
        .take(MAX_RESOURCE_FILE_BYTES + 1)
        .read_to_end(&mut content)
        .map_err(|_| conflict())?;
    let after = handle.metadata().map_err(|_| conflict())?;
    if before.len() != content.len() as u64
        || before.len() != after.len()
        || before.modified().ok() != after.modified().ok()
        || executable(&before) != executable(&after)
    {
        return Err(conflict());
    }
    Ok(Some(PortableSkillFile {
        relative_path: String::new(),
        size: content.len() as u64,
        sha256: filesystem::sha256_bytes(&content),
        is_executable: executable(&after),
    }))
}

fn matches_bytes(actual: &PortableSkillFile, expected: &PortableSkillFile) -> bool {
    actual.size == expected.size && actual.sha256 == expected.sha256
}
fn matches_file(actual: &PortableSkillFile, expected: &PortableSkillFile) -> bool {
    matches_bytes(actual, expected)
        && (!cfg!(unix) || actual.is_executable == expected.is_executable)
}

fn set_execution(path: &Path, is_executable: bool) -> Result<(), CommandError> {
    let handle = filesystem::open_checked_file(path, false, true)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        handle
            .set_permissions(fs::Permissions::from_mode(if is_executable {
                0o700
            } else {
                0o600
            }))
            .map_err(|_| conflict())?;
    }
    #[cfg(not(unix))]
    let _ = is_executable;
    handle.sync_all().map_err(|_| conflict())
}
fn create_directory(path: &Path) -> Result<(), CommandError> {
    if !exists(path)? {
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        builder.create(path).map_err(|_| conflict())?;
        filesystem::sync_directory(path.parent().ok_or_else(conflict)?)?;
    }
    verify_directory(path)
}
fn verify_directory(path: &Path) -> Result<(), CommandError> {
    let metadata = fs::symlink_metadata(path).map_err(|_| conflict())?;
    reject_link(&metadata)?;
    if metadata.is_dir() {
        Ok(())
    } else {
        Err(conflict())
    }
}
fn reject_link(metadata: &fs::Metadata) -> Result<(), CommandError> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(conflict());
        }
    }
    if metadata.file_type().is_symlink() {
        Err(conflict())
    } else {
        Ok(())
    }
}
fn exists(path: &Path) -> Result<bool, CommandError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(false)
        }
        Err(_) => Err(conflict()),
    }
}
fn conflict() -> CommandError {
    CommandError::new(
        ErrorCode::ExternalModified,
        "受管资源与发布/恢复计划不一致，已停止并保留现场",
    )
}
