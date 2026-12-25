//! 7Z, over sevenz-rust2.

use crate::sources::Source;
use crate::types::*;
use crate::volumes::{self, Volumes};
use crate::{text, zipw::ZipOptions};
use sevenz_rust2 as sz;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub struct SevenZip {
    volumes: Volumes,
    archive: sz::Archive,
    items: Vec<Item>,
    locked_header: bool,
}

fn told(e: sz::Error, password: bool) -> Error {
    match e {
        sz::Error::PasswordRequired => need_password(),
        sz::Error::MaybeBadPassword(_) => wrong_password(),
        sz::Error::Io(e, _) | sz::Error::FileOpen(e, _) => match Error::from(e) {
            Error::Problem(_) if password => wrong_password(),
            e => e,
        },
        sz::Error::ChecksumVerificationFailed | sz::Error::NextHeaderCrcMismatch if password => wrong_password(),
        sz::Error::UnsupportedCompressionMethod(m) => Error::Problem(format!("지원하지 않는 압축 방식입니다: {m}")),
        sz::Error::BadSignature(_) => Error::Problem("7Z 파일이 아닙니다.".into()),
        // rubbish does not even start as packed data
        _ if password => wrong_password(),
        _ => damaged(),
    }
}

impl SevenZip {
    pub fn open(path: &Path, password: Option<&str>) -> Result<Self> {
        let volumes = Volumes::open(&volumes::main_part(path))?;
        let mut r = volumes.reader();
        let secret = |p: Option<&str>| p.map_or(sz::Password::empty(), sz::Password::new);
        // first without: whether the list itself is locked
        let (archive, locked_header) = match sz::Archive::read(&mut r, &secret(None)) {
            Ok(a) => (a, false),
            Err(first) => {
                let locked = matches!(first, sz::Error::PasswordRequired | sz::Error::MaybeBadPassword(_));
                if !locked {
                    return Err(told(first, false));
                }
                let p = password.ok_or_else(need_password)?;
                r.seek(SeekFrom::Start(0))?;
                (sz::Archive::read(&mut r, &secret(Some(p))).map_err(|_| wrong_password())?, true)
            }
        };
        let items = archive
            .files
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let mode = (f.has_windows_attributes && f.windows_attributes & 0x8000 != 0).then_some(f.windows_attributes >> 16);
                let kind = match mode.map(|m| m & 0xf000) {
                    Some(0xa000) => Kind::Link,
                    _ if f.is_directory => Kind::Folder,
                    _ => Kind::File,
                };
                let mut item = Item::new(i, text::item_path(&f.name), kind);
                item.size = Some(f.size);
                item.modified = f.has_last_modified_date.then(|| text::from_filetime(f.last_modified_date.into())).flatten();
                item.crc = f.has_crc.then_some(f.crc as u32);
                item.encrypted = archive.is_file_encrypted(i) && f.has_stream;
                if item.encrypted {
                    item.encryption = "AES-256".into();
                }
                item.mode = mode.map(|m| m & 0o7777);
                let block = archive.stream_map.file_block_index.get(i).copied().flatten().and_then(|b| archive.blocks.get(b));
                item.method = block
                    .and_then(|b| {
                        b.coders.iter().filter_map(|c| sz::EncoderMethod::by_id(c.encoder_method_id())).map(|m| m.name()).find(|n| !n.contains("AES"))
                    })
                    .unwrap_or("")
                    .into();
                item
            })
            .collect();
        Ok(SevenZip { volumes, archive, items, locked_header })
    }
}

