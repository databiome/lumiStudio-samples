//! ISO 9660 with Joliet or Rock Ridge names for reading; with Joliet for writing.

use crate::misc::Extents;
use crate::sources::Source;
use crate::types::*;
use crate::volumes::{VolumeReader, VolumeWriter, Volumes};
use crate::text;
use chrono::{Datelike, TimeZone, Timelike, Utc};
use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const SECTOR: u64 = 2048;

fn le32(b: &[u8], i: usize) -> u64 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap()) as u64
}
fn at(r: &mut VolumeReader, sector: u64, n: usize) -> Result<Vec<u8>> {
    let mut b = vec![0; n];
    r.seek(SeekFrom::Start(sector * SECTOR))?;
    r.read_exact(&mut b)?;
    Ok(b)
}

fn time(b: &[u8]) -> Option<i64> {
    let t = Utc.with_ymd_and_hms(1900 + b[0] as i32, b[1] as u32, b[2] as u32, b[3] as u32, b[4] as u32, b[5] as u32).single()?;
    Some(t.timestamp() - b[6] as i8 as i64 * 900)
}

/// The name Rock Ridge gives, and whether it goes on elsewhere.
fn rock_name(r: &mut VolumeReader, area: &[u8]) -> Option<Vec<u8>> {
    let mut name = vec![];
    let mut found = false;
    let mut area = area.to_vec();
    for _ in 0..16 {
        let (mut i, mut more) = (0, None);
        while i + 4 <= area.len() && area[i + 2] >= 4 && i + area[i + 2] as usize <= area.len() {
            let x = &area[i..i + area[i + 2] as usize];
            match &x[..2] {
                b"NM" if x.len() >= 5 => {
                    found = true;
                    name.extend(&x[5..]);
                }
                b"CE" if x.len() >= 28 => more = Some((le32(x, 4), le32(x, 12) as usize, le32(x, 20) as usize)),
                _ => {}
            }
            i += x.len();
        }
        let Some((sector, offset, size)) = more.filter(|m| m.1 + m.2 <= 65536) else { break };
        area = at(r, sector, offset + size).ok()?.split_off(offset);
    }
    found.then_some(name)
}

pub fn open(path: &Path) -> Result<Extents> {
    let volumes = Volumes::open(path)?;
    let mut r = volumes.reader();
    let (mut primary, mut joliet) = (None, None);
    for s in 16..64 {
        let d = at(&mut r, s, SECTOR as usize)?;
        if &d[1..6] != b"CD001" {
            break;
        }
        match d[0] {
            1 if primary.is_none() => primary = Some(d),
            2 if d[88..90] == *b"%/" && b"@CE".contains(&d[90]) => joliet = Some(d),
            255 => break,
            _ => {}
        }
    }
    let primary = primary.ok_or_else(|| Error::Problem("ISO 9660 목록을 찾지 못했습니다.".into()))?;
    // "SP" in the root's own record: Rock Ridge
    let root_sector = at(&mut r, le32(&primary, 158), SECTOR as usize)?;
    let own = root_sector[0] as usize;
    let rock = own > 34 + 7 && root_sector[34..own.max(34)].windows(2).any(|w| w == b"SP");
    let (root, wide) = match (&joliet, rock) {
        (Some(j), false) => (&j[156..190], true),
        _ => (&primary[156..190], false),
    };
    let (mut items, mut places): (Vec<Item>, Vec<Vec<(Option<u64>, u64)>>) = (vec![], vec![]);
    let mut seen = HashSet::new();
    let mut below = vec![(String::new(), le32(root, 2), le32(root, 10))];
    while let Some((folder, sector, size)) = below.pop() {
        if !seen.insert(sector) || size > 256 << 20 || sector * SECTOR + size > volumes.size {
            continue;
        }
        let d = at(&mut r, sector, size as usize)?;
        let (mut i, mut goes_on) = (0usize, false);
        while i < d.len() {
            let n = d[i] as usize;
            if n == 0 {
                i = (i / SECTOR as usize + 1) * SECTOR as usize;
                continue;
            }
            if n < 34 || i + n > d.len() || 33 + d[i + 32] as usize > n {
                return Err(damaged());
            }
            let e = &d[i..i + n];
            i += n;
            let raw = &e[33..33 + e[32] as usize];
            if raw == [0] || raw == [1] {
                continue;
            }
            let (start, size, flags) = (le32(e, 2), le32(e, 10), e[25]);
            let mut name = if wide {
                String::from_utf16_lossy(&raw.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect::<Vec<_>>())
            } else {
                let area = 33 + raw.len() + (raw.len() + 1) % 2;
                match rock.then(|| rock_name(&mut r, &e[area.min(n)..])).flatten() {
                    Some(b) => String::from_utf8(b).unwrap_or_else(|e| text::decode(e.as_bytes(), 949)),
                    None => String::from_utf8_lossy(raw).into_owned(),
                }
            };
            if let Some((stem, version)) = name.rsplit_once(';') {
                if version.bytes().all(|b| b.is_ascii_digit()) {
                    name = stem.trim_end_matches('.').into();
                }
            }
            let name = name.replace(['/', '\\'], "_");
            let path = if folder.is_empty() { name } else { format!("{folder}/{name}") };
            if flags & 2 != 0 {
                let mut item = Item::new(items.len(), text::composed(&path), Kind::Folder);
                item.modified = time(&e[18..25]);
                items.push(item);
                places.push(vec![]);
                below.push((path, start, size));
                continue;
            }
            // a file over 4 GB has several records in a row
            if goes_on {
                *items.last_mut().unwrap().size.as_mut().unwrap() += size;
                places.last_mut().unwrap().push((Some(start * SECTOR), size));
            } else {
                let mut item = Item::new(items.len(), text::composed(&path), Kind::File);
                item.size = Some(size);
                item.modified = time(&e[18..25]);
                item.method = "Store".into();
                items.push(item);
                places.push(vec![(Some(start * SECTOR), size)]);
            }
            goes_on = flags & 0x80 != 0;
        }
    }
    items.iter_mut().for_each(|i| i.packed = i.size);
    Ok(Extents { name: if wide { "ISO (Joliet)" } else if rock { "ISO (Rock Ridge)" } else { "ISO" }.into(), volumes, items, places })
}

