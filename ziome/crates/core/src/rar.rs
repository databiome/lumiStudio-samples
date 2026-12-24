//! RAR, through RARLAB's UnRAR source. Data comes piece by piece through its callback, so that nothing has to fit into
//! memory and a stop is heard at once.

use crate::text;
use crate::types::*;
use std::ffi::{c_int, c_uint};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use unrar_sys as sys;

type Wide = sys::WCHAR;

fn wide(s: &str) -> Vec<Wide> {
    #[cfg(windows)]
    let v = s.encode_utf16();
    #[cfg(not(windows))]
    let v = s.chars().map(|c| c as Wide);
    v.chain([0]).collect()
}
/// Up to the zero.
fn narrow(w: &[Wide]) -> String {
    let w = &w[..w.iter().position(|c| *c == 0).unwrap_or(w.len())];
    #[cfg(windows)]
    return String::from_utf16_lossy(w);
    #[cfg(not(windows))]
    w.iter().map(|&c| char::from_u32(c as u32).unwrap_or('\u{fffd}')).collect()
}

/// What the callback works on. It lives in a Box for as long as the handle.
struct Talk {
    password: Option<Vec<Wide>>,
    /// set only while a file is unpacked
    target: Option<(*mut dyn Write, *const Job)>,
    crc: crc32fast::Hasher,
    failure: Option<Error>,
}

extern "C" fn callback(message: sys::UINT, user: sys::LPARAM, p1: sys::LPARAM, p2: sys::LPARAM) -> c_int {
    // Safety: `user` is the Talk that `Reader::open` gave, which outlives the handle, and UnRAR calls from the thread
    // that called it
    let talk = unsafe { &mut *(user as *mut Talk) };
    match message as c_uint {
        // the next part is not there: nobody can bring it
        sys::UCM_CHANGEVOLUME | sys::UCM_CHANGEVOLUMEW => {
            if p2 == sys::RAR_VOL_ASK { -1 } else { 0 }
        }
        sys::UCM_NEEDPASSWORDW => match &talk.password {
            Some(p) if p.len() <= p2 as usize => {
                // Safety: UnRAR gives room for p2 letters
                unsafe { std::ptr::copy_nonoverlapping(p.as_ptr(), p1 as *mut Wide, p.len()) };
                1
            }
            _ => -1,
        },
        sys::UCM_NEEDPASSWORD => -1,
        sys::UCM_PROCESSDATA => {
            let Some((out, job)) = talk.target else { return 0 };
            // Safety: p1 points to p2 bytes; `unpack` keeps both targets alive while it runs
            let (data, out, job) = unsafe { (std::slice::from_raw_parts(p1 as *const u8, p2 as usize), &mut *out, &*job) };
            talk.crc.update(data);
            match write_out(out, data).and_then(|_| job.advance(data.len() as u64)) {
                Ok(()) => 0,
                Err(e) => {
                    talk.failure = Some(e);
                    -1
                }
            }
        }
        _ => 0,
    }
}

struct Reader {
    handle: *const sys::Handle,
    talk: *mut Talk,
    flags: c_uint,
}

impl Reader {
    fn open(path: &Path, list: bool, password: Option<&str>) -> std::result::Result<Self, c_int> {
        let password = password.filter(|p| !p.contains('\0')).map(wide);
        let talk = Box::into_raw(Box::new(Talk { password, target: None, crc: Default::default(), failure: None }));
        let name = wide(&path.to_string_lossy());
        let mut data = sys::OpenArchiveDataEx {
            archive_name: std::ptr::null(),
            archive_name_w: name.as_ptr(),
            open_mode: if list { sys::RAR_OM_LIST } else { sys::RAR_OM_EXTRACT },
            open_result: 0,
            comment_buffer: std::ptr::null_mut(),
            comment_buffer_size: 0,
            comment_size: 0,
            comment_state: 0,
            flags: 0,
            callback: Some(callback),
            user_data: talk as sys::LPARAM,
            op_flags: 0,
            comment_buffer_w: std::ptr::null_mut(),
            reserved: [0; 25],
        };
        // Safety: all pointers are valid for the call; UnRAR fills in the results
        let handle = unsafe { sys::RAROpenArchiveEx(&raw mut data) };
        let reader = Reader { handle, talk, flags: data.flags };
        if handle.is_null() || data.open_result != 0 {
            return Err(data.open_result as c_int);
        }
        Ok(reader)
    }

