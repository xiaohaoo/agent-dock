use super::{
    CommandError,
    portable_import::PortableImportPlan,
    portable_preview::{PortableObjectKind, compare_snapshots, fingerprint, metadata_fingerprint},
    portable_snapshot::*,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PortableResourceStagePlan {
    pub operation_id: Uuid,
    pub source_snapshot_sha256: String,
    pub source_metadata_sha256: String,
    pub import_plan_sha256: String,
    pub credential_inventory_sha256: String,
    pub skill_list: Vec<PortableStagedSkill>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PortableStagedSkill {
    pub skill_id: Uuid,
    pub content_hash: String,
    pub file_list: Vec<PortableStagedFile>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PortableStagedFile {
    pub source: PortableSkillFile,
    pub is_ready: bool,
}

impl PortableResourceStagePlan {
    pub fn build(
        operation_id: Uuid,
        local: &PortableSnapshot,
        target: &PortableImportPlan,
        credential_inventory_sha256: String,
    ) -> Result<Self, CommandError> {
        local.validate()?;
        target.snapshot.validate()?;
        if target.plan_sha256
            != fingerprint(&(
                &target.selection_sha256,
                compare_snapshots(&target.snapshot, &target.snapshot)?,
            ))?
        {
            return Err(CommandError::invalid("最终导入计划内容与摘要不一致"));
        }
        let mut skill_list = Vec::new();
        for (kind, identity) in &target.applied_key_set {
            if *kind != PortableObjectKind::Skill {
                continue;
            }
            let skill = target
                .snapshot
                .skill_list
                .iter()
                .find(|skill| skill.id.to_string() == *identity)
                .ok_or_else(|| CommandError::invalid("所选 Skill 不在最终导入集合中"))?;
            let mut file_list = skill
                .file_list
                .iter()
                .map(|source| PortableStagedFile {
                    source: source.clone(),
                    is_ready: false,
                })
                .collect::<Vec<_>>();
            file_list
                .sort_by(|left, right| left.source.relative_path.cmp(&right.source.relative_path));
            skill_list.push(PortableStagedSkill {
                skill_id: skill.id,
                content_hash: skill.content_hash.clone(),
                file_list,
            });
        }
        skill_list.sort_by_key(|skill| skill.skill_id);
        let plan = Self {
            operation_id,
            source_snapshot_sha256: fingerprint(local)?,
            source_metadata_sha256: metadata_fingerprint(local)?,
            import_plan_sha256: target.plan_sha256.clone(),
            credential_inventory_sha256,
            skill_list,
        };
        plan.validate()?;
        Ok(plan)
    }

    pub fn request_sha256(&self) -> Result<String, CommandError> {
        fingerprint(&(
            self.operation_id,
            &self.source_snapshot_sha256,
            &self.source_metadata_sha256,
            &self.import_plan_sha256,
            &self.credential_inventory_sha256,
            self.skill_list
                .iter()
                .map(|skill| {
                    (
                        skill.skill_id,
                        &skill.content_hash,
                        skill
                            .file_list
                            .iter()
                            .map(|file| &file.source)
                            .collect::<Vec<_>>(),
                    )
                })
                .collect::<Vec<_>>(),
        ))
    }

    pub fn file_count(&self) -> usize {
        self.skill_list
            .iter()
            .map(|skill| skill.file_list.len())
            .sum()
    }

    pub fn ready_count(&self) -> usize {
        self.skill_list
            .iter()
            .flat_map(|skill| &skill.file_list)
            .filter(|file| file.is_ready)
            .count()
    }

    pub fn validate(&self) -> Result<(), CommandError> {
        let invalid = || CommandError::invalid("资源暂存计划身份、清单或预算无效");
        if self.operation_id.get_version_num() != 4
            || self.skill_list.len() > 10_000
            || self
                .skill_list
                .windows(2)
                .any(|pair| pair[0].skill_id >= pair[1].skill_id)
            || [
                &self.source_snapshot_sha256,
                &self.source_metadata_sha256,
                &self.import_plan_sha256,
                &self.credential_inventory_sha256,
            ]
            .into_iter()
            .any(|hash| !valid_hash(hash))
        {
            return Err(invalid());
        }
        let mut file_count = 0;
        let mut total_bytes = 0_u64;
        let mut storage_name_set = BTreeSet::new();
        for skill in &self.skill_list {
            let mut path_set = BTreeSet::new();
            if skill.skill_id.is_nil()
                || !valid_hash(&skill.content_hash)
                || !skill
                    .file_list
                    .iter()
                    .any(|file| file.source.relative_path == "SKILL.md")
                || skill
                    .file_list
                    .windows(2)
                    .any(|pair| pair[0].source.relative_path >= pair[1].source.relative_path)
            {
                return Err(invalid());
            }
            let descriptor_list = skill
                .file_list
                .iter()
                .map(|file| file.source.clone())
                .collect::<Vec<_>>();
            if skill_content_hash(skill.skill_id, &descriptor_list) != skill.content_hash {
                return Err(invalid());
            }
            for file in &skill.file_list {
                validate_relative_path(&file.source.relative_path)?;
                validate_relative_path(&file.source.archive_path(skill.skill_id))?;
                if !valid_hash(&file.source.sha256)
                    || file.source.size > MAX_RESOURCE_FILE_BYTES
                    || !path_set.insert(file.source.relative_path.to_lowercase())
                    || !storage_name_set.insert(file.storage_name(skill.skill_id)?)
                {
                    return Err(invalid());
                }
                file_count += 1;
                total_bytes = total_bytes
                    .checked_add(file.source.size)
                    .ok_or_else(invalid)?;
                if file_count > MAX_RESOURCE_FILES || total_bytes > MAX_RESOURCE_BYTES {
                    return Err(invalid());
                }
            }
            for path in &path_set {
                let mut prefix = path.as_str();
                while let Some((parent, _)) = prefix.rsplit_once('/') {
                    if path_set.contains(parent) {
                        return Err(invalid());
                    }
                    prefix = parent;
                }
            }
        }
        Ok(())
    }
}

impl PortableStagedFile {
    pub fn storage_name(&self, skill_id: Uuid) -> Result<String, CommandError> {
        Ok(format!(
            "{}.resource",
            fingerprint(&(skill_id, &self.source.relative_path))?
        ))
    }
}

fn valid_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}
