use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, SeqAccess, Visitor},
};
use serde_json::{Map, Value};
use std::fmt;

// 原生 JSON.parse 允许最后一个同名键胜出；本投影拒绝歧义，避免重写时静默丢弃配置。
pub(crate) struct StrictJSON(pub Value);
impl<'de> Deserialize<'de> for StrictJSON {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct JSONVisitor;
        impl<'de> Visitor<'de> for JSONVisitor {
            type Value = StrictJSON;
            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("无重复键的 JSON")
            }
            fn visit_bool<E: serde::de::Error>(self, value: bool) -> Result<Self::Value, E> {
                Ok(StrictJSON(value.into()))
            }
            fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Self::Value, E> {
                Ok(StrictJSON(value.into()))
            }
            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
                Ok(StrictJSON(value.into()))
            }
            fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<Self::Value, E> {
                serde_json::Number::from_f64(value)
                    .map(|number| StrictJSON(Value::Number(number)))
                    .ok_or_else(|| E::custom("数字无效"))
            }
            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(StrictJSON(value.into()))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(StrictJSON(Value::Null))
            }
            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut sequence: A,
            ) -> Result<Self::Value, A::Error> {
                let mut value_list = Vec::new();
                while let Some(StrictJSON(value)) = sequence.next_element()? {
                    value_list.push(value);
                }
                Ok(StrictJSON(Value::Array(value_list)))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut source: A) -> Result<Self::Value, A::Error> {
                let mut object = Map::new();
                while let Some(key) = source.next_key::<String>()? {
                    if object.contains_key(&key) {
                        return Err(serde::de::Error::custom("重复 JSON 键"));
                    }
                    let StrictJSON(value) = source.next_value()?;
                    object.insert(key, value);
                }
                Ok(StrictJSON(Value::Object(object)))
            }
        }
        deserializer.deserialize_any(JSONVisitor)
    }
}
