//! What the windows and the command line call.

use crate::codec::Wrap;
use crate::disk::DiskSink;
use crate::sources::Source;
use crate::types::*;
use crate::volumes::{self, Volumes};
use crate::zip::ZipArchive;
use crate::zipw::{self, ZipOptions};
use crate::{codec, iso, misc, rar, sevenz, tarball, text, udf};
use sha2::Digest;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub type Opened = Arc<dyn Archive>;

pub const EXTENSIONS: [&str; 25] = [
    "zip", "7z", "rar", "alz", "egg", "tar", "tgz", "gz", "txz", "xz", "tzst", "zst", "tbz", "tbz2", "bz2", "iso", "cab", "deb", "rpm",
    "zipx", "jar", "apk", "001", "z01", "lzma",
];

pub fn is_archive_name(path: &Path) -> bool {
    path.extension().is_some_and(|e| EXTENSIONS.contains(&e.to_string_lossy().to_lowercase().as_str()))
}

/// `page` 0: found out from the names.
pub fn open(path: &Path, password: Option<&str>, page: u32, job: &Job) -> Result<Opened> {
    let path = &volumes::main_part(path);
    let v = Volumes::open(path)?;
    let mut head = vec![0; 40960.min(v.size as usize)];
    v.reader().read_exact(&mut head)?;
    let ext = path.extension().map_or(String::new(), |e| e.to_string_lossy().to_lowercase());
    let starts = |m: &[u8]| head.starts_with(m);
    if starts(b"7z\xbc\xaf\x27\x1c") {
        return Ok(Arc::new(sevenz::SevenZip::open(path, password)?));
    }
    if starts(b"Rar!\x1a\x07") {
        return Ok(Arc::new(rar::Rar::open(path, password)?));
    }
    if starts(b"EGGA") {
        return Ok(Arc::new(misc::Egg::open(path)?));
    }
    if starts(b"ALZ\x01") || (ext.len() == 3 && ext.starts_with('a') && ext[1..].bytes().all(|b| b.is_ascii_digit())) {
        return Ok(Arc::new(misc::Alz::open(path)?));
    }
    if starts(b"MSCF") {
        return Ok(Arc::new(misc::Cab::open(path)?));
    }
    if starts(b"!<arch>\n") {
        return Ok(Arc::new(misc::open_ar(path)?));
    }
    if starts(b"\xed\xab\xee\xdb") {
        return Ok(Arc::new(misc::Rpm::open(path, job)?));
    }
    let wrap = match Wrap::of(&head) {
        Wrap::Lzma if ext != "lzma" && ext != "tlz" => Wrap::None,
        w => w,
    };
    if wrap != Wrap::None {
        if tarball::is_tar(&tarball::peek(&v, wrap, 512)) {
            return Ok(Arc::new(tarball::TarArchive::open(path, wrap, page, job)?));
        }
        return Ok(Arc::new(tarball::Single::open(path, wrap)?));
    }
    if head.get(32769..32774) == Some(b"CD001") || head.get(32769..32774) == Some(b"BEA01") {
        if udf::recognize(&v) {
            return match udf::open(path, job) {
                Ok(a) => Ok(Arc::new(a)),
                Err(e @ Error::Cancelled) => Err(e),
                // the older list may still be there
                Err(e) => match iso::open(path) {
                    Ok(a) => {
                        job.note(format!("{e} ISO 9660 목록을 대신 보여 줍니다."));
                        Ok(Arc::new(a))
                    }
                    Err(_) => Err(e),
                },
            };
        }
        return Ok(Arc::new(iso::open(path)?));
    }
    if !starts(b"PK") && tarball::is_tar(&head) {
        return Ok(Arc::new(tarball::TarArchive::open(path, Wrap::None, page, job)?));
    }
    crate::zipw::recover(path)?;
    match ZipArchive::open(path, page) {
        Ok(a) => Ok(Arc::new(a)),
        Err(e) if starts(b"PK") || ext == "zip" => Err(e),
        Err(_) => problem("압축 파일이 아니거나 지원하지 않는 형식입니다."),
    }
}

