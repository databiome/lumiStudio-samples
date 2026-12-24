//! ZIP for reading: ZIP64, split volumes, AES and ZipCrypto, names in old code pages, one large file on every core.

use crate::codec::{self, method_name, Inflate, WINDOW};
use crate::crypto::{salt_size, ZipAes, ZipCrypto};
use crate::types::*;
use crate::volumes::{VolumeReader, Volumes};
use crate::{text, volumes};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub(crate) fn u16_at(b: &[u8], i: usize) -> u16 {
    b.get(i..i + 2).map_or(0, |s| u16::from_le_bytes(s.try_into().unwrap()))
}
pub(crate) fn u32_at(b: &[u8], i: usize) -> u32 {
    b.get(i..i + 4).map_or(0, |s| u32::from_le_bytes(s.try_into().unwrap()))
}
pub(crate) fn u64_at(b: &[u8], i: usize) -> u64 {
    b.get(i..i + 8).map_or(0, |s| u64::from_le_bytes(s.try_into().unwrap()))
}

pub(crate) const LOCAL: u32 = 0x04034b50;
pub(crate) const CENTRAL: u32 = 0x02014b50;
pub(crate) const X_ZIP64: u16 = 1;
pub(crate) const X_TIME: u16 = 0x5455;
pub(crate) const X_NTFS: u16 = 0x000a;
pub(crate) const X_AES: u16 = 0x9901;
pub(crate) const X_UPATH: u16 = 0x7075;
/// Where the independent segments of a large file start. lumiZip's field: both programs read each other's.
pub(crate) const X_SEGMENTS: u16 = 0x4c5a;

/// (id, data) of an extra field
pub(crate) fn extras(mut x: &[u8]) -> Vec<(u16, &[u8])> {
    let mut found = vec![];
    while x.len() >= 4 {
        let n = u16_at(x, 2) as usize;
        if 4 + n > x.len() {
            break;
        }
        found.push((u16_at(x, 0), &x[4..4 + n]));
        x = &x[4 + n..];
    }
    found
}

/// What the directory says about an item, as it says it.
#[derive(Clone, Default, Debug)]
pub struct Entry {
    pub made_by: u16,
    pub flags: u16,
    /// as in the header: 99 for AES
    pub method: u16,
    pub time: u16,
    pub date: u16,
    pub crc: u32,
    pub packed: u64,
    pub size: u64,
    pub internal: u16,
    pub external: u32,
    /// from the start of the whole archive
    pub offset: u64,
    pub name: Vec<u8>,
    pub extra: Vec<u8>,
    pub comment: Vec<u8>,
    /// (version, strength, real method)
    pub aes: Option<(u16, u8, u16)>,
}

impl Entry {
    pub fn real_method(&self) -> u16 {
        self.aes.map_or(self.method, |a| a.2)
    }
    /// segment size and packed sizes, when the table goes with the item
    fn segments(&self) -> Option<Vec<Segment>> {
        const MAX: u64 = 256 << 20;
        let extra = extras(&self.extra);
        let table = extra.iter().find(|x| x.0 == X_SEGMENTS)?.1;
        if self.flags & 1 != 0 || table.len() <= 5 || table[0] != 1 || ![8, 93].contains(&self.method) {
            return None;
        }
        let step = u32_at(table, 1) as u64;
        let sizes = &table[5..];
        if step == 0 || step > MAX || self.size.div_ceil(step) != (sizes.len() / 4) as u64 {
            return None;
        }
        let mut at = 0;
        let list: Vec<Segment> = sizes
            .chunks_exact(4)
            .enumerate()
            .map(|(i, c)| {
                let packed = u32_at(c, 0) as u64;
                at += packed;
                Segment { at: at - packed, packed, size: step.min(self.size - i as u64 * step) }
            })
            .collect();
        (at == self.packed && list.iter().all(|s| s.packed > 0 && s.packed < 2 * MAX)).then_some(list)
    }
}

#[derive(Clone, Copy)]
struct Segment {
    at: u64,
    packed: u64,
    size: u64,
}

pub struct ZipArchive {
    pub path: PathBuf,
    volumes: Volumes,
    items: Vec<Item>,
    pub entries: Vec<Entry>,
    comment: String,
    page: u32,
    /// bytes in front of the archive that its offsets do not count
    pub base: u64,
    readers: Mutex<Vec<VolumeReader>>,
}

struct End {
    comment: Vec<u8>,
    directory: Vec<u8>,
    base: u64,
}

