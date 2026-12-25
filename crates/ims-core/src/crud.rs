//! 通用 CRUD：权限、数据范围、查询、钩子、审计的唯一入口。
//!
//! 列表走 `apply_scope` 生成 SQL 条件，单行走 `visible_row` 做内存比较，
//! 两处必须同步修改；关键字搜索采用「先查命中主键再 IN 过滤」两段式，
//! 值一律走占位符，标识符只来自 `ModelMeta`。

use crate::association::AssociationAccess;
use crate::audit::AuditService;
use crate::hooks::{HookContext, HookRegistry};
use crate::meta_service::MetaService;
use crate::registry::ModelRegistry;
use ims_common::meta::{FieldDef, FieldType, ModelMeta, OperatorType, RustType, SqlFunction};
use ims_common::util::{format_date, format_datetime, new_id, now, NO_MATCH};
use ims_common::ApiError;
use ims_db::dialect_manager::{dialect_impl, Dialect};
use ims_db::integrity::{ensure_associations_exist, ensure_no_incoming_references, needs_app_integrity};
use ims_db::query::{Query, SqlStatement};
use ims_db::session::Db;
use ims_db::sql;
use ims_db::value::SqlValue;
use ims_security::{DataScope, LoginUser};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

/// 关键字搜索最多收集的主键数量。
const KEYWORD_LIMIT: usize = 2000;
/// 默认每页条数。
const DEFAULT_PAGE_SIZE: i64 = 20;
/// 单页上限，防止一次拉取过多数据。
const MAX_PAGE_SIZE: i64 = 200;

/// 分页响应，与旧版 `PageResult` 字段一致。
#[derive(Debug, Serialize)]
pub struct PageResult {
    /// 当前页经权限、数据范围与字段可见性处理后的行数据。
    pub rows: Vec<Value>,
    /// 当前数据范围下满足条件的总行数，用于前端分页。
    pub total: i64,
    /// 当前页码，从 1 开始。
    pub page: i64,
    /// 每页条数，受单页上限约束。
    pub size: i64,
    /// 总页数，由总行数与每页条数向上取整得到。
    pub pages: i64,
}


/// 通用业务服务。
pub struct CrudService {
    db: Db,
    registry: &'static ModelRegistry,
    meta: Arc<MetaService>,
    audit: AuditService,
    hooks: Arc<HookRegistry>,
    associations: Arc<AssociationAccess>,
    /// 防重复提交的短窗毫秒数，0 表示关闭。
    dedup_window_ms: i64,
    dedup: parking_lot::Mutex<BTreeMap<String, Instant>>,
}

/// 通用 CRUD 实现：权限、数据范围、钩子与审计在此统一编排。
impl CrudService {
    /// 构造服务；`dedup_window_ms` 为 0 时不做短窗去重。
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        db: Db,
        registry: &'static ModelRegistry,
        meta: Arc<MetaService>,
        audit: AuditService,
        hooks: Arc<HookRegistry>,
        associations: Arc<AssociationAccess>,
        dedup_window_ms: i64,
    ) -> Self {
        Self {
            db,
            registry,
            meta,
            audit,
            hooks,
            associations,
            dedup_window_ms,
            dedup: parking_lot::Mutex::new(BTreeMap::new()),
        }
    }

/// 暴露数据库连接，供统计与附件等专用服务读写。
    pub fn db(&self) -> &Db {
        &self.db
    }

/// 暴露模型注册表，供外部按 key 获取元数据。
    pub fn registry(&self) -> &'static ModelRegistry {
        self.registry
    }

/// 暴露元数据服务，供外部复用权限判定。
    pub fn meta_service(&self) -> &MetaService {
        &self.meta
    }

/// 暴露关联访问服务，供外部复用选项与外键校验。
    pub fn associations(&self) -> &AssociationAccess {
        &self.associations
    }

/// 暴露审计服务，供外部在同一事务内写日志。
    pub fn audit(&self) -> &AuditService {
        &self.audit
    }

