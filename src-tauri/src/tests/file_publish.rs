use super::TestRoot;
use crate::{
    domain::{CommandError, ErrorCode, OperationFileState},
    platform::filesystem::{
        FILE_PUBLISH_HOOK, FilePublicationState, FilePublishBoundary, FilePublishPlan, sha256_bytes,
    },
};
use std::{fs, path::Path};
use uuid::Uuid;

mod missing_parent;
#[cfg(windows)]
mod windows_long_path;

struct HookGuard;
impl HookGuard {
    fn new(hook: impl FnMut(FilePublishBoundary) -> Result<(), CommandError> + 'static) -> Self {
        FILE_PUBLISH_HOOK.with_borrow_mut(|slot| *slot = Some(Box::new(hook)));
        Self
    }
}
impl Drop for HookGuard {
    fn drop(&mut self) {
        FILE_PUBLISH_HOOK.with_borrow_mut(|slot| *slot = None);
    }
}

fn plan(path: &Path, before: Option<&[u8]>, after: &[u8], operation_id: Uuid) -> FilePublishPlan {
    FilePublishPlan::new(
        path,
        before.map(sha256_bytes).as_deref(),
        &sha256_bytes(after),
        operation_id,
    )
    .expect("构造文件计划")
}

#[test]
fn prepared_files_survive_drop_and_resume_multiple_targets_in_one_directory() {
    let root = TestRoot::new();
    let first_path = root.paths.config_dir.join("config.toml");
    let second_path = root.paths.config_dir.join("auth.json");
    fs::write(&first_path, b"original").unwrap();
    let operation_id = Uuid::new_v4();
    let first = plan(&first_path, Some(b"original"), b"changed", operation_id);
    let second = plan(&second_path, None, b"credential-projection", operation_id);
    assert_ne!(first.temporary_path(), second.temporary_path());
    first.prepare(b"changed").unwrap();
    second.prepare(b"credential-projection").unwrap();
    let first_temporary = first.temporary_path().to_owned();
    drop(first);
    drop(second);
    assert_eq!(fs::read(&first_path).unwrap(), b"original");
    assert!(!second_path.exists());
    assert_eq!(fs::read(&first_temporary).unwrap(), b"changed");

    let recovered_first = plan(&first_path, Some(b"original"), b"changed", operation_id);
    let recovered_second = plan(&second_path, None, b"credential-projection", operation_id);
    assert_eq!(recovered_first.temporary_path(), first_temporary);
    recovered_first.verify_staged().unwrap();
    recovered_second.verify_staged().unwrap();
    recovered_first.publish().unwrap();
    assert!(matches!(
        recovered_first.inspect_target().unwrap().1,
        OperationFileState::After
    ));
    assert!(matches!(
        recovered_second.inspect_target().unwrap().1,
        OperationFileState::Before
    ));
    recovered_second.publish().unwrap();
    assert_eq!(fs::read(&first_path).unwrap(), b"changed");
    assert_eq!(fs::read(&second_path).unwrap(), b"credential-projection");
    recovered_first.cleanup_staged().unwrap();
    recovered_second.cleanup_staged().unwrap();
}

