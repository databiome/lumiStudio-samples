//! Formats that are only read: RAR, ALZ, EGG, CAB, DEB, RPM.

use crate::codec::{self, Wrap};
use crate::types::*;
use crate::volumes::Volumes;
use crate::{text, volumes};
use std::cell::{Cell, RefCell};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::Ordering::Relaxed;

/// Files that lie in the archive as they are, in one or more pieces.
pub struct Extents {
    pub name: String,
    pub volumes: Volumes,
    pub items: Vec<Item>,
    /// (position, size); None: never written, so zeros
    pub places: Vec<Vec<(Option<u64>, u64)>>,
}
impl Archive for Extents {
    fn format(&self) -> String {
        self.name.clone()
    }
    fn items(&self) -> &[Item] {
        &self.items
    }
    fn extract(&self, picks: &[usize], _: Option<&str>, sink: &dyn Sink, job: &Job) -> Result<()> {
        job.start(picks.iter().map(|&i| self.items[i].size.unwrap_or(0)).sum());
        side_by_side(picks.len(), cores().min(8), |k| {
            let i = picks[k];
            deliver(&self.items[i], sink, job, |out| {
                let mut r = self.volumes.reader();
                let mut crc = crc32fast::Hasher::new();
                for &(at, size) in &self.places[i] {
                    let n = match at {
                        None => pump(&mut io::repeat(0).take(size), out, job, &mut crc)?,
                        Some(at) => {
                            r.seek(SeekFrom::Start(at))?;
                            pump(&mut (&mut r).take(size), out, job, &mut crc)?
                        }
                    };
                    if n != size {
                        return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
                    }
                }
                Ok(())
            })
        })
    }
}

/// AR, which a DEB is.
pub fn open_ar(path: &Path) -> Result<Extents> {
    let volumes = Volumes::open(path)?;
    let mut r = volumes.reader();
    let (mut items, mut places) = (vec![], vec![]);
    let mut at = 8;
    while at + 60 <= volumes.size {
        let mut h = [0u8; 60];
        r.seek(SeekFrom::Start(at))?;
        r.read_exact(&mut h)?;
        let field = |a: usize, b: usize| String::from_utf8_lossy(&h[a..b]).trim().to_string();
        let size: u64 = field(48, 58).parse().map_err(|_| damaged())?;
        if h[58..] != *b"`\n" {
            return Err(damaged());
        }
        let name = field(0, 16).trim_end_matches('/').to_string();
        if !name.is_empty() {
            let mut item = Item::new(items.len(), text::item_path(&name), Kind::File);
            item.size = Some(size);
            item.modified = field(16, 28).parse().ok();
            items.push(item);
            places.push(vec![(Some(at + 60), size)]);
        }
        at += 60 + size + (size & 1);
    }
    Ok(Extents { name: "DEB".into(), volumes, items, places })
}

