use super::{
    credential::{CredentialStore, SecretValue},
    filesystem::sha256_bytes,
};
use crate::domain::{CommandError, ErrorCode, credential::CredentialRef};
use crate::{domain::backup::BackupStorageUsage, platform::AppPaths};
use argon2::{Algorithm, Argon2, Block, Params, Version};
use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use rand::{RngCore, rngs::OsRng};
use serde::{
    Deserialize, Serialize,
    de::{self, Visitor},
};
use std::{fmt, fs, io::Cursor, path::PathBuf};
use uuid::Uuid;
use zeroize::Zeroizing;

const MAGIC: &[u8; 4] = b"ADBK";
const VERSION: u8 = 1;
const HEADER_LENGTH: usize = 66;
const SALT_LENGTH: usize = 16;
const NONCE_LENGTH: usize = 24;
const KEY_LENGTH: usize = 32;
const PASSWORD_MODE: u8 = 1;
const KEYCHAIN_MODE: u8 = 2;
const PASSWORD_WRAP_LENGTH: usize = NONCE_LENGTH + KEY_LENGTH + 16;
pub const MAX_SOURCE_SIZE: usize = 64 * 1024 * 1024;
pub const MAX_ENVELOPE_SIZE: usize = MAX_SOURCE_SIZE + 64 * 1024;

pub fn storage_usage(paths: &AppPaths) -> BackupStorageUsage {
    let mut usage = BackupStorageUsage {
        total_bytes: 0,
        file_count: 0,
        issue_count: 0,
    };
    match fs::symlink_metadata(&paths.backup_dir) {
        Ok(metadata) if metadata.is_dir() && !is_link_or_reparse_point(&metadata) => {}
        _ => {
            usage.issue_count = 1;
            return usage;
        }
    }
    let mut directory_list = vec![paths.backup_dir.clone()];
    let mut entry_count = 0_u64;
    while let Some(directory) = directory_list.pop() {
        let entry_list = match fs::read_dir(&directory) {
            Ok(value) => value,
            Err(_) => {
                usage.issue_count = usage.issue_count.saturating_add(1);
                continue;
            }
        };
        for entry in entry_list {
            entry_count = entry_count.saturating_add(1);
            if entry_count > 100_000 {
                usage.issue_count = usage.issue_count.saturating_add(1);
                return usage;
            }
            let path: PathBuf = match entry {
                Ok(value) => value.path(),
                Err(_) => {
                    usage.issue_count = usage.issue_count.saturating_add(1);
                    continue;
                }
            };
            let metadata = match fs::symlink_metadata(&path) {
                Ok(value) => value,
                Err(_) => {
                    usage.issue_count = usage.issue_count.saturating_add(1);
                    continue;
                }
            };
            if is_link_or_reparse_point(&metadata) {
                usage.issue_count = usage.issue_count.saturating_add(1);
            } else if metadata.is_dir() {
                directory_list.push(path);
            } else if metadata.is_file() {
                usage.file_count = usage.file_count.saturating_add(1);
                match usage.total_bytes.checked_add(metadata.len()) {
                    Some(total_bytes) => usage.total_bytes = total_bytes,
                    None => usage.issue_count = usage.issue_count.saturating_add(1),
                }
            } else {
                usage.issue_count = usage.issue_count.saturating_add(1);
            }
        }
    }
    usage
}

fn is_link_or_reparse_point(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        return metadata.file_attributes() & 0x400 != 0;
    }
    #[cfg(not(windows))]
    false
}

// 字段顺序即规范 CBOR 的 UTF-8 字典序；编码借用源内容，不额外复制原文件。
#[derive(Serialize)]
struct PayloadV1<'a> {
    #[serde(serialize_with = "serialize_bytes")]
    bytes: &'a [u8],
    existed: bool,
    format_version: u8,
    normalized_path: &'a str,
    source_hash: &'a str,
}

// 解码拥有正文并在释放时清零，不向 IPC 导出或实现 Debug。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DecodedPayloadV1 {
    #[serde(deserialize_with = "deserialize_bytes")]
    bytes: SecretValue,
    existed: bool,
    format_version: u8,
    normalized_path: String,
    source_hash: String,
}

pub struct RestoredFile {
    pub content: SecretValue,
    pub normalized_path: String,
    pub source_hash: String,
    pub existed: bool,
}

fn serialize_bytes<S: serde::Serializer>(value: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_bytes(value)
}

