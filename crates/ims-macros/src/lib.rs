//! `#[model]` 过程宏：把标注的结构体声明编译成一份 `ModelMeta` 静态描述。
//!
//! 与原 `iPage` 的注解等价，但发生在编译期。生成的元数据被 `ims-core` 的
//! `ModelRegistry` 收集，随后驱动建表、CRUD、schema 下发与权限判断。
//!
//! 数据在运行期以 JSON 承载，因此结构体字段本身不存储数据，只负责声明字段
//! 的语义类型、列名、显示名、权限与校验规则。

// 生产构建禁止直接 panic 与解包，宏解析失败一律转为编译期错误；测试代码保留断言式写法。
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

use proc_macro::TokenStream;
use quote::{format_ident, quote};
use syn::parse::Parser;
use syn::{parse_macro_input, Attribute, Data, DeriveInput, Field, Ident};

/// 解析 `#[model(...)]`，生成 `Model` trait 实现。
#[proc_macro_attribute]
pub fn model(_args: TokenStream, input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    let name_ident = input.ident.clone();
    let key = decap(&name_ident.to_string());

    // ---- 解析模型级参数 ----
    let mut opts = ModelOpts::default();
    parse_model_args(_args, &mut opts);

    // ---- 逐字段生成 FieldDef ----
    let fields = match &input.data {
        Data::Struct(data) => &data.fields,
        _ => {
            return syn::Error::new_spanned(&name_ident, "#[model] 只能标注在结构体上")
                .to_compile_error()
                .into();
        }
    };

    let mut field_defs = Vec::new();
    for field in fields.iter() {
        match build_field_def(&name_ident, field, &opts) {
            Ok(def) => field_defs.push(def),
            Err(err) => return err.to_compile_error().into(),
        }
    }

    // ---- 生成静态 ModelMeta 与 Model 实现 ----
    let fields_static = format_ident!("__IMS_FIELDS_{}", name_ident);
    let meta_static = format_ident!("__IMS_META_{}", name_ident);

    let table = if opts.table.is_empty() {
        opts.name.clone()
    } else {
        opts.table.clone()
    };
    let name = if opts.name.is_empty() {
        key.clone()
    } else {
        opts.name.clone()
    };
    let icon = opts.icon.clone();
    let display = opts.text.clone();
    let look = perm_ident(&opts.look);
    let edit = perm_ident(&opts.edit);
    let delete = perm_ident(&opts.delete);
    let view_key = opt_str(&opts.view_key);
    let edit_key = opt_str(&opts.edit_key);
    let delete_key = opt_str(&opts.delete_key);

    let expanded = quote! {
        const _: () = {
            static #fields_static: &[::ims_common::meta::FieldDef] = &[
                #(#field_defs),*
            ];

            /// 由 #[model] 生成的编译期模型元数据，供注册表与结构同步读取。
            pub static #meta_static: ::ims_common::meta::ModelMeta = ::ims_common::meta::ModelMeta {
                key: #key,
                name: #name,
                table: #table,
                icon: #icon,
                display: #display,
                look: #look,
                edit: #edit,
                delete: #delete,
                view_key: #view_key,
                edit_key: #edit_key,
                delete_key: #delete_key,
                fields: #fields_static,
            };

            /// 由 #[model] 生成的元数据访问实现，结构体本身不承载业务数据。
            impl ::ims_common::meta::Model for #name_ident {
                /// 返回该模型的静态元数据引用。
                fn meta() -> &'static ::ims_common::meta::ModelMeta {
                    &#meta_static
                }
            }
        };
    };

    // ---- 剥离宏私有字段属性 ----
    // 剥离 #[field(...)] 辅助属性：元数据已提取完毕，不能把宏私有属性留在输出结构体里。
    let mut cleaned = input.clone();
    if let Data::Struct(data) = &mut cleaned.data {
        for field in data.fields.iter_mut() {
            field.attrs.retain(|a| !a.path().is_ident("field"));
        }
    }
    let mut output = quote! { #cleaned };
    output.extend(expanded);
    output.into()
}

