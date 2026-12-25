//! The engine without a window, for tests/run.py: takes the options of the original project's EngineTest, so that its
//! tests judge this engine too.

use std::path::{Path, PathBuf};
use biozip_core::{sources, text, zipw, *};

fn option(name: &str) -> Option<String> {
    let head = format!("--{name}=");
    std::env::args().find_map(|a| a.strip_prefix(&head).map(String::from))
}

fn run(job: &Job) -> Result<()> {
    let command = std::env::args().nth(1).unwrap_or_default();
    let given: Vec<PathBuf> = std::env::args().skip(2).filter(|a| !a.starts_with("--")).map(PathBuf::from).collect();
    let password = option("password").filter(|p| !p.is_empty());
    let pw = password.as_deref();
    let filter = sources::Filter::default();
    if command == "create" {
        let zstd = option("zstd").as_deref() == Some("1");
        let format = if zstd { Format::ZipZstd } else { Format::of(&given[0]).unwrap_or(Format::Zip) };
        let mut zip = zipw::ZipOptions { password: password.clone(), utf8: option("utf8").as_deref() != Some("0"), ..Default::default() };
        if let Some(l) = option("level") {
            zip.level = l.parse().unwrap();
        }
        if let Some(t) = option("threads") {
            zip.threads = t.parse().unwrap();
        }
        let o = CreateOptions {
            target: given[0].clone(),
            format,
            zip,
            volume: option("volume").map_or(0, |v| v.parse().unwrap()),
            comment: option("comment").unwrap_or_default(),
            test_after: option("test").as_deref() == Some("1"),
            stub: std::env::current_exe().ok(),
            mail_names: false,
        };
        let from = sources::collect(&given[1..], "", &filter, option("root").as_deref() != Some("0"), job)?;
        return create(o, from, job).map(|_| ());
    }
    if command == "repair" {
        println!("saved {}", zipw::repair(&given[0], &given[1], job)?);
        return Ok(());
    }
    if command == "sums" {
        for (name, value) in checksums(&given[0], job)? {
            if given.len() == 1 || given[1..].iter().any(|g| g.as_os_str() == name) {
                println!("{name} {value}");
            }
        }
        return Ok(());
    }
    if command == "copy" {
        return copy_file(&given[0], &given[1], job);
    }
    if command == "update" {
        let from = sources::collect(&given[1..], "", &filter, true, job)?;
        let c = zipw::update(&std::path::absolute(&given[0])?, &from, Default::default(), option("sync").is_some(), job)?;
        println!("{c:?}");
        return Ok(());
    }
    let page = option("page").map_or(0, |p| p.parse().unwrap());
    let a = open(&given[0], pw, page, job)?;
    match command.as_str() {
        "list" => {
            println!("format={} comment={}", a.format(), a.comment());
            for i in a.items() {
                let size = i.size.map_or(-1, |s| s as i64);
                println!("{}|{}|{}|{}|{}|{}", i.path, i.kind as u8, size, text::time_text(i.modified), i.method, i.encryption);
            }
        }
        "extract" => {
            let o = ExtractOptions {
                folder: given[1].clone(),
                base: String::new(),
                on_conflict: OnConflict::Overwrite,
                skip_same: true,
                mail_back: false,
                password,
            };
            extract_to(&*a, &given[0], &all(&*a), &o, job)?;
        }
        "test" => test(&*a, pw, job)?,
        "modify" => {
            let find = |p: &str| a.items().iter().find(|i| i.path == p).map(|i| i.index).expect("no such item");
            let mut c = zipw::Changes { comment: option("comment"), ..Default::default() };
            if let Some(d) = option("delete") {
                c.delete = with_contents(&*a, &[d]).into_iter().collect();
            }
            if let Some(r) = option("rename") {
                c.rename.insert(find(&r), option("to").unwrap());
            }
            c.add = sources::collect(&given[1..], &option("into").unwrap_or_default(), &filter, true, job)?;
            zipw::modify(Path::new(&given[0]), c, zipw::ZipOptions { password, ..Default::default() }, page, job)?;
        }
        _ => return Err(Error::Problem("?".into())),
    }
    Ok(())
}

fn main() {
    text::WINDOWS_NAMES.store(true, std::sync::atomic::Ordering::Relaxed);
    let job = Job::new();
    let started = std::time::Instant::now();
    let mut code = 0;
    let mut stopped = None;
    let outcome = std::thread::scope(|s| {
        let work = s.spawn(|| run(&job));
        if let Some(n) = option("interrupt").map(|n| n.parse::<u64>().unwrap()) {
            let percent = || job.done() * 100 / job.total().max(1);
            while !work.is_finished() && percent() < n {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            let at = percent();
            job.pause(true);
            std::thread::sleep(std::time::Duration::from_millis(500));
            let before = job.done();
            std::thread::sleep(std::time::Duration::from_millis(500));
            println!("at={at} moved={}", job.done() - before);
            stopped = Some(std::time::Instant::now());
            job.cancel();
        }
        work.join().unwrap()
    });
    if let Some(t) = stopped {
        println!("stopped={}", t.elapsed().as_millis());
    }
    if let Err(e) = outcome {
        println!("ERROR {}{e:?}", if matches!(e, Error::Cancelled) { "EJobCancelled " } else { "" });
        code = 2;
    }
    for p in job.problems() {
        println!("PROBLEM {p}");
        code = code.max(1);
    }
    println!("ms={}", started.elapsed().as_millis());
    std::process::exit(code);
}
