//! Names: old code pages, letters macOS took apart, paths that must stay inside their folder, times.

use chrono::{Datelike, Local, LocalResult, TimeZone, Timelike};
use encoding_rs::Encoding;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use unicode_normalization::{is_nfc, UnicodeNormalization};

const CP437: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";

/// The pages offered to the user.
pub const PAGES: [(u32, &str); 9] = [
    (0, "자동"),
    (949, "한국어"),
    (65001, "유니코드 (UTF-8)"),
    (932, "일본어"),
    (936, "중국어 간체"),
    (950, "중국어 번체"),
    (1251, "키릴 문자"),
    (1252, "서유럽"),
    (437, "DOS (영어)"),
];

fn encoding(page: u32) -> Option<&'static Encoding> {
    Some(match page {
        949 => encoding_rs::EUC_KR,
        65001 => encoding_rs::UTF_8,
        932 => encoding_rs::SHIFT_JIS,
        936 => encoding_rs::GBK,
        950 => encoding_rs::BIG5,
        1251 => encoding_rs::WINDOWS_1251,
        1252 => encoding_rs::WINDOWS_1252,
        _ => return None,
    })
}

pub fn decode(bytes: &[u8], page: u32) -> String {
    match encoding(page) {
        Some(e) => e.decode_without_bom_handling(bytes).0.into_owned(),
        None => {
            let table: Vec<char> = CP437.chars().collect();
            bytes.iter().map(|&b| if b < 128 { b as char } else { table[b as usize - 128] }).collect()
        }
    }
}

/// The code page old programs use on this computer.
pub fn system_page() -> u32 {
    #[cfg(windows)]
    {
        extern "system" {
            fn GetACP() -> u32;
        }
        unsafe { GetACP() }
    }
    #[cfg(not(windows))]
    65001
}

/// None: the page has no such letters
pub fn encode(text: &str, page: u32) -> Option<Vec<u8>> {
    let (bytes, _, failed) = encoding(page)?.encode(text);
    (!failed).then(|| bytes.into_owned())
}

/// The page of names that do not say theirs: the first that can read all of them.
pub fn guess_page<'a>(names: impl Iterator<Item = &'a [u8]> + Clone) -> u32 {
    if names.clone().all(|n| n.is_ascii()) {
        return 0;
    }
    [65001, 949, 932, 936]
        .into_iter()
        .find(|&p| {
            let e = encoding(p).unwrap();
            names.clone().all(|n| e.decode_without_bom_handling_and_without_replacement(n).is_some())
        })
        .unwrap_or(437)
}

/// 'ㅎㅏㄴ' as macOS stores it becomes '한'. What would turn into another character stays: compatibility hanja
/// and symbols.
pub fn composed(name: &str) -> String {
    if is_nfc(name) {
        return name.into();
    }
    let kept = |c: char| ('\u{2000}'..='\u{2fff}').contains(&c) || ('\u{f900}'..='\u{faff}').contains(&c);
    let mut result = String::new();
    let mut run = String::new();
    for c in name.chars() {
        if kept(c) {
            result.extend(run.nfc());
            run.clear();
            result.push(c);
        } else {
            run.push(c);
        }
    }
    result.extend(run.nfc());
    result
}

/// '\' to '/', no './' in front, no '/' at either end.
pub fn item_path(given: &str) -> String {
    let p = given.replace('\\', "/");
    let mut s = p.as_str();
    while let Some(rest) = s.strip_prefix("./").or_else(|| s.strip_prefix('/')) {
        s = rest;
    }
    composed(s.trim_end_matches('/'))
}

/// Windows' rules on every system: for tests.
pub static WINDOWS_NAMES: AtomicBool = AtomicBool::new(cfg!(windows));

/// One part of a path as the disk can store it; empty for what leads out of the folder.
pub fn safe_name(name: &str) -> String {
    let strict = WINDOWS_NAMES.load(Relaxed);
    let mut s: String = name
        .chars()
        .map(|c| if c < ' ' || c == '/' || c == '\\' || (strict && "<>:\"|?*".contains(c)) { '_' } else { c })
        .collect();
    if s.chars().all(|c| c == '.' || c == ' ') {
        return String::new();
    }
    if strict {
        s.truncate(s.trim_end_matches(['.', ' ']).len());
        let stem = s.split('.').next().unwrap().trim_end().to_ascii_uppercase();
        let port = (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && (b'1'..=b'9').contains(&stem.as_bytes()[3]);
        if port || ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) {
            s.insert(0, '_');
        }
    }
    s
}