#[derive(Default)]
struct Node {
    /// in the primary tree and in Joliet's
    names: [Vec<u8>; 2],
    folder: bool,
    modified: i64,
    size: u64,
    source: Option<usize>,
    children: BTreeMap<String, usize>,
    parent: usize,
    sector: [u64; 2],
    length: [u64; 2],
}

const EXTENT: u64 = 0xFFFF_F800;

fn both16(v: u16) -> [u8; 4] {
    let (l, b) = (v.to_le_bytes(), v.to_be_bytes());
    [l[0], l[1], b[0], b[1]]
}
fn both32(v: u32) -> [u8; 8] {
    let mut r = [0; 8];
    r[..4].copy_from_slice(&v.to_le_bytes());
    r[4..].copy_from_slice(&v.to_be_bytes());
    r
}
fn record(name: &[u8], sector: u64, size: u32, unix: i64, flags: u8) -> Vec<u8> {
    let mut r = vec![0u8, 0];
    r.extend(both32(sector as u32));
    r.extend(both32(size));
    let t = Utc.timestamp_opt(unix, 0).single().filter(|t| (1900..2155).contains(&t.year())).unwrap_or_default();
    r.extend([(t.year() - 1900) as u8, t.month() as u8, t.day() as u8, t.hour() as u8, t.minute() as u8, t.second() as u8, 0]);
    r.extend([flags, 0, 0]);
    r.extend(both16(1));
    r.push(name.len() as u8);
    r.extend(name);
    if r.len() % 2 == 1 {
        r.push(0);
    }
    r[0] = r.len() as u8;
    r
}

/// An old name of capital letters, digits and '_', unlike the others in its folder.
fn plain_name(name: &str, folder: bool, taken: &mut HashSet<Vec<u8>>) -> Vec<u8> {
    let clean = |s: &str, n: usize| s.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).take(n).collect::<String>();
    let (stem, ext) = match name.rsplit_once('.') {
        Some((a, b)) if !folder && !a.is_empty() => (a, clean(b, 3)),
        _ => (name, String::new()),
    };
    for n in 0.. {
        let tail = if n == 0 { String::new() } else { format!("_{n}") };
        let s = format!("{}{tail}", clean(stem, 26 - tail.len()));
        let full = if folder { s } else { format!("{s}.{ext};1") }.into_bytes();
        if taken.insert(full.clone()) {
            return full;
        }
    }
    unreachable!()
}

