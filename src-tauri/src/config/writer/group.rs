use super::super::{contract::ManagedField, reader};
use crate::{
    domain::{CommandError, ErrorCode},
    platform::{
        credential::SecretValue,
        filesystem::{self, FilePublicationState, FilePublishPlan},
        lock::{self, TargetLock},
    },
};
use std::{collections::HashSet, path::Path};
use uuid::Uuid;

/// 投影只在持有全部目标锁时借用；秘密及投影闭包不提供调试或序列化入口。
pub(crate) struct ConfigProjectionTarget<'a> {
    pub path: &'a Path,
    pub config_format: &'a str,
    pub managed_fields: &'a [ManagedField],
    pub target_lock: &'a TargetLock,
    pub expected_hash: Option<&'a str>,
    pub merge: &'a mut dyn FnMut(&[u8]) -> Result<SecretValue, CommandError>,
}

#[derive(Debug, Clone)]
pub(crate) struct ConfigProjectionGeneration {
    pub before_hash: String,
    pub after_hash: String,
}

impl ConfigProjectionGeneration {
    pub fn has_change(&self) -> bool {
        self.before_hash != self.after_hash
    }
}

#[derive(Debug)]
pub(crate) struct ConfigGroupPublishResult {
    pub file_list: Vec<ConfigProjectionGeneration>,
    pub attempt_count: u8,
    pub published_index_list: Vec<usize>,
}

/// 单个文件的 NotPublished 不代表整组未发布；调用方必须保留这些事实进入原操作恢复。
#[derive(Debug)]
pub(crate) struct ConfigGroupPublishFailure {
    pub error: CommandError,
    pub published_index_list: Vec<usize>,
    pub uncertain_index: Option<usize>,
}

impl From<CommandError> for ConfigGroupPublishFailure {
    fn from(error: CommandError) -> Self {
        Self {
            error,
            published_index_list: Vec::new(),
            uncertain_index: None,
        }
    }
}

