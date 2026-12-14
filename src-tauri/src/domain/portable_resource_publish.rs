use super::{
    CommandError, portable_preview::fingerprint,
    portable_resource_backup::PortableResourceBackupPlan,
    portable_resource_stage::PortableResourceStagePlan, portable_snapshot::*,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ResourcePublishDirection {
    Forward,
    Rollback,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PortableResourcePublishPlan {
    pub operation_id: Uuid,
    pub rollback_file_operation_id: Uuid,
    pub backup: PortableResourceBackupPlan,
    pub stage: PortableResourceStagePlan,
    pub source_directory_map: BTreeMap<Uuid, Vec<String>>,
}

impl PortableResourcePublishPlan {
    pub fn build(
        operation_id: Uuid,
        backup: PortableResourceBackupPlan,
        stage: PortableResourceStagePlan,
        source_directory_map: BTreeMap<Uuid, Vec<String>>,
    ) -> Result<Self, CommandError> {
        let plan = Self {
            operation_id,
            rollback_file_operation_id: Uuid::new_v4(),
            backup,
            stage,
            source_directory_map,
        };
        plan.validate()?;
        Ok(plan)
    }

    pub fn validate(&self) -> Result<(), CommandError> {
        self.backup.validate()?;
        self.stage.validate()?;
        let invalid = || CommandError::invalid("资源发布来源、恢复点、目录或暂存身份无效");
        let id_set = [
            self.operation_id,
            self.rollback_file_operation_id,
            self.backup.operation_id,
            self.stage.operation_id,
        ]
        .into_iter()
        .collect::<BTreeSet<_>>();
        if id_set.len() != 4
            || id_set.iter().any(|id| id.get_version_num() != 4)
            || self.backup.source_snapshot_sha256 != self.stage.source_snapshot_sha256
            || self.backup.source_metadata_sha256 != self.stage.source_metadata_sha256
            || self.backup.import_plan_sha256 != self.stage.import_plan_sha256
            || self.backup.file_list.iter().any(|file| !file.is_ready)
            || self.stage.ready_count() != self.stage.file_count()
            || self.backup.selected_skill_list
                != self
                    .stage
                    .skill_list
                    .iter()
                    .map(|skill| skill.skill_id)
                    .collect::<Vec<_>>()
            || self
                .source_directory_map
                .keys()
                .copied()
                .collect::<Vec<_>>()
                != self
                    .backup
                    .source_list
                    .iter()
                    .map(|source| source.skill_id)
                    .collect::<Vec<_>>()
        {
            return Err(invalid());
        }
        let mut directory_count = 0_usize;
        for (skill_id, directory_list) in &self.source_directory_map {
            directory_count += directory_list.len();
            if directory_count > 200_000 || directory_list.windows(2).any(|pair| pair[0] >= pair[1])
            {
                return Err(invalid());
            }
            let directory_set = directory_list
                .iter()
                .map(String::as_str)
                .collect::<BTreeSet<_>>();
            let source = self
                .backup
                .source_list
                .iter()
                .find(|source| source.skill_id == *skill_id)
                .ok_or_else(invalid)?;
            if directory_list.len() + source.file_list.len() > 20_000 {
                return Err(invalid());
            }
            for path in directory_list.iter().map(String::as_str).chain(
                source
                    .file_list
                    .iter()
                    .map(|file| file.relative_path.as_str()),
            ) {
                validate_relative_path(path)?;
                let mut prefix = path;
                while let Some((parent, _)) = prefix.rsplit_once('/') {
                    if !directory_set.contains(parent) {
                        return Err(invalid());
                    }
                    prefix = parent;
                }
            }
            if source
                .file_list
                .iter()
                .any(|file| directory_set.contains(file.relative_path.as_str()))
            {
                return Err(invalid());
            }
        }
        for skill in &self.stage.skill_list {
            let before = self.before_file_map(skill.skill_id);
            let after = self.after_file_map(skill.skill_id);
            for (path, file) in before {
                let needs_backup = after.get(path).is_none_or(|next| *next != file);
                let backup = self.backup.file_list.iter().find(|entry| {
                    entry.skill_id == skill.skill_id && entry.source.relative_path == path
                });
                if needs_backup != backup.is_some()
                    || backup.is_some_and(|entry| &entry.source != file)
                {
                    return Err(invalid());
                }
            }
            let directory_set = self.after_directory_set(skill.skill_id);
            if directory_set.len() + after.len() > 20_000 {
                return Err(invalid());
            }
            #[cfg(windows)]
            {
                // Windows 目录大小写别名不能当成两个目录；目录拼写变更须重新预览并消除冲突。
                let folded_set = directory_set
                    .iter()
                    .map(|path| path.to_lowercase())
                    .collect::<BTreeSet<_>>();
                if folded_set.len() != directory_set.len()
                    || after
                        .keys()
                        .any(|path| folded_set.contains(&path.to_lowercase()))
                {
                    return Err(invalid());
                }
            }
        }
        Ok(())
    }

    pub fn identity_sha256(&self) -> Result<String, CommandError> {
        fingerprint(self)
    }

    pub fn before_file_map(&self, skill_id: Uuid) -> BTreeMap<&str, &PortableSkillFile> {
        self.backup
            .source_list
            .iter()
            .find(|source| source.skill_id == skill_id)
            .map(|source| {
                source
                    .file_list
                    .iter()
                    .map(|file| (file.relative_path.as_str(), file))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn after_file_map(&self, skill_id: Uuid) -> BTreeMap<&str, &PortableSkillFile> {
        self.stage
            .skill_list
            .iter()
            .find(|skill| skill.skill_id == skill_id)
            .map(|skill| {
                skill
                    .file_list
                    .iter()
                    .map(|file| (file.source.relative_path.as_str(), &file.source))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn after_directory_set(&self, skill_id: Uuid) -> BTreeSet<String> {
        let after = self.after_file_map(skill_id);
        let mut directory_set = self
            .source_directory_map
            .get(&skill_id)
            .into_iter()
            .flatten()
            .filter(|path| {
                !after
                    .keys()
                    .any(|file| path.as_str() == *file || path.starts_with(&format!("{file}/")))
            })
            .cloned()
            .collect::<BTreeSet<_>>();
        for path in after.keys() {
            let mut prefix = *path;
            while let Some((parent, _)) = prefix.rsplit_once('/') {
                directory_set.insert(parent.to_owned());
                prefix = parent;
            }
        }
        directory_set
    }

    pub fn step_count(&self) -> usize {
        self.stage
            .skill_list
            .iter()
            .map(|skill| {
                let before = self.before_file_map(skill.skill_id);
                let after = self.after_file_map(skill.skill_id);
                before
                    .keys()
                    .filter(|path| !after.contains_key(**path))
                    .count()
                    + after
                        .iter()
                        .filter(|(path, file)| before.get(**path).is_none_or(|old| *old != **file))
                        .count()
            })
            .sum()
    }
}
