//! What every part of the engine shares: errors, an archive's items, the state of a running job and where data goes.

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex};

#[derive(Debug, Clone)]
pub enum Error {
    /// Stopped by the user.
    Cancelled,
    /// The password is missing or wrong.
    Password(String),
    /// The place written to refuses: going on with the next file would not help.
    Disk(String),
    Problem(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::Cancelled => f.write_str("작업을 중지했습니다."),
            Error::Password(s) | Error::Disk(s) | Error::Problem(s) => f.write_str(s),
        }
    }
}
impl std::error::Error for Error {}

impl Error {
    /// The other files of the archive may still be fine.
    pub fn is_local(&self) -> bool {
        matches!(self, Error::Problem(_))
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        // an Error that travelled through somebody else's io::Result comes out as it went in
        if let Some(inner) = e.get_ref().and_then(|i| i.downcast_ref::<Error>()) {
            return inner.clone();
        }
        Error::Problem(match e.kind() {
            io::ErrorKind::UnexpectedEof => "파일이 잘렸습니다. 뒷부분이 없습니다.".into(),
            io::ErrorKind::NotFound => "파일을 찾을 수 없습니다.".into(),
            io::ErrorKind::PermissionDenied => "접근 권한이 없습니다.".into(),
            _ => e.to_string(),
        })
    }
}
impl From<Error> for io::Error {
    fn from(e: Error) -> Self {
        io::Error::other(e)
    }
}

pub fn problem<T>(text: impl Into<String>) -> Result<T> {
    Err(Error::Problem(text.into()))
}
pub fn damaged() -> Error {
    Error::Problem("압축 데이터가 손상되었습니다.".into())
}
pub fn wrong_password() -> Error {
    Error::Password("암호가 맞지 않습니다.".into())
}
pub fn need_password() -> Error {
    Error::Password("암호가 필요합니다.".into())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Folder,
    Link,
}

/// One entry of an archive. `path` has '/' between folders and none at the end.
#[derive(Debug, Clone)]
pub struct Item {
    pub index: usize,
    pub path: String,
    pub kind: Kind,
    /// None: not known before it is read
    pub size: Option<u64>,
    pub packed: Option<u64>,
    /// seconds since 1970, UTC
    pub modified: Option<i64>,
    pub crc: Option<u32>,
    pub encrypted: bool,
    pub method: String,
    pub encryption: String,
    pub comment: String,
    /// Unix permission bits
    pub mode: Option<u32>,
    pub link: Option<String>,
}

impl Item {
    pub fn new(index: usize, path: String, kind: Kind) -> Self {
        Item {
            index,
            path,
            kind,
            size: Some(0),
            packed: None,
            modified: None,
            crc: None,
            encrypted: false,
            method: String::new(),
            encryption: String::new(),
            comment: String::new(),
            mode: None,
            link: None,
        }
    }
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }
}

/// An archive that is open for reading.
pub trait Archive: Send + Sync {
    fn format(&self) -> String;
    fn items(&self) -> &[Item];
    fn comment(&self) -> &str {
        ""
    }
    fn can_modify(&self) -> bool {
        false
    }
    /// The code page the names were read with; 0: they say it themselves
    fn code_page(&self) -> u32 {
        0
    }
    fn encrypted(&self) -> bool {
        self.items().iter().any(|i| i.encrypted)
    }
    /// None: only extracting can tell
    fn password_fits(&self, _password: &str) -> Result<Option<bool>> {
        Ok(None)
    }
    /// `picks`: indices in rising order. An item that fails is a problem of `job`, the others go on.
    fn extract(&self, picks: &[usize], password: Option<&str>, sink: &dyn Sink, job: &Job) -> Result<()>;
    fn as_zip(&self) -> Option<&crate::zip::ZipArchive> {
        None
    }
}

/// Where extracted data goes. Called from several threads at once, each item by one.
pub trait Sink: Sync {
    /// None: this file is not wanted
    fn open(&self, item: &Item) -> Result<Option<Box<dyn Out>>>;
    fn folder(&self, _item: &Item) -> Result<()> {
        Ok(())
    }
    fn link(&self, _item: &Item, _target: &str) -> Result<()> {
        Ok(())
    }
}

