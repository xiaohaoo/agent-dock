use super::*;
use crate::platform::lock;
use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};

/// 只校正同一Windows目标的ASCII文件名大小写；调用方必须持有目标锁及持久发布意图。
pub(crate) fn set_file_name_case(
    path: &Path,
    expected_name: &str,
    expected_hash: &str,
) -> Result<(), CommandError> {
    let actual_path = path
        .canonicalize()
        .map_err(|_| CommandError::new(ErrorCode::PermissionDenied, "无法核实原生文件名称"))?;
    let actual_name = actual_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| CommandError::new(ErrorCode::PathConflict, "原生文件名不是有效Unicode"))?;
    if !expected_name.is_ascii()
        || !actual_name.eq_ignore_ascii_case(expected_name)
        || expected_name.contains(['/', '\\'])
    {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "名称校正只能改变ASCII大小写",
        ));
    }
    let corrected = actual_path.with_file_name(expected_name);
    let identity = lock::normalize_target_path(path)?;
    if lock::normalize_target_path(&corrected)? != identity {
        return Err(CommandError::new(
            ErrorCode::PathConflict,
            "名称校正改变了目标身份",
        ));
    }
    if checked_hash(path)?.as_deref() != Some(expected_hash) {
        return Err(CommandError::new(
            ErrorCode::ExternalModified,
            "名称校正前文件已变化",
        ));
    }
    if actual_name != expected_name {
        let invalid_path = |_| CommandError::new(ErrorCode::PathConflict, "名称校正路径无法编码");
        let source =
            crate::platform::windows_path::encode_file_path(&actual_path).map_err(invalid_path)?;
        let destination =
            crate::platform::windows_path::encode_file_path(&corrected).map_err(invalid_path)?;
        // 不设置REPLACE_EXISTING，不跨目录，不重新写正文；失败留给原pending恢复。
        if unsafe {
            MoveFileExW(
                source.as_ptr(),
                destination.as_ptr(),
                MOVEFILE_WRITE_THROUGH,
            )
        } == 0
        {
            return Err(CommandError::new(
                ErrorCode::PermissionDenied,
                "原生文件名称校正未确认完成，请保留待恢复操作",
            ));
        }
    }
    let published = corrected
        .canonicalize()
        .map_err(|_| CommandError::new(ErrorCode::ExternalModified, "名称校正后文件无法核实"))?;
    if published.file_name().and_then(|name| name.to_str()) != Some(expected_name)
        || lock::normalize_target_path(&corrected)? != identity
        || checked_hash(&corrected)?.as_deref() != Some(expected_hash)
    {
        return Err(CommandError::new(
            ErrorCode::ExternalModified,
            "名称校正后的文件名称、身份或正文不一致",
        ));
    }
    sync_parent(&corrected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::TestRoot;

    #[test]
    fn file_name_case_preserves_content_lock_and_staging_identity_and_is_idempotent() {
        let root = TestRoot::new();
        let lower = root.paths.config_dir.join("skill.md");
        let upper = root.paths.config_dir.join("SKILL.md");
        fs::write(&lower, b"native body").unwrap();
        let hash = sha256_bytes(b"native body");
        let identity = lock::normalize_target_path(&lower).unwrap();
        let guard = lock::TargetLock::acquire_for_path(&root.paths.lock_dir, &lower).unwrap();
        for _ in 0..2 {
            set_file_name_case(&lower, "SKILL.md", &hash).unwrap();
            guard.verify_target(&upper).unwrap();
            assert_eq!(lock::normalize_target_path(&upper).unwrap(), identity);
            assert_eq!(fs::read(&upper).unwrap(), b"native body");
            assert_eq!(
                upper.canonicalize().unwrap().file_name().unwrap(),
                "SKILL.md"
            );
        }
        assert!(matches!(
            lock::TargetLock::acquire_for_path(&root.paths.lock_dir, &upper)
                .err()
                .unwrap()
                .code,
            ErrorCode::LockBusy
        ));
        let id = Uuid::new_v4();
        assert_eq!(
            FilePublishPlan::temporary_path_for(&lower, id).unwrap(),
            FilePublishPlan::temporary_path_for(&upper, id).unwrap()
        );
    }

    #[test]
    fn file_name_case_rejects_external_content_unrelated_names_and_hardlinks() {
        let root = TestRoot::new();
        let path = root.paths.config_dir.join("skill.md");
        fs::write(&path, b"external").unwrap();
        assert!(matches!(
            set_file_name_case(&path, "SKILL.md", &sha256_bytes(b"expected"))
                .unwrap_err()
                .code,
            ErrorCode::ExternalModified
        ));
        for name in ["OTHER.md", "../SKILL.md", "SKILL.md/child", "说明.md"] {
            assert!(matches!(
                set_file_name_case(&path, name, &sha256_bytes(b"external"))
                    .unwrap_err()
                    .code,
                ErrorCode::PathConflict
            ));
        }
        assert_eq!(
            path.canonicalize().unwrap().file_name().unwrap(),
            "skill.md"
        );
        fs::hard_link(&path, root.paths.config_dir.join("alias.md")).unwrap();
        assert!(set_file_name_case(&path, "SKILL.md", &sha256_bytes(b"external")).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"external");
    }
}
