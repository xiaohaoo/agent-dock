use super::*;
use crate::platform::{
    filesystem,
    lock::{self, TargetLock},
    native_skills,
};

#[test]
fn missing_parent_plan_and_lock_stay_read_only_and_keep_identity_after_directory_creation() {
    let root = TestRoot::new();
    let missing_root = root.paths.config_dir.join("missing");
    let target = missing_root.join("nested/config.json");
    let normalized = lock::normalize_target_path(&target).unwrap();
    let target_lock = TargetLock::acquire_for_path(&root.paths.lock_dir, &target).unwrap();
    let publish = plan(&target, None, b"managed", Uuid::new_v4());
    assert_eq!(publish.inspect_target().unwrap().0, None);
    assert!(!filesystem::regular_file_exists(publish.temporary_path()).unwrap());
    assert!(!missing_root.exists());
    assert_eq!(
        publish.prepare(b"managed").unwrap_err().state,
        FilePublicationState::NotPublished
    );
    assert!(!missing_root.exists());
    native_skills::directory(target.parent().unwrap(), true).unwrap();
    assert_eq!(normalized, lock::normalize_target_path(&target).unwrap());
    target_lock.verify_target(&target).unwrap();
    assert!(matches!(
        TargetLock::acquire_for_path(&root.paths.lock_dir, &target)
            .err()
            .unwrap()
            .code,
        ErrorCode::LockBusy
    ));
    publish.prepare(b"managed").unwrap();
    publish.publish().unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"managed");
    target_lock.verify_target(&target).unwrap();
    assert_eq!(normalized, lock::normalize_target_path(&target).unwrap());
}

#[test]
fn missing_parent_replaced_by_file_or_link_stops_without_touching_foreign_content() {
    let root = TestRoot::new();
    let missing_root = root.paths.config_dir.join("missing");
    let target = missing_root.join("nested/config.json");
    let target_lock = TargetLock::acquire_for_path(&root.paths.lock_dir, &target).unwrap();
    let publish = plan(&target, None, b"managed", Uuid::new_v4());
    fs::write(&missing_root, b"foreign file").unwrap();
    assert!(target_lock.verify_target(&target).is_err());
    assert!(publish.prepare(b"managed").is_err());
    assert_eq!(fs::read(&missing_root).unwrap(), b"foreign file");
    fs::remove_file(&missing_root).unwrap();
    let foreign_root = root.root.join("foreign");
    fs::create_dir(&foreign_root).unwrap();
    fs::write(foreign_root.join("sentinel.txt"), b"keep").unwrap();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let output = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", "$ErrorActionPreference='Stop'; New-Item -ItemType Junction -Path $env:AGENT_DOCK_MISSING_LINK -Target $env:AGENT_DOCK_MISSING_FOREIGN | Out-Null"])
            .env("AGENT_DOCK_MISSING_LINK", &missing_root)
            .env("AGENT_DOCK_MISSING_FOREIGN", &foreign_root)
            .creation_flags(0x08000000)
            .output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&foreign_root, &missing_root).unwrap();
    assert!(matches!(
        target_lock.verify_target(&target).unwrap_err().code,
        ErrorCode::PathConflict
    ));
    assert!(publish.prepare(b"managed").is_err());
    assert_eq!(
        fs::read(foreign_root.join("sentinel.txt")).unwrap(),
        b"keep"
    );
    assert!(!foreign_root.join("nested").exists());
    #[cfg(windows)]
    fs::remove_dir(&missing_root).unwrap();
    #[cfg(unix)]
    fs::remove_file(&missing_root).unwrap();
}

#[cfg(windows)]
#[test]
fn windows_missing_parent_identity_coordinates_separate_application_copies() {
    let first_root = TestRoot::new();
    let other_root = TestRoot::new();
    let target = first_root
        .paths
        .config_dir
        .join("missing/nested/config.json");
    let target_lock = TargetLock::acquire_for_path(&first_root.paths.lock_dir, &target).unwrap();
    assert!(matches!(
        TargetLock::acquire_for_path(&other_root.paths.lock_dir, &target)
            .err()
            .unwrap()
            .code,
        ErrorCode::LockBusy
    ));
    native_skills::directory(target.parent().unwrap(), true).unwrap();
    fs::write(&target, b"now exists").unwrap();
    target_lock.verify_target(&target).unwrap();
    assert!(matches!(
        TargetLock::acquire_for_path(&other_root.paths.lock_dir, &target)
            .err()
            .unwrap()
            .code,
        ErrorCode::LockBusy
    ));
    drop(target_lock);
    TargetLock::acquire_for_path(&other_root.paths.lock_dir, &target).unwrap();
}

#[cfg(windows)]
#[test]
fn windows_missing_parent_aliases_and_unverified_unicode_names_still_fail_closed() {
    let root = TestRoot::new();
    for name in ["NUL", "trailing.", "trailing ", "config:stream", "COM1"] {
        let path = root.paths.config_dir.join(name).join("nested/config.json");
        assert!(lock::normalize_target_path(&path).is_err(), "{name}");
        assert!(!root.paths.config_dir.join(name).exists());
    }
    for name in ["Ä", "é", "İ", "Σ"] {
        let unicode_parent = root.paths.config_dir.join(name);
        let target = unicode_parent.join("config.json");
        assert!(matches!(
            lock::normalize_target_path(&target).unwrap_err().code,
            ErrorCode::UnsupportedVersion
        ));
        assert!(!unicode_parent.exists());
    }
}

#[test]
fn uncased_unicode_missing_parents_keep_lock_identity_through_creation_and_atomic_publication() {
    let root = TestRoot::new();
    let missing_root = root.paths.config_dir.join("新目录");
    let target = missing_root.join("参考资料/config.json");
    let normalized = lock::normalize_target_path(&target).unwrap();
    let guard = TargetLock::acquire_for_path(&root.paths.lock_dir, &target).unwrap();
    let publish = plan(&target, None, b"managed", Uuid::new_v4());
    assert_eq!(publish.inspect_target().unwrap().0, None);
    assert!(!missing_root.exists());
    let other = TestRoot::new();
    #[cfg(windows)]
    assert!(matches!(
        TargetLock::acquire_for_path(&other.paths.lock_dir, &target)
            .err()
            .unwrap()
            .code,
        ErrorCode::LockBusy
    ));
    native_skills::directory(target.parent().unwrap(), true).unwrap();
    assert_eq!(normalized, lock::normalize_target_path(&target).unwrap());
    guard.verify_target(&target).unwrap();
    publish.prepare(b"managed").unwrap();
    publish.publish().unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"managed");
    assert_eq!(normalized, lock::normalize_target_path(&target).unwrap());
    guard.verify_target(&target).unwrap();
    #[cfg(windows)]
    assert!(matches!(
        TargetLock::acquire_for_path(&other.paths.lock_dir, &target)
            .err()
            .unwrap()
            .code,
        ErrorCode::LockBusy
    ));
    drop(guard);
    TargetLock::acquire_for_path(&other.paths.lock_dir, &target).unwrap();
}
