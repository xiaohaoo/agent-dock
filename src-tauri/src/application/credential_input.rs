use crate::{
    domain::{CommandError, credential::*, mcp::McpCredentialInputRequest},
    platform::credential::SecretValue,
};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};
use uuid::Uuid;

struct InputEntry {
    binding: InputBinding,
    expires_at: Instant,
    value: Option<SecretValue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum InputBinding {
    Provider(CredentialInputRequest),
    Mcp(McpCredentialInputRequest),
    Sync(crate::domain::sync_target::SyncCredentialInputRequest),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_cancelled_and_invalid_inputs_cannot_be_consumed() {
        let store = CredentialInputStore::default();
        let binding = CredentialInputRequest {
            provider_id: Uuid::new_v4(),
            expected_revision: 0,
            kind: CredentialKind::ApiKey,
            slot: String::new(),
        };
        let handle = store.prepare(binding.clone()).unwrap();
        store.upload(handle, b"secret").unwrap();
        let mut other = binding.clone();
        other.provider_id = Uuid::new_v4();
        assert!(store.take(handle, &other).is_err());
        store
            .input_map
            .lock()
            .unwrap()
            .get_mut(&handle)
            .unwrap()
            .expires_at = Instant::now();
        store.expire().unwrap();
        assert!(store.input_map.lock().unwrap().is_empty());
        assert!(store.take(handle, &binding).is_err());
        let handle = store.prepare(binding.clone()).unwrap();
        assert!(store.upload(handle, b"secret\n").is_err());
        assert!(store.upload(handle, b"secret").is_err());
        let handle = store.prepare(binding.clone()).unwrap();
        store.upload(handle, b"secret").unwrap();
        assert!(store.upload(handle, b"replacement").is_err());
        store.cancel(handle).unwrap();
        assert!(store.take(handle, &binding).is_err());
        for _ in 0..32 {
            store.prepare(binding.clone()).unwrap();
        }
        assert!(store.prepare(binding).is_err());
        store.clear().unwrap();
        assert!(store.input_map.lock().unwrap().is_empty());
    }
}

#[derive(Default)]
pub struct CredentialInputStore {
    input_map: Mutex<HashMap<Uuid, InputEntry>>,
}

impl CredentialInputStore {
    pub fn prepare_sync(
        &self,
        binding: crate::domain::sync_target::SyncCredentialInputRequest,
    ) -> Result<Uuid, CommandError> {
        if binding.target_id.is_nil()
            || binding.expected_revision >= i64::MAX as u64
            || !["password", "token", "secret_access_key", "session_token"]
                .contains(&binding.slot.as_str())
        {
            return Err(CommandError::invalid("同步凭据所有者、版本或槽位无效"));
        }
        let mut input_map = self
            .input_map
            .lock()
            .map_err(|_| CommandError::internal("凭据输入不可用"))?;
        input_map.retain(|_, entry| entry.expires_at > Instant::now());
        if input_map.len() >= 32 {
            return Err(CommandError::invalid("凭据输入过多，请取消其他输入后重试"));
        }
        let handle = Uuid::new_v4();
        input_map.insert(
            handle,
            InputEntry {
                binding: InputBinding::Sync(binding),
                expires_at: Instant::now() + Duration::from_secs(120),
                value: None,
            },
        );
        Ok(handle)
    }

    pub fn take_sync(
        &self,
        handle: Uuid,
        binding: &crate::domain::sync_target::SyncCredentialInputRequest,
    ) -> Result<SecretValue, CommandError> {
        let mut input_map = self
            .input_map
            .lock()
            .map_err(|_| CommandError::internal("凭据输入不可用"))?;
        input_map.retain(|_, entry| entry.expires_at > Instant::now());
        let entry = input_map
            .get(&handle)
            .ok_or_else(|| CommandError::invalid("凭据输入已过期或已消费"))?;
        if entry.binding != InputBinding::Sync(binding.clone()) {
            return Err(CommandError::invalid("凭据输入不属于此次同步目标修改"));
        }
        input_map
            .remove(&handle)
            .and_then(|entry| entry.value)
            .ok_or_else(|| CommandError::invalid("凭据输入尚未上传"))
    }

    pub fn expire(&self) -> Result<(), CommandError> {
        self.input_map
            .lock()
            .map_err(|_| CommandError::internal("凭据输入不可用"))?
            .retain(|_, entry| entry.expires_at > Instant::now());
        Ok(())
    }

    pub fn clear(&self) -> Result<(), CommandError> {
        self.input_map
            .lock()
            .map_err(|_| CommandError::internal("凭据输入不可用"))?
            .clear();
        Ok(())
    }

