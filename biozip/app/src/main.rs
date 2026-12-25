//! BioZip's window. The page asks for work through `run_job`; questions and progress go back to it as events.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod preview;
mod shell;

use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_opener::OpenerExt;
use biozip_core::sources::{collect, Filter, Links, Source};
use biozip_core::zipw::{self, Changes, ZipOptions};
use biozip_core::*;

/// The archive a window shows.
struct Shown {
    archive: Opened,
    path: PathBuf,
    password: Option<String>,
}

struct Running {
    job: Arc<Job>,
    answer: Mutex<mpsc::Sender<Value>>,
}

#[derive(Default)]
struct Desk {
    shown: Mutex<HashMap<String, Shown>>,
    running: Mutex<HashMap<String, Running>>,
    /// what a new window is to begin with: a mode and files
    given: Mutex<HashMap<String, (String, Vec<String>)>>,
    windows: AtomicUsize,
    /// files opened from an archive; goes when the program ends
    temp: Mutex<Option<tempfile::TempDir>>,
}

type Reply = std::result::Result<Value, Value>;

fn failure(e: Error) -> Value {
    json!({ "kind": match e { Error::Cancelled => "cancelled", Error::Password(_) => "password", _ => "problem" }, "text": e.to_string() })
}

fn text(v: &Value, key: &str) -> Option<String> {
    v[key].as_str().filter(|s| !s.is_empty()).map(String::from)
}
fn on(v: &Value, key: &str) -> bool {
    v[key].as_bool().unwrap_or(false)
}
fn paths(v: &Value, key: &str) -> Vec<PathBuf> {
    v[key].as_array().into_iter().flatten().filter_map(|p| p.as_str()).map(PathBuf::from).collect()
}
fn numbers(v: &Value, key: &str) -> Vec<usize> {
    let mut n: Vec<usize> = v[key].as_array().into_iter().flatten().filter_map(|p| p.as_u64()).map(|n| n as usize).collect();
    n.sort_unstable();
    n.dedup();
    n
}
fn the_path(v: &Value, key: &str) -> Result<PathBuf> {
    text(v, key).map(PathBuf::from).ok_or(Error::Problem("파일을 골라 주세요.".into()))
}

fn filter(a: &Value) -> Filter {
    Filter {
        exclude: Filter::masks(&text(a, "exclude").unwrap_or_default()),
        gitignore: on(a, "gitignore"),
        links: match a["links"].as_str() {
            Some("skip") => Links::Skip,
            Some("follow") => Links::Follow,
            _ => Links::Keep,
        },
    }
}

fn zip_options(a: &Value) -> ZipOptions {
    let mut o = ZipOptions { password: text(a, "password"), utf8: a["utf8"].as_bool().unwrap_or(true), ..Default::default() };
    if let Some(l) = a["level"].as_u64() {
        o.level = l.min(9) as u32;
    }
    if let Some(t) = a["threads"].as_u64().filter(|t| *t > 0) {
        o.threads = t.min(256) as usize;
    }
    o
}

fn conflict(name: Option<&str>) -> OnConflict {
    match name {
        Some("overwrite") => OnConflict::Overwrite,
        Some("skip") => OnConflict::Skip,
        Some("rename") => OnConflict::Rename,
        Some("newer") => OnConflict::Newer,
        _ => OnConflict::Ask,
    }
}

/// The program that goes in front of a self-extracting archive.
fn stub() -> Option<PathBuf> {
    let name = if cfg!(windows) { "biozip-cli.exe" } else { "biozip-cli" };
    let p = std::env::current_exe().ok()?.with_file_name(name);
    (p.is_file() && !cfg!(target_os = "macos")).then_some(p)
}

fn create_options(a: &Value, target: PathBuf, format: Format) -> CreateOptions {
    CreateOptions {
        target,
        format,
        zip: zip_options(a),
        volume: a["volume"].as_u64().unwrap_or(0),
        comment: text(a, "comment").unwrap_or_default(),
        test_after: on(a, "testAfter"),
        stub: stub(),
        mail_names: on(a, "mailNames"),
    }
}

