//! 真实 MySQL 运行通道回归测试：验证服务初始化、结构策略与通用增删改查。
//!
//! 仅在设置 `IMS_TEST_MYSQL_URL` 时执行，默认不依赖外部数据库服务；
//! 测试库需可重复执行，脚本不清理既有业务数据。

use ims_common::error::ApiError;
use ims_core::AppServices;
use ims_db::dialect_manager::Dialect;
use ims_db::policy::{MySqlTxMode, MYSQL_MAX_INDEX_KEY_BYTES};
use ims_db::query::SqlStatement;
use ims_db::session::Db;
use ims_db::value::SqlValue;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// 构造不含绑定参数的只读探测语句，仅用于查询数据库元数据。
fn probe(sql: &str) -> SqlStatement {
    SqlStatement {
        sql: sql.to_string(),
        params: Vec::new(),
    }
}

/// 读取单列计数值，便于断言结构约束条数。
async fn count_query(db: &Db, sql: &str) -> Result<i64, ApiError> {
    let rows = db.query(&probe(sql)).await?;
    Ok(rows
        .first()
        .and_then(|row| row.first())
        .map(SqlValue::as_text)
        .and_then(|text| text.parse::<i64>().ok())
        .unwrap_or(0))
}

/// 验证真实 MySQL 上的结构同步、默认严格短事务策略、CRUD 与应用层关联完整性。
#[tokio::test]
async fn mysql_services_bootstrap_schema_and_crud() {
    // ---- 未配置真实 MySQL 地址时跳过 ----
    let Ok(url) = std::env::var("IMS_TEST_MYSQL_URL") else {
        return;
    };
    if url.trim().is_empty() {
        return;
    }

    // ---- 建立连接并完成启动初始化 ----
    let db = Db::connect(&url).await.expect("应能连接真实 MySQL");
    assert_eq!(db.dialect(), Dialect::MySql);
    assert_eq!(db.mysql_tx_mode(), MySqlTxMode::Strict);

    let services = AppServices::init(
        db,
        "mysql-regression-secret",
        false,
        true,
        true,
        0,
        "logs/test.log".to_string(),
    )
    .await
    .expect("MySQL 方言应能完成表结构同步与初始数据创建");

    // ---- 校验物理结构符合 MySQL 专属策略 ----
    let foreign_keys = count_query(
        &services.db,
        "SELECT COUNT(*) FROM information_schema.TABLE_CONSTRAINTS \
         WHERE CONSTRAINT_SCHEMA = DATABASE() AND CONSTRAINT_TYPE = 'FOREIGN KEY'",
    )
    .await
    .expect("应能读取外键约束数量");
    assert_eq!(foreign_keys, 0, "MySQL 下不应创建物理外键");

    let triggers = count_query(
        &services.db,
        "SELECT COUNT(*) FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA = DATABASE()",
    )
    .await
    .expect("应能读取触发器数量");
    assert_eq!(triggers, 0, "MySQL 下不应创建触发器");

    let enums = count_query(
        &services.db,
        "SELECT COUNT(*) FROM information_schema.COLUMNS \
         WHERE TABLE_SCHEMA = DATABASE() AND DATA_TYPE = 'enum'",
    )
    .await
    .expect("应能读取枚举列数量");
    assert_eq!(enums, 0, "MySQL 下不应创建枚举列");

    // MySQL 在 DDL 阶段自身强制 3072 字节键长上限，能同步成功即说明未超预算。
    let index_columns = count_query(
        &services.db,
        "SELECT COUNT(*) FROM information_schema.STATISTICS WHERE TABLE_SCHEMA = DATABASE()",
    )
    .await
    .expect("应能读取索引列统计");
    assert!(index_columns > 0, "应存在主键或唯一索引");
    assert_eq!(MYSQL_MAX_INDEX_KEY_BYTES, 3072);

    // ---- 初始管理员登录并读取分页 ----
    let login = services
        .auth
        .login("admin", "123456")
        .await
        .expect("初始管理员应能登录");
    let mut params = BTreeMap::new();
    params.insert("page".to_string(), "1".to_string());
    params.insert("size".to_string(), "10".to_string());
    let page = services
        .crud
        .page(&login.user, "user", &params)
        .await
        .expect("管理员应能分页查询用户列表");
    assert!(page.total >= 1);

    // ---- 通用增删改查经模板化语句执行 ----
    let suffix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        .to_string();
    let code = format!("MY{}", &suffix[suffix.len().saturating_sub(8)..]);
    let mut body = Map::new();
    body.insert("code".into(), json!(code));
    body.insert("name".into(), json!("真实 MySQL 测试部门"));
    let created = services
        .crud
        .create(&login.user, "department", &body, "127.0.0.1")
        .await
        .expect("应能创建部门");
    let id = created
        .get("id")
        .and_then(Value::as_str)
        .expect("新建部门应返回主键")
        .to_string();
    assert!(services.crud.get(&login.user, "department", &id).await.is_ok());

    // ---- 应用层关联完整性校验拦截悬空引用与反向引用 ----
    let mut employee = Map::new();
    employee.insert("empNo".into(), json!(code));
    employee.insert("name".into(), json!("测试员工"));
    employee.insert("deptId".into(), json!("missing-dept-id"));
    let err = services
        .crud
        .create(&login.user, "employee", &employee, "127.0.0.1")
        .await
        .expect_err("悬空部门引用应被应用层完整性校验拦截");
    assert!(
        err.message.contains("不存在"),
        "悬空引用应返回中文业务提示，实际：{}",
        err.message
    );

    employee.insert("deptId".into(), json!(id));
    let created_emp = services
        .crud
        .create(&login.user, "employee", &employee, "127.0.0.1")
        .await
        .expect("有效部门引用应能创建员工");
    let emp_id = created_emp
        .get("id")
        .and_then(Value::as_str)
        .expect("新建员工应返回主键")
        .to_string();
    let err = services
        .crud
        .delete(&login.user, "department", &id, "127.0.0.1")
        .await
        .expect_err("存在反向引用时不应删除部门");
    assert_eq!(err.message, "关联数据不存在或仍被引用");

    // ---- 清理反向引用后删除部门 ----
    services
        .crud
        .delete(&login.user, "employee", &emp_id, "127.0.0.1")
        .await
        .expect("应能删除员工");
    services
        .crud
        .delete(&login.user, "department", &id, "127.0.0.1")
        .await
        .expect("清理反向引用后应能删除部门");
}