/// An RPM: headers, then a packed CPIO.
pub struct Rpm {
    volumes: Volumes,
    start: u64,
    wrap: Wrap,
    items: Vec<Item>,
}
fn cpio(from: &mut dyn Read, mut each: impl FnMut(Item, &mut dyn Read) -> Result<bool>) -> Result<()> {
    let mut count = 0;
    loop {
        let mut h = [0u8; 110];
        from.read_exact(&mut h)?;
        if &h[..5] != b"07070" {
            return Err(damaged());
        }
        let f = |i: usize| std::str::from_utf8(&h[6 + i * 8..14 + i * 8]).ok().and_then(|s| u32::from_str_radix(s, 16).ok()).ok_or_else(damaged);
        let (mode, time, size, n) = (f(1)?, f(5)?, f(6)? as u64, f(11)? as usize);
        if n > 65536 {
            return Err(damaged());
        }
        let mut name = vec![0; n + (4 - (110 + n) % 4) % 4];
        from.read_exact(&mut name)?;
        let name = String::from_utf8_lossy(&name[..n.saturating_sub(1)]).into_owned();
        if name == "TRAILER!!!" {
            return Ok(());
        }
        let kind = match mode & 0xf000 {
            0x4000 => Kind::Folder,
            0xa000 => Kind::Link,
            _ => Kind::File,
        };
        let mut item = Item::new(count, text::item_path(&name), kind);
        count += 1;
        item.size = Some(size);
        item.modified = Some(time as i64);
        item.mode = Some(mode & 0o7777);
        let mut data = from.take(size);
        if kind == Kind::Link {
            let mut t = String::new();
            (&mut data).take(4096).read_to_string(&mut t)?;
            item.link = Some(t);
        }
        if !each(item, &mut data)? {
            return Ok(());
        }
        io::copy(&mut data, &mut io::sink())?;
        if data.limit() > 0 {
            return Err(damaged());
        }
        io::copy(&mut from.take((4 - size % 4) % 4), &mut io::sink())?;
    }
}
impl Rpm {
    pub fn open(path: &Path, job: &Job) -> Result<Self> {
        let volumes = Volumes::open(path)?;
        let mut r = volumes.reader();
        let mut start = 96;
        for signature in [true, false] {
            let mut h = [0u8; 16];
            r.seek(SeekFrom::Start(start))?;
            r.read_exact(&mut h)?;
            if h[..3] != [0x8e, 0xad, 0xe8] {
                return Err(damaged());
            }
            let n = |i: usize| u32::from_be_bytes(h[i..i + 4].try_into().unwrap()) as u64;
            start += 16 + n(8) * 16 + n(12);
            if signature {
                start = start.next_multiple_of(8);
            }
        }
        let mut head = [0u8; 16];
        r.seek(SeekFrom::Start(start))?;
        codec::fill(&mut r, &mut head)?;
        let mut rpm = Rpm { volumes, start, wrap: Wrap::of(&head), items: vec![] };
        let mut items = vec![];
        cpio(&mut *rpm.payload()?, |item, _| {
            items.push(item);
            job.check().map(|_| true)
        })?;
        rpm.items = items;
        Ok(rpm)
    }
    fn payload(&self) -> Result<Box<dyn Read>> {
        let mut r = self.volumes.reader();
        r.seek(SeekFrom::Start(self.start))?;
        self.wrap.read(r)
    }
}
impl Archive for Rpm {
    fn format(&self) -> String {
        "RPM".into()
    }
    fn items(&self) -> &[Item] {
        &self.items
    }
    fn extract(&self, picks: &[usize], _: Option<&str>, sink: &dyn Sink, job: &Job) -> Result<()> {
        job.start(picks.iter().map(|&i| self.items[i].size.unwrap_or(0)).sum());
        let mut wanted = picks.iter().copied().peekable();
        cpio(&mut *self.payload()?, |item, data| {
            if wanted.peek() == Some(&item.index) {
                wanted.next();
                deliver(&item, sink, job, |out| pump(data, out, job, &mut crc32fast::Hasher::new()).map(|_| ()))?;
            }
            Ok(wanted.peek().is_some())
        })
    }
}

pub struct Rar {
    path: PathBuf,
    items: Vec<Item>,
    locked_header: bool,
    /// the password has opened something: what it does not open has another one
    known: std::sync::atomic::AtomicBool,
}
// UnRAR's source uses the registry and the old random numbers without telling the linker
#[cfg(windows)]
#[link(name = "advapi32")]
extern "system" {}

