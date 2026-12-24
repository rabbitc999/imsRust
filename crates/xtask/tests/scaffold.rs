//! 脚手架产物的回归用例：断言生成文件能通过 `ims-macros` 对齐的文法与必填项校验。
//!
//! 为什么用源码级校验而不是直接编译生成物：生成文件只是模板，尚未登记到
//! `models/mod.rs`，因此回归用例直接在内存中解析生成源码，防止模板与宏解析规则分叉。

use std::fs;
use std::path::PathBuf;

use anyhow::Result;
use xtask::grammar::{parse_model_source, validate_model};
use xtask::scaffold::{
    build_new_model_spec, parse_field_spec, render_all, resolve_out_root, write_files,
    NewModelOptions,
};
/// 构造示例模型脚手架参数。
fn example_opts() -> NewModelOptions {
    NewModelOptions {
        class_name: "客户".to_string(),
        table: "ims_customer".to_string(),
        name: Some("客户".to_string()),
        icon: None,
        text: None,
        look: None,
        edit: None,
        delete: None,
        fields: vec!["name:string:客户名称:not_null,max_length=64".to_string()],
        out: None,
        force: false,
    }
}
/// 验证示例模型计划包含必需组成。
#[test]
fn plan_example_generates_valid_model_with_required_parts() -> Result<()> {
    let spec = build_new_model_spec(&example_opts())?;
    let rendered = render_all(&spec)?;
    let model_src = rendered
        .files
        .get(&PathBuf::from("src/models/customer.rs"))
        .expect("应生成 customer.rs");

    let parsed = parse_model_source(model_src)?;
    validate_model(&parsed)?;

    // 显式权限等级与唯一主键
    assert_eq!(parsed.attrs.look.as_deref(), Some("NORMAL"));
    assert_eq!(parsed.attrs.edit.as_deref(), Some("TEACHER"));
    assert_eq!(parsed.attrs.delete.as_deref(), Some("ADMIN"));
    let ids: Vec<_> = parsed
        .fields
        .iter()
        .filter(|f| f.attrs.kind.as_deref() == Some("MODEL_ID"))
        .collect();
    assert_eq!(ids.len(), 1);
    assert_eq!(ids[0].attrs.column.as_deref(), Some("customer_id"));
    assert!(ids[0].attrs.not_null && ids[0].attrs.max == 255);

    // 必填文本列同时具备 not_null 与长度限制；max_length=64 已映射为宏的 max = 64
    let name = parsed.fields.iter().find(|f| f.rust_name == "name").unwrap();
    assert_eq!(name.attrs.column.as_deref(), Some("name"));
    assert_eq!(name.attrs.text.as_deref(), Some("客户名称"));
    assert!(name.attrs.not_null);
    assert_eq!(name.attrs.max, 64);

    // 同时产出钩子骨架与回归用例模板
    assert!(rendered.files.contains_key(&PathBuf::from("src/hooks/customer.rs")));
    assert!(rendered
        .files
        .contains_key(&PathBuf::from("tests/customer_regression.rs")));
    assert_eq!(rendered.files.len(), 3);
    Ok(())
}
/// 验证枚举字段生成对应枚举声明。
#[test]
fn enum_field_generates_enum_declaration() -> Result<()> {
    let mut opts = example_opts();
    opts.fields.push(
        "status:enum:客户状态:by_enum=CustomerStatus,not_null,max_length=64".to_string(),
    );
    let spec = build_new_model_spec(&opts)?;
    let rendered = render_all(&spec)?;

    let model = parse_model_source(
        rendered
            .files
            .get(&PathBuf::from("src/models/customer.rs"))
            .unwrap(),
    )?;
    validate_model(&model)?;
    assert_eq!(model.required_enums(), vec!["CustomerStatus".to_string()]);
    let enum_src = rendered
        .files
        .get(&PathBuf::from("src/enums/customer_status.rs"))
        .expect("应生成枚举文件");
    assert!(enum_src.contains("pub struct CustomerStatus;"));
    assert!(enum_src.contains("crate::enums::CustomerStatus::OPTIONS"));
    Ok(())
}
/// 验证全部简写类型可通过语法校验。
#[test]
fn all_shorthand_types_validate_against_grammar() -> Result<()> {
    let shorthands = [
        "string", "model_id", "association_id", "association_model", "aggregation", "enum",
        "number", "int", "long", "bool", "date", "datetime", "time", "image",
    ];
    let mut fields = Vec::new();
    for (i, ty) in shorthands.iter().enumerate() {
        fields.push(format!("f{}:{}:字段{}:not_null", i, ty, i));
    }
    let mut opts = example_opts();
    opts.fields = fields;
    let spec = build_new_model_spec(&opts)?;
    let rendered = render_all(&spec)?;
    let parsed = parse_model_source(
        rendered
            .files
            .get(&PathBuf::from("src/models/customer.rs"))
            .unwrap(),
    )?;
    validate_model(&parsed)?;
    // `model_id` 简写已声明主键，不再自动补主键
    assert_eq!(parsed.fields.len(), shorthands.len());
    assert_eq!(
        parsed
            .fields
            .iter()
            .filter(|f| f.attrs.kind.as_deref() == Some("MODEL_ID"))
            .count(),
        1
    );
    Ok(())
}
/// 验证非法或冲突属性会被语法校验拦截。
#[test]
fn divergent_attributes_are_caught_by_grammar() -> Result<()> {
    let spec = build_new_model_spec(&example_opts())?;
    let rendered = render_all(&spec)?;
    let model = rendered
        .files
        .get(&PathBuf::from("src/models/customer.rs"))
        .unwrap();

    // 去掉显式权限应被校验拦住
    let no_perm = model.replace("    look = NORMAL,\n", "");
    assert_ne!(no_perm, *model);
    let p = parse_model_source(&no_perm)?;
    assert!(validate_model(&p).is_err());

    // 引入宏不接受的属性名应被严格解析拦住
    let bad_opt = model.replace("max = 64", "max_length = 64");
    assert!(parse_model_source(&bad_opt).is_err());

    // 非法权限标识符应被拦住
    let bad_perm = model.replace("look = NORMAL", "look = SUPERUSER");
    assert!(parse_model_source(&bad_perm).is_err());
    Ok(())
}
/// 验证覆盖已有文件需要显式强制参数。
#[test]
fn write_files_requires_force_to_overwrite() -> Result<()> {
    let root = std::env::temp_dir().join(format!("xtask_scaffold_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let spec = build_new_model_spec(&example_opts())?;
    let rendered = render_all(&spec)?;
    let written = write_files(&root, &rendered, false)?;
    assert_eq!(written.len(), rendered.files.len());
    assert!(write_files(&root, &rendered, false).is_err());
    let overwritten = write_files(&root, &rendered, true)?;
    assert_eq!(overwritten.len(), rendered.files.len());
    fs::remove_dir_all(&root)?;

    // 默认输出根目录指向 workspace 的 crates/ims-core
    assert!(resolve_out_root(None)?.ends_with("crates/ims-core"));
    Ok(())
}
/// 验证字段定义能解析非空与最大长度属性。
#[test]
fn field_spec_parses_not_null_and_max_length() -> Result<()> {
    let f = parse_field_spec("name:string:客户名称:not_null,max_length=64", 2)?;
    assert_eq!(f.rust_name, "name");
    assert!(f.attrs.not_null);
    assert_eq!(f.attrs.max, 64);
    assert_eq!(f.attrs.kind.as_deref(), Some("STRING"));
    Ok(())
}
