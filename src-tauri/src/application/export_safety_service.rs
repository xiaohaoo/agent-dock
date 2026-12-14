use crate::{
    domain::{
        CommandError, ErrorCode, credential::CredentialRef, export_safety::ExportContentGuard,
    },
    platform::{
        credential::{CredentialStore, SecretValue},
        filesystem::sha256_bytes,
    },
    repository::Database,
};
use base64::Engine;
use serde::Serialize;
use std::sync::MutexGuard;
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

const MAX_PATTERN_BYTES: usize = 4 * 1024 * 1024;

/// 复用凭据检查会话；调用方在采集前取得凭据锁并保持到返回或终态提交。
pub(crate) struct ExportSafetyService<'a> {
    database: &'a Database,
    store: &'a dyn CredentialStore,
    reference_list: Vec<CredentialRef>,
    secret_list: Vec<SecretValue>,
    inventory_hash: String,
    pub guard: ExportContentGuard,
}
impl<'a> ExportSafetyService<'a> {
    pub fn new(
        database: &'a Database,
        store: &'a dyn CredentialStore,
        cancel: &CancellationToken,
        _credential_guard: &MutexGuard<'_, ()>,
    ) -> Result<Self, CommandError> {
        checkpoint(cancel)?;
        let inventory = database.export_credential_inventory()?;
        let inventory_hash =
            sha256_bytes(&serde_json::to_vec(&inventory).map_err(|_| unavailable())?);
        let mut secret_list = Vec::new();
        let mut pattern_list: Vec<Zeroizing<Vec<u8>>> = Vec::new();
        let mut pattern_bytes = 0;
        for reference in &inventory.reference_list {
            checkpoint(cancel)?;
            let secret = store
                .get(reference)
                .map_err(|_| keychain_unavailable())?
                .ok_or_else(keychain_unavailable)?;
            if secret.bytes().is_empty() || secret.bytes().len() > 64 * 1024 {
                return Err(keychain_unavailable());
            }
            append_secret_patterns(&mut pattern_list, &mut pattern_bytes, secret.bytes())?;
            append_pattern(
                &mut pattern_list,
                &mut pattern_bytes,
                reference.account.as_bytes(),
            )?;
            secret_list.push(secret);
        }
        let pattern_slice_list = pattern_list
            .iter()
            .map(|value| value.as_slice())
            .collect::<Vec<_>>();
        let guard = ExportContentGuard::new(&pattern_slice_list)?;
        Ok(Self {
            database,
            store,
            reference_list: inventory.reference_list,
            secret_list,
            inventory_hash,
            guard,
        })
    }

    pub fn verify(&self, cancel: &CancellationToken) -> Result<(), CommandError> {
        let next = self.database.export_credential_inventory()?;
        if self.inventory_hash
            != sha256_bytes(&serde_json::to_vec(&next).map_err(|_| unavailable())?)
        {
            return Err(changed());
        }
        self.verify_values(cancel)
    }