/// UnRAR takes a password in the letters of the system: UTF-8 once the locale says so, on Windows its code page.
fn rar_password(p: &str) -> Vec<u8> {
    #[cfg(unix)]
    {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            for name in [c"C.UTF-8", c"UTF-8", c"en_US.UTF-8"] {
                if !unsafe { libc::setlocale(libc::LC_CTYPE, name.as_ptr()) }.is_null() {
                    break;
                }
            }
        });
        p.into()
    }
    #[cfg(windows)]
    {
        extern "system" {
            fn GetACP() -> u32;
        }
        text::encode(p, unsafe { GetACP() }).unwrap_or_else(|| p.into())
    }
}
fn rar_error(e: unrar::error::UnrarError, locked: bool) -> Error {
    use unrar::error::Code as C;
    match e.code {
        C::MissingPassword => need_password(),
        C::BadPassword => wrong_password(),
        C::BadData if locked => wrong_password(),
        C::EOpen => Error::Problem("분할 압축 파일의 일부가 없습니다. 모든 파일을 한 폴더에 넣어 주세요.".into()),
        C::UnknownFormat => Error::Problem("지원하지 않는 RAR 형식입니다.".into()),
        _ => damaged(),
    }
}
impl Rar {
    pub fn open(path: &Path, password: Option<&str>) -> Result<Self> {
        let first = unrar::Archive::new(path).first_part();
        let path = if first.is_file() { first } else { path.into() };
        let secret = password.map(rar_password);
        let archive = match &secret {
            Some(p) => unrar::Archive::with_password(&path, p),
            None => unrar::Archive::new(&path),
        };
        let list = archive.open_for_listing().map_err(|e| rar_error(e, password.is_some()))?;
        let locked_header = list.has_encrypted_headers();
        let mut items = vec![];
        for h in list {
            let h = h.map_err(|e| rar_error(e, locked_header))?;
            let mut item = Item::new(items.len(), text::item_path(&h.filename.to_string_lossy()), if h.is_directory() { Kind::Folder } else { Kind::File });
            item.size = Some(h.unpacked_size);
            item.modified = text::from_dos((h.file_time >> 16) as u16, h.file_time as u16);
            item.crc = (h.file_crc != 0).then_some(h.file_crc);
            item.encrypted = h.is_encrypted();
            if item.encrypted {
                item.encryption = "AES".into();
            }
            item.method = if h.method == 0x30 { "Store".into() } else { "RAR".into() };
            items.push(item);
        }
        Ok(Rar { path, items, locked_header, known: Default::default() })
    }
}

impl Archive for Rar {
    fn format(&self) -> String {
        "RAR".into()
    }
    fn items(&self) -> &[Item] {
        &self.items
    }
    fn password_fits(&self, password: &str) -> Result<Option<bool>> {
        if self.locked_header {
            return Ok(None);
        }
        let mut locked: Vec<&Item> = self.items.iter().filter(|i| i.encrypted).collect();
        locked.sort_by_key(|i| i.size);
        self.known.store(false, Relaxed);
        let fits = locked.is_empty()
            || locked.iter().take(5).any(|i| {
                let job = Job::new();
                self.extract(&[i.index], Some(password), &TestSink, &job).is_ok() && job.problem_count() == 0
            });
        self.known.store(fits, Relaxed);
        Ok(Some(fits))
    }
    fn extract(&self, picks: &[usize], password: Option<&str>, sink: &dyn Sink, job: &Job) -> Result<()> {
        job.start(picks.iter().map(|&i| self.items[i].size.unwrap_or(0)).sum());
        let mut next = 0; // in picks
        let mut intact = false;
        let secret = password.map(rar_password);
        'open: while next < picks.len() {
            let archive = match &secret {
                Some(p) => unrar::Archive::with_password(&self.path, p),
                None => unrar::Archive::new(&self.path),
            };
            let mut open = archive.open_for_processing().map_err(|e| rar_error(e, false))?;
            let mut at = 0;
            loop {
                let Some(file) = open.read_header().map_err(|e| rar_error(e, false))? else { break 'open };
                if next >= picks.len() {
                    break 'open;
                }
                job.check()?;
                if picks[next] != at {
                    at += 1;
                    open = file.skip().map_err(|e| rar_error(e, false))?;
                    continue;
                }
                at += 1;
                let item = &self.items[picks[next]];
                next += 1;
                let locked = item.encrypted && !intact;
                if item.encrypted && password.is_none() {
                    return Err(need_password());
                }
                let known = self.known.load(Relaxed);
                let tell = |e| match rar_error(e, locked && !known) {
                    Error::Password(_) if known => Error::Problem("다른 암호가 걸려 있습니다.".into()),
                    e => e,
                };
                let mut after = None;
                deliver(item, sink, job, |out| {
                    if item.size.unwrap_or(0) < 128 << 20 {
                        let (data, rest) = file.read().map_err(tell)?;
                        after = Some(rest);
                        for part in data.chunks(1 << 20) {
                            write_out(out, part)?;
                            job.advance(part.len() as u64)?;
                        }
                        return Ok(());
                    }
                    let temp = tempfile::NamedTempFile::new().map_err(volumes::disk_error)?;
                    after = Some(file.extract_to(temp.path()).map_err(tell)?);
                    pump(&mut File::open(temp.path())?, out, job, &mut crc32fast::Hasher::new()).map(|_| ())
                })?;
                match after {
                    Some(rest) => {
                        intact = true;
                        open = rest;
                    }
                    // not wanted or broken: the handle is gone with it
                    None => continue 'open,
                }
            }
        }
        for &i in &picks[next..] {
            job.problem(format!("{}: 파일이 잘렸습니다. 뒷부분이 없습니다.", self.items[i].path));
        }
        Ok(())
    }
}

