use crate::store::Result;
use calamine::{Reader, Xlsx};
use quick_xml::{events::Event, Reader as XmlReader};
use std::io::{Cursor, Read};
use zip::ZipArchive;

pub const WORD: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
pub const EXCEL: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
const MAX_XML: u64 = 4 * 1024 * 1024;
const MAX_UNPACKED: u64 = 8 * 1024 * 1024;
const MAX_CELLS: usize = 4096;
const MAX_SHEETS: usize = 20;
const MAX_TEXT: usize = 128 * 1024;
const INVALID: &str = "无法读取文档，请检查格式、文件是否损坏或加密";

pub fn extract(mime: &str, data: &[u8]) -> Result<(String, bool)> {
    let mut zip = ZipArchive::new(Cursor::new(data)).map_err(|_| INVALID)?;
    if zip.len() > 256 {
        return Err("文档内部条目过多".into());
    }
    let mut bytes = 0u64;
    for index in 0..zip.len() {
        let item = zip.by_index(index).map_err(|_| INVALID)?;
        bytes = bytes.saturating_add(item.size());
        if bytes > MAX_UNPACKED || item.size() > MAX_XML {
            return Err("文档解压后超过本地读取上限".into());
        }
    }
    let (mut text, mut truncated) = if mime == WORD {
        let mut xml = Vec::new();
        zip.by_name("word/document.xml")
            .map_err(|_| INVALID)?
            .take(MAX_XML + 1)
            .read_to_end(&mut xml)
            .map_err(|_| INVALID)?;
        if xml.len() as u64 > MAX_XML {
            return Err("Word 正文超过本地读取上限".into());
        }
        word(&xml)?
    } else {
        spreadsheet(data)?
    };
    if text.len() > MAX_TEXT {
        text.truncate(text.floor_char_boundary(MAX_TEXT));
        truncated = true;
    }
    if text.trim().is_empty() {
        return Err("文档没有可提取的文本内容".into());
    }
    Ok((text, truncated))
}

fn word(data: &[u8]) -> Result<(String, bool)> {
    let xml = std::str::from_utf8(data).map_err(|_| INVALID)?;
    let mut reader = XmlReader::from_str(xml);
    let mut result = String::new();
    let mut in_text = false;
    loop {
        match reader.read_event().map_err(|_| INVALID)? {
            Event::Start(tag) if tag.local_name().as_ref() == "t" => in_text = true,
            Event::End(tag) if tag.local_name().as_ref() == "t" => in_text = false,
            Event::End(tag) if tag.local_name().as_ref() == "p" => result.push('\n'),
            Event::Empty(tag) => match tag.local_name().as_ref() {
                "tab" => result.push('\t'),
                "br" | "cr" => result.push('\n'),
                _ => {}
            },
            Event::Text(text) if in_text => result.push_str(text.as_ref()),
            Event::GeneralRef(entity) if in_text => {
                let character = match entity.as_ref() {
                    "lt" => '<',
                    "gt" => '>',
                    "amp" => '&',
                    "quot" => '"',
                    "apos" => '\'',
                    _ => entity
                        .resolve_char_ref()
                        .map_err(|_| INVALID)?
                        .ok_or(INVALID)?,
                };
                result.push(character);
            }
            Event::DocType(_) => return Err(INVALID.into()),
            Event::Eof => return Ok((result, false)),
            _ => {}
        }
        if result.len() > MAX_TEXT {
            return Ok((result, true));
        }
    }
}

fn spreadsheet(data: &[u8]) -> Result<(String, bool)> {
    let mut book: Xlsx<_> =
        calamine::open_workbook_from_rs(Cursor::new(data)).map_err(|_| INVALID)?;
    let sheets = book.sheet_names();
    let mut result = String::new();
    let mut cells = 0;
    let mut has_text = false;
    for name in sheets.iter().take(MAX_SHEETS) {
        let mut reader = book.worksheet_cells_reader(name).map_err(|_| INVALID)?;
        result.push_str(&format!("工作表 {name}\n"));
        while let Some(cell) = reader.next_cell().map_err(|_| INVALID)? {
            let value = calamine::Data::from(cell.get_value().clone()).to_string();
            if value.trim().is_empty() {
                continue;
            }
            let (row, column) = cell.get_position();
            result.push_str(&format!("R{}C{}: {}\n", row + 1, column + 1, value));
            has_text = true;
            cells += 1;
            if cells >= MAX_CELLS || result.len() > MAX_TEXT {
                return Ok((result, true));
            }
        }
    }
    if !has_text {
        result.clear();
    }
    Ok((result, sheets.len() > MAX_SHEETS))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn docx_keeps_text_and_rejects_non_documents() {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .start_file(
                "word/document.xml",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
        writer.write_all(br#"<w:document xmlns:w="urn:test"><w:p><w:r><w:t>A &amp; B</w:t></w:r></w:p></w:document>"#).unwrap();
        let bytes = writer.finish().unwrap().into_inner();
        assert_eq!(extract(WORD, &bytes).unwrap(), ("A & B\n".into(), false));
        assert!(extract(EXCEL, &bytes).is_err());
        assert!(word(b"<!DOCTYPE w:document><w:document/>").is_err());
    }

    #[test]
    fn xlsx_preserves_sparse_coordinates() {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let files = [
            (
                "_rels/.rels",
                r#"<Relationships><Relationship Id="root" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
            ),
            (
                "xl/workbook.xml",
                r#"<workbook xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Budget" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet"/></Relationships>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet><sheetData><row r="2"><c r="B2"><v>42</v></c></row><row r="1048576"><c r="XFD1048576" t="inlineStr"><is><t>end</t></is></c></row></sheetData></worksheet>"#,
            ),
        ];
        for (path, xml) in files {
            writer
                .start_file(
                    path,
                    zip::write::SimpleFileOptions::default()
                        .compression_method(zip::CompressionMethod::Deflated),
                )
                .unwrap();
            writer.write_all(xml.as_bytes()).unwrap();
        }
        let bytes = writer.finish().unwrap().into_inner();
        let (text, truncated) = extract(EXCEL, &bytes).unwrap();
        assert!(
            text.contains("Budget\nR2C2: 42\nR1048576C16384: end"),
            "{text}"
        );
        assert!(!truncated);
    }
}
