//! 示例系统种子数据解析器：单遍线性扫描 `seeds/dissertation_seed.sql` 支持的 SQL 子集。
//!
//! 支持文件头 `--` 注释、事务标记 `BEGIN;` / `COMMIT;` 与
//! `INSERT INTO 表 (列清单) VALUES (值清单);`，字面量包含单引号字符串（'' 转义）、
//! 数字、NULL、true、false。所有表名与列名仅允许字母、数字与下划线，
//! 结果以结构化数据返回，由导入器按参数绑定写库，不拼接原始 SQL。

// 生产构建禁止直接 panic 与解包，解析异常一律返回中文错误；测试代码保留断言式写法。
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::unreachable,
        clippy::todo,
        clippy::unimplemented
    )
)]

/// 一条种子数据字面量；与数据库驱动类型解耦，由调用方绑定为查询参数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeedValue {
    /// 单引号字符串，已还原 `''` 转义。
    Text(String),
    /// 数字字面量，保留原始文本以避免精度损失。
    Number(String),
    /// 布尔字面量。
    Bool(bool),
    /// 空值。
    Null,
}

/// 一条结构化插入语句。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeedInsert {
    /// `line` 记录 INSERT 起始行号，便于导入失败时定位原始 SQL。
    pub table: String,
    /// INSERT 语句声明的列名清单，与 `values` 按顺序一一对应。
    pub columns: Vec<String>,
    /// 与 `columns` 顺序对应的字面量列表，导入时逐项绑定为参数。
    pub values: Vec<SeedValue>,
    /// INSERT 语句在原始 SQL 中的起始行号，便于导入失败时定位。
    pub line: usize,
}

/// 解析种子 SQL 文本，返回按出现顺序排列的全部插入语句。
pub fn parse_seed_sql(sql: &str) -> Result<Vec<SeedInsert>, String> {
    let mut parser = Scanner {
        bytes: sql.as_bytes(),
        pos: 0,
        line: 1,
    };
    let mut inserts = Vec::with_capacity(23_000);
    // ---- 单遍线性扫描，跳过注释与事务标记 ----
    loop {
        parser.skip_trivia();
        if parser.eof() {
            break;
        }
        let line = parser.line;
        let word = parser.read_word().ok_or_else(|| {
            format!("第 {} 行：无法识别的字符，仅支持 INSERT、BEGIN、COMMIT 语句", line)
        })?;
        match word.to_ascii_uppercase().as_str() {
            "BEGIN" | "COMMIT" => {
                parser.expect_char(b';')?;
            }
            // ---- 解析 INSERT 并核对列值数量 ----
            "INSERT" => {
                parser.expect_word("INTO")?;
                let table = parser.read_ident()?;
                let columns = parser.read_paren_idents()?;
                parser.expect_word("VALUES")?;
                let values = parser.read_paren_values()?;
                parser.expect_char(b';')?;
                if columns.len() != values.len() {
                    return Err(format!(
                        "第 {} 行：表 {} 的列名数量（{}）与值数量（{}）不一致",
                        line,
                        table,
                        columns.len(),
                        values.len()
                    ));
                }
                inserts.push(SeedInsert {
                    table,
                    columns,
                    values,
                    line,
                });
            }
            other => {
                return Err(format!(
                    "第 {} 行：不支持的语句「{}」，仅支持 INSERT、BEGIN、COMMIT",
                    line, other
                ));
            }
        }
    }
    Ok(inserts)
}

// ---- 字节级扫描器 ----
/// 单遍字节扫描器：按 UTF-8 字节推进，行号随换行累加，不复制整份 SQL。
struct Scanner<'a> {
    bytes: &'a [u8],
    pos: usize,
    line: usize,
}

