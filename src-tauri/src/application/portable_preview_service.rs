use crate::{
    application::portable_snapshot_service::PortableSnapshotService,
    domain::{
        AuthType, CommandError, ErrorCode, portable_preview::*,
        portable_snapshot::PortableSnapshot, unix_millis,
    },
    platform::AppPaths,
    repository::Database,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const CACHE_TTL: Duration = Duration::from_secs(300);
const CACHE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Default)]
pub(crate) struct PortablePreviewStore {
    inner: Arc<Mutex<BTreeMap<Uuid, CacheEntry>>>,
}

struct CacheEntry {
    cancel: CancellationToken,
    document: Option<PreviewDocument>,
    byte_size: usize,
    ready_at: Option<Instant>,
}

#[derive(Serialize)]
struct PreviewDocument {
    operation_id: Uuid,
    snapshot_id: Uuid,
    archive_sha256: String,
    manifest_sha256: String,
    local_snapshot_sha256: String,
    preview_sha256: String,
    created_at: i64,
    expires_at: i64,
    counts: PortablePreviewCounts,
    item_list: Vec<PortablePreviewItem>,
}

pub(crate) struct PreviewLease {
    store: PortablePreviewStore,
    input: PortablePreviewInput,
    cancel: CancellationToken,
    published: bool,
}

impl PortablePreviewStore {
    pub fn reserve(&self, input: PortablePreviewInput) -> Result<PreviewLease, CommandError> {
        input.validate()?;
        let mut map = self.inner.lock().map_err(|_| unavailable())?;
        purge(&mut map);
        if map.contains_key(&input.operation_id) {
            return Err(CommandError::new(
                ErrorCode::OperationIdConflict,
                "预览 ID 已存在，请读取已有结果或重新选择文件",
            ));
        }
        if map.len() >= 4
            || map
                .values()
                .filter(|entry| entry.ready_at.is_none())
                .count()
                >= 2
        {
            return Err(CommandError::new(
                ErrorCode::LockBusy,
                "快照预览缓存或运行任务已满，请先清除已完成预览",
            ));
        }
        let cancel = CancellationToken::new();
        map.insert(
            input.operation_id,
            CacheEntry {
                cancel: cancel.clone(),
                document: None,
                byte_size: 0,
                ready_at: None,
            },
        );
        Ok(PreviewLease {
            store: self.clone(),
            input,
            cancel,
            published: false,
        })
    }

    pub fn cancel_registered(&self, operation_id: Uuid) -> Result<(), CommandError> {
        if let Some(entry) = self
            .inner
            .lock()
            .map_err(|_| unavailable())?
            .get(&operation_id)
        {
            if entry.ready_at.is_none() {
                entry.cancel.cancel();
            }
        }
        Ok(())
    }

    pub fn forget(&self, operation_id: Uuid) -> Result<(), CommandError> {
        if operation_id.get_version_num() != 4 {
            return Err(CommandError::invalid("预览 ID 无效"));
        }
        let mut map = self.inner.lock().map_err(|_| unavailable())?;
        purge(&mut map);
        if map
            .get(&operation_id)
            .is_some_and(|entry| entry.ready_at.is_none())
        {
            return Err(CommandError::new(
                ErrorCode::OperationInProgress,
                "请先取消正在运行的快照预览",
            ));
        }
        map.remove(&operation_id);
        Ok(())
    }

