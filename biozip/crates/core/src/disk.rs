//! Extracted files on their way to the disk: written under a temporary name, put in place when whole, never outside of
//! the folder they belong to, and nothing overwritten that the user did not agree to.

#![allow(deprecated)] // filetime points to functions of a newer standard library than this needs

use crate::text::{mail_name, safe_path};
use crate::types::*;
use crate::volumes::disk_error;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

pub struct DiskSink<'a> {
    root: PathBuf,
    /// left out of the paths, with '/' at its end
    base: String,
    policy: Mutex<OnConflict>,
    skip_same: bool,
    mail_back: bool,
    job: &'a Job,
    /// what tells that the archive came from the internet: the files get it too
    mark: Option<Arc<Vec<u8>>>,
    /// targets of this job, without case, and the item they are for
    made: Mutex<HashMap<String, usize>>,
    links: Mutex<Vec<(PathBuf, String, String)>>,
    folders: Mutex<Vec<(PathBuf, i64)>>,
    same: Arc<AtomicUsize>,
    pub skipped: AtomicUsize,
}

#[cfg(windows)]
fn read_mark(path: &Path) -> Option<Vec<u8>> {
    let mut s = path.as_os_str().to_owned();
    s.push(":Zone.Identifier");
    fs::read(s).ok()
}
#[cfg(windows)]
fn write_mark(path: &Path, mark: &[u8]) {
    let mut s = path.as_os_str().to_owned();
    s.push(":Zone.Identifier");
    let _ = fs::write(s, mark);
}
#[cfg(target_os = "macos")]
fn read_mark(path: &Path) -> Option<Vec<u8>> {
    xattr::get(path, "com.apple.quarantine").ok().flatten()
}
#[cfg(target_os = "macos")]
fn write_mark(path: &Path, mark: &[u8]) {
    let _ = xattr::set(path, "com.apple.quarantine", mark);
}
#[cfg(not(any(windows, target_os = "macos")))]
fn read_mark(_: &Path) -> Option<Vec<u8>> {
    None
}
#[cfg(not(any(windows, target_os = "macos")))]
fn write_mark(_: &Path, _: &[u8]) {}

pub(crate) fn copy_mark(from: &Path, to: &Path) {
    if let Some(m) = read_mark(from) {
        write_mark(to, &m);
    }
}

/// 'name (2).ext': the first that is free.
pub fn free_name(path: &Path, taken: impl Fn(&Path) -> bool) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let ext = path.extension().map_or(String::new(), |e| format!(".{}", e.to_string_lossy()));
    (2..).map(|n| path.with_file_name(format!("{stem} ({n}){ext}"))).find(|p| fs::symlink_metadata(p).is_err() && !taken(p)).unwrap()
}

fn key(p: &Path) -> String {
    p.to_string_lossy().to_lowercase()
}

pub(crate) fn crc_of(path: &Path, job: &Job) -> Result<u32> {
    let mut f = File::open(path)?;
    let mut crc = crc32fast::Hasher::new();
    let mut buf = vec![0; 1 << 18];
    loop {
        job.check()?;
        match f.read(&mut buf)? {
            0 => return Ok(crc.finalize()),
            n => crc.update(&buf[..n]),
        }
    }
}