fn deserialize_bytes<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<SecretValue, D::Error> {
    struct BytesVisitor;
    impl<'de> Visitor<'de> for BytesVisitor {
        type Value = SecretValue;
        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("有界 CBOR byte string")
        }
        fn visit_byte_buf<E: de::Error>(self, byte_array: Vec<u8>) -> Result<Self::Value, E> {
            let value = SecretValue::new(byte_array);
            if value.bytes().len() > MAX_SOURCE_SIZE {
                return Err(E::custom("恢复内容超过上限"));
            }
            Ok(value)
        }
        fn visit_bytes<E: de::Error>(self, byte_array: &[u8]) -> Result<Self::Value, E> {
            self.visit_byte_buf(byte_array.to_vec())
        }
    }
    deserializer.deserialize_byte_buf(BytesVisitor)
}

fn unavailable() -> CommandError {
    CommandError::new(
        ErrorCode::BackupUnavailable,
        "加密恢复点、密钥或内容校验不可用，未执行恢复",
    )
}

fn fill_random(byte_array: &mut [u8]) -> Result<(), CommandError> {
    OsRng.try_fill_bytes(byte_array).map_err(|_| unavailable())
}

pub fn generate_data_key() -> Result<SecretValue, CommandError> {
    let mut key = SecretValue::new(vec![0; KEY_LENGTH]);
    // SecretValue 在整个失败路径上负责释放清零。
    fill_random(key.bytes_mut())?;
    Ok(key)
}

pub fn validate_keychain_ref(reference: &CredentialRef) -> Result<(), CommandError> {
    let part_list: Vec<&str> = reference.account.split('/').collect();
    if reference.service != "agent-dock"
        || part_list.len() != 3
        || part_list[0] != "backup"
        || !part_list[1..].iter().all(|part| {
            Uuid::parse_str(part)
                .is_ok_and(|id| id.get_version_num() == 4 && id.to_string() == *part)
        })
    {
        return Err(unavailable());
    }
    Ok(())
}

fn derive_key(password: &str, salt: &[u8]) -> Result<Zeroizing<[u8; KEY_LENGTH]>, CommandError> {
    if password.chars().count() < 12 {
        return Err(CommandError::invalid("恢复口令至少需要 12 个 Unicode 字符"));
    }
    let parameter = Params::new(65536, 3, 1, Some(KEY_LENGTH)).map_err(|_| unavailable())?;
    // 库的便捷方法自行分配的工作区不会整体清零，显式持有并覆盖全部 64 MiB 工作块。
    let mut memory_block_list = Zeroizing::new(vec![Block::new(); parameter.block_count()]);
    let mut key = Zeroizing::new([0u8; KEY_LENGTH]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, parameter)
        .hash_password_into_with_memory(
            password.as_bytes(),
            salt,
            key.as_mut(),
            memory_block_list.as_mut_slice(),
        )
        .map_err(|_| unavailable())?;
    Ok(key)
}

