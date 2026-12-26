//! `#[model]` / `#[field]` 属性文法：与 `crates/ims-macros/src/lib.rs` 的解析规则一一对应。
//!
//! 为什么需要单独一份文法：`#[model]` 的过程宏用 `syn::meta::parser` 解析，遇到不认识的
//! 选项会静默跳过（宏里 `let _ = parser.parse(args)`），因此一份写错的脚手架产物可能
//! 编译通过却在运行时丢失权限、校验或列定义。这里把宏实际接受的选项、取值和语义全部
//! 显式列出来并严格校验，脚手架在写盘前必须先用本模块验证生成内容。
//!
//! 边界：本模块只做源码级文法校验，不编译 Rust；权限枚举与字段类型常量取自
//! `ims-common/src/meta.rs` 和 `ims-macros/src/lib.rs`，两处改动时应同步更新本表。
//!
//! ```text
//! model_attr   := "model" "(" model_item ("," model_item)* ")"
//! model_item   := model_str | model_perm
//! model_str    := ("name"|"table"|"icon"|"text"|"view_key"|"edit_key"|"delete_key") "=" STR
//! model_perm   := ("look"|"edit"|"delete") "=" PERM
//! field_attr   := "field" "(" field_item ("," field_item)* ")"
//! field_item   := field_str | field_perm | field_ident | field_int | field_flag | "look" "=" BOOL
//! field_str    := ("column"|"text"|"not_null_msg"|"length_msg"|"pattern"|"pattern_msg") "=" STR
//! field_perm   := ("look_perm"|"edit_perm") "=" PERM
//! field_ident  := ("kind"|"rust"|"by_model"|"by_enum"|"function") "=" IDENT
//! field_int    := ("order"|"min"|"max") "=" INT
//! field_flag   := "fixed" | "not_null" | "use_related_fk"
//! PERM         := LEAST|INHERIT|STUDENT|NORMAL|TEACHER|ADMIN|SUPER_ADMIN|FORBIDDEN
//! KIND         := MODEL_ID|ASSOCIATION_ID|ASSOCIATION_MODEL|AGGREGATION|ENUM|IMAGE|STRING|NUMBER|DATE|BOOLEAN
//! RUST_TYPE    := STRING|INT|LONG|DECIMAL|BOOL|DATE|DATETIME|BYTES|ENUM
//! FUNCTION     := COUNT|SUM|AVG|MAX|MIN
//! ```
//!
//! 与命令行 `--field` 写法的对应关系：`max_length=N` 是面向使用者的别名，落到宏属性时
//! 统一写成 `max = N`（宏并不识别 `max_length`）；`kind`、`rust`、`by_enum`、`by_model`
//! 等选项名则与宏保持完全一致。

use anyhow::{anyhow, bail, Context, Result};
use regex::Regex;
use std::collections::HashSet;

/// `ModelPermission` 的全部合法标识符，来自 `ims-common/src/meta.rs`。
pub const PERMISSIONS: &[&str] = &[
    "LEAST",
    "INHERIT",
    "STUDENT",
    "NORMAL",
    "TEACHER",
    "ADMIN",
    "SUPER_ADMIN",
    "FORBIDDEN",
];

/// `#[field(kind = ...)]` 的合法取值，来自 `ims-macros::resolve_field_semantics`。
pub const KINDS: &[&str] = &[
    "MODEL_ID",
    "ASSOCIATION_ID",
    "ASSOCIATION_MODEL",
    "AGGREGATION",
    "ENUM",
    "IMAGE",
    "STRING",
    "NUMBER",
    "DATE",
    "BOOLEAN",
];

/// `#[field(rust = ...)]` 的合法取值，来自 `ims-macros::rust_tokens`。
pub const RUST_TYPES: &[&str] = &[
    "STRING", "INT", "LONG", "DECIMAL", "BOOL", "DATE", "DATETIME", "BYTES", "ENUM",
];

/// 聚合字段可用的 `SqlFunction` 常量名，来自 `ims-common/src/meta.rs`。
pub const FUNCTIONS: &[&str] = &["COUNT", "SUM", "AVG", "MAX", "MIN"];

