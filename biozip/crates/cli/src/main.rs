//! BioZip on the command line. The commands and switches are those of lumiZip and Bandizip's bz.

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use biozip_core::sources::{collect, Filter, Links};
use biozip_core::zipw::{self, Changes, ZipOptions};
use biozip_core::*;

const HELP: &str = "BioZip — 압축 프로그램

  biozip-cli x                                   <압축 파일> [항목 ...]           풀기
  biozip-cli bx <압축 파일 ...>                  여러 개 풀기
  biozip-cli c                                   <압축 파일> <파일 ...>           압축하기
  biozip-cli bc <파일 ...>                       각각 압축하기
  biozip-cli s                                   <폴더 ...>                       폴더 보관: 다시 하면 바뀐 파일만 넣기
  biozip-cli u                                   <압축 파일> <파일 ...>           ZIP에 새 파일과 바뀐 파일만 넣기
  biozip-cli a                                   <압축 파일> <파일 ...>           ZIP에 추가 (-into:폴더)
  biozip-cli d                                   <압축 파일> <항목 ...>           ZIP에서 삭제
  biozip-cli rn <압축 파일> <항목> <새 이름>     ZIP 안에서 이름 바꾸기
  biozip-cli cm <압축 파일> -cmt:설명            ZIP 설명 쓰기
  biozip-cli pw <압축 파일> -np:새암호           암호 바꾸기 (ZIP, 7Z). -np:만 쓰면 없앤다
  biozip-cli l | t <압축 파일>                   목록, 테스트
  biozip-cli cv <압축 파일 ...> -fmt:형식        다른 형식으로 변환
  biozip-cli rp <압축 파일> [새 파일]            손상된 ZIP 복구
  biozip-cli df <압축 파일> <폴더>               압축 파일과 폴더 비교
  biozip-cli dup <폴더 ...>                      같은 파일 찾기 (-min:1m)
  biozip-cli h                                   <파일 ...>                       체크섬

  -o:폴더  -target:auto|name|here  -aoa|-aos|-aou|-aon  -same:keep
  -p:암호  -l:0-9  -v:크기(10m)  -t:스레드  -fmt:zip|zstdzip|exe|7z|tar|tgz|txz|tzst|iso|gz|xz|zst
  -ex:마스크;마스크  -gitignore  -links:keep|skip|follow  -storeroot:no  -mail  -sync  -test  -del
  -cp:코드페이지  -y  -q

종료 코드: 성공 0, 문제 1, 오류나 취소 2";

const COMMANDS: [&str; 18] = ["x", "bx", "c", "bc", "s", "u", "a", "d", "rn", "cm", "pw", "l", "t", "cv", "rp", "df", "dup", "h"];

struct Line {
    command: String,
    paths: Vec<String>,
    switches: Vec<(String, String)>,
}

impl Line {
    fn parse(args: impl Iterator<Item = String>) -> Self {
        let mut line = Line { command: String::new(), paths: vec![], switches: vec![] };
        let mut only_paths = false;
        for (n, a) in args.enumerate() {
            if n == 0 && COMMANDS.contains(&a.to_lowercase().as_str()) {
                line.command = a.to_lowercase();
            } else if a == "--" {
                only_paths = true;
            } else if !only_paths && a.len() > 1 && a.starts_with('-') && !Path::new(&a).exists() {
                let (name, value) = a[1..].split_once(':').unwrap_or((&a[1..], ""));
                line.switches.push((name.to_lowercase(), value.into()));
            } else {
                line.paths.push(a);
            }
        }
        line
    }
    fn has(&self, name: &str) -> bool {
        self.value(name).is_some()
    }
    fn value(&self, name: &str) -> Option<&str> {
        self.switches.iter().rev().find(|s| s.0 == name).map(|s| s.1.as_str())
    }
    fn files(&self, from: usize) -> Vec<PathBuf> {
        self.paths.iter().skip(from).map(PathBuf::from).collect()
    }
    fn path(&self, n: usize) -> Result<&Path> {
        self.paths.get(n).map(Path::new).ok_or(Error::Problem("파일 이름이 빠졌습니다. biozip-cli 만 입력하면 쓰는 법이 나옵니다.".into()))
    }
}

