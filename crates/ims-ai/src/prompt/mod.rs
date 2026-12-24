//! 结构化提示词组装：有序命名段落、动态上下文快照与编译期模板。
//!
//! 每个段落有稳定名称与顺序，按升序拼接并在渲染前去除首尾空白；
//! `interpolate: false` 的段落保留字面花括号，适用于操作手册原文等不可二次展开的文本。
//! 运行时事实作为独立的动态上下文快照，与固定系统段落分开保存。

/// 轻量提示词模板引擎与编译期嵌入模板。
pub mod template;

use serde_json::{json, Value};

/// 一条有序的系统提示词贡献。
#[derive(Debug, Clone)]
pub struct PromptSection {
    /// 稳定来源名称。
    pub name: String,
    /// 升序排列值，相同值按名称排序。
    pub order: i32,
    /// 段落文本，默认执行模板变量插值。
    pub text: String,
    /// 为 false 时原样保留文本中的花括号内容。
    pub interpolate: bool,
}

/// 固定系统段落的两种构造方式：插值与字面保留。
impl PromptSection {
    /// 构造可执行变量插值的段落。
    pub fn templated(name: &str, order: i32, text: String) -> Self {
        Self { name: name.to_string(), order, text, interpolate: true }
    }

    /// 构造不执行变量插值的字面段落。
    pub fn literal(name: &str, order: i32, text: String) -> Self {
        Self { name: name.to_string(), order, text, interpolate: false }
    }
}

/// 一条有序的动态上下文贡献，作为独立快照附在历史之后。
#[derive(Debug, Clone)]
pub struct PromptContext {
    /// 唯一名称。
    pub name: String,
    /// 升序排列值，相同值按名称排序。
    pub order: i32,
    /// 文本模板。
    pub text: String,
    /// 是否执行变量插值。
    pub interpolate: bool,
}

/// 动态上下文条目的构造。
impl PromptContext {
    /// 构造动态上下文条目。
    pub fn new(name: &str, order: i32, text: String) -> Self {
        Self { name: name.to_string(), order, text, interpolate: true }
    }
}

/// 一次组装的结果。
#[derive(Debug, Clone, Default)]
pub struct AssembledPrompt {
    /// 固定系统段落拼接文本。
    pub system: String,
    /// 动态运行时上下文快照。
    pub context: String,
}

// ---- 段落排序与组装入口 ----
/// 按排序把段落渲染并拼接为系统提示词。
pub fn assemble_sections(sections: Vec<PromptSection>, variables: &Value) -> String {
    let mut items = sections;
    items.sort_by(|a, b| a.order.cmp(&b.order).then(a.name.cmp(&b.name)));
    let mut parts = Vec::new();
    for section in items {
        let text = section.text.trim();
        if text.is_empty() {
            continue;
        }
        let rendered = if section.interpolate {
            template::render_source(text, variables)
        } else {
            text.to_string()
        };
        let rendered = rendered.trim();
        if !rendered.is_empty() {
            parts.push(rendered.to_string());
        }
    }
    parts.join("\n\n")
}

/// 按排序把动态上下文拼接为独立快照。
pub fn assemble_context(contexts: Vec<PromptContext>, variables: &Value) -> String {
    let mut items = contexts;
    items.sort_by(|a, b| a.order.cmp(&b.order).then(a.name.cmp(&b.name)));
    let mut parts = Vec::new();
    for context in items {
        let text = context.text.trim();
        if text.is_empty() {
            continue;
        }
        let rendered = if context.interpolate {
            template::render_source(text, variables)
        } else {
            text.to_string()
        };
        let rendered = rendered.trim();
        if !rendered.is_empty() {
            parts.push(rendered.to_string());
        }
    }
    parts.join("\n\n")
}

/// 组装本轮系统提示词与动态上下文。
///
/// 工具各自的用法与参数约束放在工具自身的描述与随附说明中，只有对该档位可见的工具才会被送入模型；
/// 这里只放跨工具规则、操作结果处理规则与操作手册，避免隐藏工具残留失效说明。
pub fn assemble(
    allow_tools: bool,
    tool_access_label: &str,
    manual: &str,
    variables: &Value,
) -> AssembledPrompt {
    let mut common = variables.clone();
    if let Some(obj) = common.as_object_mut() {
        obj.insert("allowTools".into(), json!(allow_tools));
        obj.insert("toolAccessLabel".into(), json!(tool_access_label));
    }
    let identity = template::render("identity", &common);
    let rules = template::render("cross_tool_rules", &common);
    let failure = template::render("tool_failure", &common);
    let mut manual_vars = common.clone();
    if let Some(obj) = manual_vars.as_object_mut() {
        obj.insert("hasManual".into(), json!(!manual.trim().is_empty()));
        obj.insert("manual".into(), json!(manual));
    }
    let manual_block = template::render("manual_context", &manual_vars);
    let sections = vec![
        PromptSection::templated("identity", 100, identity),
        PromptSection::templated("cross_tool_rules", 200, rules),
        PromptSection::templated("tool_failure", 300, failure),
        PromptSection::literal("operator_manual", 400, manual_block),
    ];
    let runtime = template::render("runtime_context", &common);
    let contexts = vec![PromptContext::new("runtime_snapshot", 100, runtime)];
    AssembledPrompt {
        system: assemble_sections(sections, &common),
        context: assemble_context(contexts, &common),
    }
}