#[test]
fn process_exit_without_destructors_preserves_staged_or_published_evidence() {
    const CHILD_ROOT: &str = "AGENT_DOCK_FILE_PUBLISH_TEST_ROOT";
    const CHILD_OPERATION: &str = "AGENT_DOCK_FILE_PUBLISH_TEST_OPERATION";
    const CHILD_BOUNDARY: &str = "AGENT_DOCK_FILE_PUBLISH_TEST_BOUNDARY";
    if let Some(directory) = std::env::var_os(CHILD_ROOT) {
        let directory = std::path::PathBuf::from(directory);
        assert!(directory.starts_with(std::env::temp_dir()));
        assert!(
            directory
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("agent-dock-test-")
        );
        let operation_id = Uuid::parse_str(&std::env::var(CHILD_OPERATION).unwrap()).unwrap();
        let boundary = match std::env::var(CHILD_BOUNDARY).unwrap().as_str() {
            "created" => FilePublishBoundary::TemporaryCreated,
            "staged" => FilePublishBoundary::TemporarySynced,
            "published" => FilePublishBoundary::Published,
            "verified" => FilePublishBoundary::Verified,
            _ => panic!("子进程测试边界无效"),
        };
        let _guard = HookGuard::new(move |actual| {
            if actual == boundary {
                // 不运行 Rust Drop；与进程终止一样，只由 OS 关闭文件句柄。
                std::process::exit(83);
            }
            Ok(())
        });
        let publish = plan(
            &directory.join("config/crash.txt"),
            Some(b"original"),
            b"managed",
            operation_id,
        );
        publish.prepare(b"managed").unwrap();
        publish.publish().unwrap();
        panic!("子进程必须在约定边界退出");
    }

    for boundary in ["created", "staged", "published", "verified"] {
        let root = TestRoot::new();
        let path = root.paths.config_dir.join("crash.txt");
        fs::write(&path, b"original").unwrap();
        let operation_id = Uuid::new_v4();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::file_publish::process_exit_without_destructors_preserves_staged_or_published_evidence", "--nocapture"])
            .env(CHILD_ROOT, &root.root)
            .env(CHILD_OPERATION, operation_id.to_string())
            .env(CHILD_BOUNDARY, boundary)
            .output().unwrap();
        assert_eq!(
            child.status.code(),
            Some(83),
            "{boundary}: {}",
            String::from_utf8_lossy(&child.stderr)
        );
        let recovered = plan(&path, Some(b"original"), b"managed", operation_id);
        match boundary {
            "created" => {
                assert_eq!(fs::read(&path).unwrap(), b"original");
                assert_eq!(fs::read(recovered.temporary_path()).unwrap(), b"");
                assert!(recovered.verify_staged().is_err());
                assert!(recovered.cleanup_staged().is_err());
            }
            "staged" => {
                assert_eq!(fs::read(&path).unwrap(), b"original");
                recovered.verify_staged().unwrap();
                recovered.publish().unwrap();
                assert_eq!(fs::read(&path).unwrap(), b"managed");
            }
            _ => {
                assert_eq!(fs::read(&path).unwrap(), b"managed");
                assert!(matches!(
                    recovered.inspect_target().unwrap().1,
                    OperationFileState::After
                ));
                assert!(!recovered.temporary_path().exists());
            }
        }
    }
}

#[test]
fn new_file_appearing_after_final_hash_check_is_never_overwritten() {
    let root = TestRoot::new();
    let path = root.paths.config_dir.join("race.json");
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
    assert_eq!(fs::read(publish.temporary_path()).unwrap(), b"managed");
    assert!(matches!(
        publish.inspect_target().unwrap().1,
        OperationFileState::Conflict
    ));
}

#[test]
fn preparation_failures_preserve_original_and_do_not_remove_unverified_temporary_bytes() {
    let root = TestRoot::new();
    let path = root.paths.config_dir.join("prepared.txt");
    fs::write(&path, b"original").unwrap();
    let publish = plan(&path, Some(b"original"), b"managed", Uuid::new_v4());
    let guard = HookGuard::new(|boundary| {
        if boundary == FilePublishBoundary::TemporaryCreated {
            return Err(CommandError::internal("注入临时创建后中断"));
        }
        Ok(())
    });
    let error = publish.prepare(b"managed").unwrap_err();
    assert_eq!(error.state, FilePublicationState::NotPublished);
    drop(guard);
    assert_eq!(fs::read(&path).unwrap(), b"original");
    assert_eq!(fs::read(publish.temporary_path()).unwrap(), b"");
    assert!(publish.cleanup_staged().is_err());
    assert!(publish.temporary_path().exists());
    // 同一操作重新准备也不能截断遗留临时文件。
    assert!(publish.prepare(b"managed").is_err());
    assert_eq!(fs::read(publish.temporary_path()).unwrap(), b"");
}