    pub fn page(&self, query: &PortablePreviewQuery) -> Result<PortablePreviewPage, CommandError> {
        query.validate()?;
        let mut map = self.inner.lock().map_err(|_| unavailable())?;
        purge(&mut map);
        let entry = map.get(&query.operation_id).ok_or_else(expired)?;
        if entry.ready_at.is_none() {
            return Err(CommandError::new(
                ErrorCode::OperationInProgress,
                "快照预览尚未完成",
            ));
        }
        let document = entry.document.as_ref().ok_or_else(expired)?;
        let filter_hash = fingerprint(&(&document.preview_sha256, query.kind, query.state))?;
        let offset = if let Some(cursor) = &query.cursor {
            let (hash, offset) = cursor.split_once(':').ok_or_else(cursor_error)?;
            if hash != filter_hash
                || offset.is_empty()
                || !offset.bytes().all(|ch| ch.is_ascii_digit())
            {
                return Err(cursor_error());
            }
            offset.parse::<usize>().map_err(|_| cursor_error())?
        } else {
            0
        };
        let mut filtered = document.item_list.iter().filter(|item| {
            query.kind.is_none_or(|kind| item.kind == kind)
                && query.state.is_none_or(|state| item.state == state)
        });
        let count = filtered.clone().count();
        if offset > count {
            return Err(cursor_error());
        }
        let items = filtered
            .by_ref()
            .skip(offset)
            .take(query.limit as usize)
            .cloned()
            .collect::<Vec<_>>();
        let next = offset + items.len();
        let has_more = next < count;
        Ok(PortablePreviewPage {
            operation_id: document.operation_id,
            snapshot_id: document.snapshot_id,
            archive_sha256: document.archive_sha256.clone(),
            manifest_sha256: document.manifest_sha256.clone(),
            local_snapshot_sha256: document.local_snapshot_sha256.clone(),
            preview_sha256: document.preview_sha256.clone(),
            created_at: document.created_at,
            expires_at: document.expires_at,
            counts: document.counts.clone(),
            items,
            next_cursor: has_more.then(|| format!("{filter_hash}:{next}")),
            has_more,
        })
    }
}

impl PreviewLease {
    fn stage(&self, document: PreviewDocument) -> Result<(), CommandError> {
        let byte_size = serde_json::to_vec(&document)
            .map_err(|_| unavailable())?
            .len();
        let mut map = self.store.inner.lock().map_err(|_| unavailable())?;
        purge(&mut map);
        let occupied = map.values().map(|entry| entry.byte_size).sum::<usize>();
        if byte_size > CACHE_BYTES.saturating_sub(occupied) {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "快照预览详情超过内存缓存预算，请先清除其他预览",
            ));
        }
        let entry = map.get_mut(&self.input.operation_id).ok_or_else(expired)?;
        if entry.cancel.is_cancelled() {
            return Err(cancelled());
        }
        entry.document = Some(document);
        entry.byte_size = byte_size;
        Ok(())
    }

    fn publish(mut self) -> Result<PortablePreviewPage, CommandError> {
        {
            let mut map = self.store.inner.lock().map_err(|_| unavailable())?;
            let entry = map.get_mut(&self.input.operation_id).ok_or_else(expired)?;
            if entry.document.is_none() {
                return Err(unavailable());
            }
            entry.ready_at = Some(Instant::now());
        }
        self.published = true;
        self.store.page(&PortablePreviewQuery {
            operation_id: self.input.operation_id,
            cursor: None,
            limit: 50,
            kind: None,
            state: None,
        })
    }
}

impl Drop for PreviewLease {
    fn drop(&mut self) {
        if !self.published {
            if let Ok(mut map) = self.store.inner.lock() {
                map.remove(&self.input.operation_id);
            }
        }
    }
}

pub(crate) struct PortablePreviewService;
impl PortablePreviewService {
    pub fn run(
        database: &Database,
        paths: &AppPaths,
        lease: PreviewLease,
        archive: &[u8],
    ) -> Result<PortablePreviewPage, CommandError> {
        let input = lease.input.clone();
        database.portable_preview_prepare(&input)?;
        let attempted = Self::build(database, paths, &input, archive, &lease.cancel);
        let document = match attempted {
            Ok(document) => document,
            Err(mut error) => {
                if let Err(finish_error) =
                    database.portable_preview_finish(&input, None, Some(&error))
                {
                    return Err(finish_error);
                }
                error.operation_id = Some(input.operation_id);
                return Err(error);
            }
        };
        let hash = document.preview_sha256.clone();
        let local_hash = document.local_snapshot_sha256.clone();
        let counts = document.counts.clone();
        if let Err(error) = lease.stage(document) {
            database.portable_preview_finish(&input, None, Some(&error))?;
            return Err(error);
        }
        database.portable_preview_finish(&input, Some((&hash, &local_hash, &counts)), None)?;
        lease.publish()
    }

