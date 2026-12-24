//! UDF, the file system of DVDs, Blu-ray discs and Windows' installation images, for reading: revisions 1.02 to 2.60.
//! Carried over from LumiZip.Udf.pas (MIT, Copyright (c) 2026 Youngje Ahn), after ECMA-167 and OSTA's specification.
//! The way to a file: an anchor leads to the descriptors of the volume, these to the file set, this to the root folder;
//! a folder is a file that lists names and where their entries are.

use crate::misc::Extents;
use crate::types::*;
use crate::volumes::{VolumeReader, Volumes};
use crate::text;
use chrono::{TimeZone, Utc};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const SECTOR: u64 = 2048;
const FOLDER_MAX: u64 = 1 << 30;

type Pieces = Vec<(Option<u64>, u64)>;

fn broken() -> Error {
    Error::Problem("UDF 구조가 손상되었습니다.".into())
}
fn b(d: &[u8], i: usize) -> Result<u8> {
    d.get(i).copied().ok_or_else(broken)
}
fn w(d: &[u8], i: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(d.get(i..i + 2).ok_or_else(broken)?.try_into().unwrap()))
}
fn l(d: &[u8], i: usize) -> Result<u64> {
    Ok(u32::from_le_bytes(d.get(i..i + 4).ok_or_else(broken)?.try_into().unwrap()) as u64)
}

/// Every descriptor begins with a tag of 16 bytes, which has a checksum of its own.
fn tag(d: &[u8], i: usize) -> Option<u16> {
    let t = d.get(i..i + 16)?;
    let sum = t.iter().enumerate().filter(|(k, _)| *k != 4).fold(0u8, |s, (_, b)| s.wrapping_add(*b));
    (sum == t[4]).then(|| u16::from_le_bytes([t[0], t[1]]))
}