/// Opens it, asking for the password when even the list is locked.
pub fn open_asking(path: &Path, given: Option<&str>, page: u32, job: &Job) -> Result<(Opened, Option<String>)> {
    let mut password = given.map(String::from);
    loop {
        match open(path, password.as_deref(), page, job) {
            Err(Error::Password(why)) => {
                let Some(ask) = &job.on_password else { return Err(Error::Password(why)) };
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                password = Some(ask(&name, password.is_some()).ok_or(Error::Cancelled)?);
            }
            Err(e) => return Err(e),
            Ok(a) => return Ok((a, password)),
        }
    }
}

/// A password that fits, asking until there is one.
pub fn ask_password(a: &dyn Archive, given: Option<&str>, job: &Job) -> Result<String> {
    let mut password = given.map(String::from);
    let mut wrong = false;
    loop {
        if let Some(p) = &password {
            if a.password_fits(p)? != Some(false) {
                return Ok(p.clone());
            }
            wrong = true;
        }
        let Some(ask) = &job.on_password else { return Err(if wrong { wrong_password() } else { need_password() }) };
        password = Some(ask("", wrong).ok_or(Error::Cancelled)?);
    }
}

pub fn all(a: &dyn Archive) -> Vec<usize> {
    (0..a.items().len()).collect()
}

/// The items at these paths, folders with all below them.
pub fn with_contents(a: &dyn Archive, paths: &[String]) -> Vec<usize> {
    let wanted: HashSet<&str> = paths.iter().map(|p| p.trim_matches('/')).collect();
    let inside = |p: &str| {
        let mut end = p.len();
        loop {
            if wanted.contains(&p[..end]) {
                return true;
            }
            match p[..end].rfind('/') {
                Some(i) => end = i,
                None => return false,
            }
        }
    };
    a.items().iter().filter(|i| inside(&i.path)).map(|i| i.index).collect()
}

/// The password that was needed, for the next time.
pub fn extract(a: &dyn Archive, picks: &[usize], given: Option<&str>, sink: &dyn Sink, job: &Job) -> Result<Option<String>> {
    let password = match picks.iter().any(|&i| a.items()[i].encrypted) {
        true => Some(ask_password(a, given, job)?),
        false => given.map(String::from),
    };
    a.extract(picks, password.as_deref(), sink, job)?;
    job.check()?;
    Ok(password)
}

