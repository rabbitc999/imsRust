//! 轻量提示词模板引擎，移植自参考实现。
//!
//! 只实现提示词需要的一小套语法，缺失变量输出空串而不中断：
//! - `{{ path.to.value }}` 变量替换；数组与对象防御性输出空串；
//! - `{% if cond %}…{% else %}…{% endif %}` 条件分支；
//! - `{% for item in list %}…{% endfor %}`，循环内可用 loop_index / loop_first / loop_last / loop_count；
//! - `{% include "name" %}` 插入另一段模板，嵌套最多 8 层；
//! - `{# 注释 #}` 解析时丢弃。
//!
//! 全部模板在编译期通过 `include_str!` 嵌入，运行时不依赖外部文件。

use serde_json::{Map, Value};

/// 编译期嵌入的模板名与源码。新增模板时在这里登记一行。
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

/// 按名字取嵌入的模板源码，找不到返回空串。
pub fn source(name: &str) -> &'static str {
    TEMPLATES.iter().find(|(n, _)| *n == name).map(|(_, s)| *s).unwrap_or("")
}

/// 词法分析产出的 token。
#[derive(Debug, Clone)]
enum Token {
    Text(String),
    Var(String),
    Tag(String, String),
}

/// 解析后的模板节点。
#[derive(Debug, Clone)]
enum Node {
    Text(String),
    Var(String),
    If { cond: String, then: Vec<Node>, otherwise: Vec<Node> },
    For { item: String, list: String, body: Vec<Node> },
    Include(String),
}

/// 把模板源码切成 token 序列，遇未闭合的 {{ / {% / {# 时报错。
fn tokenize(input: &str) -> Result<Vec<Token>, String> {
    let mut out = Vec::new();
    let mut text = String::new();
    let mut i = 0usize;
    let bytes = input.as_bytes();
    while i < bytes.len() {
        let var_at = input[i..].find("{{").map(|p| i + p);
        let tag_at = input[i..].find("{%").map(|p| i + p);
        let comment_at = input[i..].find("{#").map(|p| i + p);
        let next = [var_at, tag_at, comment_at].into_iter().flatten().min();
        let Some(next) = next else {
            text.push_str(&input[i..]);
            break;
        };
        if next > i {
            text.push_str(&input[i..next]);
        }
        if !text.is_empty() {
            out.push(Token::Text(std::mem::take(&mut text)));
        }
        if next == var_at.unwrap_or(usize::MAX) {
            let end = input[next + 2..].find("}}").map(|p| next + 2 + p)
                .ok_or_else(|| "模板里有没闭合的 {{".to_string())?;
            out.push(Token::Var(input[next + 2..end].trim().to_string()));
            i = end + 2;
        } else if next == tag_at.unwrap_or(usize::MAX) {
            let end = input[next + 2..].find("%}").map(|p| next + 2 + p)
                .ok_or_else(|| "模板里有没闭合的 {%".to_string())?;
            let body = input[next + 2..end].trim();
            let space = body.find(char::is_whitespace);
            let tag = match space {
                Some(p) => Token::Tag(body[..p].to_string(), body[p..].trim().to_string()),
                None => Token::Tag(body.to_string(), String::new()),
            };
            out.push(tag);
            i = end + 2;
        } else {
            let end = input[next + 2..].find("#}").map(|p| next + 2 + p)
                .ok_or_else(|| "模板里有没闭合的 {#".to_string())?;
            i = end + 2;
        }
    }
    if !text.is_empty() {
        out.push(Token::Text(text));
    }
    Ok(out)
}

// ---- 词法与语法分析 ----
/// 模板语法分析器。
struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

/// 把 token 流解析为可求值的模板节点树。
impl Parser {
    /// 解析节点直到遇到 stops 中的任一结束标签，返回节点列表与命中的标签。
    fn parse_until(&mut self, stops: &[&str]) -> Result<(Vec<Node>, Option<String>), String> {
        let mut out = Vec::new();
        while self.pos < self.tokens.len() {
            let token = self.tokens[self.pos].clone();
            match token {
                Token::Text(t) => {
                    out.push(Node::Text(t));
                    self.pos += 1;
                }
                Token::Var(p) => {
                    out.push(Node::Var(p));
                    self.pos += 1;
                }
                Token::Tag(name, arg) => {
                    if stops.contains(&name.as_str()) {
                        return Ok((out, Some(name)));
                    }
                    match name.as_str() {
                        "if" => {
                            self.pos += 1;
                            out.push(self.parse_if(&arg)?);
                        }
                        "for" => {
                            self.pos += 1;
                            out.push(self.parse_for(&arg)?);
                        }
                        "include" => {
                            self.pos += 1;
                            out.push(Node::Include(unquote(&arg)));
                        }
                        other => return Err(format!("未知模板标签：{}", other)),
                    }
                }
            }
        }
        Ok((out, None))
    }

    /// 解析到文件末尾，要求没有未闭合的块标签。
    fn parse_all(&mut self) -> Result<Vec<Node>, String> {
        self.parse_until(&[]).map(|(nodes, _)| nodes)
    }