fn free(target: PathBuf) -> PathBuf {
    if target.exists() { disk::free_name(&target, |_| false) } else { target }
}

fn describe(s: &Shown) -> Value {
    let a = &s.archive;
    let items: Vec<Value> = a
        .items()
        .iter()
        .map(|i| json!([i.path, i.kind as u8, i.size, i.packed, i.modified, i.encrypted, i.method, i.comment, i.crc.map(|c| format!("{c:08X}"))]))
        .collect();
    json!({
        "path": s.path, "name": s.path.file_name().unwrap_or_default().to_string_lossy(), "format": a.format(), "comment": a.comment(),
        "page": a.code_page(), "canModify": a.can_modify(), "encrypted": a.encrypted(), "size": volumes::Volumes::open(&s.path).map(|v| v.size).unwrap_or(0),
        "split": volumes::parts_of(&s.path).len() > 1, "items": items,
    })
}

struct Work<'a> {
    app: &'a AppHandle,
    window: &'a str,
    args: &'a Value,
    job: &'a Job,
}

impl Work<'_> {
    fn desk(&self) -> State<'_, Desk> {
        self.app.state::<Desk>()
    }
    fn shown(&self) -> Result<(Opened, PathBuf, Option<String>)> {
        let desk = self.desk();
        let shown = desk.shown.lock().unwrap();
        let s = shown.get(self.window).ok_or(Error::Problem("열어 둔 압축 파일이 없습니다.".into()))?;
        Ok((s.archive.clone(), s.path.clone(), s.password.clone()))
    }
    fn show(&self, path: &Path, page: u32, password: Option<&str>) -> Result<Value> {
        let path = volumes::main_part(&std::path::absolute(path)?);
        let (archive, password) = open_asking(&path, password, page, self.job)?;
        let shown = Shown { archive, path, password };
        let told = describe(&shown);
        self.desk().shown.lock().unwrap().insert(self.window.into(), shown);
        Ok(told)
    }
    fn remember(&self, password: Option<String>) {
        if let (Some(p), Some(s)) = (password, self.desk().shown.lock().unwrap().get_mut(self.window)) {
            s.password = Some(p);
        }
    }
    /// Changes the ZIP that is shown and shows it anew.
    fn modify(&self, fill: impl FnOnce(&dyn Archive, &mut Changes) -> Result<()>) -> Result<Value> {
        let (archive, path, password) = self.shown()?;
        let mut options = zip_options(self.args);
        options.password = password.clone();
        let mut c = Changes::default();
        fill(&*archive, &mut c)?;
        if archive.encrypted() && !c.add.is_empty() {
            options.password = Some(ask_password(&*archive, password.as_deref(), self.job)?);
        }
        let page = archive.code_page();
        drop(archive);
        self.desk().shown.lock().unwrap().remove(self.window);
        let changed = zipw::modify(&path, c, options.clone(), page, self.job);
        let shown = self.show(&path, 0, options.password.as_deref());
        changed.and(shown)
    }

    fn run(&self, op: &str) -> Result<Value> {
        let (a, job) = (self.args, self.job);
        match op {
            "open" => self.show(&the_path(a, "path")?, a["page"].as_u64().unwrap_or(0) as u32, None),
            "close" => {
                self.desk().shown.lock().unwrap().remove(self.window);
                Ok(Value::Null)
            }
            "extract" => {
                let (archive, path, password) = match text(a, "path") {
                    Some(p) => {
                        let p = volumes::main_part(&std::path::absolute(p)?);
                        let (o, w) = open_asking(&p, None, 0, job)?;
                        (o, p, w)
                    }
                    None => self.shown()?,
                };
                let picks = if a["picks"].is_array() { numbers(a, "picks") } else { all(&*archive) };
                let picks: Vec<usize> = picks.into_iter().filter(|i| *i < archive.items().len()).collect();
                let beside = path.parent().unwrap_or(Path::new("/")).to_path_buf();
                let parent = text(a, "folder").map_or(beside, PathBuf::from);
                let target = match a["target"].as_str() {
                    Some("name") => Target::Name,
                    Some("here") => Target::Here,
                    _ => Target::Auto,
                };
                let o = ExtractOptions {
                    folder: target_folder(&*archive, &path, &parent, target),
                    base: text(a, "base").unwrap_or_default(),
                    on_conflict: conflict(a["onConflict"].as_str()),
                    skip_same: a["skipSame"].as_bool().unwrap_or(true),
                    mail_back: on(a, "mailBack"),
                    password,
                };
                let whole = picks.len() == archive.items().len();
                let (password, skipped) = extract_to(&*archive, &path, &picks, &o, job)?;
                self.remember(password);
                if on(a, "deleteAfter") {
                    if whole && skipped == 0 && job.problem_count() == 0 {
                        drop(archive);
                        self.desk().shown.lock().unwrap().retain(|_, s| s.path != path);
                        volumes::parts_of(&path).iter().for_each(|p| {
                            remove(p, true);
                        });
                    } else {
                        job.note("풀지 않은 파일이 있어 압축 파일을 지우지 않았습니다.");
                    }
                }
                Ok(json!({ "folder": o.folder, "skipped": skipped }))
            }
            "create" => {
                let files = paths(a, "files");
                // the new archive never takes the place of what goes into it
                if !on(a, "each") && files.contains(&the_path(a, "target")?) {
                    return Err(Error::Problem("압축할 파일과 같은 이름으로는 저장할 수 없습니다. 다른 이름을 적어 주세요.".into()));
                }
                let format = Format::by_name(a["format"].as_str().unwrap_or("zip")).unwrap_or(Format::Zip);
                let sets: Vec<(PathBuf, Vec<PathBuf>)> = if on(a, "each") {
                    let folder = the_path(a, "target")?.parent().map(Path::to_path_buf).unwrap_or_default();
                    files
                        .iter()
                        .map(|f| {
                            let name = if f.is_dir() || format.single() { f.file_name() } else { f.file_stem() }.unwrap_or_default().to_string_lossy().into_owned();
                            (free(folder.join(format!("{name}.{}", format.extension()))), vec![f.clone()])
                        })
                        .collect()
                } else {
                    vec![(the_path(a, "target")?, files)]
                };
                let mut made = vec![];
                for (target, files) in sets {
                    let from: Vec<Source> = collect(&files, "", &filter(a), true, job)?;
                    let o = create_options(a, target, format);
                    let password = o.zip.password.clone();
                    let parts = create(o, from.clone(), job)?;
                    let main = parts.last().cloned().unwrap_or_default();
                    if on(a, "deleteSources") {
                        delete_sources(&main, &from, password.as_deref(), true, job)?;
                    }
                    made.push(volumes::main_part(&main));
                }
                Ok(json!({ "made": made }))
            }
            "test" => {
                let (archive, _, password) = self.shown()?;
                let p = extract(&*archive, &all(&*archive), password.as_deref(), &TestSink, job)?;
                self.remember(p);
                Ok(json!({ "count": archive.items().iter().filter(|i| i.kind == Kind::File).count() }))
            }
            "add" => {
                let from = collect(&paths(a, "files"), &text(a, "into").unwrap_or_default(), &filter(a), true, job)?;
                self.modify(|_, c| {
                    c.add = from;
                    Ok(())
                })
            }
            "delete" => self.modify(|_, c| {
                c.delete = numbers(a, "picks").into_iter().collect();
                Ok(())
            }),
            "rename" => self.modify(|archive, c| {
                let (from, to) = (text(a, "from").unwrap_or_default(), biozip_core::text::item_path(&text(a, "to").unwrap_or_default()));
                if to.is_empty() {
                    return problem("이름이 비어 있습니다.");
                }
                for i in with_contents(archive, &[from.clone()]) {
                    c.rename.insert(i, format!("{to}{}", &archive.items()[i].path[from.len()..]));
                }
                Ok(())
            }),
            "comment" => self.modify(|_, c| {
                c.comment = Some(a["comment"].as_str().unwrap_or("").into());
                Ok(())
            }),
            "password" => {
                let (archive, path, password) = self.shown()?;
                drop(archive);
                self.desk().shown.lock().unwrap().remove(self.window);
                let new = text(a, "new");
                let changed = change_password(&path, password.as_deref(), new.clone(), job);
                let shown = self.show(&path, 0, if changed.is_ok() { new.as_deref() } else { password.as_deref() });
                changed.and(shown)
            }
            "convert" => {
                let from = the_path(a, "path")?;
                let format = Format::by_name(a["format"].as_str().unwrap_or("zip")).unwrap_or(Format::Zip);
                let target = free(from.with_file_name(format!("{}.{}", stem_of(&from), format.extension())));
                let mut options = a.clone();
                options["password"] = Value::Null;
                let known = self.shown().ok().filter(|s| s.1 == from).and_then(|s| s.2);
                let made = convert(&from, known.as_deref(), create_options(&options, target, format), None, job)?;
                Ok(json!({ "made": made }))
            }
            "repair" => {
                let from = the_path(a, "path")?;
                let to = free(from.with_file_name(format!("{}_복구.zip", stem_of(&from))));
                let count = zipw::repair(&from, &to, job)?;
                Ok(json!({ "count": count, "made": [to] }))
            }
            "compare" => {
                let (archive, _, password) = self.shown()?;
                let c = compare(&*archive, &the_path(a, "folder")?, password.as_deref(), job)?;
                Ok(json!({ "same": c.same, "different": c.different, "onlyArchive": c.only_archive, "onlyFolder": c.only_folder, "failed": c.failed }))
            }
            "duplicates" => {
                let groups = duplicates(&paths(a, "folders"), a["min"].as_u64().unwrap_or(1), job)?;
                Ok(json!(groups.into_iter().map(|(size, paths)| json!({ "size": size, "paths": paths })).collect::<Vec<_>>()))
            }
            "trash" => {
                // one of each group stays, and only what is still the same goes
                let mut gone = vec![];
                for g in a["groups"].as_array().into_iter().flatten() {
                    let keep = the_path(g, "keep")?;
                    let hash = |p: &Path| checksums(p, &Job::new()).ok().map(|c| c[3].1.clone());
                    let want = hash(&keep);
                    for p in paths(g, "remove") {
                        job.check()?;
                        if p != keep && want.is_some() && hash(&p) == want && remove(&p, true) {
                            gone.push(p);
                        } else {
                            job.problem(format!("{}: 지우지 않았습니다.", p.display()));
                        }
                    }
                }
                Ok(json!(gone))
            }
            "checksums" => {
                let path = the_path(a, "path")?;
                Ok(json!({ "path": path, "sums": checksums(&path, job)? }))
            }
            "store" => {
                let mut all = vec![];
                for f in paths(a, "files") {
                    let to = text(a, "storeFolder").map(PathBuf::from);
                    let (zip, c) = store(&f, to.as_deref(), &filter(a), zip_options(a), on(a, "sync"), job)?;
                    all.push(json!({ "zip": zip, "added": c.added, "changed": c.changed, "removed": c.removed, "same": c.same + c.touched }));
                }
                Ok(json!(all))
            }
            "copy" => {
                let (_, path, _) = self.shown()?;
                let to = the_path(a, "to")?;
                copy_file(&path, &to, job)?;
                Ok(json!({ "made": [to] }))
            }
            "preview" => {
                let (archive, _, password) = self.shown()?;
                let i = a["index"].as_u64().unwrap_or(0) as usize;
                preview::of(&*archive, i, password.as_deref(), on(a, "large"), job)
            }
            "launch" => {
                let (archive, path, password) = self.shown()?;
                let i = a["index"].as_u64().unwrap_or(0) as usize;
                let item = archive.items().get(i).ok_or(Error::Problem("없는 항목입니다.".into()))?;
                let desk = self.desk();
                let folder = {
                    let mut temp = desk.temp.lock().unwrap();
                    if temp.is_none() {
                        *temp = Some(tempfile::Builder::new().prefix("biozip-").tempdir().map_err(volumes::disk_error)?);
                    }
                    temp.as_ref().unwrap().path().join(desk.windows.fetch_add(1, Relaxed).to_string())
                };
                let base = item.path.rsplit_once('/').map_or(String::new(), |p| p.0.into());
                let o = ExtractOptions { folder: folder.clone(), base, on_conflict: OnConflict::Overwrite, skip_same: false, mail_back: false, password };
                let (password, _) = extract_to(&*archive, &path, &[i], &o, job)?;
                self.remember(password);
                if job.problem_count() == 0 {
                    let file = folder.join(biozip_core::text::safe_name(item.name()));
                    self.app.opener().open_path(file.to_string_lossy(), None::<&str>).map_err(|e| Error::Problem(e.to_string()))?;
                }
                Ok(Value::Null)
            }
            "discard" => {
                let (archive, path, _) = self.shown()?;
                drop(archive);
                self.desk().shown.lock().unwrap().remove(self.window);
                for p in volumes::parts_of(&path) {
                    if !remove(&p, true) {
                        return problem(format!("휴지통으로 옮기지 못했습니다: {}", p.display()));
                    }
                }
                Ok(Value::Null)
            }
            _ => problem(format!("모르는 작업입니다: {op}")),
        }
    }
}

