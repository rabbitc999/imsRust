//! MySQL 专属兼容策略：结构能力白名单、索引键长度预算与事务模式。
//!
//! MySQL 部署场景的物理约束集中在四类：禁止外键与级联删除、禁止枚举列与触发器、
//! 索引键长不得超过实例上限、避免长事务持有元数据锁与行锁。本模块把规则收敛在数据访问层：
//! - 结构白名单与索引键预算在语句模板渲染出口统一校验，联合索引本身允许，但必须满足键长预算；
//! - InnoDB 二级索引隐式追加主键，因此文本主键会放大每一条二级索引与联合索引；
//! - 事务模式默认「严格短事务」，符合官方对高频写入的建议；「自动提交优先」作为显式可选策略，
//!   用于结构同步或锁竞争特别敏感的场景。

use ims_common::error::ApiError;
use ims_common::meta::{FieldDef, RustType};
use std::sync::atomic::{AtomicUsize, Ordering};

/// MySQL 8.0 / 5.7.7+ 在 DYNAMIC 行格式、16KB 页下的单索引键长上限（字节）。
pub const MYSQL_MAX_INDEX_KEY_BYTES: usize = 3072;
/// 兼容旧版 COMPACT 行格式或 8KB 页时的保守上限（字节）。
pub const MYSQL_LEGACY_INDEX_KEY_BYTES: usize = 767;
/// 严格模式下 MySQL 事务超过该毫秒数时记录内部告警，提示排查长事务。
pub const MYSQL_SLOW_TX_WARN_MS: u64 = 500;

/// 当前进程使用的 MySQL 索引键长上限（字节），启动期按配置设置一次。
static MYSQL_INDEX_KEY_LIMIT: AtomicUsize = AtomicUsize::new(MYSQL_MAX_INDEX_KEY_BYTES);

/// MySQL 事务模式：控制普通写操作是否开启显式短事务。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MySqlTxMode {
    /// 严格短事务（默认）：普通写入包在原生短事务中，按官方建议减少频繁提交带来的刷盘开销。
    #[default]
    Strict,
    /// 自动提交优先：逐条自动提交，避免长锁持有；仅在锁竞争特别敏感时显式启用。
    AutocommitFirst,
}

/// MySQL 事务模式实现：提供配置字符串解析与稳定名称输出。
impl MySqlTxMode {
    /// 将配置项解析为事务模式，无法识别时回退到严格短事务。
    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "autocommit_first" => Self::AutocommitFirst,
            _ => Self::Strict,
        }
    }

    /// 返回配置使用的稳定名称。
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Strict => "strict",
            Self::AutocommitFirst => "autocommit_first",
        }
    }
}

/// 返回当前生效的 MySQL 索引键长上限（字节）。
pub fn mysql_index_key_limit() -> usize {
    MYSQL_INDEX_KEY_LIMIT.load(Ordering::Relaxed)
}

/// 设置当前进程使用的 MySQL 索引键长上限；超出合理区间时回退到 3072 字节。
pub fn set_mysql_index_key_limit(bytes: usize) {
    let limit = if (256..=MYSQL_MAX_INDEX_KEY_BYTES).contains(&bytes) {
        bytes
    } else {
        MYSQL_MAX_INDEX_KEY_BYTES
    };
    MYSQL_INDEX_KEY_LIMIT.store(limit, Ordering::Relaxed);
}

/// 估算单个模型字段作为 MySQL 索引列时占用的字节数（按 utf8mb4 最坏情况）。
///
/// 文本主键与字符串列固定 `VARCHAR(255)`， utf8mb4 下每字符 4 字节即 1020 字节；
/// 大对象列不能直接建索引，返回 0。
pub fn mysql_column_key_bytes(field: &FieldDef) -> usize {
    match field.rust {
        RustType::Str | RustType::Enum => 255 * 4,
        RustType::Int => 4,
        RustType::Long => 8,
        RustType::Decimal => 10,
        RustType::Bool => 1,
        RustType::Date => 3,
        RustType::DateTime => 8,
        RustType::Bytes => 0,
    }
}

