//! Archives in several files. The parts look like one stream; ZIP's own naming (name.z01 ... name.zip) and plain cuts
//! (name.7z.001 ...).

use crate::types::*;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn split_ext(path: &Path) -> (String, String) {
    let s = path.to_string_lossy().into_owned();
    match s.rfind('.') {
        Some(i) if !s[i..].contains(['/', '\\']) => (s[..i].into(), s[i + 1..].into()),
        _ => (s, String::new()),
    }
}
fn number(ext: &str) -> Option<u32> {
    (ext.len() >= 3 && ext.bytes().all(|b| b.is_ascii_digit())).then(|| ext.parse().ok())?
}
fn z_number(ext: &str) -> Option<u32> {
    let rest = ext.strip_prefix(['z', 'Z'])?;
    (rest.len() >= 2 && rest.bytes().all(|b| b.is_ascii_digit())).then(|| rest.parse().ok())?
}

/// Every part of an archive, given any of them, first to last.
pub fn parts_of(path: &Path) -> Vec<PathBuf> {
    let (stem, ext) = split_ext(path);
    if number(&ext).is_some() {
        let mut parts = vec![];
        for i in 1.. {
            let p = PathBuf::from(format!("{stem}.{i:0w$}", w = ext.len()));
            if !p.is_file() {
                break;
            }
            parts.push(p);
        }
        if !parts.is_empty() {
            return parts;
        }
    }
    let last = if z_number(&ext).is_some() {
        ["zip", "ZIP", "exe"].iter().map(|e| PathBuf::from(format!("{stem}.{e}"))).find(|p| p.is_file())
    } else if ext.eq_ignore_ascii_case("zip") || ext.eq_ignore_ascii_case("exe") {
        Some(path.to_path_buf())
    } else {
        None
    };
    if let Some(last) = last {
        let mut parts = vec![];
        for i in 1.. {
            let lower = PathBuf::from(format!("{stem}.z{i:02}"));
            let upper = PathBuf::from(format!("{stem}.Z{i:02}"));
            match [lower, upper].into_iter().find(|p| p.is_file()) {
                Some(p) => parts.push(p),
                None => break,
            }
        }
        parts.push(last);
        return parts;
    }
    vec![path.to_path_buf()]
}

/// The part a user means when a later one was picked.
pub fn main_part(path: &Path) -> PathBuf {
    let parts = parts_of(path);
    let zip = parts.last().is_some_and(|p| number(&split_ext(p).1).is_none());
    if zip { parts.last().cloned() } else { parts.first().cloned() }.unwrap_or_else(|| path.into())
}

#[derive(Clone)]
pub struct Volumes {
    parts: Arc<Vec<(PathBuf, u64, u64)>>,
    pub size: u64,
}

impl Volumes {
    pub fn open(path: &Path) -> Result<Self> {
        Self::of(&parts_of(path))
    }
    pub fn of(paths: &[PathBuf]) -> Result<Self> {
        let mut size = 0;
        let mut parts = vec![];
        for p in paths {
            let meta = fs::metadata(p)?;
            if meta.is_dir() {
                return problem("압축 파일이 아니라 폴더입니다.");
            }
            parts.push((p.clone(), size, meta.len()));
            size += meta.len();
        }
        Ok(Volumes { parts: Arc::new(parts), size })
    }
    pub fn count(&self) -> usize {
        self.parts.len()
    }
    pub fn start_of(&self, part: usize) -> Option<u64> {
        self.parts.get(part).map(|p| p.1)
    }
    pub fn reader(&self) -> VolumeReader {
        VolumeReader { volumes: self.clone(), at: 0, file: None }
    }
}

pub struct VolumeReader {
    volumes: Volumes,
    at: u64,
    /// the open part and where its file stands
    file: Option<(usize, File, u64)>,
}

