use super::{CommandError, ErrorCode, strict_json::StrictJSON};
use serde::{Deserialize, Serialize};

pub(crate) const MAX_ARTIFACT_BYTES: u64 = 384 * 1024 * 1024;
pub(crate) const MAX_RELEASE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CliArtifactKind {
    Codex,
    CommandRunner,
    SandboxSetup,
}

impl CliArtifactKind {
    pub const ALL: [Self; 3] = [Self::Codex, Self::CommandRunner, Self::SandboxSetup];
    pub fn file_name(self) -> &'static str {
        match self {
            Self::Codex => "codex.exe",
            Self::CommandRunner => "codex-command-runner.exe",
            Self::SandboxSetup => "codex-windows-sandbox-setup.exe",
        }
    }
    pub fn source_name(self) -> &'static str {
        match self {
            Self::Codex => "codex-x86_64-pc-windows-msvc.exe",
            Self::CommandRunner => "codex-command-runner-x86_64-pc-windows-msvc.exe",
            Self::SandboxSetup => "codex-windows-sandbox-setup-x86_64-pc-windows-msvc.exe",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CliArtifact {
    pub kind: CliArtifactKind,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CodexWindowsRelease {
    pub version: String,
    pub artifact_list: Vec<CliArtifact>,
}

impl CodexWindowsRelease {
    pub fn validate(&self) -> Result<(), CommandError> {
        if self.version.len() > 32
            || semver::Version::parse(&self.version)
                .ok()
                .is_none_or(|version| !version.pre.is_empty() || !version.build.is_empty())
            || self.artifact_list.len() != 3
        {
            return Err(invalid_release());
        }
        let mut total = 0_u64;
        for (kind, artifact) in CliArtifactKind::ALL.into_iter().zip(&self.artifact_list) {
            if artifact.kind != kind
                || artifact.size == 0
                || artifact.size > MAX_ARTIFACT_BYTES
                || artifact.sha256.len() != 64
                || !artifact
                    .sha256
                    .bytes()
                    .all(|value| value.is_ascii_digit() || (b'a'..=b'f').contains(&value))
            {
                return Err(invalid_release());
            }
            total += artifact.size;
        }
        if total > 512 * 1024 * 1024 {
            return Err(invalid_release());
        }
        Ok(())
    }
    pub fn source_url(&self, kind: CliArtifactKind) -> String {
        format!(
            "https://github.com/openai/codex/releases/download/rust-v{}/{}",
            self.version,
            kind.source_name()
        )
    }
    pub fn parse(bytes: &[u8]) -> Result<Self, CommandError> {
        if bytes.len() > MAX_RELEASE_BYTES {
            return Err(invalid_release());
        }
        let StrictJSON(payload) = serde_json::from_slice(bytes).map_err(|_| invalid_release())?;
        #[derive(Deserialize)]
        struct Release {
            name: String,
            tag_name: String,
            draft: bool,
            prerelease: bool,
            assets: Vec<Asset>,
        }
        #[derive(Deserialize)]
        struct Asset {
            name: String,
            size: u64,
            digest: Option<String>,
            browser_download_url: String,
        }
        let metadata: Release = serde_json::from_value(payload).map_err(|_| invalid_release())?;
        if metadata.draft
            || metadata.prerelease
            || metadata.tag_name != format!("rust-v{}", metadata.name)
        {
            return Err(invalid_release());
        }
        let mut release = Self {
            version: metadata.name,
            artifact_list: Vec::new(),
        };
        for kind in CliArtifactKind::ALL {
            let mut candidate_list = metadata
                .assets
                .iter()
                .filter(|asset| asset.name == kind.source_name());
            let candidate = candidate_list.next().ok_or_else(invalid_release)?;
            if candidate_list.next().is_some()
                || candidate.browser_download_url != release.source_url(kind)
            {
                return Err(invalid_release());
            }
            let sha256 = candidate
                .digest
                .as_deref()
                .and_then(|value| value.strip_prefix("sha256:"))
                .ok_or_else(invalid_release)?
                .to_owned();
            release.artifact_list.push(CliArtifact {
                kind,
                size: candidate.size,
                sha256,
            });
        }
        release.validate()?;
        Ok(release)
    }
}

pub(crate) fn invalid_release() -> CommandError {
    CommandError::new(
        ErrorCode::UnsupportedFormat,
        "CLI官方发行清单无效或缺少完整载荷依据",
    )
}
