use super::{
    CommandError,
    credential::CredentialRef,
    portable_import::PortableImportPlan,
    portable_preview::{PortableObjectKind, fingerprint, metadata_fingerprint},
    portable_snapshot::*,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PortableResourceBackupPlan {
    pub operation_id: Uuid,
    pub source_snapshot_sha256: String,
    pub source_metadata_sha256: String,
    pub import_plan_sha256: String,
    pub selected_skill_list: Vec<Uuid>,
    pub source_list: Vec<PortableBackupSource>,
    pub file_list: Vec<PortableResourceBackupFile>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PortableBackupSource {
    pub skill_id: Uuid,
    pub content_hash: String,
    pub file_list: Vec<PortableSkillFile>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PortableResourceBackupFile {
    pub skill_id: Uuid,
    pub source: PortableSkillFile,
    pub backup_id: Uuid,
    pub keychain_ref: CredentialRef,
    pub envelope_sha256: Option<String>,
    pub envelope_size: Option<u64>,
    pub is_ready: bool,
}

impl PortableResourceBackupFile {
    pub fn path_id(&self) -> Result<String, CommandError> {
        Ok(format!(
            "skill.{}.{}",
            self.skill_id,
            fingerprint(&self.source.relative_path)?
        ))
    }
}

impl PortableResourceBackupPlan {
    pub fn build(
        operation_id: Uuid,
        local: &PortableSnapshot,
        target: &PortableImportPlan,
    ) -> Result<Self, CommandError> {
        local.validate()?;
        target.snapshot.validate()?;
        let mut selected_skill_list = target
            .applied_key_set
            .iter()
            .filter(|(kind, _)| *kind == PortableObjectKind::Skill)
            .map(|(_, id)| {
                Uuid::parse_str(id).map_err(|_| CommandError::invalid("所选 Skill 身份无效"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        selected_skill_list.sort();
        if selected_skill_list.iter().any(|id| {
            !target
                .snapshot
                .skill_list
                .iter()
                .any(|skill| skill.id == *id)
        }) {
            return Err(CommandError::invalid("所选 Skill 不在最终导入集合中"));
        }
        let mut plan = Self {
            operation_id,
            source_snapshot_sha256: fingerprint(local)?,
            source_metadata_sha256: metadata_fingerprint(local)?,
            import_plan_sha256: target.plan_sha256.clone(),
            selected_skill_list,
            source_list: Vec::new(),
            file_list: Vec::new(),
        };
        for skill in &local.skill_list {
            if !plan.selected_skill_list.contains(&skill.id) {
                continue;
            }
            plan.source_list.push(PortableBackupSource {
                skill_id: skill.id,
                content_hash: skill.content_hash.clone(),
                file_list: skill.file_list.clone(),
            });
            for source in &skill.file_list {
                if target
                    .snapshot
                    .skill_list
                    .iter()
                    .find(|item| item.id == skill.id)
                    .is_some_and(|item| item.file_list.contains(source))
                {
                    continue;
                }
                let backup_id = Uuid::new_v4();
                plan.file_list.push(PortableResourceBackupFile {
                    skill_id: skill.id,
                    source: source.clone(),
                    backup_id,
                    keychain_ref: CredentialRef {
                        service: "agent-dock".into(),
                        account: format!("backup/{backup_id}/{}", Uuid::new_v4()),
                    },
                    envelope_sha256: None,
                    envelope_size: None,
                    is_ready: false,
                });
            }
        }
        plan.source_list.sort_by_key(|source| source.skill_id);
        plan.file_list.sort_by(|left, right| {
            (left.skill_id, &left.source.relative_path)
                .cmp(&(right.skill_id, &right.source.relative_path))
        });
        plan.validate()?;
        Ok(plan)
    }

    pub fn request_sha256(&self) -> Result<String, CommandError> {
        fingerprint(&(
            &self.operation_id,
            &self.source_snapshot_sha256,
            &self.source_metadata_sha256,
            &self.import_plan_sha256,
            &self.selected_skill_list,
            self.source_list
                .iter()
                .map(|source| (source.skill_id, &source.content_hash, &source.file_list))
                .collect::<Vec<_>>(),
            self.file_list
                .iter()
                .map(|file| (file.skill_id, &file.source))
                .collect::<Vec<_>>(),
        ))
    }

    pub fn identity_sha256(&self) -> Result<String, CommandError> {
        fingerprint(&(
            self.request_sha256()?,
            self.file_list
                .iter()
                .map(|file| (file.backup_id, &file.keychain_ref))
                .collect::<Vec<_>>(),
        ))
    }

    pub fn validate(&self) -> Result<(), CommandError> {
        let invalid = || CommandError::invalid("资源恢复点计划身份、清单或状态无效");
        if self.operation_id.get_version_num() != 4
            || self.file_list.len() > MAX_RESOURCE_FILES
            || self.selected_skill_list.len() > 10_000
            || ![
                &self.source_snapshot_sha256,
                &self.source_metadata_sha256,
                &self.import_plan_sha256,
            ]
            .into_iter()
            .all(|hash| valid_hash(hash))
            || self.selected_skill_list.iter().any(Uuid::is_nil)
            || self
                .selected_skill_list
                .windows(2)
                .any(|pair| pair[0] >= pair[1])
            || self
                .source_list
                .windows(2)
                .any(|pair| pair[0].skill_id >= pair[1].skill_id)
            || self.file_list.windows(2).any(|pair| {
                (pair[0].skill_id, &pair[0].source.relative_path)
                    >= (pair[1].skill_id, &pair[1].source.relative_path)
            })
        {
            return Err(invalid());
        }
        let mut backup_id_set = BTreeSet::new();
        let mut total = 0_u64;
        for file in &self.file_list {
            validate_relative_path(&file.source.relative_path)?;
            if !self
                .source_list
                .iter()
                .any(|source| source.skill_id == file.skill_id)
                || file.backup_id.get_version_num() != 4
                || !backup_id_set.insert(file.backup_id)
                || !valid_hash(&file.source.sha256)
                || file.source.size > MAX_RESOURCE_FILE_BYTES
                || file.keychain_ref.service != "agent-dock"
                || !file
                    .keychain_ref
                    .account
                    .strip_prefix(&format!("backup/{}/", file.backup_id))
                    .is_some_and(|generation| {
                        Uuid::parse_str(generation).is_ok_and(|id| {
                            id.get_version_num() == 4 && id.to_string() == generation
                        })
                    })
                || file.envelope_sha256.is_some() != file.envelope_size.is_some()
                || file
                    .envelope_sha256
                    .as_ref()
                    .is_some_and(|hash| !valid_hash(hash))
                || file
                    .envelope_size
                    .is_some_and(|size| size < 82 || size > MAX_RESOURCE_FILE_BYTES + 65536)
                || (file.is_ready && file.envelope_sha256.is_none())
            {
                return Err(invalid());
            }
            total = total.checked_add(file.source.size).ok_or_else(invalid)?;
        }
        if total > MAX_RESOURCE_BYTES {
            return Err(invalid());
        }
        let mut source_file_count = 0_usize;
        let mut source_bytes = 0_u64;
        for source in &self.source_list {
            let file_list = &source.file_list;
            source_file_count = source_file_count
                .checked_add(file_list.len())
                .ok_or_else(invalid)?;
            if !self.selected_skill_list.contains(&source.skill_id)
                || !valid_hash(&source.content_hash)
                || !file_list
                    .iter()
                    .any(|file| file.relative_path == "SKILL.md")
                || file_list.len() > MAX_RESOURCE_FILES
                || file_list
                    .windows(2)
                    .any(|pair| pair[0].relative_path >= pair[1].relative_path)
                || skill_content_hash(source.skill_id, file_list) != source.content_hash
            {
                return Err(invalid());
            }
            for file in file_list {
                validate_relative_path(&file.relative_path)?;
                if !valid_hash(&file.sha256) || file.size > MAX_RESOURCE_FILE_BYTES {
                    return Err(invalid());
                }
                source_bytes = source_bytes.checked_add(file.size).ok_or_else(invalid)?;
            }
        }
        if source_file_count > MAX_RESOURCE_FILES || source_bytes > MAX_RESOURCE_BYTES {
            return Err(invalid());
        }
        if self.file_list.iter().any(|file| {
            !self.source_list.iter().any(|source| {
                source.skill_id == file.skill_id && source.file_list.contains(&file.source)
            })
        }) {
            return Err(invalid());
        }
        Ok(())
    }
}

fn valid_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}