/// 模型级字符串选项。
pub const MODEL_STRING_OPTS: &[&str] = &[
    "name",
    "table",
    "icon",
    "text",
    "view_key",
    "edit_key",
    "delete_key",
];

/// 模型级权限选项。
pub const MODEL_PERM_OPTS: &[&str] = &["look", "edit", "delete"];

/// 字段级字符串选项。
pub const FIELD_STRING_OPTS: &[&str] = &[
    "column",
    "text",
    "not_null_msg",
    "length_msg",
    "pattern",
    "pattern_msg",
];

/// 字段级权限选项。
pub const FIELD_PERM_OPTS: &[&str] = &["look_perm", "edit_perm"];

/// 字段级标识符选项。
pub const FIELD_IDENT_OPTS: &[&str] = &["kind", "rust", "by_model", "by_enum", "function"];

/// 字段级整数选项。
pub const FIELD_INT_OPTS: &[&str] = &["order", "min", "max"];

/// 字段级无值开关选项。
pub const FIELD_FLAG_OPTS: &[&str] = &["fixed", "not_null", "use_related_fk"];

/// 字段级布尔选项。
pub const FIELD_BOOL_OPTS: &[&str] = &["look"];

// ---- 属性项解析 ----
/// 宏对字符串选项调用 `LitStr`、对权限/标识符/整数/布尔调用 `Ident`/`Path`/`LitInt`/`LitBool`，
/// 两者不可互换；这里显式拒绝写错引号的取值。
fn check_quoted(quoted: bool, expect_quoted: bool, key: &str, val: &str) -> Result<()> {
    if quoted == expect_quoted {
        Ok(())
    } else if expect_quoted {
        bail!("选项 `{}` 需要字符串字面量 `\"...\"`，实际为 `{}`", key, val)
    } else {
        bail!("选项 `{}` 需要裸标识符或字面值，不能使用引号包裹的 `{}`", key, val)
    }
}

/// 校验标识符是否属于给定枚举表，返回带上下文的错误。
fn check_enum(value: &str, allowed: &[&str], option: &str) -> Result<String> {
    if allowed.contains(&value) {
        Ok(value.to_string())
    } else {
        bail!("{} 取值 `{}` 不在允许集合 {:?} 中", option, value, allowed)
    }
}

// ---- 模型与字段属性结构 ----
/// 属性项：`key` 或 `key = value`；`quoted` 区分字符串字面量与裸标识符/数字。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttrItem {
    /// 属性名，例如 `name`、`table` 或 `not_null`。
    pub key: String,
    /// 等号右侧的取值；无等号的开关型属性为空。
    pub value: Option<String>,
    /// 取值是否来自带引号的字符串字面量，用于区分字符串与裸标识符或数字。
    pub quoted: bool,
}

