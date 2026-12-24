//! 过程材料信息单 PDF 生成：采用系统宋体与 Adobe-GB1 编码，确保中文标题与正文正常显示。
//!
//! 演示数据只保存材料文件名，下载内容由该节点记录汇总生成；此处产出标准 A4 PDF，
//! 而不是把纯文本直接命名为 `.pdf`。字体使用宋体（SimSun），由阅读器调用系统字体呈现，
//! 并通过 ToUnicode 映射保证中文可选中、可复制。

use lopdf::{dictionary, Document, Object, Stream};

// ---- 字体与页面常量 ----
/// 宋体在 PDF 中的 PostScript 字体名，对应 Windows 系统字体 SimSun。
const FONT_NAME: &str = "SimSun";
const PAGE_W: f64 = 595.0;
const PAGE_H: f64 = 842.0;
const MARGIN: f64 = 48.0;
const BODY_SIZE: f64 = 11.0;

/// 宋体 ASCII 字形（Adobe-GB1 CID 1~95，对应码点 0x20~0x7E）的近似字宽，单位为千分之一 em。
const ASCII_WIDTHS: [u16; 95] = [
    500, 500, 750, 500, 500, 1000, 750, 333, 500, 500, 500, 500, 333, 500, 333, 500, 500, 500, 500, 500,
    500, 500, 500, 500, 500, 500, 333, 333, 500, 500, 500, 500, 1000, 750, 750, 750, 750, 750, 750, 750,
    750, 500, 750, 750, 750, 750, 750, 750, 750, 750, 500, 500, 750, 750, 750, 750, 750, 750, 750, 750,
    750, 750, 750, 750, 750, 750, 750, 750, 750, 750, 750, 750, 750, 750, 750, 750, 750, 750, 500, 500,
    500, 500, 1000, 750, 750, 750, 750, 750, 750, 750, 750, 500, 750, 750, 500,
];

/// 把一行文本编码为 UniGB-UCS2-H 所需的 UTF-16BE 字符编码序列。
fn encode_line(text: &str) -> Vec<u16> {
    text.chars()
        .map(|ch| if (ch as u32) <= 0xFFFF { ch as u16 } else { 0xFFFD })
        .collect()
}

/// 生成 ToUnicode 反查表，使 PDF 阅读器能选中并复制中文文本。
fn to_unicode_cmap(codes: &[u16]) -> Vec<u8> {
    let mut unique: Vec<u16> = codes.iter().copied().filter(|code| *code != 0).collect();
    unique.sort_unstable();
    unique.dedup();
    let mut cmap = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n\
         1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
    );
    for chunk in unique.chunks(100) {
        cmap.push_str(&format!("{} beginbfchar\n", chunk.len()));
        for code in chunk {
            cmap.push_str(&format!("<{:04X}> <{:04X}>\n", code, code));
        }
        cmap.push_str("endbfchar\n");
    }
    cmap.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    cmap.into_bytes()
}