fn name(d: &[u8]) -> Result<String> {
    let s: String = match d.first() {
        Some(8) => d[1..].iter().map(|&b| b as char).collect(),
        Some(16) => String::from_utf16_lossy(&d[1..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect::<Vec<_>>()),
        _ => return Err(broken()),
    };
    // one name, never a path
    let s = s.replace(['/', '\\'], "_");
    Ok(if s == "." || s == ".." { s.replace('.', "_") } else { s })
}

fn time(d: &[u8], i: usize) -> Result<Option<i64>> {
    let head = w(d, i)?;
    let year = w(d, i + 2)? as i16 as i32;
    l(d, i + 6)?;
    let t = &d[i..];
    // minutes east of Greenwich, 12 bits with a sign; -2047: not told
    let offset = ((head << 4) as i16 >> 4) as i64;
    if head >> 12 == 1 && offset.abs() <= 24 * 60 {
        let u = Utc.with_ymd_and_hms(year, t[4] as u32, t[5] as u32, t[6] as u32, t[7] as u32, t[8].min(59) as u32).single();
        return Ok(u.map(|u| u.timestamp() - offset * 60));
    }
    Ok(text::local(year, t[4] as u32, t[5] as u32, t[6] as u32, t[7] as u32, t[8] as u32))
}

struct Entry {
    kind: u8,
    size: u64,
    modified: Option<i64>,
    pieces: Pieces,
}

struct Partition {
    start: u64,
    /// from revision 2.50 on: names and entries are in a file of their own, the addresses are those in the file
    file: Option<Pieces>,
}

struct Disc {
    r: VolumeReader,
    size: u64,
    partitions: Vec<Partition>,
}

pub fn recognize(v: &Volumes) -> bool {
    let mut r = v.reader();
    for s in 16..80 {
        let mut mark = [0u8; 5];
        if r.seek(SeekFrom::Start(s * SECTOR + 1)).is_err() || r.read_exact(&mut mark).is_err() {
            return false;
        }
        match &mark {
            b"NSR02" | b"NSR03" => return true,
            b"CD001" | b"BEA01" | b"BOOT2" | b"CDW02" => {}
            _ => return false,
        }
    }
    false
}

impl Disc {
    fn read(&mut self, at: u64, n: u64) -> Result<Vec<u8>> {
        if at.checked_add(n).is_none_or(|e| e > self.size) {
            return problem("파일이 잘렸습니다. 뒷부분이 없습니다.");
        }
        let mut d = vec![0; n as usize];
        self.r.seek(SeekFrom::Start(at))?;
        self.r.read_exact(&mut d)?;
        Ok(d)
    }
    fn descriptor(&mut self, at: u64) -> Option<Vec<u8>> {
        self.read(at, SECTOR).ok().filter(|d| tag(d, 0).is_some())
    }
    fn range(&self, partition: u16, block: u64, mut size: u64) -> Result<Pieces> {
        let p = self.partitions.get(partition as usize).ok_or_else(broken)?;
        let mut offset = block * SECTOR;
        let Some(file) = &p.file else { return Ok(vec![(Some(p.start + offset), size)]) };
        let mut found = vec![];
        for &(at, n) in file {
            if size == 0 {
                break;
            }
            if offset >= n {
                offset -= n;
                continue;
            }
            let take = size.min(n - offset);
            found.push((at.map(|a| a + offset), take));
            size -= take;
            offset = 0;
        }
        if size > 0 { Err(broken()) } else { Ok(found) }
    }
    fn place(&self, partition: u16, block: u64) -> Result<u64> {
        self.range(partition, block, SECTOR)?.first().and_then(|p| p.0).ok_or_else(broken)
    }

    fn entry(&mut self, mut partition: u16, block: u64) -> Result<Entry> {
        let mut at = self.place(partition, block)?;
        let mut d = self.descriptor(at).ok_or_else(broken)?;
        let mut hops = 0;
        while tag(&d, 0) == Some(248) {
            hops += 1;
            if hops > 100 {
                return Err(broken());
            }
            partition = w(&d, 44)?;
            at = self.place(partition, l(&d, 40)?)?;
            d = self.descriptor(at).ok_or_else(broken)?;
        }
        let long = match tag(&d, 0) {
            Some(261) => false,
            Some(266) => true,
            _ => return Err(broken()),
        };
        let size = l(&d, 56)? | l(&d, 60)? << 32;
        let mut e = Entry { kind: d[27], size, modified: time(&d, if long { 92 } else { 84 })?, pieces: vec![] };
        let head = if long { 216 } else { 176 };
        let (skipped, listed) = (l(&d, head - 8)?, l(&d, head - 4)?);
        if head as u64 + skipped + listed > d.len() as u64 {
            return Err(broken());
        }
        let mut start = head + skipped as usize;
        let mut stop = start + listed as usize;
        let style = w(&d, 34)? & 7;
        if style == 3 {
            // so small that it is in the entry itself
            if size > listed {
                return Err(broken());
            }
            e.pieces.push((Some(at + start as u64), size));
            return Ok(e);
        }
        if style > 1 {
            return Err(broken());
        }
        let step = if style == 0 { 8 } else { 16 };
        let (mut left, mut lists) = (size, 0);
        while left > 0 && start + step <= stop {
            let told = l(&d, start)?;
            let (kind, n) = (told >> 30, told & 0x3fff_ffff);
            let block = l(&d, start + 4)?;
            let part = if style == 0 { partition } else { w(&d, start + 8)? };
            start += step;
            if n == 0 {
                break;
            }
            if kind == 3 {
                // the list goes on elsewhere
                lists += 1;
                let next = self.place(part, block)?;
                d = self.descriptor(next).filter(|d| tag(d, 0) == Some(258) && lists <= 1 << 16).ok_or_else(broken)?;
                start = 24;
                stop = (24 + l(&d, 20)? as usize).min(d.len());
                continue;
            }
            let n = n.min(left);
            left -= n;
            if kind == 0 { e.pieces.extend(self.range(part, block, n)?) } else { e.pieces.push((None, n)) }
        }
        if left > 0 { Err(broken()) } else { Ok(e) }
    }

    fn whole(&mut self, pieces: &Pieces, size: u64) -> Result<Vec<u8>> {
        if size > FOLDER_MAX || size > self.size {
            return Err(broken());
        }
        let mut d = vec![];
        for &(at, n) in pieces {
            match at {
                Some(at) => d.extend(self.read(at, n)?),
                None => d.resize(d.len() + n as usize, 0),
            }
        }
        Ok(d)
    }

    /// Of descriptors that are there more than once the one with the highest number counts.
    fn sequence(&mut self, start: u64, size: u64, volume: &mut Option<Vec<u8>>, partitions: &mut BTreeMap<u16, Vec<u8>>) -> Result<()> {
        let (mut sector, mut stop) = (start, start + size / SECTOR);
        for _ in 0..4096 {
            if sector >= stop {
                break;
            }
            let Some(d) = self.descriptor(sector * SECTOR) else { break };
            sector += 1;
            match tag(&d, 0) {
                Some(8) => break,
                Some(3) => {
                    sector = l(&d, 24)?;
                    stop = sector + l(&d, 20)? / SECTOR;
                }
                Some(6) if volume.as_ref().is_none_or(|v| l(&d, 16).ok() >= l(v, 16).ok()) => *volume = Some(d),
                Some(5) => {
                    let n = w(&d, 22)?;
                    if partitions.get(&n).is_none_or(|p| l(&d, 16).ok() >= l(p, 16).ok()) {
                        partitions.insert(n, d);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn read_partitions(&mut self, v: &[u8], known: &BTreeMap<u16, Vec<u8>>) -> Result<()> {
        let count = l(v, 268)?;
        if !(1..=64).contains(&count) {
            return Err(broken());
        }
        let (mut maps, mut at) = (vec![], 440);
        for _ in 0..count {
            maps.push(at);
            let n = w(v, at + if b(v, at)? == 2 { 38 } else { 4 })?;
            let start = l(known.get(&n).ok_or_else(broken)?, 188)? * SECTOR;
            self.partitions.push(Partition { start, file: None });
            match b(v, at + 1)? {
                0 => return Err(broken()),
                n => at += n as usize,
            }
        }
        // those that are in a file of another one need that one first
        for (i, &at) in maps.iter().enumerate() {
            if v[at] != 2 {
                continue;
            }
            l(v, at + 60)?;
            let id: String = v[at + 5..at + 28].iter().filter(|b| **b != 0).map(|&b| b as char).collect();
            if id != "*UDF Metadata Partition" {
                // written in packets, with a table of blocks that are elsewhere
                return problem("CD-R, CD-RW에 여러 번 나누어 기록한 UDF는 지원하지 않습니다.");
            }
            let base = maps.iter().rposition(|&o| v[o] == 1 && w(v, o + 4).ok() == w(v, at + 38).ok()).ok_or_else(broken)? as u16;
            let table = match self.entry(base, l(v, at + 40)?) {
                Ok(t) => t,
                // there is a second one for this
                Err(_) => self.entry(base, l(v, at + 44)?)?,
            };
            self.partitions[i].file = Some(table.pieces);
        }
        Ok(())
    }
}

pub fn open(path: &Path, job: &Job) -> Result<Extents> {
    let volumes = Volumes::open(path)?;
    let mut disc = Disc { r: volumes.reader(), size: volumes.size, partitions: vec![] };
    let sectors = volumes.size / SECTOR;
    let anchor = [256, sectors.saturating_sub(1), sectors.saturating_sub(257)]
        .into_iter()
        .find_map(|s| disc.descriptor(s * SECTOR).filter(|d| tag(d, 0) == Some(2)))
        .ok_or_else(broken)?;
    let (mut volume, mut partitions) = (None, BTreeMap::new());
    disc.sequence(l(&anchor, 20)?, l(&anchor, 16)?, &mut volume, &mut partitions)?;
    if volume.is_none() || partitions.is_empty() {
        disc.sequence(l(&anchor, 28)?, l(&anchor, 24)?, &mut volume, &mut partitions)?;
    }
    let volume = volume.ok_or_else(broken)?;
    if l(&volume, 212)? != SECTOR {
        return problem("지원하지 않는 UDF 블록 크기입니다.");
    }
    let revision = w(&volume, 240)?;
    disc.read_partitions(&volume, &partitions)?;
    let set = disc.place(w(&volume, 256)?, l(&volume, 252)?)?;
    let set = disc.descriptor(set).filter(|d| tag(d, 0) == Some(256)).ok_or_else(broken)?;
    let (block, partition) = (l(&set, 404)?, w(&set, 408)?);
    let root = disc.entry(partition, block)?;

    let (mut items, mut places) = (vec![], vec![]);
    let mut seen = HashSet::from([(partition, block)]);
    let mut below = VecDeque::from([(String::new(), root.pieces, root.size)]);
    while let Some((folder, pieces, size)) = below.pop_front() {
        let mut read = || -> Result<()> {
            let d = disc.whole(&pieces, size)?;
            let mut at = 0;
            while at + 38 <= d.len() {
                job.check()?;
                if tag(&d, at) != Some(257) {
                    return Err(broken());
                }
                let (flags, n) = (d[at + 18], d[at + 19] as usize);
                let (block, partition) = (l(&d, at + 24)?, w(&d, at + 28)?);
                let start = at + 38 + w(&d, at + 36)? as usize;
                // the next begins at a multiple of 4
                at = (start + n + 3) & !3;
                if flags & 12 != 0 {
                    continue; // deleted, or the folder above
                }
                let name = name(d.get(start..start + n).ok_or_else(broken)?)?;
                let path = if folder.is_empty() { name } else { format!("{folder}/{name}") };
                let e = match disc.entry(partition, block) {
                    Ok(e) => e,
                    Err(e) => {
                        job.item_failed(&path, e)?;
                        continue;
                    }
                };
                let kind = match e.kind {
                    _ if e.kind == 4 || flags & 2 != 0 => Kind::Folder,
                    12 => Kind::Link,
                    _ => Kind::File,
                };
                let mut item = Item::new(items.len(), text::composed(&path), kind);
                item.modified = e.modified;
                item.method = "Store".into();
                if kind == Kind::Folder {
                    // a folder that is in itself would never end
                    if seen.insert((partition, block)) {
                        below.push_back((path, e.pieces, e.size));
                    }
                    places.push(vec![]);
                } else {
                    item.size = Some(e.size);
                    item.packed = item.size;
                    places.push(e.pieces);
                }
                items.push(item);
            }
            Ok(())
        };
        if let Err(e) = read() {
            if folder.is_empty() {
                return Err(e);
            }
            job.item_failed(&folder, e)?;
        }
    }
    Ok(Extents { name: format!("UDF {:x}.{:02x}", revision >> 8, revision & 255), volumes, items, places })
}
