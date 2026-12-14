use super::*;
use crate::{
    domain::portable_snapshot::{MAX_RESOURCE_BYTES, MAX_RESOURCE_FILE_BYTES, PortableSkillFile},
    platform::{
        filesystem::{self, FilePublishPlan},
        native_skills,
    },
};

fn descriptor(relative_path: String, bytes: &[u8]) -> PortableSkillFile {
    PortableSkillFile {
        relative_path,
        size: bytes.len() as u64,
        sha256: filesystem::sha256_bytes(bytes),
        is_executable: false,
    }
}

#[test]
fn skill_source_capture_observes_cancel_after_file_read_and_before_final_result() {
    let root = TestRoot::new();
    let skill_id = Uuid::new_v4();
    let source = root.paths.skills_dir.join(skill_id.to_string());
    fs::create_dir_all(&source).unwrap();
    fs::write(source.join("SKILL.md"), b"source").unwrap();
    fs::write(source.join("zero"), b"").unwrap();
    let file_list = native_skills::capture(&source).unwrap().0;
    let hash = crate::domain::portable_snapshot::skill_content_hash(skill_id, &file_list);
    let capture = |check: &mut dyn FnMut() -> Result<(), CommandError>| {
        crate::platform::snapshot_resources::capture_skill(
            &root.paths,
            skill_id,
            &hash,
            10_000,
            MAX_RESOURCE_BYTES,
            check,
        )
    };
    let mut check_count = 0;
    assert_eq!(
        capture(&mut || {
            check_count += 1;
            Ok(())
        })
        .unwrap()
        .file_list,
        file_list
    );
    for stop_at in 1..=check_count {
        let mut current = 0;
        let failure = capture(&mut || {
            current += 1;
            if current == stop_at {
                Err(CommandError::new(
                    ErrorCode::Cancelled,
                    "isolated cancellation",
                ))
            } else {
                Ok(())
            }
        })
        .err()
        .unwrap();
        assert!(matches!(failure.code, ErrorCode::Cancelled));
        assert_eq!(current, stop_at);
        assert_eq!(native_skills::capture(&source).unwrap().0, file_list);
    }
    assert_eq!(capture(&mut || Ok(())).unwrap().file_list, file_list);
}

#[test]
fn skill_capture_cancellation_reaches_missing_empty_and_mid_scan_without_changing_files() {
    let root = TestRoot::new();
    for shape in ["missing", "empty", "nested"] {
        let skill_root = root.root.join(shape);
        if shape != "missing" {
            fs::create_dir(&skill_root).unwrap();
        }
        if shape == "nested" {
            fs::create_dir(skill_root.join("scripts")).unwrap();
            fs::write(skill_root.join("SKILL.md"), b"original").unwrap();
            fs::write(skill_root.join("scripts/run.sh"), b"echo original").unwrap();
        }
        let mut check_count = 0;
        let expected = native_skills::capture_with_checkpoint(&skill_root, || {
            check_count += 1;
            Ok(())
        })
        .unwrap()
        .0;
        assert!(check_count >= 2);
        // 枚举本次真实扫描经过的检查点，覆盖读取前、读取后及空结果返回。
        for stop_at in 1..=check_count {
            let mut current = 0;
            let failure = native_skills::capture_with_checkpoint(&skill_root, || {
                current += 1;
                if current == stop_at {
                    Err(CommandError::new(
                        ErrorCode::Cancelled,
                        "isolated cancellation",
                    ))
                } else {
                    Ok(())
                }
            })
            .err()
            .unwrap();
            assert!(matches!(failure.code, ErrorCode::Cancelled));
            assert_eq!(current, stop_at);
            assert_eq!(native_skills::capture(&skill_root).unwrap().0, expected);
        }
        assert_eq!(skill_root.exists(), shape != "missing");
    }
}

#[test]
fn skill_capture_staging_cancellation_preserves_business_and_exact_temporary_bytes() {
    let root = TestRoot::new();
    let skill_root = root.root.join("skill");
    fs::create_dir(&skill_root).unwrap();
    let target = skill_root.join("file");
    fs::write(&target, b"original").unwrap();
    let desired = vec![descriptor("file".into(), b"replacement")];
    let operation_id = Uuid::new_v4();
    let temporary = FilePublishPlan::temporary_path_for(&target, operation_id).unwrap();
    fs::write(&temporary, b"replacement").unwrap();
    let mut check_count = 0;
    let expected = native_skills::capture_with_staging(&skill_root, operation_id, &desired, || {
        check_count += 1;
        Ok(())
    })
    .unwrap()
    .0;
    assert_eq!(expected, vec![descriptor("file".into(), b"original")]);
    for stop_at in 1..=check_count {
        let mut current = 0;
        let failure =
            native_skills::capture_with_staging(&skill_root, operation_id, &desired, || {
                current += 1;
                if current == stop_at {
                    Err(CommandError::new(
                        ErrorCode::Cancelled,
                        "isolated cancellation",
                    ))
                } else {
                    Ok(())
                }
            })
            .err()
            .unwrap();
        assert!(matches!(failure.code, ErrorCode::Cancelled));
        assert_eq!(current, stop_at);
        assert_eq!(fs::read(&target).unwrap(), b"original");
        assert_eq!(fs::read(&temporary).unwrap(), b"replacement");
    }
    let failure = native_skills::capture_with_checkpoint(&skill_root, || {
        Err(CommandError::new(
            ErrorCode::RecoveryRequired,
            "isolated stale operation",
        ))
    })
    .err()
    .unwrap();
    assert!(matches!(failure.code, ErrorCode::RecoveryRequired));
    assert_eq!(
        native_skills::capture_with_staging(&skill_root, operation_id, &desired, || Ok(()))
            .unwrap()
            .0,
        expected
    );
}