    /// 解析 if/else/endif 分支，缺少 endif 时报错。
    fn parse_if(&mut self, cond: &str) -> Result<Node, String> {
        let (then_nodes, stop) = self.parse_until(&["else", "endif"])?;
        let mut otherwise = Vec::new();
        let mut terminator = stop;
        if terminator.as_deref() == Some("else") {
            self.pos += 1;
            let (else_nodes, stop2) = self.parse_until(&["endif"])?;
            otherwise = else_nodes;
            terminator = stop2;
        }
        if terminator.as_deref() != Some("endif") {
            return Err("if 没有对应的 endif".to_string());
        }
        self.pos += 1;
        Ok(Node::If { cond: cond.to_string(), then: then_nodes, otherwise })
    }

    /// 解析 for item in list 循环，缺少 endfor 时报错。
    fn parse_for(&mut self, arg: &str) -> Result<Node, String> {
        let parts: Vec<&str> = arg.splitn(2, " in ").collect();
        if parts.len() != 2 {
            return Err(format!("for 语法应为：for item in list（当前：{}）", arg));
        }
        let item = parts[0].trim().to_string();
        let list = parts[1].trim().to_string();
        let (body, stop) = self.parse_until(&["endfor"])?;
        if stop.as_deref() != Some("endfor") {
            return Err("for 没有对应的 endfor".to_string());
        }
        self.pos += 1;
        Ok(Node::For { item, list, body })
    }
}

// ---- 查找与真值判定 ----
/// 去掉字符串首尾的引号与空白。
fn unquote(value: &str) -> String {
    value.trim().trim_matches(['"', '\'']).to_string()
}

/// 在 model 与 locals（循环变量作用域）里按点路径查值。
fn lookup_scoped<'a>(model: &'a Value, locals: &'a Map<String, Value>, path: &str) -> Option<&'a Value> {
    let mut parts = path.split('.');
    let first = parts.next()?;
    let mut current = locals.get(first).or_else(|| model.get(first))?;
    for part in parts {
        current = current.get(part)?;
    }
    Some(current)
}

/// 模板真值规则：非 null / false / 0 / 空串 / 空集合为真。
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Number(n)) => n.as_f64().map(|v| v != 0.0).unwrap_or(false),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// 把 Value 转成模板输出文本；数组与对象防御性输出空串。
fn as_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => String::new(),
    }
}

/// 把模板源码经词法与语法分析转换为节点列表。
fn parse_source(source: &str) -> Result<Vec<Node>, String> {
    let tokens = tokenize(source)?;
    Parser { tokens, pos: 0 }.parse_all()
}

// ---- 渲染入口 ----
/// 用可自定义的模板表渲染指定模板；供单元测试覆盖 include 链与边界。
pub fn render_with<'a>(
    templates: &[(&'a str, &'a str)],
    name: &str,
    model: &Value,
) -> Result<String, String> {
    let lookup = |key: &str| -> Option<&'a str> {
        templates.iter().find(|(n, _)| *n == key).map(|(_, s)| *s)
    };
    let src = lookup(name).ok_or_else(|| format!("找不到模板：{}", name))?;
    let nodes = parse_source(src)?;
    let mut out = String::new();
    render_nodes(&nodes, &lookup, model, &Map::new(), &mut out, 0)?;
    Ok(out)
}

/// 递归渲染节点列表；`depth` 限制 include 嵌套层数（最多 8 层）。
fn render_nodes<'a>(
    nodes: &[Node],
    lookup: &dyn Fn(&str) -> Option<&'a str>,
    model: &Value,
    locals: &Map<String, Value>,
    out: &mut String,
    depth: usize,
) -> Result<(), String> {
    if depth > 8 {
        return Err("模板 include 层数过深".to_string());
    }
    for node in nodes {
        match node {
            Node::Text(t) => out.push_str(t),
            Node::Var(path) => out.push_str(&as_text(lookup_scoped(model, locals, path))),
            Node::If { cond, then, otherwise } => {
                let branch = if truthy(lookup_scoped(model, locals, cond)) { then } else { otherwise };
                render_nodes(branch, lookup, model, locals, out, depth)?;
            }
            Node::For { item, list: list_path, body } => {
                let list = match lookup_scoped(model, locals, list_path) {
                    Some(Value::Array(a)) => a.as_slice(),
                    _ => &[],
                };
                for (index, entry) in list.iter().enumerate() {
                    let mut scope = locals.clone();
                    scope.insert(item.clone(), entry.clone());
                    scope.insert("loop_index".into(), Value::from(index as u64));
                    scope.insert("loop_first".into(), Value::Bool(index == 0));
                    scope.insert("loop_last".into(), Value::Bool(index + 1 == list.len()));
                    scope.insert("loop_count".into(), Value::from(list.len() as u64));
                    render_nodes(body, lookup, model, &scope, out, depth)?;
                }
            }
            Node::Include(name) => {
                let src = lookup(name).ok_or_else(|| format!("找不到模板：{}", name))?;
                let nodes = parse_source(src)?;
                render_nodes(&nodes, lookup, model, locals, out, depth + 1)?;
            }
        }
    }
    Ok(())
}

/// 渲染编译期嵌入的模板；失败时返回空串，不把模板错误暴露给界面。
pub fn render(name: &str, model: &Value) -> String {
    render_with(TEMPLATES, name, model).unwrap_or_default()
}

/// 直接渲染一段模板源码，变量缺失时输出空串；语法错误返回空串。
pub fn render_source(source: &str, model: &Value) -> String {
    render_with(&[("__source__", source)], "__source__", model).unwrap_or_default()
}

/// 模板语法、循环变量、include 深度与嵌入模板的单元测试。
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
