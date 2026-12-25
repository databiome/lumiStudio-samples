//! ZIP for writing: packing on every core, changes that copy what stays without packing it again, bringing an archive
//! up to date by adding behind its end, and saving what is whole in a broken one.

use crate::codec::{self, deflate_block, zstd_block, BLOCK, WINDOW, ZSTD_BLOCK};
use crate::crypto::{salt_size, ZipAes};
use crate::sources::Source;
use crate::types::*;
use crate::volumes::{disk_error, VolumeWriter};
use crate::zip::*;
use crate::text;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Large files let go of what came before at every segment, so that they can be read on every core too.
const SEGMENT: u64 = 4 << 20;
const MAX_SEGMENTS: u64 = 8000;
/// Sizes from here on get 64 bits.
const LARGE: u64 = 0xF000_0000;

#[derive(Clone, Debug)]
pub struct ZipOptions {
    /// 0 store, 1 .. 9
    pub level: u32,
    pub zstd: bool,
    pub password: Option<String>,
    pub utf8: bool,
    pub threads: usize,
    /// pictures, films and archives do not get smaller: kept as they are
    pub store_packed: bool,
}
impl Default for ZipOptions {
    fn default() -> Self {
        ZipOptions { level: 6, zstd: false, password: None, utf8: true, threads: cores(), store_packed: true }
    }
}

const PACKED: &str = " jpg jpeg png gif webp heic heif avif mp3 m4a aac ogg opus flac wma mp4 m4v mov mkv avi wmv webm \
zip 7z rar alz egg gz tgz bz2 xz txz zst tzst cab docx xlsx pptx hwpx odt ods odp jar apk ipa dmg woff woff2 ";

fn is_packed(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, e)| !e.contains('/') && PACKED.contains(&format!(" {} ", e.to_ascii_lowercase())))
}

struct Piece {
    file: usize,
    offset: u64,
    size: usize,
    dictionary: usize,
    first: bool,
    last: bool,
}
struct Packed {
    file: usize,
    first: bool,
    last: bool,
    data: Vec<u8>,
    raw: u64,
    crc: crc32fast::Hasher,
    method: u16,
    locked: bool,
}

/// A file that is being written.
struct Open {
    entry: Entry,
    place: (usize, u64),
    crc: crc32fast::Hasher,
    aes: Option<ZipAes>,
    step: u64,
    segments: Vec<u32>,
    in_segment: u64,
}

pub struct ZipWriter {
    out: VolumeWriter,
    options: ZipOptions,
    central: Vec<Vec<u8>>,
    pub written: HashSet<String>,
}

fn aes_extra(method: u16) -> Vec<u8> {
    let mut x = vec![1, 0x99, 7, 0, 2, 0, b'A', b'E', 3];
    x.extend(method.to_le_bytes());
    x
}

/// Without the fields the writer makes itself.
fn kept_extra(extra: &[u8], drop: &[u16]) -> Vec<u8> {
    let mut x = vec![];
    for (id, data) in extras(extra) {
        if id != X_ZIP64 && !drop.contains(&id) {
            x.extend(id.to_le_bytes());
            x.extend((data.len() as u16).to_le_bytes());
            x.extend(data);
        }
    }
    x
}

fn local_header(e: &Entry, large: bool) -> Vec<u8> {
    let mut extra = kept_extra(&e.extra, &[X_SEGMENTS]);
    if large {
        let mut x = vec![1, 0, 16, 0];
        x.extend(e.size.to_le_bytes());
        x.extend(e.packed.to_le_bytes());
        x.extend(extra);
        extra = x;
    }
    let small = |n: u64| if large { u32::MAX } else { n as u32 };
    let mut h = LOCAL.to_le_bytes().to_vec();
    for v in [version(e, large), e.flags, e.method, e.time, e.date] {
        h.extend(v.to_le_bytes());
    }
    for v in [e.crc, small(e.packed), small(e.size)] {
        h.extend(v.to_le_bytes());
    }
    h.extend((e.name.len() as u16).to_le_bytes());
    h.extend((extra.len() as u16).to_le_bytes());
    h.extend(&e.name);
    h.extend(extra);
    h
}
fn version(e: &Entry, large: bool) -> u16 {
    match e.method {
        99 => 51,
        93 | 95 | 14 => 63,
        _ if large => 45,
        _ => 20,
    }
}