/// 暴露钩子注册表，供外部检查已注册的模型钩子。
    pub fn hooks(&self) -> &HookRegistry {
        &self.hooks
    }

    // ---- 查询入口 ----

    /// 分页查询，应用数据范围、关键字、字段筛选、关联与聚合。
    pub async fn page(
        &self,
        user: &LoginUser,
        key: &str,
        params: &BTreeMap<String, String>,
    ) -> Result<PageResult, ApiError> {
        let meta = self.registry.require(key)?;
        self.require_view(user, meta, key)?;
        // ---- 权限与查询组装 ----
        let query = self.build_query(user, meta, params).await?;
        let page = number(params.get("page"), 1, 1, i64::MAX);
        let size = number(params.get("size"), DEFAULT_PAGE_SIZE, 1, MAX_PAGE_SIZE);
        let result = self.db.select_page(&query, page, size).await?;
        let mut rows = Vec::with_capacity(result.rows.len());
        // ---- 逐行加工为输出结构 ----
        for row in &result.rows {
            rows.push(self.to_row(user, meta, row).await?);
        }
        Ok(PageResult { rows, total: result.total, page: result.page, size: result.size, pages: result.pages })
    }

    /// 当前用户可见行数，用于工作台统计；无查看权限返回 0。
    pub async fn count(&self, user: &LoginUser, key: &str) -> Result<i64, ApiError> {
        let meta = self.registry.require(key)?;
        if !self.meta.can_view(user, meta, key) {
            return Ok(0);
        }
        let mut query = Query::of(meta);
        self.apply_scope(user, meta, &mut query)?;
        self.db.count(&query).await
    }

    /// 按主键取单行，超出数据范围返回 403。
    pub async fn get(&self, user: &LoginUser, key: &str, id: &str) -> Result<Value, ApiError> {
        let meta = self.registry.require(key)?;
        self.require_view(user, meta, key)?;
        let row = self.require_row(meta, id).await?;
        if !self.visible_row(user, meta, &row) {
            return Err(ApiError::forbidden("无权查看该记录"));
        }
        self.to_row(user, meta, &row).await
    }

    /// 不检查权限直接按主键读取行数据，供专用服务在权限校验后复用。
    pub async fn raw_row(&self, key: &str, id: &str) -> Result<Option<Map<String, Value>>, ApiError> {
        let meta = self.registry.get(key).ok_or_else(|| ApiError::not_found("未知模型"))?;
        self.db.find_by_id(meta, id).await
    }

    /// 按模型元数据读取行数据。
    pub async fn raw_row_of(&self, meta: &ModelMeta, id: &str) -> Result<Option<Map<String, Value>>, ApiError> {
        self.db.find_by_id(meta, id).await
    }

    /// 工单报表共用的日期与部门筛选，复用列表的数据范围。
    pub async fn tickets_for_report(
        &self,
        user: &LoginUser,
        from: Option<&str>,
        to: Option<&str>,
        department: Option<&str>,
    ) -> Result<Vec<Map<String, Value>>, ApiError> {
        let meta = self.registry.require("ticket")?;
        self.require_view(user, meta, "ticket")?;
        let mut query = Query::of(meta);
        // ---- 数据范围与日期、部门筛选 ----
        self.apply_scope(user, meta, &mut query)?;
        if let Some(start) = report_date(from)? {
            query.where_value("createdAt", OperatorType::Gte, SqlValue::DateTime(day_start(start)?));
        }
        if let Some(end) = report_date(to)? {
            query.where_value("createdAt", OperatorType::Lt, SqlValue::DateTime(next_day_start(end)?));
        }
        if let Some(dept) = department.filter(|d| !d.trim().is_empty()) {
            query.where_eq("deptId", SqlValue::Str(dept.trim().to_string()));
        }
        query.order_by("createdAt", true);
        query.order_by(meta.id_field().name, false);
        self.db.select_all(&query).await
    }

    /// 构造列表查询（导出与分页共用同一套过滤与范围）。
    pub async fn build_query(
        &self,
        user: &LoginUser,
        meta: &'static ModelMeta,
        params: &BTreeMap<String, String>,
    ) -> Result<Query<'static>, ApiError> {
        let mut query = Query::with_dialect(meta, self.db.dialect());
        // ---- 数据范围与关键字、字段筛选 ----
        self.apply_scope(user, meta, &mut query)?;
        self.apply_keyword(user, meta, &mut query, params.get("kw")).await?;
        self.apply_filters(user, meta, &mut query, params).await?;
        if meta.key == "ticket" {
        // ---- 工单专用筛选 ----
            self.ticket_filters(&mut query, params)?;
        }
        // ---- 关联 JOIN 与排序 ----
        self.apply_joins(user, meta, &mut query);
        self.apply_sort(user, meta, &mut query, params.get("sort"), params.get("order"));
        Ok(query)
    }

    /// 工单专用筛选：校验起止日期顺序并转换为左闭右开的时间区间。
    fn ticket_filters(&self, query: &mut Query<'_>, params: &BTreeMap<String, String>) -> Result<(), ApiError> {
        let start = report_date(params.get("from").map(String::as_str))?;
        let end = report_date(params.get("to").map(String::as_str))?;
        if let (Some(a), Some(b)) = (start, end) {
            if b < a {
                return Err(ApiError::bad_request("结束日期不能早于开始日期"));
            }
        }
        if let Some(a) = start {
            query.where_value("createdAt", OperatorType::Gte, SqlValue::DateTime(day_start(a)?));
        }
        if let Some(b) = end {
            query.where_value("createdAt", OperatorType::Lt, SqlValue::DateTime(next_day_start(b)?));
        }
        if let Some(dept) = params.get("department").filter(|d| !d.trim().is_empty()) {
            query.where_eq("deptId", SqlValue::Str(dept.trim().to_string()));
        }
        Ok(())
    }

    // ---- 写入入口 ----

    /// 新增记录，事务内写实体、关联表与审计。
    pub async fn create(
        &self,
        user: &LoginUser,
        key: &str,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        let meta = self.registry.require(key)?;
        self.require_edit(user, meta, key)?;
        // ---- 防重复提交与请求体加工 ----
        self.check_dedup(user, key, "CREATE", body)?;
        let started = Instant::now();
        let mut row = Map::new();
        self.apply_body(user, meta, &mut row, body, true).await?;
        // ---- 部门范围补全与默认值 ----
        self.associations.assign_department(user, meta, &mut row).await?;
        fill_create_defaults(meta, &mut row, user);
        let id = new_id();
        row.insert(meta.id_field().name.into(), Value::String(id.clone()));
        // ---- 事务内执行钩子、写入实体与审计 ----
        let mut tx = self.db.begin().await?;
        // ---- MySQL 无外键时先做应用层关联存在性校验 ----
        if needs_app_integrity(self.db.dialect()) {
            ensure_associations_exist(&self.db, &mut tx, meta, &row, |key| self.registry.get(key)).await?;
        }
        {
            let mut ctx = HookContext { db: &self.db, tx: &mut tx, meta, registry: self.registry, row: &mut row, user };
            for hook in self.hooks.for_key(key) {
                hook.before_create(&mut ctx, body).await?;
            }
        }
        // ---- 主记录写入失败时只提交失败审计，避免掩盖原始错误 ----
        if let Err(err) = self.db.insert(&mut tx, meta, &row).await {
            self.audit.record_tx(&mut tx, Some(user), "CREATE", meta.name, None, &serde_json::to_string(body).unwrap_or_default(), started.elapsed().as_millis() as i64, false, ip).await;
            tx.commit().await.ok();
            return Err(err);
        }
        {
            let mut ctx = HookContext { db: &self.db, tx: &mut tx, meta, registry: self.registry, row: &mut row, user };
            for hook in self.hooks.for_key(key) {
                hook.after_create(&mut ctx).await?;
            }
        }
        self.audit.record_tx(&mut tx, Some(user), "CREATE", meta.name, Some(&id), &meta.display(&row), started.elapsed().as_millis() as i64, true, ip).await;
        tx.commit().await.map_err(internal)?;
        // ---- 提交后回读最新行 ----
        let saved = self.require_row(meta, &id).await?;
        self.to_row(user, meta, &saved).await
    }

    /// 修改记录，只更新请求体中出现的字段。
    pub async fn update(
        &self,
        user: &LoginUser,
        key: &str,
        id: &str,
        body: &Map<String, Value>,
        ip: &str,
    ) -> Result<Value, ApiError> {
        let meta = self.registry.require(key)?;
        self.require_edit(user, meta, key)?;
        // ---- 防重复提交与旧值读取 ----
        self.check_dedup(user, key, "UPDATE", body)?;
        let started = Instant::now();
        let before = self.require_row(meta, id).await?;
        if !self.visible_row(user, meta, &before) {
            return Err(ApiError::forbidden("无权修改该记录"));
        }
        let mut row = before.clone();
        self.apply_body(user, meta, &mut row, body, false).await?;
        fill_update_defaults(meta, &mut row);
        // ---- 事务内执行前后钩子、更新与审计 ----
        let mut tx = self.db.begin().await?;
        // ---- MySQL 无外键时先做应用层关联存在性校验 ----
        if needs_app_integrity(self.db.dialect()) {
            ensure_associations_exist(&self.db, &mut tx, meta, &row, |key| self.registry.get(key)).await?;
        }
        {
            let mut ctx = HookContext { db: &self.db, tx: &mut tx, meta, registry: self.registry, row: &mut row, user };
            for hook in self.hooks.for_key(key) {
                hook.before_update(&mut ctx, &before, body).await?;
            }
        }
        self.db.update(&mut tx, meta, id, &row).await?;
        {
            let mut ctx = HookContext { db: &self.db, tx: &mut tx, meta, registry: self.registry, row: &mut row, user };
            for hook in self.hooks.for_key(key) {
                hook.after_update(&mut ctx, &before, body).await?;
            }
        }
        self.audit.record_tx(&mut tx, Some(user), "UPDATE", meta.name, Some(id), &meta.display(&row), started.elapsed().as_millis() as i64, true, ip).await;
        tx.commit().await.map_err(internal)?;
        let saved = self.require_row(meta, id).await?;
        self.to_row(user, meta, &saved).await
    }

    /// 删除单条记录，钩子与审计共用事务。
    pub async fn delete(&self, user: &LoginUser, key: &str, id: &str, ip: &str) -> Result<(), ApiError> {
        let meta = self.registry.require(key)?;
        // ---- 权限与可见性校验 ----
        self.require_delete(user, meta, key)?;
        let started = Instant::now();
        let row = self.require_row(meta, id).await?;
        if !self.visible_row(user, meta, &row) {
            return Err(ApiError::forbidden("无权删除该记录"));
        }
        // ---- 事务内执行钩子、删除与审计 ----
        let mut tx = self.db.begin().await?;
        // ---- MySQL 无外键与级联删除时先校验反向引用 ----
        if needs_app_integrity(self.db.dialect()) {
            let metas = self.registry.all();
            ensure_no_incoming_references(&self.db, &mut tx, meta, id, &metas).await?;
        }
        {
            let mut ctx = HookContext { db: &self.db, tx: &mut tx, meta, registry: self.registry, row: &mut row.clone(), user };
            for hook in self.hooks.for_key(key) {
                hook.before_delete(&mut ctx).await?;
            }
        }
        if self.db.delete_by_id(&mut tx, meta, id).await? == 0 {
            return Err(ApiError::not_found(format!("{} 不存在：{}", meta.name, id)));
        }
        {
            let mut ctx = HookContext { db: &self.db, tx: &mut tx, meta, registry: self.registry, row: &mut row.clone(), user };
            for hook in self.hooks.for_key(key) {
                hook.after_delete(&mut ctx).await?;
            }
        }
        self.audit.record_tx(&mut tx, Some(user), "DELETE", meta.name, Some(id), &meta.display(&row), started.elapsed().as_millis() as i64, true, ip).await;
        tx.commit().await.map_err(internal)?;
        Ok(())
    }

    /// 批量删除，逐条走完整删除流程，任何一条失败即中断。
    pub async fn delete_batch(
        &self,
        user: &LoginUser,
        key: &str,
        ids: &[String],
        ip: &str,
    ) -> Result<i64, ApiError> {
        let mut count = 0;
        let mut seen = std::collections::BTreeSet::new();
        // ---- 按输入顺序去重后逐条删除 ----
        for id in ids {
            if seen.insert(id.as_str()) {
                self.delete(user, key, id, ip).await?;
                count += 1;
            }
        }
        Ok(count)
    }

    /// 校验当前用户对某条记录有编辑权限，供附件等专用接口复用。
    pub async fn require_editable_record(&self, user: &LoginUser, key: &str, id: &str) -> Result<(), ApiError> {
        let meta = self.registry.require(key)?;
        self.require_edit(user, meta, key)?;
        self.require_view(user, meta, key)?;
        let row = self.require_row(meta, id).await?;
        if !self.visible_row(user, meta, &row) {
            return Err(ApiError::forbidden("无权修改该记录"));
        }
        Ok(())
    }

    /// 校验当前用户对某条记录有查看权限，并返回原始行。
    pub async fn require_visible_row(&self, user: &LoginUser, key: &str, id: &str) -> Result<Map<String, Value>, ApiError> {
        let meta = self.registry.require(key)?;
        self.require_view(user, meta, key)?;
        let row = self.require_row(meta, id).await?;
        if !self.visible_row(user, meta, &row) {
            return Err(ApiError::forbidden("无权查看该记录"));
        }
        Ok(row)
    }

    // ---- 权限与行范围 ----

    /// 查看权限校验，无权限直接返回 403。
    fn require_view(&self, user: &LoginUser, meta: &ModelMeta, key: &str) -> Result<(), ApiError> {
        if !self.meta.can_view(user, meta, key) {
            return Err(ApiError::forbidden(format!("没有查看「{}」的权限", meta.name)));
        }
        Ok(())
    }

    /// 编辑权限校验，无权限直接返回 403。
    fn require_edit(&self, user: &LoginUser, meta: &ModelMeta, key: &str) -> Result<(), ApiError> {
        if !self.meta.can_edit(user, meta, key) {
            return Err(ApiError::forbidden(format!("没有编辑「{}」的权限", meta.name)));
        }
        Ok(())
    }

    /// 删除权限校验，无权限直接返回 403。
    fn require_delete(&self, user: &LoginUser, meta: &ModelMeta, key: &str) -> Result<(), ApiError> {
        if !self.meta.can_delete(user, meta, key) {
            return Err(ApiError::forbidden(format!("没有删除「{}」的权限", meta.name)));
        }
        Ok(())
    }

    /// 列表数据范围：直接生成参数化查询条件。
    fn apply_scope(&self, user: &LoginUser, meta: &ModelMeta, query: &mut Query<'_>) -> Result<(), ApiError> {
        let scope = user.data_scope;
        // ---- 管理员或全局范围不做过滤 ----
        if scope == DataScope::ALL || user.is_admin_level() {
            return Ok(());
        }
        // ---- 部门范围按 deptId 收敛，无该字段的模型保持可见 ----
        if scope == DataScope::DEPT {
            if meta.field("deptId").is_none() {
                return Ok(());
            }
            let dept = user.dept_id.as_deref().ok_or_else(|| ApiError::forbidden("当前账号未分配部门，无法查看部门数据"))?;
            query.where_eq("deptId", SqlValue::Str(dept.to_string()));
            return Ok(());
        }
        // ---- 个人范围按 createBy 收敛 ----
        if meta.field("createBy").is_some() {
            query.where_eq("createBy", SqlValue::Str(user.id.clone()));
        }
        Ok(())
    }

    /// 单行数据范围：与 `apply_scope` 严格同步，防止知道主键越权读写。
    pub fn visible_row(&self, user: &LoginUser, meta: &ModelMeta, row: &Map<String, Value>) -> bool {
        let scope = user.data_scope;
        if scope == DataScope::ALL || user.is_admin_level() {
            return true;
        }
        if scope == DataScope::DEPT {
            return meta
                .field("deptId")
                .map(|_| text_of(row, "deptId").as_deref() == user.dept_id.as_deref())
                .unwrap_or(true);
        }
        meta.field("createBy")
            .map(|_| text_of(row, "createBy").as_deref() == Some(user.id.as_str()))
            .unwrap_or(true)
    }

    /// 按主键读取原始行，不存在时返回 404。
    async fn require_row(&self, meta: &ModelMeta, id: &str) -> Result<Map<String, Value>, ApiError> {
        self.db
            .find_by_id(meta, id)
            .await?
            .ok_or_else(|| ApiError::not_found(format!("{} 不存在：{}", meta.name, id)))
    }

    // ---- 查询组装 ----

    /// 关键字两段式搜索：先按可读字段收集命中主键，再对主键做 IN 过滤。
    async fn apply_keyword(
        &self,
        user: &LoginUser,
        meta: &ModelMeta,
        query: &mut Query<'_>,
        kw: Option<&String>,
    ) -> Result<(), ApiError> {
        let Some(kw) = kw.map(|s| s.trim()).filter(|s| !s.is_empty()) else {
            return Ok(());
        };
        // ---- 关键字归一化与命中主键收集 ----
        let pattern = format!("%{}%", kw);
        let needle = kw.to_lowercase();
        let mut ids: Vec<String> = Vec::new();
        for field in meta.fields {
            if !self.meta.can_read_field(user, field) {
                continue;
            }
                // ---- 文本、数值、日期字段直接做 LOWER LIKE 匹配 ----
            match field.ty {
                FieldType::Text | FieldType::Number | FieldType::Date => {
                    // ---- 按当前方言生成标识符、文本转换与占位符 ----
                    let dialect = self.db.dialect();
                    let impl_ = dialect_impl(dialect);
                    let alias = impl_.quote("t_");
                    let column = format!("{}.{}", alias, impl_.quote(field.column));
                    let expr = if field.ty == FieldType::Text {
                        column
                    } else {
                        impl_.text_cast(&column)
                    };
                    let p1 = impl_.placeholder(1);
                    let sql = sql::render(
                        dialect,
                        "select_rows",
                        &json!({
                            "columns": format!("{}.{}", alias, impl_.quote(meta.id_column())),
                            "from": format!("{} AS {}", impl_.quote(meta.table), alias),
                            "joins": Vec::<String>::new(),
                            "where": format!("LOWER({}) LIKE LOWER({})", expr, p1),
                        }),
                    )?;
                    let stmt = SqlStatement { sql, params: vec![SqlValue::Str(pattern.clone())] };
                    for row in self.db.query(&stmt).await? {
                        if let Some(SqlValue::Str(id)) = row.first() {
                            ids.push(id.clone());
                        }
                    }
                }
                // ---- 关联字段按当前用户可见选项的显示名匹配 ----
                FieldType::AssociationId => {
                    let Some(options) = field.by_model else { continue };
                    let matched: Vec<String> = self
                        .associations
                        .options(user, meta.key, field)
                        .await?
                        .into_iter()
                        .filter(|(_, label)| label.to_lowercase().contains(&needle))
                        .map(|(id, _)| id)
                        .collect();
                    if !matched.is_empty() {
                        let _ = options;
                        self.add_ids_by_column(meta, field.column, &matched, &mut ids).await?;
                    }
                }
                // ---- 枚举字段同时匹配编码与中文名 ----
                FieldType::Enum => {
                    let matched: Vec<String> = field
                        .by_enum
                        .unwrap_or(&[])
                        .iter()
                        .filter(|(k, v)| k.to_lowercase().contains(&needle) || v.to_lowercase().contains(&needle))
                        .map(|(k, _)| k.to_string())
                        .collect();
                    if !matched.is_empty() {
                        self.add_ids_by_column(meta, field.column, &matched, &mut ids).await?;
                    }
                }
                _ => {}
            }
            // ---- 命中数封顶，避免大表扫描拖慢请求 ----
            if ids.len() >= KEYWORD_LIMIT {
                break;
            }
        }
        // ---- 无命中时写入永不匹配条件，避免退化为全表查询 ----
        if ids.is_empty() {
            query.where_eq(meta.id_field().name, SqlValue::Str(NO_MATCH.into()));
            return Ok(());
        }
        query.in_values(meta.id_field().name, ids.into_iter().map(SqlValue::Str).collect());
        Ok(())
    }

    /// 按指定列的枚举值或关联主键反查匹配的记录 ID。
    async fn add_ids_by_column(
        &self,
        meta: &ModelMeta,
        column: &str,
        values: &[String],
        ids: &mut Vec<String>,
    ) -> Result<(), ApiError> {
        // ---- 占位符数量随值列表生成，列名均取自元数据 ----
        let dialect = self.db.dialect();
        let impl_ = dialect_impl(dialect);
        let alias = impl_.quote("t_");
        let placeholders: Vec<String> = (1..=values.len())
            .map(|index| impl_.placeholder(index))
            .collect();
        let sql = sql::render(
            dialect,
            "select_rows",
            &json!({
                "columns": format!("{}.{}", alias, impl_.quote(meta.id_column())),
                "from": format!("{} AS {}", impl_.quote(meta.table), alias),
                "joins": Vec::<String>::new(),
                "where": format!("{}.{} IN ({})", alias, impl_.quote(column), placeholders.join(", ")),
            }),
        )?;
        let stmt = SqlStatement {
            sql,
            params: values.iter().cloned().map(SqlValue::Str).collect(),
        };
        for row in self.db.query(&stmt).await? {
            if let Some(SqlValue::Str(id)) = row.first() {
                ids.push(id.clone());
            }
        }
        Ok(())
    }

    /// 解析 f_<字段>、op_<字段> 筛选参数并按字段类型生成 SQL 条件。
    async fn apply_filters(
        &self,
        user: &LoginUser,
        meta: &ModelMeta,
        query: &mut Query<'_>,
        params: &BTreeMap<String, String>,
    ) -> Result<(), ApiError> {
        // ---- 仅处理可读取且为真实列的字段 ----
        for field in meta.fields {
            if !field.is_column() || !self.meta.can_read_field(user, field) {
                continue;
            }
            let raw = params.get(&format!("f_{}", field.name));
            let op = OperatorType::parse(params.get(&format!("op_{}", field.name)).map(String::as_str));
            if op.needs_value() && raw.map(|s| s.trim().is_empty()).unwrap_or(true) {
                continue;
            }
            let raw = raw.map(|s| s.as_str()).unwrap_or("");
            // ---- 关联与枚举的模糊条件先转成主键集合 ----
            if field.ty == FieldType::AssociationId && field.by_model.is_some() && is_text_operator(op) {
                self.apply_association_filter(user, meta, field, op, query, raw).await?;
                continue;
            }
            if field.ty == FieldType::Enum && is_fuzzy(op) {
                apply_enum_filter(field, op, query, raw);
                continue;
            }
            // ---- 非文本字段拒绝模糊筛选 ----
            if is_fuzzy(op) && field.ty != FieldType::Text && field.ty != FieldType::Enum {
                return Err(ApiError::bad_request(format!(
                    "字段「{}」不支持模糊筛选，请使用等于、大于、小于等条件",
                    field.text
                )));
            }
            // ---- 归一化枚举值并转换为 SQL 参数 ----
            let normalized = if field.ty == FieldType::Enum { enum_value(field, raw) } else { raw.to_string() };
            let value = if op.needs_value() { convert_value(field, &normalized)? } else { SqlValue::Null };
            query.where_value(field.name, op, value);
        }
        Ok(())
    }

    /// 按关联选项的显示名或主键过滤，负向条件转为 NOT IN。
    async fn apply_association_filter(
        &self,
        user: &LoginUser,
        meta: &ModelMeta,
        field: &FieldDef,
        op: OperatorType,
        query: &mut Query<'_>,
        raw: &str,
    ) -> Result<(), ApiError> {
        // ---- 在当前用户可见选项中筛选 ----
        let needle = raw.trim();
        let matched: Vec<String> = self
            .associations
            .options(user, meta.key, field)
            .await?
            .into_iter()
            .filter(|(id, label)| matches_association(id, label, op, needle))
            .map(|(id, _)| id)
            .collect();
        // ---- 无命中时使用哨兵值保证结果为空 ----
        if matched.is_empty() {
            query.where_eq(field.name, SqlValue::Str(NO_MATCH.into()));
            return Ok(());
        }
        if op == OperatorType::Ne || op == OperatorType::NotLike {
            query.where_value(field.name, OperatorType::NotIn, SqlValue::Str(matched.join(",")));
        } else {
            query.where_value(field.name, OperatorType::In, SqlValue::Str(matched.join(",")));
        }
        Ok(())
    }

    /// 关联对象与聚合列的 JOIN 装配，别名统一 `t_` 前缀，标识符按当前方言转义。
    fn apply_joins(&self, user: &LoginUser, meta: &ModelMeta, query: &mut Query<'_>) {
        let dialect = query.dialect;
        let impl_ = dialect_impl(dialect);
        let main_alias = impl_.quote("t_");
        let mut group_by = vec![format!("{}.{}", main_alias, impl_.quote(meta.id_column()))];
        // ---- 关联对象 JOIN 与展示字段拼接 ----
        for field in meta.column_fields() {
            if field.ty == FieldType::AssociationModel && self.meta.can_read_field(user, field) {
                if let Some(target_key) = field.by_model {
                    if let Some(target) = self.registry.get(target_key) {
                        let alias = format!("t_assoc_{}", target_key);
                        let join = format!(
                            "LEFT JOIN {} AS {} ON {}.{} = {}.{}",
                            impl_.quote(target.table),
                            impl_.quote(&alias),
                            main_alias,
                            impl_.quote(field.column),
                            impl_.quote(&alias),
                            impl_.quote(target.id_column())
                        );
                        query.joins.push(join);
                        let display_expr = display_sql_expr(dialect, target, &alias);
                        query.extra_selects.push((field.name.to_string(), display_expr, RustType::Str));
                    }
                }
            }
        }
        // ---- 聚合字段 JOIN 与聚合表达式 ----
        for field in meta.aggregate_fields() {
            if !self.meta.can_read_field(user, field) {
                continue;
            }
            let Some(target_key) = field.by_model else { continue };
            let Some(target) = self.registry.get(target_key) else { continue };
            let alias = format!("t_agg_{}", field.name);
            let (join, expr) = aggregation_join(dialect, meta, target, field, &alias);
            query.joins.push(join);
            query.extra_selects.push((field.name.to_string(), expr, field.rust));
        }
        // ---- 分组覆盖所有非聚合列 ----
        for field in meta.column_fields() {
            group_by.push(format!("{}.{}", main_alias, impl_.quote(field.column)));
        }
        if !query.extra_selects.is_empty() {
            query.group_by = group_by;
        }
    }

    /// 排序字段须有读权限且为列或聚合，其余回退到主键倒序。
    fn apply_sort(
        &self,
        user: &LoginUser,
        meta: &ModelMeta,
        query: &mut Query<'_>,
        sort: Option<&String>,
        order: Option<&String>,
    ) {
        let field = sort
            .and_then(|s| meta.field(s))
            .filter(|f| f.look_perm.granted(user.level))
            .filter(|f| f.is_column() || f.ty == FieldType::Aggregation)
            .unwrap_or_else(|| meta.id_field());
        let desc = !matches!(order.map(String::as_str), Some("asc") if true);
        query.order_by(field.name, desc);
    }

    // ---- 请求体与行输出 ----

    /// 按字段级编辑权限把请求体映射到行数据，并校验外键可选范围。
    async fn apply_body(
        &self,
        user: &LoginUser,
        meta: &ModelMeta,
        row: &mut Map<String, Value>,
        body: &Map<String, Value>,
        creating: bool,
    ) -> Result<(), ApiError> {
        // ---- 固定字段、主键与不可编辑字段直接跳过 ----
        for field in meta.column_fields() {
            if field.fixed || field.ty == FieldType::ModelId || !field.edit_perm.granted(user.level) {
                continue;
            }
            let raw = body.get(field.name).or_else(|| body.get(field.column));
            let Some(raw) = raw else { continue };
            let mut value = raw.clone();
            // ---- 空串对非字符串字段按 NULL 处理 ----
            if value.is_null() {
                row.insert(field.name.into(), Value::Null);
                continue;
            }
            if let Some(text) = value.as_str() {
                if text.trim().is_empty() && field.rust != RustType::Str {
                    value = Value::Null;
                } else if field.ty == FieldType::Enum {
                    value = Value::String(enum_value(field, text));
                }
            }
            // ---- 外键仅在值变化时校验，避免沿用旧值被误拒 ----
            if field.ty == FieldType::AssociationId && field.rust == RustType::Str {
                let id = value.as_str().map(|s| s.trim()).filter(|s| !s.is_empty()).map(str::to_string);
                if text_of(row, field.name).as_deref() != id.as_deref() {
                    self.associations.validate(user, meta.key, field, id.as_deref()).await?;
                }
                row.insert(field.name.into(), id.map(Value::String).unwrap_or(Value::Null));
                continue;
            }
            row.insert(field.name.into(), value);
        }
        let _ = creating;
        Ok(())
    }

    /// 实体转行：字段级权限、枚举中文、关联对象、日期格式统一在此处理。
    pub async fn to_row(
        &self,
        user: &LoginUser,
        meta: &ModelMeta,
        row: &Map<String, Value>,
    ) -> Result<Value, ApiError> {
        let mut out = Map::new();
        out.insert("id".into(), Value::String(meta.id_value(row).unwrap_or_default()));
        out.insert("_display".into(), Value::String(meta.display(row)));
        // ---- 按字段权限过滤并转换展示值 ----
        for field in meta.fields {
            if !self.meta.can_read_field(user, field) || field.ty == FieldType::ModelId {
                continue;
            }
            let value = row.get(field.name);
            match field.ty {
                FieldType::AssociationModel => {
                    let assoc = self.hydrate_association(meta, field, row).await?;
                    out.insert(field.name.into(), assoc);
                }
                FieldType::Enum => {
                    let key = value.and_then(Value::as_str).map(str::to_string);
                    let label = key.as_deref().and_then(|k| enum_label(field, k)).unwrap_or_default();
                    out.insert(field.name.into(), key.map(Value::String).unwrap_or(Value::Null));
                    out.insert(format!("{}Text", field.name), Value::String(label.to_string()));
                }
                FieldType::Date => {
                    let text = value.and_then(Value::as_str).map(|s| {
                        if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
                            format_datetime(&dt)
                        } else if let Ok(d) = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d") {
                            format_date(&d)
                        } else {
                            s.to_string()
                        }
                    });
                    out.insert(field.name.into(), text.map(Value::String).unwrap_or(Value::Null));
                }
                _ => {
                    out.insert(field.name.into(), value.cloned().unwrap_or(Value::Null));
                }
            }
        }
        // ---- 用户模型补充角色主键集合 ----
        if meta.key == "user" {
            let ids = self.role_ids_of(meta.id_value(row).as_deref().unwrap_or("")).await?;
            out.insert("roleIds".into(), Value::Array(ids.into_iter().map(Value::String).collect()));
        }
        Ok(Value::Object(out))
    }

    /// 填充关联对象 {id, label}，目标行不存在时保留空标签。
    async fn hydrate_association(
        &self,
        owner: &ModelMeta,
        field: &FieldDef,
        row: &Map<String, Value>,
    ) -> Result<Value, ApiError> {
        let Some(target_key) = field.by_model else {
            return Ok(Value::Null);
        };
        let Some(target) = self.registry.get(target_key) else {
            return Ok(Value::Null);
        };
        // ---- 找到同列的外键字段以取得关联目标主键 ----
        let paired = owner
            .fields
            .iter()
            .find(|f| f.ty == FieldType::AssociationId && f.column == field.column);
        let id = paired.and_then(|f| text_of(row, f.name)).or_else(|| text_of(row, field.name));
        let Some(id) = id.filter(|s| !s.is_empty()) else {
            return Ok(Value::Null);
        };
        match self.db.find_by_id(target, &id).await? {
            Some(target_row) => Ok(serde_json::json!({
                "id": id,
                "label": target.display(&target_row)
            })),
            None => Ok(serde_json::json!({"id": id, "label": ""})),
        }
    }

    /// 读取用户角色主键列表，供用户行输出 roleIds。
    async fn role_ids_of(&self, uid: &str) -> Result<Vec<String>, ApiError> {
        let Some(meta) = self.registry.get("userRole") else { return Ok(vec![]) };
        let mut query = Query::of(meta);
        query.where_eq("userId", SqlValue::Str(uid.to_string()));
        let mut ids = Vec::new();
        for row in self.db.select_all(&query).await? {
            if let Some(id) = text_of(&row, "roleId") {
                ids.push(id);
            }
        }
        Ok(ids)
    }

    // ---- 防重复提交 ----

    /// 在短窗口内按「用户 + 模型 + 动作 + 请求体」指纹拦截重复提交。
    fn check_dedup(
        &self,
        user: &LoginUser,
        key: &str,
        action: &str,
        body: &Map<String, Value>,
    ) -> Result<(), ApiError> {
        // ---- 窗口关闭时直接放行 ----
        if self.dedup_window_ms <= 0 {
            return Ok(());
        }
        // ---- 清理过期指纹后再判定是否重复 ----
        let fingerprint = format!("{}:{}:{}:{:?}", user.id, key, action, body);
        let mut guard = self.dedup.lock();
        let now = Instant::now();
        guard.retain(|_, at| now.duration_since(*at).as_millis() < self.dedup_window_ms as u128);
        if guard.contains_key(&fingerprint) {
            return Err(ApiError::conflict("重复提交，请勿重复操作"));
        }
        guard.insert(fingerprint, now);
        Ok(())
    }
}

