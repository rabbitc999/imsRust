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
use sqlx::mysql::MySqlValueRef;
use sqlx::postgres::{PgValueFormat, PgValueRef};
use sqlx::{Row, TypeInfo, ValueRef};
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
            // ---- 小数统一转字符串，避免 JSON 浮点造成精度损失 ----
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
            // ---- 日期与时间按固定格式输出 ----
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
            // ---- 二进制内容按 Base64 输出 ----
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
        // ---- 读取列类型信息并按 PostgreSQL 列类型分派解码 ----
        let type_info = v.type_info();
        let name = type_info.name();
        let value = match name {
            "VARCHAR" | "TEXT" | "BPCHAR" | "CHAR" | "NAME" | "CITEXT" => {
                Self::Str(decode_pg::<String>(v.clone())?)
            }
            "INT2" | "SMALLINT" => {
                Self::Int(i32::from(decode_pg::<i16>(v.clone())?))
            }
            "INT4" | "INT" | "INTEGER" => Self::Int(decode_pg::<i32>(v.clone())?),
            "INT8" | "BIGINT" => Self::Long(decode_pg::<i64>(v.clone())?),
            "NUMERIC" | "DECIMAL" => Self::Decimal(decode_pg::<Decimal>(v.clone())?),
            "FLOAT4" | "REAL" => {
                let f = decode_pg::<f32>(v.clone())?;
                Self::Decimal(parse_decoded_float(f.to_string())?)
            }
            "FLOAT8" | "DOUBLE PRECISION" => {
                let f = decode_pg::<f64>(v.clone())?;
                Self::Decimal(parse_decoded_float(f.to_string())?)
            }
            "BOOL" | "BOOLEAN" => Self::Bool(decode_pg::<bool>(v.clone())?),
            "DATE" => Self::Date(decode_pg::<NaiveDate>(v.clone())?),
            "TIMESTAMP" => Self::DateTime(decode_pg::<NaiveDateTime>(v.clone())?),
            "TIMESTAMPTZ" => {
                let dt = decode_pg::<chrono::DateTime<chrono::Utc>>(v.clone())?;
                Self::DateTime(dt.naive_utc())
            }
            "BYTEA" => Self::Bytes(decode_pg::<Vec<u8>>(v.clone())?),
            // ---- 未知类型的协议兜底 ----
            _ => {
                if v.format() == PgValueFormat::Text {
                    Self::Str(
                        v.as_str()
                            .map_err(|_| ApiError::internal("读取数据时遇到无法识别的内容"))?
                            .to_string(),
                    )
                } else {
                    return Err(ApiError::internal("读取数据时遇到无法识别的内容"));
                }
            }
        };
        Ok(value)
    }

    /// 依据 MySQL 返回的列类型信息动态解码，供元数据驱动的查询使用。
    ///
    /// 按驱动上报的列类型名分派解码；布尔列由 `TINYINT(1)` 承载，按整数读出后由
    /// [`SqlValue::to_json`] 还原为 JSON 布尔；未知类型退化为文本，避免把驱动细节暴露给用户。
    pub fn from_mysql_value(v: &MySqlValueRef<'_>) -> Result<Self, ApiError> {
        if v.is_null() {
            return Ok(Self::Null);
        }
        // ---- 读取列类型信息并按 MySQL 列类型分派解码 ----
        let type_info = v.type_info();
        let name = type_info.name();
        let value = match name {
            "TINYINT" => Self::Int(i32::from(decode_mysql::<i8>(v.clone())?)),
            "TINYINT UNSIGNED" => Self::Int(i32::from(decode_mysql::<u8>(v.clone())?)),
            "SMALLINT" | "YEAR" => Self::Int(i32::from(decode_mysql::<i16>(v.clone())?)),
            "SMALLINT UNSIGNED" => Self::Int(i32::from(decode_mysql::<u16>(v.clone())?)),
            "INT" | "MEDIUMINT" => Self::Int(decode_mysql::<i32>(v.clone())?),
            "INT UNSIGNED" | "MEDIUMINT UNSIGNED" => {
                Self::Long(i64::from(decode_mysql::<u32>(v.clone())?))
            }
            "BIGINT" => Self::Long(decode_mysql::<i64>(v.clone())?),
            "BIGINT UNSIGNED" => {
                let n = decode_mysql::<u64>(v.clone())?;
                i64::try_from(n).map(Self::Long).unwrap_or(Self::Str(n.to_string()))
            }
            "DECIMAL" | "NEWDECIMAL" => Self::Decimal(decode_mysql::<Decimal>(v.clone())?),
            "FLOAT" => {
                let f = decode_mysql::<f32>(v.clone())?;
                Self::Decimal(parse_decoded_float(f.to_string())?)
            }
            "DOUBLE" => {
                let f = decode_mysql::<f64>(v.clone())?;
                Self::Decimal(parse_decoded_float(f.to_string())?)
            }
            "DATE" => Self::Date(decode_mysql::<NaiveDate>(v.clone())?),
            "DATETIME" | "TIMESTAMP" => Self::DateTime(decode_mysql::<NaiveDateTime>(v.clone())?),
            "BLOB" | "TINYBLOB" | "MEDIUMBLOB" | "LONGBLOB" | "VARBINARY" | "BINARY" => {
                Self::Bytes(decode_mysql::<Vec<u8>>(v.clone())?)
            }
            _ => Self::Str(decode_mysql::<String>(v.clone())?),
        };
        Ok(value)
    }

    /// 依据 SQLite 行的存储类别动态解码：整数、浮点、文本与二进制四类存储值。
    ///
    /// SQLite 日期与时间统一按文本存储，小数按数值亲和存储；整数优先收敛为 32 位，
    /// 超出范围时保留 64 位，布尔由整数还原为 JSON 布尔。由于 SQLite 值引用不可克隆，
    /// 本方法先读取类型标签，再按标签通过行接口取对应 Rust 类型。
    pub fn from_sqlite_row(row: &sqlx::sqlite::SqliteRow, ordinal: usize) -> Result<Self, ApiError> {
        // ---- 读取类型标签与空值标记 ----
        let (is_null, kind) = {
            let raw = row
                .try_get_raw(ordinal)
                .map_err(|_| decode_error())?;
            (raw.is_null(), raw.type_info().name().to_string())
        };
        if is_null {
            return Ok(Self::Null);
        }
        // ---- 按 SQLite 存储类别分派解码 ----
        let value = match kind.as_str() {
            "INTEGER" => match row.try_get::<i32, _>(ordinal) {
                Ok(n) => Self::Int(n),
                Err(_) => Self::Long(row.try_get::<i64, _>(ordinal).map_err(|_| decode_error())?),
            },
            "REAL" => {
                let f = row.try_get::<f64, _>(ordinal).map_err(|_| decode_error())?;
                Self::Decimal(parse_decoded_float(f.to_string())?)
            }
            "TEXT" => Self::Str(row.try_get::<String, _>(ordinal).map_err(|_| decode_error())?),
            "BLOB" => Self::Bytes(row.try_get::<Vec<u8>, _>(ordinal).map_err(|_| decode_error())?),
            _ => Self::Str(row.try_get::<String, _>(ordinal).map_err(|_| decode_error())?),
        };
        Ok(value)
    }
}

// ---- 各驱动动态解码辅助 ----

/// 统一解码错误：只返回业务语言提示，不暴露驱动或列类型名。
fn decode_error() -> ApiError {
    ApiError::internal("读取数据时遇到无法识别的内容")
}

/// 把浮点数列值转成十进制小数，避免浮点显示误差。
fn parse_decoded_float(text: String) -> Result<Decimal, ApiError> {
    Decimal::from_str(&text).map_err(|_| decode_error())
}

/// 按 PostgreSQL 驱动解码指定 Rust 类型。
fn decode_pg<'r, T: Decode<'r, sqlx::Postgres>>(v: PgValueRef<'r>) -> Result<T, ApiError> {
    T::decode(v).map_err(|_| decode_error())
}

/// 按 MySQL 驱动解码指定 Rust 类型。
fn decode_mysql<'r, T: Decode<'r, sqlx::MySql>>(v: MySqlValueRef<'r>) -> Result<T, ApiError> {
    T::decode(v).map_err(|_| decode_error())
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