pub struct Alz {
    path: PathBuf,
    items: Vec<Item>,
}
fn alz_error(e: unalz::AlzError) -> Error {
    use unalz::AlzError as E;
    match e {
        E::PasswordNotSet => need_password(),
        E::InvalidPassword => wrong_password(),
        E::NotAlzFile => Error::Problem("ALZ 파일이 아닙니다.".into()),
        E::Io(e) | E::CantOpenDestFile(e) | E::CantOpenFile(e) => e.into(),
        _ => damaged(),
    }
}
impl Alz {
    pub fn open(path: &Path) -> Result<Self> {
        // any part will do
        let mut path = path.to_path_buf();
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("alz")) {
            let first = path.with_extension("alz");
            if first.is_file() {
                path = first;
            }
        }
        let a = unalz::AlzArchive::open(&path).map_err(alz_error)?;
        if a.is_truncated() {
            return problem("파일이 잘렸거나 분할 압축 파일의 일부가 없습니다.");
        }
        let items = a
            .entries()
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let mut item = Item::new(i, text::item_path(&e.file_name), if e.is_directory() { Kind::Folder } else { Kind::File });
                item.size = Some(e.uncompressed_size);
                item.packed = Some(e.compressed_size);
                item.modified = text::from_dos((e.file_time_date >> 16) as u16, e.file_time_date as u16);
                item.crc = Some(e.file_crc);
                item.encrypted = e.is_encrypted();
                if item.encrypted {
                    item.encryption = "ZipCrypto".into();
                }
                item.method = format!("{:?}", e.compression_method);
                item
            })
            .collect();
        Ok(Alz { path, items })
    }
}