impl<'a> DiskSink<'a> {
    pub fn new(root: &Path, base: &str, policy: OnConflict, archive: &Path, job: &'a Job) -> Result<Self> {
        let root = std::path::absolute(root)?;
        fs::create_dir_all(&root).map_err(disk_error)?;
        Ok(DiskSink {
            root,
            base: if base.is_empty() { String::new() } else { format!("{base}/") },
            policy: Mutex::new(policy),
            skip_same: true,
            mail_back: false,
            job,
            mark: read_mark(archive).map(Arc::new),
            made: Mutex::default(),
            links: Mutex::default(),
            folders: Mutex::default(),
            same: Arc::default(),
            skipped: AtomicUsize::new(0),
        })
    }
    pub fn skip_same(mut self, on: bool) -> Self {
        self.skip_same = on;
        self
    }
    pub fn mail_back(mut self, on: bool) -> Self {
        self.mail_back = on;
        self
    }
    fn target(&self, item: &Item) -> Result<PathBuf> {
        let path = item.path.strip_prefix(&self.base).unwrap_or(&item.path);
        let path = if self.mail_back && item.kind == Kind::File { mail_name(path, true) } else { path.into() };
        let safe = safe_path(&path);
        if safe.as_os_str().is_empty() {
            return problem("쓸 수 없는 이름입니다.");
        }
        Ok(self.root.join(safe))
    }
    fn folder_for(&self, path: &Path) -> Result<()> {
        let folder = path.parent().unwrap_or(&self.root);
        fs::create_dir_all(folder).map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists | io::ErrorKind::NotADirectory => Error::Problem("같은 이름의 파일이 있어 폴더를 만들 수 없습니다.".into()),
            _ => disk_error(e),
        })
    }
    fn unchanged(&self, item: &Item, path: &Path) -> bool {
        self.skip_same
            && fs::metadata(path).is_ok_and(|m| m.is_file() && Some(m.len()) == item.size)
            // an empty file needs no checksum
            && (item.size == Some(0) || (item.crc.is_some() && crc_of(path, self.job).ok() == item.crc))
    }

    /// Links and the times of folders: when all files are there, so that nothing is written through a link.
    pub fn finish(&self) -> Result<()> {
        for (path, target, name) in self.links.lock().unwrap().drain(..) {
            if let Err(e) = self.make_link(&path, &target) {
                self.job.item_failed(&name, e)?;
            }
        }
        let mut folders = std::mem::take(&mut *self.folders.lock().unwrap());
        folders.sort_by_key(|f| std::cmp::Reverse(f.0.components().count()));
        for (p, t) in folders {
            let _ = filetime::set_file_mtime(p, filetime::FileTime::from_unix_time(t, 0));
        }
        match self.same.load(Relaxed) {
            0 => {}
            n => self.job.note(format!("내용이 같은 파일 {n}개는 건너뛰었습니다.")),
        }
        Ok(())
    }

    fn make_link(&self, path: &Path, target: &str) -> Result<()> {
        // where it leads, seen from the root
        let mut depth = path.parent().and_then(|p| p.strip_prefix(&self.root).ok()).map_or(0, |p| p.components().count()) as i64;
        for c in Path::new(target).components() {
            match c {
                Component::ParentDir => depth -= 1,
                Component::Normal(_) => depth += 1,
                Component::CurDir => {}
                _ => depth = -1,
            }
            if depth < 0 {
                return problem(format!("폴더 밖을 가리키는 링크라 만들지 않았습니다 ({target})."));
            }
        }
        #[cfg(unix)]
        {
            self.folder_for(path)?;
            if fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
                fs::remove_file(path).map_err(disk_error)?;
            }
            std::os::unix::fs::symlink(target, path).map_err(|e| Error::Problem(format!("링크를 만들지 못했습니다: {}", Error::from(e))))
        }
        #[cfg(not(unix))]
        {
            let _ = path;
            problem("링크는 풀지 않습니다.")
        }
    }
}

