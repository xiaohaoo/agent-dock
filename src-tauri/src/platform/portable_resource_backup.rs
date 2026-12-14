use super::{
    AppPaths, backup,
    credential::{CredentialStore, SecretValue},
    filesystem, private_file,
};
use crate::domain::{
    CommandError, ErrorCode, portable_resource_backup::PortableResourceBackupFile,
};
use std::{io::Read, path::PathBuf};
use uuid::Uuid;

pub(crate) struct GeneratedResourceBackup {
    pub key: SecretValue,
    pub envelope: Vec<u8>,
}

fn source_path(
    paths: &AppPaths,
    file: &PortableResourceBackupFile,
) -> Result<PathBuf, CommandError> {
    if paths.config_dir != paths.executable_dir.join("config")
        || paths.skills_dir != paths.config_dir.join("skills")
        || paths.encrypted_backup_dir != paths.config_dir.join("backups/encrypted")
        || paths.lock_dir != paths.config_dir.join("locks")
    {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "资源恢复点必须使用固定目录",
        ));
    }
    crate::domain::portable_snapshot::validate_relative_path(&file.source.relative_path)?;
    Ok(paths
        .skills_dir
        .join(file.skill_id.to_string())
        .join(&file.source.relative_path))
}

pub(crate) fn generate(
    paths: &AppPaths,
    store: &dyn CredentialStore,
    operation_id: Uuid,
    file: &PortableResourceBackupFile,
) -> Result<GeneratedResourceBackup, CommandError> {
    let source_path = source_path(paths, file)?;
    let target = paths.encrypted_backup_path(file.backup_id);
    let placeholder = filesystem::FilePublishPlan::new(
        &target,
        None,
        &filesystem::sha256_bytes(&[]),
        operation_id,
    )?;
    if file.envelope_sha256.is_some()
        || filesystem::regular_file_exists(&target)?
        || filesystem::regular_file_exists(placeholder.temporary_path())?
        || store
            .get(&file.keychain_ref)
            .map_err(|_| unavailable())?
            .is_some()
    {
        return Err(unavailable());
    }
    let content = filesystem::read_sensitive_file(
        &source_path,
        crate::domain::portable_snapshot::MAX_RESOURCE_FILE_BYTES as usize,
    )?;
    if content.bytes().len() as u64 != file.source.size
        || filesystem::sha256_bytes(content.bytes()) != file.source.sha256
    {
        return Err(CommandError::new(
            ErrorCode::ExternalModified,
            "Skill 原文件与登记清单不一致",
        ));
    }
    let key = backup::generate_data_key()?;
    let envelope = backup::encrypt_with_keychain(
        &key,
        &file.keychain_ref,
        content.bytes(),
        &filesystem::normalized_existing_file_path(&source_path)?,
        &file.source.sha256,
        true,
    )?;
    Ok(GeneratedResourceBackup { key, envelope })
}

/// 必须先在数据库封存密文哈希，再调用；None 只恢复已存在的密文，不重新读取原文件生成。
pub(crate) fn ensure_published(
    paths: &AppPaths,
    store: &dyn CredentialStore,
    operation_id: Uuid,
    file: &PortableResourceBackupFile,
    generated: Option<&GeneratedResourceBackup>,
    remaining_bytes: &mut u64,
) -> Result<(), CommandError> {
    source_path(paths, file)?;
    let hash = file.envelope_sha256.as_deref().ok_or_else(unavailable)?;
    let size = file.envelope_size.ok_or_else(unavailable)?;
    if let Some(generated) = generated {
        if filesystem::sha256_bytes(&generated.envelope) != hash
            || generated.envelope.len() as u64 != size
            || store
                .get(&file.keychain_ref)
                .map_err(|_| unavailable())?
                .is_some()
        {
            return Err(unavailable());
        }
        if size > *remaining_bytes {
            return Err(unavailable());
        }
        store
            .set(&file.keychain_ref, &generated.key)
            .map_err(|_| unavailable())?;
        let readback = store
            .get(&file.keychain_ref)
            .map_err(|_| unavailable())?
            .ok_or_else(unavailable)?;
        if readback.bytes() != generated.key.bytes() {
            return Err(unavailable());
        }
    }
    let target = paths.encrypted_backup_path(file.backup_id);
    let publish = filesystem::FilePublishPlan::new_with_lock(
        &target,
        None,
        hash,
        operation_id,
        &paths.lock_dir,
    )?;
    if filesystem::regular_file_exists(&target)? {
        verify(paths, store, file)?;
        if filesystem::regular_file_exists(publish.temporary_path())? {
            publish.cleanup_staged()?;
        }
    } else {
        if filesystem::regular_file_exists(publish.temporary_path())? {
            verify_path(paths, store, file, publish.temporary_path())?;
            publish.verify_staged()?;
        } else {
            let generated = generated.ok_or_else(unavailable)?;
            *remaining_bytes = remaining_bytes.checked_sub(size).ok_or_else(unavailable)?;
            publish
                .prepare(&generated.envelope)
                .map_err(|failure| failure.error)?;
        }
        publish.publish().map_err(|failure| failure.error)?;
    }
    verify(paths, store, file)
}