/// 全组计划与恢复点由 checkpoint 在任何暂存之前持久化；不接收 IPC 路径或正文。
/// 每次重算都重新准备整组，已有发布或不确定结果时绝不按新内容重放。
pub(crate) fn publish_config_projection_group(
    operation_id: Uuid,
    target_list: &mut [ConfigProjectionTarget<'_>],
    mut checkpoint: impl FnMut(u8, &[ConfigProjectionGeneration]) -> Result<(), CommandError>,
    mut published: impl FnMut(usize, &str) -> Result<(), CommandError>,
) -> Result<ConfigGroupPublishResult, ConfigGroupPublishFailure> {
    if operation_id.get_version_num() != 4 || !(1..=8).contains(&target_list.len()) {
        return Err(CommandError::invalid("配置发布需要 UUID v4 和 1～8 个目标").into());
    }
    let mut identity_set = HashSet::new();
    for target in target_list.iter() {
        target.target_lock.verify_target(target.path)?;
        if !identity_set.insert(lock::normalize_target_path(target.path)?) {
            return Err(
                CommandError::new(ErrorCode::PathConflict, "多文件发布目标身份重复").into(),
            );
        }
    }
    let mut baseline_list = Vec::with_capacity(target_list.len());
    'attempt: for attempt_count in 1..=3 {
        let mut generation_list = Vec::with_capacity(target_list.len());
        let mut content_list = Vec::with_capacity(target_list.len());
        let mut total_size = 0usize;
        for (index, target) in target_list.iter_mut().enumerate() {
            target.target_lock.verify_target(target.path)?;
            let (original, before_hash) = reader::read_source(target.path)?;
            let original = SecretValue::new(original);
            let fingerprint_list = reader::read_field_fingerprints(
                target.config_format,
                original.bytes(),
                target.managed_fields,
            )?;
            if attempt_count == 1 {
                if target
                    .expected_hash
                    .is_some_and(|expected| before_hash != expected)
                {
                    return Err(CommandError::new(
                        ErrorCode::ExternalModified,
                        "多文件配置基线已变化，请重新读取",
                    )
                    .into());
                }
                baseline_list.push(fingerprint_list);
            } else if baseline_list[index] != fingerprint_list {
                return Err(
                    CommandError::conflict("多文件受管字段在发布期间变化，请重新加载").into(),
                );
            }
            let content = (target.merge)(original.bytes())?;
            total_size =
                total_size.saturating_add(original.bytes().len().max(content.bytes().len()));
            if total_size > 64 * 1024 * 1024 {
                return Err(CommandError::invalid("多文件配置总大小超过 64 MiB").into());
            }
            generation_list.push(ConfigProjectionGeneration {
                before_hash,
                after_hash: filesystem::sha256_bytes(content.bytes()),
            });
            content_list.push(content);
        }
        checkpoint(attempt_count, &generation_list)?;
        let mut plan_list = Vec::with_capacity(target_list.len());
        for (target, generation) in target_list.iter().zip(&generation_list) {
            plan_list.push(if generation.has_change() {
                Some(FilePublishPlan::new(
                    target.path,
                    Some(&generation.before_hash),
                    &generation.after_hash,
                    operation_id,
                )?)
            } else {
                None
            });
        }
        let preparation = (|| -> Result<(), CommandError> {
            for (plan, content) in plan_list.iter().zip(&content_list) {
                if let Some(plan) = plan {
                    plan.prepare(content.bytes())
                        .map_err(|failure| failure.error)?;
                }
            }
            for plan in plan_list.iter().flatten() {
                plan.verify_staged()?;
            }
            for (target, generation) in target_list.iter().zip(&generation_list) {
                target.target_lock.verify_target(target.path)?;
                if filesystem::sha256_file(target.path)? != generation.before_hash {
                    return Err(CommandError::new(
                        ErrorCode::ExternalModified,
                        "多文件配置在全部准备后变化",
                    ));
                }
            }
            Ok(())
        })();
        // 临时正文不必保留到发布阶段；恢复依赖已持久化的计划与加密恢复点。
        drop(content_list);
        if let Err(error) = preparation {
            if attempt_count < 3 && matches!(error.code, ErrorCode::ExternalModified) {
                for plan in plan_list.iter().flatten() {
                    plan.cleanup_staged()?;
                }
                continue;
            }
            return Err(error.into());
        }
        let mut published_index_list = Vec::new();
        for (index, plan) in plan_list.iter().enumerate() {
            let Some(plan) = plan else { continue };
            let publication = (|| {
                // 每个原子替换前再核对全组；仍无法消除非协作进程的最终替换竞态。
                for (file_index, (target, generation)) in
                    target_list.iter().zip(&generation_list).enumerate()
                {
                    target.target_lock.verify_target(target.path)?;
                    let expected = if published_index_list.contains(&file_index) {
                        &generation.after_hash
                    } else {
                        &generation.before_hash
                    };
                    if filesystem::sha256_file(target.path)? != *expected {
                        return Err(CommandError::new(
                            ErrorCode::ExternalModified,
                            "多文件配置在逐文件发布前变化",
                        )
                        .into());
                    }
                }
                plan.publish()
            })();
            match publication {
                Ok(hash) => {
                    published_index_list.push(index);
                    if let Err(error) = published(index, &hash) {
                        return Err(ConfigGroupPublishFailure {
                            error,
                            published_index_list,
                            uncertain_index: None,
                        });
                    }
                }
                Err(failure) => {
                    if failure.state == FilePublicationState::NotPublished
                        && published_index_list.is_empty()
                        && attempt_count < 3
                        && matches!(failure.error.code, ErrorCode::ExternalModified)
                    {
                        for plan in plan_list.iter().flatten() {
                            plan.cleanup_staged()?;
                        }
                        continue 'attempt;
                    }
                    if failure.state == FilePublicationState::Published {
                        published_index_list.push(index);
                    }
                    return Err(ConfigGroupPublishFailure {
                        error: failure.error,
                        published_index_list,
                        uncertain_index: (failure.state
                            == FilePublicationState::PublicationUncertain)
                            .then_some(index),
                    });
                }
            }
        }
        for (index, generation) in generation_list.iter().enumerate() {
            if !generation.has_change() {
                if let Err(error) = published(index, &generation.after_hash) {
                    return Err(ConfigGroupPublishFailure {
                        error,
                        published_index_list,
                        uncertain_index: None,
                    });
                }
            }
        }
        for (target, generation) in target_list.iter().zip(&generation_list) {
            let verification = (|| -> Result<(), CommandError> {
                target.target_lock.verify_target(target.path)?;
                if filesystem::sha256_file(target.path)? != generation.after_hash {
                    return Err(CommandError::new(
                        ErrorCode::ExternalModified,
                        "多文件配置提交前复核失败",
                    ));
                }
                Ok(())
            })();
            if let Err(error) = verification {
                return Err(ConfigGroupPublishFailure {
                    error,
                    published_index_list,
                    uncertain_index: None,
                });
            }
        }
        return Ok(ConfigGroupPublishResult {
            file_list: generation_list,
            attempt_count,
            published_index_list,
        });
    }
    Err(CommandError::conflict("多文件配置无法在重算预算内发布").into())
}