#[test]
fn fully_staged_failure_can_be_verified_after_restart_without_publishing() {
    let root = TestRoot::new();
    let path = root.paths.config_dir.join("staged.txt");
    let operation_id = Uuid::new_v4();
    let publish = plan(&path, None, b"managed", operation_id);
    let guard = HookGuard::new(|boundary| {
        if boundary == FilePublishBoundary::TemporarySynced {
            return Err(CommandError::internal("注入准备完成后中断"));
        }
        Ok(())
    });
    assert_eq!(
        publish.prepare(b"managed").unwrap_err().state,
        FilePublicationState::NotPublished
    );
    drop(guard);
    drop(publish);
    let recovered = plan(&path, None, b"managed", operation_id);
    recovered.verify_staged().unwrap();
    assert!(!path.exists());
    recovered.publish().unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"managed");
}

#[test]
fn post_publish_verification_failure_is_reported_as_published_and_reclassified_from_disk() {
    let root = TestRoot::new();
    let path = root.paths.config_dir.join("after.txt");
    fs::write(&path, b"original").unwrap();
    let operation_id = Uuid::new_v4();
    let publish = plan(&path, Some(b"original"), b"managed", operation_id);
    publish.prepare(b"managed").unwrap();
    let guard = HookGuard::new(|boundary| {
        if boundary == FilePublishBoundary::Published {
            return Err(CommandError::internal("注入发布后进程中断"));
        }
        Ok(())
    });
    let error = publish.publish().unwrap_err();
    assert_eq!(error.state, FilePublicationState::Published);
    drop(guard);
    drop(publish);
    let recovered = plan(&path, Some(b"original"), b"managed", operation_id);
    assert_eq!(fs::read(&path).unwrap(), b"managed");
    assert!(matches!(
        recovered.inspect_target().unwrap().1,
        OperationFileState::After
    ));
    assert!(!recovered.temporary_path().exists());
    // 上层应只补交数据库；底层再次 publish 不会制造第二份文件。
    assert!(recovered.publish().is_err());
    assert_eq!(fs::read(&path).unwrap(), b"managed");
}

#[test]
fn post_publish_external_change_and_directory_sync_failure_never_claim_not_published() {
    for changed_after_publish in [false, true] {
        let root = TestRoot::new();
        let path = root.paths.config_dir.join("post-publish.txt");
        let publish = plan(&path, None, b"managed", Uuid::new_v4());
        publish.prepare(b"managed").unwrap();
        let changed_path = path.clone();
        let _guard = HookGuard::new(move |boundary| {
            if boundary == FilePublishBoundary::Published && changed_after_publish {
                fs::write(&changed_path, b"external-after").unwrap();
            }
            if boundary == FilePublishBoundary::Verified {
                return Err(CommandError::internal("注入最终目录刷新失败"));
            }
            Ok(())
        });
        let error = publish.publish().unwrap_err();
        assert_eq!(error.state, FilePublicationState::Published);
        if changed_after_publish {
            assert!(matches!(error.error.code, ErrorCode::ExternalModified));
            assert!(matches!(
                publish.inspect_target().unwrap().1,
                OperationFileState::Conflict
            ));
            assert_eq!(fs::read(&path).unwrap(), b"external-after");
        } else {
            assert!(matches!(
                publish.inspect_target().unwrap().1,
                OperationFileState::After
            ));
            assert_eq!(fs::read(&path).unwrap(), b"managed");
        }
    }
}