    pub fn prepare(&self, binding: CredentialInputRequest) -> Result<Uuid, CommandError> {
        if binding.provider_id.is_nil()
            || binding.expected_revision > i64::MAX as u64
            || !binding.slot.is_empty()
            || binding.kind == CredentialKind::CustomHeader
        {
            return Err(CommandError::invalid("凭据所有者、版本或槽位无效"));
        }
        let mut input_map = self
            .input_map
            .lock()
            .map_err(|_| CommandError::internal("凭据输入不可用"))?;
        input_map.retain(|_, entry| entry.expires_at > Instant::now());
        if input_map.len() >= 32 {
            return Err(CommandError::invalid("凭据输入过多，请取消其他输入后重试"));
        }
        let handle = Uuid::new_v4();
        input_map.insert(
            handle,
            InputEntry {
                binding: InputBinding::Provider(binding),
                expires_at: Instant::now() + Duration::from_secs(120),
                value: None,
            },
        );
        Ok(handle)
    }

    pub fn prepare_mcp(&self, binding: McpCredentialInputRequest) -> Result<Uuid, CommandError> {
        if binding.mcp_id.is_nil()
            || binding.expected_revision > i64::MAX as u64
            || binding.slot.is_empty()
            || binding.slot.len() > 80
            || binding
                .slot
                .chars()
                .any(|value| !value.is_ascii_alphanumeric() && value != '_' && value != '-')
        {
            return Err(CommandError::invalid("MCP 凭据所有者、版本或槽位无效"));
        }
        let mut input_map = self
            .input_map
            .lock()
            .map_err(|_| CommandError::internal("凭据输入不可用"))?;
        input_map.retain(|_, entry| entry.expires_at > Instant::now());
        if input_map.len() >= 32 {
            return Err(CommandError::invalid("凭据输入过多，请取消其他输入后重试"));
        }
        let handle = Uuid::new_v4();
        input_map.insert(
            handle,
            InputEntry {
                binding: InputBinding::Mcp(binding),
                expires_at: Instant::now() + Duration::from_secs(120),
                value: None,
            },
        );
        Ok(handle)
    }

    pub fn upload(&self, handle: Uuid, byte_array: &[u8]) -> Result<(), CommandError> {
        if byte_array.is_empty()
            || byte_array.len() > 16 * 1024
            || std::str::from_utf8(byte_array).is_err()
            || byte_array
                .iter()
                .any(|value| *value == 0 || *value == b'\r' || *value == b'\n')
        {
            self.cancel(handle)?;
            return Err(CommandError::invalid(
                "凭据必须为不含换行的 UTF-8 文本，最多 16 KiB",
            ));
        }
        let mut input_map = self
            .input_map
            .lock()
            .map_err(|_| CommandError::internal("凭据输入不可用"))?;
        input_map.retain(|_, entry| entry.expires_at > Instant::now());
        let entry = input_map
            .get_mut(&handle)
            .ok_or_else(|| CommandError::invalid("凭据输入已过期或已消费"))?;
        if entry.value.is_some() {
            return Err(CommandError::invalid("凭据输入只能上传一次"));
        }
        entry.value = Some(SecretValue::new(byte_array.to_vec()));
        Ok(())
    }

    pub fn take(
        &self,
        handle: Uuid,
        binding: &CredentialInputRequest,
    ) -> Result<SecretValue, CommandError> {
        let mut input_map = self
            .input_map
            .lock()
            .map_err(|_| CommandError::internal("凭据输入不可用"))?;
        input_map.retain(|_, entry| entry.expires_at > Instant::now());
        let stored_binding = input_map
            .get(&handle)
            .ok_or_else(|| CommandError::invalid("凭据输入已过期或已消费"))?
            .binding
            .clone();
        if stored_binding != InputBinding::Provider(binding.clone()) {
            return Err(CommandError::invalid("凭据输入不属于此次修改"));
        }
        let entry = input_map
            .remove(&handle)
            .ok_or_else(|| CommandError::invalid("凭据输入已过期或已消费"))?;
        entry
            .value
            .ok_or_else(|| CommandError::invalid("凭据输入尚未上传"))
    }

    pub fn take_mcp(
        &self,
        handle: Uuid,
        binding: &McpCredentialInputRequest,
    ) -> Result<SecretValue, CommandError> {
        let mut input_map = self
            .input_map
            .lock()
            .map_err(|_| CommandError::internal("凭据输入不可用"))?;
        input_map.retain(|_, entry| entry.expires_at > Instant::now());
        let stored_binding = input_map
            .get(&handle)
            .ok_or_else(|| CommandError::invalid("凭据输入已过期或已消费"))?
            .binding
            .clone();
        if stored_binding != InputBinding::Mcp(binding.clone()) {
            return Err(CommandError::invalid("凭据输入不属于此次修改"));
        }
        let entry = input_map
            .remove(&handle)
            .ok_or_else(|| CommandError::invalid("凭据输入已过期或已消费"))?;
        entry
            .value
            .ok_or_else(|| CommandError::invalid("凭据输入尚未上传"))
    }
    pub fn cancel(&self, handle: Uuid) -> Result<(), CommandError> {
        self.input_map
            .lock()
            .map_err(|_| CommandError::internal("凭据输入不可用"))?
            .remove(&handle);
        Ok(())
    }
}