    fn build(
        database: &Database,
        paths: &AppPaths,
        input: &PortablePreviewInput,
        archive: &[u8],
        cancel: &CancellationToken,
    ) -> Result<PreviewDocument, CommandError> {
        let (manifest, incoming) =
            PortableSnapshotService::decode(archive, &input.archive_sha256, cancel)?;
        database.portable_preview_progress(input.operation_id, 1)?;
        let credentials = database.portable_preview_credentials()?;
        let credential_hash = fingerprint(&credentials)?;
        let local = PortableSnapshotService::capture(database, paths, cancel, |_, _| {})?;
        if credential_hash != fingerprint(&database.portable_preview_credentials()?)? {
            return Err(CommandError::new(
                ErrorCode::ExternalModified,
                "本机凭据槽位或待处理状态已变化，请重新预览",
            ));
        }
        database.portable_preview_progress(input.operation_id, 2)?;
        let mut item_list = compare_snapshots(&incoming.snapshot, &local.snapshot)?;
        attach_reassociations(
            &mut item_list,
            &incoming.snapshot,
            &local.snapshot,
            &credentials,
        )?;
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        let counts = PortablePreviewCounts {
            total: item_list.len() as u32,
            added: item_list
                .iter()
                .filter(|item| item.state == PortableObjectState::Added)
                .count() as u32,
            identical: item_list
                .iter()
                .filter(|item| item.state == PortableObjectState::Identical)
                .count() as u32,
            conflict: item_list
                .iter()
                .filter(|item| item.state == PortableObjectState::Conflict)
                .count() as u32,
            identity_collision: item_list
                .iter()
                .filter(|item| item.state == PortableObjectState::IdentityCollision)
                .count() as u32,
            reassociation: item_list
                .iter()
                .map(|item| item.reassociation_list.len())
                .sum::<usize>() as u32,
        };
        let local_hash = fingerprint(&local.snapshot)?;
        let preview_hash = fingerprint(&(
            &input.archive_sha256,
            &manifest.manifest_sha256,
            &local_hash,
            &credential_hash,
            &item_list,
        ))?;
        let created_at = unix_millis()?;
        Ok(PreviewDocument {
            operation_id: input.operation_id,
            snapshot_id: manifest.snapshot_id,
            archive_sha256: input.archive_sha256.clone(),
            manifest_sha256: manifest.manifest_sha256,
            local_snapshot_sha256: local_hash,
            preview_sha256: preview_hash,
            created_at,
            expires_at: created_at + 300_000,
            counts,
            item_list,
        })
    }
}