    /// 写入及其正文收据共用一个事务，最终核验失败时一起撤回。
    pub(crate) fn write_json<T: Serialize, R: Serialize>(
        database: &'a Database,
        store: &'a dyn CredentialStore,
        request: &T,
        write: impl FnOnce(&rusqlite::Transaction<'_>, &ExportContentGuard) -> Result<R, CommandError>,
    ) -> Result<R, CommandError> {
        let credential_guard = database
            .credential_write_lock
            .lock()
            .map_err(|_| CommandError::internal("凭据锁不可用"))?;
        let cancel = CancellationToken::new();
        let safety = Self::new(database, store, &cancel, &credential_guard)?;
        safety
            .guard
            .inspect_json(&serde_json::to_value(request).map_err(|_| unavailable())?)?;
        database.transaction(|transaction| {
            safety.verify_in_transaction(transaction, &cancel)?;
            let value = write(transaction, &safety.guard)?;
            safety
                .guard
                .inspect_json(&serde_json::to_value(&value).map_err(|_| unavailable())?)?;
            safety.verify_in_transaction(transaction, &cancel)?;
            Ok(value)
        })
    }

    pub(crate) fn verify_in_transaction(
        &self,
        transaction: &rusqlite::Transaction<'_>,
        cancel: &CancellationToken,
    ) -> Result<(), CommandError> {
        let inventory = Database::export_credential_inventory_in_transaction(transaction)?;
        if self.inventory_hash
            != sha256_bytes(&serde_json::to_vec(&inventory).map_err(|_| unavailable())?)
        {
            return Err(changed());
        }
        self.verify_values(cancel)
    }

    /// 凭据导入登记自身 pending 后，库存门禁仍阻止其他导出；这里只复核原库存值。
    pub(crate) fn verify_values(&self, cancel: &CancellationToken) -> Result<(), CommandError> {
        // 只比较内存摘要，不向审查摘要或操作记录写入密钥值的哈希。
        for (reference, previous) in self.reference_list.iter().zip(&self.secret_list) {
            checkpoint(cancel)?;
            let current = self
                .store
                .get(reference)
                .map_err(|_| keychain_unavailable())?
                .ok_or_else(keychain_unavailable)?;
            if sha256_bytes(current.bytes()) != sha256_bytes(previous.bytes()) {
                return Err(changed());
            }
        }
        checkpoint(cancel)?;
        Ok(())
    }

    pub fn json<T: Serialize>(
        database: &'a Database,
        store: &'a dyn CredentialStore,
        collect: impl FnOnce() -> Result<T, CommandError>,
    ) -> Result<T, CommandError> {
        let cancel = CancellationToken::new();
        let credential_guard = database
            .credential_write_lock
            .try_lock()
            .map_err(|_| CommandError::new(ErrorCode::LockBusy, "凭据正在变更，请稍后导出"))?;
        let safety = Self::new(database, store, &cancel, &credential_guard)?;
        let value = collect()?;
        safety
            .guard
            .inspect_json(&serde_json::to_value(&value).map_err(|_| unavailable())?)?;
        safety.verify(&cancel)?;
        Ok(value)
    }
}

pub(crate) fn append_secret_patterns(
    pattern_list: &mut Vec<Zeroizing<Vec<u8>>>,
    pattern_bytes: &mut usize,
    secret: &[u8],
) -> Result<(), CommandError> {
    append_pattern(pattern_list, pattern_bytes, secret)?;
    for encoding in [
        &base64::engine::general_purpose::STANDARD,
        &base64::engine::general_purpose::STANDARD_NO_PAD,
        &base64::engine::general_purpose::URL_SAFE,
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
    ] {
        let encoded = Zeroizing::new(encoding.encode(secret));
        append_pattern(pattern_list, pattern_bytes, encoded.as_bytes())?;
    }
    if let Ok(text) = std::str::from_utf8(secret) {
        let escaped = Zeroizing::new(serde_json::to_string(text).map_err(|_| unavailable())?);
        append_pattern(
            pattern_list,
            pattern_bytes,
            &escaped.as_bytes()[1..escaped.len() - 1],
        )?;
        for is_little_endian in [true, false] {
            let encoded = Zeroizing::new(
                text.encode_utf16()
                    .flat_map(|value| {
                        if is_little_endian {
                            value.to_le_bytes()
                        } else {
                            value.to_be_bytes()
                        }
                    })
                    .collect::<Vec<_>>(),
            );
            append_pattern(pattern_list, pattern_bytes, &encoded)?;
        }
    }
    for all_bytes in [false, true] {
        for alphabet in [b"0123456789ABCDEF", b"0123456789abcdef"] {
            let mut encoded = Zeroizing::new(Vec::new());
            for byte in secret.iter().copied() {
                if !all_bytes && (byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte)) {
                    encoded.push(byte);
                } else {
                    encoded.extend_from_slice(&[
                        b'%',
                        alphabet[(byte >> 4) as usize],
                        alphabet[(byte & 15) as usize],
                    ]);
                }
            }
            append_pattern(pattern_list, pattern_bytes, &encoded)?;
        }
    }
    Ok(())
}

fn append_pattern(
    pattern_list: &mut Vec<Zeroizing<Vec<u8>>>,
    total: &mut usize,
    bytes: &[u8],
) -> Result<(), CommandError> {
    if bytes.is_empty() {
        return Ok(());
    }
    *total = total
        .checked_add(bytes.len())
        .filter(|total| *total <= MAX_PATTERN_BYTES)
        .ok_or_else(|| CommandError::new(ErrorCode::BodyTooLarge, "内容凭据检查字节预算不足"))?;
    pattern_list.push(Zeroizing::new(bytes.to_vec()));
    Ok(())
}
fn checkpoint(cancel: &CancellationToken) -> Result<(), CommandError> {
    if cancel.is_cancelled() {
        Err(CommandError::new(ErrorCode::Cancelled, "内容检查已取消"))
    } else {
        Ok(())
    }
}
fn unavailable() -> CommandError {
    CommandError::internal("内容检查状态不可用")
}
fn keychain_unavailable() -> CommandError {
    CommandError::new(
        ErrorCode::KeychainUnavailable,
        "无法核实全部受管凭据，请检查系统密钥链后重试",
    )
}
fn changed() -> CommandError {
    CommandError::new(
        ErrorCode::ExternalModified,
        "内容检查期间内容或凭据已变化，请重试",
    )
}
