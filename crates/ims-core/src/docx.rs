//! 通用 Word 文档生成器。
//!
//! 过程材料信息单与教师成绩表共用此处的最小 Office Open XML 包，
//! 不依赖外部模板或系统组件，中文由文档内指定的东亚字体正常呈现。

use ims_common::ApiError;
use std::io::{Cursor, Write};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

/// 把标题与键值对渲染为 Word 文档，用于论文过程材料信息单。
///
/// `rows` 为 `(字段名, 字段内容)` 列表，按上下两列排版，字段内容较长时自动折行。
pub fn render_document(title: &str, rows: &[(&str, &str)]) -> Result<Vec<u8>, ApiError> {
    let mut body = String::new();
    body.push_str(&paragraph(title, true, 32));
    let cells: Vec<Vec<String>> = rows
        .iter()
        .map(|(label, value)| vec![(*label).to_string(), (*value).to_string()])
        .collect();
    body.push_str(&table(&["项目".to_string(), "内容".to_string()], &cells, true));
    build_package(&body)
}

/// 把标题、汇总说明与多列表格渲染为 Word 文档，用于教师成绩表。
pub fn render_table_document(
    title: &str,
    subtitle: &str,
    headers: &[&str],
    rows: &[Vec<String>],
) -> Result<Vec<u8>, ApiError> {
    let mut body = String::new();
    body.push_str(&paragraph(title, true, 30));
    body.push_str(&paragraph(subtitle, false, 20));
    let headers_owned: Vec<String> = headers.iter().map(|s| (*s).to_string()).collect();
    body.push_str(&table(&headers_owned, rows, false));
    build_package(&body)
}

/// 打包最小 Word 文档所需的三个 XML 部件。
fn build_package(body: &str) -> Result<Vec<u8>, ApiError> {
    const CONTENT_TYPES: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
        <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
        <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
        <Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>\
        </Types>";
    const RELS: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/>\
        </Relationships>";
    let document = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\
         <w:body>{}<w:sectPr><w:pgSz w:w=\"11906\" w:h=\"16838\"/>\
         <w:pgMar w:top=\"1134\" w:right=\"1134\" w:bottom=\"1134\" w:left=\"1134\"/></w:sectPr>\
         </w:body></w:document>",
        body
    );
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        // 三个部件均为本函数生成的固定结构，写入失败只可能是内存异常。
        let write = |zip: &mut ZipWriter<&mut Cursor<Vec<u8>>>, name: &str, content: &str| -> Result<(), ApiError> {
            zip.start_file(name, opts).map_err(docx_err)?;
            zip.write_all(content.as_bytes()).map_err(docx_err)
        };
        write(&mut zip, "[Content_Types].xml", CONTENT_TYPES)?;
        write(&mut zip, "_rels/.rels", RELS)?;
        write(&mut zip, "word/document.xml", &document)?;
        zip.finish().map_err(docx_err)?;
    }
    Ok(cursor.into_inner())
}

/// 生成表格 XML；`two_column` 时第一列按固定宽度作为字段标签列。
fn table(headers: &[String], rows: &[Vec<String>], two_column: bool) -> String {
    let mut xml = String::from(
        "<w:tbl><w:tblPr><w:tblW w:w=\"5000\" w:type=\"pct\"/><w:tblBorders>\
         <w:top w:val=\"single\" w:sz=\"4\"/><w:left w:val=\"single\" w:sz=\"4\"/>\
         <w:bottom w:val=\"single\" w:sz=\"4\"/><w:right w:val=\"single\" w:sz=\"4\"/>\
         <w:insideH w:val=\"single\" w:sz=\"4\"/><w:insideV w:val=\"single\" w:sz=\"4\"/>\
         </w:tblBorders></w:tblPr>",
    );
    xml.push_str("<w:tr>");
    for (index, title) in headers.iter().enumerate() {
        xml.push_str(&cell(title, true, two_column && index == 0));
    }
    xml.push_str("</w:tr>");
    for row in rows {
        xml.push_str("<w:tr>");
        for (index, value) in row.iter().enumerate() {
            xml.push_str(&cell(value, false, two_column && index == 0));
        }
        xml.push_str("</w:tr>");
    }
    xml.push_str("</w:tbl>");
    xml
}

/// 生成 Word 段落 XML，按字号与粗体控制标题样式。
fn paragraph(text: &str, bold: bool, half_points: u32) -> String {
    let run = if bold {
        format!("<w:rPr>{}{}<w:sz w:val=\"{}\"/></w:rPr>", FONT, "<w:b/>", half_points)
    } else {
        format!("<w:rPr>{}<w:sz w:val=\"{}\"/></w:rPr>", FONT, half_points)
    };
    format!("<w:p><w:r>{}<w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>", run, xml_escape(text))
}

/// 生成 Word 表格单元格 XML；`label` 为 true 时限制第一列宽度并加浅色底纹。
fn cell(text: &str, bold: bool, label: bool) -> String {
    let width = if label { "<w:tcW w:w=\"1800\" w:type=\"dxa\"/>" } else { "" };
    let shade = if label { "<w:shd w:fill=\"F2F4F8\"/>" } else { "" };
    let run = if bold { "<w:rPr><w:b/></w:rPr>" } else { "" };
    format!(
        "<w:tc><w:tcPr>{}{}</w:tcPr><w:p><w:r>{}{}<w:t xml:space=\"preserve\">{}</w:t></w:r></w:p></w:tc>",
        width,
        shade,
        FONT,
        run,
        xml_escape(text)
    )
}

/// 指定西文与东亚字体，避免中文在不同系统的 Word 中回退为乱码。
const FONT: &str = "<w:rFonts w:ascii=\"宋体\" w:hAnsi=\"宋体\" w:eastAsia=\"宋体\"/>";

/// 转义 Word XML 中的特殊字符。
fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// 将文档打包错误转换为中文业务错误。
fn docx_err<E: std::fmt::Display>(err: E) -> ApiError {
    ApiError::internal(format!("生成 Word 文档失败：{}", err))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 验证材料信息单与成绩表均为有效 Office 文档并包含中文内容。
    #[test]
    fn render_chinese_word_documents() {
        let material = render_document("论文过程材料信息单", &[("论文题目", "基于STM32的智能小车设计与实现")]).unwrap();
        let scores = render_table_document("学生成绩表", "共 1 条记录", &["学号", "姓名"], &[vec!["2242151202".into(), "示例学生".into()]]).unwrap();
        assert!(material.starts_with(b"PK"));
        assert!(scores.starts_with(b"PK"));
        let out = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target");
        let _ = std::fs::write(out.join("sample_material.docx"), &material);
        let _ = std::fs::write(out.join("sample_scores.docx"), &scores);
        for bytes in [material, scores] {
            let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).expect("无效 Word 文档");
            let mut xml = String::new();
            std::io::Read::read_to_string(&mut archive.by_name("word/document.xml").unwrap(), &mut xml).unwrap();
            assert!(xml.contains("宋体"));
        }
    }
}