fn central_record(e: &Entry, disk: usize, offset: u64) -> Vec<u8> {
    let mut wide = vec![];
    let mut narrow = |n: u64| {
        if n >= u32::MAX as u64 {
            wide.extend(n.to_le_bytes());
            u32::MAX
        } else {
            n as u32
        }
    };
    let (size, packed, offset) = (narrow(e.size), narrow(e.packed), narrow(offset));
    let mut extra = vec![];
    if !wide.is_empty() {
        extra.extend([1, 0]);
        extra.extend((wide.len() as u16).to_le_bytes());
        extra.extend(&wide);
    }
    extra.extend(kept_extra(&e.extra, &[]));
    let mut h = CENTRAL.to_le_bytes().to_vec();
    for v in [e.made_by, version(e, !wide.is_empty()), e.flags, e.method, e.time, e.date] {
        h.extend(v.to_le_bytes());
    }
    for v in [e.crc, packed, size] {
        h.extend(v.to_le_bytes());
    }
    for v in [e.name.len() as u16, extra.len() as u16, e.comment.len() as u16, disk as u16, e.internal] {
        h.extend(v.to_le_bytes());
    }
    h.extend(e.external.to_le_bytes());
    h.extend(offset.to_le_bytes());
    h.extend(&e.name);
    h.extend(extra);
    h.extend(&e.comment);
    h
}

fn set_time(e: &mut Entry, unix: i64) {
    (e.date, e.time) = text::to_dos(unix);
    let mut extra = kept_extra(&e.extra, &[X_TIME, X_NTFS]);
    if let Ok(t) = i32::try_from(unix) {
        extra.extend([0x55, 0x54, 5, 0, 1]);
        extra.extend(t.to_le_bytes());
    }
    e.extra = extra;
}

impl ZipWriter {
    pub fn new(mut out: VolumeWriter, options: ZipOptions) -> Result<Self> {
        if out.split() {
            out.put(b"PK\x07\x08")?;
        }
        Ok(ZipWriter { out, options, central: vec![], written: HashSet::new() })
    }

    fn name_bytes(&self, path: &str) -> (Vec<u8>, u16) {
        if path.is_ascii() {
            return (path.into(), 0);
        }
        match text::encode(path, 949).filter(|_| !self.options.utf8) {
            Some(b) => (b, 0),
            None => (path.into(), 0x800),
        }
    }

    fn entry_of(&self, s: &Source) -> Entry {
        let mut e = Entry::default();
        let folder = s.kind == Kind::Folder;
        (e.name, e.flags) = self.name_bytes(&if folder { format!("{}/", s.path) } else { s.path.clone() });
        e.size = s.size;
        e.external = s.attributes | if folder { 0x10 } else { 0 };
        e.made_by = 63;
        if let Some(m) = s.mode {
            e.made_by |= 3 << 8;
            e.external |= m << 16;
        }
        set_time(&mut e, s.modified);
        e
    }

    fn header(&mut self, e: &Entry, large: bool) -> Result<(usize, u64)> {
        let h = local_header(e, large);
        self.out.reserve(h.len() as u64)?;
        let place = self.out.place();
        self.out.put(&h)?;
        Ok(place)
    }

    fn whole(&mut self, mut e: Entry, data: &[u8]) -> Result<()> {
        e.size = data.len() as u64;
        e.packed = e.size;
        e.crc = crc32fast::hash(data);
        let place = self.header(&e, false)?;
        self.out.put(data)?;
        self.central.push(central_record(&e, place.0, place.1));
        Ok(())
    }

    fn begin(&mut self, s: &Source, method: u16) -> Result<Open> {
        let mut e = self.entry_of(s);
        e.method = method;
        if self.options.password.is_some() {
            e.flags |= 1;
            e.method = 99;
            e.extra.extend(aes_extra(method));
            e.aes = Some((2, 3, method));
        }
        let mut step = SEGMENT;
        while s.size / step >= MAX_SEGMENTS {
            step *= 2;
        }
        let place = self.header(&e, s.size >= LARGE)?;
        Ok(Open { entry: e, place, crc: crc32fast::Hasher::new(), aes: None, step, segments: vec![], in_segment: 0 })
    }

