//! 元数据驱动的 SQL 查询构建器。
//!
//! 表名、列名全部来自 `ModelMeta`，表别名固定 `t_`，所有值走参数占位符绑定；
//! 不提供任何拼接用户输入的入口。选择列统一输出 `t_<column>` 别名，供会话层还原成 Rust 字段名。
//! 标识符引用与占位符由 [`SqlDialect`] 决定：默认 [`Dialect::Postgres`] 保持双引号与 `$n`
//! 逐字节兼容；可通过 [`Query::with_dialect`] 切换为 [`Dialect::MySql`]（反引号与 `?`）
//! 或 [`Dialect::Sqlite`]（双引号与 `?`）。语句骨架由 `sql` 模块中的方言模板渲染，
//! 会话层执行时会按连接方言自动适配查询方言。

use crate::dialect_manager::{dialect_impl, Dialect, SqlDialect};
use crate::sql;
use crate::value::SqlValue;
use ims_common::meta::{FieldType, ModelMeta, OperatorType, RustType};
use serde_json::json;

/// 主表固定别名，与 Java 版 `Query.Aliases` 的 `t_` 前缀保持一致。
pub const MAIN_ALIAS: &str = "t_";

/// 一条完整的 SQL 语句与按占位符顺序排列的参数。
#[derive(Debug, Clone)]
pub struct SqlStatement {
    /// 已按方言转义标识符并生成占位符的 SQL 文本，不含业务值字面量。
    pub sql: String,
    /// 与 `sql` 中占位符顺序一一对应的绑定参数；PostgreSQL 用 `$n`，MySQL/SQLite 用 `?`。
    pub params: Vec<SqlValue>,
}

/// 单个过滤条件，`column` 只允许来自 `FieldDef::column`。
#[derive(Debug, Clone)]
pub struct Condition {
    pub column: &'static str,
    /// 比较运算符，决定 `value` 是作为普通标量还是集合参数绑定。
    pub op: OperatorType,
    /// 条件右侧值，一律通过参数占位符绑定，不拼入 SQL 文本。
    pub value: SqlValue,
}

/// 单个排序项，`column` 只允许来自 `FieldDef::column`。
#[derive(Debug, Clone)]
pub struct OrderBy {
    pub column: &'static str,
    /// true 生成 `DESC`，false 生成 `ASC`；布尔值直接拼入 SQL，不作为参数绑定。
    pub desc: bool,
}

/// 一次查询的描述：选择列、关联、条件、分组、排序与分页。
///
/// `extra_selects` 的元素为 `(别名, SQL 表达式, Rust 类型)`；为兼容两种常见调用习惯，
/// 若第一项看起来像表达式（含括号、点号或空格），会自动按 `(表达式, 别名, Rust 类型)` 解释。
/// `joins` 与 `group_by` 接收由调用方基于 `ModelMeta` 与当前方言构造好的 SQL 片段。
#[derive(Debug, Clone)]
pub struct Query<'a> {
    pub meta: &'a ModelMeta,
    /// 本查询使用的 SQL 方言，`Query::of` 默认 PostgreSQL。
    pub dialect: Dialect,
    /// WHERE 过滤条件列表，各条件以 AND 连接，值均走参数绑定。
    pub conditions: Vec<Condition>,
    /// ORDER BY 排序项列表，按声明顺序生成，聚合列仅按列名引用。
    pub orders: Vec<OrderBy>,
    /// 最大返回行数，以 `SqlValue::Long` 参数绑定；为 `None` 时不生成 LIMIT。
    pub limit: Option<i64>,
    /// 跳过的行数，以 `SqlValue::Long` 参数绑定；SQLite 无 LIMIT 时补 `LIMIT -1`。
    pub offset: Option<i64>,
    pub extra_selects: Vec<(String, String, RustType)>,
    /// 由调用方基于元数据与当前方言构造的 JOIN 片段，原样拼入 SQL，不得含用户输入。
    pub joins: Vec<String>,
    /// 由调用方基于元数据与当前方言构造的 GROUP BY 列名片段，不参与参数绑定。
    pub group_by: Vec<String>,
}