fn bytes(text: &str) -> Result<u64> {
    let t = text.to_lowercase();
    let t = t.trim().trim_end_matches('b');
    let digits = t.trim_end_matches(['k', 'm', 'g']);
    let unit = match &t[digits.len()..] {
        "" => 1,
        "k" => 1 << 10,
        "m" => 1 << 20,
        "g" => 1 << 30,
        _ => 0,
    };
    let n: f64 = digits.trim().parse().unwrap_or(-1.0);
    if unit == 0 || n < 0.0 { problem(format!("크기를 알 수 없습니다: {text}")) } else { Ok((n * unit as f64) as u64) }
}

fn ask(text: &str) -> Option<String> {
    eprint!("{text}");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).ok().filter(|n| *n > 0)?;
    Some(line.trim_end_matches(['\r', '\n']).into())
}

fn filter(l: &Line) -> Filter {
    let mut exclude = Filter::masks(l.value("ex").unwrap_or(""));
    if !l.has("ex") {
        exclude = vec![".DS_Store".into(), "Thumbs.db".into()];
    }
    Filter {
        exclude,
        gitignore: l.has("gitignore"),
        links: match l.value("links") {
            Some("skip") => Links::Skip,
            Some("follow") => Links::Follow,
            _ => Links::Keep,
        },
    }
}

fn zip_options(l: &Line) -> Result<ZipOptions> {
    let number = |name: &str, most: usize| match l.value(name) {
        None => Ok(None),
        Some(v) => v.parse::<usize>().ok().filter(|n| *n <= most).map(Some).ok_or(Error::Problem(format!("-{name}: 0에서 {most} 사이의 수여야 합니다."))),
    };
    let mut o = ZipOptions { password: l.value("p").filter(|p| !p.is_empty()).map(String::from), ..Default::default() };
    if let Some(n) = number("l", 9)? {
        o.level = n as u32;
    }
    if let Some(n) = number("t", 256)?.filter(|n| *n > 0) {
        o.threads = n;
    }
    Ok(o)
}

fn format(l: &Line, target: Option<&Path>) -> Result<Format> {
    match l.value("fmt") {
        Some(f) => Format::by_name(f).ok_or(Error::Problem(format!("모르는 형식입니다: {f}"))),
        None => Ok(target.and_then(Format::of).unwrap_or(Format::Zip)),
    }
}

fn create_options(l: &Line, target: PathBuf, format: Format) -> Result<CreateOptions> {
    Ok(CreateOptions {
        target,
        format,
        zip: zip_options(l)?,
        volume: l.value("v").map_or(Ok(0), bytes)?,
        comment: l.value("cmt").unwrap_or("").into(),
        test_after: l.has("test"),
        stub: std::env::current_exe().ok().filter(|_| !cfg!(target_os = "macos")),
        mail_names: l.has("mail"),
    })
}

fn pack(l: &Line, target: PathBuf, files: &[PathBuf], job: &Job) -> Result<()> {
    let from = collect(files, "", &filter(l), l.value("storeroot") != Some("no"), job)?;
    let o = create_options(l, target, format(l, None).and_then(|f| if l.has("fmt") { Ok(f) } else { format(l, Some(Path::new(&l.paths[0]))) })?)?;
    let password = o.zip.password.clone();
    let made = create(o, from.clone(), job)?;
    for p in &made {
        println!("{}", p.display());
    }
    if l.has("del") {
        delete_sources(made.last().unwrap(), &from, password.as_deref(), true, job)?;
    }
    Ok(())
}