    fn put_piece(&mut self, o: &mut Open, mut p: Packed) -> Result<()> {
        if self.options.password.is_some() && !p.locked {
            if o.aes.is_none() {
                let (state, head) = lock(self.options.password.as_ref().unwrap())?;
                self.out.put(&head)?;
                o.entry.packed += head.len() as u64;
                o.aes = Some(state);
            }
            o.aes.as_mut().unwrap().encrypt(&mut p.data);
        }
        self.out.put(&p.data)?;
        o.entry.packed += p.data.len() as u64;
        if o.in_segment == 0 {
            o.segments.push(0);
        }
        *o.segments.last_mut().unwrap() += p.data.len() as u32;
        o.in_segment += p.raw;
        if o.in_segment >= o.step {
            o.in_segment = 0;
        }
        o.crc.combine(&p.crc);
        if !p.last {
            return Ok(());
        }
        if let Some(state) = &o.aes {
            self.out.put(&state.code())?;
            o.entry.packed += 10;
        }
        let e = &mut o.entry;
        let large = e.size >= LARGE;
        if e.aes.is_none() {
            e.crc = o.crc.clone().finalize();
        }
        let (part, at) = o.place;
        self.out.patch((part, at + 14), &e.crc.to_le_bytes())?;
        if large {
            self.out.patch((part, at + 30 + e.name.len() as u64 + 12), &e.packed.to_le_bytes())?;
        } else {
            self.out.patch((part, at + 18), &(e.packed as u32).to_le_bytes())?;
        }
        if o.segments.len() > 1 && e.aes.is_none() && [8, 93].contains(&e.method) {
            e.extra.extend(X_SEGMENTS.to_le_bytes());
            e.extra.extend((5 + 4 * o.segments.len() as u16).to_le_bytes());
            e.extra.push(1);
            e.extra.extend((o.step as u32).to_le_bytes());
            o.segments.iter().for_each(|s| e.extra.extend(s.to_le_bytes()));
        }
        self.central.push(central_record(e, part, at));
        Ok(())
    }

    /// Files that cannot be read are problems of `job`; the others go on. The caller has set the total.
    pub fn add(&mut self, sources: &[Source], job: &Job) -> Result<()> {
        let o = self.options.clone();
        let block = if o.zstd { ZSTD_BLOCK } else { BLOCK } as u64;
        let step_of = |size: u64| {
            let mut s = SEGMENT;
            while size / s >= MAX_SEGMENTS {
                s *= 2;
            }
            s
        };
        let (mut file, mut offset) = (0, 0u64);
        let mut open: Option<Open> = None;
        let mut failed = usize::MAX;
        codec::ordered(
            o.threads.max(1),
            || {
                let Some(s) = sources.get(file) else { return Ok(None) };
                let size = block.min(s.size - offset) as usize;
                let last = offset + size as u64 >= s.size;
                let piece = Piece {
                    file,
                    offset,
                    size,
                    dictionary: if offset % step_of(s.size) == 0 { 0 } else { WINDOW },
                    first: offset == 0,
                    last,
                };
                offset += size as u64;
                if last {
                    file += 1;
                    offset = 0;
                }
                Ok(Some(piece))
            },
            |p| {
                let at = (p.file, p.first);
                pack(&sources[p.file], p, &o).map_err(|e| (at, e))
            },
            |done| {
                let p = match done {
                    Ok(p) => p,
                    Err(((i, _), _)) if i == failed => return Ok(()),
                    Err(((i, _), e)) => {
                        failed = i;
                        if let Some(o) = open.take() {
                            if !self.out.rewind(o.place)? {
                                return problem(format!("{}: {e}", sources[i].path));
                            }
                        }
                        return job.item_failed(&sources[i].path, e);
                    }
                };
                if p.file == failed {
                    return Ok(());
                }
                let s = &sources[p.file];
                if p.first {
                    job.set_current(&s.path);
                    if s.kind != Kind::File {
                        let e = self.entry_of(s);
                        self.whole(e, s.link.as_deref().unwrap_or("").as_bytes())?;
                        self.written.insert(s.path.clone());
                        return job.check();
                    }
                    open = Some(self.begin(s, p.method)?);
                }
                let (raw, last) = (p.raw, p.last);
                let mut o = open.take().unwrap();
                self.put_piece(&mut o, p)?;
                if last {
                    self.written.insert(s.path.clone());
                } else {
                    open = Some(o);
                }
                job.advance(raw)
            },
        )
    }