/// Writes for the crates that unpack ALZ and EGG: keeps our own errors on the way through theirs.
struct Through<'a> {
    out: &'a mut dyn Write,
    job: &'a Job,
    failure: Option<Error>,
}
impl Write for Through<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        match write_out(self.out, b).and_then(|_| self.job.advance(b.len() as u64)) {
            Ok(()) => Ok(b.len()),
            Err(e) => {
                self.failure = Some(e.clone());
                Err(e.into())
            }
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn through<E>(out: &mut dyn Write, job: &Job, work: impl FnOnce(&mut Through) -> std::result::Result<(), E>, tell: impl Fn(E) -> Error) -> Result<()> {
    let mut t = Through { out, job, failure: None };
    let done = work(&mut t);
    match t.failure {
        Some(e) => Err(e),
        None => done.map_err(tell),
    }
}

/// Whether a password that passes the check byte also unpacks something.
fn proves(a: &dyn Archive, password: &str) -> Result<Option<bool>> {
    let mut locked: Vec<&Item> = a.items().iter().filter(|i| i.encrypted && i.kind == Kind::File).collect();
    locked.sort_by_key(|i| i.packed);
    for i in locked.iter().take(3) {
        let job = Job::new();
        match a.extract(&[i.index], Some(password), &TestSink, &job) {
            Err(Error::Password(_)) => return Ok(Some(false)),
            Ok(()) if job.problem_count() == 0 => return Ok(Some(true)),
            _ => {}
        }
    }
    Ok(Some(locked.is_empty()))
}

impl Archive for Alz {
    fn format(&self) -> String {
        "ALZ".into()
    }
    fn items(&self) -> &[Item] {
        &self.items
    }
    fn password_fits(&self, password: &str) -> Result<Option<bool>> {
        proves(self, password)
    }
    fn extract(&self, picks: &[usize], password: Option<&str>, sink: &dyn Sink, job: &Job) -> Result<()> {
        job.start(picks.iter().map(|&i| self.items[i].size.unwrap_or(0)).sum());
        let mut a = unalz::AlzArchive::open(&self.path).map_err(alz_error)?;
        for &i in picks {
            deliver(&self.items[i], sink, job, |out| through(out, job, |t| a.extract_to(i, t, password).map(|_| ()), alz_error))?;
        }
        Ok(())
    }
}

pub struct Egg {
    path: PathBuf,
    items: Vec<Item>,
    solid: bool,
}
fn egg_error(e: unegg::EggError) -> Error {
    use unegg::EggError as E;
    match e {
        E::PasswordNotSet => need_password(),
        E::InvalidPassword => wrong_password(),
        E::NotEggFile => Error::Problem("EGG 파일이 아닙니다.".into()),
        E::NotFirstVolume => Error::Problem("첫 번째 분할 파일을 찾지 못했습니다.".into()),
        E::CantOpenFile(_) => Error::Problem("분할 압축 파일의 일부가 없습니다. 모든 파일을 한 폴더에 넣어 주세요.".into()),
        E::Io(e) | E::CantOpenDestFile(e) => e.into(),
        _ => damaged(),
    }
}
impl Egg {
    pub fn open(path: &Path) -> Result<Self> {
        let mut path = path.to_path_buf();
        let mut opened = unegg::EggArchive::open_path(&path);
        if matches!(opened, Err(unegg::EggError::NotFirstVolume)) {
            // name.vol3.egg -> name.vol1.egg
            let name = path.to_string_lossy().into_owned();
            if let Some(i) = name.to_lowercase().rfind(".vol") {
                path = format!("{}1.egg", &name[..i + 4]).into();
                opened = unegg::EggArchive::open_path(&path);
            }
        }
        let a = opened.map_err(egg_error)?;
        let solid = a.is_solid();
        let items = a
            .entries()
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let mut item = Item::new(i, text::item_path(&e.file_name), if e.is_directory() { Kind::Folder } else { Kind::File });
                item.size = Some(e.uncompressed_size);
                item.packed = (!solid).then(|| e.compressed_size());
                item.modified = e.modified_time().map(|t| t.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64));
                item.encrypted = e.is_encrypted();
                item.encryption = e.encrypt_info.as_ref().map_or(String::new(), |x| x.method.name().into());
                item.method = e.blocks.first().map_or(String::new(), |b| b.compression_method.name().into());
                item
            })
            .collect();
        Ok(Egg { path, items, solid })
    }
}

