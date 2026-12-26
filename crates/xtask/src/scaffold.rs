//! 模型脚手架的核心数据模型与代码生成模板。
//!
//! 为什么生成可读 Rust 源码而不是运行期解释配置：doc/02-开发指南.md要求模型定义是唯一
//! 真相源，编译期由 `#[model]` 产出 `ModelMeta`。本模块只负责把命令行或数据库结构
//! 翻译成符合 `grammar.rs` 的声明，写盘前统一做一次文法与必填项自检。
//!
//! 边界：`--out` 指定的目录被当作目标 crate 根目录，生成 `src/models`、`src/hooks`、
//! `src/enums`、`tests` 四个子目录；默认目标是 workspace 的 `crates/ims-core`。
//! 生成物是模板，不会自动修改 `models/mod.rs`、`hooks/mod.rs` 或 `enums.rs`，
//! 避免脚手架覆盖手工维护的模块注册表（见 AGENTS.md）。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};

use crate::grammar::{
    decap, escape_rust_str, parse_model_source, validate_model, FieldAttrs, ModelAttrs, PERMISSIONS,
};

/// 命令行输入或数据库反向生成后共用的模型规格。
#[derive(Debug, Clone)]
pub struct ModelSpec {
    /// 模型结构体名，采用大驼峰命名。
    pub struct_name: String,
    /// 模型蛇形名称，用于文件名与路由路径。
    pub snake: String,
    /// 模型的 `#[model(...)]` 属性集合。
    pub attrs: ModelAttrs,
    /// 模型字段规格列表，按声明顺序生成。
    pub fields: Vec<FieldSpec>,
}

/// 单个字段规格：`#[field(...)]` 属性加上 Rust 字段名与类型。
#[derive(Debug, Clone)]
pub struct FieldSpec {
    /// Rust 字段名，已避开关键字冲突。
    pub rust_name: String,
    /// Rust 字段类型文本。
    pub rust_type: String,
    /// 字段的 `#[field(...)]` 属性集合。
    pub attrs: FieldAttrs,
}

/// `new-model` 子命令参数。
#[derive(Debug, Clone)]
pub struct NewModelOptions {
    /// 命令行传入的模型类名，可带或不带 `Model` 后缀。
    pub class_name: String,
    /// 物理表名，需符合蛇形命名。
    pub table: String,
    /// 模型中文显示名，省略时由表名推导。
    pub name: Option<String>,
    /// 界面图标样式名。
    pub icon: Option<String>,
    /// 列表展示用的记录标题模板。
    pub text: Option<String>,
    /// 模型等级对应的查看权限。
    pub look: Option<String>,
    /// 模型等级对应的编辑权限。
    pub edit: Option<String>,
    /// 模型等级对应的删除权限。
    pub delete: Option<String>,
    /// 命令行 `--field` 原始声明列表。
    pub fields: Vec<String>,
    /// 输出根目录，省略时取工作区默认路径。
    pub out: Option<PathBuf>,
    /// 是否覆盖已存在的生成文件。
    pub force: bool,
}

/// `from-db` 子命令参数。
#[derive(Debug, Clone)]
pub struct FromDbOptions {
    /// 待反向建模的数据库表名。
    pub table: String,
    /// 数据库连接串，省略时走默认来源解析。
    pub url: Option<String>,
    /// 输出根目录，省略时取工作区默认路径。
    pub out: Option<PathBuf>,
    /// 是否覆盖已存在的生成文件。
    pub force: bool,
}

/// 一次生成产出的一组文件（相对路径 → 内容）。
#[derive(Debug, Clone)]
pub struct RenderedFiles {
    /// 相对输出根目录的文件路径到文件内容的映射。
    pub files: BTreeMap<PathBuf, String>,
}