/// 按可用宽度把长文本折成多行，避免超出 A4 页面边距。
fn wrap(text: &str, max_chars: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for ch in text.chars() {
        if ch == '\n' {
            lines.push(std::mem::take(&mut current));
            continue;
        }
        if current.chars().count() >= max_chars {
            lines.push(std::mem::take(&mut current));
        }
        current.push(ch);
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

/// 生成一行 PDF 文本绘制指令，并把用到的字符编码记入 `codes`。
///
/// 宋体 ASCII 为半宽，而非嵌入字体的默认宽度按全宽计算，因此跟随 ASCII 字符写入
/// `TJ` 字距收缩量，使中英文混排保持自然间距。
fn draw_line(text: &str, x: f64, y: f64, size: f64, grey: f64, codes: &mut Vec<u16>) -> String {
    let line_codes = encode_line(text);
    let mut items = Vec::with_capacity(line_codes.len() * 2);
    for &code in &line_codes {
        items.push(format!("<{:04X}>", code));
        if (0x20..=0x7E).contains(&code) {
            items.push((1000 - ASCII_WIDTHS[code as usize - 0x20] as i32).to_string());
        }
    }
    codes.extend(line_codes);
    format!(
        "BT /F1 {:.2} Tf {:.2} {:.2} {:.2} rg {:.2} {:.2} Td [{}] TJ ET\n",
        size, grey, grey, grey, x, y, items.join(" ")
    )
}

/// 把标题与键值对渲染为 A4 PDF 字节流。
///
/// `rows` 为 `(字段名, 字段内容)` 列表；所有文本均以宋体绘制。
pub fn render_material_pdf(title: &str, rows: &[(&str, &str)]) -> Vec<u8> {
    // ---- 排版与内容流 ----
    let mut ops = String::new();
    let mut all_codes: Vec<u16> = Vec::new();

    ops.push_str(&draw_line(title, MARGIN, PAGE_H - MARGIN - 8.0, 18.0, 0.10, &mut all_codes));
    ops.push_str(&format!(
        "{:.2} {:.2} {:.2} RG 0.8 w {:.2} {:.2} m {:.2} {:.2} l S\n",
        0.82, 0.84, 0.90, MARGIN, PAGE_H - MARGIN - 26.0, PAGE_W - MARGIN, PAGE_H - MARGIN - 26.0
    ));

    let mut y = PAGE_H - MARGIN - 56.0;
    for (label, value) in rows {
        ops.push_str(&draw_line(label, MARGIN, y, 9.5, 0.45, &mut all_codes));
        y -= 16.0;
        for line in wrap(value, 44) {
            if y < MARGIN + 30.0 {
                break;
            }
            ops.push_str(&draw_line(&line, MARGIN, y, BODY_SIZE, 0.12, &mut all_codes));
            y -= 17.0;
        }
        y -= 12.0;
    }
    let content = ops.into_bytes();

    // ---- 组装 PDF 对象与宋体字体声明 ----
    let cmap = to_unicode_cmap(&all_codes);
    let mut doc = Document::new();
    let catalog_id = doc.new_object_id();
    let pages_id = doc.new_object_id();
    let page_id = doc.new_object_id();
    let font_id = doc.new_object_id();
    let cid_id = doc.new_object_id();
    let cmap_id = doc.new_object_id();
    let desc_id = doc.new_object_id();
    let content_id = doc.new_object_id();

    doc.objects.insert(catalog_id, Object::Dictionary(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(pages_id),
    }));
    doc.objects.insert(pages_id, Object::Dictionary(dictionary! {
        "Type" => "Pages",
        "Kids" => vec![Object::Reference(page_id)],
        "Count" => 1,
    }));
    doc.objects.insert(page_id, Object::Dictionary(dictionary! {
        "Type" => "Page",
        "Parent" => Object::Reference(pages_id),
        "MediaBox" => vec![0.into(), 0.into(), (PAGE_W as i64).into(), (PAGE_H as i64).into()],
        "Resources" => dictionary! {
            "Font" => dictionary! { "F1" => Object::Reference(font_id) },
        },
        "Contents" => Object::Reference(content_id),
    }));
    doc.objects.insert(font_id, Object::Dictionary(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type0",
        "BaseFont" => Object::Name(FONT_NAME.as_bytes().to_vec()),
        "Encoding" => "UniGB-UCS2-H",
        "DescendantFonts" => vec![Object::Reference(cid_id)],
        "ToUnicode" => Object::Reference(cmap_id),
    }));
    doc.objects.insert(cid_id, Object::Dictionary(dictionary! {
        "Type" => "Font",
        "Subtype" => "CIDFontType0",
        "BaseFont" => Object::Name(FONT_NAME.as_bytes().to_vec()),
        "CIDSystemInfo" => dictionary! {
            "Registry" => Object::string_literal("Adobe"),
            "Ordering" => Object::string_literal("GB1"),
            "Supplement" => 2,
        },
        "FontDescriptor" => Object::Reference(desc_id),
        "DW" => 1000,
        "W" => vec![Object::Array(vec![
            1.into(),
            Object::Array(ASCII_WIDTHS.iter().map(|w| Object::Integer(*w as i64)).collect()),
        ])],
    }));
    doc.objects.insert(cmap_id, Object::Stream(Stream::new(dictionary! {}, cmap)));
    doc.objects.insert(desc_id, Object::Dictionary(dictionary! {
        "Type" => "FontDescriptor",
        "FontName" => Object::Name(FONT_NAME.as_bytes().to_vec()),
        "Flags" => 4,
        "FontBBox" => vec![(-20).into(), (-200).into(), 1000.into(), 900.into()],
        "ItalicAngle" => 0,
        "Ascent" => 880,
        "Descent" => -120,
        "CapHeight" => 700,
        "StemV" => 80,
    }));
    doc.objects.insert(content_id, Object::Stream(Stream::new(dictionary! {}, content)));
    doc.trailer.set("Root", Object::Reference(catalog_id));
    let mut out = Vec::new();
    let _ = doc.save_to(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 验证生成的是标准 PDF，且使用宋体并包含可复制文本的映射表。
    #[test]
    fn render_material_pdf_embeds_chinese_font() {
        let rows = [
            ("论文题目", "基于STM32和边缘视觉的智能小车设计与实现"),
            ("提交节点", "提交开题报告"),
            ("材料名称", "选题确认_65.pdf"),
            ("节点状态", "APPROVED"),
            ("提交时间", "2026-05-24 10:30:00"),
            ("审核意见", "同意开题，请按计划推进后续工作"),
        ];
        let bytes = render_material_pdf("论文过程材料信息单", &rows);
        let sample = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/sample_material.pdf");
        let _ = std::fs::write(sample, &bytes);
        assert!(bytes.starts_with(b"%PDF-"));
        assert!(bytes.windows(b"/BaseFont/SimSun".len()).any(|w| w == b"/BaseFont/SimSun"));
        assert!(bytes.windows(b"/UniGB-UCS2-H".len()).any(|w| w == b"/UniGB-UCS2-H"));
        assert!(bytes.windows(b"/ToUnicode".len()).any(|w| w == b"/ToUnicode"));
        assert!(bytes.windows(b"beginbfchar\n".len()).any(|w| w == b"beginbfchar\n"));
    }
}