impl Archive for SevenZip {
    fn format(&self) -> String {
        "7Z".into()
    }
    fn items(&self) -> &[Item] {
        &self.items
    }
    fn password_fits(&self, password: &str) -> Result<Option<bool>> {
        if self.locked_header {
            return Ok(None);
        }
        // the smallest file of the first block tells: reading its start is enough only with the checksum
        let Some(first) = self.items.iter().filter(|i| i.encrypted).min_by_key(|i| i.index) else { return Ok(Some(true)) };
        if first.size.unwrap_or(0) > 64 << 20 {
            return Ok(None);
        }
        match self.extract(&[first.index], Some(password), &TestSink, &Job::new()) {
            Err(Error::Password(_)) => Ok(Some(false)),
            _ => Ok(Some(true)),
        }
    }
    fn extract(&self, picks: &[usize], password: Option<&str>, sink: &dyn Sink, job: &Job) -> Result<()> {
        let wanted: std::collections::HashSet<usize> = picks.iter().copied().collect();
        // what is in front of a wanted file in its block has to be unpacked too
        let mut last = vec![None; self.archive.blocks.len()];
        for &i in picks {
            if let Some(b) = self.archive.stream_map.file_block_index[i] {
                last[b] = last[b].max(Some(i));
            }
        }
        let before = |i: usize| self.archive.stream_map.file_block_index[i].is_some_and(|b| Some(i) <= last[b]);
        job.start((0..self.items.len()).filter(|&i| before(i)).map(|i| self.items[i].size.unwrap_or(0)).sum());
        for &i in picks.iter().filter(|&&i| !self.archive.files[i].has_stream) {
            deliver(&self.items[i], sink, job, |_| Ok(()))?;
        }
        let secret = password.map_or(sz::Password::empty(), sz::Password::new);
        for (b, end) in last.iter().enumerate() {
            let Some(end) = *end else { continue };
            let locked = self.items[end].encrypted;
            if locked && password.is_none() {
                return Err(need_password());
            }
            let mut r = self.volumes.reader();
            let decoder = sz::BlockDecoder::new(cores().min(16) as u32, b, &self.archive, &secret, &mut r);
            let mut i = self.archive.stream_map.block_first_file_index[b];
            let mut intact = false;
            let mut fatal: Option<Error> = None;
            let done = decoder.for_each_entries(&mut |f: &sz::ArchiveEntry, data: &mut dyn Read| {
                // every entry of the block, in order
                let at = i;
                i += 1;
                if at > end {
                    return Ok(false);
                }
                if !f.has_stream || at >= self.items.len() {
                    return Ok(true);
                }
                let item = &self.items[at];
                let mut failed = false;
                let outcome = if !wanted.contains(&at) {
                    pump(data, &mut io::sink(), job, &mut crc32fast::Hasher::new()).map(|_| ())
                } else {
                    let mut work = |out: &mut dyn io::Write| -> Result<()> {
                        let mut crc = crc32fast::Hasher::new();
                        let n = pump(data, out, job, &mut crc).map_err(|e| {
                            failed = e.is_local();
                            if failed && locked && !intact { wrong_password() } else { e }
                        })?;
                        if n != f.size || item.crc.is_some_and(|c| c != crc.finalize()) {
                            failed = true;
                            // a wrong password unpacks to rubbish
                            return Err(if locked && !intact { wrong_password() } else { damaged() });
                        }
                        Ok(())
                    };
                    if item.kind == Kind::Link {
                        let mut target = vec![];
                        work(&mut target).and_then(|_| sink.link(item, &String::from_utf8_lossy(&target)))
                    } else {
                        deliver(item, sink, job, work)
                    }
                };
                match outcome {
                    Ok(()) if !failed => {
                        intact = true;
                        Ok(true)
                    }
                    // the rest of the block depends on it
                    Ok(()) => Err(sz::Error::Other("".into())),
                    Err(e) => {
                        fatal = Some(e.clone());
                        Err(sz::Error::Io(e.into(), "".into()))
                    }
                }
            });
            if let Err(e) = done {
                match fatal {
                    Some(e) if !e.is_local() => return Err(e),
                    _ => match told(e, locked && !intact) {
                        e if e.is_local() => {
                            for &k in picks.iter().filter(|&&k| k >= i.saturating_sub(1) && k <= end && self.archive.stream_map.file_block_index[k] == Some(b)) {
                                let path = &self.items[k].path;
                                if !job.problems().iter().any(|p| p.starts_with(&format!("{path}: "))) {
                                    job.problem(format!("{path}: {e}"));
                                }
                            }
                        }
                        e => return Err(e),
                    },
                }
            }
        }
        Ok(())
    }
}

/// A file opened when its turn comes, counted for the progress.
struct Lazy<'a> {
    path: &'a Path,
    file: Option<File>,
    left: u64,
    job: &'a Job,
}
impl Read for Lazy<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 {
            return Ok(0);
        }
        if self.file.is_none() {
            self.job.set_current(&self.path.to_string_lossy());
            self.file = Some(File::open(self.path)?);
        }
        let want = buf.len().min(self.left as usize);
        let n = self.file.as_mut().unwrap().read(&mut buf[..want])?;
        if n == 0 && want > 0 {
            return Err(Error::Problem(format!("{}: 읽는 동안 파일이 바뀌었습니다.", self.path.display())).into());
        }
        self.left -= n as u64;
        if self.left == 0 {
            self.file = None;
        }
        self.job.advance(n as u64)?;
        Ok(n)
    }
}

