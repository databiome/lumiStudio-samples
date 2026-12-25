//! What goes into an archive: files and folders from the disk, without what is to be left out.

use crate::{text, types::*};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[derive(Clone, Debug)]
pub struct Source {
    pub full: PathBuf,
    /// in the archive
    pub path: String,
    pub kind: Kind,
    pub size: u64,
    pub modified: i64,
    pub mode: Option<u32>,
    pub attributes: u32,
    pub link: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Links {
    /// as links; Windows' ZIPs have none: skipped there
    Keep,
    Skip,
    Follow,
}

#[derive(Clone, Debug)]
pub struct Filter {
    /// masks of names; with '/' at the end of folders only
    pub exclude: Vec<String>,
    pub gitignore: bool,
    pub links: Links,
}
impl Default for Filter {
    fn default() -> Self {
        Filter { exclude: vec![], gitignore: false, links: Links::Keep }
    }
}
impl Filter {
    pub fn masks(text: &str) -> Vec<String> {
        text.split([';', '\n']).map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()
    }
    fn leaves_out(&self, name: &str, folder: bool) -> bool {
        self.exclude.iter().any(|m| match m.strip_suffix('/') {
            Some(m) => folder && text::matches_mask(name, m),
            None => text::matches_mask(name, m),
        })
    }
}

fn source(full: &Path, path: String, meta: &fs::Metadata) -> Source {
    #[cfg(unix)]
    let (mode, attributes) = {
        use std::os::unix::fs::PermissionsExt;
        (Some(meta.permissions().mode()), 0)
    };
    #[cfg(windows)]
    let (mode, attributes) = {
        use std::os::windows::fs::MetadataExt;
        (None, meta.file_attributes() & 0x27)
    };
    let kind = if meta.is_dir() {
        Kind::Folder
    } else if meta.file_type().is_symlink() {
        Kind::Link
    } else {
        Kind::File
    };
    Source {
        full: full.into(),
        path,
        kind,
        size: if kind == Kind::File { meta.len() } else { 0 },
        modified: meta.modified().map_or(0, |t| match t.duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_secs() as i64,
            Err(e) => -(e.duration().as_secs() as i64),
        }),
        mode,
        attributes,
        link: (kind == Kind::Link).then(|| fs::read_link(full).map(|t| t.to_string_lossy().replace('\\', "/")).ok()).flatten(),
    }
}

fn item_name(p: &Path) -> String {
    text::composed(&p.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"))
}

/// `into`: the folder in the archive. `keep_root` false: what is in the given folders, without the folders.
pub fn collect(paths: &[PathBuf], into: &str, filter: &Filter, keep_root: bool, job: &Job) -> Result<Vec<Source>> {
    let mut all = vec![];
    let prefix = if into.is_empty() { String::new() } else { format!("{}/", text::item_path(into)) };
    for given in paths {
        job.check()?;
        let given = std::path::absolute(given)?;
        let meta = match filter.links {
            Links::Keep => fs::symlink_metadata(&given),
            _ => fs::metadata(&given),
        };
        let meta = meta.map_err(|e| Error::Problem(format!("{}: {}", given.display(), Error::from(e))))?;
        let root = given.file_name().map_or(String::new(), |n| text::composed(&n.to_string_lossy()));
        if !meta.is_dir() {
            all.push(source(&given, format!("{prefix}{root}"), &meta));
            continue;
        }
        let masks = filter.clone();
        let mut walk = ignore::WalkBuilder::new(&given);
        walk.standard_filters(false).follow_links(filter.links == Links::Follow);
        if filter.gitignore {
            walk.git_ignore(true).parents(true).require_git(false);
        }
        walk.sort_by_file_name(|a, b| a.cmp(b));
        walk.filter_entry(move |e| {
            let folder = e.file_type().is_some_and(|t| t.is_dir());
            e.depth() == 0 || !(masks.leaves_out(&e.file_name().to_string_lossy(), folder) || (masks.gitignore && folder && e.file_name() == ".git"))
        });
        for entry in walk.build() {
            job.check()?;
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    job.problem(e.to_string());
                    continue;
                }
            };
            let inside = entry.path().strip_prefix(&given).unwrap_or(entry.path());
            if inside.as_os_str().is_empty() && (!keep_root || root.is_empty()) {
                continue;
            }
            let mut path = item_name(inside);
            if keep_root && !root.is_empty() {
                path = if path.is_empty() { root.clone() } else { format!("{root}/{path}") };
            }
            let meta = match entry.metadata() {
                Ok(m) => m,
                Err(e) => {
                    job.problem(format!("{path}: {e}"));
                    continue;
                }
            };
            let s = source(entry.path(), format!("{prefix}{path}"), &meta);
            if s.kind == Kind::Link && (filter.links == Links::Skip || cfg!(windows)) {
                job.note(format!("{}: 링크는 담지 않았습니다.", s.path));
                continue;
            }
            // pipes and devices have no end
            if s.kind == Kind::File && !meta.is_file() {
                continue;
            }
            all.push(s);
        }
    }
    let mut seen = std::collections::HashSet::new();
    all.retain(|s| s.kind != Kind::Folder || seen.insert(s.path.clone()));
    let mut files = std::collections::HashSet::new();
    for s in all.iter_mut().filter(|s| s.kind != Kind::Folder) {
        // two files of one name, chosen in different folders: both stay
        let (stem, ext) = match s.path.rsplit_once('.') {
            Some((a, b)) if !b.contains('/') && !a.is_empty() => (a.to_string(), format!(".{b}")),
            _ => (s.path.clone(), String::new()),
        };
        let mut n = 2;
        while !files.insert(s.path.clone()) {
            s.path = format!("{stem} ({n}){ext}");
            n += 1;
        }
    }
    Ok(all)
}