impl Read for VolumeReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.at >= self.volumes.size || buf.is_empty() {
            return Ok(0);
        }
        let parts = &self.volumes.parts;
        let i = parts.partition_point(|p| p.1 + p.2 <= self.at);
        let (path, start, len) = &parts[i];
        let inside = self.at - start;
        if self.file.as_ref().map(|f| f.0) != Some(i) {
            self.file = Some((i, File::open(path)?, 0));
        }
        let (_, file, stands) = self.file.as_mut().unwrap();
        if *stands != inside {
            file.seek(SeekFrom::Start(inside))?;
        }
        let want = buf.len().min((len - inside) as usize);
        let n = file.read(&mut buf[..want])?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        *stands = inside + n as u64;
        self.at += n as u64;
        Ok(n)
    }
}
impl Seek for VolumeReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let at = match to {
            SeekFrom::Start(p) => p as i64,
            SeekFrom::End(d) => self.volumes.size as i64 + d,
            SeekFrom::Current(d) => self.at as i64 + d,
        };
        if at < 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.at = at as u64;
        Ok(self.at)
    }
}

/// Writes an archive under temporary names and gives the parts their real ones at the end.
pub struct VolumeWriter {
    target: PathBuf,
    limit: u64,
    /// (temporary path, bytes in it)
    parts: Vec<(PathBuf, u64)>,
    file: Option<io::BufWriter<File>>,
    pub at: u64,
    /// an existing file is written behind its end: nothing is renamed, a failure cuts it back
    append: Option<u64>,
    finished: bool,
}

fn temp_name(target: &Path, part: usize) -> PathBuf {
    let mut s = target.as_os_str().to_owned();
    s.push(if part == 0 { ".biozip.tmp".to_string() } else { format!(".{part}.biozip.tmp") });
    s.into()
}
pub fn disk_error(e: io::Error) -> Error {
    match Error::from(e) {
        Error::Problem(t) => Error::Disk(format!("쓰지 못했습니다: {t}")),
        other => other,
    }
}

