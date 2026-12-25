//! PostgreSQL 集成测试：仅在设置 `DATABASE_URL` 时连库执行，未设置则跳过。
//!
//! 覆盖表结构同步、字段校验、UUID 主键、行键映射、分页与操作符、事务提交与回滚；
//! 另有一组不依赖数据库的 SQL 生成规则断言，始终运行。

use ims_common::error::Status;
use ims_common::meta::{
    FieldDef, FieldType, ModelMeta, ModelPermission, OperatorType, RustType, Validator,
};
use ims_db::dialect::PostgresDialect;
use ims_db::query::{Query, SqlStatement};
use ims_db::schema::sync_schema;
use ims_db::session::Db;
use ims_db::value::SqlValue;
use serde_json::{json, Map, Value};

const NO_VALIDATOR: Validator = Validator {
    not_null: false,
    not_null_msg: None,
    min: 0,
    max: 0,
    length_msg: None,
    pattern: None,
    pattern_msg: None,
};

static DEPT_FIELDS: &[FieldDef] = &[
    FieldDef {
        name: "id",
        column: "dept_id",
        text: "ID",
        ty: FieldType::ModelId,
        order: 1,
        fixed: false,
        visible: true,
        look_perm: ModelPermission::STUDENT,
        edit_perm: ModelPermission::NORMAL,
        rust: RustType::Str,
        by_model: None,
        by_enum: None,
        function: None,
        use_related_fk: false,
        validator: NO_VALIDATOR,
    },
    FieldDef {
        name: "deptName",
        column: "dept_name",
        text: "部门名称",
        ty: FieldType::Text,
        order: 2,
        fixed: false,
        visible: true,
        look_perm: ModelPermission::STUDENT,
        edit_perm: ModelPermission::NORMAL,
        rust: RustType::Str,
        by_model: None,
        by_enum: None,
        function: None,
        use_related_fk: false,
        validator: Validator {
            not_null: true,
            not_null_msg: None,
            min: 0,
            max: 64,
            length_msg: None,
            pattern: None,
            pattern_msg: None,
        },
    },
    FieldDef {
        name: "parentId",
        column: "parent_id",
        text: "上级部门",
        ty: FieldType::AssociationId,
        order: 3,
        fixed: false,
        visible: true,
        look_perm: ModelPermission::STUDENT,
        edit_perm: ModelPermission::NORMAL,
        rust: RustType::Str,
        by_model: Some("department"),
        by_enum: None,
        function: None,
        use_related_fk: false,
        validator: NO_VALIDATOR,
    },
    FieldDef {
        name: "parent",
        column: "parent_id",
        text: "上级部门对象",
        ty: FieldType::AssociationModel,
        order: 4,
        fixed: false,
        visible: true,
        look_perm: ModelPermission::STUDENT,
        edit_perm: ModelPermission::NORMAL,
        rust: RustType::Str,
        by_model: Some("department"),
        by_enum: None,
        function: None,
        use_related_fk: false,
        validator: NO_VALIDATOR,
    },
    FieldDef {
        name: "sortNo",
        column: "sort_no",
        text: "排序号",
        ty: FieldType::Number,
        order: 5,
        fixed: false,
        visible: true,
        look_perm: ModelPermission::STUDENT,
        edit_perm: ModelPermission::NORMAL,
        rust: RustType::Int,
        by_model: None,
        by_enum: None,
        function: None,
        use_related_fk: false,
        validator: NO_VALIDATOR,
    },
    FieldDef {
        name: "enabled",
        column: "enabled",
        text: "是否启用",
        ty: FieldType::Boolean,
        order: 6,
        fixed: false,
        visible: true,
        look_perm: ModelPermission::STUDENT,
        edit_perm: ModelPermission::NORMAL,
        rust: RustType::Bool,
        by_model: None,
        by_enum: None,
        function: None,
        use_related_fk: false,
        validator: NO_VALIDATOR,
    },
    FieldDef {
        name: "createdAt",
        column: "created_at",
        text: "创建时间",
        ty: FieldType::Date,
        order: 7,
        fixed: false,
        visible: true,
        look_perm: ModelPermission::STUDENT,
        edit_perm: ModelPermission::NORMAL,
        rust: RustType::DateTime,
        by_model: None,
        by_enum: None,
        function: None,
        use_related_fk: false,
        validator: NO_VALIDATOR,
    },
    FieldDef {
        name: "budget",
        column: "budget",
        text: "预算",
        ty: FieldType::Number,
        order: 8,
        fixed: false,
        visible: true,
        look_perm: ModelPermission::STUDENT,
        edit_perm: ModelPermission::NORMAL,
        rust: RustType::Decimal,
        by_model: None,
        by_enum: None,
        function: None,
        use_related_fk: false,
        validator: NO_VALIDATOR,
    },
];

