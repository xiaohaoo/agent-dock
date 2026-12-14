use crate::domain::{
    CommandError, ErrorCode, ProviderView,
    quota::{QuotaAllowance, QuotaSource, QuotaStatus, QuotaView},
    session_time::parse_rfc3339_millis,
    unix_millis,
};
use serde::Deserialize;
use serde_json::Number;

#[derive(Deserialize)]
struct KeyResponse {
    data: KeyAllowance,
}

#[derive(Deserialize)]
struct KeyAllowance {
    #[serde(deserialize_with = "Option::deserialize")]
    limit: Option<Number>,
    #[serde(deserialize_with = "Option::deserialize")]
    limit_remaining: Option<Number>,
    #[serde(deserialize_with = "Option::deserialize")]
    limit_reset: Option<String>,
    include_byok_in_limit: bool,
    #[serde(deserialize_with = "Option::deserialize")]
    effective_budget: Option<KeyBudget>,
}

#[derive(Deserialize)]
struct KeyBudget {
    scope: String,
    limit_usd: Number,
    remaining_usd: Number,
    spend_usd: Number,
    #[serde(deserialize_with = "Option::deserialize")]
    reset_interval: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    resets_at: Option<String>,
    include_byok: bool,
}

pub(crate) fn decode_openrouter_key(
    provider: &ProviderView,
    bytes: &[u8],
) -> Result<QuotaView, CommandError> {
    if !matches!(
        QuotaSource::for_provider(provider),
        Some(QuotaSource::OpenrouterKey)
    ) {
        return Err(CommandError::new(
            ErrorCode::UnsupportedVersion,
            "连接没有已核实的 OpenRouter 额度来源",
        ));
    }
    // 直接解码 Number 保留任意精度，不经过 f64；derive 拒绝受管字段的重复键。
    // 未选元数据（尤其 label/账号标识）由反序列化器跳过，不进入持久收据。
    let response: KeyResponse = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    let key = response.data;
    if key.limit.is_some() != key.limit_remaining.is_some()
        || !valid_interval(key.limit_reset.as_deref())
        || key.limit.is_none() && key.limit_reset.is_some()
    {
        return Err(invalid());
    }
    let limit = key.limit.as_ref().map(decimal).transpose()?;
    let remaining = key.limit_remaining.as_ref().map(decimal).transpose()?;
    if limit.as_ref().is_some_and(|amount| amount.starts_with('-')) {
        return Err(invalid());
    }
    let mut quota = QuotaView::unknown(provider);
    quota.collected_at = Some(unix_millis()?);
    quota.status = QuotaStatus::Available;
    quota.allowance_list.push(QuotaAllowance {
        scope: "key_limit".into(),
        currency: "USD".into(),
        limit,
        remaining,
        spent: None,
        reset_interval: key.limit_reset,
        reset_at: None,
        includes_byok: Some(key.include_byok_in_limit),
        is_effective: false,
    });
    if let Some(budget) = key.effective_budget {
        if ![
            "workspace_default_member",
            "workspace_default_key",
            "member",
            "api_key",
            "workspace",
            "key_limit",
        ]
        .contains(&budget.scope.as_str())
            || !valid_interval(budget.reset_interval.as_deref())
            || budget.reset_interval.is_some() != budget.resets_at.is_some()
        {
            return Err(invalid());
        }
        let limit = decimal(&budget.limit_usd)?;
        let spent = decimal(&budget.spend_usd)?;
        if limit.starts_with('-') || spent.starts_with('-') {
            return Err(invalid());
        }
        let reset_at = budget
            .resets_at
            .as_ref()
            .map(|value| {
                // 来源声明 UTC；不接受无时区、无效日期或模糊本地时间。
                if value.len() > 40
                    || !value.ends_with('Z')
                    || value.as_bytes().get(10) != Some(&b'T')
                {
                    return Err(invalid());
                }
                parse_rfc3339_millis(value)
                    .filter(|time| *time >= 0 && *time <= 8_640_000_000_000_000)
                    .ok_or_else(invalid)
            })
            .transpose()?;
        quota.allowance_list.push(QuotaAllowance {
            scope: budget.scope,
            currency: "USD".into(),
            limit: Some(limit),
            remaining: Some(decimal(&budget.remaining_usd)?),
            spent: Some(spent),
            reset_interval: budget.reset_interval,
            reset_at,
            includes_byok: Some(budget.include_byok),
            is_effective: true,
        });
    }
    let effective = quota
        .allowance_list
        .iter()
        .find(|item| item.is_effective)
        .unwrap_or(&quota.allowance_list[0]);
    quota.remaining = effective
        .remaining
        .as_ref()
        .map(|amount| format!("USD {amount}"));
    quota.reset_at = effective.reset_at;
    Ok(quota)
}

fn valid_interval(interval: Option<&str>) -> bool {
    interval.is_none_or(|value| matches!(value, "daily" | "weekly" | "monthly"))
}

fn invalid() -> CommandError {
    CommandError::new(
        ErrorCode::ParseFailed,
        "OpenRouter 额度字段、精度或重置时间不受支持",
    )
}

fn decimal(number: &Number) -> Result<String, CommandError> {
    let text = number.to_string();
    if text.len() > 128 {
        return Err(invalid());
    }
    let (mantissa, exponent) = text.split_once(['e', 'E']).map_or(
        Ok((text.as_str(), 0_i32)),
        |(mantissa, exponent)| {
            exponent
                .parse::<i32>()
                .ok()
                .filter(|value| (-64..=64).contains(value))
                .map(|value| (mantissa, value))
                .ok_or_else(invalid)
        },
    )?;
    let negative = mantissa.starts_with('-');
    let unsigned = mantissa.strip_prefix('-').unwrap_or(mantissa);
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    let digits = format!("{whole}{fraction}");
    let point = whole.len() as i32 + exponent;
    let expanded = if point <= 0 {
        format!("0.{}{}", "0".repeat((-point) as usize), digits)
    } else if point as usize >= digits.len() {
        format!("{}{}", digits, "0".repeat(point as usize - digits.len()))
    } else {
        format!(
            "{}.{}",
            &digits[..point as usize],
            &digits[point as usize..]
        )
    };
    let (whole, fraction) = expanded.split_once('.').unwrap_or((&expanded, ""));
    let whole = whole.trim_start_matches('0');
    let whole = if whole.is_empty() { "0" } else { whole };
    let fraction = fraction.trim_end_matches('0');
    if whole.len() > 32 || fraction.len() > 18 {
        return Err(invalid());
    }
    let sign = if negative && (whole != "0" || !fraction.is_empty()) {
        "-"
    } else {
        ""
    };
    Ok(if fraction.is_empty() {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{fraction}")
    })
}
