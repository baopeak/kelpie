//! Read-only rich file inspectors: chunked binary hex slices, archive trees/entries (zip, tar,
//! tar.gz), Excel (.xlsx) spreadsheets, Word (.docx) documents, and SQLite databases.
//!
//! Every command checks `fs_ops::guard(root, path)` and runs inside `fs_ops::blocking` so heavy
//! archives or spreadsheets never block the main UI thread or escape the project root.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::Command;

use base64::Engine as _;
use flate2::read::GzDecoder;
use kelpie_proto::command::{which, NoWindow};
use quick_xml::events::Event;
use quick_xml::Reader;
use quick_xml::XmlVersion;
use serde::Serialize;

use crate::fs_ops::{blocking, err, guard, CmdResult};

const MAX_HEX_CHUNK: usize = 65_536;
const MAX_ARCHIVE_ENTRIES: usize = 2_000;
const MAX_ARCHIVE_ENTRY_BYTES: usize = 512 * 1024;
const MAX_XLSX_ROWS: usize = 2_000;
const MAX_XLSX_COLS: usize = 64;
const MAX_DOCX_BLOCKS: usize = 2_000;
const MAX_SQLITE_LIMIT: u32 = 200;

fn reject_remote(root: &str) -> CmdResult<()> {
    if crate::remote::is_remote(root) {
        return Err("Rich file inspection is only available for local projects".into());
    }
    Ok(())
}

// ---------- Hex / raw byte range ----------

#[derive(Serialize, Debug, PartialEq)]
pub struct ByteRange {
    pub offset: u64,
    pub total_size: u64,
    pub bytes_b64: String,
}

#[tauri::command]
pub async fn fs_read_bytes_range(
    root: String,
    path: String,
    offset: u64,
    length: Option<u32>,
) -> CmdResult<ByteRange> {
    reject_remote(&root)?;
    let full = guard(&root, &path)?;
    blocking(move || read_bytes_range_sync(&full, offset, length.unwrap_or(16_384))).await
}

fn read_bytes_range_sync(full: &Path, offset: u64, length: u32) -> CmdResult<ByteRange> {
    let mut f = File::open(full).map_err(err)?;
    let total_size = f.metadata().map_err(err)?.len();
    let cap = (length as usize).clamp(1, MAX_HEX_CHUNK);
    if offset >= total_size {
        return Ok(ByteRange { offset, total_size, bytes_b64: String::new() });
    }
    f.seek(SeekFrom::Start(offset)).map_err(err)?;
    let mut buf = vec![0u8; cap.min((total_size - offset) as usize)];
    let mut read_total = 0usize;
    while read_total < buf.len() {
        let n = f.read(&mut buf[read_total..]).map_err(err)?;
        if n == 0 {
            break;
        }
        read_total += n;
    }
    buf.truncate(read_total);
    let bytes_b64 = base64::engine::general_purpose::STANDARD.encode(&buf);
    Ok(ByteRange { offset, total_size, bytes_b64 })
}

// ---------- Archive inspection (zip / tar / tar.gz) ----------

#[derive(Serialize, Debug, PartialEq)]
pub struct ArchiveEntry {
    pub path: String,
    pub size: u64,
    pub compressed_size: Option<u64>,
    pub is_dir: bool,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct ArchiveListing {
    pub kind: String,
    pub total_entries: usize,
    pub truncated: bool,
    pub entries: Vec<ArchiveEntry>,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct ArchiveEntryContent {
    pub path: String,
    pub content: String,
    pub size: u64,
    pub truncated: bool,
    pub binary: bool,
}

#[tauri::command]
pub async fn fs_inspect_archive(root: String, path: String) -> CmdResult<ArchiveListing> {
    reject_remote(&root)?;
    let full = guard(&root, &path)?;
    blocking(move || inspect_archive_sync(&full)).await
}

#[tauri::command]
pub async fn fs_read_archive_entry(
    root: String,
    path: String,
    entry: String,
) -> CmdResult<ArchiveEntryContent> {
    reject_remote(&root)?;
    let full = guard(&root, &path)?;
    blocking(move || read_archive_entry_sync(&full, &entry)).await
}

fn archive_kind(path: &Path) -> &'static str {
    let lower = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        "tar.gz"
    } else if lower.ends_with(".tar") {
        "tar"
    } else {
        "zip"
    }
}