// ---- 命令行输入与标识符辅助 ----
/// 解析 `--field "name:type:label:opts"`。
///
/// `opts` 支持宏的合法字段选项，另把使用者更熟悉的 `max_length=N` 映射为宏的 `max = N`；
/// 字符串值允许不写引号（如 `pattern=^[a-z]+$`），这里统一补成 Rust 字符串字面量，
/// 随后交给 `grammar::parse_field_attrs` 做严格校验。
pub fn parse_field_spec(spec: &str, order: i32) -> Result<FieldSpec> {
    let parts: Vec<&str> = spec.splitn(4, ':').collect();
    if parts.len() < 3 {
        bail!("--field 格式应为 `name:type:label[:opts]`，实际为 `{}`", spec);
    }
    let name = parts[0].trim();
    let type_raw = parts[1].trim();
    let label = parts[2].trim();
    let opts_raw = parts.get(3).copied().unwrap_or("");

    check_snake_ident(name, "--field 字段名")?;
    if label.is_empty() {
        bail!("--field 的中文显示名不能为空：`{}`", spec);
    }

    let (rust_type, kind, rust) = map_shorthand_type(type_raw)
        .ok_or_else(|| anyhow!("--field 不支持的类型 `{}`（见 doc/03-技术说明.md）", type_raw))?;

    // ---- 组装字段属性 ----
    let mut attr_parts = Vec::new();
    attr_parts.push(format!("column = \"{}\"", escape_rust_str(name)));
    attr_parts.push(format!("text = \"{}\"", escape_rust_str(label)));
    attr_parts.push(format!("kind = {}", kind));
    attr_parts.push(format!("rust = {}", rust));
    attr_parts.push(format!("order = {}", order));

    for opt in split_options(opts_raw) {
        let opt = opt.trim();
        if opt.is_empty() {
            continue;
        }
        let (key, raw_val) = match opt.split_once('=') {
            Some((k, v)) => (k.trim(), Some(v.trim())),
            None => (opt, None),
        };
        let key = if key == "max_length" { "max" } else { key };
        if key == "order" {
            bail!("--field 的 order 由字段顺序自动生成，请勿手工指定");
        }
        if key == "column" || key == "text" || key == "kind" || key == "rust" {
            bail!("--field 的 `{}` 由 name/type/label 决定，请勿重复指定", key);
        }
        let rendered = match raw_val {
            None => key.to_string(),
            Some(v) if crate::grammar::FIELD_STRING_OPTS.contains(&key) => {
                let unquoted = v
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .unwrap_or(v);
                format!("{} = \"{}\"", key, escape_rust_str(unquoted))
            }
            Some(v) => format!("{} = {}", key, v),
        };
        attr_parts.push(rendered);
    }

    // ---- 严格校验并补齐必填长度 ----
    let mut attrs = crate::grammar::parse_field_attrs(&attr_parts.join(", "))
        .with_context(|| format!("解析 --field 选项失败：`{}`", spec))?;

    // 必填文本字段必须同时有长度上限，否则 schema 与校验器都会失守。
    if attrs.not_null && attrs.max <= 0 && rust_type == "String" {
        attrs.max = if kind == "ENUM" { 64 } else { 255 };
    }

    Ok(FieldSpec {
        rust_name: name.to_string(),
        rust_type: rust_type.to_string(),
        attrs,
    })
}

/// 把宏支持的简写类型映射到（Rust 声明类型, `kind`, `rust`）。
pub fn map_shorthand_type(raw: &str) -> Option<(&'static str, &'static str, &'static str)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "string" | "text" | "str" => Some(("String", "STRING", "STRING")),
        "model_id" | "id" => Some(("String", "MODEL_ID", "STRING")),
        "association_id" | "fk" => Some(("String", "ASSOCIATION_ID", "STRING")),
        "association_model" => Some(("String", "ASSOCIATION_MODEL", "STRING")),
        "aggregation" => Some(("rust_decimal::Decimal", "AGGREGATION", "DECIMAL")),
        "enum" => Some(("String", "ENUM", "ENUM")),
        "number" | "decimal" | "bigdecimal" => {
            Some(("rust_decimal::Decimal", "NUMBER", "DECIMAL"))
        }
        "int" | "integer" | "i32" => Some(("i32", "NUMBER", "INT")),
        "long" | "bigint" | "i64" => Some(("i64", "NUMBER", "LONG")),
        "bool" | "boolean" => Some(("bool", "BOOLEAN", "BOOL")),
        "date" | "naivedate" => Some(("chrono::NaiveDate", "DATE", "DATE")),
        "datetime" | "timestamp" | "naivedatetime" => {
            Some(("chrono::NaiveDateTime", "DATE", "DATETIME"))
        }
        "time" | "naivetime" => Some(("String", "DATE", "STRING")),
        "image" | "bytes" | "bytea" | "vec<u8>" => Some(("Vec<u8>", "IMAGE", "BYTES")),
        _ => None,
    }
}