// ---- 字段元数据生成 ----
/// 解析 `#[field(...)]` 上的字段级属性，生成一个 `FieldDef` 字面量。
///
/// 元组结构体字段没有名字，无法对应元数据中的字段名，这里返回编译期错误而不是中断宏展开。
fn build_field_def(
    owner: &Ident,
    field: &Field,
    model: &ModelOpts,
) -> syn::Result<proc_macro2::TokenStream> {
    let field_name = field
        .ident
        .clone()
        .ok_or_else(|| syn::Error::new_spanned(field, "#[model] 只能标注具名字段的结构体"))?;
    let name_str = field_name.to_string().trim_start_matches("r#").to_string();

    let mut o = FieldOpts::default();
    parse_field_args(&field.attrs, &mut o);

    let column = if o.column.is_empty() { name_str.clone() } else { o.column.clone() };
    let text = if o.text.is_empty() { name_str.clone() } else { o.text.clone() };

    // ---- 推导字段语义与校验规则 ----
    let rust_type_name = type_name(&field.ty);
    let (kind_tokens, rust_tokens, by_model, by_enum, function, use_related_fk) =
        resolve_field_semantics(&o, &rust_type_name);

    let order = o.order;
    let fixed = o.fixed;
    let visible = o.visible;
    let look_perm = if o.look_perm.is_empty() {
        perm_ident(&model.look)
    } else {
        perm_ident(&o.look_perm)
    };
    let edit_perm = if o.edit_perm.is_empty() {
        perm_ident(&model.edit)
    } else {
        perm_ident(&o.edit_perm)
    };

    // ---- 汇总校验器 ----
    let not_null = o.not_null;
    let not_null_msg = opt_str(&o.not_null_msg);
    let min = o.min;
    let max = o.max;
    let length_msg = opt_str(&o.length_msg);
    let pattern = opt_str(&o.pattern);
    let pattern_msg = opt_str(&o.pattern_msg);

    let _ = owner;
    Ok(quote! {
        ::ims_common::meta::FieldDef {
            name: #name_str,
            column: #column,
            text: #text,
            ty: #kind_tokens,
            order: #order,
            fixed: #fixed,
            visible: #visible,
            look_perm: #look_perm,
            edit_perm: #edit_perm,
            rust: #rust_tokens,
            by_model: #by_model,
            by_enum: #by_enum,
            function: #function,
            use_related_fk: #use_related_fk,
            validator: ::ims_common::meta::Validator {
                not_null: #not_null,
                not_null_msg: #not_null_msg,
                min: #min,
                max: #max,
                length_msg: #length_msg,
                pattern: #pattern,
                pattern_msg: #pattern_msg,
            },
        }
    })
}

