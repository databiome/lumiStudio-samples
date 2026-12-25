//! TAR in all its wrappings, and single packed files.

use crate::codec::{self, Wrap};
use crate::sources::Source;
use crate::types::*;
use crate::volumes::{VolumeWriter, Volumes};
use crate::{text, zipw::ZipOptions};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub struct TarArchive {
    volumes: Volumes,
    wrap: Wrap,
    items: Vec<Item>,
    /// the place of each among all entries, some of which are not shown
    order: Vec<usize>,
    page: u32,
}

/// The first bytes of what is inside.
pub fn is_tar(head: &[u8]) -> bool {
    if head.len() < 512 {
        return false;
    }
    if &head[257..262] == b"ustar" {
        return true;
    }
    // the oldest kind has no mark, only a checksum
    let told = std::str::from_utf8(&head[148..156]).ok().and_then(|s| u32::from_str_radix(s.trim_matches(['\0', ' ']), 8).ok());
    let sum: u32 = head[..512].iter().enumerate().map(|(i, &b)| if (148..156).contains(&i) { 32 } else { b as u32 }).sum();
    head[0] != 0 && told == Some(sum)
}

pub struct Counting<'a, R> {
    pub from: R,
    pub job: &'a Job,
}
impl<R: Read> Read for Counting<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.from.read(buf)?;
        self.job.advance(n as u64)?;
        Ok(n)
    }
}

impl TarArchive {
    pub fn open(path: &Path, wrap: Wrap, page: u32, job: &Job) -> Result<Self> {
        let volumes = Volumes::open(path)?;
        job.start(volumes.size);
        let mut names: Vec<Vec<u8>> = vec![];
        let mut links: Vec<Option<Vec<u8>>> = vec![];
        let mut items = vec![];
        let mut tar = tar::Archive::new(wrap.read(Counting { from: volumes.reader(), job })?);
        let mut broken = None;
        for entry in tar.entries()? {
            let e = match entry {
                Ok(e) => e,
                // what was listed until here can still be had
                Err(e) if !items.is_empty() && Error::from(io::Error::new(e.kind(), e.to_string())).is_local() => {
                    job.check()?;
                    broken = Some(e.to_string());
                    break;
                }
                Err(e) => return Err(match Error::from(e) { Error::Problem(_) => damaged(), e => e }),
            };
            let h = e.header();
            use tar::EntryType as T;
            let kind = match h.entry_type() {
                T::Directory => Kind::Folder,
                T::Symlink | T::Link => Kind::Link,
                T::Regular | T::Continuous | T::GNUSparse => Kind::File,
                T::XGlobalHeader => continue,
                _ => Kind::File,
            };
            let mut item = Item::new(items.len(), String::new(), kind);
            item.size = Some(if kind == Kind::File { e.size() } else { 0 });
            item.modified = h.mtime().ok().map(|t| t as i64);
            item.mode = h.mode().ok().map(|m| m & 0o7777);
            names.push(e.path_bytes().into_owned());
            links.push(e.link_name_bytes().map(|l| {
                let l = l.into_owned();
                // a hard link names an item, a symbolic one a place seen from its folder
                if h.entry_type() == T::Link {
                    let up = "../".repeat(e.path_bytes().iter().filter(|&&b| b == b'/').count());
                    [up.into_bytes(), l].concat()
                } else {
                    l
                }
            }));
            items.push(item);
        }
        if let Some(why) = broken {
            job.problem(format!("뒷부분을 읽지 못했습니다: {why}"));
        }
        let page = match page {
            0 => text::guess_page(names.iter().map(|n| &n[..])),
            p => p,
        };
        for ((item, name), link) in items.iter_mut().zip(&names).zip(links) {
            item.path = text::item_path(&text::decode(name, page));
            item.link = link.map(|l| text::decode(&l, page));
        }
        items.retain(|i| !i.path.is_empty() && i.path != ".");
        let order = items.iter().map(|i| i.index).collect();
        items.iter_mut().enumerate().for_each(|(n, i)| i.index = n);
        Ok(TarArchive { volumes, wrap, items, order, page })
    }
}