/// 渲染可见能力简表，供文字协议回退路径使用；隐藏工具不会出现在简表中。
pub fn render_tool_catalog(tools: &[(String, String)]) -> String {
    let items: Vec<Value> = tools.iter()
        .map(|(name, guidance)| json!({ "name": name, "guidance": guidance }))
        .collect();
    let model = json!({ "hasTools": !items.is_empty(), "tools": items });
    template::render("tool_catalog", &model)
}

// ---- 用户侧独立模板 ----
/// 组装用户侧智能助手的稳定区与动态快照。
///
/// 用户侧与管理端使用独立模板集合：这里只放入口内服务人设、服务规则、操作结果处理规则
/// 与本入口服务说明，不引入管理端身份、通用数据入口或管理规则。
pub fn assemble_portal(
    allow_tools: bool,
    tool_access_label: &str,
    portal_name: &str,
    portal_role_label: &str,
    manual: &str,
    variables: &Value,
) -> AssembledPrompt {
    let mut common = variables.clone();
    if let Some(obj) = common.as_object_mut() {
        obj.insert("allowTools".into(), json!(allow_tools));
        obj.insert("toolAccessLabel".into(), json!(tool_access_label));
        obj.insert("portalName".into(), json!(portal_name));
        obj.insert("portalRoleLabel".into(), json!(portal_role_label));
    }
    let identity = template::render("portal_identity", &common);
    let rules = template::render("portal_service_rules", &common);
    let failure = template::render("portal_tool_failure", &common);
    let mut manual_vars = common.clone();
    if let Some(obj) = manual_vars.as_object_mut() {
        obj.insert("hasManual".into(), json!(!manual.trim().is_empty()));
        obj.insert("manual".into(), json!(manual));
    }
    let manual_block = template::render("portal_manual_context", &manual_vars);
    let sections = vec![
        PromptSection::templated("portal_identity", 100, identity),
        PromptSection::templated("portal_service_rules", 200, rules),
        PromptSection::templated("portal_tool_failure", 300, failure),
        PromptSection::literal("portal_manual", 400, manual_block),
    ];
    let context = template::render("portal_volatile_context", &common);
    AssembledPrompt {
        system: assemble_sections(sections, &common),
        context: context.trim().to_string(),
    }
}

/// 渲染用户侧可见能力简表，供文字协议回退路径使用。
pub fn render_portal_tool_catalog(tools: &[(String, String)]) -> String {
    let items: Vec<Value> = tools.iter()
        .map(|(name, guidance)| json!({ "name": name, "guidance": guidance }))
        .collect();
    let model = json!({ "hasTools": !items.is_empty(), "tools": items });
    template::render("portal_tool_catalog", &model)
}

/// 提示词段落排序、字面保护与用户侧隔离的单元测试。
#[cfg(test)]
mod tests {
    use super::*;

    /// 校验段落按 order 拼接且 literal 段落不二次展开花括号。
    #[test]
    fn assembles_sections_in_order_with_literal_guard() {
        let vars = json!({"name": "智能助手", "manual": "规则 {{ literal }}"});
        let sections = vec![
            PromptSection::templated("z", 300, "{{ manual }}".to_string()),
            PromptSection::literal("manual", 200, template::render("manual_context", &json!({"hasManual":true,"manual":"规则 {{ literal }}"}))),
            PromptSection::templated("a", 100, "你好 {{ name }}".to_string()),
        ];
        let out = assemble_sections(sections, &vars);
        assert!(out.starts_with("你好 智能助手"));
        assert!(out.contains("规则 {{ literal }}"));
        assert!(out.contains("规则 {{ literal }}"));
    }

    /// 校验稳定区包含手册与档位，能力简表不含隐藏工具。
    #[test]
    fn assemble_filters_tools_and_manual() {
        let prompt = assemble(true, "仅读取", "先查询再修改", &json!({"userName":"小张","modelNames":"工单","attachmentNames":"无"}));
        assert!(prompt.system.contains("先查询再修改"));
        assert!(prompt.system.contains("仅读取"));
        assert!(prompt.context.contains("小张"));
        let catalog = render_tool_catalog(&[("ims_query".into(), "分页查询工单与资产".into())]);
        assert!(catalog.contains("ims_query"));
        assert!(!catalog.contains("ims_delete"));
    }

    /// 校验用户侧提示词不混入管理端身份与跨能力规则。
    #[test]
    fn portal_prompt_is_isolated_from_admin_rules() {
        let vars = json!({
            "assistantName": "服务助手",
            "userName": "买家小王",
            "modelNames": "商品、订单",
            "dataScopeLabel": "仅本人数据",
            "attachmentNames": "无",
        });
        let prompt = assemble_portal(
            true, "仅本人读写", "买家服务", "普通买家", "仅可查询本人订单", &vars,
        );
        assert!(prompt.system.contains("服务于「买家服务」"));
        assert!(prompt.system.contains("仅可查询本人订单"));
        assert!(prompt.system.contains("仅本人读写"));
        assert!(!prompt.system.contains("员工查询与维护本系统的业务数据"));
        assert!(!prompt.system.contains("# 跨能力协作规则"));
        assert!(prompt.context.contains("买家小王"));
        assert!(prompt.context.contains("普通买家"));
        let catalog = render_portal_tool_catalog(&[("portal_my_orders".into(), "查看本人订单".into())]);
        assert!(catalog.contains("portal_my_orders"));
        assert!(!catalog.contains("ims_delete"));
    }
}