/// The records of a folder; they never cross the end of a sector.
fn listing(nodes: &[Node], n: usize, tree: usize) -> Vec<u8> {
    let node = &nodes[n];
    let mut out: Vec<u8> = vec![];
    let mut put = |r: Vec<u8>| {
        let left = SECTOR as usize - out.len() % SECTOR as usize;
        if r.len() > left {
            out.resize(out.len() + left, 0);
        }
        out.extend(r);
    };
    let parent = &nodes[node.parent];
    put(record(&[0], node.sector[tree], node.length[tree] as u32, node.modified, 2));
    put(record(&[1], parent.sector[tree], parent.length[tree] as u32, parent.modified, 2));
    let mut children: Vec<&Node> = node.children.values().map(|&c| &nodes[c]).collect();
    children.sort_by(|a, b| a.names[tree].cmp(&b.names[tree]));
    for c in children {
        if c.folder {
            put(record(&c.names[tree], c.sector[tree], c.length[tree] as u32, c.modified, 2));
            continue;
        }
        let (mut left, mut sector) = (c.size, c.sector[0]);
        loop {
            let n = left.min(EXTENT);
            left -= n;
            put(record(&c.names[tree], sector, n as u32, c.modified, if left > 0 { 0x80 } else { 0 }));
            sector += n / SECTOR;
            if left == 0 {
                break;
            }
        }
    }
    out.resize(out.len().next_multiple_of(SECTOR as usize), 0);
    out
}

