/// 解析会话日志常见的 RFC3339 时间，返回 UTC 毫秒时间戳。
/// 只接受完整日期、时间和 Z/数值时区，避免把模糊本地时间当成 UTC。
pub(crate) fn parse_rfc3339_millis(value: &str) -> Option<i64> {
    let bytes = value.as_bytes();
    if bytes.len() < 20
        || bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || !matches!(bytes.get(10), Some(b'T' | b't' | b' '))
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
    {
        return None;
    }
    let year = parse_fixed_u32(&bytes[0..4])? as i64;
    let month = parse_fixed_u32(&bytes[5..7])? as i64;
    let day = parse_fixed_u32(&bytes[8..10])? as i64;
    let hour = parse_fixed_u32(&bytes[11..13])? as i64;
    let minute = parse_fixed_u32(&bytes[14..16])? as i64;
    let second = parse_fixed_u32(&bytes[17..19])? as i64;
    if !(1..=12).contains(&month) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    if day < 1 || day > days_in_month(year, month) {
        return None;
    }
    let mut index = 19;
    let mut fraction_millis = 0_i64;
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        let start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        if start == index || index - start > 9 {
            return None;
        }
        let fraction = std::str::from_utf8(&bytes[start..index]).ok()?;
        let mut fraction_text = fraction.chars().take(3).collect::<String>();
        while fraction_text.len() < 3 {
            fraction_text.push('0');
        }
        fraction_millis = fraction_text.parse::<i64>().ok()?;
    }
    let offset_minutes = match bytes.get(index..) {
        Some([b'Z' | b'z']) => 0_i64,
        Some(
            [
                sign @ (b'+' | b'-'),
                hour_start,
                hour_end,
                b':',
                minute_start,
                minute_end,
            ],
        ) if hour_start.is_ascii_digit()
            && hour_end.is_ascii_digit()
            && minute_start.is_ascii_digit()
            && minute_end.is_ascii_digit() =>
        {
            let offset_hour = parse_fixed_u32(&[*hour_start, *hour_end])? as i64;
            let offset_minute = parse_fixed_u32(&[*minute_start, *minute_end])? as i64;
            if offset_hour > 23 || offset_minute > 59 {
                return None;
            }
            let minutes = offset_hour * 60 + offset_minute;
            if *sign == b'-' { -minutes } else { minutes }
        }
        _ => return None,
    };
    let days = days_from_civil(year, month, day)?;
    let local_millis = days
        .checked_mul(86_400_000)?
        .checked_add(hour.checked_mul(3_600_000)?)?
        .checked_add(minute.checked_mul(60_000)?)?
        .checked_add(second.checked_mul(1_000)?)?
        .checked_add(fraction_millis)?;
    local_millis.checked_sub(offset_minutes.checked_mul(60_000)?)
}

fn parse_fixed_u32(value: &[u8]) -> Option<u32> {
    if value.is_empty() || value.iter().any(|byte| !byte.is_ascii_digit()) {
        return None;
    }
    value.iter().try_fold(0_u32, |number, byte| {
        number.checked_mul(10)?.checked_add(u32::from(byte - b'0'))
    })
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap_year(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn is_leap_year(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

// Howard Hinnant 的 civil date 算法，使用公历 UTC 日序，避免引入额外时间依赖。
fn days_from_civil(year: i64, month: i64, day: i64) -> Option<i64> {
    let adjusted_year = year.checked_sub((month <= 2) as i64)?;
    let era = if adjusted_year >= 0 {
        adjusted_year / 400
    } else {
        (adjusted_year - 399) / 400
    };
    let year_of_era = adjusted_year - era * 400;
    let month_from_march = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * month_from_march + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era.checked_mul(146_097)?
        .checked_add(day_of_era)?
        .checked_sub(719_468)
}