    /// Copies an item with its packed data.
    pub fn copy(&mut self, from: &ZipArchive, i: usize, name: Option<&str>, job: &Job) -> Result<()> {
        let mut data = from.raw(i)?;
        let mut e = self.renamed(&from.entries[i], name, from.items()[i].kind);
        // ZipCrypto's check byte is of the time then: the sizes have to stay behind the data
        let behind = e.flags & 8 != 0 && e.flags & 1 != 0 && e.aes.is_none();
        if !behind {
            e.flags &= !8;
        }
        let large = e.size >= LARGE || e.packed >= LARGE;
        let place = self.header(&e, large)?;
        pump(&mut data, &mut self.out, job, &mut crc32fast::Hasher::new()).and_then(|n| if n == e.packed { Ok(()) } else { Err(damaged()) })?;
        if behind {
            let mut d = b"PK\x07\x08".to_vec();
            d.extend(e.crc.to_le_bytes());
            if large {
                d.extend(e.packed.to_le_bytes());
                d.extend(e.size.to_le_bytes());
            } else {
                d.extend((e.packed as u32).to_le_bytes());
                d.extend((e.size as u32).to_le_bytes());
            }
            self.out.put(&d)?;
        }
        self.central.push(central_record(&e, place.0, place.1));
        Ok(())
    }

    fn renamed(&self, e: &Entry, name: Option<&str>, kind: Kind) -> Entry {
        let mut e = e.clone();
        if let Some(n) = name {
            let utf8 = e.flags & 0x800;
            let (bytes, flag) = self.name_bytes(&if kind == Kind::Folder { format!("{n}/") } else { n.into() });
            // the comment is in the same letters as the name
            if utf8 == 0 && flag != 0 && !e.comment.is_empty() {
                e.comment = text::decode(&e.comment, 949).into_bytes();
            }
            e.flags = e.flags & !0x800 | flag;
            e.name = bytes;
            e.extra = kept_extra(&e.extra, &[X_UPATH]);
        }
        e
    }

    /// The directory and the end record.
    pub fn finish(mut self, comment: &str) -> Result<Vec<PathBuf>> {
        self.end(comment)?;
        self.out.finish()
    }

    fn end(&mut self, comment: &str) -> Result<()> {
        let start = std::cell::OnceCell::new();
        let (mut size, mut here, mut disk) = (0u64, 0u64, 0);
        for r in &self.central {
            self.out.reserve(r.len() as u64)?;
            let place = self.out.place();
            start.get_or_init(|| place);
            if place.0 != disk {
                (disk, here) = (place.0, 0);
            }
            here += 1;
            self.out.put(r)?;
            size += r.len() as u64;
        }
        let comment = &comment.as_bytes()[..comment.floor_char_boundary(65535)];
        self.out.reserve(98 + comment.len() as u64)?;
        let place = self.out.place();
        let start = *start.get_or_init(|| place);
        if place.0 != disk {
            here = 0;
        }
        let count = self.central.len() as u64;
        let mut end = vec![];
        if count >= 0xffff || size >= u32::MAX as u64 || start.1 >= u32::MAX as u64 {
            end.extend(b"PK\x06\x06");
            end.extend(44u64.to_le_bytes());
            end.extend([63, 0, 45, 0]);
            end.extend((place.0 as u32).to_le_bytes());
            end.extend((start.0 as u32).to_le_bytes());
            for v in [here, count, size, start.1] {
                end.extend(v.to_le_bytes());
            }
            end.extend(b"PK\x06\x07");
            end.extend((place.0 as u32).to_le_bytes());
            end.extend(place.1.to_le_bytes());
            end.extend((place.0 as u32 + 1).to_le_bytes());
        }
        end.extend(b"PK\x05\x06");
        for v in [place.0 as u64, start.0 as u64, here, count] {
            end.extend((v.min(0xffff) as u16).to_le_bytes());
        }
        for v in [size, start.1] {
            end.extend((v.min(u32::MAX as u64) as u32).to_le_bytes());
        }
        end.extend((comment.len() as u16).to_le_bytes());
        end.extend(comment);
        self.out.put(&end)?;
        if self.out.split() && place.0 == 0 {
            // it all fitted into one part
            self.out.patch((0, 0), b"PK00")?;
        }
        Ok(())
    }
}

fn lock(password: &str) -> Result<(ZipAes, Vec<u8>)> {
    let mut head = vec![0u8; salt_size(3)];
    getrandom::fill(&mut head).map_err(|e| Error::Problem(e.to_string()))?;
    // the format does not say which bytes a Korean password is: those the other programs on this computer use
    let bytes = if text::system_page() == 949 { text::encode(password, 949) } else { None };
    let state = ZipAes::new(&bytes.unwrap_or_else(|| password.into()), &head, 3);
    head.extend(state.verifier);
    Ok((state, head))
}

