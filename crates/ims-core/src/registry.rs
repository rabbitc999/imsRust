//! 模型注册表：编译期 `ModelMeta` 的运行时集合，驱动建表、菜单与通用接口。

use ims_common::meta::ModelMeta;
use ims_common::ApiError;
use once_cell::sync::Lazy;
use std::collections::{BTreeMap, BTreeSet};

/// 不暴露为通用 CRUD 入口的模型：关联表、私有配置与大字段统一走专门接口。
pub const NOT_EXPOSED: &[&str] = &[
    "userRole",
    "rolePermission",
    "viewConfig",
    "sysFile",
    "sysSetting",
    "businessEvent",
    "aiModel",
    "recordAttachment",
];

/// 注册表，按 key 排序保证菜单与接口输出稳定。
pub struct ModelRegistry {
    all: BTreeMap<&'static str, &'static ModelMeta>,
    excluded: BTreeSet<&'static str>,
}

/// 全局注册表，由编译期模型定义装配。
pub static REGISTRY: Lazy<ModelRegistry> = Lazy::new(|| ModelRegistry::new(&crate::models::ALL_METAS, true));

/// 按 key 索引模型元数据，并维护通用 CRUD 的暴露与排除集合。
impl ModelRegistry {
    /// 以给定元数据集合构造注册表；`ai_available` 为假时隐藏智能助手配置模型。
    pub fn new(metas: &[&'static ModelMeta], ai_available: bool) -> Self {
        // ---- 收集全部模型 ----
        let mut all = BTreeMap::new();
        for meta in metas {
            all.insert(meta.key, *meta);
        }
        // ---- 排除内部与专用表 ----
        let mut excluded: BTreeSet<&'static str> = NOT_EXPOSED.iter().copied().collect();
        // 用户侧账号、示例系统与支付表只走专用接口，不进入管理端通用数据入口与菜单。
        for meta in metas {
            let table = meta.table;
            if table.starts_with("dis_")
                || table.starts_with("pay_")
                || table == "sys_portal"
                || table == "sys_portal_user"
            {
                excluded.insert(meta.key);
            }
        }
        // ---- 按部署能力裁剪 ----
        if !ai_available {
            excluded.insert("aiMcpServer");
            excluded.insert("aiSkill");
        }
        Self { all, excluded }
    }

    /// 全部模型元数据，含不暴露 CRUD 的表，供启动建表使用。
    pub fn all(&self) -> Vec<&'static ModelMeta> {
        self.all.values().copied().collect()
    }

    /// 可经通用接口访问的模型 key。
    pub fn exposed_keys(&self) -> Vec<&'static str> {
        self.all
            .keys()
            .copied()
            .filter(|key| !self.excluded.contains(key))
            .collect()
    }

    /// 按 key 取暴露的模型元数据。
    pub fn require(&self, key: &str) -> Result<&'static ModelMeta, ApiError> {
        match self.all.get(key) {
            Some(meta) if !self.excluded.contains(key) => Ok(meta),
            _ => Err(ApiError::not_found(format!("未知模型：{}", key))),
        }
    }

    /// 按 key 取任意模型元数据（含内部表），供专用接口使用。
    pub fn get(&self, key: &str) -> Option<&'static ModelMeta> {
        self.all.get(key).copied()
    }

    /// 按 key 取内部模型元数据；不存在时返回 404，但不校验通用 CRUD 暴露集合。
    pub fn require_internal(&self, key: &str) -> Result<&'static ModelMeta, ApiError> {
        self.all.get(key).copied()
            .ok_or_else(|| ApiError::not_found(format!("未知模型：{}", key)))
    }

    /// 菜单分组，由表名前缀推导，新增模型无需改配置。
    pub fn group_of(meta: &ModelMeta) -> &'static str {
        ModelMeta::group_of(meta.table)
    }
}