/// 逐个解析逗号分隔的属性项，字符串字面量按 Rust 规则做基本反转义。
pub fn parse_attr_items(body: &str) -> Result<Vec<AttrItem>> {
    let bytes = body.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut items = Vec::new();

    loop {
        // ---- 跳过空白与分隔符并解析属性名 ----
        while i < len && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        if i >= len {
            break;
        }
        let start = i;
        if !bytes[i].is_ascii_alphabetic() && bytes[i] != b'_' {
            bail!("属性名必须从字母或下划线开始，位置 {} 附近：`{}`", i, body);
        }
        while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
            i += 1;
        }
        let key = body[start..i].to_string();

        // ---- 解析等号后的字符串字面量或裸标识符 ----
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let (value, quoted) = if i < len && bytes[i] == b'=' {
            i += 1;
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= len {
                bail!("选项 `{}` 缺少取值", key);
            }
            if bytes[i] == b'"' {
                i += 1;
                let mut out = String::new();
                let mut closed = false;
                while i < len {
                    let ch = bytes[i];
                    if ch == b'\\' {
                        i += 1;
                        if i >= len {
                            bail!("选项 `{}` 的字符串字面量未正确转义", key);
                        }
                        match bytes[i] {
                            b'n' => out.push('\n'),
                            b'r' => out.push('\r'),
                            b't' => out.push('\t'),
                            b'\\' => out.push('\\'),
                            b'"' => out.push('"'),
                            other => bail!("选项 `{}` 含不支持的转义 `\\{}`", key, other as char),
                        }
                        i += 1;
                    } else if ch == b'"' {
                        i += 1;
                        closed = true;
                        break;
                    } else {
                        // 非 ASCII 字符按 UTF-8 原样切分，用字符边界推进。
                        let rest = &body[i..];
                        let c = rest
                            .chars()
                            .next()
                            .ok_or_else(|| anyhow!("选项 `{}` 的字符串存在非法字符边界", key))?;
                        out.push(c);
                        i += c.len_utf8();
                    }
                }
                if !closed {
                    bail!("选项 `{}` 的字符串字面量缺少结束引号", key);
                }
                (Some(out), true)
            } else {
                let vstart = i;
                while i < len
                    && (bytes[i].is_ascii_alphanumeric()
                        || bytes[i] == b'_'
                        || bytes[i] == b':'
                        || bytes[i] == b'-')
                {
                    i += 1;
                }
                if i == vstart {
                    bail!("选项 `{}` 的取值非法，位置 {}", key, i);
                }
                (Some(body[vstart..i].to_string()), false)
            }
        } else {
            (None, false)
        };
        // ---- 记录属性项并校验逗号分隔 ----
        items.push(AttrItem { key, value, quoted });

        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < len {
            if bytes[i] != b',' {
                bail!("属性之间缺少逗号，位置 {} 附近：`{}`", i, body);
            }
            i += 1;
        }
    }
    Ok(items)
}

/// `#[model(...)]` 解析结果，字段均为 `Option` 以区分「显式声明」与「省略」。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelAttrs {
    /// 模型中文显示名。
    pub name: Option<String>,
    /// 物理表名，校验为蛇形命名。
    pub table: Option<String>,
    /// 界面图标样式名。
    pub icon: Option<String>,
    /// 列表展示用的记录标题模板，例如 `${name}`。
    pub text: Option<String>,
    /// 查看操作的权限点键名。
    pub view_key: Option<String>,
    /// 编辑操作的权限点键名。
    pub edit_key: Option<String>,
    /// 删除操作的权限点键名。
    pub delete_key: Option<String>,
    /// 模型等级对应的查看权限。
    pub look: Option<String>,
    /// 模型等级对应的编辑权限。
    pub edit: Option<String>,
    /// 模型等级对应的删除权限。
    pub delete: Option<String>,
}

/// `#[field(...)]` 解析结果，语义与宏的 `FieldOpts` 对齐。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldAttrs {
    /// 物理列名，省略时按字段名推导。
    pub column: Option<String>,
    /// 字段中文显示名。
    pub text: Option<String>,
    /// 字段种类，例如 `MODEL_ID` 标识主键。
    pub kind: Option<String>,
    /// 字段在表单与表格中的显示顺序。
    pub order: Option<i32>,
    /// 是否为固定列，不参与使用者自定义显隐。
    pub fixed: bool,
    /// 是否默认在界面可见，与宏一致默认为 true。
    pub visible: bool,
    /// 字段级别的查看权限。
    pub look_perm: Option<String>,
    /// 字段级别的编辑权限。
    pub edit_perm: Option<String>,
    /// 对应的 Rust 字段类型。
    pub rust: Option<String>,
    /// 关联模型名，用于外键下拉选择。
    pub by_model: Option<String>,
    /// 枚举类型名，用于枚举选项下拉。
    pub by_enum: Option<String>,
    /// 生成候选值的函数名。
    pub function: Option<String>,
    /// 是否使用关联表外键作为取值来源。
    pub use_related_fk: bool,
    /// 是否必填，可由 `not_null_msg` 隐含开启。
    pub not_null: bool,
    /// 必填校验失败时的中文提示。
    pub not_null_msg: Option<String>,
    /// 数值下限，0 表示不限制。
    pub min: i32,
    /// 数值上限或字符串最大长度，0 表示不限制。
    pub max: i32,
    /// 长度校验失败时的中文提示。
    pub length_msg: Option<String>,
    /// 正则表达式校验规则。
    pub pattern: Option<String>,
    /// 正则校验失败时的中文提示。
    pub pattern_msg: Option<String>,
}

