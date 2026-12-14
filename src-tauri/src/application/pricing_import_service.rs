use crate::{
    domain::{CommandError, ErrorCode, pricing_import::*},
    platform::filesystem::sha256_bytes,
};
use futures_util::StreamExt;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap},
    sync::Mutex,
    time::Duration,
};
use tokio::sync::watch;
use uuid::Uuid;

pub use crate::domain::pricing_import::MODELS_DEV_URL;
const MAX_CATALOG_BYTES: usize = 32 * 1024 * 1024;

#[derive(Default)]
pub struct PricingImporter {
    download_map: Mutex<HashMap<Uuid, watch::Sender<bool>>>,
}

impl PricingImporter {
    pub async fn download(&self, operation_id: Uuid) -> Result<Vec<u8>, CommandError> {
        let (sender, mut receiver) = watch::channel(false);
        {
            let mut download_map = self
                .download_map
                .lock()
                .map_err(|_| CommandError::internal("价格下载状态不可用"))?;
            if download_map.contains_key(&operation_id) {
                return Err(CommandError::new(
                    ErrorCode::OperationInProgress,
                    "本次价格下载仍在进行",
                ));
            }
            if download_map.len() >= 2 {
                return Err(CommandError::new(ErrorCode::LockBusy, "价格下载任务已满"));
            }
            download_map.insert(operation_id, sender);
        }
        let result = tokio::select! {
            _=receiver.changed()=>Err(CommandError::new(ErrorCode::Cancelled,"价格下载已取消，未修改价格")),
            result=Self::fetch_catalog()=>result,
        };
        self.download_map
            .lock()
            .map_err(|_| CommandError::internal("价格下载状态不可用"))?
            .remove(&operation_id);
        result
    }

    async fn fetch_catalog() -> Result<Vec<u8>, CommandError> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|_| CommandError::internal("无法初始化价格下载"))?;
        let response = client
            .get(MODELS_DEV_URL)
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|error| {
                CommandError::new(
                    if error.is_timeout() {
                        ErrorCode::UpstreamTimeout
                    } else {
                        ErrorCode::UpstreamUnavailable
                    },
                    "价格数据下载失败，请稍后重试",
                )
            })?;
        if !response.status().is_success() {
            return Err(CommandError::new(
                ErrorCode::UpstreamRejected,
                "价格来源返回失败状态，未修改价格",
            ));
        }
        if response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .map(str::trim)
            != Some("application/json")
        {
            return Err(CommandError::new(
                ErrorCode::UnsupportedFormat,
                "价格来源格式不是 JSON",
            ));
        }
        if response
            .content_length()
            .is_some_and(|size| size > MAX_CATALOG_BYTES as u64)
        {
            return Err(CommandError::new(
                ErrorCode::BodyTooLarge,
                "价格数据超过 32 MiB",
            ));
        }
        let mut stream = response.bytes_stream();
        let mut byte_array = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| {
                CommandError::new(ErrorCode::UpstreamUnavailable, "价格下载中断，未修改价格")
            })?;
            if byte_array.len().saturating_add(chunk.len()) > MAX_CATALOG_BYTES {
                return Err(CommandError::new(
                    ErrorCode::BodyTooLarge,
                    "价格数据超过 32 MiB",
                ));
            }
            byte_array.extend_from_slice(&chunk);
        }
        Ok(byte_array)
    }

    pub fn cancel(&self, operation_id: Uuid) -> Result<bool, CommandError> {
        let download_map = self
            .download_map
            .lock()
            .map_err(|_| CommandError::internal("价格下载状态不可用"))?;
        Ok(download_map
            .get(&operation_id)
            .is_some_and(|sender| sender.send(true).is_ok()))
    }
}

