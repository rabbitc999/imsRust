//! 操作手册加载：只读取纯文本说明并注入上下文，不执行任何脚本。
//!
//! 手册目录中的说明文本用于告诉模型在本系统中如何按步骤操作；
//! 即使手册内容提到命令或代码，也只作为文字数据，不获得额外工具权限。

use crate::types::SkillConfig;
use std::path::{Path, PathBuf};

/// 内置操作手册的七条可执行规则。
pub const DEFAULT_MANUAL: &str = r#"# 智能助手操作手册

1. 修改或删除记录前，先用 ims_model_schema 查看字段定义与必填项。
2. 不编造记录主键；查不到时如实说明，不猜测编号。
3. 删除记录前必须向用户二次确认，并确认账号具备删除权限。
4. 修改完成后回读一次，确认写入结果与预期一致。
5. 批量操作拆成多次单条执行，逐条核对结果。
6. 权限不足时如实说明原因，不尝试绕过或构造其他身份。
7. 不泄露密码、密钥等敏感字段，不在回复中展示完整凭据。

## 可用的业务模型

下表仅列出当前账号可见的业务对象名称与标识，具体字段以工具返回的结构为准。
"#;

/// 已加载的手册集合。
#[derive(Debug, Default)]
pub struct ManualSet {
    /// 已加载的手册名称。
    pub names: Vec<String>,
    /// 加载失败的业务提示。
    pub errors: Vec<String>,
    /// 当前激活的手册纯文本。
    pub active: String,
    /// 已加载手册的纯文本，按名称索引。
    pub texts: std::collections::BTreeMap<String, String>,
}

/// 手册的激活与停用。
impl ManualSet {
    /// 激活已加载的手册；空名称表示停用。
    pub fn activate(&mut self, name: &str) -> Result<(), String> {
        if name.is_empty() {
            self.active.clear();
            return Ok(());
        }
        let text = self.texts.get(name).ok_or_else(|| "找不到指定的操作手册".to_string())?.clone();
        self.active = text;
        Ok(())
    }
}

/// 从配置表加载全部启用的手册，并在未配置内置手册时自动补充默认规则。
pub fn load(configs: &[SkillConfig], model_keys: &[(String, String)]) -> ManualSet {
    let mut set = ManualSet::default();
    let mut configured_default = false;
    let mut activated = false;
    for config in configs {
        if config.name == "ims-assistant" {
            configured_default = true;
        }
        if !config.enabled {
            continue;
        }
        match read_manual(&config.directory) {
            Ok(text) => {
                let name = config.name.clone();
                set.names.push(name.clone());
                set.texts.insert(name.clone(), text);
                if config.auto_activate {
                    let _ = set.activate(&name);
                    activated = true;
                }
            }
            Err(_) => set.errors.push(format!("操作手册「{}」暂不可用，请检查目录配置", config.name)),
        }
    }
    if !configured_default && !set.texts.contains_key("ims-assistant") {
        let mut text = String::from(DEFAULT_MANUAL);
        for (key, name) in model_keys {
            text.push_str(&format!("- {}（{}）\n", name, key));
        }
        set.names.push("ims-assistant".to_string());
        set.texts.insert("ims-assistant".to_string(), text.clone());
        if !activated {
            set.active = text;
        }
    }
    set
}

// ---- 目录读取与正文清洗 ----
/// 读取目录中的说明文本，最大 64KiB；不解析或执行任何脚本。
pub fn read_manual(directory: &str) -> Result<String, String> {
    if directory.trim().is_empty() {
        return Err("手册目录为空".to_string());
    }
    let path = PathBuf::from(directory);
    let canonical = path.canonicalize().map_err(|_| "手册目录不存在".to_string())?;
    read_manual_from_dir(&canonical)
}

/// 从规范化目录读取 `SKILL.md` 文本。
pub fn read_manual_from_dir(dir: &Path) -> Result<String, String> {
    let file = dir.join("SKILL.md");
    let meta = std::fs::metadata(&file).map_err(|_| "手册文件不存在".to_string())?;
    if meta.len() > 65536 {
        return Err("手册内容过长".to_string());
    }
    let content = std::fs::read_to_string(&file).map_err(|_| "手册内容无法读取".to_string())?;
    Ok(strip_frontmatter(&content))
}

/// 去掉头部的说明分隔块，保留纯文本正文。
pub fn strip_frontmatter(content: &str) -> String {
    let trimmed = content.trim_start();
    if let Some(rest) = trimmed.strip_prefix("---") {
        if let Some(end) = rest.find("\n---") {
            return rest[end + 4..].trim().to_string();
        }
    }
    trimmed.trim().to_string()
}

/// 纯文本手册加载与头部信息剥离的单元测试。
#[cfg(test)]
mod tests {
    use super::*;

    /// 校验手册按纯文本加载、不执行脚本且自动补充默认规则。
    #[test]
    fn loads_plain_text_manual_without_executing() {
        let dir = std::env::temp_dir().join(format!("ims_manual_test_{}", ims_common::util::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "---\nname: demo\n---\n先查询再修改\n").unwrap();
        let config = SkillConfig { name: "demo".into(), directory: dir.to_string_lossy().into(), enabled: true, auto_activate: true };
        let set = load(&[config], &[("ticket".into(), "工单".into())]);
        assert_eq!(set.names, vec!["demo", "ims-assistant"]);
        assert_eq!(set.active, "先查询再修改");
        assert!(set.texts["ims-assistant"].contains("工单（ticket）"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 校验仅剥离头部的 YAML 式分隔块。
    #[test]
    fn strips_frontmatter() {
        assert_eq!(strip_frontmatter("---\nname: x\n---\n正文"), "正文");
        assert_eq!(strip_frontmatter("直接正文"), "直接正文");
    }
}