type Shared = Rc<RefCell<Option<Box<dyn Out>>>>;
/// The crate wants a writer of its own; the count goes to the job between the files.
struct Lent(Shared, Rc<Cell<u64>>, Rc<RefCell<Option<Error>>>);
impl Write for Lent {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.1.set(self.1.get() + b.len() as u64);
        if let Some(out) = self.0.borrow_mut().as_mut() {
            if let Err(e) = write_out(&mut **out, b) {
                *self.2.borrow_mut() = Some(e.clone());
                return Err(e.into());
            }
        }
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Archive for Egg {
    fn format(&self) -> String {
        "EGG".into()
    }
    fn items(&self) -> &[Item] {
        &self.items
    }
    fn password_fits(&self, password: &str) -> Result<Option<bool>> {
        proves(self, password)
    }
    fn extract(&self, picks: &[usize], password: Option<&str>, sink: &dyn Sink, job: &Job) -> Result<()> {
        let mut a = unegg::EggArchive::open_path(&self.path).map_err(egg_error)?;
        if !self.solid {
            job.start(picks.iter().map(|&i| self.items[i].size.unwrap_or(0)).sum());
            for &i in picks {
                deliver(&self.items[i], sink, job, |out| through(out, job, |t| a.extract_to(i, t, password).map(|_| ()), egg_error))?;
            }
            return Ok(());
        }
        // one stream for all: read once from its start
        job.start(self.items.iter().map(|i| i.size.unwrap_or(0)).sum());
        for &i in picks.iter().filter(|&&i| self.items[i].kind == Kind::Folder) {
            deliver(&self.items[i], sink, job, |_| Ok(()))?;
        }
        let (current, count, failure): (Shared, Rc<Cell<u64>>, Rc<RefCell<Option<Error>>>) = Default::default();
        let files: Vec<&Item> = self.items.iter().filter(|i| i.kind == Kind::File).collect();
        let mut at = 0;
        let done = a.extract_with(password, |_| {
            let mut step = || -> Result<Option<Box<dyn Write>>> {
                if let Some(out) = current.borrow_mut().take() {
                    out.close(true)?;
                }
                job.set_done(count.get());
                job.check()?;
                let item = files.get(at).ok_or_else(damaged)?;
                at += 1;
                if picks.binary_search(&item.index).is_err() {
                    return Ok(None);
                }
                job.set_current(&item.path);
                *current.borrow_mut() = sink.open(item)?;
                Ok(Some(Box::new(Lent(current.clone(), count.clone(), failure.clone()))))
            };
            step().map_err(|e| {
                *failure.borrow_mut() = Some(e.clone());
                unegg::EggError::Io(e.into())
            })
        });
        if let Some(out) = current.borrow_mut().take() {
            out.close(done.is_ok())?;
        }
        if let Err(e) = done {
            let e = failure.borrow_mut().take().unwrap_or_else(|| egg_error(e));
            job.item_failed(files.get(at.saturating_sub(1)).map_or("", |i| &i.path), e)?;
        }
        Ok(())
    }
}

pub struct Cab {
    path: PathBuf,
    items: Vec<Item>,
    names: Vec<String>,
}
impl Cab {
    pub fn open(path: &Path) -> Result<Self> {
        let c = cab::Cabinet::new(io::BufReader::new(File::open(path)?)).map_err(|_| damaged())?;
        let (mut items, mut names) = (vec![], vec![]);
        for folder in c.folder_entries() {
            for f in folder.file_entries() {
                let mut item = Item::new(items.len(), text::item_path(f.name()), Kind::File);
                item.size = Some(f.uncompressed_size() as u64);
                item.modified = f.datetime().and_then(|t| text::local(t.year(), t.month() as u32, t.day() as u32, t.hour() as u32, t.minute() as u32, t.second() as u32));
                item.method = match folder.compression_type() {
                    cab::CompressionType::None => "Store".into(),
                    cab::CompressionType::MsZip => "MSZIP".into(),
                    cab::CompressionType::Lzx(..) => "LZX".into(),
                    _ => "Quantum".into(),
                };
                items.push(item);
                names.push(f.name().to_string());
            }
        }
        Ok(Cab { path: path.into(), items, names })
    }
}
impl Archive for Cab {
    fn format(&self) -> String {
        "CAB".into()
    }
    fn items(&self) -> &[Item] {
        &self.items
    }
    fn extract(&self, picks: &[usize], _: Option<&str>, sink: &dyn Sink, job: &Job) -> Result<()> {
        job.start(picks.iter().map(|&i| self.items[i].size.unwrap_or(0)).sum());
        let mut c = cab::Cabinet::new(io::BufReader::new(File::open(&self.path)?)).map_err(|_| damaged())?;
        for &i in picks {
            deliver(&self.items[i], sink, job, |out| {
                let mut f = c.read_file(&self.names[i]).map_err(|_| damaged())?;
                let n = pump(&mut f, out, job, &mut crc32fast::Hasher::new()).map_err(|e| if e.is_local() { damaged() } else { e })?;
                if Some(n) == self.items[i].size { Ok(()) } else { Err(damaged()) }
            })?;
        }
        Ok(())
    }
}