fn payload_valid(bytes: &[u8], normalized_path: &str, source_hash: &str, existed: bool) -> bool {
    let path = normalized_path.as_bytes();
    let windows_absolute = path.len() >= 3
        && path[0].is_ascii_alphabetic()
        && path[1] == b':'
        && matches!(path[2], b'\\' | b'/');
    let verbatim_windows = normalized_path.starts_with(r"\\?\")
        && path.len() >= 7
        && path[4].is_ascii_alphabetic()
        && path[5] == b':'
        && path[6] == b'\\';
    bytes.len() <= MAX_SOURCE_SIZE
        && normalized_path.len() <= 32768
        && !normalized_path.contains('\0')
        && (normalized_path.starts_with('/') || windows_absolute || verbatim_windows)
        && !normalized_path.split(['/', '\\']).any(|part| part == "..")
        && (existed || bytes.is_empty())
        && source_hash == sha256_bytes(bytes)
}

fn encode_payload(
    bytes: &[u8],
    normalized_path: &str,
    source_hash: &str,
    existed: bool,
) -> Result<Zeroizing<Vec<u8>>, CommandError> {
    if !payload_valid(bytes, normalized_path, source_hash, existed) {
        return Err(CommandError::invalid("恢复点源内容、源哈希或绝对路径无效"));
    }
    let mut plain = Zeroizing::new(Vec::new());
    ciborium::into_writer(
        &PayloadV1 {
            bytes,
            existed,
            format_version: 1,
            normalized_path,
            source_hash,
        },
        &mut *plain,
    )
    .map_err(|_| unavailable())?;
    Ok(plain)
}

fn decode_payload(plain: &[u8]) -> Result<RestoredFile, CommandError> {
    let mut reader = Cursor::new(plain);
    let payload: DecodedPayloadV1 =
        ciborium::from_reader(&mut reader).map_err(|_| unavailable())?;
    if reader.position() != plain.len() as u64
        || payload.format_version != 1
        || !payload_valid(
            payload.bytes.bytes(),
            &payload.normalized_path,
            &payload.source_hash,
            payload.existed,
        )
    {
        return Err(unavailable());
    }
    let canonical = encode_payload(
        payload.bytes.bytes(),
        &payload.normalized_path,
        &payload.source_hash,
        payload.existed,
    )
    .map_err(|_| unavailable())?;
    if canonical.as_slice() != plain {
        return Err(unavailable());
    }
    Ok(RestoredFile {
        content: payload.bytes,
        normalized_path: payload.normalized_path,
        source_hash: payload.source_hash,
        existed: payload.existed,
    })
}

fn make_header(
    mode: u8,
    wrap_length: usize,
    cipher_length: usize,
) -> Result<Vec<u8>, CommandError> {
    if wrap_length > 1024 || cipher_length > MAX_ENVELOPE_SIZE - HEADER_LENGTH - wrap_length {
        return Err(unavailable());
    }
    let mut salt = [0u8; SALT_LENGTH];
    let mut nonce = [0u8; NONCE_LENGTH];
    fill_random(&mut salt)?;
    fill_random(&mut nonce)?;
    let mut header = Vec::with_capacity(HEADER_LENGTH);
    header.extend_from_slice(MAGIC);
    header.extend_from_slice(&[VERSION, if mode == PASSWORD_MODE { 1 } else { 0 }, 1, mode]);
    for parameter in if mode == PASSWORD_MODE {
        [65536u32, 3, 1]
    } else {
        [0u32; 3]
    } {
        header.extend_from_slice(&parameter.to_be_bytes());
    }
    header.extend_from_slice(&salt);
    header.extend_from_slice(&nonce);
    header.extend_from_slice(&(wrap_length as u16).to_be_bytes());
    header.extend_from_slice(&(cipher_length as u32).to_be_bytes());
    Ok(header)
}

struct Envelope<'a> {
    header: &'a [u8],
    wrap_info: &'a [u8],
    ciphertext: &'a [u8],
}
impl<'a> Envelope<'a> {
    fn parse(envelope: &'a [u8], expected_mode: u8) -> Result<Self, CommandError> {
        if !(HEADER_LENGTH + 16..=MAX_ENVELOPE_SIZE).contains(&envelope.len())
            || &envelope[..4] != MAGIC
            || envelope[4] != VERSION
            || envelope[6] != 1
            || envelope[7] != expected_mode
            || envelope[5] != if expected_mode == PASSWORD_MODE { 1 } else { 0 }
        {
            return Err(unavailable());
        }
        let expected_parameter_list = if expected_mode == PASSWORD_MODE {
            [65536u32, 3, 1]
        } else {
            [0u32; 3]
        };
        for (index, expected) in expected_parameter_list.into_iter().enumerate() {
            if envelope[8 + 4 * index..12 + 4 * index] != expected.to_be_bytes() {
                return Err(unavailable());
            }
        }
        let wrap_length = u16::from_be_bytes([envelope[60], envelope[61]]) as usize;
        let cipher_length =
            u32::from_be_bytes(envelope[62..66].try_into().map_err(|_| unavailable())?) as usize;
        if wrap_length > 1024
            || cipher_length < 16
            || cipher_length > MAX_ENVELOPE_SIZE
            || HEADER_LENGTH + wrap_length + cipher_length != envelope.len()
            || (expected_mode == PASSWORD_MODE && wrap_length != PASSWORD_WRAP_LENGTH)
        {
            return Err(unavailable());
        }
        Ok(Self {
            header: &envelope[..HEADER_LENGTH],
            wrap_info: &envelope[HEADER_LENGTH..HEADER_LENGTH + wrap_length],
            ciphertext: &envelope[HEADER_LENGTH + wrap_length..],
        })
    }
    fn decrypt(&self, data_key: &[u8]) -> Result<RestoredFile, CommandError> {
        let cipher = XChaCha20Poly1305::new_from_slice(data_key).map_err(|_| unavailable())?;
        let mut aad = self.header.to_vec();
        aad.extend_from_slice(self.wrap_info);
        let plain = Zeroizing::new(
            cipher
                .decrypt(
                    XNonce::from_slice(&self.header[36..60]),
                    Payload {
                        msg: self.ciphertext,
                        aad: &aad,
                    },
                )
                .map_err(|_| unavailable())?,
        );
        decode_payload(&plain)
    }
}

