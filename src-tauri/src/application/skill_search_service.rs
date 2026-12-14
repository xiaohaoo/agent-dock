use crate::domain::{CommandError, ErrorCode, skill::*};
use futures_util::StreamExt;
use reqwest::{StatusCode, header};
use serde::Deserialize;
use std::time::Duration;

const GITHUB_SEARCH_URL: &str = "https://api.github.com/search/repositories";
const SKILLS_SH_SEARCH_URL: &str = "https://skills.sh/api/search";
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Deserialize)]
struct GithubSearchResponse {
    total_count: u64,
    incomplete_results: bool,
    items: Vec<GithubRepository>,
}

#[derive(Debug, Deserialize)]
struct GithubRepository {
    id: u64,
    full_name: String,
    html_url: String,
    default_branch: String,
    description: Option<String>,
    stargazers_count: u64,
    updated_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SkillsShSearchResponse {
    skills: Vec<SkillsShSkill>,
    count: u64,
}

#[derive(Debug, Deserialize)]
struct SkillsShSkill {
    id: String,
    source: String,
    #[serde(rename = "skillId")]
    skill_id: String,
    name: String,
    installs: u64,
}

pub struct SkillSearchService;

impl SkillSearchService {
    pub async fn search(
        request: SkillRemoteSearchRequest,
    ) -> Result<SkillRemoteSearchResult, CommandError> {
        request.validate()?;
        match request.source {
            SkillSearchSource::Github => Self::search_github(request).await,
            SkillSearchSource::SkillsSh => Self::search_skills_sh(request).await,
        }
    }

    async fn search_github(
        request: SkillRemoteSearchRequest,
    ) -> Result<SkillRemoteSearchResult, CommandError> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|_| CommandError::internal("无法初始化 GitHub 搜索"))?;
        let response = client
            .get(GITHUB_SEARCH_URL)
            .header(header::ACCEPT, "application/vnd.github+json")
            .header(header::USER_AGENT, "Agent-Dock/0.1")
            .query(&[
                ("q", request.query.trim()),
                ("page", request.page.to_string().as_str()),
                ("per_page", request.per_page.to_string().as_str()),
            ])
            .send()
            .await
            .map_err(|error| {
                CommandError::new(
                    if error.is_timeout() {
                        ErrorCode::UpstreamTimeout
                    } else {
                        ErrorCode::UpstreamUnavailable
                    },
                    "GitHub 搜索暂时不可用",
                )
            })?;
        let rate_limit_reset_at = response
            .headers()
            .get("x-ratelimit-reset")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<i64>().ok());
        if response.status() == StatusCode::FORBIDDEN
            || response.status() == StatusCode::TOO_MANY_REQUESTS
        {
            return Err(CommandError {
                code: ErrorCode::UpstreamRejected,
                message: "GitHub 搜索受到限流，请稍后重试".into(),
                retryable: true,
                operation_id: Some(request.operation_id),
                details: serde_json::json!({"rateLimitResetAt": rate_limit_reset_at}),
            });
        }
        if !response.status().is_success() {
            return Err(CommandError::new(
                ErrorCode::UpstreamRejected,
                "GitHub 搜索返回失败状态",
            ));
        }
        if response
            .content_length()
            .is_some_and(|size| size > MAX_RESPONSE_BYTES as u64)
        {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "GitHub 搜索响应超过 2 MiB",
            ));
        }
        let mut stream = response.bytes_stream();
        let mut byte_array = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| {
                CommandError::new(ErrorCode::UpstreamUnavailable, "GitHub 搜索响应中断")
            })?;
            if byte_array.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                return Err(CommandError::new(
                    ErrorCode::BodyTooLarge,
                    "GitHub 搜索响应超过 2 MiB",
                ));
            }
            byte_array.extend_from_slice(&chunk);
        }
        let payload: GithubSearchResponse = serde_json::from_slice(&byte_array).map_err(|_| {
            CommandError::new(ErrorCode::UnsupportedFormat, "GitHub 搜索响应格式无效")
        })?;
        let candidate_list = payload
            .items
            .into_iter()
            .filter_map(|item| normalize_candidate(item).ok())
            .collect::<Vec<_>>();
        Ok(SkillRemoteSearchResult {
            operation_id: request.operation_id,
            source: request.source,
            query: request.query.trim().to_owned(),
            status: "ok".into(),
            total_count: payload.total_count,
            incomplete_results: payload.incomplete_results,
            candidate_list,
            rate_limit_reset_at,
        })
    }

    async fn search_skills_sh(
        request: SkillRemoteSearchRequest,
    ) -> Result<SkillRemoteSearchResult, CommandError> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|_| CommandError::internal("无法初始化 skills.sh 搜索"))?;
        let response = client
            .get(SKILLS_SH_SEARCH_URL)
            .header(header::ACCEPT, "application/json")
            .header(header::USER_AGENT, "Agent-Dock/0.1")
            .query(&[
                ("q", request.query.trim()),
                ("limit", request.per_page.to_string().as_str()),
            ])
            .send()
            .await
            .map_err(|error| {
                CommandError::new(
                    if error.is_timeout() {
                        ErrorCode::UpstreamTimeout
                    } else {
                        ErrorCode::UpstreamUnavailable
                    },
                    "skills.sh 搜索暂时不可用",
                )
            })?;
        let rate_limit_reset_at = response
            .headers()
            .get("x-ratelimit-reset")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<i64>().ok());
        if response.status() == StatusCode::FORBIDDEN
            || response.status() == StatusCode::TOO_MANY_REQUESTS
        {
            return Err(CommandError {
                code: ErrorCode::UpstreamRejected,
                message: "skills.sh 搜索受到限流，请稍后重试".into(),
                retryable: true,
                operation_id: Some(request.operation_id),
                details: serde_json::json!({"rateLimitResetAt": rate_limit_reset_at}),
            });
        }
        if !response.status().is_success() {
            return Err(CommandError::new(
                ErrorCode::UpstreamRejected,
                "skills.sh 搜索返回失败状态",
            ));
        }
        if response
            .content_length()
            .is_some_and(|size| size > MAX_RESPONSE_BYTES as u64)
        {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "skills.sh 搜索响应超过 2 MiB",
            ));
        }
        let mut stream = response.bytes_stream();
        let mut byte_array = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| {
                CommandError::new(ErrorCode::UpstreamUnavailable, "skills.sh 搜索响应中断")
            })?;
            if byte_array.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                return Err(CommandError::new(
                    ErrorCode::BodyTooLarge,
                    "skills.sh 搜索响应超过 2 MiB",
                ));
            }
            byte_array.extend_from_slice(&chunk);
        }
        let payload: SkillsShSearchResponse =
            serde_json::from_slice(&byte_array).map_err(|_| {
                CommandError::new(ErrorCode::UnsupportedFormat, "skills.sh 搜索响应格式无效")
            })?;
        let candidate_list = payload
            .skills
            .into_iter()
            .filter_map(|item| normalize_skills_sh_candidate(item).ok())
            .collect::<Vec<_>>();
        Ok(SkillRemoteSearchResult {
            operation_id: request.operation_id,
            source: request.source,
            query: request.query.trim().to_owned(),
            status: "ok".into(),
            total_count: payload.count,
            incomplete_results: false,
            candidate_list,
            rate_limit_reset_at,
        })
    }
}