pub fn test(a: &dyn Archive, given: Option<&str>, job: &Job) -> Result<()> {
    extract(a, &all(a), given, &TestSink, job).map(|_| ())
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Target {
    /// a folder of its own only when there is more than one thing at the top
    Auto,
    Name,
    Here,
}

/// 'photos.tar.gz' -> 'photos'
pub fn stem_of(path: &Path) -> String {
    let mut name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let lower = name.to_lowercase();
    for ext in [".tar.gz", ".tar.xz", ".tar.zst", ".tar.bz2", ".7z.001", ".zip.001", ".vol1.egg", ".part1.rar", ".part01.rar"] {
        if lower.ends_with(ext) && name.len() > ext.len() {
            name.truncate(name.len() - ext.len());
            return name;
        }
    }
    path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

pub fn target_folder(a: &dyn Archive, archive: &Path, parent: &Path, target: Target) -> PathBuf {
    let own = parent.join(text::safe_path(&stem_of(archive)));
    match target {
        Target::Here => parent.into(),
        Target::Name => own,
        Target::Auto => {
            let tops: HashSet<&str> = a.items().iter().filter_map(|i| i.path.split('/').next()).take(100_000).collect();
            // one folder that has the name of a file here would mix with nothing: its own name is enough
            if tops.len() <= 1 { parent.into() } else { own }
        }
    }
}

pub struct ExtractOptions {
    pub folder: PathBuf,
    pub base: String,
    pub on_conflict: OnConflict,
    pub skip_same: bool,
    pub mail_back: bool,
    pub password: Option<String>,
}

pub fn extract_to(a: &dyn Archive, archive: &Path, picks: &[usize], o: &ExtractOptions, job: &Job) -> Result<(Option<String>, usize)> {
    let password = match picks.iter().any(|&i| a.items()[i].encrypted) {
        true => Some(ask_password(a, o.password.as_deref(), job)?),
        false => o.password.clone(),
    };
    let sink = DiskSink::new(&o.folder, &o.base, o.on_conflict, archive, job)?.skip_same(o.skip_same).mail_back(o.mail_back);
    let done = a.extract(picks, password.as_deref(), &sink, job).and_then(|_| job.check());
    sink.finish()?;
    done?;
    let skipped = sink.skipped.load(std::sync::atomic::Ordering::Relaxed);
    Ok((password, skipped))
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Format {
    Zip,
    ZipZstd,
    Exe,
    SevenZ,
    Tar,
    Tgz,
    Txz,
    Tzst,
    Iso,
    Gz,
    Xz,
    Zst,
}

impl Format {
    pub const ALL: [(Format, &'static str, &'static str); 12] = [
        (Format::Zip, "zip", "zip"),
        (Format::ZipZstd, "zstdzip", "zip"),
        (Format::Exe, "exe", "exe"),
        (Format::SevenZ, "7z", "7z"),
        (Format::Tar, "tar", "tar"),
        (Format::Tgz, "tgz", "tar.gz"),
        (Format::Txz, "txz", "tar.xz"),
        (Format::Tzst, "tzst", "tar.zst"),
        (Format::Iso, "iso", "iso"),
        (Format::Gz, "gz", "gz"),
        (Format::Xz, "xz", "xz"),
        (Format::Zst, "zst", "zst"),
    ];
    pub fn by_name(name: &str) -> Option<Format> {
        Self::ALL.iter().find(|f| f.1 == name.to_lowercase()).map(|f| f.0)
    }
    pub fn extension(self) -> &'static str {
        Self::ALL.iter().find(|f| f.0 == self).unwrap().2
    }
    pub fn of(path: &Path) -> Option<Format> {
        let name = path.file_name()?.to_string_lossy().to_lowercase();
        Self::ALL
            .iter()
            .filter(|f| f.0 != Format::ZipZstd)
            .find(|f| f.2.starts_with("tar.") && name.ends_with(&format!(".{}", f.2)) || name.ends_with(&format!(".{}", f.1)))
            .map(|f| f.0)
    }
    /// a single file only
    pub fn single(self) -> bool {
        matches!(self, Format::Gz | Format::Xz | Format::Zst)
    }
    pub fn password(self) -> bool {
        matches!(self, Format::Zip | Format::ZipZstd | Format::Exe | Format::SevenZ)
    }
}

pub struct CreateOptions {
    pub target: PathBuf,
    pub format: Format,
    pub zip: ZipOptions,
    /// 0: not split
    pub volume: u64,
    pub comment: String,
    pub test_after: bool,
    /// the program that unpacks what is behind it
    pub stub: Option<PathBuf>,
    pub mail_names: bool,
}

pub fn create(mut o: CreateOptions, mut sources: Vec<Source>, job: &Job) -> Result<Vec<PathBuf>> {
    o.target = std::path::absolute(&o.target)?;
    // an archive that is made in the folder it is made of
    sources.retain(|s| s.full != o.target && !s.path.ends_with(".biozip.tmp"));
    if sources.is_empty() {
        return problem("압축할 파일이 없습니다.");
    }
    if o.zip.password.is_some() && !o.format.password() {
        return problem("이 형식에는 암호를 걸 수 없습니다.");
    }
    if o.mail_names {
        sources.iter_mut().filter(|s| s.kind == Kind::File).for_each(|s| s.path = text::mail_name(&s.path, false));
    }
    if let Some(p) = o.target.parent() {
        fs::create_dir_all(p).map_err(volumes::disk_error)?;
    }
    o.zip.zstd = o.format == Format::ZipZstd;
    let z = &o.zip;
    let made = match o.format {
        Format::Zip | Format::ZipZstd => zipw::create(&o.target, &sources, z.clone(), o.volume, &o.comment, job)?,
        Format::Exe => {
            let stub = o.stub.as_ref().ok_or(Error::Problem("이 시스템에서는 스스로 풀리는 파일을 만들 수 없습니다.".into()))?;
            if o.volume != 0 {
                return problem("스스로 풀리는 파일은 나눌 수 없습니다.");
            }
            let inner = o.target.with_extension("biozip.zip");
            let zip = zipw::create(&inner, &sources, z.clone(), 0, &o.comment, job)?;
            let joined = volumes::write_whole(&o.target, 0, job, |mut f| {
                for part in [stub, &zip[0]] {
                    io::copy(&mut File::open(part)?, &mut f).map_err(volumes::disk_error)?;
                }
                Ok(())
            });
            let _ = fs::remove_file(&zip[0]);
            let joined = joined?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&o.target, fs::Permissions::from_mode(0o755));
            }
            joined
        }
        Format::SevenZ => sevenz::create(&o.target, &sources, z, o.volume, job)?,
        Format::Tar => tarball::create(&o.target, &sources, Wrap::None, z, o.volume, job)?,
        Format::Tgz => tarball::create(&o.target, &sources, Wrap::Gzip, z, o.volume, job)?,
        Format::Txz => tarball::create(&o.target, &sources, Wrap::Xz, z, o.volume, job)?,
        Format::Tzst => tarball::create(&o.target, &sources, Wrap::Zstd, z, o.volume, job)?,
        Format::Iso => iso::create(&o.target, &sources, o.volume, job)?,
        Format::Gz | Format::Xz | Format::Zst => {
            let files: Vec<&Source> = sources.iter().filter(|s| s.kind == Kind::File).collect();
            let [one] = files[..] else { return problem("이 형식에는 파일 하나만 담을 수 있습니다.") };
            let wrap = match o.format {
                Format::Gz => Wrap::Gzip,
                Format::Xz => Wrap::Xz,
                _ => Wrap::Zstd,
            };
            tarball::create_single(&o.target, one, wrap, z, o.volume, job)?
        }
    };
    if o.test_after {
        let a = open(made.last().unwrap(), z.password.as_deref(), 0, job)?;
        test(&*a, z.password.as_deref(), job)?;
    }
    Ok(made)
}