impl Archive for TarArchive {
    fn format(&self) -> String {
        if self.wrap == Wrap::None { "TAR".into() } else { format!("TAR.{}", self.wrap.name()) }
    }
    fn items(&self) -> &[Item] {
        &self.items
    }
    fn code_page(&self) -> u32 {
        self.page
    }
    fn extract(&self, picks: &[usize], _: Option<&str>, sink: &dyn Sink, job: &Job) -> Result<()> {
        let mut wanted = picks.iter().map(|&i| (self.order[i], &self.items[i])).peekable();
        job.start(picks.iter().map(|&i| self.items[i].size.unwrap_or(0)).sum());
        let mut tar = tar::Archive::new(self.wrap.read(self.volumes.reader())?);
        let mut at = 0;
        for entry in tar.entries()? {
            let Some(&(order, item)) = wanted.peek() else { break };
            job.check()?;
            let mut e = entry.map_err(|_| damaged())?;
            if e.header().entry_type() == tar::EntryType::XGlobalHeader {
                continue;
            }
            at += 1;
            if at - 1 < order {
                continue;
            }
            deliver(item, sink, job, |out| {
                let n = pump(&mut e, out, job, &mut crc32fast::Hasher::new())?;
                if Some(n) == item.size { Ok(()) } else { Err(Error::from(io::Error::from(io::ErrorKind::UnexpectedEof))) }
            })?;
            wanted.next();
        }
        for (_, left) in wanted {
            job.problem(format!("{}: 파일이 잘렸습니다. 뒷부분이 없습니다.", left.path));
        }
        Ok(())
    }
}

/// name.gz and the like: one file without a list.
pub struct Single {
    volumes: Volumes,
    wrap: Wrap,
    items: Vec<Item>,
}
impl Single {
    pub fn open(path: &Path, wrap: Wrap) -> Result<Self> {
        let volumes = Volumes::open(path)?;
        let name = path.file_stem().map_or("data".into(), |s| s.to_string_lossy().into_owned());
        let mut item = Item::new(0, text::composed(&name), Kind::File);
        item.size = None;
        item.packed = Some(volumes.size);
        item.modified = path.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64);
        item.method = wrap.name().into();
        Ok(Single { volumes, wrap, items: vec![item] })
    }
}
impl Archive for Single {
    fn format(&self) -> String {
        self.wrap.name().into()
    }
    fn items(&self) -> &[Item] {
        &self.items
    }
    fn extract(&self, picks: &[usize], _: Option<&str>, sink: &dyn Sink, job: &Job) -> Result<()> {
        if picks.is_empty() {
            return Ok(());
        }
        job.start(self.volumes.size);
        // progress by what is read: the size is not known
        let quiet = Job::new();
        deliver(&self.items[0], sink, job, |out| {
            let mut from = self.wrap.read(Counting { from: self.volumes.reader(), job })?;
            pump(&mut *from, out, &quiet, &mut crc32fast::Hasher::new()).map(|_| ()).map_err(|e| if e.is_local() { damaged() } else { e })
        })
    }
}

/// liblzma's own writer packs all it has when it is dropped, also after a stop; this one just ends.
struct Xz<'a> {
    stream: liblzma::stream::Stream,
    out: &'a mut VolumeWriter,
    buffer: Vec<u8>,
}
impl Xz<'_> {
    fn run(&mut self, mut data: &[u8], action: liblzma::stream::Action) -> Result<()> {
        let ending = matches!(action, liblzma::stream::Action::Finish);
        while !data.is_empty() || ending {
            let before = self.stream.total_in();
            self.buffer.clear();
            let status = self.stream.process_vec(data, &mut self.buffer, action).map_err(|e| Error::Problem(e.to_string()))?;
            data = &data[(self.stream.total_in() - before) as usize..];
            self.out.put(&self.buffer)?;
            if status == liblzma::stream::Status::StreamEnd {
                break;
            }
        }
        Ok(())
    }
}
impl Write for Xz<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.run(data, liblzma::stream::Action::Run)?;
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Packs what `write` puts into a pipe, on every core.
fn wrapped(out: &mut VolumeWriter, wrap: Wrap, o: &ZipOptions, write: impl FnOnce(&mut dyn Write) -> Result<()> + Send) -> Result<()> {
    match wrap {
        Wrap::None => write(out),
        Wrap::Xz => {
            let mut b = liblzma::stream::MtStreamBuilder::new();
            b.threads(o.threads.clamp(1, 32) as u32).preset(o.level.min(9)).check(liblzma::stream::Check::Crc64);
            let s = b.encoder().map_err(|e| Error::Problem(e.to_string()))?;
            let mut e = Xz { stream: s, out, buffer: Vec::with_capacity(1 << 18) };
            write(&mut e)?;
            e.run(&[], liblzma::stream::Action::Finish)
        }
        _ => {
            let (mut from, to) = io::pipe()?;
            std::thread::scope(|s| {
                let made = s.spawn(move || {
                    let mut to = io::BufWriter::with_capacity(1 << 20, to);
                    write(&mut to)?;
                    to.flush().map_err(Error::from)
                });
                let packed = codec::pack_stream(&mut from, out, wrap == Wrap::Zstd, o.level, o.threads);
                drop(from); // a writer that still waits gets an error
                let made = made.join().map_err(|_| Error::Problem("작업 스레드가 멈췄습니다.".into()))?;
                // the packer's failure is why the pipe broke
                packed.and(made)
            })
        }
    }
}