static DEPT_META: ModelMeta = ModelMeta {
    key: "department",
    name: "部门",
    table: "ims_test_department",
    icon: "",
    display: "${deptName}",
    look: ModelPermission::STUDENT,
    edit: ModelPermission::NORMAL,
    delete: ModelPermission::TEACHER,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: DEPT_FIELDS,
};

/// 串行化数据库集成测试并清空测试表，避免并行用例互相污染计数。
static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// 获取可用测试库连接；未配置测试库时跳过当前用例。
async fn db_or_skip() -> Option<(Db, tokio::sync::MutexGuard<'static, ()>)> {
    let url = std::env::var("DATABASE_URL").ok()?;
    match Db::connect(&url).await {
        Ok(db) => {
            let guard = DB_LOCK.lock().await;
            db.execute(&SqlStatement {
                sql: "DELETE FROM \"ims_test_department\"".to_string(),
                params: Vec::new(),
            })
            .await
            .ok();
            Some((db, guard))
        }
        Err(err) => {
            eprintln!("跳过集成测试：无法连接数据库（{}）", err.message);
            None
        }
    }
}
/// 构造一行模拟记录，供 SQL 构建规则测试使用。
fn row(name: &str) -> Map<String, Value> {
    json!({
        "deptName": name,
        "sortNo": 3,
        "enabled": true,
        "createdAt": "2026-01-02 03:04:05",
        "budget": "12345.6789",
        "unknownKey": "ignored",
        "parent": {"deptName": "ignored-association"}
    })
    .as_object()
    .cloned()
    .unwrap()
}
/// 验证标识符引用、参数占位与方言差异在 SQL 构建阶段的规则。
#[test]
fn sql_building_rules() {
    let mut query = Query::of(&DEPT_META);
    query.where_value("deptName", OperatorType::Like, SqlValue::Str("研发".into()));
    query.where_value(
        "deptName",
        OperatorType::NotLike,
        SqlValue::Str("临时".into()),
    );
    query.where_eq("sortNo", SqlValue::Int(3));
    query.in_values("deptName", vec![SqlValue::Str("A".into()), SqlValue::Str("B".into())]);
    query.order_by("deptName", false);
    let stmt = query.build();
    assert!(stmt.sql.starts_with("SELECT \"t_\".\"dept_id\" AS \"t_dept_id\""));
    assert!(stmt.sql.contains("FROM \"ims_test_department\" AS \"t_\""));
    assert!(stmt.sql.contains("LOWER(\"t_\".\"dept_name\") LIKE LOWER($1)"));
    assert!(stmt.sql.contains("LOWER(\"t_\".\"dept_name\") NOT LIKE LOWER($2)"));
    assert!(stmt.sql.contains("\"t_\".\"sort_no\" = $3"));
    assert!(stmt.sql.contains("\"t_\".\"dept_name\" IN ($4, $5)"));
    assert!(stmt.sql.contains("ORDER BY \"t_\".\"dept_name\" ASC"));
    assert_eq!(stmt.params.len(), 5);
    assert_eq!(stmt.params[0], SqlValue::Str("%研发%".into()));

    let count = query.build_count();
    assert_eq!(count.sql, "SELECT COUNT(*) FROM \"ims_test_department\" AS \"t_\" WHERE LOWER(\"t_\".\"dept_name\") LIKE LOWER($1) AND LOWER(\"t_\".\"dept_name\") NOT LIKE LOWER($2) AND \"t_\".\"sort_no\" = $3 AND \"t_\".\"dept_name\" IN ($4, $5)");
    let delete = query.build_delete();
    assert!(delete.sql.starts_with("DELETE FROM \"ims_test_department\" AS \"t_\" WHERE "));
    assert_eq!(delete.params.len(), 5);
    assert_eq!(PostgresDialect::quote("a\"b"), "\"a\"\"b\"");
    assert_eq!(PostgresDialect::text_cast("\"t_\".\"dept_id\""), "CAST(\"t_\".\"dept_id\" AS TEXT)");
}
/// 验证模型结构同步与增删改查在真实库上的往返行为。
#[tokio::test]
async fn schema_sync_insert_select_update_delete() {
    let Some((db, _guard)) = db_or_skip().await else { return };
    // 幂等同步两次；只建表补列，不动已有类型。
    sync_schema(&db, &[&DEPT_META]).await.unwrap();
    sync_schema(&db, &[&DEPT_META]).await.unwrap();

    // ---- 事务插入与字段回读 ----
    let mut r1 = row("研发一部");
    r1.insert("parentId".into(), json!("parent-1"));
    let mut r2 = row("研发二部");
    r2.insert("parentId".into(), json!("parent-2"));

    let (id1, id2) = db
        .transaction(|tx| {
            let db = db.clone();
            Box::pin(async move {
                let a = db.insert(tx, &DEPT_META, &r1).await?;
                let b = db.insert(tx, &DEPT_META, &r2).await?;
                Ok((a, b))
            })
        })
        .await
        .unwrap();
    assert!(uuid::Uuid::parse_str(&id1).is_ok());
    assert!(uuid::Uuid::parse_str(&id2).is_ok());

    let found = db.find_by_id(&DEPT_META, &id1).await.unwrap().unwrap();
    assert_eq!(found.get("deptName").and_then(Value::as_str), Some("研发一部"));
    assert_eq!(found.get("parentId").and_then(Value::as_str), Some("parent-1"));
    assert_eq!(found.get("createdAt").and_then(Value::as_str), Some("2026-01-02 03:04:05"));
    assert_eq!(found.get("budget").and_then(Value::as_str), Some("12345.6789"));
    assert!(found.get("enabled").and_then(Value::as_bool).unwrap());
    assert!(!found.contains_key("dept_name"));

    // ---- 分页查询、条件筛选与计数 ----
    let mut query = Query::of(&DEPT_META);
    query.where_value("deptName", OperatorType::Like, SqlValue::Str("研发".into()));
    query.order_by("deptName", false);
    let page = db.select_page(&query, 1, 1).await.unwrap();
    assert_eq!(page.total, 2);
    assert_eq!(page.pages, 2);
    assert_eq!(page.rows.len(), 1);

    let mut not_like = Query::of(&DEPT_META);
    not_like.where_value("deptName", OperatorType::NotLike, SqlValue::Str("二部".into()));
    assert_eq!(db.count(&not_like).await.unwrap(), 1);

    // ---- 事务更新与结果校验 ----
    let id1_copy = id1.clone();
    let updated = db
        .transaction(|tx| {
            let db = db.clone();
            let id = id1_copy.clone();
            Box::pin(async move {
                let mut change = Map::new();
                change.insert("deptName".into(), json!("研发一部（调整）"));
                db.update(tx, &DEPT_META, &id, &change).await
            })
        })
        .await
        .unwrap();
    assert_eq!(updated, 1);
    let after = db.find_by_id(&DEPT_META, &id1).await.unwrap().unwrap();
    assert_eq!(after.get("deptName").and_then(Value::as_str), Some("研发一部（调整）"));

    // ---- 必填校验与业务错误文案 ----
    // 非空校验在 SQL 之前生效，错误文案为业务语言。
    let missing = db
        .transaction(|tx| {
            let db = db.clone();
            Box::pin(async move { db.insert(tx, &DEPT_META, &Map::new()).await })
        })
        .await
        .unwrap_err();
    assert_eq!(missing.status, Status::BadRequest);
    assert!(missing.message.contains("部门名称") && missing.message.contains("不能为空"));

    // ---- 事务删除与清理 ----
    let deleted = db
        .transaction(|tx| {
            let db = db.clone();
            Box::pin(async move {
                let n = db.delete_by_id(tx, &DEPT_META, &id1).await?;
                Ok(n + db.delete_by_id(tx, &DEPT_META, &id2).await?)
            })
        })
        .await
        .unwrap();
    assert_eq!(deleted, 2);
}
/// 验证短事务提交与回滚对数据可见性的影响。
#[tokio::test]
async fn transaction_commit_and_rollback() {
    let Some((db, _guard)) = db_or_skip().await else { return };
    sync_schema(&db, &[&DEPT_META]).await.unwrap();

    let mut query = Query::of(&DEPT_META);
    query.where_value("deptName", OperatorType::Eq, SqlValue::Str("事务回滚测试".into()));

    // ---- 回调失败时整批回滚 ----
    // 回调返回 Err 后必须整批回滚。
    let outcome: Result<(), ims_common::error::ApiError> = db
        .transaction(|tx| {
            let db = db.clone();
            Box::pin(async move {
                db.insert(tx, &DEPT_META, &row("事务回滚测试")).await?;
                Err(ims_common::error::ApiError::bad_request("主动中止"))
            })
        })
        .await;
    assert!(outcome.is_err());
    assert_eq!(db.count(&query).await.unwrap(), 0);

    // ---- 回调成功时提交与事务内可见性 ----
    // 回调返回 Ok 后必须提交，同一事务内的写入可见。
    let query_copy = query.clone();
    let id = db
        .transaction(|tx| {
            let db = db.clone();
            let q = query_copy.clone();
            Box::pin(async move {
                let id = db.insert(tx, &DEPT_META, &row("事务回滚测试")).await?;
                let in_tx = db.select_all_on(tx, &q).await?;
                assert_eq!(in_tx.len(), 1);
                Ok(id)
            })
        })
        .await
        .unwrap();
    assert_eq!(db.count(&query).await.unwrap(), 1);
    db.transaction(|tx| {
        let db = db.clone();
        Box::pin(async move {
            db.delete_by_id(tx, &DEPT_META, &id).await?;
            Ok(())
        })
    })
    .await
    .unwrap();
}
/// 验证条件操作符与显式开启事务的用法。
#[tokio::test]
async fn operators_and_explicit_begin() {
    let Some((db, _guard)) = db_or_skip().await else { return };
    sync_schema(&db, &[&DEPT_META]).await.unwrap();

    let mut a = row("测试甲部门");
    a.insert("parentId".into(), Value::Null);
    let mut b = row("测试乙部门");
    b.insert("parentId".into(), json!("上级"));
    let mut c = row("临时丙部门");
    c.insert("parentId".into(), Value::Null);
    c.insert("budget".into(), json!("999.5000"));
    c.insert("createdAt".into(), json!("2026-12-24 10:20:30"));

    let mut tx = db.begin().await.unwrap();
    let id_a = db.insert(&mut tx, &DEPT_META, &a).await.unwrap();
    let id_b = db.insert(&mut tx, &DEPT_META, &b).await.unwrap();
    let id_c = db.insert(&mut tx, &DEPT_META, &c).await.unwrap();
    tx.commit().await.unwrap();

    let mut q = Query::of(&DEPT_META);
    q.where_value("deptName", OperatorType::StartsWith, SqlValue::Str("测试".into()));
    assert_eq!(db.count(&q).await.unwrap(), 2);

    let mut q = Query::of(&DEPT_META);
    q.where_value("dept_name", OperatorType::EndsWith, SqlValue::Str("部门".into()));
    q.where_value("sortNo", OperatorType::In, SqlValue::Str("3,4".into()));
    assert_eq!(db.count(&q).await.unwrap(), 3);

    let mut q = Query::of(&DEPT_META);
    q.where_value("parentId", OperatorType::IsNull, SqlValue::Null);
    q.where_value("deptName", OperatorType::NotIn, SqlValue::Str("临时丙部门".into()));
    assert_eq!(db.count(&q).await.unwrap(), 1);

    let found = db.find_by_id(&DEPT_META, &id_c).await.unwrap().unwrap();
    assert_eq!(found.get("budget").and_then(Value::as_str), Some("999.5000"));
    assert_eq!(found.get("createdAt").and_then(Value::as_str), Some("2026-12-24 10:20:30"));

    let mut tx = db.begin().await.unwrap();
    db.delete_by_id(&mut tx, &DEPT_META, &id_a).await.unwrap();
    db.delete_by_id(&mut tx, &DEPT_META, &id_b).await.unwrap();
    db.delete_by_id(&mut tx, &DEPT_META, &id_c).await.unwrap();
    tx.commit().await.unwrap();
}
/// 验证扩展查询、分组与删除语句的生成结果。
#[tokio::test]
async fn extra_selects_group_and_delete_query() {
    let Some((db, _guard)) = db_or_skip().await else { return };
    sync_schema(&db, &[&DEPT_META]).await.unwrap();
    let id = db
        .transaction(|tx| {
            let db = db.clone();
            Box::pin(async move { db.insert(tx, &DEPT_META, &row("分组统计测试")).await })
        })
        .await
        .unwrap();

    let mut query = Query::of(&DEPT_META);
    query.where_eq("deptName", SqlValue::Str("分组统计测试".into()));
    query.extra_selects.push((
        "t_total".into(),
        "COUNT(\"t_\".\"dept_id\")".into(),
        RustType::Long,
    ));
    query.group_by.push("\"t_\".\"dept_name\"".into());
    let rows = db.select_all(&query).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get("total").and_then(Value::as_i64), Some(1));

    let mut delete_query = Query::of(&DEPT_META);
    delete_query.where_eq("deptName", SqlValue::Str("分组统计测试".into()));
    let stmt: SqlStatement = delete_query.build_delete();
    db.transaction(|tx| {
        let db = db.clone();
        let stmt = stmt.clone();
        Box::pin(async move {
            db.execute_on(tx, &stmt).await?;
            Ok(())
        })
    })
    .await
    .unwrap();
    assert!(db.find_by_id(&DEPT_META, &id).await.unwrap().is_none());
}
