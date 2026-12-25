//! What the start of a file in an archive looks like, without unpacking more than is shown.

use base64::Engine;
use calamine::Reader;
use serde_json::{json, Value};
use std::io::Cursor;
use std::sync::{Arc, Mutex};
use biozip_core::*;

const TEXT: usize = 256 << 10;
const WHOLE: usize = 64 << 20;
const ROWS: usize = 1000;

fn picture(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "avif" => "image/avif",
        // in an <img> it runs nothing
        "svg" => "image/svg+xml",
        _ => return None,
    })
}

/// (data, whether that is all)
fn read(a: &dyn Archive, i: usize, password: Option<&str>, limit: usize, job: &Job) -> Result<(Vec<u8>, bool)> {
    let data = Arc::new(Mutex::new(vec![]));
    let done = a.extract(&[i], password, &MemorySink { limit, data: data.clone() }, job);
    let data = std::mem::take(&mut *data.lock().unwrap());
    match done {
        Ok(()) => Ok((data, true)),
        // the sink stops the work when it has enough
        Err(Error::Cancelled) if !job.is_cancelled() && data.len() >= limit => Ok((data, false)),
        Err(e) => Err(e),
    }
}

fn as_text(data: &[u8], whole: bool) -> Option<String> {
    let wide = |b: &[u8], big: bool| String::from_utf16_lossy(&b.chunks_exact(2).map(|c| if big { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) }).collect::<Vec<_>>());
    match data {
        [0xff, 0xfe, rest @ ..] => return Some(wide(rest, false)),
        [0xfe, 0xff, rest @ ..] => return Some(wide(rest, true)),
        _ => {}
    }
    let data = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
    if data.contains(&0) {
        return None;
    }
    match std::str::from_utf8(data) {
        Ok(s) => return Some(s.into()),
        // cut in the middle of a letter
        Err(e) if !whole && data.len() - e.valid_up_to() < 4 => return Some(String::from_utf8_lossy(&data[..e.valid_up_to()]).into()),
        _ => {}
    }
    // a last byte that is half a letter does not count against the page
    let checked = if whole { data } else { &data[..data.len() - 1] };
    [checked, data].iter().any(|d| text::guess_page([*d].into_iter()) == 949).then(|| text::decode(data, 949))
}

pub fn of(a: &dyn Archive, i: usize, password: Option<&str>, large: bool, job: &Job) -> Result<Value> {
    let item = a.items().get(i).ok_or(Error::Problem("없는 항목입니다.".into()))?;
    if item.encrypted && password.is_none() {
        return Ok(json!({ "kind": "locked" }));
    }
    let ext = item.name().rsplit_once('.').map_or(String::new(), |e| e.1.to_lowercase());
    let size = item.size.unwrap_or(0) as usize;
    if let Some(mime) = picture(&ext).filter(|_| size <= WHOLE) {
        let (data, _) = read(a, i, password, WHOLE, job)?;
        return Ok(json!({ "kind": "image", "data": format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(data)) }));
    }
    if ["xlsx", "xlsm", "xls", "ods"].contains(&ext.as_str()) && size <= WHOLE {
        let (data, _) = read(a, i, password, WHOLE, job)?;
        if let Ok(mut book) = calamine::open_workbook_auto_from_rs(Cursor::new(data)) {
            if let Some(Ok(sheet)) = book.worksheet_range_at(0) {
                let rows: Vec<Vec<String>> = sheet.rows().take(ROWS).map(|r| r.iter().take(100).map(|c| c.to_string()).collect()).collect();
                return Ok(json!({ "kind": "table", "rows": rows, "more": sheet.height() > ROWS }));
            }
        }
        return Ok(json!({ "kind": "none", "text": "표를 읽지 못했습니다." }));
    }
    if is_archive_name(std::path::Path::new(item.name())) && size <= WHOLE {
        let (data, _) = read(a, i, password, WHOLE, job)?;
        let folder = tempfile::tempdir().map_err(volumes::disk_error)?;
        let path = folder.path().join(text::safe_name(item.name()));
        std::fs::write(&path, data).map_err(volumes::disk_error)?;
        return Ok(match open(&path, None, 0, job) {
            Ok(inner) => json!({ "kind": "list", "format": inner.format(), "count": inner.items().len(),
                "items": inner.items().iter().take(ROWS).map(|i| json!([i.path, i.kind as u8, i.size])).collect::<Vec<_>>() }),
            Err(Error::Password(_)) => json!({ "kind": "none", "text": "파일 목록까지 암호가 걸린 압축 파일입니다." }),
            Err(e) => json!({ "kind": "none", "text": e.to_string() }),
        });
    }
    let (data, whole) = read(a, i, password, if large { TEXT * 4 } else { TEXT }, job)?;
    if data.is_empty() {
        return Ok(json!({ "kind": "none", "text": "빈 파일입니다." }));
    }
    if let Some(s) = as_text(&data, whole) {
        return Ok(json!({ "kind": if ["csv", "tsv"].contains(&ext.as_str()) { "csv" } else { "text" }, "text": s, "more": !whole, "tab": ext == "tsv" }));
    }
    let lines: Vec<String> = data[..data.len().min(if large { 16384 } else { 2048 })]
        .chunks(16)
        .enumerate()
        .map(|(n, c)| {
            let hex: String = c.iter().map(|b| format!("{b:02X} ")).collect();
            let letters: String = c.iter().map(|&b| if (32..127).contains(&b) { b as char } else { '.' }).collect();
            format!("{:06X}  {hex:48} {letters}", n * 16)
        })
        .collect();
    Ok(json!({ "kind": "hex", "text": lines.join("\n"), "more": data.len() > 2048 || !whole }))
}