    /// None at the end.
    fn next(&mut self) -> std::result::Result<Option<(Box<sys::HeaderDataEx>, String)>, c_int> {
        let mut link = vec![0 as Wide; 4096];
        let mut h = Box::<sys::HeaderDataEx>::default();
        h.redir_name = link.as_mut_ptr() as *mut _;
        h.redir_name_size = link.len() as c_uint;
        // Safety: the header and the buffer it points to live through the call
        match unsafe { sys::RARReadHeaderEx(self.handle, &raw mut *h) } {
            sys::ERAR_SUCCESS => {
                h.redir_name = std::ptr::null_mut();
                Ok(Some((h, narrow(&link))))
            }
            sys::ERAR_END_ARCHIVE => Ok(None),
            code => Err(code),
        }
    }

    fn process(&mut self, operation: c_int) -> std::result::Result<(), c_int> {
        // Safety: the handle is open and stands at a file
        match unsafe { sys::RARProcessFileW(self.handle, operation, std::ptr::null(), std::ptr::null()) } {
            sys::ERAR_SUCCESS => Ok(()),
            code => Err(code),
        }
    }

    /// The checksum of what came.
    fn unpack(&mut self, out: &mut dyn Write, job: &Job) -> std::result::Result<u32, (c_int, Option<Error>)> {
        // Safety: the pointer is taken away again before `out` ends
        let out: *mut dyn Write = unsafe { std::mem::transmute::<*mut (dyn Write + '_), *mut (dyn Write + 'static)>(out) };
        let talk = self.talk;
        unsafe {
            (*talk).target = Some((out, job));
            (*talk).crc = Default::default();
            (*talk).failure = None;
        }
        let done = self.process(sys::RAR_TEST);
        let (crc, failure) = unsafe {
            (*talk).target = None;
            ((*talk).crc.clone().finalize(), (*talk).failure.take())
        };
        match (done, failure) {
            (Ok(()), None) => Ok(crc),
            (Err(c), f) => Err((c, f)),
            (Ok(()), f) => Err((sys::ERAR_UNKNOWN, f)),
        }
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        // Safety: closed once, and the Talk goes after the handle that knows it
        unsafe {
            if !self.handle.is_null() {
                sys::RARCloseArchive(self.handle);
            }
            drop(Box::from_raw(self.talk));
        }
    }
}

// UnRAR's source uses the registry and the old random numbers without telling the linker
#[cfg(windows)]
#[link(name = "advapi32")]
extern "system" {}

pub struct Rar {
    path: PathBuf,
    items: Vec<Item>,
    locked_header: bool,
    /// the password has opened something: what it does not open has another one
    known: AtomicBool,
}

fn tell(code: c_int, locked: bool) -> Error {
    match code {
        sys::ERAR_MISSING_PASSWORD => need_password(),
        sys::ERAR_BAD_PASSWORD => wrong_password(),
        sys::ERAR_BAD_DATA if locked => wrong_password(),
        sys::ERAR_EOPEN => Error::Problem("분할 압축 파일의 일부가 없습니다. 모든 파일을 한 폴더에 넣어 주세요.".into()),
        sys::ERAR_UNKNOWN_FORMAT => Error::Problem("지원하지 않는 RAR 형식입니다.".into()),
        sys::ERAR_EREFERENCE => Error::Problem("다른 파일을 가리키는 항목이라 풀지 못했습니다.".into()),
        sys::ERAR_NO_MEMORY => Error::Problem("메모리가 모자랍니다.".into()),
        _ => damaged(),
    }
}

/// name.part3.rar -> name.part1.rar, name.r05 -> name.rar
fn first_part(path: &Path) -> PathBuf {
    let name = path.to_string_lossy().into_owned();
    let lower = name.to_ascii_lowercase();
    let first = if let Some(stem) = lower.strip_suffix(".rar") {
        stem.rfind(".part").filter(|i| stem.len() > i + 5 && stem[i + 5..].bytes().all(|b| b.is_ascii_digit())).map(|i| {
            let width = stem.len() - i - 5;
            format!("{}{:0width$}{}", &name[..i + 5], 1, &name[stem.len()..])
        })
    } else {
        let dot = lower.rfind(".r").filter(|i| lower.len() == i + 4 && lower[i + 2..].bytes().all(|b| b.is_ascii_digit()));
        dot.map(|i| format!("{}.rar", &name[..i]))
    };
    first.map(PathBuf::from).filter(|p| p.is_file()).unwrap_or_else(|| path.into())
}