#[test]
fn skill_capture_keeps_ten_thousand_business_files_with_exact_own_staging() {
    let root = TestRoot::new();
    let skill_root = root.root.join("skill");
    fs::create_dir(&skill_root).unwrap();
    let mut desired_file_list = Vec::new();
    for index in 0..10_000 {
        let relative_path = format!("file-{index:05}");
        fs::write(skill_root.join(&relative_path), b"").unwrap();
        fs::create_dir(skill_root.join(format!("directory-{index:05}"))).unwrap();
        desired_file_list.push(descriptor(relative_path, b""));
    }
    let operation_id = Uuid::new_v4();
    let temporary =
        FilePublishPlan::temporary_path_for(&skill_root.join("file-00000"), operation_id).unwrap();
    fs::write(&temporary, b"").unwrap();
    assert!(matches!(
        native_skills::capture(&skill_root).err().unwrap().code,
        ErrorCode::BodyTooLarge
    ));
    let (file_list, content_map) =
        native_skills::capture_with_staging(&skill_root, operation_id, &desired_file_list, || {
            Ok(())
        })
        .unwrap();
    assert_eq!(file_list, desired_file_list);
    assert_eq!(content_map.len(), 10_000);
    assert!(
        file_list
            .iter()
            .all(|file| !file.relative_path.starts_with(".agent-dock-"))
    );
    let foreign =
        FilePublishPlan::temporary_path_for(&skill_root.join("file-00000"), Uuid::new_v4())
            .unwrap();
    fs::write(&foreign, b"").unwrap();
    assert!(matches!(
        native_skills::capture_with_staging(&skill_root, operation_id, &desired_file_list, || Ok(
            ()
        ))
        .err()
        .unwrap()
        .code,
        ErrorCode::BodyTooLarge
    ));
    assert!(foreign.is_file());
    assert!(temporary.is_file());
    fs::remove_file(foreign).unwrap();
    fs::create_dir(skill_root.join("extra-directory")).unwrap();
    let before_entry_count = fs::read_dir(&skill_root).unwrap().count();
    assert_eq!(before_entry_count, 20_002, "业务条目20001加本操作暂存1");
    let attempt =
        native_skills::capture_with_staging(&skill_root, operation_id, &desired_file_list, || {
            Ok(())
        });
    let after_entry_count = fs::read_dir(&skill_root).unwrap().count();
    match attempt {
        Err(error) => assert!(
            matches!(error.code, ErrorCode::BodyTooLarge),
            "条目预算失败代码：{:?}",
            error.code
        ),
        Ok((file_list, content_map)) => panic!(
            "超条目扫描意外成功：扫描前{before_entry_count}，扫描后{after_entry_count}，返回文件{}，正文{}",
            file_list.len(),
            content_map.len()
        ),
    }
}

#[test]
fn skill_capture_keeps_sixty_four_mib_business_budget_separate_from_verified_staging() {
    let root = TestRoot::new();
    let skill_root = root.root.join("skill");
    fs::create_dir(&skill_root).unwrap();
    let bytes = vec![b'a'; MAX_RESOURCE_FILE_BYTES as usize];
    let operation_id = Uuid::new_v4();
    let mut desired_file_list = Vec::new();
    for index in 0..8 {
        let relative_path = format!("file-{index}");
        let target = skill_root.join(&relative_path);
        fs::write(&target, &bytes).unwrap();
        fs::write(
            FilePublishPlan::temporary_path_for(&target, operation_id).unwrap(),
            &bytes,
        )
        .unwrap();
        desired_file_list.push(descriptor(relative_path, &bytes));
    }
    assert!(matches!(
        native_skills::capture(&skill_root).err().unwrap().code,
        ErrorCode::BodyTooLarge
    ));
    let (file_list, content_map) =
        native_skills::capture_with_staging(&skill_root, operation_id, &desired_file_list, || {
            Ok(())
        })
        .unwrap();
    assert_eq!(file_list, desired_file_list);
    assert_eq!(
        content_map
            .values()
            .map(|content| content.bytes().len() as u64)
            .sum::<u64>(),
        MAX_RESOURCE_BYTES
    );
    drop(content_map);
    let temporary =
        FilePublishPlan::temporary_path_for(&skill_root.join("file-0"), operation_id).unwrap();
    // 同长度损坏必须实际读出并拒绝，不能只用metadata大小排除暂存。
    let damaged = vec![b'b'; bytes.len()];
    fs::write(&temporary, &damaged).unwrap();
    assert!(matches!(
        native_skills::capture_with_staging(&skill_root, operation_id, &desired_file_list, || Ok(
            ()
        ))
        .err()
        .unwrap()
        .code,
        ErrorCode::ExternalModified
    ));
    assert_eq!(
        fs::metadata(&temporary).unwrap().len(),
        MAX_RESOURCE_FILE_BYTES
    );
    fs::write(&temporary, &bytes).unwrap();
    let foreign =
        FilePublishPlan::temporary_path_for(&skill_root.join("file-0"), Uuid::new_v4()).unwrap();
    fs::write(&foreign, b"x").unwrap();
    assert!(matches!(
        native_skills::capture_with_staging(&skill_root, operation_id, &desired_file_list, || Ok(
            ()
        ))
        .err()
        .unwrap()
        .code,
        ErrorCode::BodyTooLarge
    ));
}

