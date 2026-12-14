use crate::domain::{CommandError, ErrorCode, credential::CredentialRef};
use zeroize::Zeroizing;

// 秘密不实现 Debug/Serialize，释放时清零；不能拼接到底层错误信息。
pub struct SecretValue(Zeroizing<Vec<u8>>);

impl SecretValue {
    pub fn new(byte_array: Vec<u8>) -> Self {
        Self(Zeroizing::new(byte_array))
    }
    pub fn bytes(&self) -> &[u8] {
        self.0.as_slice()
    }
    pub(crate) fn bytes_mut(&mut self) -> &mut [u8] {
        self.0.as_mut_slice()
    }
}

pub trait CredentialStore: Send + Sync {
    fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>, CommandError>;
    fn set(&self, reference: &CredentialRef, value: &SecretValue) -> Result<(), CommandError>;
    fn delete(&self, reference: &CredentialRef) -> Result<(), CommandError>;
}

pub struct SystemCredentialStore;

pub(crate) fn generate_route_token() -> Result<SecretValue, CommandError> {
    use rand::RngCore;
    let mut random_byte_array = Zeroizing::new([0_u8; 32]);
    rand::rngs::OsRng
        .try_fill_bytes(&mut *random_byte_array)
        .map_err(|_| CommandError::internal("无法取得系统随机数，未生成路由令牌"))?;
    let alphabet = b"0123456789abcdef";
    let mut encoded_byte_array = Vec::with_capacity(64);
    for byte in random_byte_array.iter() {
        encoded_byte_array.push(alphabet[(byte >> 4) as usize]);
        encoded_byte_array.push(alphabet[(byte & 15) as usize]);
    }
    Ok(SecretValue::new(encoded_byte_array))
}

fn entry(reference: &CredentialRef) -> Result<keyring::Entry, CommandError> {
    if reference.service != "agent-dock"
        || reference.account.is_empty()
        || reference.account.len() > 240
    {
        return Err(CommandError::invalid("系统密钥链引用无效"));
    }
    keyring::Entry::new(&reference.service, &reference.account).map_err(|_| unavailable())
}

fn unavailable() -> CommandError {
    CommandError::new(
        ErrorCode::KeychainUnavailable,
        "系统密钥链不可用或访问被拒绝，请解锁后重试",
    )
}

impl CredentialStore for SystemCredentialStore {
    fn get(&self, reference: &CredentialRef) -> Result<Option<SecretValue>, CommandError> {
        match entry(reference)?.get_secret() {
            Ok(byte_array) => Ok(Some(SecretValue::new(byte_array))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err(unavailable()),
        }
    }
    fn set(&self, reference: &CredentialRef, value: &SecretValue) -> Result<(), CommandError> {
        entry(reference)?
            .set_secret(value.bytes())
            .map_err(|_| unavailable())
    }
    fn delete(&self, reference: &CredentialRef) -> Result<(), CommandError> {
        match entry(reference)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(unavailable()),
        }
    }
}
