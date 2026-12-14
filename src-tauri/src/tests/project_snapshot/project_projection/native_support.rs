use super::*;
use crate::{
    application::skill_service::SkillService,
    domain::{credential::*, project::*, skill::*},
    platform::credential::SystemCredentialStore,
};
use tokio_util::sync::CancellationToken;

// 只跟踪本轮真实系统密钥链写入；失败清理也不触及其他账户。
pub(super) struct ScopedStore(pub(super) Mutex<Vec<CredentialRef>>);

impl CredentialStore for ScopedStore {
    fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
        SystemCredentialStore.get(reference)
    }
    fn set(&self, reference: &CredentialRef, value: &SecretValue) -> Result<(), CommandError> {
        self.0.lock().unwrap().push(reference.clone());
        SystemCredentialStore.set(reference, value)
    }
    fn delete(&self, reference: &CredentialRef) -> Result<(), CommandError> {
        SystemCredentialStore.delete(reference)
    }
}

impl Drop for ScopedStore {
    fn drop(&mut self) {
        for reference in self.0.get_mut().unwrap().iter() {
            let _ = SystemCredentialStore.delete(reference);
        }
    }
}

pub(super) fn scan(database: &Database, paths: &AppPaths) {
    SkillService::scan(
        database,
        paths,
        &SkillScanRequest {
            operation_id: Uuid::new_v4(),
            confirm: true,
        },
    )
    .unwrap();
}

pub(super) fn save_preview(
    database: &Database,
    paths: &AppPaths,
    store: &ScopedStore,
    disabled: bool,
    tool_id: ToolId,
) -> ProjectNativeApplyRequest {
    let mut snapshot = ProjectService::capture(database, &[tool_id.clone()]).unwrap();
    for resource in &mut snapshot.tool_list[0].resource_snapshot_list {
        resource.enabled = !disabled;
    }
    let saved = ProjectService::save(
        database,
        &ProjectSaveRequest {
            operation_id: Uuid::new_v4(),
            project_id: None,
            expected_revision: 0,
            name: "原生联合项目".into(),
            directory_id: format!("projects/{}", Uuid::new_v4()),
            snapshot,
            confirm: true,
        },
    )
    .unwrap();
    let application = ProjectApplyRequest {
        operation_id: Uuid::new_v4(),
        project_id: saved.project_id,
        snapshot_id: saved.snapshot_id,
        expected_project_revision: None,
        expected_current_state_hash: None,
        resolution_list: Vec::new(),
        conflict_policy: ProjectConflictPolicy::ReplaceLocal,
        confirm: true,
    };
    let preview = ProjectService::preview_native(
        database,
        paths,
        store,
        &application,
        &CancellationToken::new(),
    )
    .unwrap();
    assert!(preview.file_list.iter().all(|file| file.observed_version
        == match tool_id {
            ToolId::ClaudeCode => "2.1.220",
            ToolId::Codex => "0.162.1",
            ToolId::GeminiCli => "0.64.0",
            _ => panic!("原生联合夹具未声明此工具版本"),
        }));
    fs::write(
        paths
            .config_dir
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join(format!("preview-{}.json", application.operation_id)),
        serde_json::to_vec_pretty(&preview).unwrap(),
    )
    .unwrap();
    ProjectNativeApplyRequest {
        application,
        expected_intent_hash: preview.intent_hash,
    }
}

pub(super) fn apply(
    database: &Database,
    paths: &AppPaths,
    store: &ScopedStore,
    request: &ProjectNativeApplyRequest,
) -> Result<ProjectApplyResult, CommandError> {
    ProjectService::apply_native(database, paths, store, request, &CancellationToken::new())
}