impl Rar {
    pub fn open(path: &Path, password: Option<&str>) -> Result<Self> {
        let path = first_part(&std::path::absolute(path)?);
        let mut list = Reader::open(&path, true, password).map_err(|c| tell(c, password.is_some()))?;
        let locked_header = list.flags & sys::ROADF_ENCHEADERS != 0;
        let mut items = vec![];
        while let Some((h, link)) = list.next().map_err(|c| tell(c, locked_header))? {
            let folder = h.flags & sys::RHDF_DIRECTORY != 0;
            let kind = match h.redir_type {
                _ if folder => Kind::Folder,
                1..=3 => Kind::Link,
                _ if h.host_os == 3 && h.file_attr & 0xf000 == 0xa000 => Kind::Link,
                _ => Kind::File,
            };
            let mut item = Item::new(items.len(), text::item_path(&narrow(&h.filename_w)), kind);
            item.size = Some((h.unp_size_high as u64) << 32 | h.unp_size as u64);
            item.packed = Some((h.pack_size_high as u64) << 32 | h.pack_size as u64);
            item.modified = text::from_filetime((h.mtime_high as u64) << 32 | h.mtime_low as u64)
                .or_else(|| text::from_dos((h.file_time >> 16) as u16, h.file_time as u16));
            // with BLAKE2 there is none; UnRAR checks either itself
            item.crc = (h.hash_type == sys::RAR_HASH_CRC32 && kind == Kind::File).then_some(h.file_crc);
            item.encrypted = h.flags & sys::RHDF_ENCRYPTED != 0;
            item.encryption = if item.encrypted { "AES".into() } else { String::new() };
            item.method = if h.method == 0x30 { "Store".into() } else { "RAR".into() };
            item.mode = (h.host_os == 3).then_some(h.file_attr & 0o7777);
            item.link = (kind == Kind::Link && !link.is_empty()).then(|| link.replace('\\', "/"));
            items.push(item);
            list.process(sys::RAR_SKIP).map_err(|c| tell(c, false))?;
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
        'open: while next < picks.len() {
            let mut r = Reader::open(&self.path, false, password).map_err(|c| tell(c, false))?;
            let mut at = 0;
            while next < picks.len() {
                let Some(_) = r.next().map_err(|c| tell(c, false))? else { break 'open };
                job.check()?;
                if picks[next] != at {
                    at += 1;
                    r.process(sys::RAR_SKIP).map_err(|c| tell(c, false))?;
                    continue;
                }
                at += 1;
                let item = &self.items[picks[next]];
                next += 1;
                if item.encrypted && password.is_none() {
                    return Err(need_password());
                }
                let known = self.known.load(Relaxed);
                let locked = item.encrypted && !intact && !known;
                let (mut taken, mut broken) = (false, false);
                deliver(item, sink, job, |out| {
                    taken = true;
                    match r.unpack(out, job) {
                        Ok(crc) if item.crc.is_none_or(|c| c == crc || item.encrypted) => Ok(()),
                        Ok(_) => Err(damaged()),
                        Err((_, Some(e))) => Err(e),
                        Err((code, None)) => {
                            broken = true;
                            Err(match tell(code, locked) {
                                Error::Password(_) if known => Error::Problem("다른 암호가 걸려 있습니다.".into()),
                                e => e,
                            })
                        }
                    }
                })?;
                if broken {
                    continue 'open; // the handle is of no more use
                }
                if !taken {
                    r.process(sys::RAR_SKIP).map_err(|c| tell(c, false))?;
                } else if item.encrypted {
                    intact = true;
                }
            }
        }
        for &i in &picks[next..] {
            job.problem(format!("{}: 파일이 잘렸습니다. 뒷부분이 없습니다.", self.items[i].path));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn letters() {
        assert_eq!(narrow(&wide("비밀 😀")), "비밀 😀");
    }
}