/// 与宏 `parse_field_args` 的字段默认值保持一致，特别是 `visible = true`。
impl Default for FieldAttrs {
    /// 提供与宏相同的字段属性默认值。
    fn default() -> Self {
        Self {
            column: None,
            text: None,
            kind: None,
            order: None,
            fixed: false,
            visible: true, // 宏中 `parse_field_args` 将 visible 初始化为 true
            look_perm: None,
            edit_perm: None,
            rust: None,
            by_model: None,
            by_enum: None,
            function: None,
            use_related_fk: false,
            not_null: false,
            not_null_msg: None,
            min: 0,
            max: 0,
            length_msg: None,
            pattern: None,
            pattern_msg: None,
        }
    }
}

// ---- 严格属性解析 ----
/// 严格解析 `#[model]` 属性体；重复选项与未知选项均视为错误。
pub fn parse_model_attrs(body: &str) -> Result<ModelAttrs> {
    let mut out = ModelAttrs::default();
    let mut seen = HashSet::new();
    for item in parse_attr_items(body)? {
        if !seen.insert(item.key.clone()) {
            bail!("模型属性 `{}` 重复声明", item.key);
        }
        let val = item.value.ok_or_else(|| anyhow!("模型选项 `{}` 必须带取值", item.key))?;
        if MODEL_STRING_OPTS.contains(&item.key.as_str()) {
            check_quoted(item.quoted, true, &item.key, &val)?;
            let slot = match item.key.as_str() {
                "name" => &mut out.name,
                "table" => &mut out.table,
                "icon" => &mut out.icon,
                "text" => &mut out.text,
                "view_key" => &mut out.view_key,
                "edit_key" => &mut out.edit_key,
                "delete_key" => &mut out.delete_key,
                _ => bail!("未知的模型选项 `{}`", item.key),
            };
            *slot = Some(val);
        } else if MODEL_PERM_OPTS.contains(&item.key.as_str()) {
            check_quoted(item.quoted, false, &item.key, &val)?;
            let perm = check_enum(&val, PERMISSIONS, &item.key)?;
            match item.key.as_str() {
                "look" => out.look = Some(perm),
                "edit" => out.edit = Some(perm),
                "delete" => out.delete = Some(perm),
                _ => bail!("未知的模型权限选项 `{}`", item.key),
            }
        } else {
            bail!("未知的模型选项 `{}`", item.key);
        }
    }
    Ok(out)
}