/// 计算 InnoDB 二级索引键长：索引列字节之和加上隐式追加的主键字节。
///
/// 主键本身不追加自身，调用方计算主键索引时应将 `pk_bytes` 传 0。该值为保守上界，
/// 未计入列前缀截断与 NULL 标志位，保证按此预算通过的定义在实际建索引时不会超限。
pub fn mysql_index_bytes(columns: &[usize], pk_bytes: usize) -> usize {
    columns.iter().sum::<usize>() + pk_bytes
}

/// 校验索引键长是否在当前实例预算内，超限时返回不泄露实现细节的业务错误。
pub fn check_mysql_index_budget(key_bytes: usize) -> Result<(), ApiError> {
    let limit = mysql_index_key_limit();
    if key_bytes > limit {
        tracing::error!(key_bytes, limit, "MySQL 索引键长超出实例上限");
        return Err(ApiError::internal("当前数据库结构不受支持，请联系管理员"));
    }
    Ok(())
}

/// 校验 MySQL 语句是否满足结构约束白名单与索引键长预算。
///
/// `index_key_bytes` 由调用方基于 `ModelMeta` 精确核算后传入，用于 `CREATE INDEX` 这类
/// 语句文本中不含列类型定义的场景。检查会跳过反引号标识符与单引号字面量，避免误判；
/// 业务值均走参数绑定，不出现在语句文本中。
pub fn check_mysql_sql(sql: &str, index_key_bytes: Option<usize>) -> Result<(), ApiError> {
    let normalized = compact(&unquoted_upper(sql));
    let forbidden = [
        ("FOREIGN KEY", "外键约束"),
        ("ON DELETE CASCADE", "级联删除"),
        ("ON UPDATE CASCADE", "级联更新"),
        ("CREATE TRIGGER", "触发器"),
        ("ENUM(", "枚举类型"),
    ];
    // ---- 逐项匹配禁用结构关键字 ----
    for (token, label) in forbidden {
        if normalized.contains(token) {
            tracing::error!(feature = label, "MySQL 结构约束白名单拦截了不支持的语句");
            return Err(ApiError::internal("当前数据库结构不受支持，请联系管理员"));
        }
    }
    // ---- 精确预算与建表内索引预算 ----
    if let Some(bytes) = index_key_bytes {
        check_mysql_index_budget(bytes)?;
    }
    check_create_table_index_budget(sql)?;
    Ok(())
}

/// 去掉反引号标识符与单引号字面量，并把剩余 SQL 关键字转为大写。
fn unquoted_upper(sql: &str) -> String {
    let mut chars = sql.chars().peekable();
    let mut out = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '`' => {
                // 反引号内的标识符可能包含关键字，整体替换为空格以保持词边界。
                while let Some(inner) = chars.next() {
                    if inner == '`' {
                        if chars.peek() == Some(&'`') {
                            chars.next();
                            continue;
                        }
                        break;
                    }
                }
                out.push(' ');
            }
            '\'' => {
                // 字符串字面量按 MySQL 反斜杠转义与双单引号转义处理。
                while let Some(inner) = chars.next() {
                    if inner == '\\' {
                        chars.next();
                        continue;
                    }
                    if inner == '\'' {
                        if chars.peek() == Some(&'\'') {
                            chars.next();
                            continue;
                        }
                        break;
                    }
                }
                out.push(' ');
            }
            _ => out.push(ch.to_ascii_uppercase()),
        }
    }
    out
}

/// 压缩连续空白并去掉括号内侧空格，便于关键字与列清单的稳定匹配。
fn compact(text: &str) -> String {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let joined = tokens.join(" ");
    let mut out = String::with_capacity(joined.len());
    for ch in joined.chars() {
        if ch == ' ' && (out.ends_with('(') || out.ends_with(',')) {
            continue;
        }
        out.push(ch);
    }
    out.replace(" )", ")")
}