/// Deletes what was packed, and only that: files that changed meanwhile or that the archive has not stay.
pub fn delete_sources(archive: &Path, sources: &[Source], password: Option<&str>, to_trash: bool, job: &Job) -> Result<()> {
    if job.problem_count() > 0 {
        job.note("문제가 있어 원본을 지우지 않았습니다.");
        return Ok(());
    }
    let a = open(archive, password, 0, job)?;
    let inside: HashMap<&str, &Item> = a.items().iter().map(|i| (i.path.as_str(), i)).collect();
    let mut kept = 0;
    for s in sources.iter().filter(|s| s.kind == Kind::File) {
        job.check()?;
        let packed = inside.get(s.path.as_str()).is_some_and(|i| i.size.is_none_or(|n| n == s.size));
        let same = fs::symlink_metadata(&s.full).is_ok_and(|m| {
            m.is_file()
                && m.len() == s.size
                && m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64) == Some(s.modified)
        });
        if !packed || !same || !remove(&s.full, to_trash) {
            kept += 1;
        }
    }
    let mut folders: Vec<&Source> = sources.iter().filter(|s| s.kind == Kind::Folder).collect();
    folders.sort_by_key(|s| std::cmp::Reverse(s.full.components().count()));
    for f in folders {
        let _ = fs::remove_dir(&f.full); // only when empty
    }
    if kept > 0 {
        job.note(format!("지우지 않고 남긴 원본 파일이 {kept}개 있습니다."));
    }
    Ok(())
}

pub fn remove(path: &Path, to_trash: bool) -> bool {
    if to_trash { to_trash_can(path) } else { fs::remove_file(path).is_ok() }
}

pub fn to_trash_can(path: &Path) -> bool {
    #[allow(unused_mut)]
    let mut trash = trash::TrashContext::default();
    // through Finder, the default, macOS first asks the user whether this program may control Finder
    #[cfg(target_os = "macos")]
    trash::macos::TrashContextExtMacos::set_delete_method(&mut trash, trash::macos::DeleteMethod::NsFileManager);
    trash.delete(path).is_ok()
}

