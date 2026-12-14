use super::*;
use crate::platform::{filesystem, lock::TargetLock};
use std::{os::windows::ffi::OsStrExt, path::PathBuf};

fn long_target(root: &TestRoot, minimum_parent_length: usize) -> PathBuf {
    let mut directory = root.paths.config_dir.clone();
    while directory.as_os_str().encode_wide().count() < minimum_parent_length {
        directory.push("长路径-CaSe-abcdefghijklmnop");
    }
    fs::create_dir_all(&directory).unwrap();
    directory.join("config.json")
}

#[test]
fn windows_long_path_temporary_creation_works_when_only_the_stage_exceeds_max_path() {
    let root = TestRoot::new();
    let path = long_target(&root, 160);
    assert!(path.as_os_str().encode_wide().count() < 260);
    let publish = plan(&path, None, b"managed", Uuid::new_v4());
    assert!(publish.temporary_path().as_os_str().encode_wide().count() >= 260);
    publish.prepare(b"managed").unwrap();
    publish
        .verify_staged()
        .expect("长暂名仍须通过私有 DACL 核验");
    assert!(!path.exists());
    assert!(matches!(
        publish.prepare(b"managed").unwrap_err().error.code,
        ErrorCode::PathConflict
    ));
    assert_eq!(fs::read(publish.temporary_path()).unwrap(), b"managed");
    publish.publish().unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"managed");
    assert!(!publish.temporary_path().exists());
}

#[test]
fn windows_long_path_private_create_new_publish_and_replace_support_unicode_parent_directories() {
    let root = TestRoot::new();
    let path = long_target(&root, 300);
    assert!(path.as_os_str().encode_wide().count() > 260);
    let download_path = path.with_file_name("download.bin");
    filesystem::write_private_file(&download_path, b"download-body").unwrap();
    assert_eq!(fs::read(download_path).unwrap(), b"download-body");
    let first = plan(&path, None, b"original", Uuid::new_v4());
    first.prepare(b"original").unwrap();
    first.publish().unwrap();
    let replacement = plan(&path, Some(b"original"), b"replaced", Uuid::new_v4());
    replacement.prepare(b"replaced").unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"original");
    replacement.verify_staged().unwrap();
    replacement.publish().unwrap();
    assert_eq!(
        filesystem::sha256_file(&path).unwrap(),
        sha256_bytes(b"replaced")
    );
    assert!(matches!(
        replacement.inspect_target().unwrap().1,
        OperationFileState::After
    ));
    replacement.cleanup_staged().unwrap();
}

#[test]
fn windows_long_path_process_exit_preserves_staged_and_published_evidence_for_the_same_plan() {
    const CHILD_ROOT: &str = "AGENT_DOCK_LONG_PATH_TEST_ROOT";
    const CHILD_TARGET: &str = "AGENT_DOCK_LONG_PATH_TEST_TARGET";
    const CHILD_OPERATION: &str = "AGENT_DOCK_LONG_PATH_TEST_OPERATION";
    const CHILD_BOUNDARY: &str = "AGENT_DOCK_LONG_PATH_TEST_BOUNDARY";
    if let Some(directory) = std::env::var_os(CHILD_ROOT) {
        let directory = PathBuf::from(directory);
        assert!(directory.starts_with(std::env::temp_dir()));
        assert!(
            directory
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("agent-dock-test-")
        );
        let target = PathBuf::from(std::env::var_os(CHILD_TARGET).unwrap());
        assert!(target.starts_with(&directory));
        assert!(
            !target
                .components()
                .any(|component| matches!(component, std::path::Component::ParentDir))
        );
        let operation_id = Uuid::parse_str(&std::env::var(CHILD_OPERATION).unwrap()).unwrap();
        let boundary = match std::env::var(CHILD_BOUNDARY).unwrap().as_str() {
            "staged" => FilePublishBoundary::TemporarySynced,
            "published" => FilePublishBoundary::Published,
            _ => panic!("长路径子进程边界无效"),
        };
        let _guard = HookGuard::new(move |actual| {
            if actual == boundary {
                std::process::exit(84);
            }
            Ok(())
        });
        let publish = plan(&target, Some(b"original"), b"managed", operation_id);
        publish.prepare(b"managed").unwrap();
        publish.publish().unwrap();
        panic!("子进程必须在登记边界退出");
    }
    for boundary in ["staged", "published"] {
        let root = TestRoot::new();
        let path = long_target(&root, 300);
        fs::write(&path, b"original").unwrap();
        let operation_id = Uuid::new_v4();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::file_publish::windows_long_path::windows_long_path_process_exit_preserves_staged_and_published_evidence_for_the_same_plan", "--nocapture"])
            .env(CHILD_ROOT, &root.root)
            .env(CHILD_TARGET, &path)
            .env(CHILD_OPERATION, operation_id.to_string())
            .env(CHILD_BOUNDARY, boundary)
            .output().unwrap();
        assert_eq!(
            child.status.code(),
            Some(84),
            "{boundary}: {}",
            String::from_utf8_lossy(&child.stderr)
        );
        // 旧计划保留普通盘符路径；恢复可改用扩展盘符重建，但不能改变暂名或字节。
        let extended = fs::canonicalize(path.parent().unwrap())
            .unwrap()
            .join(path.file_name().unwrap());
        let recovered = plan(&extended, Some(b"original"), b"managed", operation_id);
        if boundary == "staged" {
            assert_eq!(fs::read(&path).unwrap(), b"original");
            assert_eq!(fs::read(recovered.temporary_path()).unwrap(), b"managed");
            recovered.verify_staged().unwrap();
            recovered.publish().unwrap();
        }
        assert_eq!(fs::read(&path).unwrap(), b"managed");
        assert!(matches!(
            recovered.inspect_target().unwrap().1,
            OperationFileState::After
        ));
        recovered.cleanup_staged().unwrap();
        assert!(!recovered.temporary_path().exists());
    }
}

