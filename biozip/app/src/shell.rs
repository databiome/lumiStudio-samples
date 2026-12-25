//! Windows around the program: Explorer's menu and the types of files. Written only when the user asks for it in the
//! settings, and only below HKEY_CURRENT_USER. On macOS the bundle says which files it opens; the system does the rest.

use serde_json::{json, Value};

#[cfg(windows)]
mod windows {
    use std::io;
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};

    /// each format has a type of its own, so that each has its own icon
    const TYPE: &str = "BioZip.";
    const CAPABILITIES: &str = "Software\\BioZip\\Capabilities";
    pub const EXTENSIONS: [&str; 18] = [
        "zip", "7z", "rar", "alz", "egg", "tar", "tgz", "gz", "txz", "xz", "tzst", "zst", "tbz", "bz2", "cab", "iso", "deb", "rpm",
    ];
    /// (key, caption, switch)
    const ARCHIVES: [(&str, &str, &str); 2] =
        [("BioZip.1extract", "BioZip으로 알아서 풀기", "--extract"), ("BioZip.2here", "BioZip으로 여기에 풀기", "--extract-here")];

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
            ("*\\shell\\BioZip.3compress".into(), "BioZip으로 압축하기...", "--compress", "%1"),
            ("Directory\\shell\\BioZip.3compress".into(), "BioZip으로 압축하기...", "--compress", "%1"),
            ("Directory\\shell\\BioZip.4store".into(), "BioZip 폴더 보관", "--store", "%1"),
            ("Directory\\Background\\shell\\BioZip.4store".into(), "BioZip 폴더 보관", "--store", "%V"),
        ];
        for e in EXTENSIONS {
            for (key, caption, switch) in ARCHIVES {
                all.push((format!("SystemFileAssociations\\.{e}\\shell\\{key}"), caption, switch, "%1"));
            }
        }
        all
    }
    pub fn menu_on() -> bool {
        classes().and_then(|c| c.open_subkey("*\\shell\\BioZip.3compress")).is_ok()
    }
    /// the formats BioZip offers itself for
    pub fn files_on() -> Vec<&'static str> {
        let Ok(c) = classes() else { return vec![] };
        EXTENSIONS.into_iter().filter(|e| c.open_subkey(format!("{TYPE}{e}")).is_ok()).collect()
    }
    /// those that a double click opens with BioZip, which so also show its icons
    pub fn defaults() -> Vec<&'static str> {
        #[link(name = "shlwapi")]
        extern "system" {
            fn AssocQueryStringW(flags: u32, what: i32, of: *const u16, extra: *const u16, out: *mut u16, length: *mut u32) -> i32;
        }
        const PROGID: i32 = 20;
        EXTENSIONS
            .into_iter()
            .filter(|e| {
                let of: Vec<u16> = format!(".{e}").encode_utf16().chain([0]).collect();
                let (mut out, mut length) = ([0u16; 260], 260u32);
                let r = unsafe { AssocQueryStringW(0, PROGID, of.as_ptr(), std::ptr::null(), out.as_mut_ptr(), &mut length) };
                let end = out.iter().position(|c| *c == 0).unwrap_or(0);
                r == 0 && String::from_utf16_lossy(&out[..end]) == format!("{TYPE}{e}")
            })
            .collect()
    }
    /// What Windows' page of default programs reads, so that BioZip has its own list of formats there.
    fn capabilities(files: &[&str]) -> io::Result<()> {
        let user = RegKey::predef(HKEY_CURRENT_USER);
        let (programs, _) = user.create_subkey("Software\\RegisteredApplications")?;
        gone(user.delete_subkey_all(CAPABILITIES))?;
        if files.is_empty() {
            return gone(programs.delete_value("BioZip"));
        }
        let (k, _) = user.create_subkey(CAPABILITIES)?;
        k.set_value("ApplicationName", &"BioZip")?;
        k.set_value("ApplicationDescription", &"압축 파일을 만들고 풉니다")?;
        k.set_value("ApplicationIcon", &format!("\"{}\",0", exe()?))?;
        let (types, _) = k.create_subkey("FileAssociations")?;
        for e in files {
            types.set_value(format!(".{e}"), &format!("{TYPE}{e}"))?;
        }
        programs.set_value("BioZip", &CAPABILITIES)
    }
    fn gone(r: io::Result<()>) -> io::Result<()> {
        r.or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
    }
    /// Explorer keeps icons it has once read: ask it to read them again.
    fn refresh() {
        #[link(name = "shell32")]
        extern "system" {
            fn SHChangeNotify(event: i32, flags: u32, a: *const u8, b: *const u8);
        }
        const ASSOCIATIONS: i32 = 0x0800_0000;
        unsafe { SHChangeNotify(ASSOCIATIONS, 0, std::ptr::null(), std::ptr::null()) };
    }
    /// Until 0.1.1 the program was called Ziome. What was switched on there goes on under the new name.
    pub fn take_over() -> io::Result<()> {
        let c = classes()?;
        let on = |k: &str| c.open_subkey(k).is_ok();
        let (menu, files) = (on("*\\shell\\Ziome.3compress"), on("Ziome.zip") || on("Ziome.Archive"));
        let ours = files_on();
        if menu || files {
            return set(menu || menu_on(), if files { &EXTENSIONS } else { &ours });
        }
        // a new version may bring new icons under the old names
        if !ours.is_empty() {
            let (k, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey("Software\\BioZip")?;
            if k.get_value::<String, _>("Icons").ok().as_deref() != Some(env!("CARGO_PKG_VERSION")) {
                k.set_value("Icons", &env!("CARGO_PKG_VERSION"))?;
                refresh();
            }
        }
        // until 0.2.2 Windows' page of default programs was not told
        if !ours.is_empty() && RegKey::predef(HKEY_CURRENT_USER).open_subkey(CAPABILITIES).is_err() { capabilities(&ours) } else { Ok(()) }
    }
    fn forget_ziome(c: &RegKey) -> io::Result<()> {
        for (place, ..) in places() {
            gone(c.delete_subkey_all(place.replace("BioZip.", "Ziome.")))?;
        }
        gone(c.delete_subkey_all("Ziome.Archive"))?;
        for e in EXTENSIONS {
            gone(c.delete_subkey_all(format!("Ziome.{e}")))?;
            let (k, _) = c.create_subkey(format!(".{e}\\OpenWithProgids"))?;
            gone(k.delete_value(format!("Ziome.{e}")))?;
            gone(k.delete_value("Ziome.Archive"))?;
        }
        Ok(())
    }
    pub fn set(menu: bool, files: &[&str]) -> io::Result<()> {
        let c = classes()?;
        for (place, caption, switch, argument) in places() {
            if menu { verb(&place, caption, switch, argument)? } else { gone(c.delete_subkey_all(&place))? }
        }
        let exe = exe()?;
        let pack = std::env::current_exe()?.with_file_name("pack");
        for e in EXTENSIONS {
            let name = format!("{TYPE}{e}");
            // offered beside the others; which one opens a double click is the user's choice in Windows' settings
            let (k, _) = c.create_subkey(format!(".{e}\\OpenWithProgids"))?;
            if files.contains(&e) {
                let (t, _) = c.create_subkey(&name)?;
                t.set_value("", &format!("{} 압축 파일", e.to_uppercase()))?;
                t.create_subkey("DefaultIcon")?.0.set_value("", &format!("\"{}\"", pack.join(format!("{e}.ico")).display()))?;
                t.create_subkey("shell\\open\\command")?.0.set_value("", &format!("\"{exe}\" \"%1\""))?;
                k.set_value(&name, &"")?;
            } else {
                gone(c.delete_subkey_all(&name))?;
                gone(k.delete_value(&name))?;
            }
        }
        capabilities(files)?;
        forget_ziome(&c)?;
        refresh();
        Ok(())
    }
}