/// Into another format, or the same with another password. Whole or not at all.
pub fn convert(from: &Path, given: Option<&str>, mut o: CreateOptions, new_password: Option<Option<String>>, job: &Job) -> Result<Vec<PathBuf>> {
    let (a, password) = open_asking(from, given, 0, job)?;
    o.target = std::path::absolute(&o.target)?;
    let parent = o.target.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(volumes::disk_error)?;
    let work = tempfile::Builder::new().prefix(".biozip-").tempdir_in(parent).map_err(volumes::disk_error)?;
    let options = ExtractOptions {
        folder: work.path().into(),
        base: String::new(),
        on_conflict: OnConflict::Overwrite,
        skip_same: false,
        mail_back: false,
        password,
    };
    let (password, _) = extract_to(&*a, from, &all(&*a), &options, job)?;
    if job.problem_count() > 0 {
        return problem("풀지 못한 파일이 있어 바꾸지 않았습니다.");
    }
    o.zip.password = match new_password {
        Some(p) => p,
        None if a.encrypted() => password,
        None => None,
    };
    if o.comment.is_empty() {
        o.comment = a.comment().into();
    }
    o.test_after = true;
    let sources = crate::sources::collect(&[work.path().into()], "", &Default::default(), false, job)?;
    drop(a);
    let made = create(o, sources, job)?;
    if job.problem_count() > 0 {
        made.iter().for_each(|p| {
            let _ = fs::remove_file(p);
        });
        return problem("새 파일이 온전하지 않아 지웠습니다. 원본은 그대로 있습니다.");
    }
    Ok(made)
}

/// The original stays until the new archive is written and tested.
pub fn change_password(path: &Path, given: Option<&str>, new: Option<String>, job: &Job) -> Result<()> {
    let format = Format::of(path).filter(|f| matches!(f, Format::Zip | Format::SevenZ));
    let format = format.ok_or(Error::Problem("ZIP과 7Z만 암호를 바꿀 수 있습니다.".into()))?;
    if Volumes::open(path)?.count() > 1 {
        return problem("분할된 압축 파일의 암호는 바꿀 수 없습니다.");
    }
    let beside = path.with_extension(format!("biozip.{}", format.extension()));
    let o = CreateOptions { target: beside, format, zip: ZipOptions::default(), volume: 0, comment: String::new(), test_after: true, stub: None, mail_names: false };
    let made = convert(path, given, o, Some(new), job)?;
    fs::rename(&made[0], path).map_err(volumes::disk_error)
}

#[derive(Default, Debug)]
pub struct Comparison {
    pub same: usize,
    pub different: Vec<String>,
    pub only_archive: Vec<String>,
    pub only_folder: Vec<String>,
    pub failed: Vec<String>,
}

struct CompareSink<'a> {
    folder: &'a Path,
    base: String,
    results: Arc<Mutex<Comparison>>,
}
struct CompareOut {
    file: File,
    same: bool,
    path: String,
    results: Arc<Mutex<Comparison>>,
}
impl Write for CompareOut {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if self.same {
            let mut other = vec![0; b.len()];
            self.same = codec::fill(&mut self.file, &mut other)? == b.len() && other == b;
        }
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Out for CompareOut {
    fn close(mut self: Box<Self>, complete: bool) -> Result<()> {
        let ended = self.same && self.file.read(&mut [0]).is_ok_and(|n| n == 0);
        let mut r = self.results.lock().unwrap();
        match () {
            _ if !complete => r.failed.push(self.path.clone()),
            _ if ended => r.same += 1,
            _ => r.different.push(self.path.clone()),
        }
        Ok(())
    }
}
impl Sink for CompareSink<'_> {
    fn open(&self, item: &Item) -> Result<Option<Box<dyn Out>>> {
        let path = item.path.strip_prefix(&self.base).unwrap_or(&item.path);
        let on_disk = self.folder.join(text::safe_path(path));
        let mut r = self.results.lock().unwrap();
        match fs::metadata(&on_disk) {
            Err(_) => r.only_archive.push(item.path.clone()),
            Ok(m) if !m.is_file() || item.size.is_some_and(|s| s != m.len()) => r.different.push(item.path.clone()),
            Ok(_) => match File::open(on_disk) {
                Ok(file) => return Ok(Some(Box::new(CompareOut { file, same: true, path: item.path.clone(), results: self.results.clone() }))),
                Err(_) => r.failed.push(item.path.clone()),
            },
        }
        Ok(None)
    }
}

