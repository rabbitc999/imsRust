//! 数据库值与 JSON 值之间的双向转换。
//!
//! 请求参数统一是 `serde_json::Value`，落库前按字段的 `RustType` 归一成 [`SqlValue`]，
//! 查询结果再按同一份 `RustType` 转回 JSON。日期固定输出 `yyyy-MM-dd` 与
//! `yyyy-MM-dd HH:mm:ss`，小数固定输出文本，避免浮点精度丢失；二进制统一用标准
//! Base64 文本呈现，与旧版前端的图像字段约定一致。

use base64::Engine;
use chrono::{NaiveDate, NaiveDateTime};
use ims_common::error::ApiError;
use ims_common::meta::RustType;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use serde_json::{Number, Value};
use sqlx::decode::Decode;
use sqlx::postgres::{PgValueFormat, PgValueRef};
use sqlx::{TypeInfo, ValueRef};
use std::str::FromStr;

/// 一次 SQL 绑定所能承载的强类型值。
///
/// `Null` 不携带类型信息，绑定时交给 PostgreSQL 按目标列推断，因此可写入任意可空列。
#[derive(Debug, Clone, PartialEq)]
pub enum SqlValue {
    Null,
    Str(String),
    Int(i32),
    Long(i64),
    Decimal(Decimal),
    Bool(bool),
    Date(NaiveDate),
    DateTime(NaiveDateTime),
    Bytes(Vec<u8>),
}