pub fn state() -> Value {
    #[cfg(windows)]
    return json!({ "menu": windows::menu_on(), "files": windows::files_on(), "defaults": windows::defaults(), "all": windows::EXTENSIONS });
    #[cfg(not(windows))]
    json!(null)
}

pub fn set(_menu: bool, _files: &[String]) -> std::io::Result<()> {
    #[cfg(windows)]
    windows::set(_menu, &windows::EXTENSIONS.into_iter().filter(|e| _files.iter().any(|f| f == e)).collect::<Vec<_>>())?;
    Ok(())
}

pub fn take_over() {
    #[cfg(windows)]
    let _ = windows::take_over();
}

#[cfg(all(test, windows))]
mod tests {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};

    /// on and off again: every format has its own icon, and nothing stays behind
    #[test]
    fn types_have_their_icons() {
        let classes = RegKey::predef(HKEY_CURRENT_USER).create_subkey("Software\\Classes").unwrap().0;
        let icon = |e: &str| classes.open_subkey(format!("BioZip.{e}\\DefaultIcon")).and_then(|k| k.get_value::<String, _>(""));
        let listed = || {
            let k = RegKey::predef(HKEY_CURRENT_USER).open_subkey("Software\\BioZip\\Capabilities\\FileAssociations");
            k.map(|k| k.enum_values().count()).unwrap_or(0)
        };
        let all = super::windows::EXTENSIONS.map(String::from);
        super::set(true, &all).unwrap();
        for e in super::windows::EXTENSIONS {
            assert!(icon(e).unwrap().ends_with(&format!("pack\\{e}.ico\"")));
        }
        assert_eq!((super::windows::files_on().len(), listed()), (18, 18));
        // only some of them
        super::set(false, &["zip".into(), "alz".into(), "exe".into()]).unwrap();
        assert_eq!((super::windows::files_on(), listed()), (vec!["zip", "alz"], 2));
        assert!(icon("7z").is_err() && classes.open_subkey("BioZip.exe").is_err());
        println!("opened by BioZip: {:?}", super::windows::defaults());
        super::set(false, &[]).unwrap();
        let programs = RegKey::predef(HKEY_CURRENT_USER).open_subkey("Software\\RegisteredApplications").unwrap();
        assert!(listed() == 0 && programs.get_raw_value("BioZip").is_err());
        // the old name's entries become ours, and go
        classes.create_subkey("*\\shell\\Ziome.3compress").unwrap();
        classes.create_subkey("Ziome.zip").unwrap();
        super::take_over();
        assert!(icon("zip").is_ok() && classes.open_subkey("*\\shell\\BioZip.3compress").is_ok());
        assert!(classes.open_subkey("*\\shell\\Ziome.3compress").is_err() && classes.open_subkey("Ziome.zip").is_err());
        super::set(false, &[]).unwrap();
        for e in super::windows::EXTENSIONS {
            assert!(icon(e).is_err());
            let k = classes.open_subkey(format!(".{e}\\OpenWithProgids")).unwrap();
            assert!(k.get_raw_value(format!("BioZip.{e}")).is_err());
        }
    }
}
