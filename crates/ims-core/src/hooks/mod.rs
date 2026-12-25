//! 模型扩展点与统一注册入口。
//!
//! 通用 `CrudService` 负责权限、数据范围、事务与审计；模型差异全部通过
//! `ModelHook` 注入，并且钩子与审计共用同一事务句柄，失败时一起回滚。

use async_trait::async_trait;
use ims_common::meta::ModelMeta;
use ims_common::ApiError;
use ims_db::session::{Db, Tx};
use crate::registry::ModelRegistry;
use ims_security::LoginUser;
use serde_json::{Map, Value};
use std::sync::Arc;

/// 内置模型钩子：用户密码与角色同步、智能助手配置热生效，关联写入复用同一事务句柄。
pub mod builtin;

/// 钩子执行上下文：携带同一事务句柄与当前操作行，禁止使用事务外连接。
pub struct HookContext<'a, 'b> {
    pub db: &'a Db,
    pub tx: &'a mut Tx<'b>,
    pub meta: &'static ModelMeta,
    pub registry: &'static ModelRegistry,
    pub row: &'a mut Map<String, Value>,
    pub user: &'a LoginUser,
}

/// 模型差异的唯一扩展点，按模型 key 匹配。
#[async_trait]
pub trait ModelHook: Send + Sync {
    /// 处理的模型 key，如 `user`、`ticket`。
    fn key(&self) -> &'static str;

    /// 新增前校验与补全，可修改 `ctx.row`。
    async fn before_create(
        &self,
        _ctx: &mut HookContext<'_, '_>,
        _body: &Map<String, Value>,
    ) -> Result<(), ApiError> {
        Ok(())
    }

    /// 新增后、提交前，用于写关联表或事件。
    async fn after_create(&self, _ctx: &mut HookContext<'_, '_>) -> Result<(), ApiError> {
        Ok(())
    }

    /// 修改前校验与补全，可修改 `ctx.row`。
    async fn before_update(
        &self,
        _ctx: &mut HookContext<'_, '_>,
        _before: &Map<String, Value>,
        _body: &Map<String, Value>,
    ) -> Result<(), ApiError> {
        Ok(())
    }

    /// 修改后、提交前，用于写关联表。
    async fn after_update(
        &self,
        _ctx: &mut HookContext<'_, '_>,
        _before: &Map<String, Value>,
        _body: &Map<String, Value>,
    ) -> Result<(), ApiError> {
        Ok(())
    }

    /// 删除前防呆校验。
    async fn before_delete(&self, _ctx: &mut HookContext<'_, '_>) -> Result<(), ApiError> {
        Ok(())
    }

    /// 删除后、提交前，用于清理关联或记录事件。
    async fn after_delete(&self, _ctx: &mut HookContext<'_, '_>) -> Result<(), ApiError> {
        Ok(())
    }
}

// ---- 注册表 ----

/// 单一钩子注册入口，启动时装配所有内置钩子。
#[derive(Default)]
pub struct HookRegistry {
    hooks: Vec<Arc<dyn ModelHook>>,
}

/// 钩子注册表实现：按模型 key 分发已注册钩子。
impl HookRegistry {
    /// 注册一个模型钩子。
    pub fn register(&mut self, hook: Arc<dyn ModelHook>) {
        self.hooks.push(hook);
    }

    /// 取指定模型 key 的全部钩子。
    pub fn for_key(&self, key: &str) -> Vec<&dyn ModelHook> {
        self.hooks
            .iter()
            .filter(|h| h.key() == key)
            .map(|h| h.as_ref())
            .collect()
    }
}