fn unpack(l: &Line, archive: &Path, items: &[String], job: &Job) -> Result<()> {
    let page = l.value("cp").and_then(|p| p.parse().ok()).unwrap_or(0);
    let (a, password) = open_asking(archive, l.value("p"), page, job)?;
    let archive = std::path::absolute(archive)?;
    let here = archive.parent().unwrap_or(Path::new("/")).to_path_buf();
    let parent = l.value("o").map_or(here, PathBuf::from);
    let target = match l.value("target") {
        Some("name") => Target::Name,
        Some("auto") => Target::Auto,
        _ => Target::Here,
    };
    let picks = if items.is_empty() { all(&*a) } else { with_contents(&*a, items) };
    if picks.is_empty() && !items.is_empty() {
        return problem("압축 파일에 그런 항목이 없습니다.");
    }
    let o = ExtractOptions {
        folder: target_folder(&*a, &archive, &parent, target),
        base: String::new(),
        on_conflict: match () {
            _ if l.has("aoa") => OnConflict::Overwrite,
            _ if l.has("aos") => OnConflict::Skip,
            _ if l.has("aou") => OnConflict::Rename,
            _ if l.has("aon") => OnConflict::Newer,
            _ => OnConflict::Ask,
        },
        skip_same: l.value("same") != Some("keep"),
        mail_back: l.has("mail"),
        password,
    };
    let (_, skipped) = extract_to(&*a, &archive, &picks, &o, job)?;
    println!("{}", o.folder.display());
    if skipped > 0 {
        job.note(format!("이미 있는 파일 {skipped}개는 건너뛰었습니다."));
    }
    Ok(())
}

/// An error of one archive is a problem of the whole command.
fn each(paths: &[PathBuf], job: &Job, work: impl Fn(&Path) -> Result<()>) -> Result<()> {
    for p in paths {
        match work(p) {
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(e) => job.problem(format!("{}: {e}", p.display())),
            Ok(()) => {}
        }
    }
    Ok(())
}

fn modify(l: &Line, job: &Job, fill: impl FnOnce(&dyn Archive, &mut Changes) -> Result<()>) -> Result<()> {
    let path = std::path::absolute(l.path(0)?)?;
    let mut o = zip_options(l)?;
    let mut c = Changes::default();
    {
        let a = open(&path, None, 0, job)?;
        if !a.can_modify() {
            return problem("분할되지 않은 ZIP 파일만 수정할 수 있습니다.");
        }
        fill(&*a, &mut c)?;
        if a.encrypted() && !c.add.is_empty() {
            o.password = Some(ask_password(&*a, o.password.as_deref(), job)?);
        }
    }
    zipw::modify(&path, c, o, 0, job)
}

fn some(picks: Vec<usize>) -> Result<Vec<usize>> {
    if picks.is_empty() { problem("압축 파일에 그런 항목이 없습니다.") } else { Ok(picks) }
}