/// One piece, on a worker thread.
fn pack(s: &Source, p: Piece, o: &ZipOptions) -> Result<Packed> {
    let mut done = Packed {
        file: p.file,
        first: p.first,
        last: p.last,
        data: vec![],
        raw: p.size as u64,
        crc: crc32fast::Hasher::new(),
        method: 0,
        locked: false,
    };
    if s.kind != Kind::File {
        return Ok(done);
    }
    let dictionary = p.dictionary.min(p.offset as usize);
    let mut buffer = vec![0u8; dictionary + p.size];
    let mut f = File::open(&s.full)?;
    if p.offset > 0 {
        f.seek(SeekFrom::Start(p.offset - dictionary as u64))?;
    }
    if codec::fill(&mut f, &mut buffer)? != buffer.len() {
        return problem("읽는 동안 파일이 바뀌었습니다.");
    }
    let raw = &buffer[dictionary..];
    done.crc.update(raw);
    let single = p.first && p.last;
    let store = o.level == 0 || p.size == 0 && single || (o.store_packed && is_packed(&s.path));
    if !store {
        done.method = if o.zstd { 93 } else { 8 };
        done.data = if o.zstd { zstd_block(raw, o.level)? } else { deflate_block(raw, &buffer[..dictionary], p.last, o.level)? };
    }
    if store || (single && done.data.len() >= raw.len()) {
        done.method = 0;
        done.data = raw.to_vec();
    }
    if single {
        if let Some(password) = &o.password {
            // deriving a key takes longer than packing a small file
            let (mut state, mut head) = lock(password)?;
            state.encrypt(&mut done.data);
            head.append(&mut done.data);
            head.extend(state.code());
            done.data = head;
            done.locked = true;
        }
    }
    Ok(done)
}

pub fn create(target: &Path, sources: &[Source], options: ZipOptions, limit: u64, comment: &str, job: &Job) -> Result<Vec<PathBuf>> {
    job.start(sources.iter().map(|s| s.size).sum());
    let mut w = ZipWriter::new(VolumeWriter::create(target, limit)?, options)?;
    w.add(sources, job)?;
    if w.central.is_empty() && !sources.is_empty() {
        return problem("담을 수 있는 파일이 없습니다.");
    }
    w.finish(comment)
}

#[derive(Default)]
pub struct Changes {
    pub delete: HashSet<usize>,
    pub rename: HashMap<usize, String>,
    pub add: Vec<Source>,
    pub comment: Option<String>,
    /// of single items
    pub item_comments: HashMap<usize, String>,
}

const LOCKED: &str = "이 압축 파일은 수정할 수 없습니다. 분할되지 않은 ZIP 파일만 수정할 수 있습니다.";

/// Writes the archive anew beside itself and puts it in its place.
pub fn modify(path: &Path, changes: Changes, options: ZipOptions, page: u32, job: &Job) -> Result<()> {
    let old = ZipArchive::open(path, page)?;
    if !old.can_modify() {
        return problem(LOCKED);
    }
    let kept = |i: &usize| !changes.delete.contains(i);
    let mut names: HashMap<&str, usize> = HashMap::new();
    for i in (0..old.items().len()).filter(kept) {
        let name = changes.rename.get(&i).map_or(old.items()[i].path.as_str(), |s| s.as_str());
        if name.is_empty() {
            return problem("이름이 비어 있습니다.");
        }
        if names.insert(name, i).is_some_and(|j| changes.rename.contains_key(&i) || changes.rename.contains_key(&j)) {
            return problem(format!("같은 이름이 이미 있습니다: {name}"));
        }
    }
    job.start(old.entries.iter().map(|e| e.packed).sum::<u64>() + changes.add.iter().map(|s| s.size).sum::<u64>());
    let mut w = ZipWriter::new(VolumeWriter::create(path, 0)?, options)?;
    // first what is new: a file that cannot be read keeps what the archive has of it
    w.add(&changes.add, job)?;
    for i in (0..old.items().len()).filter(kept) {
        let item = &old.items()[i];
        let name = changes.rename.get(&i).map(|s| s.as_str());
        if w.written.contains(name.unwrap_or(&item.path)) {
            continue;
        }
        job.set_current(&item.path);
        w.copy(&old, i, name, job)?;
        if let Some(text) = changes.item_comments.get(&i) {
            let mut e = old.entries[i].clone();
            // both the name and the comment become UTF-8
            let folder = if item.kind == Kind::Folder { "/" } else { "" };
            e.name = format!("{}{folder}", name.unwrap_or(&item.path)).into_bytes();
            e.flags = (e.flags | 0x800) & if e.flags & 1 != 0 && e.aes.is_none() { !0 } else { !8 };
            e.comment = text.as_bytes()[..text.floor_char_boundary(60000)].into();
            let last = w.central.pop().unwrap();
            let offset = u32_at(&last, 42);
            let offset = if offset == u32::MAX {
                let mut told = Entry { extra: last[46 + u16_at(&last, 28) as usize..][..u16_at(&last, 30) as usize].into(), ..Default::default() };
                parse_extra(&mut told, u32_at(&last, 24), u32_at(&last, 20), Some(offset), &mut 0);
                told.offset
            } else {
                offset as u64
            };
            w.central.push(central_record(&e, 0, offset));
        }
    }
    let comment = changes.comment.unwrap_or_else(|| old.comment().into());
    w.end(&comment)?;
    drop(old); // Windows does not replace a file that is open
    w.out.finish()?;
    Ok(())
}

