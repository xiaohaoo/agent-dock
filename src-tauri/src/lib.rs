mod application;
mod commands;
mod config;
mod domain;
mod platform;
mod repository;
mod router;
mod sync;
#[cfg(test)]
mod tests;

use application::credential_input::CredentialInputStore;
use application::routing_runtime::RoutingRuntime;
use domain::CommandError;
use platform::AppPaths;
use platform::credential::SystemCredentialStore;
use repository::Database;
use std::sync::Arc;
use tauri::Manager;

pub struct AppState {
    initialized: Result<Arc<AppContext>, CommandError>,
    pub bootstrap_paths: Result<AppPaths, CommandError>,
    task_scheduler: application::task_scheduler::TaskScheduler,
    pub credential_inputs: Arc<CredentialInputStore>,
}

pub struct AppContext {
    pub(crate) native_mcp_importer: application::mcp_native_import_service::NativeMcpImporter,
    pub(crate) cli_installs: application::cli_install_service::CliInstallRuntime,
    pub(crate) cli_release_checks: application::cli_release_service::CliReleaseRuntime,
    pub(crate) skill_directories: application::skill_install_service::SkillDirectoryRuntime,
    pub(crate) portable_imports: application::portable_execution_service::PortableImportRuntime,
    pub(crate) portable_exports: application::portable_export_service::PortableExportRuntime,
    pub(crate) portable_previews: application::portable_preview_service::PortablePreviewStore,
    pub(crate) project_preparations:
        application::project_preparation_runtime::ProjectPreparationRuntime,
    pub(crate) webdav_transport: Arc<sync::webdav::WebdavTransport>,
    pub(crate) s3_transport: Arc<sync::s3::S3Transport>,
    pub pricing_importer: application::pricing_import_service::PricingImporter,
    pub paths: AppPaths,
    pub database: Arc<Database>,
    pub credential_store: Arc<SystemCredentialStore>,
    pub routing_runtime: RoutingRuntime,
}

impl AppState {
    pub fn context(&self) -> Result<Arc<AppContext>, CommandError> {
        self.initialized.clone()
    }
    pub async fn execute<T: Send + 'static>(
        &self,
        action: impl FnOnce(Arc<AppContext>) -> Result<T, CommandError> + Send + 'static,
    ) -> Result<T, CommandError> {
        let context = self.context()?;
        self.task_scheduler.execute(move || action(context)).await
    }

    pub(crate) async fn execute_control<T: Send + 'static>(
        &self,
        action: impl FnOnce(Arc<AppContext>) -> Result<T, CommandError> + Send + 'static,
    ) -> Result<T, CommandError> {
        let context = self.context()?;
        self.task_scheduler
            .execute_control(move || action(context))
            .await
    }
}