// ---- 纯函数辅助 ----

/// 新增时补全创建人、创建时间与更新时间。
fn fill_create_defaults(meta: &ModelMeta, row: &mut Map<String, Value>, user: &LoginUser) {
    if meta.field("createBy").is_some() {
        row.insert("createBy".into(), Value::String(user.id.clone()));
    }
    if meta.field("createdAt").is_some() {
        row.insert("createdAt".into(), Value::String(format_datetime(&now())));
    }
    if meta.field("updatedAt").is_some() {
        row.insert("updatedAt".into(), Value::String(format_datetime(&now())));
    }
}

/// 修改时仅刷新更新时间。
fn fill_update_defaults(meta: &ModelMeta, row: &mut Map<String, Value>) {
    if meta.field("updatedAt").is_some() {
        row.insert("updatedAt".into(), Value::String(format_datetime(&now())));
    }
}

/// 从行中读取字符串或数字文本，其余类型视为缺失。
fn text_of(row: &Map<String, Value>, key: &str) -> Option<String> {
    match row.get(key) {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

/// 解析分页参数并限制到合法区间，非法值回退默认值。
fn number(raw: Option<&String>, fallback: i64, min: i64, max: i64) -> i64 {
    match raw.and_then(|s| s.trim().parse::<i64>().ok()) {
        Some(n) => n.clamp(min, max),
        None => fallback,
    }
}

/// 取某日期的零点，作为日期区间下界。
fn day_start(date: chrono::NaiveDate) -> Result<chrono::NaiveDateTime, ApiError> {
    date.and_hms_opt(0, 0, 0)
        .ok_or_else(|| ApiError::bad_request("日期超出有效范围"))
}

/// 取次日零点，配合 `<` 实现日期区间右开边界。
fn next_day_start(date: chrono::NaiveDate) -> Result<chrono::NaiveDateTime, ApiError> {
    let next = date.succ_opt().ok_or_else(|| ApiError::bad_request("日期超出有效范围"))?;
    day_start(next)
}

/// 解析 YYYY-MM-DD 报表日期，空值视为未指定。
fn report_date(raw: Option<&str>) -> Result<Option<chrono::NaiveDate>, ApiError> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let date = chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d")
        .map_err(|_| ApiError::bad_request("日期格式应为 YYYY-MM-DD"))?;
    Ok(Some(date))
}

/// 把枚举键或中文名归一化为枚举键，未匹配时原样返回。
fn enum_value(field: &FieldDef, raw: &str) -> String {
    let value = raw.trim();
    for (key, label) in field.by_enum.unwrap_or(&[]) {
        if key.eq_ignore_ascii_case(value) || label.eq_ignore_ascii_case(value) {
            return key.to_string();
        }
    }
    value.to_string()
}

/// 按枚举键取中文显示名。
fn enum_label(field: &FieldDef, key: &str) -> Option<&'static str> {
    field
        .by_enum?
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| *v)
}