pub fn compare(a: &dyn Archive, folder: &Path, given: Option<&str>, job: &Job) -> Result<Comparison> {
    let name = text::composed(&folder.file_name().unwrap_or_default().to_string_lossy());
    // the folder itself was packed, or what is in it
    let below = format!("{name}/");
    let base = if a.items().iter().all(|i| i.path == name || i.path.starts_with(&below)) { below } else { String::new() };
    let results: Arc<Mutex<Comparison>> = Default::default();
    let sink = CompareSink { folder, base: base.clone(), results: results.clone() };
    extract(a, &all(a), given, &sink, job)?;
    let inside: HashSet<String> = a.items().iter().map(|i| text::safe_path(i.path.strip_prefix(&base).unwrap_or(&i.path)).to_string_lossy().replace('\\', "/")).collect();
    let mut r = std::mem::take(&mut *results.lock().unwrap());
    for s in crate::sources::collect(&[folder.into()], "", &Default::default(), false, job)? {
        if s.kind == Kind::File && !inside.contains(&s.path) {
            r.only_folder.push(s.path);
        }
    }
    [&mut r.different, &mut r.only_archive, &mut r.only_folder, &mut r.failed].into_iter().for_each(|l| l.sort());
    Ok(r)
}

/// Files with the same contents, the largest first. Each group: size and paths.
pub fn duplicates(folders: &[PathBuf], min: u64, job: &Job) -> Result<Vec<(u64, Vec<PathBuf>)>> {
    let filter = crate::sources::Filter { links: crate::sources::Links::Keep, ..Default::default() };
    let mut by_size: BTreeMap<u64, Vec<PathBuf>> = BTreeMap::new();
    let mut seen = HashSet::new();
    for s in crate::sources::collect(folders, "", &filter, true, job)? {
        if s.kind == Kind::File && s.size >= min.max(1) && seen.insert(s.full.clone()) {
            by_size.entry(s.size).or_default().push(s.full);
        }
    }
    let files: Vec<(u64, PathBuf)> = by_size.into_iter().filter(|(_, p)| p.len() > 1).flat_map(|(n, p)| p.into_iter().map(move |p| (n, p))).collect();
    job.start(files.iter().map(|f| f.0).sum());
    let hashes: Vec<Mutex<Option<[u8; 32]>>> = files.iter().map(|_| Mutex::new(None)).collect();
    side_by_side(files.len(), cores().min(8), |i| {
        let path = &files[i].1;
        job.set_current(&path.to_string_lossy());
        let mut h = sha2::Sha256::new();
        let mut read = || -> Result<()> {
            let mut f = File::open(path)?;
            let mut buf = vec![0; 1 << 18];
            loop {
                match f.read(&mut buf)? {
                    0 => return Ok(()),
                    n => {
                        h.update(&buf[..n]);
                        job.advance(n as u64)?;
                    }
                }
            }
        };
        match read() {
            Ok(()) => *hashes[i].lock().unwrap() = Some(h.finalize().into()),
            Err(e) => job.item_failed(&path.to_string_lossy(), e)?,
        }
        Ok(())
    })?;
    let mut groups: BTreeMap<(u64, [u8; 32]), Vec<PathBuf>> = BTreeMap::new();
    for ((size, path), hash) in files.into_iter().zip(hashes) {
        if let Some(h) = hash.into_inner().unwrap() {
            groups.entry((size, h)).or_default().push(path);
        }
    }
    Ok(groups.into_iter().rev().filter(|g| g.1.len() > 1).map(|((n, _), p)| (n, p)).collect())
}

