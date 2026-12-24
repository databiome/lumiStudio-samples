//! Windows around the program: Explorer's menu and the types of files. Written only when the user asks for it in the
//! settings, and only below HKEY_CURRENT_USER. On macOS the bundle says which files it opens; the system does the rest.

use serde_json::{json, Value};

#[cfg(windows)]
mod windows {
    use std::io;
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};

    const TYPE: &str = "Ziome.Archive";
    pub const EXTENSIONS: [&str; 15] =
        ["zip", "7z", "rar", "alz", "egg", "tar", "tgz", "gz", "txz", "xz", "tzst", "zst", "tbz", "bz2", "cab"];
    /// (key, caption, switch)
    const ARCHIVES: [(&str, &str, &str); 2] =
        [("Ziome.1extract", "Ziome으로 알아서 풀기", "--extract"), ("Ziome.2here", "Ziome으로 여기에 풀기", "--extract-here")];

    fn classes() -> io::Result<RegKey> {
        RegKey::predef(HKEY_CURRENT_USER).create_subkey("Software\\Classes").map(|k| k.0)
    }
    fn exe() -> io::Result<String> {
        Ok(std::env::current_exe()?.to_string_lossy().into_owned())
    }
    fn verb(place: &str, caption: &str, switch: &str, argument: &str) -> io::Result<()> {
        let exe = exe()?;
        let (k, _) = classes()?.create_subkey(place)?;
        k.set_value("", &caption)?;
        k.set_value("Icon", &format!("\"{exe}\",0"))?;
        k.set_value("MultiSelectModel", &"Single")?;
        k.create_subkey("command")?.0.set_value("", &format!("\"{exe}\" {switch} \"{argument}\""))
    }
    fn places() -> Vec<(String, &'static str, &'static str, &'static str)> {
        let mut all: Vec<(String, &str, &str, &str)> = vec![
            ("*\\shell\\Ziome.3compress".into(), "Ziome으로 압축하기...", "--compress", "%1"),
            ("Directory\\shell\\Ziome.3compress".into(), "Ziome으로 압축하기...", "--compress", "%1"),
            ("Directory\\shell\\Ziome.4store".into(), "Ziome 폴더 보관", "--store", "%1"),
            ("Directory\\Background\\shell\\Ziome.4store".into(), "Ziome 폴더 보관", "--store", "%V"),
        ];
        for e in EXTENSIONS {
            for (key, caption, switch) in ARCHIVES {
                all.push((format!("SystemFileAssociations\\.{e}\\shell\\{key}"), caption, switch, "%1"));
            }
        }
        all
    }
    pub fn menu_on() -> bool {
        classes().and_then(|c| c.open_subkey("*\\shell\\Ziome.3compress")).is_ok()
    }
    pub fn files_on() -> bool {
        classes().and_then(|c| c.open_subkey(TYPE)).is_ok()
    }
    fn gone(r: io::Result<()>) -> io::Result<()> {
        r.or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
    }
    pub fn set(menu: bool, files: bool) -> io::Result<()> {
        let c = classes()?;
        for (place, caption, switch, argument) in places() {
            if menu { verb(&place, caption, switch, argument)? } else { gone(c.delete_subkey_all(&place))? }
        }
        if files {
            let exe = exe()?;
            let icon = std::env::current_exe()?.with_file_name("zip.ico");
            let (t, _) = c.create_subkey(TYPE)?;
            t.set_value("", &"압축 파일")?;
            t.create_subkey("DefaultIcon")?.0.set_value("", &format!("\"{}\"", icon.display()))?;
            t.create_subkey("shell\\open\\command")?.0.set_value("", &format!("\"{exe}\" \"%1\""))?;
        } else {
            gone(c.delete_subkey_all(TYPE))?;
        }
        for e in EXTENSIONS {
            // offered beside the others; which one opens a double click is the user's choice in Windows' settings
            let (k, _) = c.create_subkey(format!(".{e}\\OpenWithProgids"))?;
            if files { k.set_value(TYPE, &"")? } else { gone(k.delete_value(TYPE))? }
        }
        #[link(name = "shell32")]
        extern "system" {
            fn SHChangeNotify(event: i32, flags: u32, a: *const u8, b: *const u8);
        }
        unsafe { SHChangeNotify(0x0800_0000, 0, std::ptr::null(), std::ptr::null()) };
        Ok(())
    }
}

pub fn state() -> Value {
    #[cfg(windows)]
    return json!({ "menu": windows::menu_on(), "files": windows::files_on() });
    #[cfg(not(windows))]
    json!(null)
}

pub fn set(_menu: bool, _files: bool) -> std::io::Result<()> {
    #[cfg(windows)]
    windows::set(_menu, _files)?;
    Ok(())
}