/// 按顶层逗号切分 `--field` 选项，不拆引号内的逗号。
fn split_options(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_str = false;
    let mut escaped = false;
    for ch in input.chars() {
        if in_str {
            cur.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
        } else if ch == '"' {
            in_str = true;
            cur.push(ch);
        } else if ch == ',' {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// 检查 snake_case 标识符（Rust 字段名与物理列名共用校验口径）。
pub fn check_snake_ident(s: &str, what: &str) -> Result<()> {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() || c == '_' => {}
        _ => bail!("{} `{}` 需为 snake_case 标识符", what, s),
    }
    if !chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') {
        bail!("{} `{}` 需为 snake_case 标识符", what, s);
    }
    if is_rust_keyword(s) {
        bail!("{} `{}` 与 Rust 关键字冲突，请改名", what, s);
    }
    Ok(())
}

/// Rust 关键字集合；列名可以撞关键字，但 Rust 字段名需要加后缀或改写。
fn is_rust_keyword(s: &str) -> bool {
    // ---- 常用语句与类型关键字 ----
    matches!(
        s,
        "as" | "async"
            | "await"
            | "box"
            | "break"
            | "const"
            | "continue"
            | "crate"
            | "dyn"
            | "else"
            | "enum"
            | "extern"
            | "false"
            | "final"
            | "fn"
            | "for"
            | "if"
            | "impl"
            | "in"
            // ---- 保留字与严格关键字 ----
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "override"
            | "priv"
            | "pub"
            | "ref"
            | "return"
            | "self"
            | "static"
            | "struct"
            | "super"
            | "trait"
            | "true"
            | "try"
            | "type"
            | "typeof"
            | "unsafe"
            | "unsized"
            | "use"
            | "virtual"
            | "where"
            | "while"
            | "yield"
    )
}

/// 去掉常见业务表前缀；仅去 `ims_`，保留 `ai_`/`sys_` 以维持已有模型命名。
pub fn strip_table_prefix(table: &str) -> String {
    table
        .strip_prefix("ims_")
        .unwrap_or(table)
        .to_string()
}

/// 将下划线、连字符或空格分隔的蛇形名称转换为大驼峰形式。
pub fn to_pascal_case(s: &str) -> String {
    let mut out = String::new();
    let mut cap = true;
    for ch in s.chars() {
        if ch == '_' || ch == '-' || ch == ' ' {
            cap = true;
        } else if cap {
            out.extend(ch.to_uppercase());
            cap = false;
        } else {
            out.push(ch);
        }
    }
    out
}

/// UpperCamel / 混合写法 → snake_case，处理连续大写缩写。
pub fn to_snake_case(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    for (i, &ch) in chars.iter().enumerate() {
        if ch.is_ascii_uppercase() {
            let prev_lower = i > 0 && chars[i - 1].is_ascii_lowercase();
            let prev_upper = i > 0 && chars[i - 1].is_ascii_uppercase();
            let next_lower = i + 1 < chars.len() && chars[i + 1].is_ascii_lowercase();
            if i > 0 && (prev_lower || (prev_upper && next_lower)) {
                out.push('_');
            }
            out.extend(ch.to_lowercase());
        } else if ch == '-' || ch == ' ' {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    out
}

/// 从命令行位置参数与 `--table` 推导合法的 Rust 结构体名。
///
///  doc/02-开发指南.md 示例传入中文 `客户`，Rust 虽允许中文标识符，但模型 key 与文件名会随之
///  中文化，与现网 18 个 UpperCamel 模型不一致；因此纯中文类名回退到表名推导
///  （`ims_customer` → `Customer`），中文名由 `--name` 承担。
pub fn derive_struct_name(class_name: &str, table: &str) -> Result<String> {
    let ascii: String = class_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    let candidate = if ascii.is_empty() {
        strip_table_prefix(table)
    } else {
        ascii
    };
    let name = to_pascal_case(&candidate);
    if name.is_empty()
        || !name.chars().next().map(|c| c.is_ascii_alphabetic()).unwrap_or(false)
        || !name.chars().all(|c| c.is_ascii_alphanumeric())
    {
        bail!("无法从 `{}` 与表 `{}` 推导合法的 Rust 结构体名", class_name, table);
    }
    Ok(name)
}

/// 校验权限参数并统一转大写；未指定时返回 `None` 交由默认值处理。
fn check_perm(opt: &Option<String>, flag: &str) -> Result<Option<String>> {
    match opt {
        None => Ok(None),
        Some(v) => {
            let upper = v.trim().to_ascii_uppercase();
            if !PERMISSIONS.contains(&upper.as_str()) {
                bail!("{} 取值 `{}` 非法，可选 {:?}", flag, v, PERMISSIONS);
            }
            Ok(Some(upper))
        }
    }
}

// ---- 规格组装与写盘前自检 ----
/// 由 `new-model` 参数构建模型规格，并补齐主键与权限默认值。
pub fn build_new_model_spec(opts: &NewModelOptions) -> Result<ModelSpec> {
    // ---- 推导模型名与显示名 ----
    check_snake_ident(&opts.table, "--table")?;
    let struct_name = derive_struct_name(&opts.class_name, &opts.table)?;
    let snake = to_snake_case(&struct_name);
    let name = opts
        .name
        .clone()
        .unwrap_or_else(|| opts.class_name.clone())
        .trim()
        .to_string();
    if name.is_empty() {
        bail!("--name 不能为空");
    }

    // ---- 解析字段并按需补主键 ----
    let mut fields = Vec::new();
    for spec in &opts.fields {
        let order = (fields.len() + 2) as i32;
        fields.push(parse_field_spec(spec, order)?);
    }
    // 未显式声明主键时按 doc/02-开发指南.md 的 `<table>_id` 约定补一个 UUID 文本主键。
    if !fields.iter().any(|f| f.attrs.kind.as_deref() == Some("MODEL_ID")) {
        let pk_col = format!("{}_id", strip_table_prefix(&opts.table));
        let attrs = FieldAttrs {
            column: Some(pk_col),
            text: Some("ID".to_string()),
            kind: Some("MODEL_ID".to_string()),
            rust: Some("STRING".to_string()),
            order: Some(1),
            not_null: true,
            max: 255,
            ..Default::default()
        };
        fields.insert(
            0,
            FieldSpec {
                rust_name: "id".to_string(),
                rust_type: "String".to_string(),
                attrs,
            },
        );
        // 插入主键后重排 order，确保从 1 连续递增。
        for (idx, f) in fields.iter_mut().enumerate() {
            f.attrs.order = Some(idx as i32 + 1);
        }
    }

    // ---- 推导显示模板与默认权限 ----
    let text = match opts.text.as_deref() {
        Some(t) => Some(t.to_string()),
        None => {
            if fields.iter().any(|f| f.rust_name == "name") {
                Some("${name}".to_string())
            } else {
                fields
                    .iter()
                    .find(|f| f.rust_type == "String" && f.attrs.kind.as_deref() != Some("MODEL_ID"))
                    .map(|f| format!("${{{}}}", f.rust_name))
            }
        }
    };

    let attrs = ModelAttrs {
        name: Some(name),
        table: Some(opts.table.clone()),
        icon: Some(opts.icon.clone().unwrap_or_else(|| "fa-table".to_string())),
        text,
        look: Some(check_perm(&opts.look, "--look")?.unwrap_or_else(|| "NORMAL".to_string())),
        edit: Some(check_perm(&opts.edit, "--edit")?.unwrap_or_else(|| "TEACHER".to_string())),
        delete: Some(
            check_perm(&opts.delete, "--delete")?.unwrap_or_else(|| "ADMIN".to_string()),
        ),
        ..Default::default()
    };

    // ---- 自检 ----
    let spec = ModelSpec {
        struct_name,
        snake,
        attrs,
        fields,
    };
    verify_spec(&spec)?;
    Ok(spec)
}

/// 用 `grammar.rs` 自检规格，防止生成不合法或与宏定义分叉的声明。
pub fn verify_spec(spec: &ModelSpec) -> Result<()> {
    let source = render_model_source(spec);
    let parsed = parse_model_source(&source)?;
    validate_model(&parsed)
        .with_context(|| format!("模型 {} 未通过文法与必填项校验", spec.struct_name))
}

// ---- 源码模板渲染 ----
/// 渲染 `#[model]` 结构体源码。
pub fn render_model_source(spec: &ModelSpec) -> String {
    let a = &spec.attrs;
    let mut out = String::new();
    out.push_str(&format!(
        "//! {}模型：模型声明是表结构、schema 与权限的唯一真相源。\n",
        a.name.as_deref().unwrap_or(&spec.struct_name)
    ));
    out.push_str("//! 由 `cargo xtask` 生成，可继续手工微调；改动后由编译期 `ModelMeta` 统一生效。\n\n");
    out.push_str("use ims_macros::model;\n\n");

    // ---- 模型级声明 ----
    out.push_str("// ---- 模型声明 ----\n");
    out.push_str("// 权限等级显式写出，避免默认继承造成权限放宽；look/edit/delete 分别控制查看、编辑与删除。\n");
    out.push_str("#[model(\n");
    // 字符串选项加引号；权限等级必须输出裸标识符，与宏的 ident_arg 对齐。
    for (key, val) in [
        ("name", a.name.as_deref()),
        ("table", a.table.as_deref()),
        ("icon", a.icon.as_deref()),
        ("text", a.text.as_deref()),
    ] {
        if let Some(v) = val {
            out.push_str(&format!("    {} = \"{}\",\n", key, escape_rust_str(v)));
        }
    }
    for (key, val) in [
        ("look", a.look.as_deref()),
        ("edit", a.edit.as_deref()),
        ("delete", a.delete.as_deref()),
    ] {
        if let Some(v) = val {
            out.push_str(&format!("    {} = {},\n", key, v));
        }
    }
    out.push_str(")]\n");
    out.push_str(&format!("pub struct {} {{\n", spec.struct_name));

    // ---- 字段级声明 ----
    out.push_str("    // ---- 字段声明 ----\n");
    out.push_str("    // order 从 1 起连续递增；必填文本列同时声明 not_null 与 max，用于空值与长度校验。\n");
    for f in &spec.fields {
        let fa = &f.attrs;
        out.push_str(&format!(
            "    #[field({})]\n    pub {}: {},\n",
            render_field_attrs(fa),
            f.rust_name,
            f.rust_type
        ));
    }
    out.push_str("}\n");
    out
}

/// 按固定顺序输出字段属性，保证生成结果稳定可 diff。
fn render_field_attrs(fa: &FieldAttrs) -> String {
    // ---- 固定顺序输出标识、类型与权限属性 ----
    let mut items = Vec::new();
    if let Some(v) = &fa.column {
        items.push(format!("column = \"{}\"", escape_rust_str(v)));
    }
    if let Some(v) = &fa.text {
        items.push(format!("text = \"{}\"", escape_rust_str(v)));
    }
    if let Some(v) = &fa.kind {
        items.push(format!("kind = {}", v));
    }
    if let Some(v) = &fa.rust {
        items.push(format!("rust = {}", v));
    }
    if let Some(v) = fa.order {
        items.push(format!("order = {}", v));
    }
    if fa.fixed {
        items.push("fixed".to_string());
    }
    if !fa.visible {
        items.push("look = false".to_string());
    }
    if let Some(v) = &fa.look_perm {
        items.push(format!("look_perm = {}", v));
    }
    if let Some(v) = &fa.edit_perm {
        items.push(format!("edit_perm = {}", v));
    }
    if let Some(v) = &fa.by_model {
        items.push(format!("by_model = {}", v));
    }
    if let Some(v) = &fa.by_enum {
        items.push(format!("by_enum = {}", v));
    }
    if let Some(v) = &fa.function {
        items.push(format!("function = {}", v));
    }
    if fa.use_related_fk {
        items.push("use_related_fk".to_string());
    }
    // ---- 输出非空约束、长度与文本提示属性 ----
    if fa.not_null {
        items.push("not_null".to_string());
    }
    if let Some(v) = &fa.not_null_msg {
        items.push(format!("not_null_msg = \"{}\"", escape_rust_str(v)));
    }
    if fa.min != 0 {
        items.push(format!("min = {}", fa.min));
    }
    if fa.max != 0 {
        items.push(format!("max = {}", fa.max));
    }
    if let Some(v) = &fa.length_msg {
        items.push(format!("length_msg = \"{}\"", escape_rust_str(v)));
    }
    if let Some(v) = &fa.pattern {
        items.push(format!("pattern = \"{}\"", escape_rust_str(v)));
    }
    if let Some(v) = &fa.pattern_msg {
        items.push(format!("pattern_msg = \"{}\"", escape_rust_str(v)));
    }
    items.join(", ")
}

/// 渲染 `ModelHook` 骨架，与 `team-lead` 确认的 trait 签名保持一致。
pub fn render_hook_source(spec: &ModelSpec) -> String {
    let key = decap(&spec.struct_name);
    let model_name = spec.attrs.name.as_deref().unwrap_or(&spec.struct_name);
    format!(
        r#"//! {}业务钩子骨架：由 `cargo xtask` 生成。
//!
//! 钩子与审计共用同一事务句柄，写操作必须包在短事务里（见 AGENTS.md 硬规则 6）。
//! 本文件只是模板：需在 `crates/ims-core/src/hooks/mod.rs` 声明 `pub mod {};`
//! 并在装配入口调用 `{}::register(&mut hooks)` 才会生效。

use async_trait::async_trait;
use ims_common::ApiError;
use serde_json::{{Map, Value}};

use crate::hooks::{{HookContext, HookRegistry, ModelHook}};

// ---- 钩子实现 ----
/// 模型业务钩子：在写事务内补充校验，不另行开启数据库事务。
pub struct {}Hook;

/// 模型钩子的具体实现，注册后由写操作在同一事务句柄内回调。
#[async_trait]
impl ModelHook for {}Hook {{
    fn key(&self) -> &'static str {{
        "{}"
    }}

    /// 写入前校验：在此补充业务约束；不要另行开启数据库事务。
    async fn before_create(
        &self,
        _ctx: &mut HookContext<'_>,
        _body: &Map<String, Value>,
    ) -> Result<(), ApiError> {{
        Ok(())
    }}

    /// 删除前校验：在此阻止存在关联数据的删除，错误统一用业务口径。
    async fn before_delete(&self, _ctx: &mut HookContext<'_>) -> Result<(), ApiError> {{
        Ok(())
    }}
    // 其余默认空实现可直接覆写：after_create、before_update、after_update、after_delete。
}}

// ---- 注册入口 ----
/// 单一注册入口；由 `hooks/mod.rs` 在装配期调用。
pub fn register(registry: &mut HookRegistry) {{
    registry.register(std::sync::Arc::new({}Hook));
}}
"#,
        model_name,
        spec.snake,
        spec.snake,
        spec.struct_name,
        spec.struct_name,
        key,
        spec.struct_name
    )
}