fn run(l: &Line, job: &Job) -> Result<()> {
    match l.command.as_str() {
        "x" => unpack(l, l.path(0)?, &l.paths[1..], job)?,
        "bx" => each(&l.files(0), job, |p| unpack(l, p, &[], job))?,
        "c" => {
            let mut target = PathBuf::from(l.path(0)?);
            l.path(1)?;
            if Format::of(&target).is_none() {
                target = format!("{}.{}", target.display(), format(l, None)?.extension()).into();
            }
            pack(l, target, &l.files(1), job)?
        }
        "bc" => each(&l.files(0), job, |p| {
            let full = std::path::absolute(p)?;
            let f = format(l, None)?;
            let name = if full.is_dir() || f.single() { full.file_name() } else { full.file_stem() }.unwrap_or_default().to_string_lossy().into_owned();
            let folder = l.value("o").map_or(full.parent().unwrap_or(Path::new("/")).to_path_buf(), PathBuf::from);
            let mut target = folder.join(format!("{name}.{}", f.extension()));
            if target.exists() {
                target = disk::free_name(&target, |_| false);
            }
            let made = create(create_options(l, target, f)?, collect(&[full], "", &filter(l), true, job)?, job)?;
            made.iter().for_each(|p| println!("{}", p.display()));
            Ok(())
        })?,
        "s" => each(&l.files(0), job, |p| {
            let (zip, counts) = store(p, l.value("o").map(Path::new), &filter(l), zip_options(l)?, l.has("sync"), job)?;
            println!("{}: 추가 {}, 변경 {}, 삭제 {}, 그대로 {}", zip.display(), counts.added, counts.changed, counts.removed, counts.same + counts.touched);
            Ok(())
        })?,
        "u" => {
            let path = std::path::absolute(l.path(0)?)?;
            let from = collect(&l.files(1), l.value("into").unwrap_or(""), &filter(l), l.value("storeroot") != Some("no"), job)?;
            let c = zipw::update(&path, &from, zip_options(l)?, l.has("sync"), job)?;
            println!("추가 {}, 변경 {}, 삭제 {}, 그대로 {}", c.added, c.changed, c.removed, c.same + c.touched);
        }
        "a" => {
            l.path(1)?;
            let from = collect(&l.files(1), l.value("into").unwrap_or(""), &filter(l), true, job)?;
            modify(l, job, |_, c| {
                c.add = from;
                Ok(())
            })?
        }
        "d" => modify(l, job, |a, c| {
            c.delete = some(with_contents(a, &l.paths[1..]))?.into_iter().collect();
            Ok(())
        })?,
        "rn" => {
            l.path(2)?;
            modify(l, job, |a, c| {
                let (old, new) = (l.paths[1].trim_matches('/'), text::item_path(&l.paths[2]));
                for i in some(with_contents(a, &[old.into()]))? {
                    c.rename.insert(i, format!("{new}{}", &a.items()[i].path[old.len()..]));
                }
                Ok(())
            })?
        }
        "cm" => modify(l, job, |_, c| {
            c.comment = Some(l.value("cmt").unwrap_or("").into());
            Ok(())
        })?,
        "pw" => {
            let new = l.value("np").ok_or(Error::Problem("-np:새암호 를 함께 써 주세요.".into()))?;
            change_password(&std::path::absolute(l.path(0)?)?, l.value("p"), Some(new.to_string()).filter(|p| !p.is_empty()), job)?
        }
        "l" => {
            let page = l.value("cp").and_then(|p| p.parse().ok()).unwrap_or(0);
            let (a, _) = open_asking(l.path(0)?, l.value("p"), page, job)?;
            println!("{}  {}", a.format(), a.comment());
            let mut total = 0;
            for i in a.items() {
                total += i.size.unwrap_or(0);
                let size = if i.kind == Kind::Folder { "-".into() } else { i.size.map_or("?".into(), |s| s.to_string()) };
                println!("{:19}  {size:>14}  {}{}{}", text::time_text(i.modified), if i.encrypted { "* " } else { "" }, i.path, if i.kind == Kind::Folder { "/" } else { "" });
            }
            println!("{}개, {}", a.items().len(), size_text(total));
        }
        "t" => each(&l.files(0), job, |p| {
            let before = job.problem_count();
            let (a, password) = open_asking(p, l.value("p"), 0, job)?;
            test(&*a, password.as_deref(), job)?;
            if job.problem_count() == before {
                println!("{}: 이상 없음", p.display());
            }
            Ok(())
        })?,
        "cv" => {
            let f = format(l, None)?;
            if !l.has("fmt") {
                return problem("-fmt:형식 을 함께 써 주세요.");
            }
            each(&l.files(0), job, |p| {
                let full = std::path::absolute(p)?;
                let folder = l.value("o").map_or(full.parent().unwrap_or(Path::new("/")).to_path_buf(), PathBuf::from);
                let mut target = folder.join(format!("{}.{}", stem_of(&full), f.extension()));
                if target.exists() {
                    target = disk::free_name(&target, |_| false);
                }
                let new = l.value("np").map(|p| Some(p.to_string()).filter(|p| !p.is_empty()));
                let made = convert(&full, l.value("p"), create_options(l, target, f)?, new, job)?;
                made.iter().for_each(|p| println!("{}", p.display()));
                if l.has("del") && job.problem_count() == 0 {
                    remove(&full, true);
                }
                Ok(())
            })?
        }
        "rp" => {
            let from = l.path(0)?;
            let to = l.paths.get(1).map_or_else(|| from.with_file_name(format!("{}_복구.zip", stem_of(from))), PathBuf::from);
            if to.exists() {
                return problem(format!("이미 있는 파일입니다: {}", to.display()));
            }
            println!("{}개를 살렸습니다: {}", zipw::repair(from, &to, job)?, to.display());
        }
        "df" => {
            let (a, password) = open_asking(l.path(0)?, l.value("p"), 0, job)?;
            let c = compare(&*a, &std::path::absolute(l.path(1)?)?, password.as_deref(), job)?;
            for (what, list) in [("다름", &c.different), ("압축 파일에만", &c.only_archive), ("폴더에만", &c.only_folder), ("비교 못 함", &c.failed)] {
                list.iter().for_each(|p| job.problem(format!("{what}: {p}")));
            }
            println!("같은 파일 {}개", c.same);
        }
        "dup" => {
            for (size, paths) in duplicates(&l.files(0), l.value("min").map_or(Ok(1), bytes)?, job)? {
                println!("{} × {}", size_text(size), paths.len());
                paths.iter().for_each(|p| println!("  {}", p.display()));
            }
        }
        "h" => each(&l.files(0), job, |p| {
            println!("{}", p.display());
            for (name, value) in checksums(p, job)? {
                println!("  {name:8}{value}");
            }
            Ok(())
        })?,
        _ => println!("{HELP}"),
    }
    Ok(())
}