/// 严格解析 `#[field]` 属性体；重复选项、未知选项、非法取值均报错。
pub fn parse_field_attrs(body: &str) -> Result<FieldAttrs> {
    let mut out = FieldAttrs::default();
    let mut seen = HashSet::new();
    // ---- 按选项类别分派 ----
    for item in parse_attr_items(body)? {
        if !seen.insert(item.key.clone()) {
            bail!("字段属性 `{}` 重复声明", item.key);
        }
        // ---- 无值开关选项 ----
        if FIELD_FLAG_OPTS.contains(&item.key.as_str()) {
            if item.value.is_some() {
                bail!("字段开关 `{}` 不能带取值", item.key);
            }
            match item.key.as_str() {
                "fixed" => out.fixed = true,
                "not_null" => out.not_null = true,
                "use_related_fk" => out.use_related_fk = true,
                _ => bail!("未知的字段开关 `{}`", item.key),
            }
            continue;
        }
        let val = item.value.ok_or_else(|| anyhow!("字段选项 `{}` 必须带取值", item.key))?;
        // ---- 字符串、权限、整数、布尔与标识符选项 ----
        if FIELD_STRING_OPTS.contains(&item.key.as_str()) {
            check_quoted(item.quoted, true, &item.key, &val)?;
            let slot = match item.key.as_str() {
                "column" => &mut out.column,
                "text" => &mut out.text,
                "not_null_msg" => &mut out.not_null_msg,
                "length_msg" => &mut out.length_msg,
                "pattern" => &mut out.pattern,
                "pattern_msg" => &mut out.pattern_msg,
                _ => bail!("未知的字段字符串选项 `{}`", item.key),
            };
            *slot = Some(val.clone());
            // 宏中 not_null_msg 隐含 not_null = true。
            if item.key == "not_null_msg" {
                out.not_null = true;
            }
        } else if FIELD_PERM_OPTS.contains(&item.key.as_str()) {
            check_quoted(item.quoted, false, &item.key, &val)?;
            let perm = check_enum(&val, PERMISSIONS, &item.key)?;
            if item.key == "look_perm" {
                out.look_perm = Some(perm);
            } else {
                out.edit_perm = Some(perm);
            }
        } else if FIELD_INT_OPTS.contains(&item.key.as_str()) {
            check_quoted(item.quoted, false, &item.key, &val)?;
            let n: i32 = val
                .parse()
                .with_context(|| format!("字段选项 `{}` 需要 i32 整数，实际为 `{}`", item.key, val))?;
            match item.key.as_str() {
                "order" => out.order = Some(n),
                "min" => out.min = n,
                "max" => out.max = n,
                _ => bail!("未知的字段整数选项 `{}`", item.key),
            }
        } else if FIELD_BOOL_OPTS.contains(&item.key.as_str()) {
            check_quoted(item.quoted, false, &item.key, &val)?;
            let b = match val.as_str() {
                "true" => true,
                "false" => false,
                _ => bail!("字段选项 `look` 需要 true/false，实际为 `{}`", val),
            };
            out.visible = b;
        } else if FIELD_IDENT_OPTS.contains(&item.key.as_str()) {
            check_quoted(item.quoted, false, &item.key, &val)?;
            check_ident(&val, &item.key)?;
            match item.key.as_str() {
                "kind" => out.kind = Some(check_enum(&val, KINDS, "kind")?),
                "rust" => out.rust = Some(check_enum(&val, RUST_TYPES, "rust")?),
                "by_model" => out.by_model = Some(upper_camel_required(&val, "by_model")?),
                "by_enum" => out.by_enum = Some(upper_camel_required(&val, "by_enum")?),
                "function" => out.function = Some(check_enum(&val, FUNCTIONS, "function")?),
                _ => bail!("未知的字段标识符选项 `{}`", item.key),
            }
        } else {
            bail!("未知的字段选项 `{}`", item.key);
        }
    }
    Ok(out)
}

/// 宏里 `by_model` 会 `decap` 成模型 key、`by_enum` 直接拼 `crate::enums::<Ident>`，
/// 因此必须是 UpperCamel 标识符。
fn upper_camel_required(val: &str, option: &str) -> Result<String> {
    check_ident(val, option)?;
    if !val.chars().next().map(|c| c.is_ascii_uppercase()).unwrap_or(false) {
        bail!("{} 需为 UpperCamel 标识符，实际为 `{}`", option, val);
    }
    Ok(val.to_string())
}

/// 校验简单 Rust 标识符（宏通过 `syn::Ident::new` 解析）。
pub fn check_ident(val: &str, option: &str) -> Result<()> {
    let mut chars = val.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => bail!("{} 需为标识符，实际为 `{}`", option, val),
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        bail!("{} 需为标识符，实际为 `{}`", option, val);
    }
    Ok(())
}

// ---- 源码模型解析与契约校验 ----
/// 从源码中解析出的单个模型字段。
#[derive(Debug, Clone)]
pub struct ParsedField {
    /// 源码中的 Rust 字段名。
    pub rust_name: String,
    /// 源码中的 Rust 字段类型文本。
    pub rust_type: String,
    /// 该字段的 `#[field(...)]` 解析结果。
    pub attrs: FieldAttrs,
}

/// 从源码中解析出的完整模型声明。
#[derive(Debug, Clone)]
pub struct ParsedModel {
    /// 模型结构体名。
    pub struct_name: String,
    /// 结构体的 `#[model(...)]` 解析结果。
    pub attrs: ModelAttrs,
    /// 按声明顺序排列的字段集合。
    pub fields: Vec<ParsedField>,
}

/// 解析后的模型汇总查询。
impl ParsedModel {
    /// 由 `by_enum` 汇总需要生成的枚举类型名（按出现顺序去重）。
    pub fn required_enums(&self) -> Vec<String> {
        let mut out = Vec::new();
        for field in &self.fields {
            if let Some(name) = &field.attrs.by_enum {
                if !out.contains(name) {
                    out.push(name.clone());
                }
            }
        }
        out
    }

