//! 表格文件导入导出：CSV 与 Excel 统一 UTF-8，公式注入防护与行数上限。

use calamine::Reader;
use ims_common::ApiError;
use std::io::{Cursor, Read, Write};

/// 单次导入/导出最大行数。
pub const MAX_ROWS: usize = 5000;

/// 表格格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabularFormat {
    Csv,
    Xlsx,
}

/// 表格格式实现：CSV 与 Xlsx 的编解码与公式注入防护。
impl TabularFormat {
    /// 按扩展名解析，未知格式返回业务提示。
    pub fn parse(name: &str) -> Result<Self, ApiError> {
        match name.trim().to_ascii_lowercase().as_str() {
            "csv" => Ok(Self::Csv),
            "xlsx" => Ok(Self::Xlsx),
            _ => Err(ApiError::bad_request("请选择 CSV 或 Excel (.xlsx) 文件")),
        }
    }

    /// 导出文件 MIME 类型。
    pub fn content_type(self) -> &'static str {
        match self {
            Self::Csv => "text/csv;charset=UTF-8",
            Self::Xlsx => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        }
    }

    /// 导出文件扩展名。
    pub fn extension(self) -> &'static str {
        match self {
            Self::Csv => ".csv",
            Self::Xlsx => ".xlsx",
        }
    }

    /// 把表头与行数据编码为文件字节。
    /// CSV 带 UTF-8 BOM；Xlsx 全部以字符串写入以避免类型推断。
    pub fn write(&self, headers: &[String], rows: &[Vec<String>]) -> Result<Vec<u8>, ApiError> {
        match self {
            Self::Csv => {
            // ---- CSV：写 BOM，逐行做公式注入转义 ----
                let mut buf = Vec::new();
                buf.write_all(&[0xEF, 0xBB, 0xBF]).map_err(io_err)?;
                {
                    let mut wtr = csv::WriterBuilder::new().has_headers(false).from_writer(&mut buf);
                    wtr.write_record(headers.iter().map(String::as_str)).map_err(io_err)?;
                    for row in rows {
                        let safe: Vec<String> = row.iter().map(|s| safe_csv(s)).collect();
                        wtr.write_record(&safe).map_err(io_err)?;
                    }
                    wtr.flush().map_err(io_err)?;
                }
                Ok(buf)
            }
            // ---- Xlsx：表头与数据统一写字符串 ----
            Self::Xlsx => {
                let mut wb = rust_xlsxwriter::Workbook::new();
                let sheet = wb.add_worksheet();
                sheet.set_name("Data").map_err(xlsx_err)?;
                for (col, value) in headers.iter().enumerate() {
                    sheet.write_string(0, col as u16, value).map_err(xlsx_err)?;
                }
                for (index, row) in rows.iter().enumerate() {
                    for (col, value) in row.iter().enumerate() {
                        sheet.write_string((index + 1) as u32, col as u16, value).map_err(xlsx_err)?;
                    }
                }
                wb.save_to_buffer().map_err(xlsx_err)
            }
        }
    }

    /// 从上传内容解析表头与行数据。
    /// 两种格式均限制 MAX_ROWS 行，超限时直接返回 400。
    pub fn read(&self, input: &[u8]) -> Result<Vec<Vec<String>>, ApiError> {
        match self {
            // ---- CSV：剥离 BOM 后按 UTF-8 解码 ----
            Self::Csv => {
                let text = std::str::from_utf8(input.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(input))
                    .map_err(|_| ApiError::bad_request("文件编码不是 UTF-8"))?;
                let mut rdr = csv::ReaderBuilder::new().has_headers(false).from_reader(text.as_bytes());
                let mut rows = Vec::new();
                for record in rdr.records() {
                    // ---- 超出行数上限即中止解析 ----
                    if rows.len() > MAX_ROWS {
                        return Err(ApiError::bad_request(format!("一次最多导入 {} 条记录", MAX_ROWS)));
                    }
                    let record = record.map_err(|_| ApiError::bad_request("无法读取 CSV 内容"))?;
                    rows.push(record.iter().map(str::to_string).collect());
                }
                Ok(rows)
            }
            // ---- Xlsx：只读取第一个工作表 ----
            Self::Xlsx => {
                let cursor = Cursor::new(input);
                let mut workbook = calamine::open_workbook_auto_from_rs(cursor)
                    .map_err(|_| ApiError::bad_request("无法读取 Excel 文件"))?;
                let range = workbook.worksheet_range_at(0)
                    .ok_or_else(|| ApiError::bad_request("文件缺少工作表"))?
                    .map_err(|_| ApiError::bad_request("无法读取工作表"))?;
                let mut rows = Vec::new();
                for row in range.rows() {
                    if rows.len() > MAX_ROWS {
                        return Err(ApiError::bad_request(format!("一次最多导入 {} 条记录", MAX_ROWS)));
                    }
                    let mut values = Vec::new();
                    for cell in row {
                    // ---- 统一转换为文本，错误值直接拒绝 ----
                        values.push(match cell {
                            calamine::Data::String(s) => s.clone(),
                            calamine::Data::Float(n) => {
                                if (*n).fract() == 0.0 { format!("{}", (*n) as i64) } else { n.to_string() }
                            }
                            calamine::Data::Int(n) => n.to_string(),
                            calamine::Data::Bool(b) => b.to_string(),
                            calamine::Data::DateTime(dt) => dt.to_string(),
                            calamine::Data::DateTimeIso(s) => s.clone(),
                            calamine::Data::DurationIso(s) => s.clone(),
                            calamine::Data::Error(_) => {
                                return Err(ApiError::bad_request("Excel 包含错误值，请检查后重新上传"));
                            }
                            calamine::Data::Empty => String::new(),
                        });
                    }
                    rows.push(values);
                }
                Ok(rows)
            }
        }
    }
}