#[test]
fn stale_projection_and_tampered_stage_cannot_publish_or_delete_unowned_content() {
    let root = TestRoot::new();
    let path = root.paths.config_dir.join("stale.txt");
    fs::write(&path, b"original").unwrap();
    let first = plan(&path, Some(b"original"), b"first", Uuid::new_v4());
    let second = plan(&path, Some(b"original"), b"second", Uuid::new_v4());
    first.prepare(b"first").unwrap();
    second.prepare(b"second").unwrap();
    first.publish().unwrap();
    let error = second.publish().unwrap_err();
    assert_eq!(error.state, FilePublicationState::NotPublished);
    assert!(matches!(error.error.code, ErrorCode::ExternalModified));
    assert_eq!(fs::read(&path).unwrap(), b"first");
    second.cleanup_staged().unwrap();
    second.cleanup_staged().unwrap();

    let tampered = plan(&path, Some(b"first"), b"managed", Uuid::new_v4());
    tampered.prepare(b"managed").unwrap();
    fs::write(tampered.temporary_path(), b"foreign").unwrap();
    assert_eq!(
        tampered.publish().unwrap_err().state,
        FilePublicationState::NotPublished
    );
    assert!(tampered.cleanup_staged().is_err());
    assert_eq!(fs::read(tampered.temporary_path()).unwrap(), b"foreign");
    assert_eq!(fs::read(&path).unwrap(), b"first");
}

#[test]
fn recovery_classifies_empty_missing_and_conflicting_targets_without_writing() {
    let root = TestRoot::new();
    let path = root.paths.config_dir.join("classify.txt");
    let publish = plan(&path, Some(b""), b"managed", Uuid::new_v4());
    assert!(matches!(
        publish.inspect_target().unwrap().1,
        OperationFileState::Missing
    ));
    fs::write(&path, b"").unwrap();
    assert!(matches!(
        publish.inspect_target().unwrap().1,
        OperationFileState::Before
    ));
    fs::write(&path, b"managed").unwrap();
    assert!(matches!(
        publish.inspect_target().unwrap().1,
        OperationFileState::After
    ));
    fs::write(&path, b"foreign").unwrap();
    assert!(matches!(
        publish.inspect_target().unwrap().1,
        OperationFileState::Conflict
    ));
    assert_eq!(fs::read(&path).unwrap(), b"foreign");
}

#[test]
fn invalid_plans_missing_parent_directories_and_hard_links_fail_closed() {
    let root = TestRoot::new();
    let path = root.paths.config_dir.join("plan.txt");
    let after_hash = sha256_bytes(b"managed");
    assert!(FilePublishPlan::new(&path, None, "invalid", Uuid::new_v4()).is_err());
    assert!(FilePublishPlan::new(&path, Some("invalid"), &after_hash, Uuid::new_v4()).is_err());
    assert!(FilePublishPlan::new(&path, None, &after_hash, Uuid::nil()).is_err());
    assert!(
        FilePublishPlan::new(Path::new("relative.txt"), None, &after_hash, Uuid::new_v4()).is_err()
    );
    let missing_parent = root.paths.config_dir.join("missing/plan.txt");
    let missing_plan =
        FilePublishPlan::new(&missing_parent, None, &after_hash, Uuid::new_v4()).unwrap();
    assert_eq!(
        missing_plan.prepare(b"managed").unwrap_err().state,
        FilePublicationState::NotPublished
    );
    assert!(!missing_parent.parent().unwrap().exists());
    assert!(
        FilePublishPlan::new(&root.paths.config_dir, None, &after_hash, Uuid::new_v4()).is_err()
    );
    fs::write(&path, b"original").unwrap();
    let alias = root.paths.config_dir.join("hard-link.txt");
    fs::hard_link(&path, &alias).unwrap();
    let publish = plan(&path, Some(b"original"), b"managed", Uuid::new_v4());
    assert_eq!(
        publish.prepare(b"managed").unwrap_err().state,
        FilePublicationState::NotPublished
    );
    assert!(!publish.temporary_path().exists());
    assert_eq!(fs::read(&alias).unwrap(), b"original");
}