/// 判断是否可用于关联或枚举的文本型比较操作。
fn is_text_operator(op: OperatorType) -> bool {
    matches!(
        op,
        OperatorType::Eq
            | OperatorType::Ne
            | OperatorType::Like
            | OperatorType::NotLike
            | OperatorType::StartsWith
            | OperatorType::EndsWith
    )
}

/// 判断是否为模糊匹配操作符。
fn is_fuzzy(op: OperatorType) -> bool {
    matches!(op, OperatorType::Like | OperatorType::NotLike | OperatorType::StartsWith | OperatorType::EndsWith)
}

/// 按操作符比较关联选项的显示名或主键。
fn matches_association(id: &str, label: &str, op: OperatorType, needle: &str) -> bool {
    let lower = needle.to_lowercase();
    let label = label.to_lowercase();
    let id = id.to_lowercase();
    match op {
        OperatorType::Eq | OperatorType::Ne => label == lower || id == lower,
        OperatorType::StartsWith => label.starts_with(&lower) || id.starts_with(&lower),
        OperatorType::EndsWith => label.ends_with(&lower) || id.ends_with(&lower),
        _ => label.contains(&lower) || id.contains(&lower),
    }
}

/// 枚举模糊筛选：先找出匹配的枚举键，再转为 IN / NOT IN 条件。
fn apply_enum_filter(field: &FieldDef, op: OperatorType, query: &mut Query<'_>, raw: &str) {
    let needle = raw.trim().to_lowercase();
    let matched: Vec<String> = field
        .by_enum
        .unwrap_or(&[])
        .iter()
        .filter(|(k, v)| match op {
            OperatorType::StartsWith => k.to_lowercase().starts_with(&needle) || v.to_lowercase().starts_with(&needle),
            OperatorType::EndsWith => k.to_lowercase().ends_with(&needle) || v.to_lowercase().ends_with(&needle),
            _ => k.to_lowercase().contains(&needle) || v.to_lowercase().contains(&needle),
        // ---- 无匹配枚举时保证结果为空 ----
        })
        .map(|(k, _)| k.to_string())
        .collect();
    if matched.is_empty() {
        query.where_eq(field.name, SqlValue::Str(NO_MATCH.into()));
        return;
    }
    if op == OperatorType::NotLike {
        query.where_value(field.name, OperatorType::NotIn, SqlValue::Str(matched.join(",")));
    } else {
        query.where_value(field.name, OperatorType::In, SqlValue::Str(matched.join(",")));
    }
}