fn entry(s: &Source) -> sz::ArchiveEntry {
    let mut e = if s.kind == Kind::Folder { sz::ArchiveEntry::new_directory(&s.path) } else { sz::ArchiveEntry::new_file(&s.path) };
    if let Ok(t) = u64::try_from((s.modified + 11_644_473_600) as i128 * 10_000_000) {
        e.has_last_modified_date = true;
        e.last_modified_date = t.into();
    }
    e.has_windows_attributes = true;
    e.windows_attributes = s.attributes | if s.kind == Kind::Folder { 0x10 } else { 0x20 };
    if let Some(m) = s.mode {
        e.windows_attributes |= 0x8000 | m << 16;
    }
    e
}

pub fn create(target: &Path, sources: &[Source], o: &ZipOptions, limit: u64, job: &Job) -> Result<Vec<PathBuf>> {
    // a file that cannot be read would spoil its whole block: found out before
    let mut good: Vec<&Source> = vec![];
    for s in sources {
        match if s.kind == Kind::File && s.size > 0 { File::open(&s.full).map(|_| ()) } else { Ok(()) } {
            Ok(()) => good.push(s),
            Err(e) => job.item_failed(&s.path, e.into())?,
        }
    }
    // files alike next to each other pack better
    good.sort_by_cached_key(|s| (s.kind == Kind::File, s.path.rsplit_once('.').map(|x| x.1.to_lowercase()).filter(|e| !e.contains('/')), s.path.clone()));
    let total: u64 = good.iter().map(|s| s.size).sum();
    job.start(total);
    volumes::write_whole(target, limit, job, |file| {
        let bad = |e: sz::Error| match e {
            _ if job.is_cancelled() => Error::Cancelled,
            sz::Error::Io(e, _) => Error::from(e),
            e => Error::Problem(e.to_string()),
        };
        let mut w = sz::ArchiveWriter::new(io::BufWriter::with_capacity(1 << 18, file)).map_err(bad)?;
        let mut methods = vec![];
        if let Some(p) = &o.password {
            methods.push(sz::encoder_options::AesEncoderOptions::new(sz::Password::new(p)).into());
        }
        if o.level == 0 {
            methods.push(sz::EncoderMethod::COPY.into());
        } else {
            let threads = o.threads.clamp(1, 16) as u32;
            let lzma = if total > 4 << 20 && threads > 1 {
                sz::encoder_options::Lzma2Options::from_level_mt(o.level, threads, 16 << 20)
            } else {
                sz::encoder_options::Lzma2Options::from_level(o.level)
            };
            let mut lzma = lzma;
            lzma.set_cancellation(job.stop_flag());
            methods.push(lzma.into());
        }
        w.set_content_methods(methods);
        w.set_encrypt_header(o.password.is_some());
        let mut block: Vec<&Source> = vec![];
        let mut held = 0;
        let flush = |w: &mut sz::ArchiveWriter<_>, block: &mut Vec<&Source>| -> Result<()> {
            let entries = block.iter().map(|s| entry(s)).collect();
            let readers = block.iter().map(|s| sz::SourceReader::from(Lazy { path: &s.full, file: None, left: s.size, job })).collect();
            w.push_archive_entries(entries, readers).map_err(bad)?;
            block.clear();
            Ok(())
        };
        for s in good {
            if s.kind == Kind::Folder || (s.kind == Kind::File && s.size == 0) {
                w.push_archive_entry::<&[u8]>(entry(s), None).map_err(bad)?;
            } else if s.kind == Kind::Link {
                w.push_archive_entry(entry(s), Some(s.link.as_deref().unwrap_or("").as_bytes())).map_err(bad)?;
            } else {
                held += s.size;
                block.push(s);
                // solid, but one file can still be had without unpacking everything
                if held > 256 << 20 {
                    flush(&mut w, &mut block)?;
                    held = 0;
                }
            }
        }
        if !block.is_empty() {
            flush(&mut w, &mut block)?;
        }
        let mut out = w.finish().map_err(volumes::disk_error)?;
        io::Write::flush(&mut out).map_err(volumes::disk_error)
    })
}
