use super::*;
use crate::{
    application::{
        cli_batch_service::CliBatchService,
        cli_install_service::{CliInstallRuntime, CliInstallService},
    },
    domain::{
        cli::CliExecutable, cli_artifact::*, cli_batch::*, cli_install::*,
        operation::OperationStatus,
    },
    platform::cli_artifact::CliArtifactWorkspace,
};
use std::{io::Read, path::Path, sync::Arc, time::Duration};

fn request(view: &CliManagedInstallView) -> CliManagedInstallRequest {
    CliManagedInstallRequest {
        operation_id: view.operation.operation_id,
        expected_revision: view.expected_revision,
        confirm: true,
    }
}

#[test]
#[ignore = "显式使用官方摘要核实的本机三件套，隔离验证批次真实进程及父收据故障恢复，不修改原安装或PATH"]
fn cli_batch_official_cache_executes_and_recovers_committed_child_without_overwriting_later_selection()
 {
    tauri::async_runtime::block_on(async {
        let root =
            PathBuf::from(std::env::var_os("AGENT_DOCK_CLI_CHANGE_ROOT").expect("需要隔离目录"));
        let source_root = PathBuf::from(
            std::env::var_os("AGENT_DOCK_CLI_CHANGE_SOURCE").expect("需要只读发行目录"),
        );
        assert!(root.is_absolute() && source_root.is_absolute());
        let old =
            CodexWindowsRelease::parse(&fs::read(root.join("official-0.161.0.json")).unwrap())
                .unwrap();
        let new =
            CodexWindowsRelease::parse(&fs::read(root.join("official-0.162.1.json")).unwrap())
                .unwrap();
        assert_eq!(old.version, "0.161.0");
        assert_eq!(new.version, "0.162.1");
        let paths = AppPaths::from_root(root.clone()).unwrap();
        let mut db = Arc::new(Database::open(&paths).unwrap());
        let runtime = CliInstallRuntime::default();
        let first = db
            .review_cli_change(Uuid::new_v4(), CliInstallIntent::Install, Some(&old))
            .unwrap();
        cache(
            &db,
            &paths,
            &first,
            &source_root.join("0.161.0-x86_64-pc-windows-msvc"),
        )
        .await;
        let installed = run(&runtime, db.clone(), &paths, &first, true).await;
        let mut batch_report_list = Vec::new();
        for mixed in [false, true] {
            // 固定清单只用于审查夹具；后续批次、文件校验、进程和选用均为正式实现。
            let id = Uuid::new_v4();
            let review = db
                .create_cli_batch(&CliBatchReviewRequest {
                    operation_id: id,
                    executable_list: if mixed {
                        vec![
                            CliExecutable::ClaudeCode,
                            CliExecutable::Codex,
                            CliExecutable::GeminiCli,
                        ]
                    } else {
                        vec![CliExecutable::Codex]
                    },
                })
                .unwrap();
            let mut child_id = Uuid::nil();
            for item in review.item_list {
                if item.item.executable == CliExecutable::Codex {
                    child_id = item.item.operation_id;
                    let child = db
                        .review_cli_change_for_batch(
                            child_id,
                            CliInstallIntent::Upgrade,
                            Some(&new),
                            Some(id),
                        )
                        .unwrap();
                    cache(
                        &db,
                        &paths,
                        &child,
                        &source_root.join("0.162.1-x86_64-pc-windows-msvc"),
                    )
                    .await;
                    db.set_cli_batch_item(id, child_id, CliBatchItemStatus::Ready, None)
                        .unwrap();
                } else {
                    db.set_cli_batch_item(
                        id,
                        item.item.operation_id,
                        CliBatchItemStatus::Unsupported,
                        Some(ErrorCode::UnsupportedVersion),
                    )
                    .unwrap();
                }
            }
            assert_ne!(child_id, Uuid::nil());
            let accepted = db.finish_cli_batch(id).unwrap();
            assert!(matches!(
                accepted.operation.status,
                OperationStatus::Accepted
            ));
            if mixed {
                // 只拦截父逐项完成提交；真实子文件、进程和选用提交必须先成功。
                db.connection.lock().unwrap().execute_batch(&format!(
                    "CREATE TRIGGER cli_batch_parent_receipt_failure BEFORE UPDATE OF cursor_json ON operations WHEN NEW.operation_id='{id}' AND json_extract(NEW.cursor_json,'$.itemList[1].status')='completed' BEGIN SELECT RAISE(ABORT,'isolated parent receipt failure'); END;"
                )).unwrap();
            }
            let batch_request = CliManagedInstallRequest {
                operation_id: id,
                expected_revision: accepted.revision,
                confirm: true,
            };
            let initial = CliBatchService::start(
                &runtime,
                db.clone(),
                paths.clone(),
                batch_request.clone(),
                false,
            )
            .unwrap();
            assert!(matches!(initial.operation.status, OperationStatus::Running));
            assert!(runtime.prepare_close().is_err());
            tokio::time::timeout(Duration::from_secs(180), async {
                while runtime.is_active() {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            })
            .await
            .unwrap();
            let applied = db.cli_batch_status(id).unwrap();
            let child = applied
                .item_list
                .iter()
                .find(|item| item.item.operation_id == child_id)
                .unwrap()
                .task
                .as_ref()
                .unwrap();
            assert!(matches!(child.operation.status, OperationStatus::Completed));
            assert_eq!(child.release, new);
            let selected = db.cli_selection().unwrap();
            assert_eq!(
                selected.selection,
                child.selection.as_ref().unwrap().selection
            );
            let query = crate::domain::cli::CliQuery {
                executable: Some(CliExecutable::Codex),
                ..Default::default()
            };
            let discovery =
                crate::application::cli_service::CliService::check_update(&db, &paths, &query)
                    .unwrap();
            assert_eq!(discovery.items[0].version.as_deref(), Some("0.162.1"));
            assert_eq!(discovery.items[0].candidate_count, 1);
            if mixed {
                assert!(matches!(
                    applied.operation.status,
                    OperationStatus::RecoveryRequired
                ));
                assert_eq!(
                    applied.item_list[1].item.status,
                    CliBatchItemStatus::Running
                );
                db.connection
                    .lock()
                    .unwrap()
                    .execute_batch("DROP TRIGGER cli_batch_parent_receipt_failure;")
                    .unwrap();
            } else {
                assert!(matches!(
                    applied.operation.status,
                    OperationStatus::Completed
                ));
            }
            // 后续真实恢复先改变选用，再核对原批次，不允许历史收据覆盖新选用。
            let restore_review =
                CliInstallService::review(&db, Uuid::new_v4(), CliInstallIntent::RestorePrevious)
                    .await
                    .unwrap();
            assert_eq!(restore_review.release, old);
            let restored = run(&runtime, db.clone(), &paths, &restore_review, false).await;
            let later_selection = db.cli_selection().unwrap();
            drop(db);
            let disk_db = Arc::new(Database::open(&paths).unwrap());
            disk_db.recover_cli_installs().unwrap();
            disk_db.recover_cli_batches().unwrap();
            let reopened = disk_db.cli_batch_status(id).unwrap();
            assert_eq!(
                reopened
                    .item_list
                    .iter()
                    .find(|item| item.item.executable == CliExecutable::Codex)
                    .unwrap()
                    .item
                    .operation_id,
                child_id
            );
            CliBatchService::start(
                &runtime,
                disk_db.clone(),
                paths.clone(),
                batch_request,
                mixed,
            )
            .unwrap();
            tokio::time::timeout(Duration::from_secs(10), async {
                while runtime.is_active() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            let final_view = disk_db.cli_batch_status(id).unwrap();
            assert!(matches!(final_view.operation.status, OperationStatus::Failed) == mixed);
            assert!(matches!(final_view.operation.status, OperationStatus::Completed) != mixed);
            assert!(
                final_view
                    .item_list
                    .iter()
                    .filter(|item| item.item.executable == CliExecutable::Codex)
                    .all(|item| item.item.status == CliBatchItemStatus::Completed)
            );
            if mixed {
                assert!(
                    final_view
                        .item_list
                        .iter()
                        .filter(|item| item.item.executable != CliExecutable::Codex)
                        .all(|item| item.item.status == CliBatchItemStatus::Unsupported)
                );
            }
            assert_eq!(disk_db.cli_selection().unwrap(), later_selection);
            let later_discovery =
                crate::application::cli_service::CliService::check_update(&disk_db, &paths, &query)
                    .unwrap();
            assert_eq!(later_discovery.items[0].version.as_deref(), Some("0.161.0"));
            assert!(
                disk_db
                    .cli_install_list(None, 50, false)
                    .unwrap()
                    .items
                    .iter()
                    .all(|item| item.operation.operation_id != child_id)
            );
            batch_report_list.push(serde_json::json!({"mixed":mixed,"review":accepted,"applied":applied,"nativeDiscovery":discovery,"restored":restored,"laterSelection":later_selection,"reopened":reopened,"final":final_view,"laterDiscovery":later_discovery}));
            db = disk_db;
        }
        runtime.prepare_close().unwrap();
        fs::write(root.join("batch-native-report.json"), serde_json::to_vec_pretty(&serde_json::json!({
            "scope":"官方固定清单和完整摘要缓存的真实批次执行；审查夹具不是公网latest、下载或Tauri证据",
            "installed":installed,"batchList":batch_report_list,"sourceInstallationModified":false,"pathModified":false
        })).unwrap()).unwrap();
    });
}

async fn cache(db: &Database, paths: &AppPaths, view: &CliManagedInstallView, source: &Path) {
    let plan = db
        .begin_cli_install(&request(view), false)
        .unwrap()
        .unwrap();
    let workspace = CliArtifactWorkspace::open(
        paths,
        plan.artifact_operation_id,
        &plan.release.artifact_list,
    )
    .unwrap();
    for artifact in &plan.release.artifact_list {
        let path = source
            .join(if artifact.kind == CliArtifactKind::Codex {
                "bin"
            } else {
                "codex-resources"
            })
            .join(artifact.kind.file_name());
        let mut input = fs::File::open(path).unwrap().take(artifact.size + 1);
        let mut writer = workspace
            .begin(artifact, plan.artifact_operation_id)
            .unwrap();
        let mut byte_array = vec![0_u8; 64 * 1024];
        loop {
            let count = input.read(&mut byte_array).unwrap();
            if count == 0 {
                break;
            }
            writer.append(&byte_array[..count]).await.unwrap();
        }
        assert_eq!(writer.received(), artifact.size);
        writer.finish().await.unwrap();
    }
    drop(workspace);
    db.recover_cli_installs().unwrap();
}

async fn run(
    runtime: &CliInstallRuntime,
    db: Arc<Database>,
    paths: &AppPaths,
    view: &CliManagedInstallView,
    resume: bool,
) -> CliManagedInstallView {
    // 与IPC一致，从blocking任务取得运行时上下文后提交到独立后台worker。
    let runtime_clone = runtime.clone();
    let database = db.clone();
    let worker_paths = paths.clone();
    let request = request(view);
    let initial = tokio::task::spawn_blocking(move || {
        CliInstallService::start(&runtime_clone, database, worker_paths, request, resume)
    })
    .await
    .unwrap()
    .unwrap();
    assert!(matches!(initial.operation.status, OperationStatus::Running));
    assert!(runtime.prepare_close().is_err());
    tokio::time::timeout(Duration::from_secs(180), async {
        while runtime.is_active() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    let completed = db.cli_install_view(view.operation.operation_id).unwrap();
    assert!(
        matches!(completed.operation.status, OperationStatus::Completed),
        "{completed:?}"
    );
    completed
}

#[test]
#[ignore = "显式使用官方完整摘要核实的0.161.0/0.162.1本机只读三件套，隔离真实后台升级及恢复，不修改原安装或PATH"]
fn cli_change_official_cached_versions_upgrade_restore_damaged_current_and_replay_history() {
    tauri::async_runtime::block_on(async {
        let root = std::path::PathBuf::from(
            std::env::var_os("AGENT_DOCK_CLI_CHANGE_ROOT").expect("需要隔离目录"),
        );
        let source_root = std::path::PathBuf::from(
            std::env::var_os("AGENT_DOCK_CLI_CHANGE_SOURCE").expect("需要只读发行目录"),
        );
        assert!(root.is_absolute() && source_root.is_absolute());
        let old =
            CodexWindowsRelease::parse(&fs::read(root.join("official-0.161.0.json")).unwrap())
                .unwrap();
        let new =
            CodexWindowsRelease::parse(&fs::read(root.join("official-0.162.1.json")).unwrap())
                .unwrap();
        assert_eq!(old.version, "0.161.0");
        assert_eq!(new.version, "0.162.1");
        let paths = AppPaths::from_root(root.clone()).unwrap();
        let db = Arc::new(Database::open(&paths).unwrap());
        let runtime = CliInstallRuntime::default();
        let first = db
            .review_cli_change(Uuid::new_v4(), CliInstallIntent::Install, Some(&old))
            .unwrap();
        cache(
            &db,
            &paths,
            &first,
            &source_root.join("0.161.0-x86_64-pc-windows-msvc"),
        )
        .await;
        let installed = run(&runtime, db.clone(), &paths, &first, true).await;
        let next = db
            .review_cli_change(Uuid::new_v4(), CliInstallIntent::Upgrade, Some(&new))
            .unwrap();
        cache(
            &db,
            &paths,
            &next,
            &source_root.join("0.162.1-x86_64-pc-windows-msvc"),
        )
        .await;
        let upgraded = run(&runtime, db.clone(), &paths, &next, true).await;
        let before = db.cli_selection().unwrap();
        assert_eq!(before.revision, 2);
        let current_id = before.selection.as_ref().unwrap().artifact_operation_id;
        let helper = paths
            .config_dir
            .join("cli/staging")
            .join(current_id.to_string())
            .join("codex-command-runner.exe");
        let parked = root.join("held-current-helper.exe");
        fs::rename(&helper, &parked).unwrap();
        let review =
            CliInstallService::review(&db, Uuid::new_v4(), CliInstallIntent::RestorePrevious)
                .await
                .unwrap();
        assert_eq!(review.release, old);
        let restored = run(&runtime, db.clone(), &paths, &review, false).await;
        let page = crate::application::cli_service::CliService::check_update(
            &db,
            &paths,
            &crate::domain::cli::CliQuery {
                executable: Some(crate::domain::cli::CliExecutable::Codex),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(page.items[0].version.as_deref(), Some("0.161.0"));
        assert_eq!(page.items[0].candidate_count, 1);
        assert!(!helper.exists());
        fs::rename(&parked, &helper).unwrap();
        let review_again =
            CliInstallService::review(&db, Uuid::new_v4(), CliInstallIntent::RestorePrevious)
                .await
                .unwrap();
        assert_eq!(review_again.release, new);
        let restored_again = run(&runtime, db.clone(), &paths, &review_again, false).await;
        let final_selection = db.cli_selection().unwrap();
        assert_eq!(final_selection.revision, 4);
        let replay = CliInstallService::start(
            &runtime,
            db.clone(),
            paths.clone(),
            request(&restored),
            false,
        )
        .unwrap();
        assert_eq!(replay.selection, restored.selection);
        assert_eq!(db.cli_selection().unwrap(), final_selection);
        runtime.prepare_close().unwrap();
        fs::write(root.join("version-change-report.json"),serde_json::to_vec_pretty(&serde_json::json!({"scope":"官方固定0.161.0/0.162.1清单完整摘要核实的缓存复用；不代表公网latest下载、沙箱功能或Tauri交互通过","installed":installed,"upgraded":upgraded,"restored":restored,"restoredAgain":restored_again,"restoredDiscovery":page,"finalSelection":final_selection,"damagedCurrentHelperRestoredWithoutDownloading":true,"historyReplayPreservesLaterSelection":true,"sourceInstallationModified":false,"pathModified":false})).unwrap()).unwrap();
    });
}
