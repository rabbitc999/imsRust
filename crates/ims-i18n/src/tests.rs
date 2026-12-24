use super::*;

// ---- 内置目录与渲染 ----
/// 验证内置中文目录包含项目与助手名称且条目完整。
#[test]
fn embedded_catalog_contains_project_and_assistant_names() {
    let catalog = StringCatalog::embedded();
    assert_eq!(catalog.project_name(), "信息管理系统");
    assert_eq!(catalog.assistant_name(), "智能助手");
    assert!(catalog.len() > 100);
    assert!(!catalog.is_empty());
}

/// 验证占位符替换以及缺失键、未知占位符的兜底行为。
#[test]
fn renders_placeholders_and_keeps_unknown_ones() {
    let catalog = StringCatalog::embedded();
    assert_eq!(
        catalog.t_with("project.login_title", &[("name", "毕业论文系统")]),
        "请使用账号登录毕业论文系统"
    );
    assert_eq!(
        catalog.t_with("project.page_title", &[("title", "工作台"), ("name", "新系统")]),
        "工作台 · 新系统"
    );
    assert_eq!(
        catalog.t_with("common.total", &[("count", "12")]),
        "共 12 条"
    );
    assert_eq!(catalog.t("not.existing.key"), "not.existing.key");
    assert_eq!(catalog.t_or("not.existing.key", "默认值"), "默认值");
    assert_eq!(catalog.t_with("not.existing.key", &[("a", "b")]), "not.existing.key");
}

// ---- 语言包加载与回退 ----
/// 验证英文语言包加载与中文兜底，以及可用语言列表。
#[test]
fn loads_english_locale_and_falls_back_to_chinese() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../i18n");
    let english = StringCatalog::load(&dir, "en_us", DEFAULT_LOCALE)
        .expect("英文语言包应可加载");
    assert_eq!(english.locale(), "en_us");
    assert_eq!(english.project_name(), "Information Management System");
    assert_eq!(english.t("nav.dashboard"), "Dashboard");
    assert_eq!(english.t_with("project.welcome", &[("name", "IMS")]), "Welcome to IMS");

    let chinese = StringCatalog::load(&dir, "zh_cn", DEFAULT_LOCALE)
        .expect("中文语言包应可加载");
    assert_eq!(chinese.project_name(), "信息管理系统");
    let locales = available_locales(&dir);
    assert!(locales.contains(&"zh_cn".to_string()));
    assert!(locales.contains(&"en_us".to_string()));
}

/// 验证部分语言包缺失的键由兜底语言和内置目录补齐。
#[test]
fn partial_locale_fills_missing_keys_from_fallback() {
    let temp = tempfile::tempdir().expect("临时目录应可创建");
    std::fs::write(
        temp.path().join("custom.toml"),
        "[project]\nname = \"我的定制系统\"\n",
    )
    .expect("临时语言包应可写入");
    let catalog = StringCatalog::load(temp.path(), "custom", DEFAULT_LOCALE)
        .expect("定制语言包应可加载");
    assert_eq!(catalog.project_name(), "我的定制系统");
    assert_eq!(catalog.t("nav.dashboard"), "工作台");
    assert_eq!(catalog.t_with("project.login_title", &[("name", "我的定制系统")]),
        "请使用账号登录我的定制系统");
}

/// 验证语言目录或文件缺失时回退内置目录而不报错。
#[test]
fn missing_directory_or_file_falls_back_without_error() {
    let temp = tempfile::tempdir().expect("临时目录应可创建");
    let catalog = StringCatalog::load(&temp.path().join("not-exists"), "zh_cn", DEFAULT_LOCALE)
        .expect("目录缺失应回退内置目录而不报错");
    assert_eq!(catalog.project_name(), "信息管理系统");
    assert!(catalog.source().contains("内置中文目录"));
}

// ---- 安全校验与一致性 ----
/// 验证路径穿越语言标识被拒绝，连字符写法可规范化。
#[test]
fn rejects_unsafe_locale_identifiers() {
    assert!(!is_valid_locale("../secret"));
    assert!(!is_valid_locale("en/us"));
    assert!(!is_valid_locale(""));
    assert!(is_valid_locale("en-US"));
    assert!(is_valid_locale("zh-Hans-CN"));
    assert!(matches!(
        StringCatalog::load(Path::new("."), "../secret", DEFAULT_LOCALE),
        Err(I18nError::InvalidLocale(_))
    ));
}

/// 验证损坏的 TOML 语言包返回中文格式错误。
#[test]
fn reports_parse_error_with_chinese_message() {
    let temp = tempfile::tempdir().expect("临时目录应可创建");
    std::fs::write(temp.path().join("broken.toml"), "[project\nname = ")
        .expect("临时语言包应可写入");
    let err = StringCatalog::load(temp.path(), "broken", DEFAULT_LOCALE)
        .expect_err("语法错误应返回错误");
    assert!(err.to_string().contains("格式不正确"));
}

/// 验证中英文语言包的键集合完全一致，避免翻译遗漏。
#[test]
fn chinese_and_english_catalogs_have_identical_keys() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../i18n");
    let zh = parse_catalog(
        &std::fs::read_to_string(dir.join("zh_cn.toml")).expect("中文语言包应存在"),
        "zh_cn.toml",
    )
    .expect("中文语言包应可解析");
    let en = parse_catalog(
        &std::fs::read_to_string(dir.join("en_us.toml")).expect("英文语言包应存在"),
        "en_us.toml",
    )
    .expect("英文语言包应可解析");
    assert_eq!(zh.keys().collect::<Vec<_>>(), en.keys().collect::<Vec<_>>());
}
