//! 多语言字符串目录：把项目名称与界面显示文案从源码中解耦，供三端共用。
//!
//! 目录真相源为 `i18n/zh_cn.toml` 与 `i18n/en_us.toml`，可按 `[i18n].locale`
//! 与环境 `IMS_LOCALE` 切换；新增语言只需在目录中增加 `{locale}.toml`。
//! 目录文件缺失或个别键缺失时回退到内置默认目录，不中断服务运行。

// 生产构建禁止直接 panic 与解包，要求转为中文业务错误或兜底值；测试代码保留断言式写法。
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented
    )
)]

use std::collections::BTreeMap;
use std::path::Path;
use thiserror::Error;

#[cfg(test)]
mod tests;

/// 默认语言，同时作为兜底语言包。
pub const DEFAULT_LOCALE: &str = "zh_cn";

/// 编译期嵌入的中文默认目录，保证单独部署二进制时仍有完整文案。
pub const EMBEDDED_ZH_CN: &str = include_str!("../../../i18n/zh_cn.toml");

/// 字符串目录加载过程中产生的错误。
#[derive(Debug, Error)]
pub enum I18nError {
    /// 语言标识不合法，可能引起路径穿越。
    #[error("语言标识「{0}」不合法，仅支持字母、数字与下划线")]
    InvalidLocale(String),
    /// 语言包文件存在但无法读取。
    #[error("读取语言包「{path}」失败：{detail}")]
    ReadFailed { path: String, detail: String },
    /// 语言包文件语法错误。
    #[error("语言包「{path}」格式不正确：{detail}")]
    ParseFailed { path: String, detail: String },
}

/// 已加载的字符串目录。
#[derive(Debug, Clone)]
pub struct StringCatalog {
    locale: String,
    entries: BTreeMap<String, String>,
    defaults: BTreeMap<String, String>,
    source: String,
}

/// 默认使用编译期内置的中文目录。
impl Default for StringCatalog {
    /// 提供仅含内置中文文案的默认目录实例。
    fn default() -> Self {
        Self::embedded()
    }
}

// ---- 目录查询与加载 ----
/// 目录加载、查询与占位符渲染。
impl StringCatalog {
    /// 使用编译期内置的中文默认目录构造实例。
    pub fn embedded() -> Self {
        let defaults = parse_catalog(EMBEDDED_ZH_CN, "内置中文目录")
            .unwrap_or_default();
        Self {
            locale: DEFAULT_LOCALE.to_string(),
            entries: defaults.clone(),
            defaults,
            source: "内置中文目录".to_string(),
        }
    }

    /// 从指定目录加载语言包；`fallback_locale` 用于补齐当前语言缺失的键。
    ///
    /// 目录不存在时回退到内置中文目录；指定语言文件不存在时回退到兜底语言与内置目录。
    pub fn load(
        dir: &Path,
        locale: &str,
        fallback_locale: &str,
    ) -> Result<Self, I18nError> {
        // ---- 规范化语言标识 ----
        let locale = normalize_locale(locale)?;
        let fallback = normalize_locale(fallback_locale)?;
        // ---- 内置中文目录作为最底层兜底 ----
        let mut defaults = parse_catalog(EMBEDDED_ZH_CN, "内置中文目录")
            .unwrap_or_default();

        // ---- 兜底语言包叠加到内置目录 ----
        let mut fallback_entries = defaults.clone();
        let fallback_path = dir.join(format!("{}.toml", fallback));
        if fallback_path.is_file() {
            let text = read_text(&fallback_path)?;
            let parsed = parse_catalog(&text, &fallback_path.display().to_string())?;
            fallback_entries.extend(parsed);
        }
        defaults = fallback_entries.clone();

        // ---- 目标语言包叠加，缺失键保留兜底值 ----
        let locale_path = dir.join(format!("{}.toml", locale));
        let mut source = format!("内置中文目录 + 兜底语言 {}", fallback);
        let mut entries = fallback_entries;
        if locale_path.is_file() {
            let text = read_text(&locale_path)?;
            let parsed = parse_catalog(&text, &locale_path.display().to_string())?;
            entries.extend(parsed);
            source = locale_path.display().to_string();
        }

        Ok(Self {
            locale,
            entries,
            defaults,
            source,
        })
    }

    /// 当前语言标识。
    pub fn locale(&self) -> &str {
        &self.locale
    }

    /// 当前语言包来源，便于运维日志排查。
    pub fn source(&self) -> &str {
        &self.source
    }