/// 按顶层逗号切分建表定义，括号内与反引号内的逗号不切分。
fn split_top_level(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut in_ident = false;
    let mut start = 0usize;
    for (index, ch) in text.char_indices() {
        match ch {
            '`' => in_ident = !in_ident,
            '(' if !in_ident => depth += 1,
            ')' if !in_ident => depth = depth.saturating_sub(1),
            ',' if !in_ident && depth == 0 => {
                parts.push(&text[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

/// 去掉反引号包裹并还原翻倍转义，得到原始标识符。
fn unquote_ident(token: &str) -> String {
    let trimmed = token.trim().trim_matches('`');
    trimmed.replace("``", "`").to_ascii_lowercase()
}

/// 从列定义片段中估算列类型占用的字节数。
fn estimate_definition_bytes(definition: &str) -> usize {
    let upper = definition.to_ascii_uppercase();
    // ---- 定长文本与变长文本按 utf8mb4 每字符 4 字节估算 ----
    for prefix in ["VARCHAR(", "CHAR("] {
        if let Some(pos) = upper.find(prefix) {
            let rest = &upper[pos + prefix.len()..];
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(len) = digits.parse::<usize>() {
                return len * 4;
            }
        }
    }
    if upper.contains("LONGBLOB") || upper.contains("LONGTEXT") || upper.contains("TEXT") || upper.contains("BLOB") {
        return 0;
    }
    if upper.contains("BIGINT") { 8 }
    else if upper.contains("DECIMAL") { 10 }
    else if upper.contains("TINYINT") { 1 }
    else if upper.contains("INT") { 4 }
    else if upper.contains("DATETIME") { 8 }
    else if upper.contains("DATE") { 3 }
    else { 0 }
}

/// 提取括号内的索引列名清单。
fn paren_columns(text: &str) -> Option<Vec<String>> {
    let open = text.find('(')?;
    let close = text[open + 1..].find(')')?;
    let inner = &text[open + 1..open + 1 + close];
    Some(
        split_top_level(inner)
            .into_iter()
            .map(|col| unquote_ident(col.split_whitespace().next().unwrap_or("")))
            .filter(|col| !col.is_empty())
            .collect(),
    )
}

/// 核算建表语句中主键与各索引的键长预算，联合索引按列字节之和加隐式主键判定。
fn check_create_table_index_budget(sql: &str) -> Result<(), ApiError> {
    let upper = unquoted_upper(sql);
    let Some(create_pos) = upper.find("CREATE TABLE") else {
        return Ok(());
    };
    let Some(open) = sql[create_pos..].find('(') else {
        return Ok(());
    };
    let body_start = create_pos + open + 1;
    // ---- 定位建表列定义段的结束括号 ----
    let mut depth = 1usize;
    let mut in_ident = false;
    let mut body_end = None;
    for (offset, ch) in sql[body_start..].char_indices() {
        match ch {
            '`' => in_ident = !in_ident,
            '(' if !in_ident => depth += 1,
            ')' if !in_ident => {
                depth -= 1;
                if depth == 0 {
                    body_end = Some(body_start + offset);
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(body_end) = body_end else { return Ok(()) };
    let body = &sql[body_start..body_end];
    let definitions = split_top_level(body);
    // ---- 收集列名字节数与主键列 ----
    let mut column_bytes = std::collections::BTreeMap::new();
    let mut pk_columns = Vec::new();
    let mut indexes: Vec<Vec<String>> = Vec::new();
    for def in definitions {
        let def = def.trim();
        if def.is_empty() {
            continue;
        }
        let def_upper = unquoted_upper(def);
        let first = def.split_whitespace().next().unwrap_or("");
        let column = unquote_ident(first);
        if def_upper.starts_with("PRIMARY KEY ") {
            if let Some(cols) = paren_columns(def) {
                pk_columns = cols;
            }
            continue;
        }
        if def_upper.starts_with("KEY ") || def_upper.starts_with("INDEX ")
            || def_upper.starts_with("UNIQUE KEY ") || def_upper.starts_with("UNIQUE INDEX ")
        {
            if let Some(cols) = paren_columns(def) {
                indexes.push(cols);
            }
            continue;
        }
        if column.is_empty() {
            continue;
        }
        column_bytes.insert(column.clone(), estimate_definition_bytes(def));
        if def_upper.contains("PRIMARY KEY") {
            pk_columns.push(column.clone());
        }
        if def_upper.starts_with("UNIQUE ") {
            indexes.push(vec![column]);
        }
    }
    let pk_bytes: usize = pk_columns
        .iter()
        .map(|col| column_bytes.get(col).copied().unwrap_or(0))
        .sum();
    // ---- 逐条索引核算键长 ----
    for cols in indexes {
        let bytes = mysql_index_bytes(
            &cols.iter().map(|col| column_bytes.get(col).copied().unwrap_or(0)).collect::<Vec<_>>(),
            pk_bytes,
        );
        check_mysql_index_budget(bytes)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ims_common::meta::{FieldType, ModelPermission, Validator};

    /// 全局键长上限在测试间共享，串行化会修改该配置的用例。
    static LIMIT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// 构造测试字段，只显式指定用例关心的 Rust 类型。
    fn field(rust: RustType) -> FieldDef {
        FieldDef {
            name: "f",
            column: "f",
            text: "f",
            ty: FieldType::Text,
            order: 1,
            fixed: false,
            visible: true,
            look_perm: ModelPermission::STUDENT,
            edit_perm: ModelPermission::NORMAL,
            rust,
            by_model: None,
            by_enum: None,
            function: None,
            use_related_fk: false,
            validator: Validator {
                not_null: false,
                not_null_msg: None,
                min: 0,
                max: 0,
                length_msg: None,
                pattern: None,
                pattern_msg: None,
            },
        }
    }

    /// 验证禁用结构均被白名单拦截且提示不泄露实现细节。
    #[test]
    fn check_mysql_sql_rejects_forbidden_schema_features() {
        for sql in [
            "ALTER TABLE `t` ADD CONSTRAINT `fk` FOREIGN KEY (`a`) REFERENCES `p` (`id`)",
            "ALTER TABLE `t` ADD CONSTRAINT `fk` FOREIGN KEY (`a`) REFERENCES `p` (`id`) ON DELETE CASCADE",
            "CREATE TABLE `t` (`status` ENUM('A', 'B'))",
            "CREATE TRIGGER `tr` AFTER INSERT ON `t` FOR EACH ROW INSERT INTO `log` (`id`) VALUES ('x')",
        ] {
            let err = match check_mysql_sql(sql, None) {
                Err(err) => err,
                Ok(()) => panic!("未被拦截：{sql}"),
            };
            assert!(err.message.contains("不受支持"), "{sql}");
            assert!(!err.message.contains("FOREIGN KEY"), "{sql}");
            assert!(!err.message.contains("ENUM"), "{sql}");
        }
    }

    /// 验证普通单列唯一索引、建表、增删改查与字符串字面量不会被误判。
    #[test]
    fn check_mysql_sql_allows_compliant_statements() {
        for sql in [
            "CREATE TABLE IF NOT EXISTS `t` (`id` VARCHAR(255) PRIMARY KEY, `status` VARCHAR(255), `code` VARCHAR(255))",
            "CREATE UNIQUE INDEX `uq_code` ON `t` (`code`)",
            "INSERT INTO `t` (`id`, `status`) VALUES (?, ?)",
            "SELECT `t_`.`id` AS `t_id` FROM `t` AS `t_` WHERE `t_`.`status` = 'FOREIGN KEY ENUM('",
            "ALTER TABLE `t` MODIFY COLUMN `body` LONGTEXT",
        ] {
            assert!(check_mysql_sql(sql, None).is_ok(), "{sql}");
        }
    }

    /// 验证反引号标识符中包含禁用词时不会误拦截。
    #[test]
    fn check_mysql_sql_ignores_quoted_identifiers() {
        let sql = "CREATE TABLE `foreign_key_enum` (`id` VARCHAR(255) PRIMARY KEY, `create trigger` VARCHAR(255))";
        assert!(check_mysql_sql(sql, None).is_ok());
    }

    /// 验证联合索引按实际字节预算判定：数值列允许，文本列超限拦截。
    #[test]
    fn composite_index_uses_key_length_budget() {
        let _lock = LIMIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_mysql_index_key_limit(MYSQL_MAX_INDEX_KEY_BYTES);
        // 数值列联合索引 + 文本主键：8 + 4 + 1020 = 1032，未超限。
        let small = "CREATE TABLE `t` (`id` VARCHAR(255) PRIMARY KEY, `a` BIGINT, `b` INT, KEY `ix_ab` (`a`, `b`))";
        assert!(check_mysql_sql(small, None).is_ok());
        // 两个文本列联合索引 + 文本主键：1020 * 3 = 3060，未超限。
        let two_text = "CREATE TABLE `t` (`id` VARCHAR(255) PRIMARY KEY, `a` VARCHAR(255), `b` VARCHAR(255), KEY `ix_ab` (`a`, `b`))";
        assert!(check_mysql_sql(two_text, None).is_ok());
        // 三个文本列联合索引 + 文本主键：1020 * 4 = 4080，超出 3072。
        let too_long = "CREATE TABLE `t` (`id` VARCHAR(255) PRIMARY KEY, `a` VARCHAR(255), `b` VARCHAR(255), `c` VARCHAR(255), KEY `ix_abc` (`a`, `b`, `c`))";
        assert!(check_mysql_sql(too_long, None).is_err());
        // 独立 CREATE INDEX 使用元数据核算的精确字节数。
        assert!(check_mysql_sql("CREATE UNIQUE INDEX `uq` ON `t` (`a`, `b`)", Some(2040)).is_ok());
        assert!(check_mysql_sql("CREATE UNIQUE INDEX `uq` ON `t` (`a`, `b`)", Some(4080)).is_err());
    }

    /// 验证实例键长上限可按配置收紧，超限的既有定义会被拦截。
    #[test]
    fn index_key_limit_is_configurable() {
        let _lock = LIMIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_mysql_index_key_limit(1536);
        assert_eq!(mysql_index_key_limit(), 1536);
        let sql = "CREATE TABLE `t` (`id` VARCHAR(255) PRIMARY KEY, `code` VARCHAR(255), UNIQUE KEY `uq` (`code`))";
        assert!(check_mysql_sql(sql, None).is_err());
        set_mysql_index_key_limit(99999);
        assert_eq!(mysql_index_key_limit(), MYSQL_MAX_INDEX_KEY_BYTES);
        assert!(check_mysql_sql(sql, None).is_ok());
    }

    /// 验证基于元数据的列字节数与二级索引隐式主键叠加口径。
    #[test]
    fn mysql_column_and_index_bytes_from_meta() {
        assert_eq!(mysql_column_key_bytes(&field(RustType::Str)), 1020);
        assert_eq!(mysql_column_key_bytes(&field(RustType::Enum)), 1020);
        assert_eq!(mysql_column_key_bytes(&field(RustType::Int)), 4);
        assert_eq!(mysql_column_key_bytes(&field(RustType::Long)), 8);
        assert_eq!(mysql_column_key_bytes(&field(RustType::Bool)), 1);
        assert_eq!(mysql_column_key_bytes(&field(RustType::Bytes)), 0);
        assert_eq!(mysql_index_bytes(&[1020], 1020), 2040);
        assert_eq!(mysql_index_bytes(&[1020], 0), 1020);
    }

    /// 验证事务模式默认严格短事务及配置项解析。
    #[test]
    fn mysql_tx_mode_defaults_to_strict_and_parses() {
        assert_eq!(MySqlTxMode::default(), MySqlTxMode::Strict);
        assert_eq!(MySqlTxMode::parse("strict"), MySqlTxMode::Strict);
        assert_eq!(MySqlTxMode::parse(" STRICT "), MySqlTxMode::Strict);
        assert_eq!(MySqlTxMode::parse("autocommit_first"), MySqlTxMode::AutocommitFirst);
        assert_eq!(MySqlTxMode::parse("AUTOCOMMIT_FIRST"), MySqlTxMode::AutocommitFirst);
        assert_eq!(MySqlTxMode::parse("unknown"), MySqlTxMode::Strict);
        assert_eq!(MySqlTxMode::Strict.as_str(), "strict");
        assert_eq!(MySqlTxMode::AutocommitFirst.as_str(), "autocommit_first");
    }
}