/// 把筛选字符串按字段类型转换成 SQL 值，格式不合法直接返回 400。
pub fn convert_value(field: &FieldDef, raw: &str) -> Result<SqlValue, ApiError> {
    if raw.is_empty() {
        return Ok(SqlValue::Str(String::new()));
    }
    let bad = || ApiError::bad_request(format!("字段「{}」的值格式不正确", field.text));
    match field.rust {
        RustType::Str | RustType::Enum => Ok(SqlValue::Str(raw.to_string())),
        RustType::Int => raw.parse::<i32>().map(SqlValue::Int).map_err(|_| bad()),
        RustType::Long => raw.parse::<i64>().map(SqlValue::Long).map_err(|_| bad()),
        RustType::Decimal => raw.parse::<rust_decimal::Decimal>().map(SqlValue::Decimal).map_err(|_| bad()),
        RustType::Bool => match raw.to_lowercase().as_str() {
            "true" | "1" | "yes" | "是" => Ok(SqlValue::Bool(true)),
            "false" | "0" | "no" | "否" => Ok(SqlValue::Bool(false)),
            _ => Err(bad()),
        },
        RustType::Date => chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d")
            .map(SqlValue::Date)
            .map_err(|_| bad()),
        RustType::DateTime => chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S")
            .or_else(|_| chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S"))
            .map(SqlValue::DateTime)
            .or_else(|_| {
                chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d")
                    .ok()
                    .and_then(|d| d.and_hms_opt(0, 0, 0))
                    .map(SqlValue::DateTime)
                    .ok_or_else(bad)
            }),
        RustType::Bytes => Ok(SqlValue::Str(raw.to_string())),
    }
}

/// 将 ModelMeta.display 模板编译为 SQL 拼接表达式，占位符来自元数据字段。
///
/// PostgreSQL 保持 `::TEXT` 与 `||` 以兼容原有语句；MySQL 使用 `CAST(... AS CHAR)` 与
/// `CONCAT(...)`；SQLite 使用 `CAST(... AS TEXT)` 与 `||`。
fn display_sql_expr(dialect: Dialect, target: &ModelMeta, alias: &str) -> String {
    let impl_ = dialect_impl(dialect);
    let template = if target.display.is_empty() { "${name}" } else { target.display };
    let mut parts: Vec<String> = Vec::new();
    let mut rest = template;
    // ---- 逐个解析 ${field} 占位符 ----
    while let Some(start) = rest.find("${") {
        if start > 0 {
            parts.push(quote_literal(&rest[..start]));
        }
        let after = &rest[start + 2..];
        match after.find('}') {
            Some(end) => {
                let name = &after[..end];
                let column = target.field(name).map(|f| f.column).unwrap_or("");
                if column.is_empty() {
                    parts.push("''".to_string());
                } else {
                    // ---- 未知字段输出空串，避免拼接非法列引用 ----
                    let col = format!("{}.{}", impl_.quote(alias), impl_.quote(column));
                    let expr = match dialect {
                        Dialect::Postgres => format!("COALESCE({col}::TEXT, '')"),
                        Dialect::MySql => format!("COALESCE(CAST({col} AS CHAR), '')"),
                        Dialect::Sqlite => format!("COALESCE(CAST({col} AS TEXT), '')"),
                    };
                    parts.push(expr);
                }
                rest = &after[end + 1..];
            }
            None => {
                parts.push(quote_literal(&rest[start..]));
                rest = "";
                break;
            }
        }
    }
    if !rest.is_empty() {
        parts.push(quote_literal(rest));
    }
    if parts.is_empty() {
        "''".to_string()
    } else if dialect == Dialect::MySql {
        format!("CONCAT({})", parts.join(", "))
    } else {
        parts.join(" || ")
    }
}

/// SQL 字符串字面量转义，仅用于元数据中的固定文本。
fn quote_literal(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// 生成聚合字段的 JOIN 与 SQL 表达式，别名统一 `t_` 前缀并按方言转义标识符。
fn aggregation_join(
    dialect: Dialect,
    owner: &ModelMeta,
    target: &ModelMeta,
    field: &FieldDef,
    alias: &str,
) -> (String, String) {
    let impl_ = dialect_impl(dialect);
    let main_alias = impl_.quote("t_");
    let quoted_alias = impl_.quote(alias);
    // ---- 根据 use_related_fk 决定 JOIN 的关联方向 ----
    let (on_left, on_right) = if field.use_related_fk {
        let fk = target
            .fields
            .iter()
            .find(|f| f.ty == FieldType::AssociationId && f.by_model == Some(owner.key))
            .map(|f| f.column)
            .unwrap_or_else(|| field.column);
        (
            format!("{}.{}", main_alias, impl_.quote(owner.id_column())),
            format!("{}.{}", quoted_alias, impl_.quote(fk)),
        )
    } else {
        (
            format!("{}.{}", main_alias, impl_.quote(field.column)),
            format!("{}.{}", quoted_alias, impl_.quote(target.id_column())),
        )
    };
    let join = format!(
        "LEFT JOIN {} AS {} ON {} = {}",
        impl_.quote(target.table),
        quoted_alias,
        on_left,
        on_right
    );
    // ---- 按聚合函数生成右值表达式 ----
    let arg = match field.function {
        Some(SqlFunction::Count) => format!("COUNT({})", on_right),
        Some(SqlFunction::Sum) => format!("COALESCE(SUM({}), 0)", on_right),
        Some(SqlFunction::Avg) => format!("AVG({})", on_right),
        Some(SqlFunction::Max) => format!("MAX({})", on_right),
        Some(SqlFunction::Min) => format!("MIN({})", on_right),
        None => format!("COUNT({})", on_right),
    };
    (join, arg)
}

/// 将数据库错误包装为不泄露细节的内部错误。
fn internal(err: impl std::fmt::Display) -> ApiError {
    ApiError::new(
        ims_common::Status::Internal,
        format!("服务暂时不可用：{}", ims_common::util::redact(&err.to_string())),
    )
}

/// 生成 UUID 文本，供服务内部复用。
pub fn generate_id() -> String {
    new_id()
}