pub(super) fn attach_reassociations(
    item_list: &mut [PortablePreviewItem],
    incoming: &PortableSnapshot,
    local: &PortableSnapshot,
    inventory: &LocalCredentialInventory,
) -> Result<(), CommandError> {
    let provider_map = incoming
        .provider_list
        .iter()
        .map(|item| (item.id.to_string(), item))
        .collect::<BTreeMap<_, _>>();
    let local_provider_map = local
        .provider_list
        .iter()
        .map(|item| (item.id, item))
        .collect::<BTreeMap<_, _>>();
    let mcp_map = incoming
        .mcp_list
        .iter()
        .map(|item| (item.id.to_string(), item))
        .collect::<BTreeMap<_, _>>();
    let local_mcp_map = local
        .mcp_list
        .iter()
        .map(|item| (item.id, item))
        .collect::<BTreeMap<_, _>>();
    let tool_provider_map = incoming
        .tool_provider_binding_list
        .iter()
        .map(|item| {
            (
                format!("{}:{}", item.tool_id.as_str(), item.provider_id),
                item,
            )
        })
        .collect::<BTreeMap<_, _>>();
    let prompt_map = incoming
        .prompt_list
        .iter()
        .map(|item| (item.id.to_string(), item))
        .collect::<BTreeMap<_, _>>();
    let skill_map = incoming
        .skill_list
        .iter()
        .map(|item| (item.id.to_string(), item))
        .collect::<BTreeMap<_, _>>();
    let project_map = incoming
        .project_list
        .iter()
        .map(|item| (item.id.to_string(), item))
        .collect::<BTreeMap<_, _>>();
    let provider_slot_set = inventory
        .slot_list
        .iter()
        .filter(|slot| slot.owner_kind == "provider")
        .map(|slot| (slot.owner_id, slot.kind.as_str()))
        .collect::<BTreeSet<_>>();
    let mcp_slot_set = inventory
        .slot_list
        .iter()
        .filter(|slot| slot.owner_kind == "mcp")
        .map(|slot| (slot.owner_id, slot.kind.as_str(), slot.slot.as_str()))
        .collect::<BTreeSet<_>>();
    for record in item_list {
        match record.kind {
            PortableObjectKind::Provider => {
                let item = provider_map.get(&record.identity).ok_or_else(unavailable)?;
                if item.auth_type == AuthType::None {
                    continue;
                }
                let saved = local_provider_map.get(&item.id);
                let changed = saved
                    .map(|saved| fingerprint(&(&saved.protocol, &saved.base_url, saved.auth_type)))
                    .transpose()?
                    != Some(fingerprint(&(
                        &item.protocol,
                        &item.base_url,
                        item.auth_type,
                    ))?);
                let has_slot = match item.auth_type {
                    AuthType::ApiKey => provider_slot_set.contains(&(item.id, "api_key")),
                    AuthType::OAuth => {
                        provider_slot_set.contains(&(item.id, "oauth_access_token"))
                            || provider_slot_set.contains(&(item.id, "oauth_refresh_token"))
                    }
                    AuthType::CustomHeader => {
                        provider_slot_set.contains(&(item.id, "custom_header"))
                    }
                    AuthType::None => false,
                };
                let reason = credential_reason(
                    saved.is_none(),
                    changed,
                    inventory
                        .pending_set
                        .contains(&("provider".into(), item.id)),
                    has_slot,
                );
                record.reassociation_list.push(PortableReassociation {
                    reason,
                    slot: None,
                    tool_id: None,
                });
            }
            PortableObjectKind::Mcp => {
                let item = mcp_map.get(&record.identity).ok_or_else(unavailable)?;
                let saved = local_mcp_map.get(&item.id);
                let changed = saved
                    .map(|saved| {
                        fingerprint(&(
                            &saved.config.command,
                            &saved.config.argument_list,
                            &saved.config.url,
                        ))
                    })
                    .transpose()?
                    != Some(fingerprint(&(
                        &item.config.command,
                        &item.config.argument_list,
                        &item.config.url,
                    ))?);
                for slot in &item.config.credential_slot_list {
                    let has_slot =
                        mcp_slot_set.contains(&(item.id, slot.kind.as_str(), slot.slot.as_str()));
                    let reason = credential_reason(
                        saved.is_none(),
                        changed,
                        inventory.pending_set.contains(&("mcp".into(), item.id)),
                        has_slot,
                    );
                    record.reassociation_list.push(PortableReassociation {
                        reason,
                        slot: Some(slot.slot.clone()),
                        tool_id: None,
                    });
                }
                add_native_tools(
                    record,
                    item.binding_list.iter().map(|binding| &binding.tool_id),
                );
            }
            PortableObjectKind::Prompt => {
                let item = prompt_map.get(&record.identity).ok_or_else(unavailable)?;
                add_native_tools(
                    record,
                    item.binding_list.iter().map(|binding| &binding.tool_id),
                );
            }
            PortableObjectKind::Skill => {
                let item = skill_map.get(&record.identity).ok_or_else(unavailable)?;
                add_native_tools(
                    record,
                    item.binding_list.iter().map(|binding| &binding.tool_id),
                );
            }
            PortableObjectKind::Project => {
                let item = project_map.get(&record.identity).ok_or_else(unavailable)?;
                record.reassociation_list.push(PortableReassociation {
                    reason: ReassociationReason::ProjectDirectory,
                    slot: None,
                    tool_id: None,
                });
                add_native_tools(
                    record,
                    item.snapshot.tool_list.iter().map(|tool| &tool.tool_id),
                );
            }
            PortableObjectKind::ToolBinding => {
                let tool = incoming
                    .tool_binding_list
                    .iter()
                    .find(|tool| tool.tool_id.as_str() == record.identity)
                    .ok_or_else(unavailable)?;
                record.reassociation_list.push(PortableReassociation {
                    reason: ReassociationReason::NativeToolConfiguration,
                    slot: None,
                    tool_id: Some(tool.tool_id.clone()),
                });
            }
            PortableObjectKind::ToolProviderBinding => {
                let tool = tool_provider_map
                    .get(&record.identity)
                    .ok_or_else(unavailable)?;
                add_native_tools(record, std::iter::once(&tool.tool_id));
            }
            _ => {}
        }
    }
    Ok(())
}
fn add_native_tools<'a>(
    record: &mut PortablePreviewItem,
    tool_list: impl Iterator<Item = &'a crate::domain::ToolId>,
) {
    let mut seen_set = BTreeSet::new();
    for tool in tool_list {
        if seen_set.insert(tool.as_str()) {
            record.reassociation_list.push(PortableReassociation {
                reason: ReassociationReason::NativeToolConfiguration,
                slot: None,
                tool_id: Some(tool.clone()),
            });
        }
    }
}
fn credential_reason(
    missing: bool,
    changed: bool,
    pending: bool,
    has_slot: bool,
) -> ReassociationReason {
    if missing {
        ReassociationReason::MissingLocal
    } else if changed {
        ReassociationReason::ConnectionChanged
    } else if pending {
        ReassociationReason::Pending
    } else if !has_slot {
        ReassociationReason::MissingSlot
    } else {
        ReassociationReason::ReferenceUnverified
    }
}
fn purge(map: &mut BTreeMap<Uuid, CacheEntry>) {
    map.retain(|_, entry| {
        entry
            .ready_at
            .is_none_or(|ready| ready.elapsed() < CACHE_TTL)
    });
}
fn unavailable() -> CommandError {
    CommandError::internal("快照预览缓存或对象状态不可用，请重新选择文件")
}
fn expired() -> CommandError {
    CommandError::not_found("快照预览已过期或清除，请重新选择文件")
}
fn cancelled() -> CommandError {
    CommandError::new(ErrorCode::Cancelled, "快照预览已取消")
}
fn cursor_error() -> CommandError {
    CommandError::invalid("预览游标与当前筛选或摘要不匹配")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> PortablePreviewInput {
        PortablePreviewInput {
            operation_id: Uuid::new_v4(),
            archive_sha256: "a".repeat(64),
        }
    }

    fn query(operation_id: Uuid) -> PortablePreviewQuery {
        PortablePreviewQuery {
            operation_id,
            cursor: None,
            limit: 50,
            kind: None,
            state: None,
        }
    }

    fn document(operation_id: Uuid) -> PreviewDocument {
        PreviewDocument {
            operation_id,
            snapshot_id: Uuid::new_v4(),
            archive_sha256: "a".repeat(64),
            manifest_sha256: "b".repeat(64),
            local_snapshot_sha256: "c".repeat(64),
            preview_sha256: "d".repeat(64),
            created_at: 1,
            expires_at: 300_001,
            counts: PortablePreviewCounts {
                total: 1,
                added: 1,
                identical: 0,
                conflict: 0,
                identity_collision: 0,
                reassociation: 0,
            },
            item_list: vec![PortablePreviewItem {
                kind: PortableObjectKind::Provider,
                identity: Uuid::new_v4().to_string(),
                label: String::new(),
                state: PortableObjectState::Added,
                incoming_hash: "e".repeat(64),
                existing_hash: None,
                incoming_revision: "1".into(),
                existing_revision: None,
                collision_list: vec![],
                reassociation_list: vec![],
            }],
        }
    }

    #[test]
    fn portable_preview_staged_details_are_hidden_and_abandoned_lease_releases_cache() {
        let store = PortablePreviewStore::default();
        let input = input();
        let lease = store.reserve(input.clone()).unwrap();
        lease.stage(document(input.operation_id)).unwrap();
        assert!(matches!(
            store.page(&query(input.operation_id)).unwrap_err().code,
            ErrorCode::OperationInProgress
        ));
        assert!(matches!(
            store.forget(input.operation_id).unwrap_err().code,
            ErrorCode::OperationInProgress
        ));
        drop(lease);
        assert!(matches!(
            store.page(&query(input.operation_id)).unwrap_err().code,
            ErrorCode::NotFound
        ));
        assert!(store.reserve(input).is_ok());
    }

    #[test]
    fn portable_preview_four_ready_entries_and_expiry_release_capacity_without_waiting() {
        let store = PortablePreviewStore::default();
        let mut id_list = Vec::new();
        for _ in 0..4 {
            let input = input();
            id_list.push(input.operation_id);
            let lease = store.reserve(input.clone()).unwrap();
            lease.stage(document(input.operation_id)).unwrap();
            lease.publish().unwrap();
        }
        assert!(matches!(
            store.reserve(input()).err().unwrap().code,
            ErrorCode::LockBusy
        ));
        let operation_id = id_list[0];
        store
            .inner
            .lock()
            .unwrap()
            .get_mut(&operation_id)
            .unwrap()
            .ready_at = Some(Instant::now() - CACHE_TTL);
        assert!(matches!(
            store.page(&query(operation_id)).unwrap_err().code,
            ErrorCode::NotFound
        ));
        assert!(store.reserve(input()).is_ok());
        assert!(store.page(&query(id_list[1])).is_ok());
        assert!(matches!(
            PortablePreviewStore::default()
                .page(&query(id_list[1]))
                .unwrap_err()
                .code,
            ErrorCode::NotFound
        ));
    }

    #[test]
    fn portable_preview_exact_byte_budget_accepts_boundary_and_rejects_next_document() {
        let store = PortablePreviewStore::default();
        let first = input();
        let lease = store.reserve(first.clone()).unwrap();
        let mut large_document = document(first.operation_id);
        let overhead = serde_json::to_vec(&large_document).unwrap().len();
        large_document.item_list[0].label = "x".repeat(CACHE_BYTES - overhead);
        lease.stage(large_document).unwrap();
        lease.publish().unwrap();
        let next = input();
        let lease = store.reserve(next.clone()).unwrap();
        assert!(matches!(
            lease.stage(document(next.operation_id)).unwrap_err().code,
            ErrorCode::BodyTooLarge
        ));
        drop(lease);
        store.forget(first.operation_id).unwrap();
        let lease = store.reserve(next.clone()).unwrap();
        lease.stage(document(next.operation_id)).unwrap();
        assert_eq!(lease.publish().unwrap().counts.total, 1);
    }

    #[test]
    fn portable_preview_credential_reason_prioritizes_missing_changed_pending_and_never_claims_ready()
     {
        for (missing, changed, pending, has_slot, expected) in [
            (true, true, true, true, ReassociationReason::MissingLocal),
            (
                false,
                true,
                true,
                true,
                ReassociationReason::ConnectionChanged,
            ),
            (false, false, true, true, ReassociationReason::Pending),
            (false, false, false, false, ReassociationReason::MissingSlot),
            (
                false,
                false,
                false,
                true,
                ReassociationReason::ReferenceUnverified,
            ),
        ] {
            assert_eq!(
                serde_json::to_value(credential_reason(missing, changed, pending, has_slot))
                    .unwrap(),
                serde_json::to_value(expected).unwrap()
            );
        }
        let mut request = input();
        request.archive_sha256 = "A".repeat(64);
        assert!(request.validate().is_err());
        let mut request = query(Uuid::new_v4());
        for limit in [0, 201] {
            request.limit = limit;
            assert!(request.validate().is_err());
        }
        request.limit = 200;
        assert!(request.validate().is_ok());
    }
}