#[derive(Default, Debug, Clone, PartialEq)]
pub struct Counts {
    pub added: usize,
    pub changed: usize,
    pub removed: usize,
    /// another time, the same contents
    pub touched: usize,
    pub same: usize,
    /// so much was unused that the archive was written anew
    pub rewritten: bool,
}

fn journal(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".biozip.undo");
    s.into()
}
fn tail_crc(f: &mut File, size: u64) -> Result<u32> {
    let n = size.min(65536);
    let mut tail = vec![0; n as usize];
    f.seek(SeekFrom::Start(size - n))?;
    f.read_exact(&mut tail)?;
    Ok(crc32fast::hash(&tail))
}

/// Undoes an update that was broken off. Only when the archive still ends there with what it ended with.
pub fn recover(path: &Path) -> Result<()> {
    let journal = journal(path);
    let Ok(text) = fs::read_to_string(&journal) else { return Ok(()) };
    let mut f = fs::OpenOptions::new().read(true).write(true).open(path)?;
    if let Some((size, crc)) = text.trim().split_once(' ') {
        if let (Ok(size), Ok(crc)) = (size.parse::<u64>(), u32::from_str_radix(crc, 16)) {
            if size > 0 && f.metadata()?.len() > size && tail_crc(&mut f, size)? == crc {
                f.set_len(size)?;
            }
        }
    }
    let _ = fs::remove_file(journal);
    Ok(())
}