/// 渲染枚举声明片段。主仓把枚举集中在 `enums.rs`，宏按 `crate::enums::<Enum>::OPTIONS` 查找。
pub fn render_enum_source(enum_name: &str) -> String {
    let snake = to_snake_case(enum_name);
    format!(
        r#"//! {} 枚举声明片段：由 `cargo xtask` 生成。
//!
//! 主仓把枚举集中在 `crates/ims-core/src/enums.rs`，宏按
//! `crate::enums::{}::OPTIONS` 引用。若采用单文件枚举模块，请将下方声明合并到
//! `enums.rs`（或在其中 `pub use` 本模块的类型）。

// ---- 枚举选项 ----
// 常量名入库、中文名用于界面展示；请按业务补齐选项，不要使用技术词作展示名。

/// 枚举选项占位类型，按业务补齐 `OPTIONS` 后可并入 `enums.rs`。
pub struct {};

/// 枚举选项声明入口，供模型宏生成下拉选项元数据。
impl {} {{
    /// 枚举选项列表：第一列为入库常量，第二列为界面展示名。
    pub const OPTIONS: &'static [(&'static str, &'static str)] = &[
        ("TODO_OPTION", "待补充"),
    ];
}}

// 文件路径提示：src/enums/{}.rs
"#,
        enum_name, enum_name, enum_name, enum_name, snake
    )
}