/// 负责 JSON 入参、数据库原生值与对外 JSON 三种形态之间的转换。
impl SqlValue {
    /// 把请求里的原始 JSON 值按字段语义类型转成可绑定的数据库值。
    ///
    /// 空串与 `null` 统一视为空值，与旧版 `ValueConverter.parse` 对表单空值的处理一致；
    /// 转换失败只返回业务语言提示，不暴露类型名或 SQL 片段。
    pub fn from_json(raw: &Value, rust: RustType) -> Result<Self, ApiError> {
        if raw.is_null() {
            return Ok(Self::Null);
        }
        // ---- 空值与文本归一 ----
        // 字符串先取 trim 后的文本；空文本按空值处理。
        let text = match raw {
            Value::String(s) => Some(s.trim().to_string()),
            Value::Bool(b) => Some(b.to_string()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        };
        if text.as_deref().is_some_and(|s| s.is_empty()) {
            return Ok(Self::Null);
        }
        let source = text.as_deref().unwrap_or("");
        // ---- 按字段承载类型转换并校验范围 ----
        match rust {
            RustType::Str | RustType::Enum => Ok(Self::Str(source.to_string())),
            RustType::Int => {
                let n = parse_i64(source)?;
                let v = i32::try_from(n)
                    .map_err(|_| ApiError::bad_request("数值超出允许范围"))?;
                Ok(Self::Int(v))
            }
            RustType::Long => Ok(Self::Long(parse_i64(source)?)),
            RustType::Decimal => {
                let d = Decimal::from_str(source)
                    .map_err(|_| ApiError::bad_request("金额或数值格式不正确"))?;
                Ok(Self::Decimal(d))
            }
            RustType::Bool => Ok(Self::Bool(parse_bool(source)?)),
            RustType::Date => Ok(Self::Date(parse_date(source)?)),
            RustType::DateTime => Ok(Self::DateTime(parse_datetime(source)?)),
            RustType::Bytes => {
                // ---- 字节数组与 Data URL Base64 兼容 ----
                // 兼容前端直接传字节数组，以及带 Data URL 前缀的 Base64 文本。
                if let Value::Array(items) = raw {
                    let mut bytes = Vec::with_capacity(items.len());
                    for item in items {
                        let n = item
                            .as_u64()
                            .ok_or_else(|| ApiError::bad_request("图像内容格式不正确"))?;
                        let b = u8::try_from(n)
                            .map_err(|_| ApiError::bad_request("图像内容格式不正确"))?;
                        bytes.push(b);
                    }
                    return Ok(Self::Bytes(bytes));
                }
                let clean = source
                    .split_once(',')
                    .map(|(_, rest)| rest)
                    .unwrap_or(source);
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(clean)
                    .map_err(|_| ApiError::bad_request("图像内容格式不正确"))?;
                Ok(Self::Bytes(bytes))
            }
        }
    }

    /// 按字段的 `RustType` 把数据库值转成对外的 JSON 值。
    ///
    /// 聚合或表达式列的声明类型可能与底层列类型不完全一致，这里按目标类型做宽容转换，
    /// 例如 `COUNT(*)` 返回的 `NUMERIC` 也能按 `RustType::Long` 输出整数。
    pub fn to_json(&self, rust: RustType) -> Value {
        if matches!(self, Self::Null) {
            return Value::Null;
        }
        // ---- 按承载类型分别转换 ----
        match rust {
            RustType::Str | RustType::Enum => Value::String(self.as_text()),
            RustType::Int => match self {
                Self::Int(v) => Value::Number(Number::from(*v)),
                Self::Long(v) => i32::try_from(*v)
                    .map(|n| Value::Number(Number::from(n)))
                    .unwrap_or_else(|_| Value::Number(Number::from(*v))),
                Self::Decimal(v) => v
                    .to_i32()
                    .map(|n| Value::Number(Number::from(n)))
                    .unwrap_or_else(|| Value::String(v.to_string())),
                _ => Value::String(self.as_text()),
            },
            RustType::Long => match self {
                Self::Int(v) => Value::Number(Number::from(i64::from(*v))),
                Self::Long(v) => Value::Number(Number::from(*v)),
                Self::Decimal(v) => v
                    .to_i64()
                    .map(|n| Value::Number(Number::from(n)))
                    .unwrap_or_else(|| Value::String(v.to_string())),
                _ => Value::String(self.as_text()),
            },
            RustType::Decimal => {
                let d = match self {
                    Self::Decimal(v) => *v,
                    Self::Int(v) => Decimal::from(*v),
                    Self::Long(v) => Decimal::from(*v),
                    _ => return Value::String(self.as_text()),
                };
                // 小数用字符串输出，避免 JSON 浮点造成精度损失。
                Value::String(d.to_string())
            }
            RustType::Bool => match self {
                Self::Bool(v) => Value::Bool(*v),
                Self::Int(v) => Value::Bool(*v != 0),
                Self::Long(v) => Value::Bool(*v != 0),
                _ => Value::String(self.as_text()),
            },
            RustType::Date => match self {
                Self::Date(v) => Value::String(v.format("%Y-%m-%d").to_string()),
                Self::DateTime(v) => Value::String(v.format("%Y-%m-%d").to_string()),
                _ => Value::String(self.as_text()),
            },
            RustType::DateTime => match self {
                Self::DateTime(v) => Value::String(v.format("%Y-%m-%d %H:%M:%S").to_string()),
                Self::Date(v) => Value::String(format!("{} 00:00:00", v.format("%Y-%m-%d"))),
                _ => Value::String(self.as_text()),
            },
            RustType::Bytes => match self {
                Self::Bytes(v) => Value::String(
                    base64::engine::general_purpose::STANDARD.encode(v),
                ),
                _ => Value::String(self.as_text()),
            },
        }
    }

    /// 取值的纯文本形态，仅用于模糊匹配、IN 列表与条件拼装时的参数值。
    pub fn as_text(&self) -> String {
        match self {
            Self::Null => String::new(),
            Self::Str(v) => v.clone(),
            Self::Int(v) => v.to_string(),
            Self::Long(v) => v.to_string(),
            Self::Decimal(v) => v.to_string(),
            Self::Bool(v) => v.to_string(),
            Self::Date(v) => v.format("%Y-%m-%d").to_string(),
            Self::DateTime(v) => v.format("%Y-%m-%d %H:%M:%S").to_string(),
            Self::Bytes(v) => base64::engine::general_purpose::STANDARD.encode(v),
        }
    }

    /// 判断是否为需要触发非空校验的空值。
    pub fn is_blank(&self) -> bool {
        match self {
            Self::Null => true,
            Self::Str(s) => s.trim().is_empty(),
            _ => false,
        }
    }

    /// 依据 PostgreSQL 返回的列类型信息动态解码，供元数据驱动的查询使用。
    ///
    /// 只处理系统实际使用的列类型；未知类型在文本协议下退化为字符串，
    /// 二进制协议下返回业务错误，避免把驱动错误透给最终用户。
    pub fn from_pg_value(v: &PgValueRef<'_>) -> Result<Self, ApiError> {
        if v.is_null() {
            return Ok(Self::Null);
        }
        // ---- 读取列类型信息并准备统一解码错误 ----
        let type_info = v.type_info();
        let name = type_info.name();
        let decode_err = |_| ApiError::internal("读取数据时遇到无法识别的内容");
        // ---- 按 PostgreSQL 列类型分派解码 ----
        let value = match name {
            "VARCHAR" | "TEXT" | "BPCHAR" | "CHAR" | "NAME" | "CITEXT" => {
                Self::Str(String::decode(v.clone()).map_err(decode_err)?)
            }
            "INT2" | "SMALLINT" => {
                Self::Int(i32::from(i16::decode(v.clone()).map_err(decode_err)?))
            }
            "INT4" | "INT" | "INTEGER" => Self::Int(i32::decode(v.clone()).map_err(decode_err)?),
            "INT8" | "BIGINT" => Self::Long(i64::decode(v.clone()).map_err(decode_err)?),
            "NUMERIC" | "DECIMAL" => {
                Self::Decimal(Decimal::decode(v.clone()).map_err(decode_err)?)
            }
            "FLOAT4" | "REAL" => {
                let f = f32::decode(v.clone()).map_err(decode_err)?;
                Self::Decimal(Decimal::from_str(&f.to_string()).map_err(|_| {
                    ApiError::internal("读取数据时遇到无法识别的内容")
                })?)
            }
            "FLOAT8" | "DOUBLE PRECISION" => {
                let f = f64::decode(v.clone()).map_err(decode_err)?;
                Self::Decimal(Decimal::from_str(&f.to_string()).map_err(|_| {
                    ApiError::internal("读取数据时遇到无法识别的内容")
                })?)
            }
            "BOOL" | "BOOLEAN" => Self::Bool(bool::decode(v.clone()).map_err(decode_err)?),
            "DATE" => Self::Date(NaiveDate::decode(v.clone()).map_err(decode_err)?),
            "TIMESTAMP" => {
                Self::DateTime(NaiveDateTime::decode(v.clone()).map_err(decode_err)?)
            }
            "TIMESTAMPTZ" => {
                let dt = chrono::DateTime::<chrono::Utc>::decode(v.clone())
                    .map_err(decode_err)?;
                Self::DateTime(dt.naive_utc())
            }
            "BYTEA" => Self::Bytes(Vec::<u8>::decode(v.clone()).map_err(decode_err)?),
            // ---- 未知类型的协议兜底 ----
            _ => {
                if v.format() == PgValueFormat::Text {
                    Self::Str(v.as_str().map_err(decode_err)?.to_string())
                } else {
                    return Err(ApiError::internal("读取数据时遇到无法识别的内容"));
                }
            }
        };
        Ok(value)
    }
}

// ---- 解析细节 ----

/// 解析整数文本，失败统一返回中文业务提示。
fn parse_i64(source: &str) -> Result<i64, ApiError> {
    source
        .parse::<i64>()
        .map_err(|_| ApiError::bad_request("数值格式不正确"))
}

/// 兼容布尔、数字与中英文「是/否」写法。
fn parse_bool(source: &str) -> Result<bool, ApiError> {
    match source.to_ascii_lowercase().as_str() {
        "true" | "1" | "on" | "yes" | "是" => Ok(true),
        "false" | "0" | "off" | "no" | "否" => Ok(false),
        _ => Err(ApiError::bad_request("是否选项的值不正确")),
    }
}

/// 依次尝试常见日期写法，也接受日期时间并截取日期部分。
fn parse_date(source: &str) -> Result<NaiveDate, ApiError> {
    for format in ["%Y-%m-%d", "%Y/%m/%d", "%Y%m%d", "%Y年%m月%d日"] {
        if let Ok(date) = NaiveDate::parse_from_str(source, format) {
            return Ok(date);
        }
    }
    if let Ok(dt) = parse_datetime(source) {
        return Ok(dt.date());
    }
    Err(ApiError::bad_request("日期格式不正确，请使用年-月-日"))
}

/// 依次尝试常见日期时间写法与 RFC3339，纯日期按零点补齐。
fn parse_datetime(source: &str) -> Result<NaiveDateTime, ApiError> {
    for format in [
        "%Y-%m-%d %H:%M:%S",
        "%Y/%m/%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(source, format) {
            return Ok(dt);
        }
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(source) {
        return Ok(dt.naive_local());
    }
    if let Ok(date) = parse_date(source) {
        return Ok(date.and_hms_opt(0, 0, 0).unwrap_or_default());
    }
    Err(ApiError::bad_request("日期时间格式不正确"))
}