/// Reads and packs only what is new or changed and writes it behind what is there, with a new directory after it.
/// `remove_missing`: items in the folders of `sources` that are gone from the disk go too.
pub fn update(path: &Path, sources: &[Source], mut options: ZipOptions, remove_missing: bool, job: &Job) -> Result<Counts> {
    if sources.iter().any(|s| s.full == path) {
        return problem("압축 파일이 담을 파일 목록에 들어 있습니다.");
    }
    recover(path)?;
    let old = ZipArchive::open(path, 0)?;
    if !old.can_modify() {
        return problem(LOCKED);
    }
    let items = old.items();
    let existing: HashMap<&str, usize> = items.iter().map(|i| (i.path.as_str(), i.index)).collect();
    let mut counts = Counts::default();
    let mut add: Vec<Source> = vec![];
    let mut doubtful: Vec<(&Source, usize)> = vec![];
    for s in sources {
        let Some(&i) = existing.get(s.path.as_str()) else {
            counts.added += (s.kind != Kind::Folder) as usize;
            add.push(s.clone());
            continue;
        };
        let item = &items[i];
        if s.kind == Kind::Folder && item.kind == Kind::Folder {
            continue;
        }
        let same_kind = s.kind == item.kind && s.kind == Kind::File && item.size == Some(s.size);
        // DOS times have steps of two seconds
        if same_kind && item.modified.is_some_and(|m| (m - s.modified).abs() <= 2) {
            counts.same += 1;
        } else if same_kind && item.crc.is_some() && !item.encrypted {
            doubtful.push((s, i));
        } else {
            counts.changed += 1;
            add.push(s.clone());
        }
    }
    // the time tells of a change, but the contents may be the same: a checkout, a copy of the folder
    job.start(doubtful.iter().map(|d| d.0.size).sum());
    let same: Vec<std::sync::atomic::AtomicBool> = doubtful.iter().map(|_| Default::default()).collect();
    side_by_side(doubtful.len(), cores(), |k| {
        let (s, i) = doubtful[k];
        let mut crc = crc32fast::Hasher::new();
        let read = File::open(&s.full).map_err(Error::from).and_then(|mut f| pump(&mut f, &mut std::io::sink(), job, &mut crc));
        match read {
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Ok(n) => same[k].store(n == s.size && Some(crc.finalize()) == items[i].crc, std::sync::atomic::Ordering::Relaxed),
            Err(_) => {}
        }
        Ok(())
    })?;
    let mut touched: HashMap<usize, i64> = HashMap::new();
    for ((s, i), same) in doubtful.iter().zip(&same) {
        if same.load(std::sync::atomic::Ordering::Relaxed) {
            counts.touched += 1;
            touched.insert(*i, s.modified);
        } else {
            counts.changed += 1;
            add.push((*s).clone());
        }
    }
    let mut gone: HashSet<usize> = HashSet::new();
    let place = |path: &str, kind: Kind| -> Option<PathBuf> {
        let mut at = path.len();
        while let Some(cut) = path[..at].rfind('/') {
            if let Some(s) = sources.iter().find(|s| s.kind == kind && s.path == path[..cut]) {
                return Some(s.full.join(&path[cut + 1..]));
            }
            at = cut;
        }
        None
    };
    let folders: HashSet<&str> = sources.iter().filter(|s| s.kind == Kind::Folder).map(|s| s.path.split('/').next().unwrap()).collect();
    for item in items {
        let missing = remove_missing
            && folders.contains(item.path.split('/').next().unwrap())
            && place(&item.path, Kind::Folder).is_some_and(|p| matches!(fs::symlink_metadata(p), Err(e) if e.kind() == std::io::ErrorKind::NotFound));
        // a folder that is a file now
        if missing || (!add.is_empty() && add.iter().any(|s| s.kind != Kind::Folder && item.path.starts_with(&s.path) && item.path[s.path.len()..].starts_with('/'))) {
            gone.insert(item.index);
            counts.removed += (item.kind != Kind::Folder) as usize;
        }
    }
    if add.is_empty() && gone.is_empty() && touched.is_empty() {
        return Ok(counts);
    }
    if old.encrypted() && !add.is_empty() {
        options.password = Some(crate::ops::ask_password(&old, options.password.as_deref(), job)?);
    }

    let size = fs::metadata(path)?.len();
    let crc = tail_crc(&mut File::open(path)?, size)?;
    job.start(add.iter().map(|s| s.size).sum());
    let undo = journal(path);
    let mut j = File::create(&undo).map_err(disk_error)?;
    j.write_all(format!("{size} {crc:08X}").as_bytes()).and_then(|_| j.sync_all()).map_err(disk_error)?;
    drop(j);
    let mut live = 0;
    let written = (|| {
        let mut w = ZipWriter::new(VolumeWriter::append(path)?, options.clone())?;
        w.add(&add, job)?;
        for (i, e) in old.entries.iter().enumerate() {
            if w.written.contains(&items[i].path) || gone.contains(&i) {
                continue;
            }
            let mut e = e.clone();
            if let Some(&t) = touched.get(&i) {
                set_time(&mut e, t);
            }
            live += e.packed;
            w.central.push(central_record(&e, 0, e.offset));
        }
        w.finish(old.comment())
    })();
    // on failure the writer has cut the archive back already
    let _ = fs::remove_file(&undo);
    written?;
    drop(old);
    let now = fs::metadata(path)?.len();
    if size.saturating_sub(live) > (16 << 20).max(now * 3 / 10) {
        modify(path, Changes::default(), options, 0, job)?;
        counts.rewritten = true;
    }
    Ok(counts)
}