/// 渲染回归用例模板；在 `models/mod.rs` 导出该模型后即可纳入 `cargo test -p ims-core`。
pub fn render_regression_test(spec: &ModelSpec) -> String {
    let a = &spec.attrs;
    let key = decap(&spec.struct_name);
    let id_col = spec
        .fields
        .iter()
        .find(|f| f.attrs.kind.as_deref() == Some("MODEL_ID"))
        .and_then(|f| f.attrs.column.as_deref())
        .unwrap_or("id");
    format!(
        r#"//! {}模型回归用例模板：由 `cargo xtask` 生成。
//!
//! 在 `crates/ims-core/src/models/mod.rs` 导出 `{}` 后，本用例即可随
//! `cargo test -p ims-core` 运行；请按业务补充必填字段、枚举与权限断言。

use ims_common::meta::{{FieldType, Model, ModelPermission}};
use ims_core::models::{}::{};

#[test]
fn {}_model_meta_contract() {{
    let meta = {}::meta();
    assert_eq!(meta.key, "{}");
    assert_eq!(meta.name, "{}");
    assert_eq!(meta.table, "{}");
    assert_eq!(meta.look, ModelPermission::{});
    assert_eq!(meta.edit, ModelPermission::{});
    assert_eq!(meta.delete, ModelPermission::{});
    assert_eq!(meta.id_field().ty, FieldType::ModelId);
    assert_eq!(meta.id_column(), "{}");
    // ---- 业务回归 ----
    // 按实际业务补充 not_null、max 与关联字段断言。
}}
"#,
        a.name.as_deref().unwrap_or(&spec.struct_name),
        spec.struct_name,
        spec.snake,
        spec.struct_name,
        spec.snake,
        spec.struct_name,
        key,
        escape_rust_str(a.name.as_deref().unwrap_or("")),
        escape_rust_str(a.table.as_deref().unwrap_or("")),
        a.look.as_deref().unwrap_or("NORMAL"),
        a.edit.as_deref().unwrap_or("TEACHER"),
        a.delete.as_deref().unwrap_or("ADMIN"),
        id_col,
    )
}