/// CSV 单元格防公式注入；合法负数保留原样。
fn safe_csv(value: &str) -> String {
    let trimmed = value.trim_start();
    let numeric = trimmed.starts_with('-')
        && trimmed[1..].chars().all(|c| c.is_ascii_digit() || c == '.');
    let dangerous = (matches!(trimmed.chars().next(), Some(c) if "=+-@".contains(c)) && !numeric)
        || value.starts_with('\t')
        || value.starts_with('\r')
        || value.starts_with('\n');
    if dangerous { format!("'{}", value) } else { value.to_string() }
}

/// 将 CSV 写入错误转换为业务提示。
fn io_err(err: impl std::fmt::Display) -> ApiError {
    ApiError::bad_request(format!("生成文件失败：{}", err))
}

/// 将 Xlsx 写入错误转换为业务提示。
fn xlsx_err(err: impl std::fmt::Display) -> ApiError {
    ApiError::bad_request(format!("生成表格失败：{}", err))
}

/// 把导入文件内容读入内存，限制 5MB。
pub fn read_upload<R: Read>(mut reader: R, size: usize) -> Result<Vec<u8>, ApiError> {
    if size == 0 || size > 5 * 1024 * 1024 {
        return Err(ApiError::bad_request("请选择不超过 5 MB 的非空文件"));
    }
    let mut buf = Vec::with_capacity(size);
    reader.read_to_end(&mut buf).map_err(|_| ApiError::bad_request("读取上传内容失败"))?;
    Ok(buf)
}

/// 表格编解码与公式注入防护测试。
#[cfg(test)]
mod tests {
    use super::*;

    /// 验证 CSV 的 BOM、往返解析与公式前缀转义。
    #[test]
    fn csv_roundtrip_and_formula_guard() {
        let headers = vec!["name".to_string(), "remark".to_string()];
        let rows = vec![vec!["张三".to_string(), "=SUM(A1)".to_string()]];
        let bytes = TabularFormat::Csv.write(&headers, &rows).unwrap();
        assert_eq!(&bytes[..3], &[0xEF, 0xBB, 0xBF]);
        let parsed = TabularFormat::Csv.read(&bytes).unwrap();
        assert_eq!(parsed[0], headers);
        assert_eq!(parsed[1][1], "'=SUM(A1)");
    }

    /// 验证 Xlsx 表头与数据的往返解析。
    #[test]
    fn xlsx_roundtrip() {
        let headers = vec!["名称".to_string()];
        let rows = vec![vec!["测试".to_string()]];
        let bytes = TabularFormat::Xlsx.write(&headers, &rows).unwrap();
        let parsed = TabularFormat::Xlsx.read(&bytes).unwrap();
        assert_eq!(parsed[0], headers);
        assert_eq!(parsed[1], rows[0]);
    }
}