fn find_end(v: &Volumes) -> Result<End> {
    let none = || Error::Problem("ZIP 파일이 아니거나 끝부분이 손상되었습니다.".into());
    let mut r = v.reader();
    let tail_size = v.size.min(65536 + 22 + 1024);
    r.seek(SeekFrom::Start(v.size - tail_size))?;
    let mut tail = vec![0; tail_size as usize];
    r.read_exact(&mut tail)?;
    for i in (0..tail.len().saturating_sub(21)).rev() {
        if tail[i..i + 4] != *b"PK\x05\x06" || i + 22 + u16_at(&tail, i + 20) as usize > tail.len() {
            continue;
        }
        let end_at = v.size - tail_size + i as u64;
        let comment = tail[i + 22..i + 22 + u16_at(&tail, i + 20) as usize].to_vec();
        let (mut disk, mut count, mut size, mut offset) = (
            u16_at(&tail, i + 6) as u32,
            u16_at(&tail, i + 10) as u64,
            u32_at(&tail, i + 12) as u64,
            u32_at(&tail, i + 16) as u64,
        );
        let mut directory_end = end_at;
        if end_at >= 20 {
            let mut l = [0u8; 20];
            r.seek(SeekFrom::Start(end_at - 20))?;
            r.read_exact(&mut l)?;
            if l[..4] == *b"PK\x06\x07" {
                let told = v.start_of(u32_at(&l, 4) as usize).unwrap_or(0) + u64_at(&l, 8);
                for at in [told, end_at.saturating_sub(76)] {
                    let mut e = [0u8; 56];
                    r.seek(SeekFrom::Start(at))?;
                    if r.read_exact(&mut e).is_ok() && e[..4] == *b"PK\x06\x06" {
                        (disk, count, size, offset) = (u32_at(&e, 20), u64_at(&e, 32), u64_at(&e, 40), u64_at(&e, 48));
                        directory_end = at;
                        break;
                    }
                }
            }
        }
        if size > directory_end || (count == 0 && size != 0) {
            continue;
        }
        if count == 0 {
            return Ok(End { comment, directory: vec![], base: 0 });
        }
        let told = v.start_of(disk as usize).unwrap_or(0).saturating_add(offset);
        for at in [directory_end - size, told] {
            let mut directory = vec![0; size as usize];
            r.seek(SeekFrom::Start(at))?;
            if r.read_exact(&mut directory).is_ok() && u32_at(&directory, 0) == CENTRAL {
                return Ok(End { comment, directory, base: if v.count() == 1 { at.saturating_sub(told) } else { 0 } });
            }
        }
    }
    Err(none())
}

pub(crate) fn parse_extra(e: &mut Entry, size32: u32, packed32: u32, offset32: Option<u32>, disk: &mut u32) {
    let extra = std::mem::take(&mut e.extra);
    for (id, x) in extras(&extra) {
        match id {
            X_ZIP64 => {
                let mut i = 0;
                let mut next = |n: usize| {
                    i += n;
                    x.get(i - n..i)
                };
                if size32 == u32::MAX {
                    e.size = next(8).map_or(e.size, |b| u64_at(b, 0));
                }
                if packed32 == u32::MAX {
                    e.packed = next(8).map_or(e.packed, |b| u64_at(b, 0));
                }
                if offset32 == Some(u32::MAX) {
                    e.offset = next(8).map_or(e.offset, |b| u64_at(b, 0));
                }
                if *disk == 0xffff {
                    *disk = next(4).map_or(0xffff, |b| u32_at(b, 0));
                }
            }
            X_AES if x.len() >= 7 && (1..=3).contains(&x[4]) => e.aes = Some((u16_at(x, 0), x[4], u16_at(x, 5))),
            _ => {}
        }
    }
    e.extra = extra;
}