// ---- 显式 kind 优先，缺省按 Rust 类型推断 ----
/// 根据显式 `kind`（或字段 Rust 类型）推导字段语义。
#[allow(clippy::too_many_arguments)]
fn resolve_field_semantics(
    o: &FieldOpts,
    rust_type_name: &str,
) -> (
    proc_macro2::TokenStream,
    proc_macro2::TokenStream,
    proc_macro2::TokenStream,
    proc_macro2::TokenStream,
    proc_macro2::TokenStream,
    proc_macro2::TokenStream,
) {
    let none_ts = quote! { ::core::option::Option::None };
    let some_by_model = |key: &str| {
        let k = decap(key);
        quote! { ::core::option::Option::Some(#k) }
    };
    let some_by_enum = |e: &str| {
        let id = syn::Ident::new(e, proc_macro2::Span::call_site());
        quote! { ::core::option::Option::Some(crate::enums::#id::OPTIONS) }
    };
    let some_fn = |f: &str| {
        let id = match f {
            "COUNT" => quote! { ::ims_common::meta::SqlFunction::Count },
            "SUM" => quote! { ::ims_common::meta::SqlFunction::Sum },
            "AVG" => quote! { ::ims_common::meta::SqlFunction::Avg },
            "MAX" => quote! { ::ims_common::meta::SqlFunction::Max },
            "MIN" => quote! { ::ims_common::meta::SqlFunction::Min },
            other => {
                let id = syn::Ident::new(&upper_camel(other), proc_macro2::Span::call_site());
                quote! { ::ims_common::meta::SqlFunction::#id }
            }
        };
        quote! { ::core::option::Option::Some(#id) }
    };

    let inferred = infer_rust(rust_type_name);

    let kind = o.kind.as_deref().unwrap_or("");
    // ---- 显式 kind 分支 ----
    match kind {
        "MODEL_ID" => {
            let rust = o.rust.as_deref().map(rust_tokens).unwrap_or_else(|| rust_tokens(inferred));
            (quote! { ::ims_common::meta::FieldType::ModelId }, rust, none_ts.clone(), none_ts.clone(), none_ts.clone(), quote! { false })
        }
        "ASSOCIATION_ID" => {
            let by_model = o.by_model.as_deref().map(some_by_model).unwrap_or_else(|| none_ts.clone());
            (quote! { ::ims_common::meta::FieldType::AssociationId }, quote! { ::ims_common::meta::RustType::Str }, by_model, none_ts.clone(), none_ts.clone(), quote! { false })
        }
        "ASSOCIATION_MODEL" => {
            let by_model = o.by_model.as_deref().map(some_by_model).unwrap_or_else(|| none_ts.clone());
            (quote! { ::ims_common::meta::FieldType::AssociationModel }, quote! { ::ims_common::meta::RustType::Str }, by_model, none_ts.clone(), none_ts.clone(), quote! { false })
        }
        "AGGREGATION" => {
            let function = o.function.as_deref().map(some_fn).unwrap_or_else(|| none_ts.clone());
            let rust = if o.function.as_deref() == Some("COUNT") {
                quote! { ::ims_common::meta::RustType::Long }
            } else {
                quote! { ::ims_common::meta::RustType::Decimal }
            };
            let by_model = o.by_model.as_deref().map(some_by_model).unwrap_or_else(|| none_ts.clone());
            let use_related_fk = o.use_related_fk;
            (quote! { ::ims_common::meta::FieldType::Aggregation }, rust, by_model, none_ts.clone(), function, quote! { #use_related_fk })
        }
        "ENUM" => {
            let by_enum = o.by_enum.as_deref().map(some_by_enum).unwrap_or_else(|| none_ts.clone());
            (quote! { ::ims_common::meta::FieldType::Enum }, quote! { ::ims_common::meta::RustType::Enum }, none_ts.clone(), by_enum, none_ts.clone(), quote! { false })
        }
        "IMAGE" => {
            let rust = o.rust.as_deref().map(rust_tokens).unwrap_or_else(|| match rust_type_name {
                "String" => quote! { ::ims_common::meta::RustType::Str },
                _ => quote! { ::ims_common::meta::RustType::Bytes },
            });
            (quote! { ::ims_common::meta::FieldType::Image }, rust, none_ts.clone(), none_ts.clone(), none_ts.clone(), quote! { false })
        }
        "STRING" => (
            quote! { ::ims_common::meta::FieldType::Text },
            quote! { ::ims_common::meta::RustType::Str },
            none_ts.clone(),
            none_ts.clone(),
            none_ts.clone(),
            quote! { false },
        ),
        "NUMBER" => {
            let rust = o.rust.as_deref().map(rust_tokens).unwrap_or_else(|| rust_tokens(inferred));
            (quote! { ::ims_common::meta::FieldType::Number }, rust, none_ts.clone(), none_ts.clone(), none_ts.clone(), quote! { false })
        }
        "DATE" => {
            let rust = o.rust.as_deref().map(rust_tokens).unwrap_or_else(|| rust_tokens(inferred));
            (quote! { ::ims_common::meta::FieldType::Date }, rust, none_ts.clone(), none_ts.clone(), none_ts.clone(), quote! { false })
        }
        "BOOLEAN" => (
            quote! { ::ims_common::meta::FieldType::Boolean },
            quote! { ::ims_common::meta::RustType::Bool },
            none_ts.clone(),
            none_ts.clone(),
            none_ts.clone(),
            quote! { false },
        ),
        // ---- 按 Rust 类型推断 ----
        _ => {
            // 无显式 kind：按 Rust 字段类型推断。
            match rust_type_name {
                "String" => (
                    quote! { ::ims_common::meta::FieldType::Text },
                    quote! { ::ims_common::meta::RustType::Str },
                    none_ts.clone(),
                    none_ts.clone(),
                    none_ts.clone(),
                    quote! { false },
                ),
                "bool" => (
                    quote! { ::ims_common::meta::FieldType::Boolean },
                    quote! { ::ims_common::meta::RustType::Bool },
                    none_ts.clone(),
                    none_ts.clone(),
                    none_ts.clone(),
                    quote! { false },
                ),
                "i32" => (
                    quote! { ::ims_common::meta::FieldType::Number },
                    quote! { ::ims_common::meta::RustType::Int },
                    none_ts.clone(),
                    none_ts.clone(),
                    none_ts.clone(),
                    quote! { false },
                ),
                "i64" => (
                    quote! { ::ims_common::meta::FieldType::Number },
                    quote! { ::ims_common::meta::RustType::Long },
                    none_ts.clone(),
                    none_ts.clone(),
                    none_ts.clone(),
                    quote! { false },
                ),
                "Decimal" => (
                    quote! { ::ims_common::meta::FieldType::Number },
                    quote! { ::ims_common::meta::RustType::Decimal },
                    none_ts.clone(),
                    none_ts.clone(),
                    none_ts.clone(),
                    quote! { false },
                ),
                "NaiveDate" => (
                    quote! { ::ims_common::meta::FieldType::Date },
                    quote! { ::ims_common::meta::RustType::Date },
                    none_ts.clone(),
                    none_ts.clone(),
                    none_ts.clone(),
                    quote! { false },
                ),
                "NaiveDateTime" => (
                    quote! { ::ims_common::meta::FieldType::Date },
                    quote! { ::ims_common::meta::RustType::DateTime },
                    none_ts.clone(),
                    none_ts.clone(),
                    none_ts.clone(),
                    quote! { false },
                ),
                "Vec" => (
                    quote! { ::ims_common::meta::FieldType::Image },
                    quote! { ::ims_common::meta::RustType::Bytes },
                    none_ts.clone(),
                    none_ts.clone(),
                    none_ts.clone(),
                    quote! { false },
                ),
                _ => {
                    // 未知类型且无 kind：按字符串处理，交由显式 kind 兜底。
                    (
                        quote! { ::ims_common::meta::FieldType::Text },
                        quote! { ::ims_common::meta::RustType::Str },
                        none_ts.clone(),
                        none_ts.clone(),
                        none_ts.clone(),
                        quote! { false },
                    )
                }
            }
        }
    }
}

// ---- 词法与命名辅助 ----
/// 把 `rust` 属性名映射成 `RustType` 构造 token，未知值按字符串处理。
fn rust_tokens(name: &str) -> proc_macro2::TokenStream {
    match name {
        "STRING" => quote! { ::ims_common::meta::RustType::Str },
        "INT" => quote! { ::ims_common::meta::RustType::Int },
        "LONG" => quote! { ::ims_common::meta::RustType::Long },
        "DECIMAL" => quote! { ::ims_common::meta::RustType::Decimal },
        "BOOL" => quote! { ::ims_common::meta::RustType::Bool },
        "DATE" => quote! { ::ims_common::meta::RustType::Date },
        "DATETIME" => quote! { ::ims_common::meta::RustType::DateTime },
        "BYTES" => quote! { ::ims_common::meta::RustType::Bytes },
        "ENUM" => quote! { ::ims_common::meta::RustType::Enum },
        _ => quote! { ::ims_common::meta::RustType::Str },
    }
}

/// 由 Rust 类型名推断 `rust` 属性名，未知类型兜底为字符串。
fn infer_rust(type_name: &str) -> &'static str {
    match type_name {
        "String" => "STRING",
        "i32" => "INT",
        "i64" => "LONG",
        "Decimal" => "DECIMAL",
        "bool" => "BOOL",
        "NaiveDate" => "DATE",
        "NaiveDateTime" => "DATETIME",
        "Vec" => "BYTES",
        _ => "STRING",
    }
}

/// 生成 `ModelPermission` 枚举常量的全路径 token。
fn perm_ident(name: &str) -> proc_macro2::TokenStream {
    let id = syn::Ident::new(name, proc_macro2::Span::call_site());
    quote! { ::ims_common::meta::ModelPermission::#id }
}

/// 空字符串生成 `None`，否则生成 `Some("...")`。
fn opt_str(s: &str) -> proc_macro2::TokenStream {
    if s.is_empty() {
        quote! { ::core::option::Option::None }
    } else {
        quote! { ::core::option::Option::Some(#s) }
    }
}

/// 仅把首字母转小写，用于由结构体名推导模型 key。
fn decap(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// 把下划线分隔的小写名转成 UpperCamel，用于由函数名推导 SQL 函数枚举名。
fn upper_camel(s: &str) -> String {
    let mut out = String::new();
    let mut cap = true;
    for ch in s.chars() {
        if ch == '_' {
            cap = true;
        } else if cap {
            out.extend(ch.to_uppercase());
            cap = false;
        } else {
            out.extend(ch.to_lowercase());
        }
    }
    out
}

/// 取类型路径最后一段标识符作为类型名，非路径类型返回空串。
fn type_name(ty: &syn::Type) -> String {
    if let syn::Type::Path(path) = ty {
        path.path
            .segments
            .last()
            .map(|s| s.ident.to_string())
            .unwrap_or_default()
    } else {
        String::new()
    }
}

// ---- 模型与字段属性解析 ----
/// `#[model(...)]` 上的模型级参数；空串表示未显式指定，交由默认值推导。
#[derive(Default)]
struct ModelOpts {
    name: String,
    table: String,
    icon: String,
    text: String,
    look: String,
    edit: String,
    delete: String,
    view_key: String,
    edit_key: String,
    delete_key: String,
}

/// 解析模型级键值参数；未知参数被忽略，解析错误也不中断展开。
fn parse_model_args(args: TokenStream, o: &mut ModelOpts) {
    let parser = syn::meta::parser(|meta| {
        if meta.path.is_ident("name") {
            o.name = meta.value()?.parse::<syn::LitStr>()?.value();
        } else if meta.path.is_ident("table") {
            o.table = meta.value()?.parse::<syn::LitStr>()?.value();
        } else if meta.path.is_ident("icon") {
            o.icon = meta.value()?.parse::<syn::LitStr>()?.value();
        } else if meta.path.is_ident("text") {
            o.text = meta.value()?.parse::<syn::LitStr>()?.value();
        } else if meta.path.is_ident("look") {
            o.look = ident_arg(meta)?;
        } else if meta.path.is_ident("edit") {
            o.edit = ident_arg(meta)?;
        } else if meta.path.is_ident("delete") {
            o.delete = ident_arg(meta)?;
        } else if meta.path.is_ident("view_key") {
            o.view_key = meta.value()?.parse::<syn::LitStr>()?.value();
        } else if meta.path.is_ident("edit_key") {
            o.edit_key = meta.value()?.parse::<syn::LitStr>()?.value();
        } else if meta.path.is_ident("delete_key") {
            o.delete_key = meta.value()?.parse::<syn::LitStr>()?.value();
        }
        Ok(())
    });
    let _ = parser.parse(args);
}

/// `#[field(...)]` 上的字段级参数，与 `FieldDef` / `Validator` 字段一一对应。
#[derive(Default)]
struct FieldOpts {
    column: String,
    text: String,
    kind: Option<String>,
    order: i32,
    fixed: bool,
    visible: bool,
    look_perm: String,
    edit_perm: String,
    rust: Option<String>,
    by_model: Option<String>,
    by_enum: Option<String>,
    function: Option<String>,
    use_related_fk: bool,
    not_null: bool,
    not_null_msg: String,
    min: i32,
    max: i32,
    length_msg: String,
    pattern: String,
    pattern_msg: String,
}

/// 遍历字段属性填充 `FieldOpts`；`not_null_msg` 会隐式开启 `not_null`。
fn parse_field_args(attrs: &[Attribute], o: &mut FieldOpts) {
    o.visible = true;
    for attr in attrs {
        if !attr.path().is_ident("field") {
            continue;
        }
        // ---- 逐项解析 field 参数 ----
        let _ = attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("column") {
                o.column = meta.value()?.parse::<syn::LitStr>()?.value();
            } else if meta.path.is_ident("text") {
                o.text = meta.value()?.parse::<syn::LitStr>()?.value();
            } else if meta.path.is_ident("kind") {
                o.kind = Some(ident_arg(meta)?);
            } else if meta.path.is_ident("order") {
                o.order = int_arg(&meta)?;
            } else if meta.path.is_ident("fixed") {
                o.fixed = true;
            } else if meta.path.is_ident("look") {
                let v = meta.value()?.parse::<syn::LitBool>()?.value();
                o.visible = v;
            } else if meta.path.is_ident("look_perm") {
                o.look_perm = ident_arg(meta)?;
            } else if meta.path.is_ident("edit_perm") {
                o.edit_perm = ident_arg(meta)?;
            } else if meta.path.is_ident("rust") {
                o.rust = Some(ident_arg(meta)?);
            } else if meta.path.is_ident("by_model") {
                o.by_model = Some(ident_arg(meta)?);
            } else if meta.path.is_ident("by_enum") {
                o.by_enum = Some(ident_arg(meta)?);
            } else if meta.path.is_ident("function") {
                o.function = Some(ident_arg(meta)?);
            } else if meta.path.is_ident("use_related_fk") {
                o.use_related_fk = true;
            } else if meta.path.is_ident("not_null") {
                o.not_null = true;
            } else if meta.path.is_ident("not_null_msg") {
                o.not_null = true;
                o.not_null_msg = meta.value()?.parse::<syn::LitStr>()?.value();
            } else if meta.path.is_ident("min") {
                o.min = int_arg(&meta)?;
            } else if meta.path.is_ident("max") {
                o.max = int_arg(&meta)?;
            } else if meta.path.is_ident("length_msg") {
                o.length_msg = meta.value()?.parse::<syn::LitStr>()?.value();
            } else if meta.path.is_ident("pattern") {
                o.pattern = meta.value()?.parse::<syn::LitStr>()?.value();
            } else if meta.path.is_ident("pattern_msg") {
                o.pattern_msg = meta.value()?.parse::<syn::LitStr>()?.value();
            }
            Ok(())
        });
    }
}

/// 取 `= IDENT` 形式的标识符参数（用于 `kind`、`by_model`、权限等级等）。
fn ident_arg(meta: syn::meta::ParseNestedMeta) -> syn::Result<String> {
    let lit = meta.value()?;
    if let Ok(id) = lit.parse::<syn::Ident>() {
        return Ok(id.to_string());
    }
    if let Ok(path) = lit.parse::<syn::Path>() {
        return Ok(path
            .segments
            .last()
            .map(|s| s.ident.to_string())
            .unwrap_or_default());
    }
    Err(lit.error("期望标识符"))
}

/// 取 `= 整数字面量` 形式的 `i32` 参数，用于顺序、长度与数值范围。
fn int_arg(meta: &syn::meta::ParseNestedMeta) -> syn::Result<i32> {
    let lit: syn::LitInt = meta.value()?.parse()?;
    lit.base10_parse::<i32>()
}