/// Never leaves the folder it is joined to.
pub fn safe_path(path: &str) -> std::path::PathBuf {
    path.split(['/', '\\']).map(safe_name).filter(|p| !p.is_empty()).collect()
}

pub fn from_dos(date: u16, time: u16) -> Option<i64> {
    if date == 0 {
        return None;
    }
    local(
        1980 + (date >> 9) as i32,
        (date >> 5 & 15) as u32,
        (date & 31) as u32,
        (time >> 11) as u32,
        (time >> 5 & 63) as u32,
        ((time & 31) * 2) as u32,
    )
}

pub fn local(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> Option<i64> {
    match Local.with_ymd_and_hms(y, mo, d, h, mi, s.min(59)) {
        LocalResult::Single(t) | LocalResult::Ambiguous(t, _) => Some(t.timestamp()),
        LocalResult::None => None,
    }
}

/// (date, time)
pub fn to_dos(unix: i64) -> (u16, u16) {
    let Some(t) = Local.timestamp_opt(unix, 0).single() else { return (0x21, 0) };
    if !(1980..=2107).contains(&t.year()) {
        return (0x21, 0);
    }
    (
        ((t.year() - 1980) as u16) << 9 | (t.month() as u16) << 5 | t.day() as u16,
        (t.hour() as u16) << 11 | (t.minute() as u16) << 5 | t.second() as u16 / 2,
    )
}

pub fn time_text(unix: Option<i64>) -> String {
    unix.and_then(|u| Local.timestamp_opt(u, 0).single())
        .map_or(String::new(), |t| t.format("%Y-%m-%d %H:%M:%S").to_string())
}

/// 100 ns since 1601 to seconds since 1970
pub fn from_filetime(t: u64) -> Option<i64> {
    (t != 0).then(|| (t / 10_000_000) as i64 - 11_644_473_600)
}

/// '*' and '?' without case.
pub fn matches_mask(name: &str, mask: &str) -> bool {
    let n: Vec<char> = name.to_lowercase().chars().collect();
    let m: Vec<char> = mask.to_lowercase().chars().collect();
    let (mut i, mut j, mut star, mut mark) = (0, 0, usize::MAX, 0);
    while i < n.len() {
        if j < m.len() && (m[j] == '?' || m[j] == n[i]) && m[j] != '*' {
            i += 1;
            j += 1;
        } else if j < m.len() && m[j] == '*' {
            star = j;
            mark = i;
            j += 1;
        } else if star != usize::MAX {
            j = star + 1;
            mark += 1;
            i = mark;
        } else {
            return false;
        }
    }
    m[j..].iter().all(|&c| c == '*')
}

/// Programs under names mail services let through, and back.
const MAIL: [(&str, &str); 14] = [
    ("exe", "ex_"), ("dll", "dl_"), ("bat", "ba_"), ("cmd", "cm_"), ("com", "co_"), ("msi", "ms_"), ("scr", "sc_"),
    ("js", "j_"), ("vbs", "vb_"), ("ps1", "ps_"), ("jar", "ja_"), ("lnk", "ln_"), ("reg", "re_"), ("hta", "ht_"),
];
pub fn mail_name(path: &str, back: bool) -> String {
    let Some((stem, extension)) = path.rsplit_once('.') else { return path.into() };
    let lower = extension.to_ascii_lowercase();
    for (real, mail) in MAIL {
        let (from, to) = if back { (mail, real) } else { (real, mail) };
        if lower == from {
            return format!("{stem}.{to}");
        }
    }
    path.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names() {
        assert_eq!(composed("\u{1112}\u{116a}\u{110b}\u{1174}.txt"), "화의.txt");
        assert_eq!(composed("\u{f900}.txt"), "\u{f900}.txt");
        assert_eq!(safe_path("../../a/./b"), std::path::PathBuf::from("a/b"));
        assert!(matches_mask("Thumbs.db", "thumbs.*") && !matches_mask("a.txt", "*.tm?"));
        assert_eq!(mail_name("a/설치.exe", false), "a/설치.ex_");
        assert_eq!(guess_page([&[0xb0u8, 0xa1][..]].into_iter()), 949);
    }
    #[test]
    fn dos_times() {
        let (d, t) = to_dos(1_700_000_000);
        assert_eq!(from_dos(d, t), Some(1_700_000_000));
    }
}