#[test]
fn skill_capture_validates_exact_staging_before_business_path_budget_and_rejects_directory_impostors()
 {
    let root = TestRoot::new();
    let skill_root = root.root.join("skill");
    let relative_path = format!("{}/{}/f", "a".repeat(240), "b".repeat(240));
    let target = skill_root.join(&relative_path);
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(&target, b"x").unwrap();
    let desired_file_list = vec![descriptor(relative_path, b"x")];
    let operation_id = Uuid::new_v4();
    let temporary = FilePublishPlan::temporary_path_for(&target, operation_id).unwrap();
    assert!(
        temporary
            .strip_prefix(&skill_root)
            .unwrap()
            .to_str()
            .unwrap()
            .len()
            > 512
    );
    fs::write(&temporary, b"x").unwrap();
    assert!(native_skills::capture(&skill_root).is_err());
    for _ in 0..2 {
        let (file_list, content_map) = native_skills::capture_with_staging(
            &skill_root,
            operation_id,
            &desired_file_list,
            || Ok(()),
        )
        .unwrap();
        assert_eq!(file_list, desired_file_list);
        assert_eq!(content_map.len(), 1);
    }
    fs::remove_file(&temporary).unwrap();
    fs::create_dir(&temporary).unwrap();
    assert!(matches!(
        native_skills::capture_with_staging(&skill_root, operation_id, &desired_file_list, || Ok(
            ()
        ))
        .err()
        .unwrap()
        .code,
        ErrorCode::PathConflict
    ));
    assert_eq!(fs::read(target).unwrap(), b"x");
}

#[test]
fn skill_capture_rejects_unbounded_or_ambiguous_staging_descriptors() {
    let root = TestRoot::new();
    let skill_root = root.root.join("missing");
    let operation_id = Uuid::new_v4();
    let file = descriptor("file".into(), b"");
    assert!(matches!(
        native_skills::capture_with_staging(&skill_root, Uuid::nil(), &[], || Ok(()))
            .err()
            .unwrap()
            .code,
        ErrorCode::InvalidInput
    ));
    assert!(matches!(
        native_skills::capture_with_staging(
            &skill_root,
            operation_id,
            &vec![file.clone(); 10_001],
            || Ok(())
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::BodyTooLarge
    ));
    assert!(matches!(
        native_skills::capture_with_staging(
            &skill_root,
            operation_id,
            &[file.clone(), file.clone()],
            || Ok(())
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::PathConflict
    ));
    let mut oversized = file.clone();
    oversized.size = MAX_RESOURCE_FILE_BYTES + 1;
    assert!(matches!(
        native_skills::capture_with_staging(&skill_root, operation_id, &[oversized], || Ok(()))
            .err()
            .unwrap()
            .code,
        ErrorCode::BodyTooLarge
    ));
    let over_total: Vec<_> = (0..9)
        .map(|index| PortableSkillFile {
            relative_path: format!("file-{index}"),
            size: MAX_RESOURCE_FILE_BYTES,
            ..file.clone()
        })
        .collect();
    assert!(matches!(
        native_skills::capture_with_staging(&skill_root, operation_id, &over_total, || Ok(()))
            .err()
            .unwrap()
            .code,
        ErrorCode::BodyTooLarge
    ));
    let temporary =
        FilePublishPlan::temporary_path_for(&skill_root.join("file"), operation_id).unwrap();
    let alias = descriptor(temporary.file_name().unwrap().to_str().unwrap().into(), b"");
    assert!(matches!(
        native_skills::capture_with_staging(&skill_root, operation_id, &[file, alias], || Ok(()))
            .err()
            .unwrap()
            .code,
        ErrorCode::PathConflict
    ));
    assert!(!skill_root.exists());
}
