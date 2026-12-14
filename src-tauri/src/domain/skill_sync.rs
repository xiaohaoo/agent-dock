use super::{
    CommandError, ToolId, backup::ToolRestorePointPlan, portable_snapshot::PortableSkillFile,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillSyncSelection {
    pub skill_id: Uuid,
    pub tool_id: ToolId,
    pub target_path: String,
    pub expected_skill_revision: u64,
    pub expected_binding_revision: u64,
}
impl SkillSyncSelection {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.skill_id.is_nil()
            || self.target_path != format!("skills/agent-dock-{}", self.skill_id)
            || self.expected_skill_revision > i64::MAX as u64
            || self.expected_binding_revision > i64::MAX as u64
        {
            return Err(CommandError::invalid(
                "请选择稳定 Skill 目录并重新核实资源和绑定修订",
            ));
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillSyncPreview {
    pub selection: SkillSyncSelection,
    pub source_hash: String,
    pub target_hash: String,
    pub observed_version: String,
    pub cli_revision: Option<u64>,
    pub enabled: bool,
    pub file_list: Vec<SkillSyncChange>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillSyncChange {
    pub relative_path: String,
    pub action: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillSyncExecuteRequest {
    pub operation_id: Uuid,
    pub preview: SkillSyncPreview,
    pub confirm: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillSyncRecoveryRequest {
    pub operation_id: Uuid,
    pub selection: SkillSyncSelection,
    pub rollback: bool,
    pub confirm: bool,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SkillSyncPlan {
    pub version: u32,
    pub request: SkillSyncExecuteRequest,
    pub root_path: String,
    pub observed_file_list: Vec<PortableSkillFile>,
    pub previous_file_list: Vec<PortableSkillFile>,
    pub desired_file_list: Vec<PortableSkillFile>,
    pub backup_list: Vec<SkillSyncBundle>,
    pub publication_started: bool,
    pub rollback_started: bool,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SkillSyncBundle {
    pub restore_point: ToolRestorePointPlan,
    pub source_hash: String,
    pub is_ready: bool,
}

impl SkillSyncPlan {
    pub fn validate(&self) -> Result<(), CommandError> {
        use super::portable_snapshot::{
            MAX_RESOURCE_BYTES, MAX_RESOURCE_FILE_BYTES, validate_relative_path,
        };
        self.request.preview.selection.validate()?;
        if self.version != 1
            || self.request.operation_id.get_version_num() != 4
            || self.backup_list.len() != 2
            || self.root_path.is_empty()
            || !std::path::Path::new(&self.root_path).is_absolute()
        {
            return Err(CommandError::invalid("Skills 同步计划身份无效"));
        }
        for file_list in [
            &self.observed_file_list,
            &self.previous_file_list,
            &self.desired_file_list,
        ] {
            let mut total = 0_u64;
            let mut path_set = std::collections::BTreeSet::new();
            for file in file_list {
                validate_relative_path(&file.relative_path)?;
                if !path_set.insert(file.relative_path.to_lowercase())
                    || file.size > MAX_RESOURCE_FILE_BYTES
                    || file.sha256.len() != 64
                    || !file
                        .sha256
                        .bytes()
                        .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
                {
                    return Err(CommandError::invalid("Skills 同步文件清单无效"));
                }
                total = total
                    .checked_add(file.size)
                    .ok_or_else(|| CommandError::invalid("Skills 同步总量无效"))?;
            }
            if total > MAX_RESOURCE_BYTES
                || file_list.len() > 10_000
                || file_list
                    .windows(2)
                    .any(|pair| pair[0].relative_path >= pair[1].relative_path)
            {
                return Err(CommandError::invalid("Skills 同步清单超出边界"));
            }
        }
        for (index, bundle) in self.backup_list.iter().enumerate() {
            let point = &bundle.restore_point;
            point.validate()?;
            if point.operation_id != self.request.operation_id
                || point.tool_id != self.request.preview.selection.tool_id
                || point.path_id
                    != format!(
                        "{}.skill.{}.{}",
                        self.request.preview.selection.tool_id.as_str(),
                        self.request.preview.selection.skill_id,
                        index
                    )
                || bundle.source_hash.len() != 64
                || !bundle
                    .source_hash
                    .bytes()
                    .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
                || (bundle.is_ready && point.envelope_hash.is_none())
            {
                return Err(CommandError::invalid("Skills 同步恢复点身份无效"));
            }
        }
        Ok(())
    }
}