/// 扫描器基础推进与精确匹配操作。
impl Scanner<'_> {
    /// 是否已到达输入末尾。
    fn eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    /// 预读当前字节但不移动位置。
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    /// 消费一个字节并同步维护行号。
    fn bump(&mut self) -> Option<u8> {
        let ch = self.peek()?;
        self.pos += 1;
        if ch == b'\n' {
            self.line += 1;
        }
        Some(ch)
    }

    /// 跳过空白与 `--` 行注释。
    fn skip_trivia(&mut self) {
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\r' | b'\n') => {
                    self.bump();
                }
                Some(b'-') if self.bytes.get(self.pos + 1) == Some(&b'-') => {
                    while let Some(ch) = self.peek() {
                        if ch == b'\n' {
                            break;
                        }
                        self.bump();
                    }
                }
                _ => break,
            }
        }
    }

    /// 跳过空白后要求下一个字节等于 `expected`，否则给出带行号的中文错误。
    fn expect_char(&mut self, expected: u8) -> Result<(), String> {
        self.skip_trivia();
        let line = self.line;
        match self.peek() {
            Some(ch) if ch == expected => {
                self.bump();
                Ok(())
            }
            Some(ch) => Err(format!(
                "第 {} 行：期望「{}」，实际遇到「{}」",
                line, expected as char, ch as char
            )),
            None => Err(format!("第 {} 行：期望「{}」，但文件已结束", line, expected as char)),
        }
    }

    /// 跳过空白后要求下一个关键字与 `expected` 大小写无关地匹配。
    fn expect_word(&mut self, expected: &str) -> Result<(), String> {
        self.skip_trivia();
        let line = self.line;
        match self.read_word() {
            Some(word) if word.eq_ignore_ascii_case(expected) => Ok(()),
            Some(word) => Err(format!(
                "第 {} 行：期望「{}」，实际遇到「{}」",
                line, expected, word
            )),
            None => Err(format!("第 {} 行：期望「{}」，但文件已结束", line, expected)),
        }
    }

    /// 读取 ASCII 标识符或关键字；非 ASCII 字节按 UTF-8 原样保留在字符串字面量中。
    fn read_word(&mut self) -> Option<String> {
        let start = self.pos;
        match self.peek() {
            Some(b) if b.is_ascii_alphabetic() || b == b'_' => {
                self.bump();
            }
            _ => return None,
        }
        while let Some(b) = self.peek() {
            if b.is_ascii_alphanumeric() || b == b'_' {
                self.bump();
            } else {
                break;
            }
        }
        std::str::from_utf8(&self.bytes[start..self.pos])
            .ok()
            .map(str::to_string)
    }

    /// 读取表名或列名，仅允许 ASCII 字母、数字与下划线，避免非法标识符进入 SQL。
    fn read_ident(&mut self) -> Result<String, String> {
        self.skip_trivia();
        let line = self.line;
        self.read_word().ok_or_else(|| format!("第 {} 行：期望表或列名", line))
    }

    /// 解析 `(列1, 列2, ...)`，要求清单非空且以右括号结束。
    fn read_paren_idents(&mut self) -> Result<Vec<String>, String> {
        self.expect_char(b'(')?;
        let mut items = Vec::new();
        items.push(self.read_ident()?);
        loop {
            self.skip_trivia();
            match self.peek() {
                Some(b',') => {
                    self.bump();
                    items.push(self.read_ident()?);
                }
                Some(b')') => {
                    self.bump();
                    return Ok(items);
                }
                _ => {
                    return Err(format!(
                        "第 {} 行：列名清单缺少逗号或右括号",
                        self.line
                    ));
                }
            }
        }
    }

    /// 解析 `(值1, 值2, ...)`，要求清单非空且以右括号结束。
    fn read_paren_values(&mut self) -> Result<Vec<SeedValue>, String> {
        self.expect_char(b'(')?;
        let mut items = Vec::new();
        items.push(self.read_value()?);
        loop {
            self.skip_trivia();
            match self.peek() {
                Some(b',') => {
                    self.bump();
                    items.push(self.read_value()?);
                }
                Some(b')') => {
                    self.bump();
                    return Ok(items);
                }
                _ => {
                    return Err(format!(
                        "第 {} 行：值清单缺少逗号或右括号",
                        self.line
                    ));
                }
            }
        }
    }

    /// 按首字符分派字面量解析，只接受字符串、数字、NULL、TRUE、FALSE。
    fn read_value(&mut self) -> Result<SeedValue, String> {
        self.skip_trivia();
        let line = self.line;
        match self.peek() {
            Some(b'\'') => self.read_string(),
            Some(b) if b.is_ascii_digit() => self.read_number(),
            Some(b) if b.is_ascii_alphabetic() => match self.read_word() {
                Some(word) if word.eq_ignore_ascii_case("NULL") => Ok(SeedValue::Null),
                Some(word) if word.eq_ignore_ascii_case("TRUE") => Ok(SeedValue::Bool(true)),
                Some(word) if word.eq_ignore_ascii_case("FALSE") => Ok(SeedValue::Bool(false)),
                Some(word) => Err(format!("第 {} 行：不支持的关键字「{}」", line, word)),
                None => Err(format!("第 {} 行：无法读取值", line)),
            },
            _ => Err(format!("第 {} 行：期望一个字面量", line)),
        }
    }

    /// 解析单引号字符串；连续两个单引号还原为一个单引号。
    fn read_string(&mut self) -> Result<SeedValue, String> {
        let line = self.line;
        self.bump(); // 起始单引号
        let mut value: Vec<u8> = Vec::new();
        loop {
            match self.peek() {
                Some(b'\'') => {
                    self.bump();
                    if self.peek() == Some(b'\'') {
                        self.bump();
                        value.push(b'\'');
                    } else {
                        return String::from_utf8(value)
                            .map(SeedValue::Text)
                            .map_err(|_| format!("第 {} 行：字符串包含无效的文本内容", line));
                    }
                }
                Some(ch) => {
                    self.bump();
                    value.push(ch);
                }
                None => return Err(format!("第 {} 行：字符串缺少结束单引号", line)),
            }
        }
    }

    /// 读取无符号整数或小数，数字保留原始文本以避免精度损失；小数点后必须有数字。
    fn read_number(&mut self) -> Result<SeedValue, String> {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() {
                self.bump();
            } else {
                break;
            }
        }
        if self.peek() == Some(b'.') {
            self.bump();
            let mut digits = 0;
            while let Some(b) = self.peek() {
                if b.is_ascii_digit() {
                    self.bump();
                    digits += 1;
                } else {
                    break;
                }
            }
            if digits == 0 {
                return Err(format!("第 {} 行：小数点后缺少数字", self.line));
            }
        }
        let text = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| format!("第 {} 行：数字格式不正确", self.line))?;
        Ok(SeedValue::Number(text.to_string()))
    }
}

