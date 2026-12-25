//! Word 文档转 PDF 的纯代码转换器。
//!
//! 读取自身生成的 `.docx` 中的正文 XML，提取标题与表格内容后调用内置 PDF 排版器输出 PDF；
//! 全程不依赖 Microsoft Word、LibreOffice 或任何外部进程，中文使用系统宋体呈现。

use ims_common::ApiError;
use quick_xml::events::Event;
use quick_xml::Reader;
use std::io::Cursor;
use zip::ZipArchive;

/// 把 Word 文档字节流转换为 PDF 字节流。
///
/// 支持本系统生成的标题与两列表格结构；文档损坏或结构不符时返回中文业务错误。
pub fn convert(docx: &[u8]) -> Result<Vec<u8>, ApiError> {
    let mut archive = ZipArchive::new(Cursor::new(docx))
        .map_err(|e| ApiError::bad_request(format!("Word 文档无法读取：{}", e)))?;
    let mut xml = String::new();
    use std::io::Read;
    archive
        .by_name("word/document.xml")
        .map_err(|_| ApiError::bad_request("Word 文档缺少正文内容"))?
        .read_to_string(&mut xml)
        .map_err(|_| ApiError::bad_request("Word 文档正文无法读取"))?;
    let (title, rows) = parse_document(&xml)?;
    let pairs: Vec<(&str, &str)> = rows
        .iter()
        .map(|(label, value)| (label.as_str(), value.as_str()))
        .collect();
    Ok(crate::pdf::render_material_pdf(&title, &pairs))
}

/// 从 Word 正文 XML 中提取标题与两列表格行，跳过表头行。
fn parse_document(xml: &str) -> Result<(String, Vec<(String, String)>), ApiError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut title = String::new();
    let mut rows: Vec<(String, String)> = Vec::new();
    let mut in_table = false;
    let mut in_row = false;
    let mut in_cell = false;
    let mut buffer = String::new();
    let mut current_row: Vec<String> = Vec::new();

    // ---- 遍历正文事件提取标题与两列表格行 ----
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                b"tbl" => in_table = true,
                b"tr" if in_table => {
                    in_row = true;
                    current_row.clear();
                }
                b"tc" if in_row => {
                    in_cell = true;
                    buffer.clear();
                }
                b"p" if !in_table => buffer.clear(),
                _ => {}
            },
            Ok(Event::Text(e)) => {
                if in_cell || (!in_table && title.is_empty()) {
                    let text = e.unescape().map_err(|_| ApiError::bad_request("Word 文档文本编码无效"))?;
                    buffer.push_str(&text);
                }
            }
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                b"p" if !in_table => {
                    let text = buffer.trim().to_string();
                    if !text.is_empty() && title.is_empty() {
                        title = text;
                    }
                    buffer.clear();
                }
                b"tc" if in_cell => {
                    current_row.push(buffer.trim().to_string());
                    in_cell = false;
                    buffer.clear();
                }
                b"tr" if in_row => {
                    if current_row.len() >= 2 && !(current_row[0] == "项目" && current_row[1] == "内容") {
                        rows.push((current_row[0].clone(), current_row[1].clone()));
                    }
                    in_row = false;
                }
                b"tbl" => in_table = false,
                _ => {}
            },
            Ok(Event::Eof) => break,
            Err(_) => return Err(ApiError::bad_request("Word 文档正文格式不正确")),
            _ => {}
        }
    }
    // ---- 校验标题与内容行完整性 ----
    if title.is_empty() || rows.is_empty() {
        return Err(ApiError::bad_request("Word 文档缺少可转换的标题或内容"));
    }
    Ok((title, rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 验证 Word 生成后可由纯代码转换为 PDF，并保持中文可读。
    #[test]
    fn convert_generated_word_to_pdf() {
        let rows = [
            ("论文题目", "基于LDA的电商产品评论文本主题分析"),
            ("提交节点", "选题确认"),
            ("材料名称", "选题确认_1059.pdf"),
            ("审核意见", "同意进入下一环节"),
        ];
        let docx = crate::docx::render_document("论文过程材料信息单", &rows).expect("生成 Word 失败");
        let pdf = convert(&docx).expect("转换 PDF 失败");
        assert!(pdf.starts_with(b"%PDF-"));
        assert!(pdf.windows(b"/BaseFont/SimSun".len()).any(|w| w == b"/BaseFont/SimSun"));
        let out = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target");
        let _ = std::fs::write(out.join("sample_converted.pdf"), &pdf);
    }
}