pub fn create(target: &Path, sources: &[Source], wrap: Wrap, o: &ZipOptions, limit: u64, job: &Job) -> Result<Vec<PathBuf>> {
    job.start(sources.iter().map(|s| s.size).sum());
    let mut out = VolumeWriter::create(target, limit)?;
    wrapped(&mut out, wrap, o, |to| {
        let mut tar = tar::Builder::new(to);
        for s in sources {
            job.check()?;
            job.set_current(&s.path);
            let mut h = tar::Header::new_gnu();
            h.set_mtime(s.modified.max(0) as u64);
            h.set_mode(s.mode.map_or(if s.kind == Kind::Folder { 0o755 } else { 0o644 }, |m| m & 0o7777));
            h.set_size(s.size);
            let done = match s.kind {
                Kind::Folder => {
                    h.set_entry_type(tar::EntryType::Directory);
                    tar.append_data(&mut h, format!("{}/", s.path), io::empty())
                }
                Kind::Link => {
                    h.set_entry_type(tar::EntryType::Symlink);
                    tar.append_link(&mut h, &s.path, s.link.as_deref().unwrap_or(""))
                }
                Kind::File => match File::open(&s.full) {
                    Err(e) => {
                        job.item_failed(&s.path, e.into())?;
                        continue;
                    }
                    Ok(f) => {
                        // a file that shrinks meanwhile would shift all that follows
                        let mut data = Exact { from: Counting { from: f, job }, left: s.size };
                        tar.append_data(&mut h, &s.path, &mut data)
                    }
                },
            };
            done?;
        }
        tar.finish()?;
        Ok(())
    })?;
    out.finish()
}

struct Exact<R> {
    from: R,
    left: u64,
}
impl<R: Read> Read for Exact<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let want = buf.len().min(self.left as usize);
        if want == 0 {
            return Ok(0);
        }
        let n = self.from.read(&mut buf[..want])?;
        if n == 0 {
            return Err(Error::Problem("읽는 동안 파일이 바뀌었습니다.".into()).into());
        }
        self.left -= n as u64;
        Ok(n)
    }
}

pub fn create_single(target: &Path, source: &Source, wrap: Wrap, o: &ZipOptions, limit: u64, job: &Job) -> Result<Vec<PathBuf>> {
    job.start(source.size);
    job.set_current(&source.path);
    let mut f = Counting { from: File::open(&source.full)?, job };
    let mut out = VolumeWriter::create(target, limit)?;
    if wrap == Wrap::Xz {
        wrapped(&mut out, wrap, o, |to| pump(&mut f, to, &Job::new(), &mut crc32fast::Hasher::new()).map(|_| ()))?;
    } else {
        codec::pack_stream(&mut f, &mut out, wrap == Wrap::Zstd, o.level, o.threads)?;
    }
    out.finish()
}

/// The unpacked start of a wrapped file.
pub fn peek(v: &Volumes, wrap: Wrap, n: usize) -> Vec<u8> {
    let mut head = vec![0; n];
    let mut r = v.reader();
    let got = r.seek(SeekFrom::Start(0)).map_err(Error::from).and_then(|_| Ok(codec::fill(&mut *wrap.read(r)?, &mut head)?)).unwrap_or(0);
    head.truncate(got);
    head
}