/// (name, value) of each kind.
pub fn checksums(path: &Path, job: &Job) -> Result<Vec<(&'static str, String)>> {
    let mut f = File::open(path)?;
    job.start(f.metadata()?.len());
    job.set_current(&path.to_string_lossy());
    let mut c = crc32fast::Hasher::new();
    let (mut m, mut s1, mut s2, mut s5) = (md5::Md5::new(), sha1::Sha1::new(), sha2::Sha256::new(), sha2::Sha512::new());
    let mut buf = vec![0; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let b = &buf[..n];
        std::thread::scope(|s| {
            s.spawn(|| s2.update(b));
            s.spawn(|| s5.update(b));
            s.spawn(|| m.update(b));
            c.update(b);
            s1.update(b);
        });
        job.advance(n as u64)?;
    }
    let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
    Ok(vec![
        ("CRC32", format!("{:08x}", c.finalize())),
        ("MD5", hex(&m.finalize())),
        ("SHA-1", hex(&s1.finalize())),
        ("SHA-256", hex(&s2.finalize())),
        ("SHA-512", hex(&s5.finalize())),
    ])
}

/// 'Save as': a stop or a failure leaves what was there.
pub fn copy_file(from: &Path, to: &Path, job: &Job) -> Result<()> {
    let mut f = File::open(from)?;
    let meta = f.metadata()?;
    job.start(meta.len());
    volumes::write_whole(to, 0, job, |mut out| {
        pump(&mut f, &mut out, job, &mut crc32fast::Hasher::new()).map(|_| ())
    })?;
    // the mark first: writing it changes the time
    crate::disk::copy_mark(from, to);
    if let (Ok(t), Ok(f)) = (meta.modified(), File::options().write(true).open(to)) {
        let _ = f.set_modified(t);
    }
    Ok(())
}

/// Whether a ZIP hangs on the end of this program: then it is a self-extracting one.
pub fn is_self_extracting(program: &Path) -> bool {
    let Ok(mut f) = File::open(program) else { return false };
    let mut tail = [0u8; 22];
    // cheap: made without a comment longer than nothing it ends right there; else the whole end is searched
    let quick = f.seek(SeekFrom::End(-22)).is_ok() && f.read_exact(&mut tail).is_ok() && tail.starts_with(b"PK\x05\x06");
    (quick || cfg!(windows)) && ZipArchive::open(program, 0).is_ok_and(|z| z.base > 0)
}

/// Keeps a folder in one ZIP beside it, or in `target`. The next time only what has changed is written.
pub fn store(folder: &Path, target: Option<&Path>, filter: &crate::sources::Filter, options: ZipOptions, sync: bool, job: &Job) -> Result<(PathBuf, zipw::Counts)> {
    let folder = std::path::absolute(folder)?;
    if !folder.is_dir() {
        return problem("폴더가 아닙니다.");
    }
    let name = folder.file_name().map_or("보관".into(), |n| n.to_string_lossy().into_owned());
    let place = target.map_or(folder.parent().unwrap_or(&folder).to_path_buf(), Path::to_path_buf);
    fs::create_dir_all(&place).map_err(volumes::disk_error)?;
    let sources = crate::sources::collect(&[folder.clone()], "", filter, true, job)?;
    let root = text::composed(&name);
    for n in 1.. {
        let zip = place.join(if n == 1 { format!("{name}.zip") } else { format!("{name} ({n}).zip") });
        if !zip.exists() {
            let files = sources.iter().filter(|s| s.kind != Kind::Folder).count();
            zipw::create(&zip, &sources, options, 0, "", job)?;
            return Ok((zip, zipw::Counts { added: files, ..Default::default() }));
        }
        // another folder of the same name, or something else altogether, stays as it is
        let a = open(&zip, None, 0, job)?;
        let ours = a.can_modify() && a.items().iter().any(|i| i.path == root || i.path.starts_with(&format!("{root}/"))) && a.items().iter().all(|i| i.path.split('/').next() == Some(&root));
        drop(a);
        if ours {
            let counts = zipw::update(&zip, &sources, options, sync, job)?;
            return Ok((zip, counts));
        }
    }
    unreachable!()
}
