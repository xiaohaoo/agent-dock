use super::{CommandError, ErrorCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub(crate) const MAX_REMOTE_ARCHIVE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub(crate) struct WebdavEtag(String);

impl WebdavEtag {
    pub fn parse(value: &str) -> Result<Self, CommandError> {
        let opaque = value.strip_prefix("W/").unwrap_or(value);
        if value.len() > 256
            || opaque.len() < 2
            || !opaque.starts_with('"')
            || !opaque.ends_with('"')
            || !opaque.as_bytes()[1..opaque.len() - 1]
                .iter()
                .all(|ch| *ch == 0x21 || (0x23..=0x7e).contains(ch))
        {
            return Err(CommandError::new(
                ErrorCode::UnsupportedFormat,
                "WebDAV ETag 格式无效",
            ));
        }
        Ok(Self(value.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn require_strong(&self) -> Result<(), CommandError> {
        if self.0.starts_with("W/") {
            Err(CommandError::conflict(
                "WebDAV 条件写入需要强 ETag，请重新读取",
            ))
        } else {
            Ok(())
        }
    }
}

impl<'de> Deserialize<'de> for WebdavEtag {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).map_err(|error| serde::de::Error::custom(error.message))
    }
}

/// 索引只含远端提交身份与完整性信息，不能附加资源正文、设备路径或凭据。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoteIndex {
    pub format: String,
    pub revision: u64,
    pub publication_id: Uuid,
    pub snapshot_id: Uuid,
    pub manifest_sha256: String,
    pub archive_sha256: String,
    pub archive_size: u64,
    pub published_at: i64,
    pub previous_index_sha256: Option<String>,
}

impl RemoteIndex {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.format != "ADIX/1"
            || self.revision == 0
            || self.revision > i64::MAX as u64
            || self.publication_id.get_version_num() != 4
            || self.snapshot_id.get_version_num() != 4
            || !is_sha256(&self.manifest_sha256)
            || !is_sha256(&self.archive_sha256)
            || self.archive_size == 0
            || self.archive_size > MAX_REMOTE_ARCHIVE_BYTES
            || self.published_at < 0
            || (self.revision == 1) != self.previous_index_sha256.is_none()
            || self
                .previous_index_sha256
                .as_deref()
                .is_some_and(|hash| !is_sha256(hash))
        {
            return Err(CommandError::new(
                ErrorCode::UnsupportedFormat,
                "远端索引格式或完整性字段无效",
            ));
        }
        Ok(())
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, CommandError> {
        if bytes.len() > 1024 * 1024 {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "远端索引超过大小上限",
            ));
        }
        let index: Self = serde_json::from_slice(bytes)
            .map_err(|_| CommandError::new(ErrorCode::UnsupportedFormat, "远端索引 JSON 无效"))?;
        index.validate()?;
        Ok(index)
    }

    pub fn encode(&self) -> Result<Vec<u8>, CommandError> {
        self.validate()?;
        serde_json::to_vec(self).map_err(|_| CommandError::internal("远端索引编码失败"))
    }

    pub fn sha256(&self) -> Result<String, CommandError> {
        Ok(format!("{:x}", Sha256::digest(self.encode()?)))
    }
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|ch| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoteHead {
    pub index: RemoteIndex,
    pub etag: WebdavEtag,
}

impl RemoteHead {
    pub fn validate(&self) -> Result<(), CommandError> {
        self.index.validate()?;
        self.etag.require_strong()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RemotePublicationPlan {
    pub operation_id: Uuid,
    pub target_id: Uuid,
    pub target_revision: u64,
    pub base: Option<RemoteHead>,
    pub next: RemoteIndex,
}

impl RemotePublicationPlan {
    pub fn validate(&self) -> Result<(), CommandError> {
        super::validate_operation_id(self.operation_id, self.target_revision, true)?;
        if self.target_id.get_version_num() != 4
            || self.target_revision == 0
            || self.next.publication_id != self.operation_id
        {
            return Err(CommandError::invalid("远端发布计划身份无效"));
        }
        self.next.validate()?;
        if let Some(base) = &self.base {
            base.validate()?;
            if self.next.revision != base.index.revision + 1
                || self.next.previous_index_sha256.as_deref() != Some(base.index.sha256()?.as_str())
                || self.next.snapshot_id == base.index.snapshot_id
                || self.next.publication_id == base.index.publication_id
            {
                return Err(CommandError::conflict("远端发布计划与预览基线不一致"));
            }
        } else if self.next.revision != 1 || self.next.previous_index_sha256.is_some() {
            return Err(CommandError::conflict("首次远端发布不能带有旧索引"));
        }
        Ok(())
    }

    pub fn verify_archive(&self, bytes: &[u8]) -> Result<(), CommandError> {
        if bytes.len() as u64 != self.next.archive_size
            || format!("{:x}", Sha256::digest(bytes)) != self.next.archive_sha256
        {
            return Err(CommandError::conflict(
                "发布归档与已登记大小或内容哈希不一致",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PublicationStage {
    Prepared,
    UploadingArchive,
    ArchiveUploaded,
    PublishingIndex,
    IndexPublished,
    Completed,
    Cancelled,
    Conflict,
    Failed,
}

impl PublicationStage {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Cancelled | Self::Conflict | Self::Failed
        )
    }

    pub fn phase(self) -> &'static str {
        match self {
            Self::Prepared => "preparing",
            Self::UploadingArchive => "transferring",
            Self::ArchiveUploaded => "preparing",
            Self::PublishingIndex => "publishing",
            Self::IndexPublished => "committing",
            Self::Completed | Self::Cancelled => "completed",
            Self::Conflict | Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PublicationJournal {
    pub plan: RemotePublicationPlan,
    pub stage: PublicationStage,
    pub archive_etag: Option<WebdavEtag>,
    pub index_etag: Option<WebdavEtag>,
    pub archive_write_started: bool,
    pub index_write_started: bool,
    pub error_code: Option<ErrorCode>,
    #[serde(default)]
    pub local_archive_state: LocalArchiveState,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LocalArchiveState {
    #[default]
    Pending,
    Ready,
    Removed,
}

impl PublicationJournal {
    pub fn validate(&self) -> Result<(), CommandError> {
        self.plan.validate()?;
        if self.local_archive_state == LocalArchiveState::Removed && !self.stage.is_terminal() {
            return Err(CommandError::conflict("待恢复发布不能清理本地归档"));
        }
        if let Some(etag) = &self.archive_etag {
            etag.require_strong()?;
        }
        if let Some(etag) = &self.index_etag {
            etag.require_strong()?;
        }
        if matches!(
            self.stage,
            PublicationStage::ArchiveUploaded
                | PublicationStage::PublishingIndex
                | PublicationStage::IndexPublished
                | PublicationStage::Completed
        ) && self.archive_etag.is_none()
            || matches!(
                self.stage,
                PublicationStage::IndexPublished | PublicationStage::Completed
            ) && self.index_etag.is_none()
        {
            return Err(CommandError::internal("远端发布阶段缺少版本依据"));
        }
        if self.stage == PublicationStage::UploadingArchive && !self.archive_write_started
            || matches!(
                self.stage,
                PublicationStage::PublishingIndex
                    | PublicationStage::IndexPublished
                    | PublicationStage::Completed
            ) && !self.index_write_started
        {
            return Err(CommandError::internal("远端发布阶段缺少写前登记依据"));
        }
        Ok(())
    }
}