#[tauri::command]
fn greet(name: &str) -> String {
    format!("你好，{name}！Agent Dock 已准备就绪。")
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let bootstrap_paths = AppPaths::from_current_executable();
    #[cfg(any(windows, target_os = "linux"))]
    if let Err(error) = &bootstrap_paths {
        platform::startup::show_error(&error.message);
        return;
    }
    #[cfg(target_os = "linux")]
    if let Err(error) = platform::startup::initialize_display() {
        eprintln!("Agent Dock 启动失败：{}", error.message);
        return;
    }
    let context = tauri::generate_context!();
    #[cfg(any(windows, target_os = "linux"))]
    let context = {
        let mut context = context;
        // 自动创建发生在 setup 之前；必须先关闭，避免 SDK 使用系统默认缓存。
        for window in &mut context.config_mut().app.windows {
            window.create = false;
        }
        context
    };
    let initialized = bootstrap_paths.clone().and_then(|paths| {
        let database = Arc::new(Database::open(&paths)?);
        let credential_store = Arc::new(SystemCredentialStore);
        let _unavailable_database_backups =
            application::backup_service::BackupService::recover_database_backups(
                &database, &paths,
            )?;
        application::backup_service::BackupService::recover_tool_restore_points(
            &database,
            &paths,
            credential_store.as_ref(),
        )?;
        application::credential_service::CredentialService::recover(
            &database,
            credential_store.as_ref(),
        )?;
        application::route_token_service::RouteTokenService::recover(
            &database,
            credential_store.as_ref(),
        )?;
        application::mcp_native_import_service::NativeMcpImporter::recover(
            &database,
            credential_store.as_ref(),
            None,
        )?;
        application::mcp_credential_service::McpCredentialService::recover(
            &database,
            credential_store.as_ref(),
        )?;
        application::sync_target_service::SyncTargetService::recover(
            &database,
            credential_store.as_ref(),
        )?;
        database.recover_webdav_probes()?;
        database.recover_provider_probes()?;
        database.recover_quota_refreshes()?;
        database.recover_s3_probes()?;
        database.recover_snapshot_reads()?;
        database.recover_cli_artifacts()?;
        database.recover_cli_activations()?;
        database.recover_cli_installs()?;
        database.recover_cli_batches()?;
        database.recover_remote_publications()?;
        database.recover_webdav_upload_preparations()?;
        database.recover_archive_cleanups()?;
        database.recover_remote_archive_cleanups()?;
        database.recover_incoming_cleanups()?;
        database.recover_portable_previews()?;
        database.recover_portable_exports()?;
        database.recover_session_exports()?;
        database.recover_skill_syncs()?;
        Ok(Arc::new(AppContext {
            native_mcp_importer: application::mcp_native_import_service::NativeMcpImporter::default(
            ),
            cli_installs: application::cli_install_service::CliInstallRuntime::default(),
            cli_release_checks: application::cli_release_service::CliReleaseRuntime::default(),
            skill_directories: application::skill_install_service::SkillDirectoryRuntime::default(),
            portable_imports:
                application::portable_execution_service::PortableImportRuntime::default(),
            portable_exports: application::portable_export_service::PortableExportRuntime::default(
            ),
            portable_previews: application::portable_preview_service::PortablePreviewStore::default(
            ),
            project_preparations:
                application::project_preparation_runtime::ProjectPreparationRuntime::default(),
            webdav_transport: Arc::new(sync::webdav::WebdavTransport::default()),
            s3_transport: Arc::new(sync::s3::S3Transport::default()),
            pricing_importer: application::pricing_import_service::PricingImporter::default(),
            paths,
            database: database.clone(),
            credential_store: credential_store.clone(),
            routing_runtime: RoutingRuntime::with_dependencies(database, credential_store),
        }))
    });
    let state = AppState {
        initialized,
        bootstrap_paths,
        task_scheduler: application::task_scheduler::TaskScheduler::default(),
        credential_inputs: Arc::new(CredentialInputStore::default()),
    };
    let credential_inputs = state.credential_inputs.clone();
    let run_result = tauri::Builder::default()
        .manage(state)
        .setup(move |app| {
            #[cfg(any(windows, target_os = "linux"))]
            {
                let state = app.state::<AppState>();
                let paths = state
                    .bootstrap_paths
                    .as_ref()
                    .map_err(|_| std::io::Error::other("固定数据目录尚未就绪"))?;
                let window_config = app
                    .config()
                    .app
                    .windows
                    .iter()
                    .find(|window| window.label == "main")
                    .ok_or_else(|| std::io::Error::other("缺少主窗口配置"))?;
                tauri::WebviewWindowBuilder::from_config(app, window_config)?
                    .data_directory(paths.webview_dir.clone())
                    .build()?;
            }
            if let Ok(context) = app.state::<AppState>().context() {
                let database = context.database.clone();
                let paths = context.paths.clone();
                let credential_store = context.credential_store.clone();
                let rollup_database = database.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    let _ = rollup_database.archive_expired_usage();
                    let _ = rollup_database.refresh_usage_daily_rollups();
                });
                let routing_database = context.database.clone();
                let routing_runtime = context.routing_runtime.clone();
                let routing_paths = paths.clone();
                let routing_store = credential_store.clone();
                tauri::async_runtime::spawn(async move {
                    // 恢复错误由服务持久化，前端运行状态查询负责显示。
                    let _ = application::app_service::AppService::resume_routing(
                        routing_database,
                        routing_paths,
                        routing_store,
                        &routing_runtime,
                    )
                    .await;
                });
                tauri::async_runtime::spawn(async move {
                    let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
                    loop {
                        interval.tick().await;
                        let _ =
                            application::backup_service::BackupService::automatic_once_with_store(
                                &database,
                                &paths,
                                credential_store.as_ref(),
                            );
                        let _ = database.archive_expired_usage();
                        let _ = database.refresh_usage_daily_rollups();
                    }
                });
            }
            tauri::async_runtime::spawn(async move {
                let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
                loop {
                    interval.tick().await;
                    let _ = credential_inputs.expire();
                }
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main" {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    if window
                        .state::<AppState>()
                        .context()
                        .is_ok_and(|context| context.cli_installs.is_active())
                    {
                        api.prevent_close();
                    }
                }
            }
            if window.label() == "main" && matches!(event, tauri::WindowEvent::Destroyed) {
                let _ = window.state::<AppState>().credential_inputs.clear();
            }
        })
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_deep_link::init())
        .invoke_handler(tauri::generate_handler![
            greet,
            commands::app::app_initialize,
            commands::app::app_get_paths,
            commands::app::app_prepare_close,
            commands::app::app_open_directory,
            commands::app::app_get_runtime_status,
            commands::provider::provider_list,
            commands::provider::provider_export,
            commands::provider::provider_import,
            commands::provider::provider_preset_list,
            commands::provider::provider_preset_apply,
            commands::provider::provider_preset_update_preview,
            commands::provider::provider_preset_update,
            commands::provider::provider_create,
            commands::provider::provider_update,
            commands::provider::provider_delete,
            commands::provider::provider_get,
            commands::provider::provider_reorder,
            commands::provider::provider_switch,
            commands::provider_switch::provider_direct_preview,
            commands::provider_switch::provider_direct_switch,
            commands::provider::provider_import_live,
            commands::provider::provider_test_connection,
            commands::provider::provider_protocol_probe,
            commands::provider::provider_qualification_get,
            commands::provider::provider_qualification_change,
            commands::provider::provider_protocol_probe_result,
            commands::provider::operation_status,
            commands::credential::credential_input_prepare,
            commands::credential::credential_input_upload,
            commands::credential::credential_input_cancel,
            commands::credential::credential_update,
            commands::credential::credential_status,
            commands::credential::credential_recover,
            commands::deep_link::deep_link_preview,
            commands::deep_link::deep_link_import,
            commands::tool::tool_detect,
            commands::tool::tool_pending_operations,
            commands::tool::tool_recover_pending,
            commands::tool::tool_read_config,
            commands::tool::tool_preview_config,
            commands::tool::tool_publish_config,
            commands::tool::tool_get_binding,
            commands::tool::tool_set_mode,
            commands::settings::settings_get,
            commands::settings::settings_update,
            commands::sync_target::sync_target_list,
            commands::sync_target::sync_target_probe,
            commands::sync_target::sync_target_s3_probe,
            commands::webdav_snapshot::webdav_snapshot_review,
            commands::webdav_snapshot::webdav_snapshot_download,
            commands::s3_snapshot::s3_snapshot_review,
            commands::s3_snapshot::s3_snapshot_download,
            commands::s3_upload::s3_upload_start,
            commands::sync_execution::sync_merge_review,
            commands::sync_execution::sync_execute_v2,
            commands::sync_execution::sync_execution_resume,
            commands::sync_execution::sync_execution_status,
            commands::sync_execution::sync_execution_pending,
            commands::sync_execution::sync_execution_abandon,
            commands::s3_upload::s3_upload_status,
            commands::s3_upload::s3_upload_pending,
            commands::s3_upload::s3_upload_resume,
            commands::webdav_upload::webdav_upload_start,
            commands::webdav_upload::webdav_upload_status,
            commands::webdav_upload::webdav_upload_pending,
            commands::webdav_upload::webdav_upload_resume,
            commands::sync_archive::sync_archive_list,
            commands::sync_archive::sync_archive_cleanup,
            commands::sync_archive::sync_archive_cleanup_status,
            commands::sync_archive::sync_archive_cleanup_pending,
            commands::sync_archive::sync_archive_cleanup_resume,
            commands::sync_archive::sync_archive_remote_cleanup,
            commands::sync_archive::sync_archive_remote_cleanup_resume,
            commands::sync_archive::sync_archive_remote_cleanup_status,
            commands::sync_archive::sync_archive_remote_cleanup_pending,
            commands::incoming_cleanup::sync_incoming_list,
            commands::incoming_cleanup::sync_incoming_cleanup,
            commands::incoming_cleanup::sync_incoming_cleanup_status,
            commands::incoming_cleanup::sync_incoming_cleanup_pending,
            commands::incoming_cleanup::sync_incoming_cleanup_resume,
            commands::sync_target::sync_target_save,
            commands::sync_target::sync_target_delete,
            commands::sync_target::sync_credential_input_prepare,
            commands::sync_target::sync_credential_status,
            commands::sync_target::sync_credential_update,
            commands::sync_target::sync_credential_recover,
            commands::routing::routing_get_config,
            commands::routing::routing_get_queue,
            commands::routing::routing_get_aggregation,
            commands::routing::routing_save_aggregation,
            commands::routing::routing_save_queue,
            commands::routing::routing_update_config,
            commands::routing_control::routing_start,
            commands::routing_control::routing_codex_preview,
            commands::routing_control::routing_codex_publish,
            commands::routing_control::routing_stop,
            commands::routing_control::routing_get_status,
            commands::routing::routing_switch_provider,
            commands::routing::routing_get_health,
            commands::routing_control::routing_reset_circuit,
            commands::routing::routing_get_logs,
            commands::routing::routing_get_model_aliases,
            commands::routing::routing_token_status,
            commands::routing::routing_token_prepare,
            commands::routing::routing_token_recover,
            commands::routing::routing_save_model_alias,
            commands::routing::routing_suggest_model_alias,
            commands::routing::routing_delete_model_alias,
            commands::mcp::mcp_list,
            commands::mcp::mcp_get,
            commands::mcp::mcp_snapshot_export,
            commands::mcp::mcp_snapshot_import,
            commands::mcp::mcp_native_import_preview,
            commands::mcp::mcp_codex_import_preview,
            commands::mcp::mcp_native_discover_preview,
            commands::mcp::mcp_tool_sync_preview,
            commands::mcp::mcp_tool_operation_status,
            commands::mcp::mcp_tool_sync_execute,
            commands::mcp::mcp_tool_batch_preview,
            commands::mcp::mcp_tool_batch_execute,
            commands::mcp::mcp_native_import_execute,
            commands::mcp::mcp_native_import_discard,
            commands::mcp::mcp_native_import_recover,
            commands::mcp::mcp_native_import_pending,
            commands::mcp::mcp_import,
            commands::mcp::mcp_save,
            commands::mcp::mcp_sync,
            commands::mcp::mcp_set_enabled,
            commands::mcp::mcp_set_bindings_enabled,
            commands::mcp::mcp_delete,
            commands::mcp::mcp_credential_input_prepare,
            commands::mcp::mcp_credential_update,
            commands::mcp::mcp_credential_status,
            commands::mcp::mcp_credential_recover,
            commands::prompt::prompt_list,
            commands::prompt::prompt_snapshot_export,
            commands::prompt::prompt_snapshot_import,
            commands::prompt::prompt_get,
            commands::prompt::prompt_save,
            commands::prompt::prompt_set_enabled,
            commands::prompt::prompt_set_bindings_enabled,
            commands::prompt::prompt_delete,
            commands::prompt::prompt_sync,
            commands::prompt::prompt_tool_sync_preview,
            commands::prompt::prompt_native_preview,
            commands::prompt::prompt_native_status,
            commands::prompt::prompt_operation_status,
            commands::prompt::prompt_native_import,
            commands::prompt::prompt_source_preview,
            commands::prompt::prompt_source_reimport,
            commands::prompt::prompt_tool_sync_execute,
            commands::backup::backup_list,
            commands::backup::backup_storage_usage,
            commands::backup::backup_pending_operations,
            commands::backup::backup_create,
            commands::backup::backup_cleanup,
            commands::backup::backup_cleanup_tool,
            commands::backup::backup_recovery_candidates,
            commands::backup::backup_restore,
            commands::session::session_search,
            commands::session::session_directories,
            commands::session::session_get,
            commands::session::session_messages,
            commands::session::session_outline,
            commands::session::session_message_window,
            commands::session::session_index,
            commands::session::session_index_status,
            commands::session::session_index_latest,
            commands::session::session_discover,
            commands::session::session_discover_report,
            commands::session::session_export_markdown,
            commands::session::session_export_markdown_task,
            commands::session::session_copy_markdown,
            commands::session::session_copy_event,
            commands::session::session_restore_command,
            commands::session::session_delete_preview,
            commands::session::session_delete,
            commands::session::session_delete_status,
            commands::usage::usage_summary,
            commands::usage::usage_details,
            commands::usage::usage_request_detail,
            commands::usage::usage_trend,
            commands::usage::pricing_get,
            commands::usage::pricing_update,
            commands::usage::pricing_update_status,
            commands::usage::pricing_import_preview,
            commands::usage::pricing_import_preview_status,
            commands::usage::pricing_import_status,
            commands::usage::pricing_import_cancel,
            commands::usage::pricing_import_apply,
            commands::usage::pricing_import_source,
            commands::hermes::hermes_memory_read,
            commands::hermes::hermes_memory_write,
            commands::hermes::hermes_memory_status,
            commands::skill::skill_search,
            commands::skill::skill_recovery_list,
            commands::skill::skill_update_recovery_list,
            commands::skill::skill_cleanup_list,
            commands::skill::skill_cleanup_backups,
            commands::skill::skill_recover,
            commands::skill::skill_set_enabled,
            commands::skill::skill_set_bindings_enabled,
            commands::skill::skill_scan,
            commands::skill::skill_search_remote,
            commands::skill::skill_github_directories,
            commands::skill::skill_source_resolve,
            commands::skill::skill_github_directories_cancel,
            commands::skill::skill_install,
            commands::skill::skill_update,
            commands::skill::skill_update_status,
            commands::skill::skill_update_list,
            commands::unsupported::skill_sync,
            commands::skill::skill_get,
            commands::skill::skill_native_sync_preview,
            commands::skill::skill_native_sync_execute,
            commands::skill::skill_native_sync_recover,
            commands::skill::skill_native_sync_pending,
            commands::skill::skill_native_sync_status,
            commands::skill::skill_native_sync_record,
            commands::project::project_list,
            commands::project::project_get,
            commands::project::project_capture,
            commands::project::project_snapshot_export,
            commands::project::project_snapshot_import,
            commands::project::project_save,
            commands::project::project_apply,
            commands::project::project_apply_rollback,
            commands::project::project_pending_applies,
            commands::project::project_native_preview,
            commands::project::project_native_cancel_preparation,
            commands::project::project_native_apply,
            commands::project::project_native_resume,
            commands::project::project_native_pending,
            commands::snapshot::export_snapshot,
            commands::snapshot::import_snapshot,
            commands::snapshot::portable_snapshot_preview,
            commands::snapshot::portable_snapshot_export_review,
            commands::snapshot::portable_snapshot_export_download,
            commands::snapshot::portable_snapshot_preview_page,
            commands::snapshot::portable_snapshot_preview_forget,
            commands::portable_import::portable_snapshot_import_review,
            commands::portable_import::portable_snapshot_import_execute,
            commands::portable_import::portable_snapshot_import_resume,
            commands::portable_import::portable_snapshot_import_rollback,
            commands::portable_import::portable_snapshot_import_status,
            commands::portable_import::portable_snapshot_import_pending,
            commands::unsupported::sync_preview,
            commands::unsupported::sync_execute,
            commands::unsupported::sync_status,
            commands::unsupported::task_cancel,
            commands::quota::quota_get,
            commands::quota::quota_refresh,
            commands::quota::quota_refresh_status,
            commands::quota::quota_refresh_latest,
            commands::account::account_authenticate,
            commands::account::account_refresh,
            commands::cli::cli_list,
            commands::cli::cli_check_update,
            commands::cli::cli_check_latest,
            commands::cli::cli_cancel_check,
            commands::cli::cli_install,
            commands::cli_install::cli_managed_install_review,
            commands::cli_install::cli_managed_install_start,
            commands::cli_install::cli_managed_install_resume,
            commands::cli_install::cli_managed_install_status,
            commands::cli_install::cli_managed_install_list,
            commands::cli_install::cli_managed_install_cancel,
            commands::cli_batch::cli_batch_review,
            commands::cli_batch::cli_batch_start,
            commands::cli_batch::cli_batch_status,
            commands::cli_batch::cli_batch_list,
            commands::cli_batch::cli_batch_cancel,
            commands::cli::cli_update,
            commands::wsl::wsl_discover,
            commands::wsl::wsl_preview_path
        ])
        .run(context);
    if run_result.is_err() {
        #[cfg(windows)]
        platform::startup::show_error(
            "无法启动桌面窗口。请确认程序旁 config/webview 可写且已安装 WebView2 Runtime 后重试。",
        );
        #[cfg(target_os = "linux")]
        platform::startup::show_error(
            "无法启动桌面窗口。请确认程序旁 config/webview 可写、已安装 WebKitGTK 4.1，并处于可用图形会话后重试。",
        );
        #[cfg(not(any(windows, target_os = "linux")))]
        eprintln!("Agent Dock 无法启动桌面窗口，请检查原生运行依赖和数据目录权限。");
    }
}
