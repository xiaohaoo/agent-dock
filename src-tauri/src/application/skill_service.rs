use crate::{
    domain::{CommandError, skill::*},
    platform::{AppPaths, skills::scan_local_skills},
    repository::Database,
};

pub struct SkillService;

impl SkillService {
    pub fn search(
        database: &Database,
        request: &SkillSearchRequest,
    ) -> Result<SkillPage, CommandError> {
        database.search_skills(request)
    }

    pub fn set_binding(
        database: &Database,
        request: &SkillBindingWriteRequest,
    ) -> Result<SkillView, CommandError> {
        request.validate()?;
        database.set_skill_binding(request)
    }
    pub fn set_bindings_enabled(
        database: &Database,
        request: &SkillSetBindingsEnabledRequest,
    ) -> Result<SkillView, CommandError> {
        if request.operation_id.get_version_num() != 4
            || request.skill_id.is_nil()
            || !request.confirm
            || request.binding_list.is_empty()
            || request.binding_list.len() > 20
        {
            return Err(CommandError::invalid("Skill 批量绑定参数无效"));
        }
        let mut key_set = std::collections::HashSet::new();
        for binding in &request.binding_list {
            if binding.expected_revision > i64::MAX as u64
                || binding.target_path.is_empty()
                || binding.target_path.len() > 200
                || binding.target_path.contains("..")
                || binding.target_path.starts_with('/')
                || binding.target_path.contains('\\')
                || binding.target_path.chars().any(char::is_control)
                || !key_set.insert((binding.tool_id.as_str(), binding.target_path.as_str()))
            {
                return Err(CommandError::invalid("Skill 批量绑定或目标路径无效"));
            }
        }
        database.set_skill_bindings_enabled(request)
    }

    pub fn scan(
        database: &Database,
        paths: &AppPaths,
        request: &SkillScanRequest,
    ) -> Result<SkillScanResult, CommandError> {
        request.validate()?;
        let report = scan_local_skills(paths)?;
        database.scan_skills(request, &report)
    }
}