pub(crate) fn verify(
    paths: &AppPaths,
    store: &dyn CredentialStore,
    file: &PortableResourceBackupFile,
) -> Result<(), CommandError> {
    verify_path(
        paths,
        store,
        file,
        &paths.encrypted_backup_path(file.backup_id),
    )
    .map(|_| ())
}

/// 资源回滚的原父目录可能已被计划内形状转换移除；身份由固定根和原清单重建。
pub(crate) fn read_for_resource_restore(
    paths: &AppPaths,
    store: &dyn CredentialStore,
    file: &PortableResourceBackupFile,
) -> Result<SecretValue, CommandError> {
    source_path(paths, file)?;
    let root = paths.skills_dir.canonicalize().map_err(|_| unavailable())?;
    let source = root
        .join(file.skill_id.to_string())
        .join(&file.source.relative_path);
    let normalized = source.to_str().ok_or_else(unavailable)?;
    #[cfg(windows)]
    let normalized = normalized.to_lowercase();
    #[cfg(not(windows))]
    let normalized = normalized.to_owned();
    read_payload(
        store,
        file,
        &paths.encrypted_backup_path(file.backup_id),
        &normalized,
    )
    .map(|restored| restored.content)
}

fn verify_path(
    paths: &AppPaths,
    store: &dyn CredentialStore,
    file: &PortableResourceBackupFile,
    path: &std::path::Path,
) -> Result<backup::RestoredFile, CommandError> {
    let source_path = source_path(paths, file)?;
    read_payload(
        store,
        file,
        path,
        &filesystem::normalized_existing_file_path(&source_path)?,
    )
}

fn read_payload(
    store: &dyn CredentialStore,
    file: &PortableResourceBackupFile,
    path: &std::path::Path,
    normalized_source_path: &str,
) -> Result<backup::RestoredFile, CommandError> {
    let mut handle = filesystem::open_checked_file(path, false, true)?;
    private_file::verify(&handle).map_err(|_| unavailable())?;
    let size = handle.metadata().map_err(|_| unavailable())?.len();
    if Some(size) != file.envelope_size || size > backup::MAX_ENVELOPE_SIZE as u64 {
        return Err(unavailable());
    }
    let mut envelope = Vec::with_capacity(size as usize);
    (&mut handle)
        .take(size + 1)
        .read_to_end(&mut envelope)
        .map_err(|_| unavailable())?;
    if envelope.len() as u64 != size
        || Some(filesystem::sha256_bytes(&envelope)).as_ref() != file.envelope_sha256.as_ref()
    {
        return Err(unavailable());
    }
    handle.sync_all().map_err(|_| unavailable())?;
    let restored = backup::decrypt_with_keychain(store, &file.keychain_ref, &envelope)?;
    if !restored.existed
        || restored.source_hash != file.source.sha256
        || restored.content.bytes().len() as u64 != file.source.size
        || restored.normalized_path != normalized_source_path
    {
        return Err(unavailable());
    }
    Ok(restored)
}

fn unavailable() -> CommandError {
    CommandError::new(
        ErrorCode::BackupUnavailable,
        "资源加密恢复点、密钥或登记密文不可用，已停止准备并保留现场",
    )
}