fn normalize_candidate(item: GithubRepository) -> Result<SkillRemoteCandidate, CommandError> {
    if item.full_name.is_empty()
        || item.full_name.chars().count() > 200
        || item.full_name.chars().any(char::is_control)
        || item.default_branch.is_empty()
        || item.default_branch.chars().count() > 200
        || item.default_branch.chars().any(char::is_control)
    {
        return Err(CommandError::new(
            ErrorCode::UnsupportedFormat,
            "GitHub 搜索结果包含无效仓库标识",
        ));
    }
    github_repository_parts(&item.html_url)?;
    Ok(SkillRemoteCandidate {
        repository_id: item.id.to_string(),
        full_name: item.full_name,
        repository_url: item.html_url,
        default_branch: item.default_branch,
        description: item
            .description
            .map(|value| value.chars().take(500).collect()),
        stars: item.stargazers_count,
        install_count: None,
        updated_at: item.updated_at,
    })
}

fn normalize_skills_sh_candidate(
    item: SkillsShSkill,
) -> Result<SkillRemoteCandidate, CommandError> {
    if item.id.is_empty()
        || item.id.chars().count() > 300
        || item.source.is_empty()
        || item.source.chars().count() > 200
        || item.skill_id.is_empty()
        || item.skill_id.chars().count() > 120
        || item.name.is_empty()
        || item.name.chars().count() > 200
        || [
            item.id.as_str(),
            item.source.as_str(),
            item.skill_id.as_str(),
            item.name.as_str(),
        ]
        .iter()
        .any(|value| value.chars().any(char::is_control))
    {
        return Err(CommandError::new(
            ErrorCode::UnsupportedFormat,
            "skills.sh 搜索结果包含无效 Skill 标识",
        ));
    }
    let source_part_list = item.source.split('/').collect::<Vec<_>>();
    if source_part_list.len() != 2
        || source_part_list.iter().any(|part| {
            part.is_empty()
                || *part == "."
                || *part == ".."
                || part.contains(':')
                || part
                    .chars()
                    .any(|character| matches!(character, '?' | '#' | '%' | '\\'))
        })
        || item.skill_id.contains('/')
        || item
            .skill_id
            .chars()
            .any(|character| matches!(character, '?' | '#' | '%' | '\\'))
        || item.id != format!("{}/{}", item.source, item.skill_id)
    {
        return Err(CommandError::new(
            ErrorCode::UnsupportedFormat,
            "skills.sh 搜索结果来源标识无效",
        ));
    }
    Ok(SkillRemoteCandidate {
        repository_id: item.id,
        full_name: item.name,
        repository_url: format!("https://skills.sh/site/{}/{}", item.source, item.skill_id),
        default_branch: String::new(),
        description: Some(format!("来源：{} · 下载源和版本尚未核实", item.source)),
        stars: 0,
        install_count: Some(item.installs),
        updated_at: None,
    })
}