// ---- 文件汇总与写盘 ----
/// 汇总一次生成的所有文件并做写盘前自检。
pub fn render_all(spec: &ModelSpec) -> Result<RenderedFiles> {
    verify_spec(spec)?;
    let mut files = BTreeMap::new();
    files.insert(
        PathBuf::from("src/models").join(format!("{}.rs", spec.snake)),
        render_model_source(spec),
    );
    files.insert(
        PathBuf::from("src/hooks").join(format!("{}.rs", spec.snake)),
        render_hook_source(spec),
    );
    files.insert(
        PathBuf::from("tests").join(format!("{}_regression.rs", spec.snake)),
        render_regression_test(spec),
    );
    for enum_name in spec_fields_enums(spec) {
        files.insert(
            PathBuf::from("src/enums").join(format!("{}.rs", to_snake_case(&enum_name))),
            render_enum_source(&enum_name),
        );
    }
    Ok(RenderedFiles { files })
}

/// 列出所有 `by_enum` 引用的枚举名。
fn spec_fields_enums(spec: &ModelSpec) -> Vec<String> {
    let mut out = Vec::new();
    for f in &spec.fields {
        if let Some(e) = &f.attrs.by_enum {
            if !out.contains(e) {
                out.push(e.clone());
            }
        }
    }
    out
}

/// 解析输出根目录：未指定 `--out` 时指向 workspace 的 `crates/ims-core`。
pub fn resolve_out_root(out: Option<&Path>) -> Result<PathBuf> {
    if let Some(dir) = out {
        return Ok(dir.to_path_buf());
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .ok_or_else(|| anyhow!("无法推导 workspace 根目录，请显式传入 --out"))?;
    Ok(root.join("crates").join("ims-core"))
}

/// 写盘；默认不覆盖已有文件，显式 `--force` 才覆盖以保护手工微调结果。
pub fn write_files(root: &Path, rendered: &RenderedFiles, force: bool) -> Result<Vec<PathBuf>> {
    let mut written = Vec::new();
    for (rel, content) in &rendered.files {
        let path = root.join(rel);
        if path.exists() && !force {
            bail!("目标文件已存在：{}（如需覆盖请加 --force）", path.display());
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("创建目录失败：{}", parent.display()))?;
        }
        fs::write(&path, content).with_context(|| format!("写入失败：{}", path.display()))?;
        written.push(path);
    }
    Ok(written)
}
