use super::Database;
use crate::domain::{CommandError, ErrorCode, Page, ToolId, usage::*};
use rusqlite::{OptionalExtension, params, types::Type};
use uuid::Uuid;

fn read_u64(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<u64> {
    let value = row.get::<_, i64>(index)?;
    u64::try_from(value).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(index, Type::Integer, Box::new(error))
    })
}

fn read_optional_u64(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<Option<u64>> {
    row.get::<_, Option<i64>>(index)?
        .map(|value| {
            u64::try_from(value).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(index, Type::Integer, Box::new(error))
            })
        })
        .transpose()
}

fn read_nonnegative_optional_f64(
    row: &rusqlite::Row<'_>,
    index: usize,
) -> rusqlite::Result<Option<f64>> {
    let value = row.get::<_, Option<f64>>(index)?;
    if value.is_some_and(|value| !value.is_finite() || value < 0.0) {
        return Err(rusqlite::Error::FromSqlConversionFailure(
            index,
            Type::Real,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "聚合浮点值必须为非负有限数",
            )),
        ));
    }
    Ok(value)
}

fn read_nonnegative_rounded_optional_u64(
    row: &rusqlite::Row<'_>,
    index: usize,
    field: &str,
) -> rusqlite::Result<Option<u64>> {
    read_nonnegative_optional_f64(row, index)?
        .map(|value| {
            let rounded = value.round();
            if rounded >= u64::MAX as f64 {
                return Err(rusqlite::Error::FromSqlConversionFailure(
                    index,
                    Type::Real,
                    Box::new(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("{field}聚合值超出 u64 范围"),
                    )),
                ));
            }
            Ok(rounded as u64)
        })
        .transpose()
}

fn round_nonnegative_f64(value: Option<f64>, field: &str) -> Result<Option<u64>, CommandError> {
    value
        .map(|value| {
            if !value.is_finite() || value < 0.0 || value.round() > u64::MAX as f64 {
                return Err(CommandError::internal(format!("{field}聚合值无效")));
            }
            Ok(value.round() as u64)
        })
        .transpose()
}

fn round_u64_average(
    sum: u64,
    count: u64,
    index: usize,
    field: &str,
) -> rusqlite::Result<Option<u64>> {
    if count == 0 {
        return Ok(None);
    }
    let quotient = sum / count;
    let remainder = sum % count;
    let rounded = if remainder >= count - remainder {
        quotient.checked_add(1).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                index,
                Type::Integer,
                Box::new(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("{field}平均值超出 u64 范围"),
                )),
            )
        })?
    } else {
        quotient
    };
    Ok(Some(rounded))
}