impl Sink for DiskSink<'_> {
    fn folder(&self, item: &Item) -> Result<()> {
        if format!("{}/", item.path) == self.base {
            return Ok(());
        }
        let path = self.target(item)?;
        self.folder_for(&path.join("x"))?;
        if let Some(t) = item.modified {
            self.folders.lock().unwrap().push((path, t));
        }
        Ok(())
    }
    fn link(&self, item: &Item, target: &str) -> Result<()> {
        let path = self.target(item)?;
        self.links.lock().unwrap().push((path, target.into(), item.path.clone()));
        Ok(())
    }
    fn open(&self, item: &Item) -> Result<Option<Box<dyn Out>>> {
        let mut path = self.target(item)?;
        self.folder_for(&path)?;
        // two items of one name, also when only the case differs: both stay, whatever the options say
        {
            let mut made = self.made.lock().unwrap();
            if made.contains_key(&key(&path)) {
                path = free_name(&path, |p| made.contains_key(&key(p)));
            }
            made.insert(key(&path), item.index);
        }
        // without a checksum only the unpacked file tells whether it is the one that is there
        let mut compare = None;
        if let Ok(old) = fs::symlink_metadata(&path) {
            if old.is_dir() {
                return problem("같은 이름의 폴더가 있습니다.");
            }
            if self.unchanged(item, &path) {
                self.same.fetch_add(1, Relaxed);
                return Ok(None);
            }
            compare = (self.skip_same && item.crc.is_none()).then(|| path.clone());
            let seconds = |m: &fs::Metadata| m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64);
            // one question at a time; an answer for all counts for those that wait
            let action = {
                let mut policy = self.policy.lock().unwrap();
                match (*policy, &self.job.on_conflict) {
                    (OnConflict::Ask, Some(ask)) => {
                        let (a, all) = ask(&Conflict {
                            path: path.to_string_lossy().into_owned(),
                            old_size: old.len(),
                            old_modified: seconds(&old),
                            new_size: item.size,
                            new_modified: item.modified,
                        });
                        if all {
                            *policy = a;
                        }
                        a
                    }
                    (OnConflict::Ask, None) => OnConflict::Skip,
                    (p, _) => p,
                }
            };
            self.job.check()?;
            let newer = item.modified.zip(seconds(&old)).is_some_and(|(n, o)| n > o + 2);
            match action {
                OnConflict::Overwrite => {}
                OnConflict::Newer if newer => {}
                OnConflict::Rename => {
                    let mut made = self.made.lock().unwrap();
                    path = free_name(&path, |p| made.contains_key(&key(p)));
                    made.insert(key(&path), item.index);
                }
                _ => {
                    self.skipped.fetch_add(1, Relaxed);
                    return Ok(None);
                }
            }
        }
        let mut temp = path.as_os_str().to_owned();
        temp.push(".biozip.tmp");
        let temp = PathBuf::from(temp);
        let file = File::create(&temp).map_err(|e| match e.kind() {
            io::ErrorKind::PermissionDenied => Error::Disk(format!("쓸 수 없는 폴더입니다: {}", self.root.display())),
            io::ErrorKind::InvalidFilename | io::ErrorKind::InvalidInput | io::ErrorKind::NotFound => Error::Problem("이 이름으로는 저장할 수 없습니다.".into()),
            _ => disk_error(e),
        })?;
        let buffer = item.size.map_or(1 << 18, |s| s.clamp(1, 1 << 18) as usize);
        Ok(Some(Box::new(DiskOut {
            file: Some(io::BufWriter::with_capacity(buffer, file)),
            temp,
            target: path,
            modified: item.modified,
            mode: item.mode,
            mark: self.mark.clone(),
            compare: compare.map(|p| (p, self.same.clone())),
        })))
    }
}

struct DiskOut {
    file: Option<io::BufWriter<File>>,
    temp: PathBuf,
    target: PathBuf,
    modified: Option<i64>,
    mode: Option<u32>,
    mark: Option<Arc<Vec<u8>>>,
    /// the file it may be the same as
    compare: Option<(PathBuf, Arc<AtomicUsize>)>,
}
impl Write for DiskOut {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.file.as_mut().unwrap().write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.as_mut().unwrap().flush()
    }
}
impl Out for DiskOut {
    fn close(mut self: Box<Self>, complete: bool) -> Result<()> {
        let flushed = self.file.take().unwrap().into_inner().map_err(|e| disk_error(e.into_error()))?;
        drop(flushed);
        if !complete {
            return Ok(()); // Drop takes the rest away
        }
        if let Some((old, same)) = &self.compare {
            let quiet = Job::new();
            let size = |p: &Path| fs::metadata(p).map(|m| m.len()).ok();
            if size(&self.temp) == size(old) && crc_of(&self.temp, &quiet).ok() == crc_of(old, &quiet).ok() {
                same.fetch_add(1, Relaxed);
                return Ok(());
            }
        }
        #[cfg(unix)]
        if let Some(m) = self.mode.filter(|m| m & 0o777 != 0) {
            use std::os::unix::fs::PermissionsExt;
            // never set-user-id, and the user can always change what is his
            let _ = fs::set_permissions(&self.temp, fs::Permissions::from_mode(m & 0o777 | 0o600));
        }
        let _ = self.mode;
        if let Some(m) = &self.mark {
            write_mark(&self.temp, m);
        }
        if let Some(t) = self.modified {
            let _ = filetime::set_file_mtime(&self.temp, filetime::FileTime::from_unix_time(t, 0));
        }
        fs::rename(&self.temp, &self.target).map_err(|e| match e.kind() {
            io::ErrorKind::PermissionDenied => Error::Problem("다른 프로그램이 쓰고 있거나 읽기 전용인 파일이라 바꾸지 못했습니다.".into()),
            _ => disk_error(e),
        })
    }
}
impl Drop for DiskOut {
    fn drop(&mut self) {
        self.file = None;
        let _ = fs::remove_file(&self.temp);
    }
}