fn inspect_archive_sync(full: &Path) -> CmdResult<ArchiveListing> {
    let kind = archive_kind(full);
    match kind {
        "zip" => {
            let f = File::open(full).map_err(err)?;
            let mut archive = zip::ZipArchive::new(f).map_err(err)?;
            let total_entries = archive.len();
            let truncated = total_entries > MAX_ARCHIVE_ENTRIES;
            let mut entries = Vec::with_capacity(total_entries.min(MAX_ARCHIVE_ENTRIES));
            for i in 0..total_entries.min(MAX_ARCHIVE_ENTRIES) {
                let item = archive.by_index(i).map_err(err)?;
                entries.push(ArchiveEntry {
                    path: item.name().replace('\\', "/"),
                    size: item.size(),
                    compressed_size: Some(item.compressed_size()),
                    is_dir: item.is_dir(),
                });
            }
            entries.sort_by(|a, b| a.path.cmp(&b.path));
            Ok(ArchiveListing { kind: kind.into(), total_entries, truncated, entries })
        }
        "tar" | "tar.gz" => {
            let f = File::open(full).map_err(err)?;
            let reader: Box<dyn Read> = if kind == "tar.gz" {
                Box::new(GzDecoder::new(f))
            } else {
                Box::new(f)
            };
            let mut archive = tar::Archive::new(reader);
            let mut entries = Vec::new();
            let mut total_entries = 0usize;
            let mut truncated = false;
            for item in archive.entries().map_err(err)? {
                let item = item.map_err(err)?;
                total_entries += 1;
                if entries.len() < MAX_ARCHIVE_ENTRIES {
                    let p = item
                        .path()
                        .map_err(err)?
                        .to_string_lossy()
                        .replace('\\', "/");
                    let is_dir = item.header().entry_type().is_dir();
                    entries.push(ArchiveEntry {
                        path: p,
                        size: item.size(),
                        compressed_size: None,
                        is_dir,
                    });
                } else {
                    truncated = true;
                }
            }
            entries.sort_by(|a, b| a.path.cmp(&b.path));
            Ok(ArchiveListing { kind: kind.into(), total_entries, truncated, entries })
        }
        _ => Err("Unsupported archive format".into()),
    }
}

fn read_limited_entry(mut r: impl Read, path: String, size: u64) -> CmdResult<ArchiveEntryContent> {
    let mut buf = Vec::new();
    let limit = (MAX_ARCHIVE_ENTRY_BYTES + 1) as u64;
    r.by_ref().take(limit).read_to_end(&mut buf).map_err(err)?;
    let truncated = buf.len() > MAX_ARCHIVE_ENTRY_BYTES;
    if truncated {
        buf.truncate(MAX_ARCHIVE_ENTRY_BYTES);
    }
    let check_len = buf.len().min(8192);
    if buf[..check_len].contains(&0) {
        return Ok(ArchiveEntryContent {
            path,
            content: String::new(),
            size,
            truncated,
            binary: true,
        });
    }
    let content = String::from_utf8_lossy(&buf).into_owned();
    Ok(ArchiveEntryContent { path, content, size, truncated, binary: false })
}

fn read_archive_entry_sync(full: &Path, entry_path: &str) -> CmdResult<ArchiveEntryContent> {
    if entry_path.contains("..") || entry_path.starts_with('/') || entry_path.starts_with('\\') {
        return Err("Invalid archive entry path".into());
    }
    let want = entry_path.replace('\\', "/");
    let kind = archive_kind(full);
    match kind {
        "zip" => {
            let f = File::open(full).map_err(err)?;
            let mut archive = zip::ZipArchive::new(f).map_err(err)?;
            for i in 0..archive.len() {
                let item = archive.by_index(i).map_err(err)?;
                if item.name().replace('\\', "/") == want {
                    if item.is_dir() {
                        return Err("Selected archive entry is a folder".into());
                    }
                    let size = item.size();
                    return read_limited_entry(item, want, size);
                }
            }
            Err(format!("Archive entry not found: {want}"))
        }
        "tar" | "tar.gz" => {
            let f = File::open(full).map_err(err)?;
            let reader: Box<dyn Read> = if kind == "tar.gz" {
                Box::new(GzDecoder::new(f))
            } else {
                Box::new(f)
            };
            let mut archive = tar::Archive::new(reader);
            for item in archive.entries().map_err(err)? {
                let item = item.map_err(err)?;
                let p = item.path().map_err(err)?.to_string_lossy().replace('\\', "/");
                if p == want {
                    if item.header().entry_type().is_dir() {
                        return Err("Selected archive entry is a folder".into());
                    }
                    let size = item.size();
                    return read_limited_entry(item, want, size);
                }
            }
            Err(format!("Archive entry not found: {want}"))
        }
        _ => Err("Unsupported archive format".into()),
    }
}

