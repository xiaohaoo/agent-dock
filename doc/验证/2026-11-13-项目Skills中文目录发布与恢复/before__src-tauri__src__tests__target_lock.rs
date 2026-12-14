use super::*;
use crate::platform::{filesystem::FilePublishPlan, lock::TargetLock};
use std::path::Path;

fn lock_directory(root: &TestRoot, name: &str) -> PathBuf {
    let path = root.root.join(name).join("config/locks");
    fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn target_lock_coordinates_different_portable_copies_before_and_after_target_creation() {
    let root = TestRoot::new();
    let first_directory = lock_directory(&root, "copy-a");
    let second_directory = lock_directory(&root, "copy-b");
    let path = root.root.join("shared-config.json");
    let first = TargetLock::acquire_for_path(&first_directory, &path).unwrap();
    for alternate in [&path, &root.root.join("SHARED-CONFIG.JSON")] {
        assert!(matches!(
            TargetLock::acquire_for_path(&second_directory, alternate)
                .err()
                .unwrap()
                .code,
            ErrorCode::LockBusy
        ));
    }
    fs::write(&path, b"created-while-locked").unwrap();
    first.verify_target(&path).unwrap();
    assert!(matches!(
        TargetLock::acquire_for_path(&second_directory, &path)
            .err()
            .unwrap()
            .code,
        ErrorCode::LockBusy
    ));
    drop(first);
    let second = TargetLock::acquire_for_path(&second_directory, &path).unwrap();
    assert!(matches!(
        TargetLock::acquire_for_path(&first_directory, &path)
            .err()
            .unwrap()
            .code,
        ErrorCode::LockBusy
    ));
    drop(second);
}

#[test]
fn target_lock_stays_exclusive_across_atomic_replacement_and_rejects_other_target() {
    let root = TestRoot::new();
    let first_directory = lock_directory(&root, "copy-a");
    let second_directory = lock_directory(&root, "copy-b");
    let path = root.root.join("replace.json");
    fs::write(&path, b"before").unwrap();
    let guard = TargetLock::acquire_for_path(&first_directory, &path).unwrap();
    let plan = FilePublishPlan::new(
        &path,
        Some(&crate::platform::filesystem::sha256_bytes(b"before")),
        &crate::platform::filesystem::sha256_bytes(b"after"),
        Uuid::new_v4(),
    )
    .unwrap();
    plan.prepare(b"after").unwrap();
    plan.publish().unwrap();
    guard.verify_target(&path).unwrap();
    assert!(matches!(
        guard
            .verify_target(&root.root.join("different.json"))
            .unwrap_err()
            .code,
        ErrorCode::PathConflict
    ));
    assert!(matches!(
        TargetLock::acquire_for_path(&second_directory, &path)
            .err()
            .unwrap()
            .code,
        ErrorCode::LockBusy
    ));
    assert_eq!(fs::read(&path).unwrap(), b"after");
    drop(guard);
    assert!(TargetLock::acquire_for_path(&second_directory, &path).is_ok());
}

#[test]
fn target_lock_is_non_recursive_independent_per_path_and_releases_on_other_thread() {
    let root = TestRoot::new();
    let directory = lock_directory(&root, "copy");
    let path = root.root.join("one.json");
    let first = TargetLock::acquire_for_path(&directory, &path).unwrap();
    assert!(matches!(
        TargetLock::acquire_for_path(&directory, &path)
            .err()
            .unwrap()
            .code,
        ErrorCode::LockBusy
    ));
    let second = TargetLock::acquire_for_path(&directory, &root.root.join("two.json")).unwrap();
    std::thread::spawn(move || drop(first)).join().unwrap();
    assert!(TargetLock::acquire_for_path(&directory, &path).is_ok());
    drop(second);
}

#[test]
fn target_lock_failed_local_lock_creation_does_not_leak_shared_reservation() {
    let root = TestRoot::new();
    let directory = lock_directory(&root, "copy");
    let path = root.root.join("failure.json");
    assert!(TargetLock::acquire_for_path(&root.root.join("missing/locks"), &path).is_err());
    assert!(TargetLock::acquire_for_path(&directory, &path).is_ok());
}

#[test]
fn target_lock_rejects_remote_device_hardlink_and_unverified_new_unicode_paths() {
    let root = TestRoot::new();
    let directory = lock_directory(&root, "copy");
    for path in [
        r"\\server\share\config.json",
        r"\\?\UNC\server\share\config.json",
        r"\\.\PhysicalDrive0",
    ] {
        assert!(matches!(
            TargetLock::acquire_for_path(&directory, Path::new(path))
                .err()
                .unwrap()
                .code,
            ErrorCode::UnsupportedVersion
        ));
    }
    assert!(matches!(
        TargetLock::acquire_for_path(&directory, &root.root.join("新配置.json"))
            .err()
            .unwrap()
            .code,
        ErrorCode::UnsupportedVersion
    ));
    let path = root.root.join("original.json");
    let alias = root.root.join("alias.json");
    fs::write(&path, b"original").unwrap();
    fs::hard_link(&path, &alias).unwrap();
    for candidate in [&path, &alias] {
        assert!(matches!(
            TargetLock::acquire_for_path(&directory, candidate)
                .err()
                .unwrap()
                .code,
            ErrorCode::PathConflict
        ));
    }
    assert_eq!(fs::read(&path).unwrap(), b"original");
}

#[test]
fn target_lock_child_contention_and_process_exit_release_real_os_handles() {
    const CHILD_ROOT: &str = "AGENT_DOCK_TARGET_LOCK_ROOT";
    const CHILD_MODE: &str = "AGENT_DOCK_TARGET_LOCK_MODE";
    const TEST_NAME: &str =
        "tests::target_lock::target_lock_child_contention_and_process_exit_release_real_os_handles";
    if let Some(root) = std::env::var_os(CHILD_ROOT) {
        let root = PathBuf::from(root);
        assert!(root.starts_with(std::env::temp_dir()));
        assert!(
            root.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("agent-dock-test-")
        );
        let mode = std::env::var(CHILD_MODE).unwrap();
        let acquired = TargetLock::acquire_for_path(
            &root.join("copy-b/config/locks"),
            &root.join("process.json"),
        );
        if mode == "contend" {
            assert!(matches!(acquired.err().unwrap().code, ErrorCode::LockBusy));
            std::process::exit(77);
        }
        let _guard = acquired.unwrap();
        // 故意跳过 Rust Drop，由系统在进程退出时关闭内核与文件句柄。
        std::process::exit(83);
    }
    let root = TestRoot::new();
    let first_directory = lock_directory(&root, "copy-a");
    lock_directory(&root, "copy-b");
    let path = root.root.join("process.json");
    let guard = TargetLock::acquire_for_path(&first_directory, &path).unwrap();
    let run_child = |mode: &str| {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST_NAME, "--nocapture"])
            .env(CHILD_ROOT, &root.root)
            .env(CHILD_MODE, mode)
            .output()
            .unwrap()
    };
    let blocked = run_child("contend");
    assert_eq!(
        blocked.status.code(),
        Some(77),
        "{}",
        String::from_utf8_lossy(&blocked.stderr)
    );
    drop(guard);
    let crashed = run_child("exit-without-drop");
    assert_eq!(
        crashed.status.code(),
        Some(83),
        "{}",
        String::from_utf8_lossy(&crashed.stderr)
    );
    assert!(TargetLock::acquire_for_path(&first_directory, &path).is_ok());
}