#[cfg(windows)]
#[test]
fn windows_device_names_aliases_and_alternate_streams_are_rejected() {
    let root = TestRoot::new();
    for name in [
        "NUL",
        "nul.txt",
        "CON",
        "COM1",
        "lpt9.log",
        "COM²",
        "config.txt:stream",
        "trailing.",
        "trailing ",
    ] {
        assert!(
            FilePublishPlan::new(
                &root.paths.config_dir.join(name),
                None,
                &sha256_bytes(b"managed"),
                Uuid::new_v4()
            )
            .is_err(),
            "必须拒绝 {name}"
        );
    }
    assert!(
        FilePublishPlan::new(
            Path::new(r"\\server\share\config.txt"),
            None,
            &sha256_bytes(b"managed"),
            Uuid::new_v4()
        )
        .is_err()
    );
}

#[cfg(windows)]
#[test]
fn windows_broadened_stage_dacl_blocks_publish_and_cleanup() {
    use std::{
        fs::OpenOptions,
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
        ptr,
    };
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
            },
            DACL_SECURITY_INFORMATION, SetKernelObjectSecurity,
        },
        Storage::FileSystem::WRITE_DAC,
    };
    let root = TestRoot::new();
    let path = root.paths.config_dir.join("acl.txt");
    let publish = plan(&path, None, b"fixture-content", Uuid::new_v4());
    publish.prepare(b"fixture-content").unwrap();
    publish.verify_staged().unwrap();
    let descriptor_text: Vec<u16> = "D:P(A;;FA;;;WD)".encode_utf16().chain(Some(0)).collect();
    let mut descriptor = ptr::null_mut();
    assert_ne!(
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                descriptor_text.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                ptr::null_mut(),
            )
        },
        0
    );
    let file = OpenOptions::new()
        .access_mode(WRITE_DAC)
        .open(publish.temporary_path())
        .unwrap();
    let applied = unsafe {
        SetKernelObjectSecurity(file.as_raw_handle(), DACL_SECURITY_INFORMATION, descriptor)
    };
    unsafe {
        LocalFree(descriptor);
    }
    assert_ne!(applied, 0);
    drop(file);
    let error = publish.publish().unwrap_err();
    assert_eq!(error.state, FilePublicationState::NotPublished);
    assert!(matches!(error.error.code, ErrorCode::PermissionDenied));
    assert!(publish.cleanup_staged().is_err());
    assert_eq!(
        fs::read(publish.temporary_path()).unwrap(),
        b"fixture-content"
    );
    assert!(!path.exists());
}

#[cfg(windows)]
#[test]
fn windows_sharing_failure_at_replace_is_uncertain_and_keeps_recovery_stage() {
    use std::{cell::RefCell, fs::OpenOptions, os::windows::fs::OpenOptionsExt, rc::Rc};
    let root = TestRoot::new();
    let path = root.paths.config_dir.join("locked.txt");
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
    drop(guard);
    lock.borrow_mut().take();
    assert_eq!(fs::read(&path).unwrap(), b"original");
    publish.verify_staged().unwrap();
    publish.publish().unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"managed");
}

#[cfg(unix)]
#[test]
fn unix_links_and_broadened_stage_permissions_block_publish_and_cleanup() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = TestRoot::new();
    let path = root.paths.config_dir.join("private.txt");
    let publish = plan(&path, None, b"managed", Uuid::new_v4());
    publish.prepare(b"managed").unwrap();
    assert_eq!(
        fs::metadata(publish.temporary_path())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    fs::set_permissions(publish.temporary_path(), fs::Permissions::from_mode(0o644)).unwrap();
    assert!(publish.publish().is_err());
    assert!(publish.cleanup_staged().is_err());
    assert!(!path.exists());
    let directory_alias = root.paths.executable_dir.join("alias");
    symlink(&root.paths.config_dir, &directory_alias).unwrap();
    assert!(
        FilePublishPlan::new(
            &directory_alias.join("alias.txt"),
            None,
            &sha256_bytes(b"managed"),
            Uuid::new_v4()
        )
        .is_err()
    );
    symlink(&path, &path).unwrap();
    assert!(FilePublishPlan::new(&path, None, &sha256_bytes(b"managed"), Uuid::new_v4()).is_err());
}