#[derive(Deserialize)]
#[serde(transparent)]
struct SourceCatalog(#[serde(deserialize_with = "unique_map")] BTreeMap<String, SourceProvider>);
#[derive(Deserialize)]
struct SourceProvider {
    #[serde(deserialize_with = "unique_map")]
    models: BTreeMap<String, SourceModel>,
}
#[derive(Deserialize)]
#[serde(transparent)]
struct SourceCost(#[serde(deserialize_with = "unique_map")] BTreeMap<String, serde_json::Value>);
#[derive(Deserialize)]
struct SourceModel {
    id: String,
    name: String,
    cost: Option<SourceCost>,
}

fn unique_map<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, T>, D::Error> {
    struct MapVisitor<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for MapVisitor<T> {
        type Value = BTreeMap<String, T>;
        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("不含重复字段的对象")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut access: A,
        ) -> Result<Self::Value, A::Error> {
            let mut entry_map = BTreeMap::new();
            while let Some((key, value)) = access.next_entry::<String, T>()? {
                if entry_map.insert(key, value).is_some() {
                    return Err(serde::de::Error::custom("重复字段"));
                }
            }
            Ok(entry_map)
        }
    }
    deserializer.deserialize_map(MapVisitor(std::marker::PhantomData))
}

pub fn parse_catalog(
    operation_id: Uuid,
    byte_array: &[u8],
) -> Result<PriceImportPreview, CommandError> {
    if byte_array.len() > MAX_CATALOG_BYTES {
        return Err(CommandError::new(
            ErrorCode::BodyTooLarge,
            "价格数据超过 32 MiB",
        ));
    }
    let SourceCatalog(provider_map) = serde_json::from_slice(byte_array).map_err(|_| {
        CommandError::new(
            ErrorCode::UnsupportedFormat,
            "models.dev 数据结构不兼容或包含重复字段",
        )
    })?;
    if provider_map.is_empty() || provider_map.len() > 1000 {
        return Err(CommandError::invalid("价格来源数量无效"));
    }
    let mut candidate_list = Vec::new();
    for (source_provider_id, provider) in provider_map {
        if !valid_id(&source_provider_id) {
            return Err(CommandError::invalid("价格来源标识无效"));
        }
        for (model_key, model) in provider.models {
            if candidate_list.len() >= 20_000 {
                return Err(CommandError::new(
                    ErrorCode::BodyTooLarge,
                    "价格模型数量超过 20,000",
                ));
            }
            let display_name = model.name.trim();
            if model_key != model.id || !valid_id(&model.id) || !valid_id(display_name) {
                return Err(CommandError::invalid("价格模型标识或名称无效"));
            }
            let mut candidate = PriceImportCandidate {
                source_provider_id: source_provider_id.clone(),
                model_id: model.id,
                display_name: display_name.to_owned(),
                input_price_nano_usd: None,
                output_price_nano_usd: None,
                cache_read_price_nano_usd: None,
                cache_write_price_nano_usd: None,
                state: PriceImportState::Ready,
                reason: None,
                local_revision: None,
            };
            match model.cost {
                None => {
                    candidate.state = PriceImportState::Unsupported;
                    candidate.reason = Some("来源未提供价格".into());
                }
                Some(SourceCost(cost_map)) => {
                    if cost_map.iter().any(|(key, value)| {
                        !matches!(
                            key.as_str(),
                            "input" | "output" | "cache_read" | "cache_write"
                        ) && !value.is_null()
                    }) {
                        candidate.state = PriceImportState::Unsupported;
                        candidate.reason =
                            Some("包含分档、音频或其他尚不能完整表达的计价规则".into());
                    } else {
                        let parsed = (|| {
                            Ok::<_, CommandError>([
                                parse_price(cost_map.get("input"))?,
                                parse_price(cost_map.get("output"))?,
                                parse_price(cost_map.get("cache_read"))?,
                                parse_price(cost_map.get("cache_write"))?,
                            ])
                        })();
                        match parsed {
                            Ok([input, output, cache_read, cache_write])
                                if input.is_some()
                                    || output.is_some()
                                    || cache_read.is_some()
                                    || cache_write.is_some() =>
                            {
                                candidate.input_price_nano_usd = input;
                                candidate.output_price_nano_usd = output;
                                candidate.cache_read_price_nano_usd = cache_read;
                                candidate.cache_write_price_nano_usd = cache_write;
                            }
                            _ => {
                                candidate.state = PriceImportState::Unsupported;
                                candidate.reason =
                                    Some("价格缺失、非法、精度超限或超出整数范围".into());
                            }
                        }
                    }
                }
            }
            candidate_list.push(candidate);
        }
    }
    if candidate_list.is_empty() {
        return Err(CommandError::invalid("来源没有模型价格"));
    }
    Ok(PriceImportPreview {
        operation_id,
        source_url: MODELS_DEV_URL.into(),
        source_hash: sha256_bytes(byte_array),
        fetched_at: crate::domain::unix_millis()?,
        candidate_list,
    })
}

fn valid_id(value: &str) -> bool {
    !value.trim().is_empty()
        && value.trim() == value
        && value.chars().count() <= 200
        && !value.chars().any(char::is_control)
}

fn parse_price(value: Option<&serde_json::Value>) -> Result<Option<u64>, CommandError> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(None);
    };
    let number = value
        .as_number()
        .ok_or_else(|| CommandError::invalid("价格不是数字"))?
        .to_string();
    if number.starts_with('-') {
        return Err(CommandError::invalid("价格不能为负值"));
    }
    let (mantissa, exponent) = match number.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (
            mantissa,
            exponent
                .parse::<i32>()
                .map_err(|_| CommandError::invalid("价格指数无效"))?,
        ),
        None => (number.as_str(), 0),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let mut digit_text = format!("{whole}{fraction}")
        .trim_start_matches('0')
        .to_owned();
    if digit_text.is_empty() {
        return Ok(Some(0));
    }
    let scale = 9i64 + i64::from(exponent) - fraction.len() as i64;
    if scale < 0 {
        let remove_count =
            usize::try_from(-scale).map_err(|_| CommandError::invalid("价格精度无效"))?;
        if remove_count > digit_text.len()
            || !digit_text[digit_text.len() - remove_count..]
                .bytes()
                .all(|byte| byte == b'0')
        {
            return Err(CommandError::invalid("价格超过纳美元精度"));
        }
        digit_text.truncate(digit_text.len() - remove_count);
    } else {
        if scale > 19 || digit_text.len() + scale as usize > 19 {
            return Err(CommandError::invalid("价格超出整数范围"));
        }
        digit_text.extend(std::iter::repeat_n('0', scale as usize));
    }
    let price = digit_text
        .parse::<u64>()
        .map_err(|_| CommandError::invalid("价格超出整数范围"))?;
    if price > i64::MAX as u64 {
        return Err(CommandError::invalid("价格超出 SQLite 范围"));
    }
    Ok(Some(price))
}