pub(crate) fn make_item(index: usize, e: &Entry, page: u32) -> Item {
    let mut name = if e.flags & 0x800 != 0 { String::from_utf8_lossy(&e.name).into_owned() } else { text::decode(&e.name, page) };
    let mut modified = text::from_dos(e.date, e.time);
    for (id, x) in extras(&e.extra) {
        match id {
            X_UPATH if x.len() > 5 && u32_at(x, 1) == crc32fast::hash(&e.name) => {
                if let Ok(s) = std::str::from_utf8(&x[5..]) {
                    name = s.into();
                }
            }
            X_TIME if x.len() >= 5 && x[0] & 1 != 0 => modified = Some(u32_at(x, 1) as i32 as i64),
            X_NTFS if x.len() >= 32 && u16_at(x, 4) == 1 => modified = text::from_filetime(u64_at(x, 8)).or(modified),
            _ => {}
        }
    }
    let mode = matches!(e.made_by >> 8, 3 | 19).then_some(e.external >> 16).filter(|m| *m != 0);
    let kind = match mode.map(|m| m & 0xf000) {
        Some(0xa000) => Kind::Link,
        Some(0x4000) => Kind::Folder,
        _ if name.ends_with(['/', '\\']) || (e.external & 0x10 != 0 && e.size == 0) => Kind::Folder,
        _ => Kind::File,
    };
    let mut item = Item::new(index, text::item_path(&name), kind);
    item.size = Some(e.size);
    item.packed = Some(e.packed);
    item.modified = modified;
    item.encrypted = e.flags & 1 != 0;
    item.crc = (kind == Kind::File && !(e.aes.is_some_and(|a| a.0 == 2) && e.crc == 0)).then_some(e.crc);
    item.method = method_name(e.real_method());
    item.encryption = match e.aes {
        _ if !item.encrypted => String::new(),
        Some((_, s, _)) => format!("AES-{}", 64 + 64 * s as u32),
        None => "ZipCrypto".into(),
    };
    item.mode = mode.map(|m| m & 0o7777);
    item.comment = if e.flags & 0x800 != 0 { String::from_utf8_lossy(&e.comment).into_owned() } else { text::decode(&e.comment, page) };
    item
}

impl ZipArchive {
    pub fn open(path: &Path, page: u32) -> Result<Self> {
        let path = volumes::main_part(path);
        let volumes = Volumes::open(&path)?;
        let end = find_end(&volumes)?;
        let mut entries = vec![];
        let mut d = &end.directory[..];
        while d.len() >= 46 && u32_at(d, 0) == CENTRAL {
            let (n, x, c) = (u16_at(d, 28) as usize, u16_at(d, 30) as usize, u16_at(d, 32) as usize);
            if 46 + n + x + c > d.len() {
                return problem("압축 파일의 목록이 손상되었습니다.");
            }
            let (packed, size, offset) = (u32_at(d, 20), u32_at(d, 24), u32_at(d, 42));
            let mut disk = u16_at(d, 34) as u32;
            let mut e = Entry {
                made_by: u16_at(d, 4),
                flags: u16_at(d, 8),
                method: u16_at(d, 10),
                time: u16_at(d, 12),
                date: u16_at(d, 14),
                crc: u32_at(d, 16),
                packed: packed as u64,
                size: size as u64,
                internal: u16_at(d, 36),
                external: u32_at(d, 38),
                offset: offset as u64,
                name: d[46..46 + n].into(),
                extra: d[46 + n..46 + n + x].into(),
                comment: d[46 + n + x..46 + n + x + c].into(),
                aes: None,
            };
            parse_extra(&mut e, size, packed, Some(offset), &mut disk);
            e.offset = e.offset.saturating_add(if volumes.count() > 1 {
                volumes.start_of(disk as usize).ok_or(Error::Problem("분할 압축 파일의 일부가 없습니다. 모든 파일을 한 폴더에 넣어 주세요.".into()))?
            } else {
                end.base
            });
            entries.push(e);
            d = &d[46 + n + x + c..];
        }
        let page = match page {
            0 => text::guess_page(entries.iter().filter(|e| e.flags & 0x800 == 0).map(|e| &e.name[..])),
            p => p,
        };
        let items = entries.iter().enumerate().map(|(i, e)| make_item(i, e, page)).collect();
        let comment = match std::str::from_utf8(&end.comment) {
            Ok(s) => s.into(),
            Err(_) => text::decode(&end.comment, 949),
        };
        Ok(ZipArchive { path, volumes, items, entries, comment, page, base: end.base, readers: Mutex::default() })
    }

    pub fn is_split(&self) -> bool {
        self.volumes.count() > 1
    }

    fn reader(&self) -> VolumeReader {
        self.readers.lock().unwrap().pop().unwrap_or_else(|| self.volumes.reader())
    }
    fn give_back(&self, r: VolumeReader) {
        self.readers.lock().unwrap().push(r);
    }

    /// Where the packed data of an entry starts.
    pub fn data_start(&self, r: &mut VolumeReader, e: &Entry) -> Result<u64> {
        let mut h = [0u8; 30];
        r.seek(SeekFrom::Start(e.offset))?;
        r.read_exact(&mut h)?;
        if u32_at(&h, 0) != LOCAL {
            return Err(damaged());
        }
        Ok(e.offset + 30 + u16_at(&h, 26) as u64 + u16_at(&h, 28) as u64)
    }

    /// The packed bytes as they are, for copying.
    pub fn raw(&self, i: usize) -> Result<io::Take<VolumeReader>> {
        let e = &self.entries[i];
        let mut r = self.volumes.reader();
        let at = self.data_start(&mut r, e)?;
        r.seek(SeekFrom::Start(at))?;
        Ok(r.take(e.packed))
    }