impl Database {
    /// 将保留期内已结束的 UTC 日压缩到日汇总表，趋势查询再与当天明细合并。
    pub fn refresh_usage_daily_rollups(&self) -> Result<(), CommandError> {
        let updated_at = crate::domain::unix_millis()?;
        self.transaction(|transaction| {
            transaction.execute(
                "CREATE TABLE IF NOT EXISTS usage_archive_attempts(
                    attempt_id TEXT PRIMARY KEY
                )",
                [],
            )?;
            transaction.execute(
                "DELETE FROM usage_daily_rollups
                 WHERE usage_date >= date('now','-30 days')
                   AND usage_date < date('now')",
                [],
            )?;
            transaction.execute(
                "WITH complete_requests AS (
                    SELECT request_id,MAX(created_at) AS latest_created_at,MAX(is_final_attempt) AS has_final_attempt
                    FROM request_logs
                    GROUP BY request_id
                )
                INSERT OR IGNORE INTO usage_daily_rollups(
                    usage_date,tool_id,data_source,provider_id,requested_model,actual_model,pricing_model,
                    request_count,success_count,outcome_sample_count,attempt_count,input_tokens,output_tokens,
                    cache_read_tokens,cache_write_tokens,cost_nano_usd,unpriced_attempt_count,
                    unknown_usage_attempt_count,cache_unknown_attempt_count,latency_sum_ms,latency_sample_count,
                    first_byte_sum_ms,first_byte_sample_count,output_rate_token_sum,
                    output_rate_duration_sum_ms,output_rate_sample_count,updated_at
                )
                SELECT
                    date(created_at/1000,'unixepoch'),tool_id,data_source,provider_id,requested_model,actual_model,pricing_model,
                    COUNT(DISTINCT CASE WHEN is_final_attempt=1 THEN request_id END),
                    COALESCE(SUM(CASE WHEN is_final_attempt=1 AND (CASE request_outcome WHEN 'success' THEN 1 WHEN 'failure' THEN 0 WHEN 'unknown' THEN NULL WHEN 'cancelled' THEN NULL ELSE is_success END)=1 THEN 1 ELSE 0 END),0),
                    COUNT(DISTINCT CASE WHEN is_final_attempt=1 AND (CASE request_outcome WHEN 'success' THEN 1 WHEN 'failure' THEN 0 WHEN 'unknown' THEN NULL WHEN 'cancelled' THEN NULL ELSE is_success END) IS NOT NULL THEN request_id END),
                    COUNT(*),COALESCE(SUM(input_tokens),0),COALESCE(SUM(output_tokens),0),
                    COALESCE(SUM(cache_read_tokens),0),COALESCE(SUM(cache_write_tokens),0),COALESCE(SUM(cost_nano_usd),0),
                    COALESCE(SUM(CASE WHEN pricing_status='unpriced' THEN 1 ELSE 0 END),0),
                    COALESCE(SUM(CASE WHEN input_tokens IS NULL OR output_tokens IS NULL THEN 1 ELSE 0 END),0),
                    COALESCE(SUM(CASE WHEN input_tokens IS NULL OR cache_read_tokens IS NULL THEN 1 ELSE 0 END),0),
                    COALESCE(SUM(CASE WHEN is_final_attempt=1 THEN request_latency_ms ELSE NULL END),0),
                    COALESCE(SUM(CASE WHEN is_final_attempt=1 AND request_latency_ms IS NOT NULL THEN 1 ELSE 0 END),0),
                    COALESCE(SUM(CASE WHEN is_final_attempt=1 THEN request_first_byte_ms ELSE NULL END),0),
                    COALESCE(SUM(CASE WHEN is_final_attempt=1 AND request_first_byte_ms IS NOT NULL THEN 1 ELSE 0 END),0),
                    COALESCE(SUM(CASE WHEN is_final_attempt=1 AND request_latency_ms>0 AND output_tokens IS NOT NULL
                        AND NOT EXISTS(SELECT 1 FROM request_logs retry WHERE retry.request_id=request_logs.request_id AND retry.output_tokens IS NULL)
                        THEN (SELECT SUM(retry.output_tokens) FROM request_logs retry WHERE retry.request_id=request_logs.request_id) ELSE 0 END),0),
                    COALESCE(SUM(CASE WHEN is_final_attempt=1 AND request_latency_ms>0 AND output_tokens IS NOT NULL
                        AND NOT EXISTS(SELECT 1 FROM request_logs retry WHERE retry.request_id=request_logs.request_id AND retry.output_tokens IS NULL)
                        THEN request_latency_ms ELSE 0 END),0),
                    COALESCE(SUM(CASE WHEN is_final_attempt=1 AND request_latency_ms>0 AND output_tokens IS NOT NULL
                        AND NOT EXISTS(SELECT 1 FROM request_logs retry WHERE retry.request_id=request_logs.request_id AND retry.output_tokens IS NULL)
                        THEN 1 ELSE 0 END),0),?1
                FROM request_logs
                WHERE date(created_at/1000,'unixepoch') < date('now')
                  AND request_id IN (SELECT request_id FROM complete_requests WHERE has_final_attempt=1)
                  AND (
                    date(created_at/1000,'unixepoch') >= date('now','-30 days')
                    OR request_id IN (
                        SELECT request_id FROM complete_requests
                        WHERE latest_created_at < CAST(strftime('%s', date('now','-30 days')) AS INTEGER) * 1000
                    )
                  )
                GROUP BY date(created_at/1000,'unixepoch'),tool_id,data_source,
                    provider_id,requested_model,actual_model,pricing_model",
                [updated_at],
            )?;
            transaction.execute(
                "WITH complete_requests AS (
                    SELECT request_id,MAX(created_at) AS latest_created_at,MAX(is_final_attempt) AS has_final_attempt
                    FROM request_logs
                    GROUP BY request_id
                )
                INSERT OR IGNORE INTO usage_archive_attempts(attempt_id)
                SELECT attempt_id
                FROM request_logs
                WHERE date(created_at/1000,'unixepoch') < date('now')
                  AND request_id IN (SELECT request_id FROM complete_requests WHERE has_final_attempt=1)
                  AND (
                    date(created_at/1000,'unixepoch') >= date('now','-30 days')
                    OR request_id IN (
                        SELECT request_id FROM complete_requests
                        WHERE latest_created_at < CAST(strftime('%s', date('now','-30 days')) AS INTEGER) * 1000
                    )
                  )",
                [],
            )?;
            Ok(())
        })
    }

    /// 将超过保留期且已经结束的完整逻辑请求写入日汇总，并在同一事务中删除明细。
    pub fn archive_expired_usage(&self) -> Result<(), CommandError> {
        let updated_at = crate::domain::unix_millis()?;
        self.transaction(|transaction| {
            transaction.execute(
                "CREATE TABLE IF NOT EXISTS usage_archive_attempts(
                    attempt_id TEXT PRIMARY KEY
                )",
                [],
            )?;
            transaction.execute(
                "WITH eligible_requests AS (
                    SELECT request_id
                    FROM request_logs
                    GROUP BY request_id
                    HAVING MAX(created_at) < CAST(strftime('%s', date('now','-30 days')) AS INTEGER) * 1000
                       AND MAX(is_final_attempt) = 1
                ), aggregated AS (
                    SELECT
                        date(created_at/1000,'unixepoch') AS usage_date,
                        tool_id,data_source,provider_id,requested_model,actual_model,pricing_model,
                        COUNT(DISTINCT CASE WHEN is_final_attempt=1 THEN request_id END) AS request_count,
                        COALESCE(SUM(CASE WHEN is_final_attempt=1 AND (CASE request_outcome WHEN 'success' THEN 1 WHEN 'failure' THEN 0 WHEN 'unknown' THEN NULL WHEN 'cancelled' THEN NULL ELSE is_success END)=1 THEN 1 ELSE 0 END),0) AS success_count,
                        COUNT(DISTINCT CASE WHEN is_final_attempt=1 AND (CASE request_outcome WHEN 'success' THEN 1 WHEN 'failure' THEN 0 WHEN 'unknown' THEN NULL WHEN 'cancelled' THEN NULL ELSE is_success END) IS NOT NULL THEN request_id END) AS outcome_sample_count,
                        COUNT(*) AS attempt_count,
                        COALESCE(SUM(input_tokens),0) AS input_tokens,COALESCE(SUM(output_tokens),0) AS output_tokens,
                        COALESCE(SUM(cache_read_tokens),0) AS cache_read_tokens,COALESCE(SUM(cache_write_tokens),0) AS cache_write_tokens,COALESCE(SUM(cost_nano_usd),0) AS cost_nano_usd,
                        COALESCE(SUM(CASE WHEN pricing_status='unpriced' THEN 1 ELSE 0 END),0) AS unpriced_attempt_count,
                        COALESCE(SUM(CASE WHEN input_tokens IS NULL OR output_tokens IS NULL THEN 1 ELSE 0 END),0) AS unknown_usage_attempt_count,
                        COALESCE(SUM(CASE WHEN input_tokens IS NULL OR cache_read_tokens IS NULL THEN 1 ELSE 0 END),0) AS cache_unknown_attempt_count,
                        COALESCE(SUM(CASE WHEN is_final_attempt=1 THEN request_latency_ms ELSE NULL END),0) AS latency_sum_ms,
                        COALESCE(SUM(CASE WHEN is_final_attempt=1 AND request_latency_ms IS NOT NULL THEN 1 ELSE 0 END),0) AS latency_sample_count,
                        COALESCE(SUM(CASE WHEN is_final_attempt=1 THEN request_first_byte_ms ELSE NULL END),0) AS first_byte_sum_ms,
                        COALESCE(SUM(CASE WHEN is_final_attempt=1 AND request_first_byte_ms IS NOT NULL THEN 1 ELSE 0 END),0) AS first_byte_sample_count,
                        COALESCE(SUM(CASE WHEN is_final_attempt=1 AND request_latency_ms>0 AND output_tokens IS NOT NULL
                            AND NOT EXISTS(SELECT 1 FROM request_logs retry WHERE retry.request_id=request_logs.request_id AND retry.output_tokens IS NULL)
                            THEN (SELECT SUM(retry.output_tokens) FROM request_logs retry WHERE retry.request_id=request_logs.request_id) ELSE 0 END),0) AS output_rate_token_sum,
                        COALESCE(SUM(CASE WHEN is_final_attempt=1 AND request_latency_ms>0 AND output_tokens IS NOT NULL
                            AND NOT EXISTS(SELECT 1 FROM request_logs retry WHERE retry.request_id=request_logs.request_id AND retry.output_tokens IS NULL)
                            THEN request_latency_ms ELSE 0 END),0) AS output_rate_duration_sum_ms,
                        COALESCE(SUM(CASE WHEN is_final_attempt=1 AND request_latency_ms>0 AND output_tokens IS NOT NULL
                            AND NOT EXISTS(SELECT 1 FROM request_logs retry WHERE retry.request_id=request_logs.request_id AND retry.output_tokens IS NULL)
                            THEN 1 ELSE 0 END),0) AS output_rate_sample_count
                    FROM request_logs
                    WHERE request_id IN (SELECT request_id FROM eligible_requests)
                      AND attempt_id NOT IN (SELECT attempt_id FROM usage_archive_attempts)
                    GROUP BY date(created_at/1000,'unixepoch'),tool_id,data_source,
                        provider_id,requested_model,actual_model,pricing_model
                )
                INSERT INTO usage_daily_rollups(
                    usage_date,tool_id,data_source,provider_id,requested_model,actual_model,pricing_model,
                    request_count,success_count,outcome_sample_count,attempt_count,input_tokens,output_tokens,
                    cache_read_tokens,cache_write_tokens,cost_nano_usd,unpriced_attempt_count,
                    unknown_usage_attempt_count,cache_unknown_attempt_count,latency_sum_ms,latency_sample_count,
                    first_byte_sum_ms,first_byte_sample_count,output_rate_token_sum,
                    output_rate_duration_sum_ms,output_rate_sample_count,updated_at
                )
                SELECT usage_date,tool_id,data_source,provider_id,requested_model,actual_model,pricing_model,
                    request_count,success_count,outcome_sample_count,attempt_count,input_tokens,output_tokens,
                    cache_read_tokens,cache_write_tokens,cost_nano_usd,unpriced_attempt_count,
                    unknown_usage_attempt_count,cache_unknown_attempt_count,latency_sum_ms,latency_sample_count,
                    first_byte_sum_ms,first_byte_sample_count,output_rate_token_sum,
                    output_rate_duration_sum_ms,output_rate_sample_count,?1
                FROM aggregated
                WHERE 1=1
                ON CONFLICT DO UPDATE SET
                    request_count=usage_daily_rollups.request_count+excluded.request_count,
                    success_count=usage_daily_rollups.success_count+excluded.success_count,
                    outcome_sample_count=usage_daily_rollups.outcome_sample_count+excluded.outcome_sample_count,
                    attempt_count=usage_daily_rollups.attempt_count+excluded.attempt_count,
                    input_tokens=usage_daily_rollups.input_tokens+excluded.input_tokens,
                    output_tokens=usage_daily_rollups.output_tokens+excluded.output_tokens,
                    cache_read_tokens=usage_daily_rollups.cache_read_tokens+excluded.cache_read_tokens,
                    cache_write_tokens=usage_daily_rollups.cache_write_tokens+excluded.cache_write_tokens,
                    cost_nano_usd=usage_daily_rollups.cost_nano_usd+excluded.cost_nano_usd,
                    unpriced_attempt_count=usage_daily_rollups.unpriced_attempt_count+excluded.unpriced_attempt_count,
                    unknown_usage_attempt_count=usage_daily_rollups.unknown_usage_attempt_count+excluded.unknown_usage_attempt_count,
                    cache_unknown_attempt_count=usage_daily_rollups.cache_unknown_attempt_count+excluded.cache_unknown_attempt_count,
                    latency_sum_ms=usage_daily_rollups.latency_sum_ms+excluded.latency_sum_ms,
                    latency_sample_count=usage_daily_rollups.latency_sample_count+excluded.latency_sample_count,
                    first_byte_sum_ms=usage_daily_rollups.first_byte_sum_ms+excluded.first_byte_sum_ms,
                    first_byte_sample_count=usage_daily_rollups.first_byte_sample_count+excluded.first_byte_sample_count,
                    output_rate_token_sum=usage_daily_rollups.output_rate_token_sum+excluded.output_rate_token_sum,
                    output_rate_duration_sum_ms=usage_daily_rollups.output_rate_duration_sum_ms+excluded.output_rate_duration_sum_ms,
                    output_rate_sample_count=usage_daily_rollups.output_rate_sample_count+excluded.output_rate_sample_count,
                    updated_at=excluded.updated_at",
                [updated_at],
            )?;
            transaction.execute(
                "INSERT OR IGNORE INTO usage_archive_attempts(attempt_id)
                 SELECT attempt_id
                 FROM request_logs
                 WHERE request_id IN (
                    SELECT request_id
                    FROM request_logs
                    GROUP BY request_id
                    HAVING MAX(created_at) < CAST(strftime('%s', date('now','-30 days')) AS INTEGER) * 1000
                       AND MAX(is_final_attempt) = 1
                 )",
                [],
            )?;
            transaction.execute(
                "DELETE FROM request_logs
                 WHERE request_id IN (
                    SELECT request_id
                    FROM request_logs
                    GROUP BY request_id
                    HAVING MAX(created_at) < CAST(strftime('%s', date('now','-30 days')) AS INTEGER) * 1000
                       AND MAX(is_final_attempt) = 1
                 )",
                [],
            )?;
            Ok(())
        })
    }

    pub fn usage_trend(&self, query: &UsageQuery) -> Result<Vec<UsageTrendPoint>, CommandError> {
        query.validate()?;
        // 日汇总只保存 UTC 日期，带有非整日边界的查询必须回到明细，避免把边界日期整天计入。
        let can_use_daily_rollups = query.from_utc.map(is_utc_day_start).unwrap_or(true)
            && query.to_utc.map(is_utc_day_end).unwrap_or(true);
        if can_use_daily_rollups {
            self.refresh_usage_daily_rollups()?;
            return self.usage_trend_with_rollups(query);
        }
        self.usage_trend_from_request_logs(query)
    }

    fn usage_trend_with_rollups(
        &self,
        query: &UsageQuery,
    ) -> Result<Vec<UsageTrendPoint>, CommandError> {
        // 趋势结果按日期聚合，供年度热力图使用；UsageQuery.limit 只用于统一输入校验，
        // 这里不能截断为分页结果，否则 365/366 天的热力图会缺少日期。
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare(
            "SELECT usage_date,SUM(request_count),SUM(attempt_count),SUM(success_count),
                CASE WHEN SUM(unknown_usage_attempt_count)>0 AND COALESCE(SUM(input_tokens),0)=0 THEN NULL ELSE SUM(input_tokens) END,
                CASE WHEN SUM(unknown_usage_attempt_count)>0 AND COALESCE(SUM(output_tokens),0)=0 THEN NULL ELSE SUM(output_tokens) END,
                CASE WHEN SUM(unpriced_attempt_count)=SUM(attempt_count) THEN NULL ELSE SUM(cost_nano_usd) END,
                SUM(unknown_usage_attempt_count),SUM(unpriced_attempt_count),
                CASE WHEN SUM(latency_sample_count)=0 THEN NULL ELSE CAST(SUM(latency_sum_ms) AS REAL)/SUM(latency_sample_count) END,
                CASE WHEN SUM(first_byte_sample_count)=0 THEN NULL ELSE CAST(SUM(first_byte_sum_ms) AS REAL)/SUM(first_byte_sample_count) END,
                CASE WHEN SUM(output_rate_duration_sum_ms)=0 THEN NULL ELSE CAST(SUM(output_rate_token_sum) AS REAL)*1000/SUM(output_rate_duration_sum_ms) END,
                SUM(output_rate_sample_count),
                SUM(outcome_sample_count),
                SUM(attempt_count)-SUM(cache_unknown_attempt_count),
                CASE WHEN SUM(outcome_sample_count)=0 THEN NULL ELSE CAST(SUM(outcome_sample_count)-SUM(success_count) AS REAL)/SUM(outcome_sample_count) END,
                CASE WHEN SUM(cache_unknown_attempt_count)>0 OR COALESCE(SUM(input_tokens),0)+COALESCE(SUM(cache_read_tokens),0)=0 THEN NULL ELSE CAST(COALESCE(SUM(cache_read_tokens),0) AS REAL)/(COALESCE(SUM(input_tokens),0)+COALESCE(SUM(cache_read_tokens),0)) END
             FROM (
                SELECT usage_date,request_count,attempt_count,success_count,input_tokens,cache_read_tokens,output_tokens,cost_nano_usd,unknown_usage_attempt_count,unpriced_attempt_count,
                    latency_sum_ms,latency_sample_count,first_byte_sum_ms,first_byte_sample_count,output_rate_token_sum,output_rate_duration_sum_ms,output_rate_sample_count,outcome_sample_count,cache_unknown_attempt_count
                FROM usage_daily_rollups
                WHERE usage_date < date('now')
                  AND (?1 IS NULL OR tool_id=?1)
                  AND (?2 IS NULL OR data_source=?2)
                  AND (?3 IS NULL OR provider_id=?3)
                  AND (?4 IS NULL OR requested_model=?4)
                  AND (?5 IS NULL OR usage_date>=date(?5/1000,'unixepoch'))
                  AND (?6 IS NULL OR usage_date<=date(?6/1000,'unixepoch'))
                UNION ALL
                SELECT date(created_at/1000,'unixepoch'),
                    COUNT(DISTINCT CASE WHEN is_final_attempt=1 THEN request_id END),COUNT(*),
                    COALESCE(SUM(CASE WHEN is_final_attempt=1 AND (CASE request_outcome WHEN 'success' THEN 1 WHEN 'failure' THEN 0 WHEN 'unknown' THEN NULL WHEN 'cancelled' THEN NULL ELSE is_success END)=1 THEN 1 ELSE 0 END),0),
                    SUM(input_tokens),SUM(cache_read_tokens),SUM(output_tokens),SUM(cost_nano_usd),
                    SUM(CASE WHEN input_tokens IS NULL OR output_tokens IS NULL THEN 1 ELSE 0 END),
                    SUM(CASE WHEN pricing_status='unpriced' THEN 1 ELSE 0 END),
                    SUM(CASE WHEN is_final_attempt=1 THEN request_latency_ms ELSE NULL END),
                    SUM(CASE WHEN is_final_attempt=1 AND request_latency_ms IS NOT NULL THEN 1 ELSE 0 END),
                    SUM(CASE WHEN is_final_attempt=1 THEN request_first_byte_ms ELSE NULL END),
                    SUM(CASE WHEN is_final_attempt=1 AND request_first_byte_ms IS NOT NULL THEN 1 ELSE 0 END),
                     SUM(CASE WHEN is_final_attempt=1 AND request_latency_ms>0 AND output_tokens IS NOT NULL
                         AND NOT EXISTS(SELECT 1 FROM request_logs retry WHERE retry.request_id=request_logs.request_id AND retry.output_tokens IS NULL)
                         THEN (SELECT SUM(retry.output_tokens) FROM request_logs retry WHERE retry.request_id=request_logs.request_id) ELSE 0 END),
                    SUM(CASE WHEN is_final_attempt=1 AND request_latency_ms>0 AND output_tokens IS NOT NULL
                        AND NOT EXISTS(SELECT 1 FROM request_logs retry WHERE retry.request_id=request_logs.request_id AND retry.output_tokens IS NULL)
                        THEN request_latency_ms ELSE 0 END),
                    SUM(CASE WHEN is_final_attempt=1 AND request_latency_ms>0 AND output_tokens IS NOT NULL
                        AND NOT EXISTS(SELECT 1 FROM request_logs retry WHERE retry.request_id=request_logs.request_id AND retry.output_tokens IS NULL)
                        THEN 1 ELSE 0 END)
                    ,COUNT(DISTINCT CASE WHEN is_final_attempt=1 AND (CASE request_outcome WHEN 'success' THEN 1 WHEN 'failure' THEN 0 WHEN 'unknown' THEN NULL WHEN 'cancelled' THEN NULL ELSE is_success END) IS NOT NULL THEN request_id END),
                    SUM(CASE WHEN input_tokens IS NULL OR cache_read_tokens IS NULL THEN 1 ELSE 0 END)
                FROM request_logs
                WHERE (date(created_at/1000,'unixepoch') >= date('now')
                       OR date(created_at/1000,'unixepoch') < date('now','-30 days'))
                  AND (?1 IS NULL OR tool_id=?1)
                  AND (?2 IS NULL OR data_source=?2)
                  AND (?3 IS NULL OR provider_id=?3)
                  AND (?4 IS NULL OR requested_model=?4)
                  AND (?5 IS NULL OR created_at>=?5)
                  AND (?6 IS NULL OR created_at<=?6)
                  AND NOT EXISTS (
                    SELECT 1 FROM usage_daily_rollups rollup
                    WHERE rollup.usage_date=date(request_logs.created_at/1000,'unixepoch')
                      AND rollup.tool_id=request_logs.tool_id
                      AND rollup.data_source=request_logs.data_source
                      AND rollup.provider_id IS request_logs.provider_id
                      AND rollup.requested_model IS request_logs.requested_model
                      AND rollup.actual_model IS request_logs.actual_model
                      AND rollup.pricing_model IS request_logs.pricing_model
                  )
                GROUP BY date(created_at/1000,'unixepoch')
             )
             GROUP BY usage_date ORDER BY usage_date",
        )?;
        statement
            .query_map(
                params![
                    query.tool.as_ref().map(tool_id_string),
                    query.data_source.map(UsageDataSource::as_str),
                    query.provider_id.map(|id| id.to_string()),
                    query.model_id,
                    query.from_utc,
                    query.to_utc
                ],
                |row| {
                    Ok(UsageTrendPoint {
                        usage_date: row.get(0)?,
                        request_count: read_u64(row, 1)?,
                        attempt_count: read_u64(row, 2)?,
                        success_count: read_u64(row, 3)?,
                        input_tokens: read_optional_u64(row, 4)?,
                        output_tokens: read_optional_u64(row, 5)?,
                        cost_nano_usd: read_optional_u64(row, 6)?,
                        unknown_usage_attempt_count: read_u64(row, 7)?,
                        unpriced_attempt_count: read_u64(row, 8)?,
                        latency_average_ms: read_nonnegative_rounded_optional_u64(row, 9, "延迟")?,
                        first_byte_average_ms: read_nonnegative_rounded_optional_u64(
                            row,
                            10,
                            "首字节延迟",
                        )?,
                        output_tokens_per_second: read_nonnegative_optional_f64(row, 11)?,
                        output_rate_sample_count: read_u64(row, 12)?,
                        outcome_sample_count: read_u64(row, 13)?,
                        cache_sample_count: read_u64(row, 14)?,
                        failure_rate: row.get(15)?,
                        cache_hit_rate: row.get(16)?,
                    })
                },
            )?
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    fn usage_trend_from_request_logs(
        &self,
        query: &UsageQuery,
    ) -> Result<Vec<UsageTrendPoint>, CommandError> {
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare("SELECT date(created_at/1000,'unixepoch') AS usage_date,COUNT(DISTINCT CASE WHEN is_final_attempt=1 THEN request_id END),COUNT(*),COALESCE(SUM(CASE WHEN is_final_attempt=1 AND (CASE request_outcome WHEN 'success' THEN 1 WHEN 'failure' THEN 0 WHEN 'unknown' THEN NULL WHEN 'cancelled' THEN NULL ELSE is_success END)=1 THEN 1 ELSE 0 END),0),SUM(input_tokens),SUM(output_tokens),SUM(cost_nano_usd),SUM(CASE WHEN input_tokens IS NULL OR output_tokens IS NULL THEN 1 ELSE 0 END),SUM(CASE WHEN pricing_status='unpriced' THEN 1 ELSE 0 END),SUM(CASE WHEN is_final_attempt=1 THEN request_latency_ms ELSE NULL END),SUM(CASE WHEN is_final_attempt=1 AND request_latency_ms IS NOT NULL THEN 1 ELSE 0 END),SUM(CASE WHEN is_final_attempt=1 THEN request_first_byte_ms ELSE NULL END),SUM(CASE WHEN is_final_attempt=1 AND request_first_byte_ms IS NOT NULL THEN 1 ELSE 0 END),SUM(CASE WHEN is_final_attempt=1 AND request_latency_ms>0 AND output_tokens IS NOT NULL AND NOT EXISTS(SELECT 1 FROM request_logs retry WHERE retry.request_id=request_logs.request_id AND retry.output_tokens IS NULL) THEN (SELECT SUM(retry.output_tokens) FROM request_logs retry WHERE retry.request_id=request_logs.request_id) ELSE 0 END),SUM(CASE WHEN is_final_attempt=1 AND request_latency_ms>0 AND output_tokens IS NOT NULL AND NOT EXISTS(SELECT 1 FROM request_logs retry WHERE retry.request_id=request_logs.request_id AND retry.output_tokens IS NULL) THEN request_latency_ms ELSE 0 END),SUM(CASE WHEN is_final_attempt=1 AND request_latency_ms>0 AND output_tokens IS NOT NULL AND NOT EXISTS(SELECT 1 FROM request_logs retry WHERE retry.request_id=request_logs.request_id AND retry.output_tokens IS NULL) THEN 1 ELSE 0 END),COUNT(DISTINCT CASE WHEN is_final_attempt=1 AND (CASE request_outcome WHEN 'success' THEN 1 WHEN 'failure' THEN 0 WHEN 'unknown' THEN NULL WHEN 'cancelled' THEN NULL ELSE is_success END) IS NOT NULL THEN request_id END),SUM(CASE WHEN input_tokens IS NOT NULL AND cache_read_tokens IS NOT NULL THEN 1 ELSE 0 END),CASE WHEN COUNT(DISTINCT CASE WHEN is_final_attempt=1 AND (CASE request_outcome WHEN 'success' THEN 1 WHEN 'failure' THEN 0 WHEN 'unknown' THEN NULL WHEN 'cancelled' THEN NULL ELSE is_success END) IS NOT NULL THEN request_id END)=0 THEN NULL ELSE CAST(COUNT(DISTINCT CASE WHEN is_final_attempt=1 AND (CASE request_outcome WHEN 'success' THEN 1 WHEN 'failure' THEN 0 WHEN 'unknown' THEN NULL WHEN 'cancelled' THEN NULL ELSE is_success END)=0 THEN request_id END) AS REAL)/COUNT(DISTINCT CASE WHEN is_final_attempt=1 AND (CASE request_outcome WHEN 'success' THEN 1 WHEN 'failure' THEN 0 WHEN 'unknown' THEN NULL WHEN 'cancelled' THEN NULL ELSE is_success END) IS NOT NULL THEN request_id END) END,CASE WHEN SUM(CASE WHEN input_tokens IS NULL OR cache_read_tokens IS NULL THEN 1 ELSE 0 END)>0 OR COALESCE(SUM(input_tokens),0)+COALESCE(SUM(cache_read_tokens),0)=0 THEN NULL ELSE CAST(COALESCE(SUM(cache_read_tokens),0) AS REAL)/(COALESCE(SUM(input_tokens),0)+COALESCE(SUM(cache_read_tokens),0)) END FROM request_logs WHERE (?1 IS NULL OR tool_id=?1) AND (?2 IS NULL OR provider_id=?2) AND (?3 IS NULL OR requested_model=?3) AND (?4 IS NULL OR created_at>=?4) AND (?5 IS NULL OR created_at<=?5) AND (?6 IS NULL OR data_source=?6) GROUP BY date(created_at/1000,'unixepoch') ORDER BY usage_date")?;
        statement
            .query_map(
                params![
                    query.tool.as_ref().map(tool_id_string),
                    query.provider_id.map(|id| id.to_string()),
                    query.model_id,
                    query.from_utc,
                    query.to_utc,
                    query.data_source.map(UsageDataSource::as_str)
                ],
                |row| {
                    let output_rate_duration = read_u64(row, 14)?;
                    let output_rate_tokens = read_u64(row, 13)?;
                    Ok(UsageTrendPoint {
                        usage_date: row.get(0)?,
                        request_count: read_u64(row, 1)?,
                        attempt_count: read_u64(row, 2)?,
                        success_count: read_u64(row, 3)?,
                        input_tokens: read_optional_u64(row, 4)?,
                        output_tokens: read_optional_u64(row, 5)?,
                        cost_nano_usd: read_optional_u64(row, 6)?,
                        unknown_usage_attempt_count: read_u64(row, 7)?,
                        unpriced_attempt_count: read_u64(row, 8)?,
                        latency_average_ms: match (read_optional_u64(row, 9)?, read_u64(row, 10)?) {
                            (Some(sum), count) => round_u64_average(sum, count, 9, "延迟")?,
                            (None, _) => None,
                        },
                        first_byte_average_ms: match (
                            read_optional_u64(row, 11)?,
                            read_u64(row, 12)?,
                        ) {
                            (Some(sum), count) => round_u64_average(sum, count, 11, "首字节延迟")?,
                            (None, _) => None,
                        },
                        output_tokens_per_second: (output_rate_duration > 0).then(|| {
                            output_rate_tokens as f64 * 1000.0 / output_rate_duration as f64
                        }),
                        output_rate_sample_count: read_u64(row, 15)?,
                        outcome_sample_count: read_u64(row, 16)?,
                        cache_sample_count: read_u64(row, 17)?,
                        failure_rate: row.get(18)?,
                        cache_hit_rate: row.get(19)?,
                    })
                },
            )?
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn usage_summary(&self, query: &UsageQuery) -> Result<UsageSummaryView, CommandError> {
        query.validate()?;
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        connection.execute(
            "CREATE TABLE IF NOT EXISTS usage_archive_attempts(attempt_id TEXT PRIMARY KEY)",
            [],
        )?;
        let use_rollups = query.from_utc.map(is_utc_day_start).unwrap_or(true)
            && query.to_utc.map(is_utc_day_end).unwrap_or(true)
            && !connection.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM usage_archive_attempts archived
                    JOIN request_logs logs ON logs.attempt_id=archived.attempt_id
                    WHERE date(logs.created_at/1000,'unixepoch') < date('now','-30 days')
                )",
                [],
                |row| row.get::<_, bool>(0),
            )?;
        let rollup_source = if use_rollups {
            "SELECT
                COALESCE(SUM(request_count),0) AS request_count,
                COALESCE(SUM(attempt_count),0) AS attempt_count,
                COALESCE(SUM(success_count),0) AS success_count,
                CASE WHEN COALESCE(SUM(unknown_usage_attempt_count),0)>0 AND COALESCE(SUM(input_tokens),0)=0 THEN NULL ELSE SUM(input_tokens) END AS input_tokens,
                CASE WHEN COALESCE(SUM(unknown_usage_attempt_count),0)>0 AND COALESCE(SUM(output_tokens),0)=0 THEN NULL ELSE SUM(output_tokens) END AS output_tokens,
                CASE WHEN COALESCE(SUM(cache_unknown_attempt_count),0)>0 THEN NULL ELSE SUM(cache_read_tokens) END AS cache_read_tokens,
                CASE WHEN COALESCE(SUM(cache_unknown_attempt_count),0)>0 THEN NULL ELSE SUM(cache_write_tokens) END AS cache_write_tokens,
                CASE WHEN COALESCE(SUM(unpriced_attempt_count),0)=COALESCE(SUM(attempt_count),0) THEN NULL ELSE SUM(cost_nano_usd) END AS cost_nano_usd,
                COALESCE(SUM(unknown_usage_attempt_count),0) AS unknown_usage_attempt_count,
                COALESCE(SUM(unpriced_attempt_count),0) AS unpriced_attempt_count,
                COALESCE(SUM(latency_sum_ms),0) AS latency_sum_ms,
                COALESCE(SUM(latency_sample_count),0) AS latency_sample_count,
                COALESCE(SUM(first_byte_sum_ms),0) AS first_byte_sum_ms,
                COALESCE(SUM(first_byte_sample_count),0) AS first_byte_sample_count,
                COALESCE(SUM(outcome_sample_count),0) AS outcome_sample_count,
                COALESCE(SUM(cache_unknown_attempt_count),0) AS cache_unknown_attempt_count,
                COALESCE(SUM(output_rate_token_sum),0) AS output_rate_token_sum,
               COALESCE(SUM(output_rate_duration_sum_ms),0) AS output_rate_duration_sum_ms,
                COALESCE(SUM(output_rate_sample_count),0) AS output_rate_sample_count
             FROM usage_daily_rollups
             WHERE usage_date < date('now')
               AND (?1 IS NULL OR tool_id=?1)
               AND (?2 IS NULL OR provider_id=?2)
               AND (?3 IS NULL OR requested_model=?3)
               AND (?4 IS NULL OR usage_date>=date(?4/1000,'unixepoch'))
               AND (?5 IS NULL OR usage_date<=date(?5/1000,'unixepoch'))
               AND (?6 IS NULL OR data_source=?6)"
        } else {
            "SELECT 0 AS request_count,0 AS attempt_count,0 AS success_count,NULL AS input_tokens,NULL AS output_tokens,NULL AS cache_read_tokens,NULL AS cache_write_tokens,NULL AS cost_nano_usd,0 AS unknown_usage_attempt_count,0 AS unpriced_attempt_count,0 AS latency_sum_ms,0 AS latency_sample_count,0 AS first_byte_sum_ms,0 AS first_byte_sample_count,0 AS outcome_sample_count,0 AS cache_unknown_attempt_count,0 AS output_rate_token_sum,0 AS output_rate_duration_sum_ms,0 AS output_rate_sample_count"
        };
        let marker_filter = if use_rollups {
            " AND NOT EXISTS (SELECT 1 FROM usage_archive_attempts archived WHERE archived.attempt_id=request_logs.attempt_id)"
        } else {
            ""
        };
        let summary_query = format!(
            "WITH rollup AS ({rollup_source}), filtered AS (
                SELECT request_id,is_final_attempt,
                    CASE request_outcome WHEN 'success' THEN 1 WHEN 'failure' THEN 0 WHEN 'unknown' THEN NULL WHEN 'cancelled' THEN NULL ELSE is_success END AS is_success,
                    input_tokens,output_tokens,cache_read_tokens,cache_write_tokens,cost_nano_usd,pricing_status,
                    request_latency_ms,request_first_byte_ms
                FROM request_logs
                WHERE (?1 IS NULL OR tool_id=?1) AND (?2 IS NULL OR provider_id=?2)
                  AND (?3 IS NULL OR requested_model=?3) AND (?4 IS NULL OR created_at>=?4)
                  AND (?5 IS NULL OR created_at<=?5) AND (?6 IS NULL OR data_source=?6){marker_filter}
            ), logical_requests AS (
                SELECT request_id,
                    MAX(CASE WHEN is_final_attempt=1 THEN is_success END) AS outcome,
                    MAX(CASE WHEN is_final_attempt=1 THEN request_latency_ms END) AS duration_ms,
                    MAX(CASE WHEN is_final_attempt=1 THEN request_first_byte_ms END) AS first_byte_ms,
                    (SELECT COUNT(*)=COUNT(output_tokens) FROM request_logs attempt WHERE attempt.request_id=filtered.request_id) AS output_known,
                    (SELECT SUM(output_tokens) FROM request_logs attempt WHERE attempt.request_id=filtered.request_id) AS output_tokens
                FROM filtered GROUP BY request_id HAVING MAX(is_final_attempt)=1
            ), current_metrics AS (
                SELECT
                    (SELECT COUNT(*) FROM logical_requests) AS request_count,COUNT(*) AS attempt_count,
                    (SELECT COUNT(*) FROM logical_requests WHERE outcome=1) AS success_count,
                    SUM(input_tokens) AS input_tokens,SUM(output_tokens) AS output_tokens,SUM(cache_read_tokens) AS cache_read_tokens,SUM(cache_write_tokens) AS cache_write_tokens,SUM(cost_nano_usd) AS cost_nano_usd,
                    COALESCE(SUM(CASE WHEN input_tokens IS NULL OR output_tokens IS NULL THEN 1 ELSE 0 END),0) AS unknown_usage_attempt_count,
                    COALESCE(SUM(CASE WHEN pricing_status='unpriced' THEN 1 ELSE 0 END),0) AS unpriced_attempt_count,
                    (SELECT SUM(duration_ms) FROM logical_requests) AS latency_sum_ms,(SELECT COUNT(duration_ms) FROM logical_requests) AS latency_sample_count,
                    (SELECT SUM(first_byte_ms) FROM logical_requests) AS first_byte_sum_ms,(SELECT COUNT(first_byte_ms) FROM logical_requests) AS first_byte_sample_count,
                    (SELECT COUNT(outcome) FROM logical_requests) AS outcome_sample_count,
                    COALESCE(SUM(CASE WHEN input_tokens IS NULL OR cache_read_tokens IS NULL THEN 1 ELSE 0 END),0) AS cache_unknown_attempt_count,
                    (SELECT SUM(CAST(output_tokens AS REAL)) FROM logical_requests WHERE output_known AND duration_ms>0) AS output_rate_token_sum,
                    (SELECT SUM(CAST(duration_ms AS REAL)) FROM logical_requests WHERE output_known AND duration_ms>0) AS output_rate_duration_sum_ms,
                    (SELECT COUNT(*) FROM logical_requests WHERE output_known AND duration_ms>0) AS output_rate_sample_count
                FROM filtered
            )
            SELECT
                r.request_count+c.request_count,r.attempt_count+c.attempt_count,r.success_count+c.success_count,
                CASE WHEN (r.input_tokens IS NULL AND c.input_tokens IS NULL) THEN NULL ELSE COALESCE(r.input_tokens,0)+COALESCE(c.input_tokens,0) END,
                CASE WHEN (r.output_tokens IS NULL AND c.output_tokens IS NULL) THEN NULL ELSE COALESCE(r.output_tokens,0)+COALESCE(c.output_tokens,0) END,
                CASE WHEN (r.attempt_count>0 AND r.cache_read_tokens IS NULL) OR c.cache_unknown_attempt_count>0 THEN NULL ELSE COALESCE(r.cache_read_tokens,0)+COALESCE(c.cache_read_tokens,0) END,
                CASE WHEN (r.attempt_count>0 AND r.cache_write_tokens IS NULL) OR c.cache_unknown_attempt_count>0 THEN NULL ELSE COALESCE(r.cache_write_tokens,0)+COALESCE(c.cache_write_tokens,0) END,
                CASE WHEN (r.input_tokens IS NULL AND c.input_tokens IS NULL) OR c.cache_unknown_attempt_count>0 THEN NULL ELSE COALESCE(r.input_tokens,0)+COALESCE(c.input_tokens,0) END,
                CASE WHEN r.unpriced_attempt_count+c.unpriced_attempt_count=r.attempt_count+c.attempt_count THEN NULL ELSE COALESCE(r.cost_nano_usd,0)+COALESCE(c.cost_nano_usd,0) END,
                r.unknown_usage_attempt_count+c.unknown_usage_attempt_count,
                r.unpriced_attempt_count+c.unpriced_attempt_count,
                CASE WHEN r.latency_sample_count+c.latency_sample_count=0 THEN NULL ELSE CAST(r.latency_sum_ms+COALESCE(c.latency_sum_ms,0) AS REAL)/(r.latency_sample_count+c.latency_sample_count) END,
                CASE WHEN r.first_byte_sample_count+c.first_byte_sample_count=0 THEN NULL ELSE CAST(r.first_byte_sum_ms+COALESCE(c.first_byte_sum_ms,0) AS REAL)/(r.first_byte_sample_count+c.first_byte_sample_count) END,
                r.outcome_sample_count+c.outcome_sample_count,
                (r.outcome_sample_count+c.outcome_sample_count)-(r.success_count+c.success_count),
                r.cache_unknown_attempt_count+c.cache_unknown_attempt_count,
                r.output_rate_token_sum+COALESCE(c.output_rate_token_sum,0),
                r.output_rate_duration_sum_ms+COALESCE(c.output_rate_duration_sum_ms,0),
                r.output_rate_sample_count+c.output_rate_sample_count
            FROM rollup r CROSS JOIN current_metrics c"
        );
        let values: (
            u64,
            u64,
            u64,
            Option<u64>,
            Option<u64>,
            Option<u64>,
            Option<u64>,
            Option<u64>,
            Option<u64>,
            u64,
            u64,
            Option<f64>,
            Option<f64>,
            u64,
            u64,
            u64,
            f64,
            f64,
            u64,
        ) = connection
            .query_row(
                &summary_query,
                params![
                    query.tool.as_ref().map(tool_id_string),
                    query.provider_id.map(|id| id.to_string()),
                    query.model_id,
                    query.from_utc,
                    query.to_utc,
                    query.data_source.map(UsageDataSource::as_str)
                ],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                        row.get(7)?,
                        row.get(8)?,
                        row.get(9)?,
                        row.get(10)?,
                        row.get(11)?,
                        row.get(12)?,
                        row.get(13)?,
                        row.get(14)?,
                        row.get(15)?,
                        row.get(16)?,
                        row.get(17)?,
                        row.get(18)?,
                    ))
                },
            )
            .map_err(CommandError::from)?;
        let (
            request_count,
            attempt_count,
            success_count,
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
            cache_input_tokens,
            cost_nano_usd,
            unknown_usage_attempt_count,
            unpriced_attempt_count,
            latency_average,
            first_byte_average,
            outcome_sample_count,
            failed_count,
            cache_unknown_count,
            rate_token_sum,
            rate_duration_sum,
            output_rate_sample_count,
        ) = values;
        let latency_average_ms = round_nonnegative_f64(latency_average, "延迟")?;
        let first_byte_average_ms = round_nonnegative_f64(first_byte_average, "首字节延迟")?;
        if !rate_token_sum.is_finite()
            || rate_token_sum < 0.0
            || !rate_duration_sum.is_finite()
            || rate_duration_sum < 0.0
        {
            return Err(CommandError::internal("输出速率聚合值无效"));
        }
        Ok(UsageSummaryView {
            request_count,
            attempt_count,
            success_count,
            failed_count,
            outcome_sample_count,
            failure_rate: (outcome_sample_count > 0)
                .then(|| failed_count as f64 / outcome_sample_count as f64),
            cache_hit_rate: cache_input_tokens
                .zip(cache_read_tokens)
                .and_then(|(input, cache)| {
                    let total = i128::from(input) + i128::from(cache);
                    (cache_unknown_count == 0 && total > 0).then(|| cache as f64 / total as f64)
                }),
            output_tokens_per_second: (rate_duration_sum > 0.0)
                .then(|| rate_token_sum * 1000.0 / rate_duration_sum),
            output_rate_sample_count,
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
            cost_nano_usd,
            unknown_usage_attempt_count,
            unpriced_attempt_count,
            latency_average_ms,
            first_byte_average_ms,
        })
    }
    pub fn usage_details(&self, query: &UsageQuery) -> Result<RequestLogPage, CommandError> {
        self.read_request_logs(query, None)
    }

    pub fn usage_request_detail(
        &self,
        attempt_id: Uuid,
    ) -> Result<UsageRequestDetailView, CommandError> {
        if attempt_id.is_nil() {
            return Err(CommandError::invalid("请求详情需要有效的尝试 ID"));
        }
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        // 入口和重试集合在同一只读快照查询，避免两次读取之间的清理改变归属。
        let transaction = connection.unchecked_transaction()?;
        let request_id: String = transaction
            .query_row(
                "SELECT request_id FROM request_logs WHERE attempt_id=?1",
                [attempt_id.to_string()],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| {
                CommandError::new(ErrorCode::NotFound, "请求明细不存在或已超过保留范围")
            })?;
        let mut statement = transaction.prepare("SELECT attempt_id,request_id,tool_id,data_source,session_id,provider_id,requested_model,actual_model,is_final_attempt,is_success,status_code,input_tokens,output_tokens,latency_ms,first_byte_ms,cost_nano_usd,pricing_status,error_code,error_summary,created_at,pricing_model,cache_read_tokens,cache_write_tokens,json_extract(pricing_snapshot_json,'$.reason'),request_outcome,request_error_code,attempt_number,dispatch_state,request_latency_ms,request_first_byte_ms FROM request_logs WHERE request_id=?1 ORDER BY attempt_number,created_at,attempt_id LIMIT 201")?;
        let attempt_list = statement
            .query_map([&request_id], read_log)?
            .collect::<Result<Vec<_>, _>>()?;
        if attempt_list.len() > 200 {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "请求尝试超过 200 条，无法完整展示",
            ));
        }
        let anchor = attempt_list
            .iter()
            .find(|item| item.attempt_id == attempt_id)
            .ok_or_else(|| CommandError::new(ErrorCode::ParseFailed, "请求详情入口不一致"))?;
        if attempt_list.iter().any(|item| {
            item.attempt_id.is_nil()
                || item.tool_id != anchor.tool_id
                || item.data_source != anchor.data_source
                || item.session_id != anchor.session_id
        }) {
            return Err(CommandError::new(
                ErrorCode::ParseFailed,
                "请求尝试归属不一致",
            ));
        }
        let has_final_attempt = attempt_list.iter().any(|item| item.is_final_attempt);
        let output_tokens_per_second =
            if attempt_list.iter().all(|item| item.output_tokens.is_some()) {
                let total_output_tokens = attempt_list
                    .iter()
                    .try_fold(0u64, |sum, item| sum.checked_add(item.output_tokens?));
                let mut final_attempt_iter =
                    attempt_list.iter().filter(|item| item.is_final_attempt);
                match (
                    total_output_tokens,
                    final_attempt_iter.next(),
                    final_attempt_iter.next(),
                ) {
                    (Some(total_output_tokens), Some(final_attempt), None)
                        if final_attempt
                            .request_latency_ms
                            .is_some_and(|value| value > 0) =>
                    {
                        final_attempt.request_latency_ms.map(|duration_ms| {
                            total_output_tokens as f64 * 1000.0 / duration_ms as f64
                        })
                    }
                    _ => None,
                }
            } else {
                None
            };
        Ok(UsageRequestDetailView {
            anchor_attempt_id: attempt_id,
            request_id,
            attempt_list,
            has_final_attempt,
            output_tokens_per_second,
        })
    }

    pub fn routing_logs(&self, query: &UsageQuery) -> Result<RequestLogPage, CommandError> {
        self.read_request_logs(query, Some("routing"))
    }

    fn read_request_logs(
        &self,
        query: &UsageQuery,
        data_source: Option<&str>,
    ) -> Result<RequestLogPage, CommandError> {
        query.validate()?;
        let offset = query
            .cursor
            .as_deref()
            .unwrap_or("0")
            .parse::<u32>()
            .map_err(|_| CommandError::invalid("用量分页游标无效"))?;
        let next_offset = offset
            .checked_add(query.limit)
            .ok_or_else(|| CommandError::invalid("用量分页游标超出范围"))?;
        let connection = self
            .connection
            .lock()
            .map_err(|_| CommandError::internal("数据库锁不可用"))?;
        let mut statement = connection.prepare("SELECT attempt_id,request_id,tool_id,data_source,session_id,provider_id,requested_model,actual_model,is_final_attempt,is_success,status_code,input_tokens,output_tokens,latency_ms,first_byte_ms,cost_nano_usd,pricing_status,error_code,error_summary,created_at,pricing_model,cache_read_tokens,cache_write_tokens,json_extract(pricing_snapshot_json,'$.reason'),request_outcome,request_error_code,attempt_number,dispatch_state,request_latency_ms,request_first_byte_ms FROM request_logs WHERE (?1 IS NULL OR tool_id=?1) AND (?2 IS NULL OR provider_id=?2) AND (?3 IS NULL OR requested_model=?3) AND (?4 IS NULL OR created_at>=?4) AND (?5 IS NULL OR created_at<=?5) AND (?8 IS NULL OR data_source=?8) AND (?9 IS NULL OR data_source=?9) ORDER BY created_at DESC,attempt_id DESC LIMIT ?6 OFFSET ?7")?;
        let item_list = statement
            .query_map(
                params![
                    query.tool.as_ref().map(tool_id_string),
                    query.provider_id.map(|id| id.to_string()),
                    query.model_id,
                    query.from_utc,
                    query.to_utc,
                    query.limit + 1,
                    offset,
                    data_source,
                    query.data_source.map(UsageDataSource::as_str)
                ],
                read_log,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        let has_more = item_list.len() > query.limit as usize;
        let items = item_list.into_iter().take(query.limit as usize).collect();
        let next_cursor = has_more.then(|| next_offset.to_string());
        Ok(Page {
            items,
            has_more,
            next_cursor,
        })
    }
}