#[test]
fn windows_long_path_new_file_collision_keeps_external_bytes_and_the_recovery_stage() {
    let root = TestRoot::new();
    let path = long_target(&root, 300);
    let publish = plan(&path, None, b"managed", Uuid::new_v4());
    publish.prepare(b"managed").unwrap();
    let other_path = path.clone();
    let _guard = HookGuard::new(move |boundary| {
        if boundary == FilePublishBoundary::BeforePublish {
            fs::write(&other_path, b"external").unwrap();
        }
        Ok(())
    });
    let error = publish.publish().unwrap_err();
    assert_eq!(error.state, FilePublicationState::NotPublished);
    assert!(matches!(error.error.code, ErrorCode::ExternalModified));
    assert_eq!(fs::read(&path).unwrap(), b"external");
    publish.verify_staged().unwrap();
    assert_eq!(fs::read(publish.temporary_path()).unwrap(), b"managed");
    publish.cleanup_staged().unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"external");
}

#[test]
fn windows_long_path_sharing_failure_is_uncertain_and_can_resume_after_the_handle_closes() {
    use std::{cell::RefCell, fs::OpenOptions, os::windows::fs::OpenOptionsExt, rc::Rc};
    let root = TestRoot::new();
    let path = long_target(&root, 300);
    fs::write(&path, b"original").unwrap();
    let publish = plan(&path, Some(b"original"), b"managed", Uuid::new_v4());
    publish.prepare(b"managed").unwrap();
    let lock = Rc::new(RefCell::new(None));
    let hook_lock = lock.clone();
    let lock_path = path.clone();
    let guard = HookGuard::new(move |boundary| {
        if boundary == FilePublishBoundary::BeforePublish {
            *hook_lock.borrow_mut() = Some(
                OpenOptions::new()
                    .read(true)
                    .share_mode(0)
                    .open(&lock_path)
                    .unwrap(),
            );
        }
        Ok(())
    });
    let error = publish.publish().unwrap_err();
    assert_eq!(error.state, FilePublicationState::PublicationUncertain);
    assert!(matches!(error.error.code, ErrorCode::PermissionDenied));
    drop(guard);
    lock.borrow_mut().take();
    assert_eq!(fs::read(&path).unwrap(), b"original");
    publish.verify_staged().unwrap();
    publish.publish().unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"managed");
}

#[test]
fn windows_long_path_parent_change_before_native_call_is_not_published_and_preserves_evidence() {
    let root = TestRoot::new();
    let path = long_target(&root, 300);
    let parent = path.parent().unwrap().to_owned();
    let moved_parent = root.root.join("moved-parent");
    assert!(parent.starts_with(&root.root));
    assert!(moved_parent.starts_with(&root.root));
    fs::write(&path, b"original").unwrap();
    let publish = plan(&path, Some(b"original"), b"managed", Uuid::new_v4());
    publish.prepare(b"managed").unwrap();
    let other_parent = parent.clone();
    let other_moved_parent = moved_parent.clone();
    let guard = HookGuard::new(move |boundary| {
        if boundary == FilePublishBoundary::BeforePublish {
            fs::rename(&other_parent, &other_moved_parent).unwrap();
        }
        Ok(())
    });
    let error = publish.publish().unwrap_err();
    assert_eq!(error.state, FilePublicationState::NotPublished);
    assert!(matches!(error.error.code, ErrorCode::PermissionDenied));
    drop(guard);
    assert_eq!(
        fs::read(moved_parent.join(path.file_name().unwrap())).unwrap(),
        b"original"
    );
    assert_eq!(
        fs::read(moved_parent.join(publish.temporary_path().file_name().unwrap())).unwrap(),
        b"managed"
    );
    fs::rename(&moved_parent, &parent).unwrap();
    publish.verify_staged().unwrap();
    assert!(matches!(
        publish.inspect_target().unwrap().1,
        OperationFileState::Before
    ));
    publish.publish().unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"managed");
}

#[test]
fn windows_long_path_target_lock_keeps_the_same_identity_for_normal_and_extended_paths() {
    let root = TestRoot::new();
    let path = long_target(&root, 300);
    let extended = fs::canonicalize(path.parent().unwrap())
        .unwrap()
        .join(path.file_name().unwrap());
    let other_lock_directory = root.root.join("other-copy/config/locks");
    fs::create_dir_all(&other_lock_directory).unwrap();
    let guard = TargetLock::acquire_for_path(&root.paths.lock_dir, &path).unwrap();
    let publish = plan(&path, None, b"managed", Uuid::new_v4());
    for is_published in [false, true] {
        if is_published {
            publish.prepare(b"managed").unwrap();
            publish.publish().unwrap();
        }
        guard.verify_target(&path).unwrap();
        for alternate in [&path, &extended] {
            assert!(matches!(
                TargetLock::acquire_for_path(&other_lock_directory, alternate)
                    .err()
                    .unwrap()
                    .code,
                ErrorCode::LockBusy
            ));
        }
    }
    drop(guard);
    assert!(TargetLock::acquire_for_path(&other_lock_directory, &extended).is_ok());
}