/// A file being written.
pub trait Out: Write + Send {
    /// `complete` false: it failed half way
    fn close(self: Box<Self>, complete: bool) -> Result<()>;
}

/// Takes everything and keeps nothing.
pub struct TestSink;
struct Nothing;
impl Write for Nothing {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Out for Nothing {
    fn close(self: Box<Self>, _: bool) -> Result<()> {
        Ok(())
    }
}
impl Sink for TestSink {
    fn open(&self, _: &Item) -> Result<Option<Box<dyn Out>>> {
        Ok(Some(Box::new(Nothing)))
    }
}

/// Collects one file in memory, up to a limit: for previews.
pub struct MemorySink {
    pub limit: usize,
    pub data: std::sync::Arc<Mutex<Vec<u8>>>,
}
struct MemoryOut(usize, std::sync::Arc<Mutex<Vec<u8>>>);
impl Write for MemoryOut {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let mut data = self.1.lock().unwrap();
        let room = self.0.saturating_sub(data.len());
        data.extend_from_slice(&b[..b.len().min(room)]);
        if b.len() > room {
            // enough: the rest need not be unpacked
            return Err(Error::Cancelled.into());
        }
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Out for MemoryOut {
    fn close(self: Box<Self>, _: bool) -> Result<()> {
        Ok(())
    }
}
impl Sink for MemorySink {
    fn open(&self, _: &Item) -> Result<Option<Box<dyn Out>>> {
        Ok(Some(Box::new(MemoryOut(self.limit, self.data.clone()))))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnConflict {
    Ask,
    Skip,
    Overwrite,
    Rename,
    /// overwrite when the one in the archive is newer, else skip
    Newer,
}

#[derive(Debug, Clone)]
pub struct Conflict {
    pub path: String,
    pub old_size: u64,
    pub old_modified: Option<i64>,
    pub new_size: Option<u64>,
    pub new_modified: Option<i64>,
}

type ConflictFn = Box<dyn Fn(&Conflict) -> (OnConflict, bool) + Send + Sync>;
type PasswordFn = Box<dyn Fn(&str, bool) -> Option<String> + Send + Sync>;

/// A running job seen from both sides: the engine counts and checks, a window reads and commands.
#[derive(Default)]
pub struct Job {
    cancelled: std::sync::Arc<AtomicBool>,
    paused: Mutex<bool>,
    resumed: Condvar,
    done: AtomicU64,
    total: AtomicU64,
    stage: AtomicU32,
    current: Mutex<String>,
    problems: Mutex<Vec<String>>,
    notes: Mutex<Vec<String>>,
    /// the answers; true: the same for every later question of this job
    pub on_conflict: Option<ConflictFn>,
    /// None: the user gave none. The flag: the last one was wrong
    pub on_password: Option<PasswordFn>,
}

impl Job {
    pub fn new() -> Self {
        Self::default()
    }
    /// Waits while paused, fails once cancelled.
    pub fn check(&self) -> Result<()> {
        if self.cancelled.load(Relaxed) {
            return Err(Error::Cancelled);
        }
        let mut paused = self.paused.lock().unwrap();
        while *paused && !self.cancelled.load(Relaxed) {
            paused = self.resumed.wait(paused).unwrap();
        }
        if self.cancelled.load(Relaxed) {
            return Err(Error::Cancelled);
        }
        Ok(())
    }
    pub fn start(&self, total: u64) {
        self.done.store(0, Relaxed);
        self.total.store(total, Relaxed);
        self.stage.fetch_add(1, Relaxed);
    }
    pub fn advance(&self, bytes: u64) -> Result<()> {
        self.done.fetch_add(bytes, Relaxed);
        self.check()
    }
    pub fn set_done(&self, bytes: u64) {
        self.done.store(bytes, Relaxed);
    }
    pub fn set_current(&self, what: &str) {
        let mut c = self.current.lock().unwrap();
        c.clear();
        c.push_str(what);
    }
    pub fn current(&self) -> String {
        self.current.lock().unwrap().clone()
    }
    pub fn problem(&self, text: impl Into<String>) {
        self.problems.lock().unwrap().push(text.into());
    }
    /// nothing went wrong, but the user should know
    pub fn note(&self, text: impl Into<String>) {
        self.notes.lock().unwrap().push(text.into());
    }
    pub fn problems(&self) -> Vec<String> {
        self.problems.lock().unwrap().clone()
    }
    pub fn problem_count(&self) -> usize {
        self.problems.lock().unwrap().len()
    }
    pub fn notes(&self) -> Vec<String> {
        self.notes.lock().unwrap().clone()
    }
    pub fn done(&self) -> u64 {
        self.done.load(Relaxed)
    }
    pub fn total(&self) -> u64 {
        self.total.load(Relaxed)
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Relaxed);
        let _held = self.paused.lock().unwrap();
        self.resumed.notify_all();
    }
    /// For libraries that look for themselves whether to stop
    pub fn stop_flag(&self) -> std::sync::Arc<AtomicBool> {
        self.cancelled.clone()
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }
    pub fn pause(&self, on: bool) {
        *self.paused.lock().unwrap() = on;
        self.resumed.notify_all();
    }
    /// An item failed: a problem when the others may go on, else the end of the job.
    pub fn item_failed(&self, path: &str, e: Error) -> Result<()> {
        if !e.is_local() {
            return Err(e);
        }
        self.problem(format!("{path}: {e}"));
        Ok(())
    }
}

/// Moves data until the source ends. Failures to write are the disk's, failures to read the archive's.
pub fn pump(from: &mut dyn Read, to: &mut dyn Write, job: &Job, crc: &mut crc32fast::Hasher) -> Result<u64> {
    let mut buffer = vec![0u8; 256 * 1024];
    let mut total = 0;
    loop {
        let n = match from.read(&mut buffer) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(match Error::from(e) {
                    Error::Problem(t) if t.contains("deflate") || t.contains("corrupt") => damaged(),
                    other => other,
                })
            }
        };
        if n == 0 {
            return Ok(total);
        }
        crc.update(&buffer[..n]);
        write_out(to, &buffer[..n])?;
        total += n as u64;
        job.advance(n as u64)?;
    }
}

pub fn write_out(to: &mut dyn Write, data: &[u8]) -> Result<()> {
    to.write_all(data).map_err(|e| match Error::from(e) {
        Error::Problem(t) => Error::Disk(format!("쓰지 못했습니다: {t}")),
        other => other,
    })
}

/// Unpacks one item: opens the target, lets `work` fill it and closes it whatever happened.
pub fn deliver(item: &Item, sink: &dyn Sink, job: &Job, work: impl FnOnce(&mut dyn Write) -> Result<()>) -> Result<()> {
    job.check()?;
    job.set_current(&item.path);
    let outcome = match item.kind {
        Kind::Folder => sink.folder(item),
        Kind::Link => match &item.link {
            Some(target) => sink.link(item, target),
            None => problem("링크는 풀지 않습니다."),
        },
        _ => match sink.open(item) {
            Ok(None) => {
                job.advance(item.size.unwrap_or(0))?;
                Ok(())
            }
            Err(e) => Err(e),
            Ok(Some(mut out)) => {
                let done = work(&mut *out);
                let closed = out.close(done.is_ok());
                done.and(closed)
            }
        },
    };
    outcome.or_else(|e| job.item_failed(&item.path, e))
}

/// Runs `work` for every place below `count` on several threads. The first failure ends it.
pub fn side_by_side(count: usize, threads: usize, work: impl Fn(usize) -> Result<()> + Sync) -> Result<()> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let failure: Mutex<Option<Error>> = Mutex::new(None);
    let run = || loop {
        let i = next.fetch_add(1, Relaxed);
        if i >= count || failure.lock().unwrap().is_some() {
            break;
        }
        if let Err(e) = work(i) {
            failure.lock().unwrap().get_or_insert(e);
            break;
        }
    };
    std::thread::scope(|s| {
        for _ in 1..threads.min(count).max(1) {
            s.spawn(run);
        }
        run();
    });
    failure.into_inner().unwrap().map_or(Ok(()), Err)
}

pub fn cores() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get()).min(64)
}

pub fn size_text(bytes: u64) -> String {
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < 4 {
        value /= 1024.0;
        unit += 1;
    }
    let digits = if unit == 0 || value >= 100.0 { 0 } else if value >= 10.0 { 1 } else { 2 };
    format!("{value:.digits$}{}", ["B", "KB", "MB", "GB", "TB"][unit])
}