    /// 推断显示模板所引用的字段名，供回归用例校验。
    pub fn display_field(&self) -> Option<&str> {
        let template = self.attrs.text.as_deref().unwrap_or("${name}");
        let inner = template.strip_prefix("${")?.split('}').next()?;
        Some(inner)
    }
}

/// 解析生成的 Rust 模型源文件，把 `#[model]` 与每个 `#[field]` 还原为结构化声明。
pub fn parse_model_source(source: &str) -> Result<ParsedModel> {
    // ---- 解析 #[model] 与结构体名 ----
    let struct_re = Regex::new(r"(?m)\bpub\s+struct\s+([A-Za-z_][A-Za-z0-9_]*)\s*\{")
        .context("编译 struct 匹配表达式失败")?;
    let field_re = Regex::new(r"^pub\s+([A-Za-z_][A-Za-z0-9_]*)\s*:\s*([^,]+),?\s*$")
        .context("编译字段匹配表达式失败")?;

    let model_at = source
        .find("#[model(")
        .ok_or_else(|| anyhow!("模型源码缺少 #[model(...)] 声明"))?;
    let model_body = extract_paren_body(&source[model_at..], "#[model(")
        .context("无法解析 #[model(...)] 声明")?;
    let attrs = parse_model_attrs(&model_body)?;

    let struct_cap = struct_re
        .captures(source)
        .ok_or_else(|| anyhow!("模型源码缺少 `pub struct <Name> {{` 声明"))?;
    let struct_name = struct_cap
        .get(1)
        .ok_or_else(|| anyhow!("模型结构体名匹配失败"))?
        .as_str()
        .to_string();

    // ---- 结构体主体扫描 ----
    // 只扫描 struct 的大括号内部，避免把 hook 或注释里的文本误判为字段。
    let body_start = struct_cap
        .get(0)
        .ok_or_else(|| anyhow!("模型结构体声明匹配失败"))?
        .end();
    let rest = &source[body_start..];
    let mut depth = 1usize;
    let mut body_end = None;
    for (idx, ch) in rest.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    body_end = Some(idx);
                    break;
                }
            }
            _ => {}
        }
    }
    let body_end = body_end.ok_or_else(|| anyhow!("模型结构体缺少结束大括号"))?;
    let body = &rest[..body_end];

    // ---- 逐行关联 #[field] 与字段声明 ----
    let mut fields = Vec::new();
    let mut pending: Option<String> = None;
    for raw_line in body.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        if line.starts_with("#[field(") {
            if pending.is_some() {
                bail!("字段上存在未结束的 #[field(...)] 属性");
            }
            pending = Some(extract_paren_body(line, "#[field(").with_context(|| {
                format!("无法解析字段属性 `{}`", line)
            })?);
            continue;
        }
        if let Some(cap) = field_re.captures(line) {
            let rust_name = cap
                .get(1)
                .ok_or_else(|| anyhow!("字段名匹配失败：`{}`", line))?
                .as_str()
                .to_string();
            let rust_type = cap
                .get(2)
                .ok_or_else(|| anyhow!("字段类型匹配失败：`{}`", line))?
                .as_str()
                .trim()
                .to_string();
            let field_attrs = match pending.take() {
                Some(b) => parse_field_attrs(&b)?,
                None => FieldAttrs::default(),
            };
            fields.push(ParsedField {
                rust_name,
                rust_type,
                attrs: field_attrs,
            });
        } else if pending.is_some() {
            bail!("#[field(...)] 后面不是字段声明：`{}`", line);
        }
    }
    if pending.is_some() {
        bail!("结构体末尾存在孤立的 #[field(...)] 属性");
    }

    Ok(ParsedModel {
        struct_name,
        attrs,
        fields,
    })
}

/// 提取 `prefix` 后到匹配右括号之间的内容，兼容字符串中的括号。
fn extract_paren_body(line: &str, prefix: &str) -> Result<String> {
    let after = line.strip_prefix(prefix).unwrap_or_default();
    let mut depth = 1usize;
    let mut in_str = false;
    let mut escaped = false;
    for (idx, ch) in after.char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Ok(after[..idx].to_string());
                }
            }
            _ => {}
        }
    }
    bail!("缺少右括号")
}