    fn quick_fit(&self, r: &mut VolumeReader, e: &Entry, password: &[u8]) -> Result<bool> {
        let at = self.data_start(r, e)?;
        r.seek(SeekFrom::Start(at))?;
        if let Some((_, strength, _)) = e.aes {
            let n = salt_size(strength);
            let mut head = vec![0; n + 2];
            r.read_exact(&mut head)?;
            return Ok(ZipAes::new(password, &head[..n], strength).verifier == head[n..]);
        }
        let mut head = [0u8; 12];
        r.read_exact(&mut head)?;
        ZipCrypto::new(password).decrypt(&mut head);
        // with sizes behind the data the CRC was not known yet: the time stands in for it
        Ok(head[11] == (e.crc >> 24) as u8 || (e.flags & 8 != 0 && head[11] == (e.time >> 8) as u8))
    }

    /// Unpacks one entry into `out`.
    pub fn unpack(&self, i: usize, password: Option<&str>, out: &mut dyn Write, job: &Job, threads: usize) -> Result<()> {
        let mut r = self.reader();
        let done = self.unpack_with(&mut r, i, password, out, job, threads);
        self.give_back(r);
        done
    }

    fn unpack_with(&self, r: &mut VolumeReader, i: usize, password: Option<&str>, out: &mut dyn Write, job: &Job, threads: usize) -> Result<()> {
        let e = &self.entries[i];
        let method = e.real_method();
        let mut crc = crc32fast::Hasher::new();
        let written;
        if e.flags & 1 != 0 {
            let password = password.ok_or_else(need_password)?;
            let mut fitting = None;
            for p in candidates(password) {
                if self.quick_fit(r, e, &p)? {
                    fitting = Some(p);
                    break;
                }
            }
            let p = fitting.ok_or_else(wrong_password)?;
            let at = self.data_start(r, e)?;
            r.seek(SeekFrom::Start(at))?;
            if let Some((_, strength, _)) = e.aes {
                let n = salt_size(strength);
                let mut head = vec![0; n + 2];
                r.read_exact(&mut head)?;
                let left = e.packed.checked_sub(n as u64 + 12).ok_or_else(damaged)?;
                let mut plain = AesReader { from: r, left, state: ZipAes::new(&p, &head[..n], strength), checked: false };
                written = pump(&mut *codec::unpack(method, &mut plain, e.size)?, out, job, &mut crc)?;
                io::copy(&mut plain, &mut io::sink())?;
            } else {
                let mut state = ZipCrypto::new(&p);
                let mut head = [0u8; 12];
                r.read_exact(&mut head)?;
                state.decrypt(&mut head);
                let left = e.packed.checked_sub(12).ok_or_else(damaged)?;
                let plain = CryptoReader(r.take(left), state);
                written = pump(&mut *codec::unpack(method, plain, e.size)?, out, job, &mut crc)?;
            }
        } else {
            let at = self.data_start(r, e)?;
            match e.segments().filter(|s| s.len() > 1 && threads > 1) {
                Some(segments) => written = self.unpack_segments(at, &segments, method, out, job, &mut crc, threads)?,
                None => {
                    r.seek(SeekFrom::Start(at))?;
                    written = pump(&mut *codec::unpack(method, r.take(e.packed), e.size)?, out, job, &mut crc)?;
                }
            }
        }
        let unchecked = e.aes.is_some_and(|a| a.0 == 2) && e.crc == 0;
        if written != e.size || (!unchecked && crc.finalize() != e.crc) {
            return Err(damaged());
        }
        Ok(())
    }

    /// Segments refer to nothing before them: they are read side by side and written in order.
    #[allow(clippy::too_many_arguments)]
    fn unpack_segments(&self, at: u64, segments: &[Segment], method: u16, out: &mut dyn Write, job: &Job, crc: &mut crc32fast::Hasher, threads: usize) -> Result<u64> {
        let mut next = 0;
        let mut written = 0;
        codec::ordered(
            threads.min(segments.len()),
            || {
                next += 1;
                Ok((next <= segments.len()).then(|| next - 1))
            },
            |i| -> Result<(Vec<u8>, crc32fast::Hasher)> {
                let s = segments[i];
                let mut packed = vec![0; s.packed as usize];
                let mut r = self.reader();
                r.seek(SeekFrom::Start(at + s.at))?;
                r.read_exact(&mut packed)?;
                self.give_back(r);
                let mut data = Vec::with_capacity(s.size as usize);
                if method == 93 {
                    zstd::stream::read::Decoder::new(&packed[..])?.take(s.size + 1).read_to_end(&mut data).map_err(|_| damaged())?;
                } else {
                    let mut plain = Inflate::new(&packed[..]);
                    let mut buf = [0u8; WINDOW];
                    while (data.len() as u64) < s.size {
                        match plain.read(&mut buf).map_err(|_| damaged())? {
                            0 => break,
                            n => data.extend_from_slice(&buf[..n]),
                        }
                    }
                }
                if data.len() as u64 != s.size {
                    return Err(damaged());
                }
                let mut h = crc32fast::Hasher::new();
                h.update(&data);
                Ok((data, h))
            },
            |done| {
                let (data, h) = done?;
                crc.combine(&h);
                write_out(out, &data)?;
                written += data.len() as u64;
                job.advance(data.len() as u64)
            },
        )?;
        Ok(written)
    }

