//! 工作台统计、工单报表与 CSV 导出。
//!
//! 统计数字全部复用列表接口的数据范围与权限，避免出现「列表看不到、统计却数得出来」。

use crate::association::AssociationAccess;
use crate::crud::CrudService;
use crate::registry::ModelRegistry;
use ims_common::ApiError;
use ims_db::query::Query;
use ims_security::LoginUser;
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// 统计与报表服务。
pub struct StatsService {
    crud: std::sync::Arc<CrudService>,
    registry: &'static ModelRegistry,
    associations: std::sync::Arc<AssociationAccess>,
}

/// 统计与报表服务实现：所有数字复用列表权限与数据范围。
impl StatsService {
/// 构造统计与报表服务。
    pub fn new(
        crud: std::sync::Arc<CrudService>,
        registry: &'static ModelRegistry,
        associations: std::sync::Arc<AssociationAccess>,
    ) -> Self {
        Self { crud, registry, associations }
    }

    /// 工作台卡片、工单状态分布与最近操作。
    pub async fn stats(
        &self,
        user: &LoginUser,
        from: Option<&str>,
        to: Option<&str>,
        department: Option<&str>,
    ) -> Result<Value, ApiError> {
        // ---- 仅统计当前用户可查看的模型卡片 ----
        let mut cards = Vec::new();
        for key in self.registry.exposed_keys() {
            let meta = self.registry.require(key)?;
            if !self.crud.meta_service().can_view(user, meta, key) {
                continue;
            }
            cards.push(json!({
                "key": key,
                "name": meta.name,
                "icon": meta.icon,
                "count": self.crud.count(user, key).await?
            }));
        }
        let mut body = serde_json::Map::new();
        body.insert("cards".into(), Value::Array(cards));

        // ---- 工单状态分布与逾期数，只有工单可见时计算 ----
        if let Ok(ticket_meta) = self.registry.require("ticket") {
            if self.crud.meta_service().can_view(user, ticket_meta, "ticket") {
                let tickets = self.crud.tickets_for_report(user, from, to, department).await?;
                let mut counts = BTreeMap::new();
                for (key, _) in crate::enums::TicketStatus::OPTIONS.iter() {
                    counts.insert(*key, 0i64);
                }
                let mut overdue = 0i64;
                let today = chrono::Local::now().date_naive();
                for ticket in &tickets {
                    let status = ticket.get("status").and_then(Value::as_str).unwrap_or("");
                    if let Some(count) = counts.get_mut(status) {
                        *count += 1;
                    }
                // ---- 未关闭且已过截止日期的工单计为逾期 ----
                    let due = ticket.get("dueDate").and_then(Value::as_str)
                        .and_then(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());
                    if matches!(status, "OPEN" | "PROCESSING")
                        && due.map(|d| d < today).unwrap_or(false)
                    {
                        overdue += 1;
                    }
                }
                body.insert("tickets".into(), serde_json::to_value(counts).unwrap_or(Value::Object(Default::default())));
                body.insert("ticketTotal".into(), Value::Number((tickets.len() as i64).into()));
                body.insert("overdueTickets".into(), Value::Number(overdue.into()));
                let mut depts = serde_json::Map::new();
                for (id, label) in self.associations.departments(user).await? {
                    depts.insert(id, Value::String(label));
                }
                body.insert("ticketDepartments".into(), Value::Object(depts));
            }
        }
        // ---- 最近审计仅管理员可见 ----
        body.insert("recent".into(), self.recent_audit(user).await?);
        Ok(Value::Object(body))
    }

    /// 工单报表 CSV，表头与旧版完全一致，含公式注入防护。
    pub async fn tickets_csv(
        &self,
        user: &LoginUser,
        from: Option<&str>,
        to: Option<&str>,
        department: Option<&str>,
    ) -> Result<Vec<u8>, ApiError> {
        let tickets = self.crud.tickets_for_report(user, from, to, department).await?;
        // ---- 表头与旧版一致，BOM 便于 Excel 识别 UTF-8 ----
        let mut out = String::from("\u{FEFF}工单ID,标题,状态,优先级,部门,处理人,创建时间,截止日期\r\n");
        for ticket in tickets {
            let dept = ticket.get("dept").and_then(Value::as_object)
                .and_then(|o| o.get("label")).and_then(Value::as_str);
            let assignee = ticket.get("assignee").and_then(Value::as_object)
                .and_then(|o| o.get("label")).and_then(Value::as_str);
            // ---- 枚举列优先输出中文文本 ----
            let cells = [
                as_text(ticket.get("id")),
                as_text(ticket.get("title")),
                status_text(&ticket, "status"),
                status_text(&ticket, "priority"),
                dept.unwrap_or("").to_string(),
                assignee.unwrap_or("").to_string(),
                as_text(ticket.get("createdAt")),
                as_text(ticket.get("dueDate")),
            ];
            // ---- 逐单元格转义后拼接 CSV 行 ----
            for cell in cells {
                out.push_str(&csv_cell(&cell));
                out.push(',');
            }
            out.pop();
            out.push_str("\r\n");
        }
        Ok(out.into_bytes())
    }

    /// 最近 6 条审计，仅管理员可见，与旧版字段一致。
    async fn recent_audit(&self, user: &LoginUser) -> Result<Value, ApiError> {
        // ---- 非管理员直接返回空列表 ----
        if !user.is_admin_level() {
            return Ok(Value::Array(vec![]));
        }
        let Some(meta) = self.registry.get("auditLog") else {
            return Ok(Value::Array(vec![]));
        };
        // ---- 按主键倒序取最新 6 条 ----
        let mut query = Query::of(meta);
        query.order_by("id", true);
        let mut out = Vec::new();
        for row in self.crud.db().select_page(&query, 1, 6).await?.rows {
            let created = row.get("createdAt").and_then(Value::as_str).unwrap_or("");
            let time = chrono::NaiveDateTime::parse_from_str(created, "%Y-%m-%d %H:%M:%S")
                .map(|d| d.format("%m-%d %H:%M").to_string())
                .unwrap_or_else(|_| created.to_string());
            out.push(json!({
                "id": row.get("id"),
                "action": row.get("action"),
                "model": row.get("model"),
                "actor": row.get("actorName"),
                "detail": row.get("detail"),
                "time": time
            }));
        }
        Ok(Value::Array(out))
    }
}

/// 把 JSON 标量转为文本，其余类型输出空串。
fn as_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// 优先取枚举中文文本 <key>Text，缺失时回退原始值。
fn status_text(row: &serde_json::Map<String, Value>, key: &str) -> String {
    let text_key = format!("{}Text", key);
    row.get(&text_key).and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| as_text(row.get(key)))
}

/// CSV 单元格转义，阻止表格软件把文本当公式执行。
pub fn csv_cell(value: &str) -> String {
    let stripped = value.trim_start();
    let dangerous = stripped.starts_with(['=', '+', '-', '@'])
        || value.starts_with('\t')
        || value.starts_with('\r')
        || value.starts_with('\n');
    let safe = if dangerous { format!("'{}", value) } else { value.to_string() };
    format!("\"{}\"", safe.replace('"', "\"\""))
}