/// 校验模型声明满足脚手架的最小契约。
///
/// 为什么这些都做成硬校验：`ModelMeta::id_field` 依赖唯一的 `MODEL_ID`，
/// `ModelRegistry` 依赖显式权限等级，而必填文本列若缺少 `not_null` 与 `max`
/// 会在前端 schema 与校验器中同时失守（见 AGENTS.md 已知坑）。
pub fn validate_model(model: &ParsedModel) -> Result<()> {
    let ctx = format!("模型 {}", model.struct_name);
    let a = &model.attrs;

    // ---- 模型级必填项与显示模板 ----
    for (name, val) in [
        ("name", a.name.as_deref()),
        ("table", a.table.as_deref()),
        ("look", a.look.as_deref()),
        ("edit", a.edit.as_deref()),
        ("delete", a.delete.as_deref()),
    ] {
        let v = val.ok_or_else(|| anyhow!("{} 缺少显式 `{}` 属性", ctx, name))?;
        if v.trim().is_empty() {
            bail!("{} 的 `{}` 不能为空", ctx, name);
        }
    }
    if let Some(text) = &a.text {
        if !text.contains("${") {
            bail!("{} 的 `text` 显示模板需包含 `${{字段名}}`", ctx);
        }
        if let Some(field) = model.display_field() {
            if !model.fields.iter().any(|f| f.rust_name == field) {
                bail!("{} 的显示模板引用了不存在的字段 `{}`", ctx, field);
            }
        }
    }

    if model.fields.is_empty() {
        bail!("{} 至少需要一个字段", ctx);
    }

    // ---- 字段级约束与唯一主键 ----
    let mut model_ids = 0usize;
    let mut orders = HashSet::new();
    for f in &model.fields {
        let fctx = format!("{}.{}", ctx, f.rust_name);
        let fa = &f.attrs;
        if fa.column.as_deref().unwrap_or("").is_empty() {
            bail!("{} 缺少显式 `column` 属性", fctx);
        }
        if fa.text.as_deref().unwrap_or("").is_empty() {
            bail!("{} 缺少显式 `text` 属性", fctx);
        }
        let order = fa.order.ok_or_else(|| anyhow!("{} 缺少显式 `order` 属性", fctx))?;
        if order <= 0 || !orders.insert(order) {
            bail!("{} 的 `order = {}` 必须为正且唯一", fctx, order);
        }
        if fa.kind.as_deref() == Some("MODEL_ID") {
            model_ids += 1;
        }
        if fa.not_null {
            let is_textual = f.rust_type == "String"
                || matches!(
                    fa.kind.as_deref(),
                    Some("MODEL_ID" | "ASSOCIATION_ID" | "ENUM" | "STRING")
                );
            let bytes_image = fa.kind.as_deref() == Some("IMAGE") && fa.rust.as_deref() == Some("BYTES");
            if is_textual && !bytes_image && fa.max <= 0 {
                bail!("{} 是必填文本字段，必须声明 `not_null` 与 `max`（长度）", fctx);
            }
        }
    }
    if model_ids != 1 {
        bail!("{} 必须且只能有一个 `kind = MODEL_ID` 字段，实际 {} 个", ctx, model_ids);
    }
    Ok(())
}

/// 把 Rust 字符串安全转义为源码字面量内容（不含外侧引号）。
pub fn escape_rust_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out
}