    fn link_target(&self, i: usize, password: Option<&str>, job: &Job) -> Result<String> {
        if self.entries[i].size > 4096 {
            return Err(damaged());
        }
        let mut data = vec![];
        self.unpack(i, password, &mut data, job, 1)?;
        String::from_utf8(data).map_err(|_| damaged())
    }
}

/// How the letters of a password may have been stored.
pub(crate) fn candidates(password: &str) -> Vec<Vec<u8>> {
    let mut list = vec![password.as_bytes().to_vec()];
    if !password.is_ascii() {
        list.extend(text::encode(password, 949));
    }
    list
}

struct AesReader<'a> {
    from: &'a mut VolumeReader,
    left: u64,
    state: ZipAes,
    checked: bool,
}
impl Read for AesReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.left == 0 {
            if !self.checked {
                self.checked = true;
                let mut code = [0u8; 10];
                self.from.read_exact(&mut code)?;
                if code != self.state.code() {
                    return Err(damaged().into());
                }
            }
            return Ok(0);
        }
        let want = buf.len().min(self.left as usize);
        let n = self.from.read(&mut buf[..want])?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.state.decrypt(&mut buf[..n]);
        self.left -= n as u64;
        Ok(n)
    }
}

struct CryptoReader<R>(R, ZipCrypto);
impl<R: Read> Read for CryptoReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(buf)?;
        self.1.decrypt(&mut buf[..n]);
        Ok(n)
    }
}

impl Archive for ZipArchive {
    fn format(&self) -> String {
        "ZIP".into()
    }
    fn items(&self) -> &[Item] {
        &self.items
    }
    fn comment(&self) -> &str {
        &self.comment
    }
    fn can_modify(&self) -> bool {
        !self.is_split() && self.base == 0
    }
    fn code_page(&self) -> u32 {
        self.page
    }
    fn as_zip(&self) -> Option<&ZipArchive> {
        Some(self)
    }
    fn password_fits(&self, password: &str) -> Result<Option<bool>> {
        let mut locked: Vec<usize> = (0..self.items.len()).filter(|&i| self.items[i].encrypted && self.items[i].kind == Kind::File).collect();
        locked.sort_by_key(|&i| self.entries[i].packed);
        if locked.is_empty() {
            return Ok(Some(true));
        }
        let mut r = self.volumes.reader();
        let job = Job::new();
        'next: for p in candidates(password) {
            let old = self.entries[locked[0]].aes.is_none();
            for &i in locked.iter().take(if old { 64 } else { 1 }) {
                if !self.quick_fit(&mut r, &self.entries[i], &p)? {
                    continue 'next;
                }
            }
            // one byte is soon right by chance: ZipCrypto has to unpack something
            if !old || locked.iter().take(3).any(|&i| self.unpack(i, Some(password), &mut io::sink(), &job, 1).is_ok()) {
                return Ok(Some(true));
            }
        }
        Ok(Some(false))
    }

    fn extract(&self, picks: &[usize], password: Option<&str>, sink: &dyn Sink, job: &Job) -> Result<()> {
        job.start(picks.iter().map(|&i| self.entries[i].size).sum());
        let (large, small): (Vec<usize>, Vec<usize>) = picks.iter().partition(|&&i| self.entries[i].segments().is_some());
        let one = |i: usize, threads: usize| {
            let item = &self.items[i];
            if item.kind == Kind::Link {
                let told = self.link_target(i, password, job).and_then(|t| sink.link(item, &t));
                return told.or_else(|e| job.item_failed(&item.path, e));
            }
            deliver(item, sink, job, |out| self.unpack(i, password, out, job, threads))
        };
        side_by_side(small.len(), cores(), |k| one(small[k], 1))?;
        large.iter().try_for_each(|&i| one(i, cores().min(16)))
    }
}