impl VolumeWriter {
    /// `limit` 0: not split
    pub fn create(target: &Path, limit: u64) -> Result<Self> {
        if limit != 0 && limit < 65536 {
            return problem("분할 크기는 64KB보다 커야 합니다.");
        }
        let mut w = VolumeWriter {
            target: target.into(),
            limit,
            parts: vec![],
            file: None,
            at: 0,
            append: None,
            finished: false,
        };
        w.next_part()?;
        Ok(w)
    }
    pub fn append(target: &Path) -> Result<Self> {
        let mut f = OpenOptions::new().read(true).write(true).open(target).map_err(disk_error)?;
        let size = f.seek(SeekFrom::End(0))?;
        Ok(VolumeWriter {
            target: target.into(),
            limit: 0,
            parts: vec![(target.into(), size)],
            file: Some(io::BufWriter::with_capacity(1 << 18, f)),
            at: size,
            append: Some(size),
            finished: false,
        })
    }
    fn next_part(&mut self) -> Result<()> {
        if let Some(mut f) = self.file.take() {
            f.flush().map_err(disk_error)?;
        }
        let path = temp_name(&self.target, self.parts.len());
        let f = OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&path).map_err(disk_error)?;
        self.file = Some(io::BufWriter::with_capacity(1 << 18, f));
        self.parts.push((path, 0));
        Ok(())
    }
    pub fn split(&self) -> bool {
        self.limit != 0
    }
    /// (part, offset in it) of what is written next
    pub fn place(&self) -> (usize, u64) {
        (self.parts.len() - 1, self.parts.last().unwrap().1)
    }
    /// Headers must not be cut: starts a new part when `size` does not fit into this one.
    pub fn reserve(&mut self, size: u64) -> Result<()> {
        if self.limit != 0 && self.place().1 > 0 && self.place().1 + size > self.limit {
            self.next_part()?;
        }
        Ok(())
    }
    pub fn put(&mut self, mut data: &[u8]) -> Result<()> {
        while !data.is_empty() {
            let used = self.place().1;
            if self.limit != 0 && used >= self.limit {
                self.next_part()?;
                continue;
            }
            let n = if self.limit == 0 { data.len() } else { data.len().min((self.limit - used) as usize) };
            self.file.as_mut().unwrap().write_all(&data[..n]).map_err(disk_error)?;
            self.parts.last_mut().unwrap().1 += n as u64;
            self.at += n as u64;
            data = &data[n..];
        }
        Ok(())
    }
    /// Overwrites something written before; it lies in one part.
    pub fn patch(&mut self, (part, offset): (usize, u64), data: &[u8]) -> Result<()> {
        if part + 1 == self.parts.len() {
            let end = self.parts[part].1;
            let f = self.file.as_mut().unwrap();
            f.seek(SeekFrom::Start(offset)).map_err(disk_error)?;
            f.write_all(data).map_err(disk_error)?;
            f.seek(SeekFrom::Start(end)).map_err(disk_error)?;
        } else {
            let mut f = OpenOptions::new().write(true).open(&self.parts[part].0).map_err(disk_error)?;
            f.seek(SeekFrom::Start(offset)).map_err(disk_error)?;
            f.write_all(data).map_err(disk_error)?;
        }
        Ok(())
    }
    /// Takes back what was written since `place`; false when that is in an earlier part.
    pub fn rewind(&mut self, (part, offset): (usize, u64)) -> Result<bool> {
        if part + 1 != self.parts.len() {
            return Ok(false);
        }
        let f = self.file.as_mut().unwrap();
        f.flush().map_err(disk_error)?;
        f.get_mut().set_len(offset).map_err(disk_error)?;
        f.seek(SeekFrom::Start(offset)).map_err(disk_error)?;
        self.at -= self.parts[part].1 - offset;
        self.parts[part].1 = offset;
        Ok(true)
    }
    /// Real names; the last part of a split ZIP is name.zip.
    pub fn finish(mut self) -> Result<Vec<PathBuf>> {
        let mut f = self.file.take().unwrap();
        f.flush().map_err(disk_error)?;
        f.get_ref().sync_data().map_err(disk_error)?;
        drop(f);
        self.finished = true;
        if self.append.is_some() {
            return Ok(vec![self.target.clone()]);
        }
        let (stem, ext) = split_ext(&self.target);
        let zip = ["zip", "exe"].contains(&ext.to_ascii_lowercase().as_str());
        let count = self.parts.len();
        let mut names = vec![];
        for (i, (temp, _)) in self.parts.iter().enumerate() {
            let real = match () {
                _ if self.limit == 0 || (zip && i + 1 == count) => self.target.clone(),
                _ if zip => format!("{stem}.z{:02}", i + 1).into(),
                _ => format!("{}.{:03}", self.target.display(), i + 1).into(),
            };
            fs::rename(temp, &real).map_err(disk_error)?;
            names.push(real);
        }
        if self.limit != 0 {
            // a part left from an earlier, longer archive would be taken for one of this
            let after = if zip { format!("{stem}.z{count:02}") } else { format!("{}.{:03}", self.target.display(), count + 1) };
            let _ = fs::remove_file(after);
        }
        Ok(names)
    }
}

impl Drop for VolumeWriter {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        if let Some(size) = self.append {
            if let Some(f) = self.file.take() {
                let (f, _) = f.into_parts();
                let _ = f.set_len(size);
            }
            return;
        }
        self.file = None;
        for (p, _) in &self.parts {
            let _ = fs::remove_file(p);
        }
    }
}

impl Write for VolumeWriter {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.put(b)?;
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// For formats that need to go back in one file; it is cut into parts afterwards.
pub fn write_whole(target: &Path, limit: u64, job: &Job, work: impl FnOnce(File) -> Result<()>) -> Result<Vec<PathBuf>> {
    let temp = temp_name(target, 0);
    struct Guard(PathBuf);
    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }
    let _guard = Guard(temp.clone());
    let f = OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&temp).map_err(disk_error)?;
    work(f)?;
    if limit == 0 {
        fs::rename(&temp, target).map_err(disk_error)?;
        return Ok(vec![target.into()]);
    }
    let whole = temp.with_extension("whole");
    fs::rename(&temp, &whole).map_err(disk_error)?;
    let _whole = Guard(whole.clone());
    let mut from = File::open(&whole)?;
    job.start(from.metadata()?.len());
    let mut to = VolumeWriter::create(target, limit)?;
    pump(&mut from, &mut to, job, &mut crc32fast::Hasher::new())?;
    to.finish()
}