/// 首字母小写，与宏的 `decap` 保持一致。
pub fn decap(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

// ---- 单元测试 ----
#[cfg(test)]
mod tests {
    use super::*;

    /// 验证文法接受全部已声明的模型与字段选项。
    #[test]
    fn grammar_accepts_all_declared_options() {
        let model = parse_model_attrs(
            r#"name = "部门", table = "ims_department", icon = "fa-sitemap", text = "${name}", look = STUDENT, edit = NORMAL, delete = TEACHER, view_key = "v", edit_key = "e", delete_key = "d""#,
        )
        .unwrap();
        assert_eq!(model.look.as_deref(), Some("STUDENT"));
        assert_eq!(model.table.as_deref(), Some("ims_department"));

        let field = parse_field_attrs(
            r#"column = "dept_name", text = "部门名称", kind = STRING, rust = STRING, order = 2, fixed, look = true, look_perm = STUDENT, edit_perm = ADMIN, min = 1, max = 64, not_null, not_null_msg = "不能为空", length_msg = "过长", pattern = "^[a-z]+$", pattern_msg = "格式错误", by_model = Department, by_enum = TicketStatus, function = COUNT, use_related_fk"#,
        )
        .unwrap();
        assert!(field.fixed && field.visible && field.not_null && field.use_related_fk);
        assert_eq!(field.max, 64);
        assert_eq!(field.by_enum.as_deref(), Some("TicketStatus"));
    }

    /// 验证未知选项、重复选项与错误取值均被拒绝。
    #[test]
    fn grammar_rejects_unknown_options_and_bad_values() {
        assert!(parse_model_attrs(r#"max_length = 64"#).is_err());
        assert!(parse_model_attrs(r#"look = "NORMAL""#).is_err());
        assert!(parse_model_attrs(r#"look = SUPERUSER"#).is_err());
        assert!(parse_field_attrs(r#"not_null = true"#).is_err());
        assert!(parse_field_attrs(r#"kind = VARCHAR"#).is_err());
        assert!(parse_field_attrs(r#"rust = TEXT"#).is_err());
        assert!(parse_field_attrs(r#"by_enum = ticket_status"#).is_err());
        assert!(parse_field_attrs(r#"max = "64""#).is_err());
        assert!(parse_field_attrs(r#"max = 64, max = 128"#).is_err());
    }

    /// 验证 `not_null_msg` 与宏一致地隐含 `not_null`。
    #[test]
    fn not_null_msg_implies_not_null() {
        let f = parse_field_attrs(r#"not_null_msg = "字段不能为空""#).unwrap();
        assert!(f.not_null);
    }

    /// 验证源码解析与必填项校验的正常路径。
    #[test]
    fn parse_source_and_validate_required_parts() {
        let src = r#"
//! 客户模型
use ims_macros::model;

#[model(name = "客户", table = "ims_customer", icon = "fa-user", text = "${name}", look = NORMAL, edit = TEACHER, delete = ADMIN)]
pub struct Customer {
    #[field(column = "customer_id", text = "ID", kind = MODEL_ID, order = 1, not_null, max = 255)]
    pub id: String,
    #[field(column = "name", text = "客户名称", order = 2, not_null, max = 64)]
    pub name: String,
}
"#;
        let parsed = parse_model_source(src).unwrap();
        assert_eq!(parsed.struct_name, "Customer");
        assert_eq!(parsed.fields.len(), 2);
        assert_eq!(parsed.display_field(), Some("name"));
        validate_model(&parsed).unwrap();
    }

    /// 验证缺少权限、主键或必填长度时契约校验失败。
    #[test]
    fn validate_model_rejects_missing_required_parts() {
        let base = r#"
#[model(name = "客户", table = "ims_customer", text = "${name}", look = NORMAL, edit = TEACHER, delete = ADMIN)]
pub struct Customer {
    #[field(column = "customer_id", text = "ID", kind = MODEL_ID, order = 1, not_null, max = 255)]
    pub id: String,
    #[field(column = "name", text = "客户名称", order = 2, not_null, max = 64)]
    pub name: String,
}
"#;
        validate_model(&parse_model_source(base).unwrap()).unwrap();

        // 缺少显式权限
        let no_perm = base.replace(", look = NORMAL, edit = TEACHER, delete = ADMIN", "");
        assert!(validate_model(&parse_model_source(&no_perm).unwrap()).is_err());

        // 缺少 MODEL_ID
        let no_id = base.replace("kind = MODEL_ID, ", "");
        assert!(validate_model(&parse_model_source(&no_id).unwrap()).is_err());

        // 必填字段缺少长度
        let no_len = base.replace("not_null, max = 64", "not_null");
        assert!(validate_model(&parse_model_source(&no_len).unwrap()).is_err());
    }
}
