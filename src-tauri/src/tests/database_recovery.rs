use super::*;
use crate::{
    application::backup_service::BackupService,
    domain::backup::{BackupCreateRequest, DatabaseRecoveryRequest},
    platform::database_recovery,
};

#[test]
fn database_recovery_discovers_candidate_and_replays_after_restart() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    let backup = BackupService::create(
        &database,
        &root.paths,
        &BackupCreateRequest {
            operation_id: Uuid::new_v4(),
            backup_type: "database".into(),
            confirm: true,
        },
    )
    .expect("创建数据库恢复点");
    drop(database);
    fs::write(&root.paths.database_path, b"corrupt-database").expect("模拟主库损坏");

    let candidate_list = database_recovery::list_candidates(&root.paths).expect("发现候选");
    let candidate = candidate_list
        .iter()
        .find(|item| item.backup_id == backup.backup_id && item.status == "valid")
        .expect("候选应通过独立校验");
    let result = database_recovery::restore(
        &root.paths,
        &DatabaseRecoveryRequest {
            operation_id: Uuid::new_v4(),
            backup_id: candidate.backup_id,
            target: "primary_database".into(),
            confirm: true,
        },
    )
    .expect("发布恢复点");
    assert!(result.requires_restart);
    assert!(result.quarantined);
    assert!(root.paths.database_path.is_file());

    let reopened = Database::open(&root.paths).expect("重启后打开恢复数据库");
    assert!(
        !root
            .paths
            .recovery_dir
            .join("database-recovery.json")
            .exists(),
        "成功重启后应清理已完成恢复意图"
    );
    drop(reopened);
}

#[test]
fn database_recovery_rejects_invalid_candidate_without_touching_primary() {
    let root = TestRoot::new();
    let database = Database::open(&root.paths).expect("打开数据库");
    drop(database);
    let backup_id = Uuid::new_v4();
    let backup_path = root
        .paths
        .database_backup_dir
        .join(format!("{backup_id}.db"));
    fs::write(&backup_path, b"invalid").expect("写入无效候选");
    let original = b"still-corrupt";
    fs::write(&root.paths.database_path, original).expect("写入主库");
    let error = database_recovery::restore(
        &root.paths,
        &DatabaseRecoveryRequest {
            operation_id: Uuid::new_v4(),
            backup_id,
            target: "primary_database".into(),
            confirm: true,
        },
    )
    .expect_err("无效候选必须拒绝");
    assert!(matches!(
        error.code,
        crate::domain::ErrorCode::BackupUnavailable
    ));
    assert_eq!(
        fs::read(&root.paths.database_path).expect("读取主库"),
        original
    );
}
