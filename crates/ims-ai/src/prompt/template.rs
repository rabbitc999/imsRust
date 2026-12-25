//! 提示词模板薄封装：模板表在编译期嵌入，渲染语法复用 `ims_common::template`。
//!
//! 本模块只登记提示词模板名与源码，解析、求值与 include 能力统一由公共模板引擎提供；
//! 运行时不读取外部文件，模板缺失或语法错误时按既有约定回退为空串。

use serde_json::Value;

/// 编译期嵌入的提示词模板名与源码。新增模板时在这里登记一行。
pub static TEMPLATES: &[(&str, &str)] = &[
    ("identity", include_str!("../../prompts/identity.tmpl")),
    ("cross_tool_rules", include_str!("../../prompts/cross_tool_rules.tmpl")),
    ("tool_failure", include_str!("../../prompts/tool_failure.tmpl")),
    ("manual_context", include_str!("../../prompts/manual_context.tmpl")),
    ("runtime_context", include_str!("../../prompts/runtime_context.tmpl")),
    ("volatile_context", include_str!("../../prompts/volatile_context.tmpl")),
    ("portal_identity", include_str!("../../prompts/portal_identity.tmpl")),
    ("portal_service_rules", include_str!("../../prompts/portal_service_rules.tmpl")),
    ("portal_tool_failure", include_str!("../../prompts/portal_tool_failure.tmpl")),
    ("portal_manual_context", include_str!("../../prompts/portal_manual_context.tmpl")),
    ("portal_volatile_context", include_str!("../../prompts/portal_volatile_context.tmpl")),
    ("portal_tool_catalog", include_str!("../../prompts/portal_tool_catalog.tmpl")),
    ("runtime_time", include_str!("../../prompts/runtime_time.tmpl")),
    ("summary_shape", include_str!("../../prompts/summary_shape.tmpl")),
    ("tool_catalog", include_str!("../../prompts/tool_catalog.tmpl")),
    ("tool_catalog_item", include_str!("../../prompts/tool_catalog_item.tmpl")),
];

/// 按名字取嵌入的提示词模板源码，找不到返回空串。
pub fn source(name: &str) -> &'static str {
    TEMPLATES.iter().find(|(n, _)| *n == name).map(|(_, s)| *s).unwrap_or("")
}

/// 用给定的模板表渲染指定模板；测试可注入临时模板覆盖 include 链与边界。
pub fn render_with<'a>(
    templates: &[(&'a str, &'a str)],
    name: &str,
    model: &Value,
) -> Result<String, String> {
    ims_common::template::render_with(templates, name, model)
}

/// 渲染编译期嵌入的提示词模板；失败时返回空串，不把模板错误暴露给界面。
pub fn render(name: &str, model: &Value) -> String {
    render_with(TEMPLATES, name, model).unwrap_or_default()
}

/// 直接渲染一段提示词模板源码，变量缺失时输出空串；语法错误返回空串。
pub fn render_source(source: &str, model: &Value) -> String {
    render_with(&[("__source__", source)], "__source__", model).unwrap_or_default()
}

/// 模板语法、循环变量、include 深度与嵌入模板渲染的回归测试。
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 校验变量替换、条件分支、注释丢弃与数组防御性输出空串。
    #[test]
    fn variables_if_else_and_comments() {
        let templates = [("t", "{# 忽略这段 #}你好 {{ user.name }}，{% if vip %}尊贵{% else %}普通{% endif %} {{ missing }}")];
        let out = render_with(&templates, "t", &json!({"user": {"name": "小李"}, "vip": true})).unwrap();
        assert_eq!(out, "你好 小李，尊贵 ");
        let out = render_with(&templates, "t", &json!({"user": {"name": "小王"}, "vip": false})).unwrap();
        assert_eq!(out, "你好 小王，普通 ");
        assert!(render_with(&templates, "t", &json!({"user": {"name": ["数组"]}})).unwrap().contains("你好 ，普通"));
    }

    /// 校验循环内置的索引、首尾与总数变量。
    #[test]
    fn for_loop_variables() {
        let templates = [("t", "{% for item in items %}{{ loop_index }}:{{ item.name }}{% if loop_first %}(首){% endif %}{% if loop_last %}(末){% endif %}/{{ loop_count }};{% endfor %}")];
        let out = render_with(&templates, "t", &json!({"items": [{"name": "甲"}, {"name": "乙"}]})).unwrap();
        assert_eq!(out, "0:甲(首)/2;1:乙(末)/2;");
    }

    /// 校验 include 链展开与自包含死循环被深度限制拦截。
    #[test]
    fn include_chain_and_depth_limit() {
        let templates = [
            ("a", "A{% include \"b\" %}"),
            ("b", "B{% include \"c\" %}"),
            ("c", "C{{ x }}"),
        ];
        assert_eq!(render_with(&templates, "a", &json!({"x": "!"})).unwrap(), "ABC!");
        let nested = [
            ("a", "{% include \"a\" %}"),
        ];
        assert!(render_with(&nested, "a", &json!({})).is_err());
    }

    /// 校验未闭合的各类分隔符及块标签均返回错误。
    #[test]
    fn unclosed_delimiters_report_errors() {
        assert!(render_with(&[("t", "未闭合 {{ name")], "t", &json!({})).is_err());
        assert!(render_with(&[("t", "未闭合 {% if x")], "t", &json!({})).is_err());
        assert!(render_with(&[("t", "未闭合 {# note")], "t", &json!({})).is_err());
        assert!(render_with(&[("t", "{% if x %}无结尾")], "t", &json!({"x": true})).is_err());
        assert!(render_with(&[("t", "{% for a in b %}无结尾")], "t", &json!({"b": [1]})).is_err());
    }

    /// 校验编译期嵌入的业务模板可正常渲染且无残留占位符。
    #[test]
    fn embedded_business_templates_render() {
        let out = render("identity", &json!({"assistantName": "智能助手"}));
        assert!(out.contains("智能助手"));
        assert!(!out.contains("{{"));
    }
}
