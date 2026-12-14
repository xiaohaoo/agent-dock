use super::*;
use crate::{
    application::{routing_native_service::RoutingNativeService, routing_runtime::RoutingRuntime},
    domain::routing_takeover::{
        RoutingNativePreviewRequest, RoutingNativePublishRequest, RoutingNativeSelection,
    },
};

#[test]
fn routing_native_entry_rejects_paths_versions_and_unconfirmed_or_stale_identity_without_writes() {
    let fixture = Fixture::new();
    let runtime =
        RoutingRuntime::with_dependencies(fixture.database.clone(), fixture.store.clone());
    let bytes = fs::read(&fixture.target).unwrap();
    for extra in ["filePath", "observedVersion", "target", "toolId"] {
        let mut input = serde_json::json!({"kind":"takeover","providerId":fixture.request.provider_id,"modelId":"route-model"});
        input[extra] = serde_json::json!("untrusted-input");
        assert!(serde_json::from_value::<RoutingNativePreviewRequest>(input).is_err());
    }
    tauri::async_runtime::block_on(async {
        let mut review = RoutingNativePublishRequest {
            selection: RoutingNativeSelection::Takeover {
                request: fixture.request.clone(),
                source_sha256: fixture.source_sha256.clone(),
            },
            cli_revision: None,
            confirm: false,
        };
        for failure in ["confirm", "source", "cli_revision", "operation_id"] {
            let mut invalid = review.clone();
            if failure != "confirm" {
                invalid.confirm = true;
            }
            match failure {
                "source" => {
                    if let RoutingNativeSelection::Takeover { source_sha256, .. } =
                        &mut invalid.selection
                    {
                        *source_sha256 = "bad".into();
                    }
                }
                "cli_revision" => invalid.cli_revision = Some(0),
                "operation_id" => {
                    if let RoutingNativeSelection::Takeover { request, .. } = &mut invalid.selection
                    {
                        request.operation_id = Uuid::nil();
                    }
                }
                _ => (),
            }
            let error = RoutingNativeService::publish(
                &fixture.database,
                &fixture.root.paths,
                fixture.store.as_ref(),
                &runtime,
                &invalid,
            )
            .await
            .unwrap_err();
            assert!(matches!(error.code, ErrorCode::InvalidInput));
            assert!(
                fixture
                    .database
                    .config_pending_target_paths()
                    .unwrap()
                    .is_empty()
            );
            assert!(
                fixture
                    .database
                    .active_routing_takeover()
                    .unwrap()
                    .is_none()
            );
            assert_eq!(fs::read(&fixture.target).unwrap(), bytes);
        }
        review.confirm = true;
        let mut changed = fixture.request.clone();
        fixture.publish(&[
            ToolRestorePointKind::ToolFirstWrite,
            ToolRestorePointKind::ToolTakeover,
            ToolRestorePointKind::OperationRollback,
        ]);
        fixture
            .commit(&filesystem::sha256_file(&fixture.target).unwrap())
            .unwrap();
        // 原请求可重放，修改语义参数的相同 ID 不能借已提交结果绕过审查。
        let replay = RoutingNativeService::publish(
            &fixture.database,
            &fixture.root.paths,
            fixture.store.as_ref(),
            &runtime,
            &review,
        )
        .await
        .unwrap();
        assert_eq!(replay.operation_id, fixture.request.operation_id);
        changed.model_id = "other-model".into();
        review.selection = RoutingNativeSelection::Takeover {
            request: changed,
            source_sha256: fixture.source_sha256.clone(),
        };
        assert!(matches!(
            RoutingNativeService::publish(
                &fixture.database,
                &fixture.root.paths,
                fixture.store.as_ref(),
                &runtime,
                &review
            )
            .await
            .unwrap_err()
            .code,
            ErrorCode::OperationIdConflict
        ));
    });
}

#[test]
fn routing_native_preview_rejects_invalid_provider_and_model_before_environment_resolution() {
    let fixture = Fixture::new();
    let runtime =
        RoutingRuntime::with_dependencies(fixture.database.clone(), fixture.store.clone());
    tauri::async_runtime::block_on(async {
        for (provider_id, model_id) in [
            (Uuid::nil(), "model"),
            (fixture.request.provider_id, ""),
            (fixture.request.provider_id, " model"),
            (fixture.request.provider_id, "model\n"),
        ] {
            let request = RoutingNativePreviewRequest::Takeover {
                provider_id,
                model_id: model_id.into(),
            };
            assert!(matches!(
                RoutingNativeService::preview(
                    &fixture.database,
                    &fixture.root.paths,
                    fixture.store.as_ref(),
                    &runtime,
                    &request
                )
                .await
                .unwrap_err()
                .code,
                ErrorCode::InvalidInput
            ));
            assert!(
                fixture
                    .database
                    .config_pending_target_paths()
                    .unwrap()
                    .is_empty()
            );
            assert_eq!(fs::read(&fixture.target).unwrap(), BEFORE.as_bytes());
        }
    });
}