// ---------- Excel (.xlsx) reader ----------

#[derive(Serialize, Debug, PartialEq)]
pub struct XlsxSheet {
    pub name: String,
    pub rows: Vec<Vec<String>>,
    pub total_rows: usize,
    pub truncated: bool,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct XlsxWorkbook {
    pub sheets: Vec<XlsxSheet>,
}

#[tauri::command]
pub async fn fs_read_xlsx(root: String, path: String) -> CmdResult<XlsxWorkbook> {
    reject_remote(&root)?;
    let full = guard(&root, &path)?;
    blocking(move || read_xlsx_sync(&full)).await
}

fn read_zip_text(archive: &mut zip::ZipArchive<File>, name: &str) -> Option<String> {
    let mut item = archive.by_name(name).ok()?;
    let mut s = String::new();
    item.read_to_string(&mut s).ok()?;
    Some(s)
}

fn attr_val(e: &quick_xml::events::BytesStart<'_>, key: &str) -> Option<String> {
    for a in e.attributes().flatten() {
        let k = a.key.as_ref();
        if k == key || k.ends_with(key) {
            if let Ok(v) = a.normalized_value(XmlVersion::default()) {
                return Some(v.into_owned());
            }
        }
    }
    None
}

fn parse_shared_strings(xml: &str) -> Vec<String> {
    let mut reader = Reader::from_str(xml);
    let mut out = Vec::new();
    let mut in_si = false;
    let mut in_t = false;
    let mut cur = String::new();
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                "si" => {
                    in_si = true;
                    cur.clear();
                }
                "t" if in_si => in_t = true,
                _ => {}
            },
            Ok(Event::Text(t)) if in_si && in_t => {
                cur.push_str(&t.xml_content(XmlVersion::default()));
            }
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                "t" => in_t = false,
                "si" => {
                    in_si = false;
                    out.push(std::mem::take(&mut cur));
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    out
}

fn parse_workbook_rels(xml: &str) -> HashMap<String, String> {
    let mut reader = Reader::from_str(xml);
    let mut map = HashMap::new();
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Empty(e)) | Ok(Event::Start(e)) if e.local_name().as_ref() == "Relationship" => {
                if let (Some(id), Some(target)) = (attr_val(&e, "Id"), attr_val(&e, "Target")) {
                    let clean = target.trim_start_matches('/');
                    let path = if clean.starts_with("xl/") {
                        clean.to_string()
                    } else {
                        format!("xl/{clean}")
                    };
                    map.insert(id, path);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    map
}

fn parse_workbook_sheets(xml: &str, rels: &HashMap<String, String>) -> Vec<(String, String)> {
    let mut reader = Reader::from_str(xml);
    let mut out = Vec::new();
    let mut buf = Vec::new();
    let mut idx = 1usize;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Empty(e)) | Ok(Event::Start(e)) if e.local_name().as_ref() == "sheet" => {
                let name = attr_val(&e, "name").unwrap_or_else(|| format!("Sheet{idx}"));
                let rid = attr_val(&e, ":id").or_else(|| attr_val(&e, "id"));
                let target = rid
                    .and_then(|r| rels.get(&r).cloned())
                    .unwrap_or_else(|| format!("xl/worksheets/sheet{idx}.xml"));
                out.push((name, target));
                idx += 1;
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    out
}

/// Converts Excel column letters (`A`, `Z`, `AA`) to a 0-based column index.
fn col_index_from_ref(cell_ref: &str) -> Option<usize> {
    let mut acc: usize = 0;
    let mut saw = false;
    for b in cell_ref.bytes() {
        if b.is_ascii_alphabetic() {
            saw = true;
            let val = (b.to_ascii_uppercase() - b'A') as usize + 1;
            acc = acc.checked_mul(26)?.checked_add(val)?;
        } else {
            break;
        }
    }
    saw.then(|| acc.saturating_sub(1))
}

fn parse_xlsx_sheet(xml: &str, shared: &[String], name: String) -> XlsxSheet {
    let mut reader = Reader::from_str(xml);
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut total_rows = 0usize;
    let mut truncated = false;
    let mut cur_row: Vec<String> = Vec::new();
    let mut in_row = false;
    let mut in_cell = false;
    let mut cell_type = String::new();
    let mut cell_col: Option<usize> = None;
    let mut in_val = false;
    let mut in_inline_t = false;
    let mut val_buf = String::new();
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                "row" => {
                    total_rows += 1;
                    if rows.len() < MAX_XLSX_ROWS {
                        in_row = true;
                        cur_row.clear();
                    } else {
                        in_row = false;
                        truncated = true;
                    }
                }
                "c" if in_row => {
                    in_cell = true;
                    cell_type = attr_val(&e, "t").unwrap_or_default();
                    cell_col = attr_val(&e, "r").and_then(|r| col_index_from_ref(&r));
                    val_buf.clear();
                }
                "v" if in_cell => in_val = true,
                "t" if in_cell => in_inline_t = true,
                _ => {}
            },
            Ok(Event::Empty(e)) if in_row && e.local_name().as_ref() == "c" => {
                // Empty cell — keep column spacing accurate only if later cells fill in.
            }
            Ok(Event::Text(t)) if in_cell && (in_val || in_inline_t) => {
                val_buf.push_str(&t.xml_content(XmlVersion::default()));
            }
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                "v" => in_val = false,
                "t" => in_inline_t = false,
                "c" if in_cell => {
                    in_cell = false;
                    let text = match cell_type.as_str() {
                        "s" => val_buf
                            .trim()
                            .parse::<usize>()
                            .ok()
                            .and_then(|i| shared.get(i))
                            .cloned()
                            .unwrap_or_default(),
                        "b" => {
                            if val_buf.trim() == "1" {
                                "TRUE".into()
                            } else {
                                "FALSE".into()
                            }
                        }
                        _ => std::mem::take(&mut val_buf),
                    };
                    let col = cell_col.unwrap_or(cur_row.len());
                    if col < MAX_XLSX_COLS {
                        if cur_row.len() <= col {
                            cur_row.resize(col + 1, String::new());
                        }
                        cur_row[col] = text;
                    }
                }
                "row" if in_row => {
                    in_row = false;
                    while cur_row.last().is_some_and(|s| s.is_empty()) {
                        cur_row.pop();
                    }
                    rows.push(std::mem::take(&mut cur_row));
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    // Pad rows to uniform width for clean table rendering.
    let max_cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    for r in &mut rows {
        if r.len() < max_cols {
            r.resize(max_cols, String::new());
        }
    }

    XlsxSheet { name, rows, total_rows, truncated }
}

fn read_xlsx_sync(full: &Path) -> CmdResult<XlsxWorkbook> {
    let f = File::open(full).map_err(err)?;
    let mut archive = zip::ZipArchive::new(f).map_err(err)?;
    let shared = read_zip_text(&mut archive, "xl/sharedStrings.xml")
        .map(|x| parse_shared_strings(&x))
        .unwrap_or_default();
    let rels = read_zip_text(&mut archive, "xl/_rels/workbook.xml.rels")
        .map(|x| parse_workbook_rels(&x))
        .unwrap_or_default();
    let sheet_defs = read_zip_text(&mut archive, "xl/workbook.xml")
        .map(|x| parse_workbook_sheets(&x, &rels))
        .unwrap_or_else(|| vec![("Sheet1".into(), "xl/worksheets/sheet1.xml".into())]);

    let mut sheets = Vec::new();
    for (name, target) in sheet_defs {
        if let Some(xml) = read_zip_text(&mut archive, &target) {
            sheets.push(parse_xlsx_sheet(&xml, &shared, name));
        }
    }
    if sheets.is_empty() {
        return Err("No readable worksheets found in .xlsx file".into());
    }
    Ok(XlsxWorkbook { sheets })
}

// ---------- Word (.docx) reader ----------

#[derive(Serialize, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DocxBlock {
    Heading { level: u8, text: String },
    Paragraph { text: String },
    ListItem { text: String },
    Table { rows: Vec<Vec<String>> },
}

#[derive(Serialize, Debug, PartialEq)]
pub struct DocxDocument {
    pub blocks: Vec<DocxBlock>,
    pub truncated: bool,
}

#[tauri::command]
pub async fn fs_read_docx(root: String, path: String) -> CmdResult<DocxDocument> {
    reject_remote(&root)?;
    let full = guard(&root, &path)?;
    blocking(move || read_docx_sync(&full)).await
}

fn parse_docx_xml(xml: &str) -> DocxDocument {
    let mut reader = Reader::from_str(xml);
    let mut blocks: Vec<DocxBlock> = Vec::new();
    let mut truncated = false;

    let mut in_table = false;
    let mut table_rows: Vec<Vec<String>> = Vec::new();
    let mut cur_tr: Vec<String> = Vec::new();
    let mut in_tc = false;
    let mut tc_text = String::new();

    let mut in_p = false;
    let mut p_text = String::new();
    let mut heading_level: Option<u8> = None;
    let mut is_list = false;
    let mut in_t = false;

    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match e.local_name().as_ref() {
                "tbl" if !in_table => {
                    in_table = true;
                    table_rows.clear();
                }
                "tr" if in_table => cur_tr.clear(),
                "tc" if in_table => {
                    in_tc = true;
                    tc_text.clear();
                }
                "p" => {
                    in_p = true;
                    p_text.clear();
                    heading_level = None;
                    is_list = false;
                }
                "t" if in_p => in_t = true,
                "numPr" if in_p => is_list = true,
                "pStyle" if in_p => {
                    if let Some(style) = attr_val(&e, "val") {
                        heading_level = heading_from_style(&style);
                        if style.to_lowercase().contains("list") {
                            is_list = true;
                        }
                    }
                }
                _ => {}
            },
            Ok(Event::Empty(e)) => match e.local_name().as_ref() {
                "pStyle" if in_p => {
                    if let Some(style) = attr_val(&e, "val") {
                        heading_level = heading_from_style(&style);
                        if style.to_lowercase().contains("list") {
                            is_list = true;
                        }
                    }
                }
                "numPr" if in_p => is_list = true,
                "br" | "cr" if in_p => p_text.push('\n'),
                "tab" if in_p => p_text.push('\t'),
                _ => {}
            },
            Ok(Event::Text(t)) if in_p && in_t => {
                p_text.push_str(&t.xml_content(XmlVersion::default()));
            }
            Ok(Event::End(e)) => match e.local_name().as_ref() {
                "t" => in_t = false,
                "p" if in_p => {
                    in_p = false;
                    let text = p_text.trim().to_string();
                    if in_tc {
                        if !text.is_empty() {
                            if !tc_text.is_empty() {
                                tc_text.push('\n');
                            }
                            tc_text.push_str(&text);
                        }
                    } else if !text.is_empty() {
                        if blocks.len() < MAX_DOCX_BLOCKS {
                            if let Some(level) = heading_level {
                                blocks.push(DocxBlock::Heading { level, text });
                            } else if is_list {
                                blocks.push(DocxBlock::ListItem { text });
                            } else {
                                blocks.push(DocxBlock::Paragraph { text });
                            }
                        } else {
                            truncated = true;
                        }
                    }
                }
                "tc" if in_tc => {
                    in_tc = false;
                    cur_tr.push(std::mem::take(&mut tc_text));
                }
                "tr" if in_table => {
                    if !cur_tr.is_empty() {
                        table_rows.push(std::mem::take(&mut cur_tr));
                    }
                }
                "tbl" if in_table => {
                    in_table = false;
                    if !table_rows.is_empty() {
                        if blocks.len() < MAX_DOCX_BLOCKS {
                            blocks.push(DocxBlock::Table { rows: std::mem::take(&mut table_rows) });
                        } else {
                            truncated = true;
                        }
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    DocxDocument { blocks, truncated }
}

fn heading_from_style(style: &str) -> Option<u8> {
    let lower = style.to_lowercase();
    if lower == "title" {
        return Some(1);
    }
    if lower == "subtitle" {
        return Some(2);
    }
    if let Some(rest) = lower.strip_prefix("heading") {
        let digits: String = rest.chars().filter(|c| c.is_ascii_digit()).collect();
        if let Ok(n) = digits.parse::<u8>() {
            return Some(n.clamp(1, 6));
        }
    }
    None
}

fn read_docx_sync(full: &Path) -> CmdResult<DocxDocument> {
    let f = File::open(full).map_err(err)?;
    let mut archive = zip::ZipArchive::new(f).map_err(err)?;
    let xml = read_zip_text(&mut archive, "word/document.xml")
        .ok_or_else(|| "word/document.xml not found in .docx file".to_string())?;
    Ok(parse_docx_xml(&xml))
}

// ---------- SQLite read-only inspector ----------

#[derive(Serialize, Debug, PartialEq)]
pub struct SqliteHeaderInfo {
    pub valid: bool,
    pub file_size: u64,
    pub page_size: u32,
    pub page_count: u32,
    pub encoding: String,
    pub cli_available: bool,
}

#[derive(Serialize, Debug, PartialEq)]
pub struct SqliteInspectResult {
    pub header: SqliteHeaderInfo,
    pub tables: Vec<String>,
    pub selected_table: Option<String>,
    pub columns: Vec<String>,
    pub rows: Vec<Vec<serde_json::Value>>,
    pub total_rows: Option<u64>,
    pub offset: u64,
    pub limit: u32,
    pub note: Option<String>,
}

#[tauri::command]
pub async fn fs_inspect_sqlite(
    root: String,
    path: String,
    table: Option<String>,
    offset: Option<u64>,
    limit: Option<u32>,
) -> CmdResult<SqliteInspectResult> {
    reject_remote(&root)?;
    let full = guard(&root, &path)?;
    blocking(move || {
        inspect_sqlite_sync(
            &full,
            table.as_deref(),
            offset.unwrap_or(0),
            limit.unwrap_or(100).clamp(1, MAX_SQLITE_LIMIT),
        )
    })
    .await
}

fn read_sqlite_header(full: &Path, cli_available: bool) -> CmdResult<SqliteHeaderInfo> {
    let mut f = File::open(full).map_err(err)?;
    let file_size = f.metadata().map_err(err)?.len();
    let mut hdr = [0u8; 100];
    let n = f.read(&mut hdr).map_err(err)?;
    if n < 100 || &hdr[..16] != b"SQLite format 3\0" {
        return Ok(SqliteHeaderInfo {
            valid: false,
            file_size,
            page_size: 0,
            page_count: 0,
            encoding: "unknown".into(),
            cli_available,
        });
    }
    let raw_ps = u16::from_be_bytes([hdr[16], hdr[17]]);
    let page_size = if raw_ps == 1 { 65_536 } else { raw_ps as u32 };
    let page_count = u32::from_be_bytes([hdr[28], hdr[29], hdr[30], hdr[31]]);
    let enc_code = u32::from_be_bytes([hdr[56], hdr[57], hdr[58], hdr[59]]);
    let encoding = match enc_code {
        1 => "UTF-8",
        2 => "UTF-16le",
        3 => "UTF-16be",
        _ => "unknown",
    }
    .to_string();
    Ok(SqliteHeaderInfo { valid: true, file_size, page_size, page_count, encoding, cli_available })
}

fn run_sqlite_json(cli: &Path, db_path: &Path, sql: &str) -> CmdResult<Vec<serde_json::Map<String, serde_json::Value>>> {
    let out = Command::new(cli)
        .no_window()
        .arg("-readonly")
        .arg("-json")
        .arg(db_path)
        .arg(sql)
        .output()
        .map_err(err)?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if stderr.is_empty() { "sqlite3 query failed".into() } else { stderr });
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let val: serde_json::Value = serde_json::from_str(trimmed).map_err(err)?;
    let arr = val.as_array().cloned().unwrap_or_default();
    Ok(arr.into_iter().filter_map(|v| v.as_object().cloned()).collect())
}

fn quote_sql_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn inspect_sqlite_sync(
    full: &Path,
    requested_table: Option<&str>,
    offset: u64,
    limit: u32,
) -> CmdResult<SqliteInspectResult> {
    let cli = which("sqlite3");
    let header = read_sqlite_header(full, cli.is_some())?;
    if !header.valid {
        return Ok(SqliteInspectResult {
            header,
            tables: Vec::new(),
            selected_table: None,
            columns: Vec::new(),
            rows: Vec::new(),
            total_rows: None,
            offset,
            limit,
            note: Some("File does not start with a valid SQLite 3 header.".into()),
        });
    }
    let Some(cli_path) = cli else {
        return Ok(SqliteInspectResult {
            header,
            tables: Vec::new(),
            selected_table: None,
            columns: Vec::new(),
            rows: Vec::new(),
            total_rows: None,
            offset,
            limit,
            note: Some("Install `sqlite3` on PATH to browse tables and rows; showing SQLite header metadata only.".into()),
        });
    };

    let table_rows = run_sqlite_json(
        &cli_path,
        full,
        "SELECT name FROM sqlite_master WHERE type IN ('table','view') AND name NOT LIKE 'sqlite_%' ORDER BY name;",
    )?;
    let tables: Vec<String> = table_rows
        .into_iter()
        .filter_map(|m| m.get("name").and_then(|v| v.as_str()).map(String::from))
        .collect();

    let selected = match requested_table {
        Some(req) if tables.iter().any(|t| t == req) => Some(req.to_string()),
        _ => tables.first().cloned(),
    };

    let Some(table_name) = selected else {
        return Ok(SqliteInspectResult {
            header,
            tables,
            selected_table: None,
            columns: Vec::new(),
            rows: Vec::new(),
            total_rows: Some(0),
            offset,
            limit,
            note: None,
        });
    };

    let q_ident = quote_sql_ident(&table_name);
    let count_rows = run_sqlite_json(&cli_path, full, &format!("SELECT COUNT(*) AS cnt FROM {q_ident};"))?;
    let total_rows = count_rows
        .first()
        .and_then(|m| m.get("cnt"))
        .and_then(|v| v.as_u64());

    let col_rows = run_sqlite_json(&cli_path, full, &format!("PRAGMA table_info({q_ident});"))?;
    let mut columns: Vec<String> = col_rows
        .into_iter()
        .filter_map(|m| m.get("name").and_then(|v| v.as_str()).map(String::from))
        .collect();

    let data_rows = run_sqlite_json(
        &cli_path,
        full,
        &format!("SELECT * FROM {q_ident} LIMIT {limit} OFFSET {offset};"),
    )?;
    if columns.is_empty() {
        if let Some(first) = data_rows.first() {
            columns = first.keys().cloned().collect();
        }
    }
    let rows: Vec<Vec<serde_json::Value>> = data_rows
        .into_iter()
        .map(|m| {
            columns
                .iter()
                .map(|c| m.get(c).cloned().unwrap_or(serde_json::Value::Null))
                .collect()
        })
        .collect();

    Ok(SqliteInspectResult {
        header,
        tables,
        selected_table: Some(table_name),
        columns,
        rows,
        total_rows,
        offset,
        limit,
        note: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("kelpie-rich-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn byte_range_reads_slices_and_handles_past_eof() {
        let dir = temp_dir("hex");
        let p = dir.join("sample.bin");
        std::fs::write(&p, b"\x00\x01\x02\x03HELLO\xff").unwrap();
        let r = read_bytes_range_sync(&p, 4, 5).unwrap();
        assert_eq!(r.total_size, 10);
        let decoded = base64::engine::general_purpose::STANDARD.decode(&r.bytes_b64).unwrap();
        assert_eq!(decoded, b"HELLO");
        let eof = read_bytes_range_sync(&p, 99, 16).unwrap();
        assert!(eof.bytes_b64.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn zip_archive_lists_and_reads_text_entries_safely() {
        let dir = temp_dir("zip");
        let p = dir.join("bundle.zip");
        {
            let f = File::create(&p).unwrap();
            let mut w = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            w.start_file("notes/hello.txt", opts).unwrap();
            w.write_all(b"Xin chao Kelpie").unwrap();
            w.start_file("bin/data.bin", opts).unwrap();
            w.write_all(&[0u8, 1, 2, 3]).unwrap();
            w.finish().unwrap();
        }
        let listed = inspect_archive_sync(&p).unwrap();
        assert_eq!(listed.kind, "zip");
        assert_eq!(listed.total_entries, 2);
        let entry = read_archive_entry_sync(&p, "notes/hello.txt").unwrap();
        assert_eq!(entry.content, "Xin chao Kelpie");
        assert!(!entry.binary);
        let bin = read_archive_entry_sync(&p, "bin/data.bin").unwrap();
        assert!(bin.binary);
        assert!(read_archive_entry_sync(&p, "../escape.txt").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn xlsx_reader_decodes_shared_strings_and_column_gaps() {
        let dir = temp_dir("xlsx");
        let p = dir.join("report.xlsx");
        {
            let f = File::create(&p).unwrap();
            let mut w = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            w.start_file("xl/workbook.xml", opts).unwrap();
            w.write_all(br#"<workbook><sheets><sheet name="Sales" r:id="rId1"/></sheets></workbook>"#).unwrap();
            w.start_file("xl/_rels/workbook.xml.rels", opts).unwrap();
            w.write_all(br#"<Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/></Relationships>"#).unwrap();
            w.start_file("xl/sharedStrings.xml", opts).unwrap();
            w.write_all(br#"<sst><si><t>Product</t></si><si><t>Castle</t></si></sst>"#).unwrap();
            w.start_file("xl/worksheets/sheet1.xml", opts).unwrap();
            w.write_all(br#"<worksheet><sheetData><row r="1"><c r="A1" t="s"><v>0</v></c><c r="C1" t="inlineStr"><is><t>Price</t></is></c></row><row r="2"><c r="A2" t="s"><v>1</v></c><c r="C2"><v>42</v></c></row></sheetData></worksheet>"#).unwrap();
            w.finish().unwrap();
        }
        let wb = read_xlsx_sync(&p).unwrap();
        assert_eq!(wb.sheets.len(), 1);
        assert_eq!(wb.sheets[0].name, "Sales");
        assert_eq!(wb.sheets[0].rows[0], vec!["Product", "", "Price"]);
        assert_eq!(wb.sheets[0].rows[1], vec!["Castle", "", "42"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn docx_reader_extracts_headings_paragraphs_lists_and_tables() {
        let dir = temp_dir("docx");
        let p = dir.join("brief.docx");
        {
            let f = File::create(&p).unwrap();
            let mut w = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            w.start_file("word/document.xml", opts).unwrap();
            w.write_all(br#"<w:document><w:body><w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Overview</w:t></w:r></w:p><w:p><w:r><w:t>Hello world</w:t></w:r></w:p><w:p><w:pPr><w:numPr/></w:pPr><w:r><w:t>Bullet one</w:t></w:r></w:p><w:tbl><w:tr><w:tc><w:p><w:r><w:t>Key</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>Val</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:body></w:document>"#).unwrap();
            w.finish().unwrap();
        }
        let doc = read_docx_sync(&p).unwrap();
        assert_eq!(
            doc.blocks,
            vec![
                DocxBlock::Heading { level: 1, text: "Overview".into() },
                DocxBlock::Paragraph { text: "Hello world".into() },
                DocxBlock::ListItem { text: "Bullet one".into() },
                DocxBlock::Table { rows: vec![vec!["Key".into(), "Val".into()]] },
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sqlite_header_parses_magic_page_size_and_encoding() {
        let dir = temp_dir("sqlite");
        let p = dir.join("test.sqlite");
        let mut hdr = [0u8; 100];
        hdr[..16].copy_from_slice(b"SQLite format 3\0");
        hdr[16..18].copy_from_slice(&4096u16.to_be_bytes());
        hdr[28..32].copy_from_slice(&12u32.to_be_bytes());
        hdr[56..60].copy_from_slice(&1u32.to_be_bytes());
        std::fs::write(&p, &hdr).unwrap();
        let info = read_sqlite_header(&p, false).unwrap();
        assert!(info.valid);
        assert_eq!(info.page_size, 4096);
        assert_eq!(info.page_count, 12);
        assert_eq!(info.encoding, "UTF-8");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