pub fn create(target: &Path, sources: &[Source], limit: u64, job: &Job) -> Result<Vec<PathBuf>> {
    let now = Utc::now().timestamp();
    let mut nodes = vec![Node { folder: true, modified: now, ..Default::default() }];
    for (k, s) in sources.iter().enumerate() {
        if s.kind == Kind::Link {
            job.problem(format!("{}: ISO에는 링크를 담지 않습니다.", s.path));
            continue;
        }
        if s.kind == Kind::File {
            if let Err(e) = File::open(&s.full) {
                job.item_failed(&s.path, e.into())?;
                continue;
            }
        }
        let mut n = 0;
        let parts: Vec<&str> = s.path.split('/').collect();
        for (i, part) in parts.iter().enumerate() {
            let last = i + 1 == parts.len();
            n = match nodes[n].children.get(*part) {
                Some(&c) => c,
                None => {
                    let c = nodes.len();
                    nodes.push(Node { folder: !last || s.kind == Kind::Folder, modified: now, parent: n, ..Default::default() });
                    nodes[n].children.insert(part.to_string(), c);
                    c
                }
            };
            if last {
                nodes[n].modified = s.modified;
                nodes[n].size = s.size;
                nodes[n].source = (s.kind == Kind::File).then_some(k);
            }
        }
    }
    for n in 0..nodes.len() {
        let mut taken = HashSet::new();
        for (name, c) in nodes[n].children.clone() {
            let folder = nodes[c].folder;
            let mut wide: Vec<u16> = name.chars().map(|c| if c < ' ' || "*/:;?\\".contains(c) { '_' } else { c }).collect::<String>().encode_utf16().collect();
            if wide.len() > 103 {
                return problem(format!("ISO에 담기에는 이름이 너무 깁니다 (103자까지): {name}"));
            }
            if !folder {
                wide.extend(";1".encode_utf16());
            }
            nodes[c].names = [plain_name(&name, folder, &mut taken), wide.iter().flat_map(|u| u.to_be_bytes()).collect()];
        }
    }
    // folders by level: path tables want parents before their children
    let mut folders = vec![0];
    let mut i = 0;
    while i < folders.len() {
        folders.extend(nodes[folders[i]].children.values().filter(|&&c| nodes[c].folder));
        i += 1;
    }
    let number: BTreeMap<usize, u16> = folders.iter().enumerate().map(|(i, &f)| (f, i as u16 + 1)).collect();
    if folders.len() > 65535 {
        return problem("ISO에 담기에는 폴더가 너무 많습니다.");
    }
    let table = |nodes: &[Node], tree: usize, big: bool| {
        let mut t = vec![];
        for &f in &folders {
            let name: &[u8] = if f == 0 { &[0] } else { &nodes[f].names[tree] };
            t.extend([name.len() as u8, 0]);
            let (s, p) = (nodes[f].sector[tree] as u32, number[&nodes[f].parent]);
            t.extend(if big { s.to_be_bytes() } else { s.to_le_bytes() });
            t.extend(if big { p.to_be_bytes() } else { p.to_le_bytes() });
            t.extend(name);
            if name.len() % 2 == 1 {
                t.push(0);
            }
        }
        t
    };
    let mut next = 19;
    let mut tables = [[0u64; 2]; 2];
    let mut table_size = [0u64; 2];
    for tree in 0..2 {
        table_size[tree] = table(&nodes, tree, false).len() as u64;
        for t in &mut tables[tree] {
            *t = next;
            next += table_size[tree].div_ceil(SECTOR);
        }
    }
    for tree in 0..2 {
        for &f in &folders {
            nodes[f].length[tree] = listing(&nodes, f, tree).len() as u64;
            nodes[f].sector[tree] = next;
            next += nodes[f].length[tree] / SECTOR;
        }
    }
    let files: Vec<usize> = (0..nodes.len()).filter(|&n| nodes[n].source.is_some()).collect();
    for &f in &files {
        nodes[f].sector[0] = next;
        next += nodes[f].size.div_ceil(SECTOR);
    }
    job.start(files.iter().map(|&f| nodes[f].size).sum());

    let mut out = VolumeWriter::create(target, limit)?;
    out.put(&[0; 16 * SECTOR as usize])?;
    let label: String = target.file_stem().map_or("BIOZIP".into(), |s| s.to_string_lossy().into_owned());
    for tree in 0..2 {
        let wide = |s: &str, n: usize| -> Vec<u8> {
            if tree == 1 {
                let mut b: Vec<u8> = s.encode_utf16().take(n / 2).flat_map(|u| u.to_be_bytes()).collect();
                while b.len() < n {
                    b.extend(if b.len() + 1 < n { &[0, 32][..] } else { &[0][..] });
                }
                b
            } else {
                let mut b: Vec<u8> = s.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() as u8 } else { b'_' }).take(n).collect();
                b.resize(n, b' ');
                b
            }
        };
        let mut d = vec![1 + tree as u8];
        d.extend(b"CD001\x01\0");
        d.extend(wide("", 32));
        d.extend(wide(&label, 32));
        d.extend([0; 8]);
        d.extend(both32(next as u32));
        d.extend(if tree == 1 { *b"%/E" } else { [0; 3] });
        d.extend([0; 29]);
        d.extend(both16(1));
        d.extend(both16(1));
        d.extend(both16(SECTOR as u16));
        d.extend(both32(table_size[tree] as u32));
        d.extend((tables[tree][0] as u32).to_le_bytes());
        d.extend([0; 4]);
        d.extend((tables[tree][1] as u32).to_be_bytes());
        d.extend([0; 4]);
        d.extend(record(&[0], nodes[0].sector[tree], nodes[0].length[tree] as u32, now, 2));
        d.extend(wide("", 128 * 4));
        d.extend(wide("", 37 * 3));
        let stamp = Utc.timestamp_opt(now, 0).unwrap().format("%Y%m%d%H%M%S00").to_string();
        for _ in 0..2 {
            d.extend(stamp.bytes());
            d.push(0);
        }
        for _ in 0..2 {
            d.extend([b'0'; 16]);
            d.push(0);
        }
        d.extend([1, 0]);
        d.resize(SECTOR as usize, 0);
        out.put(&d)?;
    }
    let mut end = b"\xffCD001\x01".to_vec();
    end.resize(SECTOR as usize, 0);
    out.put(&end)?;
    let padded = |mut b: Vec<u8>| {
        b.resize(b.len().next_multiple_of(SECTOR as usize), 0);
        b
    };
    for tree in 0..2 {
        out.put(&padded(table(&nodes, tree, false)))?;
        out.put(&padded(table(&nodes, tree, true)))?;
    }
    for tree in 0..2 {
        for &f in &folders {
            out.put(&listing(&nodes, f, tree))?;
        }
    }
    for f in files {
        let s = &sources[nodes[f].source.unwrap()];
        job.set_current(&s.path);
        // the place of all others hangs on this size
        let n = pump(&mut File::open(&s.full)?.take(s.size), &mut out, job, &mut crc32fast::Hasher::new())?;
        if n != s.size {
            return problem(format!("{}: 읽는 동안 파일이 바뀌었습니다.", s.path));
        }
        out.put(&vec![0; (s.size.next_multiple_of(SECTOR) - s.size) as usize])?;
    }
    out.finish()
}
