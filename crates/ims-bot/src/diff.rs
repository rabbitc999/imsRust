//! 同库双跑灰度响应比对：归一化易变字段并输出中文差异描述。
//!
//! 只比对安全的只读请求，忽略时间戳、主键、令牌与运行标识等每次都会变化的字段，
//! 避免把正常的动态值误报为新旧后端行为差异。

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// 比对时忽略的易变字段名，大小写不敏感。
pub const VOLATILE_KEYS: &[&str] = &[
    "timestamp",
    "createdat",
    "updatedat",
    "id",
    "token",
    "requestid",
    "runid",
];

/// 单次响应比对结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffReport {
    /// 归一化后是否一致。
    pub same: bool,
    /// 中文差异描述列表。
    pub differences: Vec<String>,
}

/// 灰度比对累计计数。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiffStats {
    /// 已完成比对的请求数。
    pub total: usize,
    /// 结果一致的请求数。
    pub same: usize,
    /// 存在差异的请求数。
    pub diff: usize,
}

// ---- 归一化与差异 ----

/// 归一化响应：剔除易变字段并稳定对象键序，便于结构化比对。
pub fn normalize_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, child) in map {
                if is_volatile(key) {
                    continue;
                }
                out.insert(key.clone(), normalize_value(child));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(normalize_value).collect()),
        other => other.clone(),
    }
}

/// 对比归一化后的两个响应，返回中文差异描述；无差异时返回空列表。
pub fn diff_values(expected: &Value, actual: &Value) -> Vec<String> {
    let left = normalize_value(expected);
    let right = normalize_value(actual);
    let mut differences = Vec::new();
    collect_diffs(&left, &right, "响应内容", &mut differences);
    differences.truncate(20);
    differences
}

/// 只转发安全的只读路径，避免灰度比对触发写操作或高成本对话。
pub fn is_safe_read_path(method: &str, path: &str) -> bool {
    let method = method.trim().to_ascii_uppercase();
    if method != "GET" && method != "POST" {
        return false;
    }
    if !path.starts_with("/api/") || path.contains("..") || path.contains("//") {
        return false;
    }
    let lower = path.to_ascii_lowercase();
    /// 写操作与高成本对话路径片段，命中时禁止灰度转发。
    const FORBIDDEN: &[&str] = &[
        "/delete", "/remove", "/save", "/update", "/create", "/reset", "/import",
        "/upload", "/login", "/logout", "/chat/completions", "/chat/stream",
        "/cancel", "/clean", "/transfer",
    ];
    !FORBIDDEN.iter().any(|word| lower.contains(word))
}

// ---- 内部比对辅助 ----

/// 判断字段是否属于每次请求都会变化的易变字段。
fn is_volatile(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    VOLATILE_KEYS.contains(&lower.as_str())
}

/// 递归比对两个归一化 JSON 值，按路径收集中文差异描述。
fn collect_diffs(left: &Value, right: &Value, path: &str, out: &mut Vec<String>) {
    match (left, right) {
        (Value::Object(l), Value::Object(r)) => {
            for key in l.keys() {
                if !r.contains_key(key) {
                    out.push(format!("字段「{}」缺少内容", join_path(path, key)));
                }
            }
            for key in r.keys() {
                if !l.contains_key(key) {
                    out.push(format!("字段「{}」多出内容", join_path(path, key)));
                }
            }
            for (key, lval) in l {
                if let Some(rval) = r.get(key) {
                    collect_diffs(lval, rval, &join_path(path, key), out);
                }
            }
        }
        // ---- 数组长度与逐项递归比对 ----
        (Value::Array(l), Value::Array(r)) => {
            if l.len() != r.len() {
                out.push(format!("字段「{}」的条数不一致", path));
            }
            for (idx, (lval, rval)) in l.iter().zip(r.iter()).enumerate() {
                collect_diffs(lval, rval, &format!("{}[{}]", path, idx), out);
            }
        }
        // ---- 标量值差异与类型不一致判定 ----
        (Value::String(l), Value::String(r)) => {
            if l != r {
                out.push(format!("字段「{}」的值不一致", path));
            }
        }
        (Value::Number(l), Value::Number(r)) => {
            if l.to_string() != r.to_string() {
                out.push(format!("字段「{}」的值不一致", path));
            }
        }
        (Value::Bool(l), Value::Bool(r)) => {
            if l != r {
                out.push(format!("字段「{}」的值不一致", path));
            }
        }
        (Value::Null, Value::Null) => {}
        _ => out.push(format!("字段「{}」的内容类型不一致", path)),
    }
}

/// 拼接面向人的字段路径，根层级直接返回字段名。
fn join_path(base: &str, key: &str) -> String {
    if base == "响应内容" {
        key.to_string()
    } else {
        format!("{}.{}", base, key)
    }
}

/// 归一化、差异提取与只读路径判定的单元测试。
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 校验时间戳、主键与运行标识被忽略，业务字段差异可检出。
    #[test]
    fn ignores_volatile_keys_and_compares_business_fields() {
        let main = json!({
            "timestamp": 111,
            "data": {
                "id": "a",
                "createdAt": "2026-01-01 00:00:00",
                "rows": [{"name": "客户甲", "runId": "r1", "updatedAt": "x"}],
                "total": 1
            }
        });
        let legacy = json!({
            "timestamp": 999,
            "data": {
                "id": "b",
                "createdAt": "2026-02-02 00:00:00",
                "rows": [{"name": "客户甲", "runId": "r2", "updatedAt": "y"}],
                "total": 1
            }
        });
        assert!(diff_values(&main, &legacy).is_empty());
    }

    /// 校验差异描述使用业务语言且不泄漏 SQL 等技术词。
    #[test]
    fn reports_business_differences_in_chinese() {
        let main = json!({"data": {"total": 2, "rows": [{"name": "甲"}, {"name": "乙"}]}});
        let legacy = json!({"data": {"total": 1, "rows": [{"name": "甲"}]}});
        let diffs = diff_values(&main, &legacy);
        assert!(diffs.iter().any(|d| d.contains("total") && d.contains("不一致")));
        assert!(diffs.iter().any(|d| d.contains("rows") && d.contains("条数")));
        assert!(diffs.iter().all(|d| !d.contains("sql") && !d.contains("JSON")));
    }

    /// 校验仅允许安全的只读路径进入灰度比对。
    #[test]
    fn allows_only_safe_read_paths() {
        assert!(is_safe_read_path("GET", "/api/models/page?page=1"));
        assert!(is_safe_read_path("POST", "/api/stats/home"));
        assert!(!is_safe_read_path("DELETE", "/api/user/1"));
        assert!(!is_safe_read_path("POST", "/api/user/delete"));
        assert!(!is_safe_read_path("POST", "/api/v1/chat/completions"));
        assert!(!is_safe_read_path("GET", "/api/../etc/passwd"));
    }
}