/// 查询描述与 SQL 生成：标识符来自元数据并按方言转义，值一律参数绑定。
impl<'a> Query<'a> {
    /// 为一个模型创建空查询，默认 PostgreSQL 方言并选中全部真实列。
    pub fn of(meta: &'a ModelMeta) -> Self {
        Self::with_dialect(meta, Dialect::Postgres)
    }

    /// 以指定方言创建空查询；会话层执行时会按实际连接方言自动适配。
    pub fn with_dialect(meta: &'a ModelMeta, dialect: Dialect) -> Self {
        Self {
            meta,
            dialect,
            conditions: Vec::new(),
            orders: Vec::new(),
            limit: None,
            offset: None,
            extra_selects: Vec::new(),
            joins: Vec::new(),
            group_by: Vec::new(),
        }
    }

    /// 切换当前查询的方言，便于在测试或分阶段接入时复用同一查询描述。
    pub fn set_dialect(&mut self, dialect: Dialect) -> &mut Self {
        self.dialect = dialect;
        self
    }

    /// 返回当前方言的语法实现。
    pub fn dialect_impl(&self) -> &'static dyn SqlDialect {
        dialect_impl(self.dialect)
    }

    /// 返回当前方言引用下的主表别名。
    fn quoted_alias(&self) -> String {
        self.dialect_impl().quote(MAIN_ALIAS)
    }

    /// 追加过滤条件，按字段名或物理列名解析；未知字段直接忽略，避免非法标识符进入 SQL。
    ///
    /// 值为空且操作符需要值时同样忽略，与旧版 `Query.where` 对空表单参数的处理一致。
    pub fn where_value(
        &mut self,
        field_name_or_column: &str,
        op: OperatorType,
        value: SqlValue,
    ) -> &mut Self {
        let Some(field) = self.meta.resolve(field_name_or_column) else {
            return self;
        };
        if op.needs_value() && value.is_blank() {
            return self;
        }
        self.conditions.push(Condition {
            column: field.column,
            op,
            value,
        });
        self
    }

    /// 追加等值过滤条件。
    pub fn where_eq(&mut self, field_name_or_column: &str, value: SqlValue) -> &mut Self {
        self.where_value(field_name_or_column, OperatorType::Eq, value)
    }

    /// 追加 `IN` 过滤条件，每个元素单独绑定一个占位符；空集合不生成条件。
    pub fn in_values(&mut self, field_name_or_column: &str, values: Vec<SqlValue>) -> &mut Self {
        let Some(field) = self.meta.resolve(field_name_or_column) else {
            return self;
        };
        if values.is_empty() {
            return self;
        }
        let joined = values
            .iter()
            .map(SqlValue::as_text)
            .collect::<Vec<_>>()
            .join(",");
        self.conditions.push(Condition {
            column: field.column,
            op: OperatorType::In,
            value: SqlValue::Str(joined),
        });
        self
    }

    /// 追加排序项，未知字段忽略。
    pub fn order_by(&mut self, field_name_or_column: &str, desc: bool) -> &mut Self {
        if let Some(field) = self.meta.resolve(field_name_or_column) {
            self.orders.push(OrderBy {
                column: field.column,
                desc,
            });
        }
        self
    }

    /// 生成完整 SELECT 语句。
    ///
    /// 语句骨架来自当前方言的 `select_rows` 模板；若设置了 GROUP BY，会自动补齐所有
    /// 非聚合选择列，避免数据库报「SELECT 列必须出现在 GROUP BY 或聚合函数中」。
    pub fn build(&self) -> SqlStatement {
        let dialect = self.dialect_impl();
        let table_alias = self.quoted_alias();
        let columns = self
            .select_columns(dialect, &table_alias)
            .join(", ");
        let from = format!("{} AS {}", dialect.quote(self.meta.table), table_alias);
        let mut params = Vec::new();
        // ---- 逐段生成 WHERE、分组、排序与分页片段 ----
        let where_clause = self.where_clause(&mut params);
        let group_by = self.group_by_clause();
        let order_by = self.order_by_clause();
        let page = self.page_clause(&mut params);
        let sql = sql::render(
            self.dialect,
            "select_rows",
            &json!({
                "columns": columns,
                "from": from,
                "joins": self.joins,
                "where": where_clause,
                "group_by": group_by,
                "order_by": order_by,
                "page": page,
            }),
        )
        .unwrap_or_default();
        SqlStatement { sql, params }
    }

    /// 生成总数语句，用于分页。
    ///
    /// 无分组时渲染 `count_rows`，有分组时渲染 `count_grouped` 套一层子查询统计分组数，
    /// 保证总数与结果行数一致。
    pub fn build_count(&self) -> SqlStatement {
        let dialect = self.dialect_impl();
        let table_alias = self.quoted_alias();
        let table = dialect.quote(self.meta.table);
        let from = format!("{table} AS {table_alias}");
        let mut params = Vec::new();
        let where_clause = self.where_clause(&mut params);
        let sql = if self.group_by.is_empty() {
            sql::render(
                self.dialect,
                "count_rows",
                &json!({
                    "from": from,
                    "joins": self.joins,
                    "where": where_clause,
                }),
            )
        } else {
            let id_expr = format!("{table_alias}.{}", dialect.quote(self.meta.id_column()));
            let group_by = self.group_by_clause();
            let count_alias = dialect.quote("t_count");
            sql::render(
                self.dialect,
                "count_grouped",
                &json!({
                    "id_expr": id_expr,
                    "from": from,
                    "joins": self.joins,
                    "where": where_clause,
                    "group_by": group_by,
                    "count_alias": count_alias,
                }),
            )
        }
        .unwrap_or_default();
        SqlStatement { sql, params }
    }

    /// 生成按条件删除语句。
    ///
    /// 无 JOIN 时直接删除带别名的表；有 JOIN 时 PostgreSQL 不允许在 DELETE 顶层写连表，
    /// 改用按主键的子查询定位，条件仍全部走参数占位符。MySQL 与 SQLite 沿用同一口径，
    /// 避免不同方言生成结构分叉。
    pub fn build_delete(&self) -> SqlStatement {
        let dialect = self.dialect_impl();
        let table_alias = self.quoted_alias();
        let mut params = Vec::new();
        let sql = if self.joins.is_empty() {
            let target = format!("{} AS {}", dialect.quote(self.meta.table), table_alias);
            let where_clause = self.where_clause(&mut params);
            sql::render(
                self.dialect,
                "delete_rows",
                &json!({"target": target, "where": where_clause}),
            )
        } else {
            let table = dialect.quote(self.meta.table);
            let id_expr = format!("{table_alias}.{}", dialect.quote(self.meta.id_column()));
            let joins = self.joins.iter().map(|j| format!(" {j}")).collect::<String>();
            let conditions = self.where_clause(&mut params);
            let inner = format!(
                "{id_expr} IN (SELECT {id_expr} FROM {table} AS {table_alias}{joins} WHERE {conditions})"
            );
            sql::render(
                self.dialect,
                "delete_rows",
                &json!({"target": table, "where": inner}),
            )
        }
        .unwrap_or_default();
        SqlStatement { sql, params }
    }

    /// 生成查询选择列片段：真实列统一输出 `t_<column>` 别名，扩展列追加在末尾。
    fn select_columns(&self, dialect: &'static dyn SqlDialect, table_alias: &str) -> Vec<String> {
        let mut items: Vec<String> = self
            .meta
            .column_fields()
            .iter()
            .map(|f| {
                format!(
                    "{}.{} AS {}",
                    table_alias,
                    dialect.quote(f.column),
                    dialect.quote(&select_alias(f.column))
                )
            })
            .collect();
        for (alias, expr, _) in self.extra_selects() {
            items.push(format!("{} AS {}", expr, dialect.quote(&alias)));
        }
        items
    }

    // ---- 子句拼装 ----

    /// 返回规范化的 `(SQL 别名, 表达式, Rust 类型)` 列表。
    pub(crate) fn extra_selects(&self) -> Vec<(String, String, RustType)> {
        self.extra_selects
            .iter()
            .map(|(first, second, rust)| {
                if looks_like_expression(first) {
                    (normalize_select_alias(second), first.clone(), *rust)
                } else {
                    (normalize_select_alias(first), second.clone(), *rust)
                }
            })
            .collect()
    }

    /// 按操作符生成 WHERE 条件文本（不含 `WHERE` 关键字）；模糊匹配忽略大小写。
    fn where_clause(&self, params: &mut Vec<SqlValue>) -> String {
        let dialect = self.dialect_impl();
        let table_alias = self.quoted_alias();
        let mut clauses = Vec::new();
        // ---- 逐条件生成片段 ----
        for cond in &self.conditions {
            let field = self.meta.resolve(cond.column);
            let column_expr = format!(
                "{}.{}",
                table_alias,
                dialect.quote(cond.column)
            );
            // ---- 按操作符分派并绑定查询参数 ----
            let clause = match cond.op {
                OperatorType::IsNull => Some(format!("{} IS NULL", column_expr)),
                OperatorType::IsNotNull => Some(format!("{} IS NOT NULL", column_expr)),
                OperatorType::Like
                | OperatorType::NotLike
                | OperatorType::StartsWith
                | OperatorType::EndsWith => {
                    let keyword = if cond.op == OperatorType::NotLike {
                        "NOT LIKE"
                    } else {
                        "LIKE"
                    };
                    let pattern = match cond.op {
                        OperatorType::StartsWith => format!("{}%", cond.value.as_text()),
                        OperatorType::EndsWith => format!("%{}", cond.value.as_text()),
                        _ => format!("%{}%", cond.value.as_text()),
                    };
                    let placeholder = push_param(params, SqlValue::Str(pattern), dialect);
                    Some(format!(
                        "LOWER({}) {} LOWER({})",
                        column_expr, keyword, placeholder
                    ))
                }
                OperatorType::In | OperatorType::NotIn => {
                    let raw = cond.value.as_text();
                    let items: Vec<&str> = raw
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .collect();
                    if items.is_empty() {
                        None
                    } else {
                        let placeholders: Vec<String> = items
                            .iter()
                            .map(|item| {
                                let value = field
                                    .map(|f| coerce_value(f.rust, item))
                                    .unwrap_or_else(|| SqlValue::Str((*item).to_string()));
                                push_param(params, value, dialect)
                            })
                            .collect();
                        let symbol = if cond.op == OperatorType::In { "IN" } else { "NOT IN" };
                        Some(format!(
                            "{} {} ({})",
                            column_expr,
                            symbol,
                            placeholders.join(", ")
                        ))
                    }
                }
                other => {
                    let value = match (&cond.value, field) {
                        (SqlValue::Str(text), Some(f)) => coerce_value(f.rust, text),
                        _ => cond.value.clone(),
                    };
                    let placeholder = push_param(params, value, dialect);
                    Some(format!("{} {} {}", column_expr, other.symbol(), placeholder))
                }
            };
            // ---- 忽略空集合条件并按 AND 汇总有效片段 ----
            if let Some(clause) = clause {
                clauses.push(clause);
            }
        }
        clauses.join(" AND ")
    }

    /// 补齐全部非聚合选择列到 GROUP BY，避免数据库拒绝分组查询。
    fn group_by_clause(&self) -> String {
        if self.group_by.is_empty() {
            return String::new();
        }
        let dialect = self.dialect_impl();
        let table_alias = self.quoted_alias();
        let mut groups: Vec<String> = self.group_by.clone();
        // 硬规则：GROUP BY 必须覆盖全部非聚合选择列。
        for field in self.meta.column_fields() {
            if field.ty == FieldType::AssociationModel || field.ty == FieldType::Aggregation {
                continue;
            }
            let expr = format!("{}.{}", table_alias, dialect.quote(field.column));
            if !groups.contains(&expr) {
                groups.push(expr);
            }
        }
        for (_, expr, _) in self.extra_selects() {
            if !is_aggregate(&expr) && !groups.contains(&expr) {
                groups.push(expr);
            }
        }
        groups.join(", ")
    }

    /// 生成 ORDER BY 片段（不含关键字），聚合列排序不加表别名。
    fn order_by_clause(&self) -> String {
        let dialect = self.dialect_impl();
        let table_alias = self.quoted_alias();
        self.orders
            .iter()
            .map(|order| {
                let expr = match self.meta.field_by_column(order.column) {
                    Some(f) if f.ty == FieldType::Aggregation => dialect.quote(order.column),
                    _ => format!("{}.{}", table_alias, dialect.quote(order.column)),
                };
                format!("{} {}", expr, if order.desc { "DESC" } else { "ASC" })
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// 生成分页片段并登记分页参数；SQLite 仅有偏移时补 `LIMIT -1`。
    fn page_clause(&self, params: &mut Vec<SqlValue>) -> String {
        let dialect = self.dialect_impl();
        let mut page = String::new();
        if let Some(limit) = self.limit {
            let placeholder = push_param(params, SqlValue::Long(limit), dialect);
            page.push_str("LIMIT ");
            page.push_str(placeholder.as_str());
        } else if self.offset.is_some() && self.dialect == Dialect::Sqlite {
            // SQLite 不允许单独写 OFFSET，用 LIMIT -1 表示不限制行数，偏移量仍走参数绑定。
            page.push_str("LIMIT -1");
        }
        if let Some(offset) = self.offset {
            if !page.is_empty() {
                page.push(' ');
            }
            let placeholder = push_param(params, SqlValue::Long(offset), dialect);
            page.push_str("OFFSET ");
            page.push_str(placeholder.as_str());
        }
        page
    }
}

/// 返回 PostgreSQL 默认方言下带引号的主表别名 `"t_"`，兼容历史静态调用。
pub fn quoted_alias() -> String {
    dialect_impl(Dialect::Postgres).quote(MAIN_ALIAS)
}

/// 生成选择列别名 `t_<column>`。
pub fn select_alias(column: &str) -> String {
    format!("{}{}", MAIN_ALIAS, column)
}

// ---- 辅助判定 ----
/// 登记参数并返回当前方言的占位符，保证占位符与参数顺序一一对应。
fn push_param(
    params: &mut Vec<SqlValue>,
    value: SqlValue,
    dialect: &'static dyn SqlDialect,
) -> String {
    params.push(value);
    dialect.placeholder(params.len())
}

/// 按字段承载类型把文本条件值转成对应的数据库参数，避免数值列与文本参数比较失败。
fn coerce_value(rust: RustType, text: &str) -> SqlValue {
    match rust {
        RustType::Int => text.trim().parse::<i32>().map(SqlValue::Int).unwrap_or_else(|_| SqlValue::Str(text.to_string())),
        RustType::Long => text.trim().parse::<i64>().map(SqlValue::Long).unwrap_or_else(|_| SqlValue::Str(text.to_string())),
        RustType::Decimal => text
            .trim()
            .parse::<rust_decimal::Decimal>()
            .map(SqlValue::Decimal)
            .unwrap_or_else(|_| SqlValue::Str(text.to_string())),
        RustType::Bool => match text.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => SqlValue::Bool(true),
            "false" | "0" | "no" => SqlValue::Bool(false),
            _ => SqlValue::Str(text.to_string()),
        },
        _ => SqlValue::Str(text.to_string()),
    }
}

/// 为扩展选择列统一补 `t_` 前缀，已带前缀的别名保持原样。
fn normalize_select_alias(alias: &str) -> String {
    if alias.starts_with(MAIN_ALIAS) {
        alias.to_string()
    } else {
        select_alias(alias)
    }
}

/// 粗判扩展选择元组首项是表达式还是别名，以兼容两种调用顺序。
fn looks_like_expression(text: &str) -> bool {
    text.contains('(') || text.contains('.') || text.contains(' ') || text.contains('*')
}

/// 通过常见聚合函数关键字判断表达式是否属于聚合项。
fn is_aggregate(expr: &str) -> bool {
    let upper = expr.to_ascii_uppercase();
    ["COUNT(", "SUM(", "AVG(", "MAX(", "MIN("]
        .iter()
        .any(|name| upper.contains(name))
}