    /// 获取当前语言或内置默认目录中对应键的值。
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries
            .get(key)
            .or_else(|| self.defaults.get(key))
            .map(String::as_str)
    }

    /// 读取文案；缺失时返回键名本身，不产生空字符串。
    pub fn t(&self, key: &str) -> String {
        self.get(key).unwrap_or(key).to_string()
    }

    /// 读取文案；缺失时使用调用方给定的兜底值。
    pub fn t_or(&self, key: &str, fallback: &str) -> String {
        self.get(key).unwrap_or(fallback).to_string()
    }

    /// 读取文案并替换 `{name}` 形式的占位符；未提供的占位符保持原样。
    pub fn t_with(&self, key: &str, vars: &[(&str, &str)]) -> String {
        render_vars(&self.t(key), vars)
    }

    /// 项目名称，供品牌信息与日志装配复用。
    pub fn project_name(&self) -> String {
        self.t("project.name")
    }

    /// 智能助手显示名称，供提示词模板变量复用。
    pub fn assistant_name(&self) -> String {
        self.t("assistant.name")
    }

    /// 扁平化字典，供公开接口下发给前端。
    pub fn as_map(&self) -> &BTreeMap<String, String> {
        &self.entries
    }

    /// 条目数量。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 目录是否为空。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// 扫描目录中可用的语言包标识，始终包含默认语言。
pub fn available_locales(dir: &Path) -> Vec<String> {
    let mut names = vec![DEFAULT_LOCALE.to_string()];
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("toml") {
                continue;
            }
            if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                if let Ok(locale) = normalize_locale(stem) {
                    names.push(locale);
                }
            }
        }
    }
    names.sort();
    names.dedup();
    names
}

/// 校验并规范化语言标识，禁止路径分隔符与越界字符。
pub fn normalize_locale(locale: &str) -> Result<String, I18nError> {
    let normalized = locale.trim().replace('-', "_").to_ascii_lowercase();
    let valid = !normalized.is_empty()
        && normalized.len() <= 32
        && normalized
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if !valid {
        return Err(I18nError::InvalidLocale(locale.to_string()));
    }
    Ok(normalized)
}

/// 判断字符串是否可作为语言标识（供接口参数校验使用）。
pub fn is_valid_locale(locale: &str) -> bool {
    normalize_locale(locale).is_ok()
}

// ---- 加载工具与占位符渲染 ----
/// 读取语言包文本，不向上泄露具体 IO 错误类型。
fn read_text(path: &Path) -> Result<String, I18nError> {
    std::fs::read_to_string(path).map_err(|err| I18nError::ReadFailed {
        path: path.display().to_string(),
        detail: err.to_string(),
    })
}

/// 将嵌套 TOML 表递归扁平化为 `group.key` 映射。
fn parse_catalog(text: &str, source: &str) -> Result<BTreeMap<String, String>, I18nError> {
    let value: toml::Value = toml::from_str(text).map_err(|err| I18nError::ParseFailed {
        path: source.to_string(),
        detail: err.to_string(),
    })?;
    let mut out = BTreeMap::new();
    flatten(&value, "", &mut out);
    Ok(out)
}

/// 递归展开 TOML 表，仅保留字符串、布尔与数值标量，其余类型忽略。
fn flatten(value: &toml::Value, prefix: &str, out: &mut BTreeMap<String, String>) {
    match value {
        toml::Value::Table(table) => {
            for (key, child) in table {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{}.{}", prefix, key)
                };
                flatten(child, &path, out);
            }
        }
        toml::Value::String(text) => {
            out.insert(prefix.to_string(), text.clone());
        }
        toml::Value::Boolean(flag) => {
            out.insert(prefix.to_string(), flag.to_string());
        }
        toml::Value::Integer(number) => {
            out.insert(prefix.to_string(), number.to_string());
        }
        toml::Value::Float(number) => {
            out.insert(prefix.to_string(), number.to_string());
        }
        _ => {}
    }
}

/// 替换 `{placeholder}`；花括号为 ASCII 字节，切片边界始终落在 UTF-8 字符边界上。
/// 逐个替换 `{name}` 占位符，未匹配的名称连同花括号原样保留。
fn render_vars(template: &str, vars: &[(&str, &str)]) -> String {
    if vars.is_empty() || !template.contains('{') {
        return template.to_string();
    }
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match after.find('}') {
            Some(close) => {
                let name = &after[..close];
                match vars.iter().find(|(key, _)| *key == name) {
                    Some((_, value)) => out.push_str(value),
                    None => {
                        out.push('{');
                        out.push_str(name);
                        out.push('}');
                    }
                }
                rest = &after[close + 1..];
            }
            None => {
                out.push('{');
                rest = after;
                break;
            }
        }
    }
    out.push_str(rest);
    out
}