#[tauri::command]
async fn run_job(app: AppHandle, window: WebviewWindow, id: String, op: String, args: Value) -> Reply {
    let label = window.label().to_string();
    let (answer, answers) = mpsc::channel::<Value>();
    let answers = Arc::new(Mutex::new(answers));
    let ask = {
        let (window, id) = (window.clone(), id.clone());
        move |question: Value| -> Option<Value> {
            let answers = answers.lock().unwrap();
            window.emit_to(window.label(), "ask", json!({ "id": id, "question": question })).ok()?;
            answers.recv().ok()
        }
    };
    let ask = Arc::new(ask);
    let mut job = Job::new();
    let a = ask.clone();
    job.on_password = Some(Box::new(move |name, wrong| a(json!({ "kind": "password", "name": name, "wrong": wrong }))?.as_str().filter(|p| !p.is_empty()).map(String::from)));
    job.on_conflict = Some(Box::new(move |c| {
        let told = ask(json!({ "kind": "conflict", "path": c.path, "oldSize": c.old_size, "oldModified": c.old_modified, "newSize": c.new_size, "newModified": c.new_modified }));
        let told = told.unwrap_or(Value::Null);
        match told["action"].as_str() {
            None => (OnConflict::Skip, true),
            name => (conflict(name), on(&told, "all")),
        }
    }));
    let job = Arc::new(job);
    let desk = app.state::<Desk>();
    desk.running.lock().unwrap().insert(id.clone(), Running { job: job.clone(), answer: Mutex::new(answer) });

    let (stop, stopped) = mpsc::channel::<()>();
    let ticker = {
        let (window, id, job) = (window.clone(), id.clone(), job.clone());
        std::thread::spawn(move || {
            while stopped.recv_timeout(Duration::from_millis(120)) == Err(mpsc::RecvTimeoutError::Timeout) {
                let _ = window.emit_to(window.label(), "progress", json!({ "id": id, "done": job.done(), "total": job.total(), "current": job.current(), "problems": job.problem_count() }));
            }
        })
    };
    let (handle, work) = (app.clone(), job.clone());
    let done = tauri::async_runtime::spawn_blocking(move || Work { app: &handle, window: &label, args: &args, job: &work }.run(&op)).await;
    drop(stop);
    let _ = ticker.join();
    desk.running.lock().unwrap().remove(&id);
    match done {
        Ok(Ok(value)) => Ok(json!({ "value": value, "problems": job.problems(), "notes": job.notes() })),
        Ok(Err(e)) => Err(failure(e)),
        Err(e) => Err(json!({ "kind": "problem", "text": format!("작업이 뜻밖에 끝났습니다: {e}") })),
    }
}

