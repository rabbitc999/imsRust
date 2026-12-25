//! 应用层关联完整性校验：在 MySQL 不建外键与级联删除时替代物理约束。
//!
//! 所有探测语句均由 `ModelMeta` 驱动并经当前方言模板渲染，业务值全部参数绑定；
//! 校验在写入或删除前执行，失败时返回与外键冲突一致的中文业务提示，避免产生悬空引用。

use crate::dialect_manager::Dialect;
use crate::query::Query;
use crate::session::{Db, Tx};
use crate::value::SqlValue;
use ims_common::error::ApiError;
use ims_common::meta::{FieldType, ModelMeta};
use serde_json::{Map, Value};

/// 判断指定方言是否需要应用层替代外键校验。
///
/// MySQL 遵循无外键与无级联删除的专属策略，必须启用应用层校验；PostgreSQL 保留物理约束，
/// SQLite 的现有行为由各业务钩子维持，不在此处改变。
pub fn needs_app_integrity(dialect: Dialect) -> bool {
    dialect == Dialect::MySql
}

/// 写入前校验关联字段指向的目标记录是否存在。
///
/// 仅检查 `AssociationId` 且声明了 `by_model` 的非空字段；空值交由字段自身的非空规则处理，
/// 未登记的目标模型直接跳过。调用方应传入同一事务句柄，使校验与写入读取一致快照。
pub async fn ensure_associations_exist(
    db: &Db,
    tx: &mut Tx<'_>,
    meta: &ModelMeta,
    row: &Map<String, Value>,
    resolve: impl Fn(&str) -> Option<&'static ModelMeta>,
) -> Result<(), ApiError> {
    // ---- 逐字段解析关联目标并探测主键是否存在 ----
    for field in meta.column_fields() {
        if field.ty != FieldType::AssociationId {
            continue;
        }
        let Some(target_key) = field.by_model else { continue };
        let Some(raw) = row.get(field.name) else { continue };
        let Some(id) = raw.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(target) = resolve(target_key) else { continue };
        let mut query = Query::with_dialect(target, db.dialect());
        query.where_eq(target.id_column(), SqlValue::Str(id.to_string()));
        query.limit = Some(1);
        if db.count_on(tx, &query).await? == 0 {
            return Err(missing_reference());
        }
    }
    Ok(())
}

/// 删除前校验记录未被其他模型的关联字段引用。
///
/// 扫描全部登记模型中指向 `owner.key` 的 `AssociationId` 字段，命中任意非空引用即拒绝删除；
/// 模型钩子负责的关联表清理仍在删除流程中执行，避免误伤受控级联。
pub async fn ensure_no_incoming_references(
    db: &Db,
    tx: &mut Tx<'_>,
    owner: &ModelMeta,
    id: &str,
    metas: &[&'static ModelMeta],
) -> Result<(), ApiError> {
    // ---- 扫描反向关联字段 ----
    for meta in metas {
        for field in meta.column_fields() {
            if field.ty != FieldType::AssociationId || field.by_model != Some(owner.key) {
                continue;
            }
            let mut query = Query::with_dialect(meta, db.dialect());
            query.where_eq(field.name, SqlValue::Str(id.to_string()));
            query.limit = Some(1);
            if db.count_on(tx, &query).await? > 0 {
                return Err(missing_reference());
            }
        }
    }
    Ok(())
}

/// 构造与数据库外键冲突一致的中文业务提示。
fn missing_reference() -> ApiError {
    ApiError::bad_request("关联数据不存在或仍被引用")
}