/// This program with a ZIP behind it: unpacks that beside itself.
fn self_extract(program: &Path) -> Result<()> {
    println!("BioZip 압축 풀기");
    let mut job = Job::new();
    job.on_password = Some(Box::new(|_, wrong| ask(if wrong { "암호가 맞지 않습니다. 다시: " } else { "암호: " }).filter(|p| !p.is_empty())));
    job.on_conflict = Some(Box::new(question));
    let a = open(program, None, 0, &job)?;
    let here = target_folder(&*a, program, program.parent().unwrap_or(Path::new(".")), Target::Name);
    let folder = match ask(&format!("풀 폴더 [{}]: ", here.display())) {
        Some(s) if !s.is_empty() => PathBuf::from(s),
        _ => here,
    };
    let o = ExtractOptions { folder, base: String::new(), on_conflict: OnConflict::Ask, skip_same: true, mail_back: false, password: None };
    extract_to(&*a, program, &all(&*a), &o, &job)?;
    job.problems().iter().for_each(|p| eprintln!("{p}"));
    println!("{}에 풀었습니다.", o.folder.display());
    Ok(())
}

fn question(c: &Conflict) -> (OnConflict, bool) {
    loop {
        let told = ask(&format!("이미 있습니다: {}\n  [O]덮어쓰기 [S]건너뛰기 [R]이름 바꾸기, 모두 같게 하려면 두 번 (예: SS): ", c.path)).unwrap_or("ss".into()).to_lowercase();
        let action = match told.chars().next() {
            Some('o') => OnConflict::Overwrite,
            Some('s') => OnConflict::Skip,
            Some('r') => OnConflict::Rename,
            _ => continue,
        };
        return (action, told.len() > 1);
    }
}

fn main() {
    if let Ok(me) = std::env::current_exe() {
        if is_self_extracting(&me) {
            let code = match self_extract(&me) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("{e}");
                    2
                }
            };
            if cfg!(windows) {
                ask("엔터 키를 누르면 닫힙니다. ");
            }
            std::process::exit(code);
        }
    }
    let l = Line::parse(std::env::args().skip(1));
    let mut job = Job::new();
    if std::io::stdin().is_terminal() && !l.has("y") {
        job.on_password = Some(Box::new(|name, wrong| ask(&format!("{name} {}: ", if wrong { "암호가 맞지 않습니다. 다시" } else { "암호" })).filter(|p| !p.is_empty())));
        job.on_conflict = Some(Box::new(question));
    }
    let job = Arc::new(job);
    if std::io::stderr().is_terminal() && !l.has("q") && !["l", ""].contains(&l.command.as_str()) {
        let seen = Arc::downgrade(&job);
        std::thread::spawn(move || {
            while let Some(j) = seen.upgrade() {
                if j.total() > 64 << 20 {
                    eprint!("\r{:3}%", (j.done().min(j.total()) * 100 / j.total()).min(99));
                }
                drop(j);
                std::thread::sleep(Duration::from_millis(200));
            }
        });
    }
    let done = run(&l, &job);
    job.notes().iter().for_each(|n| eprintln!("{n}"));
    job.problems().iter().for_each(|p| eprintln!("문제: {p}"));
    std::process::exit(match done {
        Err(e) => {
            eprintln!("{e}");
            2
        }
        Ok(()) if job.problem_count() > 0 => 1,
        Ok(()) => 0,
    });
}