// ---- 单元测试 ----
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// 验证注释、事务标记、字符串转义、布尔与 NULL 的完整子集解析。
    #[test]
    fn parses_full_seed_sql_subset() {
        let sql = "-- 注释\nBEGIN;\n\
            INSERT INTO dis_student (id, name, age, active, remark) VALUES ('1', '祁若辰', 21, true, 'It''s ok');\n\
            INSERT INTO sys_portal_user (id, password_hash) VALUES ('2', NULL);\n\
            COMMIT;\n";
        let inserts = parse_seed_sql(sql).expect("应解析成功");
        assert_eq!(inserts.len(), 2);
        assert_eq!(inserts[0].table, "dis_student");
        assert_eq!(inserts[0].columns, ["id", "name", "age", "active", "remark"]);
        assert_eq!(
            inserts[0].values,
            [
                SeedValue::Text("1".into()),
                SeedValue::Text("祁若辰".into()),
                SeedValue::Number("21".into()),
                SeedValue::Bool(true),
                SeedValue::Text("It's ok".into()),
            ]
        );
        assert_eq!(inserts[1].values[1], SeedValue::Null);
    }

    /// 验证不支持的语句返回带行号的中文错误。
    #[test]
    fn rejects_unknown_syntax_with_chinese_error() {
        let err = parse_seed_sql("DROP TABLE dis_student;").unwrap_err();
        assert!(err.contains("第 1 行"), "错误应带行号：{}", err);
    }

    /// 验证真实种子文件可单遍完整解析且耗时在数秒内。
    #[test]
    fn parses_real_dissertation_seed_file() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../seeds/dissertation_seed.sql");
        let sql = std::fs::read_to_string(&path).expect("种子文件应存在");
        let started = Instant::now();
        let inserts = parse_seed_sql(&sql).expect("真实种子文件应完整解析");
        assert_eq!(inserts.len(), 22_191, "应与种子文件插入语句总数一致");
        assert!(inserts.iter().any(|row| row.table == "sys_portal_user"
            && row.values.iter().any(|v| matches!(v, SeedValue::Text(t) if t == "2242151202"))));
        assert!(started.elapsed().as_secs() < 10, "解析应在数秒内完成");
    }
}
