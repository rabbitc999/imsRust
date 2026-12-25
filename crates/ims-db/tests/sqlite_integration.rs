//! SQLite 执行通道集成测试：使用内存库验证建表、增删改查、分页与事务回滚。
//!
//! 不依赖外部数据库服务，验证 SQLite 方言模板、参数绑定、动态解码与事务提交路径。

use ims_common::meta::{
    FieldDef, FieldType, ModelMeta, ModelPermission, OperatorType, RustType, Validator,
};
use ims_db::dialect_manager::Dialect;
use ims_db::integrity::{ensure_associations_exist, ensure_no_incoming_references, needs_app_integrity};
use ims_db::query::Query;
use ims_db::schema::sync_schema;
use ims_db::session::Db;
use ims_db::value::SqlValue;
use serde_json::{json, Map, Value};

/// 默认校验规则，避免逐字段重复声明。
const NO_VALIDATOR: Validator = Validator {
    not_null: false,
    not_null_msg: None,
    min: 0,
    max: 0,
    length_msg: None,
    pattern: None,
    pattern_msg: None,
};

/// 测试表字段：主键、文本、数值、布尔、日期时间、小数与二进制各覆盖一种。
static FIELDS: &[FieldDef] = &[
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
        name: "sortNo",
        column: "sort_no",
        text: "排序号",
        ty: FieldType::Number,
        order: 3,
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
        order: 4,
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
        order: 5,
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
        order: 6,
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
    FieldDef {
        name: "payload",
        column: "payload",
        text: "附件内容",
        ty: FieldType::Text,
        order: 7,
        fixed: false,
        visible: true,
        look_perm: ModelPermission::STUDENT,
        edit_perm: ModelPermission::NORMAL,
        rust: RustType::Bytes,
        by_model: None,
        by_enum: None,
        function: None,
        use_related_fk: false,
        validator: NO_VALIDATOR,
    },
];

/// 测试用部门模型元数据。
static META: ModelMeta = ModelMeta {
    key: "department",
    name: "部门",
    table: "ims_test_sqlite_department",
    icon: "",
    display: "${deptName}",
    look: ModelPermission::STUDENT,
    edit: ModelPermission::NORMAL,
    delete: ModelPermission::TEACHER,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: FIELDS,
};

/// 构造一条模拟记录，供 SQLite 往返读写测试使用。
fn sample_row(name: &str) -> Map<String, Value> {
    json!({
        "deptName": name,
        "sortNo": 2,
        "enabled": true,
        "createdAt": "2026-01-02 03:04:05",
        "budget": "12.5000",
        "payload": "aGVsbG8=",
    })
    .as_object()
    .cloned()
    .unwrap_or_default()
}

/// 验证内存 SQLite 库上的建表、插入、查询、更新、分页与删除完整往返。
#[tokio::test]
async fn sqlite_crud_roundtrip() {
    // ---- 建立内存连接并同步表结构 ----
    let db = Db::connect("sqlite::memory:").await.expect("应能打开内存 SQLite 库");
    sync_schema(&db, &[&META]).await.expect("建表应成功");
    sync_schema(&db, &[&META]).await.expect("重复同步应幂等");

    // ---- 事务内插入两行并校验字段回读 ----
    let mut first = sample_row("研发一部");
    first.insert("id".into(), json!("dept-1"));
    let mut second = sample_row("研发二部");
    second.insert("id".into(), json!("dept-2"));
    db.transaction(|tx| {
        let db = db.clone();
        let first = first.clone();
        let second = second.clone();
        Box::pin(async move {
            db.insert(tx, &META, &first).await?;
            db.insert(tx, &META, &second).await?;
            Ok(())
        })
    })
    .await
    .expect("事务提交应成功");

    let found = db.find_by_id(&META, "dept-1").await.unwrap().expect("记录应存在");
    assert_eq!(found.get("deptName").and_then(Value::as_str), Some("研发一部"));
    assert_eq!(found.get("sortNo").and_then(Value::as_i64), Some(2));
    assert!(found.get("enabled").and_then(Value::as_bool).unwrap_or(false));
    assert_eq!(found.get("createdAt").and_then(Value::as_str), Some("2026-01-02 03:04:05"));
    assert!(found.get("payload").and_then(Value::as_str).is_some());

    // ---- 条件查询、模糊匹配、分页与计数 ----
    let mut query = Query::of(&META);
    query.where_value("deptName", OperatorType::Like, SqlValue::Str("研发".into()));
    let page = db.select_page(&query, 1, 1).await.unwrap();
    assert_eq!(page.total, 2);
    assert_eq!(page.pages, 2);
    assert_eq!(page.rows.len(), 1);

    let mut count_query = Query::of(&META);
    count_query.where_eq("enabled", SqlValue::Bool(true));
    assert_eq!(db.count(&count_query).await.unwrap(), 2);

    // ---- 更新字段后复核 ----
    let mut change = Map::new();
    change.insert("deptName".into(), json!("研发一部（调整）"));
    let updated = db
        .transaction(|tx| {
            let db = db.clone();
            let change = change.clone();
            Box::pin(async move { db.update(tx, &META, "dept-1", &change).await })
        })
        .await
        .unwrap();
    assert_eq!(updated, 1);
    let after = db.find_by_id(&META, "dept-1").await.unwrap().unwrap();
    assert_eq!(after.get("deptName").and_then(Value::as_str), Some("研发一部（调整）"));

    // ---- 事务回滚后数据不可见 ----
    let mut rolled = sample_row("回滚部门");
    rolled.insert("id".into(), json!("dept-3"));
    let outcome: Result<(), ims_common::error::ApiError> = db
        .transaction(|tx| {
            let db = db.clone();
            let rolled = rolled.clone();
            Box::pin(async move {
                db.insert(tx, &META, &rolled).await?;
                Err(ims_common::error::ApiError::bad_request("主动中止"))
            })
        })
        .await;
    assert!(outcome.is_err());
    assert!(db.find_by_id(&META, "dept-3").await.unwrap().is_none());

    // ---- 删除记录并确认不存在 ----
    let deleted = db
        .transaction(|tx| {
            let db = db.clone();
            Box::pin(async move { db.delete_by_id(tx, &META, "dept-2").await })
        })
        .await
        .unwrap();
    assert_eq!(deleted, 1);
    assert!(db.find_by_id(&META, "dept-2").await.unwrap().is_none());
}