fn seal(
    mut header: Vec<u8>,
    wrap_info: &[u8],
    data_key: &[u8],
    plain: &[u8],
) -> Result<Vec<u8>, CommandError> {
    let nonce: [u8; NONCE_LENGTH] = header[36..60].try_into().map_err(|_| unavailable())?;
    header.extend_from_slice(wrap_info);
    let cipher = XChaCha20Poly1305::new_from_slice(data_key).map_err(|_| unavailable())?;
    let ciphertext = cipher
        .encrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: plain,
                aad: &header,
            },
        )
        .map_err(|_| unavailable())?;
    header.extend_from_slice(&ciphertext);
    Ok(header)
}

pub fn encrypt_with_password(
    password: &str,
    bytes: &[u8],
    normalized_path: &str,
    source_hash: &str,
    existed: bool,
) -> Result<Vec<u8>, CommandError> {
    let plain = encode_payload(bytes, normalized_path, source_hash, existed)?;
    let header = make_header(PASSWORD_MODE, PASSWORD_WRAP_LENGTH, plain.len() + 16)?;
    let wrapping_key = derive_key(password, &header[20..36])?;
    let data_key = generate_data_key()?;
    let mut wrap_nonce = [0u8; NONCE_LENGTH];
    fill_random(&mut wrap_nonce)?;
    let mut wrap_aad = header.clone();
    wrap_aad.extend_from_slice(&wrap_nonce);
    let cipher =
        XChaCha20Poly1305::new_from_slice(wrapping_key.as_ref()).map_err(|_| unavailable())?;
    let wrapped_key = cipher
        .encrypt(
            XNonce::from_slice(&wrap_nonce),
            Payload {
                msg: data_key.bytes(),
                aad: &wrap_aad,
            },
        )
        .map_err(|_| unavailable())?;
    let mut wrap_info = wrap_nonce.to_vec();
    wrap_info.extend_from_slice(&wrapped_key);
    seal(header, &wrap_info, data_key.bytes(), &plain)
}

pub fn decrypt_with_password(
    password: &str,
    envelope: &[u8],
) -> Result<RestoredFile, CommandError> {
    let envelope = Envelope::parse(envelope, PASSWORD_MODE)?;
    let wrapping_key = derive_key(password, &envelope.header[20..36]).map_err(|_| unavailable())?;
    let mut wrap_aad = envelope.header.to_vec();
    wrap_aad.extend_from_slice(&envelope.wrap_info[..NONCE_LENGTH]);
    let cipher =
        XChaCha20Poly1305::new_from_slice(wrapping_key.as_ref()).map_err(|_| unavailable())?;
    let data_key = Zeroizing::new(
        cipher
            .decrypt(
                XNonce::from_slice(&envelope.wrap_info[..NONCE_LENGTH]),
                Payload {
                    msg: &envelope.wrap_info[NONCE_LENGTH..],
                    aad: &wrap_aad,
                },
            )
            .map_err(|_| unavailable())?,
    );
    if data_key.len() != KEY_LENGTH {
        return Err(unavailable());
    }
    envelope.decrypt(&data_key)
}

pub fn encrypt_with_keychain(
    data_key: &SecretValue,
    reference: &CredentialRef,
    bytes: &[u8],
    normalized_path: &str,
    source_hash: &str,
    existed: bool,
) -> Result<Vec<u8>, CommandError> {
    validate_keychain_ref(reference)?;
    let plain = encode_payload(bytes, normalized_path, source_hash, existed)?;
    let header = make_header(KEYCHAIN_MODE, reference.account.len(), plain.len() + 16)?;
    seal(
        header,
        reference.account.as_bytes(),
        data_key.bytes(),
        &plain,
    )
}

pub fn decrypt_with_keychain(
    store: &dyn CredentialStore,
    expected_reference: &CredentialRef,
    envelope: &[u8],
) -> Result<RestoredFile, CommandError> {
    validate_keychain_ref(expected_reference)?;
    let envelope = Envelope::parse(envelope, KEYCHAIN_MODE)?;
    if envelope.wrap_info != expected_reference.account.as_bytes() {
        return Err(unavailable());
    }
    let data_key = store
        .get(expected_reference)
        .map_err(|_| unavailable())?
        .ok_or_else(unavailable)?;
    if data_key.bytes().len() != KEY_LENGTH {
        return Err(unavailable());
    }
    envelope.decrypt(data_key.bytes())
}