/// Goes through a broken ZIP from the front and makes a new one of the items that are whole. How many were saved.
pub fn repair(from: &Path, to: &Path, job: &Job) -> Result<usize> {
    let file = File::open(from)?;
    if file.metadata()?.len() < 30 {
        return problem("복구할 내용이 없습니다.");
    }
    // the file must not be changed meanwhile; it is only read
    let map = unsafe { memmap2::Mmap::map(&file)? };
    let data = &map[..];
    let mut found: Vec<(Entry, usize)> = vec![];
    let mut at = 0;
    job.start(data.len() as u64);
    while let Some(k) = find(&data[at..], &LOCAL.to_le_bytes()) {
        at += k;
        job.set_done(at as u64);
        job.check()?;
        let h = &data[at..];
        let (n, x) = (u16_at(h, 26) as usize, u16_at(h, 28) as usize);
        let start = at + 30 + n + x;
        if h.len() < 30 || start > data.len() || n == 0 {
            at += 4;
            continue;
        }
        let (packed, size) = (u32_at(h, 18), u32_at(h, 22));
        let mut e = Entry {
            made_by: 63,
            flags: u16_at(h, 6),
            method: u16_at(h, 8),
            time: u16_at(h, 10),
            date: u16_at(h, 12),
            crc: u32_at(h, 14),
            packed: packed as u64,
            size: size as u64,
            name: h[30..30 + n].into(),
            extra: h[30 + n..30 + n + x].into(),
            ..Default::default()
        };
        parse_extra(&mut e, size, packed, None, &mut 0);
        let name = make_item(0, &e, 949).path;
        job.set_current(&name);
        let rest = &data[start..];
        if e.flags & 8 != 0 && e.packed == 0 {
            // the sizes are behind the data: unpack to find its end
            if let Err(p) = measure(&mut e, rest) {
                job.problem(format!("{name}: {p}"));
                at += 4;
                continue;
            }
        }
        let whole = (e.packed <= rest.len() as u64).then(|| &rest[..e.packed as usize]).ok_or_else(damaged).and_then(|packed| {
            if e.flags & 1 != 0 {
                return Ok(()); // only the password could tell
            }
            let mut crc = crc32fast::Hasher::new();
            let n = pump(&mut *codec::unpack(e.method, packed, e.size)?, &mut std::io::sink(), &Job::new(), &mut crc)?;
            if n == e.size && crc.finalize() == e.crc { Ok(()) } else { Err(damaged()) }
        });
        match whole {
            Ok(()) => {
                at = start + e.packed as usize;
                e.flags &= if e.flags & 1 != 0 && e.aes.is_none() { !0 } else { !8 };
                found.push((e, start));
            }
            Err(p) => {
                job.problem(format!("{name}: {p}"));
                // what was packed may itself be a ZIP: behind it when the size can be right
                let next = start + e.packed as usize;
                at = if next < data.len() && matches!(u32_at(data, next), LOCAL | CENTRAL | 0x08074b50) { next } else { at + 4 };
            }
        }
    }
    if found.is_empty() {
        return problem("온전한 파일을 찾지 못했습니다.");
    }
    let mut w = ZipWriter::new(VolumeWriter::create(to, 0)?, ZipOptions::default())?;
    let count = found.len();
    for (e, start) in found {
        let place = w.header(&e, e.size >= LARGE || e.packed >= LARGE)?;
        w.out.put(&data[start..start + e.packed as usize])?;
        w.central.push(central_record(&e, place.0, place.1));
    }
    w.finish("")?;
    Ok(count)
}

fn find(data: &[u8], what: &[u8; 4]) -> Option<usize> {
    let mut at = 0;
    while let Some(k) = data[at..].iter().position(|&b| b == what[0]) {
        at += k;
        if data[at..].starts_with(what) {
            return Some(at);
        }
        at += 1;
    }
    None
}

fn measure(e: &mut Entry, rest: &[u8]) -> Result<()> {
    if e.flags & 1 != 0 || e.method != 8 {
        // look for the record behind it that tells of just this size
        let mut at = 0;
        while let Some(k) = find(&rest[at..], b"PK\x07\x08") {
            at += k;
            if u32_at(rest, at + 8) as usize == at {
                (e.crc, e.packed, e.size) = (u32_at(rest, at + 4), at as u64, u32_at(rest, at + 12) as u64);
                return Ok(());
            }
            at += 4;
        }
        return Err(damaged());
    }
    let mut crc = crc32fast::Hasher::new();
    let mut plain = codec::Inflate::new(rest);
    e.size = pump(&mut plain, &mut std::io::sink(), &Job::new(), &mut crc)?;
    let left = plain.into_inner();
    e.packed = (rest.len() - left.len()) as u64;
    let told = if left.starts_with(b"PK\x07\x08") { u32_at(left, 4) } else { u32_at(left, 0) };
    e.crc = crc.finalize();
    if told == e.crc { Ok(()) } else { Err(damaged()) }
}