fn read_log(row: &rusqlite::Row<'_>) -> rusqlite::Result<RequestLogView> {
    let attempt_id = Uuid::parse_str(&row.get::<_, String>(0)?).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })?;
    let optional_uuid = |index| -> rusqlite::Result<Option<Uuid>> {
        row.get::<_, Option<String>>(index)?
            .map(|value| {
                Uuid::parse_str(&value).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        index,
                        rusqlite::types::Type::Text,
                        Box::new(error),
                    )
                })
            })
            .transpose()
    };
    let tool_id = serde_json::from_value(serde_json::Value::String(row.get::<_, String>(2)?))
        .map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                2,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?;
    let optional_u64 = |index| -> rusqlite::Result<Option<u64>> {
        row.get::<_, Option<i64>>(index)?
            .map(|value| {
                u64::try_from(value).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        index,
                        rusqlite::types::Type::Integer,
                        Box::new(error),
                    )
                })
            })
            .transpose()
    };
    let optional_u16 = |index| -> rusqlite::Result<Option<u16>> {
        row.get::<_, Option<i64>>(index)?
            .map(|value| {
                u16::try_from(value).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        index,
                        rusqlite::types::Type::Integer,
                        Box::new(error),
                    )
                })
            })
            .transpose()
    };
    Ok(RequestLogView {
        attempt_id,
        request_id: row.get(1)?,
        tool_id,
        data_source: row.get(3)?,
        session_id: optional_uuid(4)?,
        provider_id: optional_uuid(5)?,
        requested_model: row.get(6)?,
        actual_model: row.get(7)?,
        pricing_model: row.get(20)?,
        is_final_attempt: row.get(8)?,
        is_success: row.get(9)?,
        request_outcome: row
            .get::<_, Option<String>>(24)?
            .map(|value| {
                serde_json::from_value(serde_json::Value::String(value)).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        24,
                        rusqlite::types::Type::Text,
                        Box::new(error),
                    )
                })
            })
            .transpose()?,
        request_error_code: row.get(25)?,
        attempt_number: row.get(26)?,
        dispatch_state: row.get(27)?,
        request_latency_ms: row.get(28)?,
        request_first_byte_ms: row.get(29)?,
        status_code: optional_u16(10)?,
        input_tokens: optional_u64(11)?,
        output_tokens: optional_u64(12)?,
        cache_read_tokens: row.get(21)?,
        cache_write_tokens: row.get(22)?,
        latency_ms: optional_u64(13)?,
        first_byte_ms: optional_u64(14)?,
        cost_nano_usd: optional_u64(15)?,
        pricing_status: row.get(16)?,
        pricing_reason: row.get(23)?,
        error_code: row.get(17)?,
        error_summary: row.get(18)?,
        created_at: row.get(19)?,
    })
}
fn tool_id_string(value: &ToolId) -> String {
    serde_json::to_value(value)
        .expect("ToolId 序列化")
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

const UTC_DAY_MILLIS: i64 = 86_400_000;

fn is_utc_day_start(timestamp: i64) -> bool {
    timestamp.rem_euclid(UTC_DAY_MILLIS) == 0
}

fn is_utc_day_end(timestamp: i64) -> bool {
    timestamp.rem_euclid(UTC_DAY_MILLIS) == UTC_DAY_MILLIS - 1
}
