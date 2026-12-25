//! SQLite 运行通道冒烟测试：验证服务初始化、建表、初始管理员创建与登录可完整跑通。
//!
//! 使用内存库，不依赖外部数据库；同时验证通用模板化语句在 SQLite 方言下的真实执行路径。

use ims_core::AppServices;
use ims_db::session::Db;
use std::collections::BTreeMap;

/// 验证 SQLite 方言能够完成服务启动初始化、管理员登录与基础分页查询。
#[tokio::test]
async fn sqlite_services_bootstrap_login_and_query() {
    // ---- 建立内存库并完成启动初始化 ----
    let db = Db::connect("sqlite::memory:")
        .await
        .expect("应能打开内存 SQLite 库");
    let services = AppServices::init(
        db,
        "sqlite-regression-secret",
        false,
        true,
        true,
        0,
        "logs/test.log".to_string(),
    )
    .await
    .expect("SQLite 方言应能完成表结构同步与初始数据创建");

    // ---- 初始管理员登录并读取权限快照 ----
    let login = services
        .auth
        .login("admin", "123456")
        .await
        .expect("初始管理员应能登录");
    assert_eq!(login.user.username, "admin");

    // ---- 通用分页查询走模板化 SELECT 与 COUNT ----
    let mut params = BTreeMap::new();
    params.insert("page".to_string(), "1".to_string());
    params.insert("size".to_string(), "10".to_string());
    params.insert("keyword".to_string(), "admin".to_string());
    let page = services
        .crud
        .page(&login.user, "user", &params)
        .await
        .expect("管理员应能分页查询用户列表");
    assert!(page.total >= 1);
    assert!(!page.rows.is_empty());
}