pub(crate) fn github_repository_parts(value: &str) -> Result<(String, String), CommandError> {
    let url = reqwest::Url::parse(value)
        .map_err(|_| CommandError::new(ErrorCode::UnsupportedFormat, "GitHub 仓库地址无效"))?;
    if url.scheme() != "https"
        || url.host_str() != Some("github.com")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(CommandError::new(
            ErrorCode::UnsupportedFormat,
            "GitHub 仓库地址不受支持",
        ));
    }
    let part_list = url
        .path_segments()
        .map(|segments| segments.filter(|part| !part.is_empty()).collect::<Vec<_>>())
        .unwrap_or_default();
    if part_list.len() != 2
        || part_list
            .iter()
            .any(|part| part.chars().any(char::is_control) || *part == "." || *part == "..")
    {
        return Err(CommandError::new(
            ErrorCode::UnsupportedFormat,
            "GitHub 仓库地址必须指向 owner/repository",
        ));
    }
    Ok((part_list[0].to_owned(), part_list[1].to_owned()))
}

#[cfg(test)]
mod tests {
    use super::{
        GithubRepository, SkillsShSkill, normalize_candidate, normalize_skills_sh_candidate,
    };

    fn repository(url: &str) -> GithubRepository {
        GithubRepository {
            id: 42,
            full_name: "example/skill".into(),
            html_url: url.into(),
            default_branch: "main".into(),
            description: Some("example".into()),
            stargazers_count: 3,
            updated_at: Some("2026-10-15T00:00:00Z".into()),
        }
    }

    #[test]
    fn github_candidate_accepts_plain_https_repository_url() {
        let candidate = normalize_candidate(repository("https://github.com/example/skill"))
            .expect("有效 GitHub 仓库");
        assert_eq!(candidate.repository_id, "42");
        assert_eq!(candidate.repository_url, "https://github.com/example/skill");
        assert_eq!(candidate.install_count, None);
    }

    #[test]
    fn github_candidate_rejects_credentials_query_and_non_github_hosts() {
        for url in [
            "https://user:secret@github.com/example/skill",
            "https://github.com/example/skill?token=secret",
            "http://github.com/example/skill",
            "https://evil.example/example/skill",
        ] {
            assert!(normalize_candidate(repository(url)).is_err());
        }
    }

    #[test]
    fn skills_sh_candidate_is_read_only_and_keeps_install_count() {
        let candidate = normalize_skills_sh_candidate(SkillsShSkill {
            id: "owner/repo/demo".into(),
            source: "owner/repo".into(),
            skill_id: "demo".into(),
            name: "demo".into(),
            installs: 42,
        })
        .expect("有效 skills.sh 候选");
        assert_eq!(candidate.install_count, Some(42));
        assert_eq!(candidate.default_branch, "");
        assert!(
            candidate
                .repository_url
                .starts_with("https://skills.sh/site/")
        );
    }

    #[test]
    fn skills_sh_candidate_rejects_invalid_source_path() {
        for source in [
            "owner",
            "owner/../repo",
            "owner/repo/extra",
            "owner/repo:name",
        ] {
            assert!(
                normalize_skills_sh_candidate(SkillsShSkill {
                    id: "owner/repo/demo".into(),
                    source: source.into(),
                    skill_id: "demo".into(),
                    name: "demo".into(),
                    installs: 1,
                })
                .is_err()
            );
        }
    }

    #[test]
    fn skills_sh_candidate_rejects_identity_mismatch_and_url_delimiters() {
        for (id, skill_id) in [
            ("owner/repo/other", "demo"),
            ("owner/repo/demo", "demo?x=1"),
        ] {
            assert!(
                normalize_skills_sh_candidate(SkillsShSkill {
                    id: id.into(),
                    source: "owner/repo".into(),
                    skill_id: skill_id.into(),
                    name: "demo".into(),
                    installs: 1,
                })
                .is_err()
            );
        }
    }
}