#[tauri::command]
fn answer(desk: State<Desk>, id: String, value: Value) {
    if let Some(r) = desk.running.lock().unwrap().get(&id) {
        let _ = r.answer.lock().unwrap().send(value);
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Control {
    Pause,
    Resume,
    Cancel,
}

#[tauri::command]
fn control(desk: State<Desk>, id: String, what: Control) {
    if let Some(r) = desk.running.lock().unwrap().get(&id) {
        match what {
            Control::Pause => r.job.pause(true),
            Control::Resume => r.job.pause(false),
            Control::Cancel => {
                r.job.cancel();
                // whoever waits for an answer gets none
                let _ = r.answer.lock().unwrap().send(Value::Null);
            }
        }
    }
}

fn settings_file(app: &AppHandle) -> Option<PathBuf> {
    Some(app.path().app_config_dir().ok()?.join("settings.json"))
}

#[tauri::command]
fn startup(app: AppHandle, window: WebviewWindow, desk: State<Desk>) -> Value {
    let (mode, files) = desk.given.lock().unwrap().remove(window.label()).unwrap_or_default();
    let settings: Value = settings_file(&app).and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(json!({}));
    json!({
        "version": app.package_info().version.to_string(), "system": std::env::consts::OS, "mode": mode, "files": files, "settings": settings,
        "canSelfExtract": stub().is_some(), "cores": cores(), "pages": biozip_core::text::PAGES, "integration": shell::state(),
    })
}

#[tauri::command]
fn save_settings(app: AppHandle, settings: Value) -> std::result::Result<(), String> {
    let path = settings_file(&app).ok_or("설정 폴더를 찾지 못했습니다.")?;
    let write = || -> std::io::Result<()> {
        std::fs::create_dir_all(path.parent().unwrap())?;
        let temp = path.with_extension("tmp");
        std::fs::write(&temp, serde_json::to_vec_pretty(&settings)?)?;
        std::fs::rename(temp, &path)
    };
    write().map_err(|e| e.to_string())
}

/// Which of these are there, and what they are: for recent files and for what was dropped.
#[tauri::command]
fn look(paths: Vec<String>) -> Vec<Value> {
    paths
        .into_iter()
        .map(|p| {
            let meta = std::fs::metadata(&p).ok();
            let path = Path::new(&p);
            json!({
                "path": p, "name": path.file_name().unwrap_or_default().to_string_lossy(), "folder": path.parent().map(|f| f.to_string_lossy()),
                "exists": meta.is_some(), "isFolder": meta.as_ref().is_some_and(|m| m.is_dir()), "size": meta.as_ref().map(|m| m.len()),
                "modified": meta.and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()),
                "archive": is_archive_name(path),
            })
        })
        .collect()
}

/// Where the archive of these files would go: beside the first, named after what they have in common.
#[tauri::command]
fn suggest(files: Vec<PathBuf>, format: String, into: Option<PathBuf>) -> String {
    let f = Format::by_name(&format).unwrap_or(Format::Zip);
    let Some(first) = files.first() else { return String::new() };
    let folder = first.parent().unwrap_or(Path::new("/"));
    let name = match files.len() {
        1 if first.is_dir() || f.single() => first.file_name(),
        1 => first.file_stem(),
        _ => folder.file_name().or(first.file_stem()),
    };
    let name = name.map_or("압축".into(), |n| n.to_string_lossy().into_owned());
    free(into.as_deref().unwrap_or(folder).join(format!("{name}.{}", f.extension()))).to_string_lossy().into_owned()
}

/// This path, or with a number when it is taken.
#[tauri::command]
fn unused(path: PathBuf) -> String {
    free(path).to_string_lossy().into_owned()
}

#[tauri::command]
fn reveal(app: AppHandle, path: PathBuf) -> std::result::Result<(), String> {
    let o = app.opener();
    if path.is_dir() { o.open_path(path.to_string_lossy(), None::<&str>) } else { o.reveal_item_in_dir(path) }.map_err(|e| e.to_string())
}

/// Only pages of this project.
#[tauri::command]
fn visit(app: AppHandle, url: String) -> std::result::Result<(), String> {
    if !url.starts_with("https://github.com/databiome/lumiStudio-samples") {
        return Err("열 수 없는 주소입니다.".into());
    }
    app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
fn integrate(menu: bool, files: Vec<String>) -> std::result::Result<Value, String> {
    shell::set(menu, &files).map_err(|e| e.to_string())?;
    Ok(shell::state())
}

#[tauri::command]
fn integration() -> Value {
    shell::state()
}

/// Windows lets only the user choose what opens a file: its page for that, on BioZip's own list where Windows knows how.
#[tauri::command]
fn default_apps(app: AppHandle) -> std::result::Result<(), String> {
    app.opener().open_url("ms-settings:defaultapps?registeredAppUser=BioZip", None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
fn new_window(app: AppHandle, files: Vec<String>) -> std::result::Result<(), String> {
    window(&app, "", files).map_err(|e| e.to_string())
}

fn window(app: &AppHandle, mode: &str, files: Vec<String>) -> tauri::Result<()> {
    let desk = app.state::<Desk>();
    let label = format!("w{}", desk.windows.fetch_add(1, Relaxed));
    desk.given.lock().unwrap().insert(label.clone(), (mode.into(), files));
    let b = WebviewWindowBuilder::new(app, &label, WebviewUrl::App("index.html".into())).title("BioZip").inner_size(980.0, 660.0).min_inner_size(560.0, 420.0);
    #[cfg(target_os = "macos")]
    let b = b.title_bar_style(tauri::TitleBarStyle::Overlay).hidden_title(true);
    b.build().map(|_| ())
}

fn main() {
    let mut mode = String::new();
    let mut files = vec![];
    for a in std::env::args().skip(1) {
        match a.strip_prefix("--") {
            Some(m) if ["extract", "extract-here", "compress", "store"].contains(&m) => mode = m.into(),
            Some("unregister") => {
                let _ = shell::set(false, &[]);
                return;
            }
            // macOS starts programs with -psn_...
            _ if a.starts_with('-') => {}
            _ => files.push(std::path::absolute(&a).map_or(a, |p| p.to_string_lossy().into_owned())),
        }
    }
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(Desk::default())
        .invoke_handler(tauri::generate_handler![run_job, answer, control, startup, save_settings, look, suggest, unused, reveal, visit, integrate, integration, default_apps, new_window])
        .setup(move |app| {
            // until 0.1.1 the program was called Ziome: its settings and what it registered go on here
            if let Some(ours) = settings_file(app.handle()).filter(|p| !p.exists()) {
                if let Some(folder) = ours.parent() {
                    if folder.with_file_name("io.databiome.ziome").join("settings.json").is_file() {
                        let _ = std::fs::create_dir_all(folder);
                        let _ = std::fs::copy(folder.with_file_name("io.databiome.ziome").join("settings.json"), &ours);
                    }
                }
            }
            shell::take_over();
            Ok(window(app.handle(), &mode, files)?)
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::Destroyed = event {
                window.state::<Desk>().shown.lock().unwrap().remove(window.label());
            }
        })
        .build(tauri::generate_context!())
        .expect("BioZip could not start");
    app.run(|_app, _event| {
        #[cfg(target_os = "macos")]
        if let tauri::RunEvent::Opened { urls } = &_event {
            let files: Vec<String> = urls.iter().filter_map(|u| u.to_file_path().ok()).map(|p| p.to_string_lossy().into_owned()).collect();
            let desk = _app.state::<Desk>();
            // the first window has not asked yet what it is for, or it still shows the start
            let fresh = desk.given.lock().unwrap().values_mut().next().map(|g| g.1.extend(files.clone())).is_some();
            let empty = _app.webview_windows().into_keys().find(|w| !desk.shown.lock().unwrap().contains_key(w));
            match empty {
                _ if fresh => {}
                Some(w) => {
                    let _ = _app.emit_to(w.as_str(), "opened", files);
                }
                None => {
                    let _ = window(_app, "", files);
                }
            }
        }
    });
}