/// 验证必填字段校验在 SQLite 写入前返回业务语言提示。
#[tokio::test]
async fn sqlite_validation_error_is_business_message() {
    let db = Db::connect("sqlite::memory:").await.expect("应能打开内存 SQLite 库");
    sync_schema(&db, &[&META]).await.unwrap();
    let err = db
        .transaction(|tx| {
            let db = db.clone();
            Box::pin(async move { db.insert(tx, &META, &Map::new()).await })
        })
        .await
        .unwrap_err();
    assert!(err.message.contains("部门名称") && err.message.contains("不能为空"));
}

/// 测试用员工模型元数据，仅包含指向部门模型的关联字段。
static EMPLOYEE_FIELDS: &[FieldDef] = &[
    FieldDef {
        name: "id",
        column: "emp_id",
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
        name: "deptId",
        column: "dept_id",
        text: "部门",
        ty: FieldType::AssociationId,
        order: 2,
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
];

/// 测试用员工模型元数据，用于校验应用层关联完整性。
static EMPLOYEE_META: ModelMeta = ModelMeta {
    key: "employee",
    name: "员工",
    table: "ims_test_sqlite_employee",
    icon: "",
    display: "${id}",
    look: ModelPermission::STUDENT,
    edit: ModelPermission::NORMAL,
    delete: ModelPermission::TEACHER,
    view_key: None,
    edit_key: None,
    delete_key: None,
    fields: EMPLOYEE_FIELDS,
};

/// 验证应用层关联完整性辅助在 MySQL 策略下生效，并能拦截悬空引用与未清理的反向引用。
#[tokio::test]
async fn app_integrity_checks_reject_dangling_and_incoming_references() {
    assert!(needs_app_integrity(Dialect::MySql));
    assert!(!needs_app_integrity(Dialect::Postgres));
    assert!(!needs_app_integrity(Dialect::Sqlite));

    let db = Db::connect("sqlite::memory:").await.expect("应能打开内存 SQLite 库");
    sync_schema(&db, &[&META, &EMPLOYEE_META]).await.unwrap();

    let mut dept = sample_row("研发一部");
    dept.insert("id".into(), json!("dept-1"));
    let mut tx = db.begin().await.unwrap();
    db.insert(&mut tx, &META, &dept).await.unwrap();

    let resolve = |key: &str| match key {
        "department" => Some(&META),
        "employee" => Some(&EMPLOYEE_META),
        _ => None,
    };
    // ---- 有效关联通过，悬空关联返回业务提示 ----
    let mut valid = Map::new();
    valid.insert("deptId".into(), json!("dept-1"));
    assert!(ensure_associations_exist(&db, &mut tx, &EMPLOYEE_META, &valid, resolve)
        .await
        .is_ok());
    let mut invalid = Map::new();
    invalid.insert("deptId".into(), json!("missing-dept"));
    let err = ensure_associations_exist(&db, &mut tx, &EMPLOYEE_META, &invalid, resolve)
        .await
        .unwrap_err();
    assert_eq!(err.message, "关联数据不存在或仍被引用");

    // ---- 存在反向引用时禁止删除，清理后可删除 ----
    let mut emp = Map::new();
    emp.insert("id".into(), json!("emp-1"));
    emp.insert("deptId".into(), json!("dept-1"));
    db.insert(&mut tx, &EMPLOYEE_META, &emp).await.unwrap();
    let metas = vec![&META, &EMPLOYEE_META];
    let err = ensure_no_incoming_references(&db, &mut tx, &META, "dept-1", &metas)
        .await
        .unwrap_err();
    assert_eq!(err.message, "关联数据不存在或仍被引用");

    db.delete_by_id(&mut tx, &EMPLOYEE_META, "emp-1").await.unwrap();
    assert!(ensure_no_incoming_references(&db, &mut tx, &META, "dept-1", &metas)
        .await
        .is_ok());
    tx.commit().await.unwrap();
}

/// 验证连接不存在的 SQLite 文件库时会自动建库并完成建表，避免首次启动失败。
#[tokio::test]
async fn sqlite_file_database_is_created_automatically() {
    let path = std::env::temp_dir().join(format!("ims_sqlite_file_{}.db", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let url = format!("sqlite://{}", path.to_string_lossy());
    let db = Db::connect(&url)
        .await
        .expect("不存在的 SQLite 文件库应能自动创建");
    sync_schema(&db, &[&META]).await.expect("文件库建表应成功");
    assert!(path.exists(), "连接后应生成 SQLite 库文件");
    let _ = std::fs::remove_file(&path);
}
