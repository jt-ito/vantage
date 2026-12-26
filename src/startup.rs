//! Apps that start with Windows, and turning them on and off the way Task Manager does:
//! the entry itself stays, Windows only notes that it's off.
#![cfg_attr(not(windows), allow(dead_code))]

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Source {
    /// `Run` in the registry, for this user or for everyone (64 and 32-bit programs).
    User,
    Machine,
    Machine32,
    /// The Startup folders.
    UserFolder,
    MachineFolder,
    /// Apps from the Microsoft Store.
    Store,
}

impl Source {
    /// Set up for every user: changing it takes an administrator.
    pub fn everyone(self) -> bool {
        matches!(self, Source::Machine | Source::Machine32 | Source::MachineFolder)
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub command: String,
    /// What to show in the file manager, and whose icon to use.
    pub file: Option<PathBuf>,
    pub source: Source,
    /// Its name in the registry or Startup folder; for the Store "package\task".
    pub id: String,
    pub enabled: bool,
    /// Decided by the organisation that manages this computer.
    pub locked: bool,
}

#[cfg(windows)]
mod imp {
    use super::*;
    use winreg::enums::{RegType, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, KEY_WRITE};
    use winreg::{RegKey, RegValue};

    const VERSION: &str = r"Software\Microsoft\Windows\CurrentVersion";
    const RUN32: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";
    const STORE: &str = r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel";

    fn root(source: Source) -> RegKey {
        RegKey::predef(if source.everyone() { HKEY_LOCAL_MACHINE } else { HKEY_CURRENT_USER })
    }

    /// Where Windows notes which entries are off.
    fn notes(source: Source) -> String {
        let list = match source {
            Source::Machine32 => "Run32",
            Source::UserFolder | Source::MachineFolder => "StartupFolder",
            _ => "Run",
        };
        format!(r"{VERSION}\Explorer\StartupApproved\{list}")
    }

    /// No note means on; otherwise the first byte is odd when off.
    fn is_on(key: Option<&RegKey>, id: &str) -> bool {
        key.and_then(|k| k.get_raw_value(id).ok()).and_then(|v| v.bytes.first().copied()).is_none_or(|b| b & 1 == 0)
    }

    /// 2 = on; 3 = off, and since when.
    fn note(on: bool) -> RegValue {
        let mut bytes = vec![if on { 2u8 } else { 3 }, 0, 0, 0];
        let since_1601 = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64 / 100 + 116_444_736_000_000_000);
        bytes.extend(if on { 0u64 } else { since_1601 }.to_le_bytes());
        RegValue { bytes, vtype: RegType::REG_BINARY }
    }

    /// Replaces %NAME% with the environment variable.
    fn expand(s: &str) -> String {
        let mut out = String::new();
        let mut rest = s;
        while let Some(i) = rest.find('%') {
            out += &rest[..i];
            rest = &rest[i + 1..];
            match rest.split_once('%').and_then(|(n, after)| Some((std::env::var(n).ok()?, after))) {
                Some((v, after)) => {
                    out += &v;
                    rest = after;
                }
                None => out.push('%'),
            }
        }
        out + rest
    }

    /// The program a command line starts. Windows allows spaces without quotes.
    pub fn program(command: &str) -> Option<PathBuf> {
        let c = expand(command.trim());
        if let Some(q) = c.strip_prefix('"') {
            return Some(PathBuf::from(q.split('"').next()?)).filter(|p| p.is_absolute() && p.is_file());
        }
        let ends = c.char_indices().filter(|(_, ch)| *ch == ' ').map(|(i, _)| i).chain([c.len()]);
        ends.map(|i| PathBuf::from(&c[..i])).find(|p| p.is_absolute() && p.is_file())
    }

    fn folder(source: Source) -> Option<PathBuf> {
        let base = std::env::var_os(if source == Source::UserFolder { "APPDATA" } else { "ProgramData" })?;
        Some(PathBuf::from(base).join(r"Microsoft\Windows\Start Menu\Programs\Startup"))
    }

    /// Store texts are often references such as "@{…ms-resource://…}".
    fn resolve(s: &str) -> Option<String> {
        if !s.starts_with('@') {
            return Some(s.to_string()).filter(|s| !s.is_empty() && !s.starts_with("ms-resource:"));
        }
        let src: Vec<u16> = s.encode_utf16().chain(Some(0)).collect();
        let mut buf = [0u16; 512];
        // SAFETY: valid null-terminated input, and a buffer of the length given.
        let ok = unsafe { windows_sys::Win32::UI::Shell::SHLoadIndirectString(src.as_ptr(), buf.as_mut_ptr(), buf.len() as u32, std::ptr::null()) } == 0;
        let len = buf.iter().position(|c| *c == 0).unwrap_or(0);
        ok.then(|| String::from_utf16_lossy(&buf[..len])).filter(|s| !s.is_empty())
    }

    fn store(out: &mut Vec<Entry>) {
        let user = RegKey::predef(HKEY_CURRENT_USER);
        let Ok(data) = user.open_subkey(format!(r"{STORE}\SystemAppData")) else { return };
        // "Maker.App_1.2.3.0_x64__hash": installed packages, for their names
        let Ok(packages) = user.open_subkey(format!(r"{STORE}\Repository\Packages")) else { return };
        let full: Vec<String> = packages.enum_keys().flatten().collect();
        for family in data.enum_keys().flatten() {
            let Ok(key) = data.open_subkey(&family) else { continue };
            for task in key.enum_keys().flatten() {
                let Ok(state) = key.open_subkey(&task).and_then(|k| k.get_value::<u32, _>("State")) else { continue };
                let Some((app, hash)) = family.rsplit_once('_') else { continue };
                let Some(package) = full.iter().find(|f| f.starts_with(&format!("{app}_")) && f.ends_with(&format!("_{hash}"))) else { continue };
                let name = packages.open_subkey(package).and_then(|k| k.get_value::<String, _>("DisplayName")).ok().and_then(|n| resolve(&n));
                out.push(Entry {
                    name: name.unwrap_or_else(|| app.rsplit('.').next().unwrap_or(app).to_string()),
                    command: app.to_string(),
                    file: None,
                    source: Source::Store,
                    id: format!(r"{family}\{task}"),
                    // 0 off, 1 off by the user, 2 on, 3 and 4 off and on by policy
                    enabled: matches!(state, 2 | 4),
                    locked: state >= 3,
                });
            }
        }
    }

    pub fn list() -> Vec<Entry> {
        let mut out = Vec::new();
        for source in [Source::User, Source::Machine, Source::Machine32] {
            let path = if source == Source::Machine32 { RUN32.to_string() } else { format!(r"{VERSION}\Run") };
            let Ok(run) = root(source).open_subkey_with_flags(path, KEY_READ | KEY_WOW64_64KEY) else { continue };
            let off = root(source).open_subkey_with_flags(notes(source), KEY_READ | KEY_WOW64_64KEY).ok();
            for id in run.enum_values().flatten().map(|v| v.0) {
                let Ok(command) = run.get_value::<String, _>(&id) else { continue };
                if id.is_empty() || command.trim().is_empty() {
                    continue;
                }
                out.push(Entry { name: id.clone(), file: program(&command), enabled: is_on(off.as_ref(), &id), command, source, id, locked: false });
            }
        }
        for source in [Source::UserFolder, Source::MachineFolder] {
            let off = root(source).open_subkey_with_flags(notes(source), KEY_READ | KEY_WOW64_64KEY).ok();
            for f in folder(source).and_then(|d| std::fs::read_dir(d).ok()).into_iter().flatten().flatten() {
                let (path, id) = (f.path(), f.file_name().to_string_lossy().into_owned());
                if id.eq_ignore_ascii_case("desktop.ini") || path.is_dir() {
                    continue;
                }
                let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                out.push(Entry { name, command: path.display().to_string(), enabled: is_on(off.as_ref(), &id), file: Some(path), source, id, locked: false });
            }
        }
        store(&mut out);
        out.sort_by_key(|e| e.name.to_lowercase());
        out
    }

    /// Writes the change itself; for everyone's entries that needs administrator rights.
    pub fn write(root: &RegKey, source: Source, id: &str, on: bool) -> std::io::Result<()> {
        if source == Source::Store {
            let key = root.open_subkey_with_flags(format!(r"{STORE}\SystemAppData\{id}"), KEY_WRITE)?;
            if on {
                key.set_value("UserEnabledStartupOnce", &1u32)?;
            }
            return key.set_value("State", &if on { 2u32 } else { 1 });
        }
        root.create_subkey_with_flags(notes(source), KEY_WRITE | KEY_WOW64_64KEY)?.0.set_raw_value(id, &note(on))
    }

    /// May show Windows' administrator prompt, so call it off the interface's thread.
    pub fn set(source: Source, id: &str, on: bool) -> Result<(), String> {
        if source.everyone() {
            // hex: names may hold spaces and quotes, which don't survive two command lines
            let request = serde_json::to_vec(&(source, id, on)).map_err(|e| e.to_string())?;
            let hex: String = request.iter().map(|b| format!("{b:02x}")).collect();
            crate::taskmgr::elevate("--startup", &hex)?;
        } else {
            write(&root(source), source, id, on).map_err(|e| e.to_string())?;
        }
        // only what Windows now says counts
        match list().iter().find(|e| e.source == source && e.id == id) {
            Some(e) if e.enabled == on => Ok(()),
            _ => Err("Windows did not keep the change.".into()),
        }
    }

    /// The administrator's half of [`set`]: `vantage --startup <request>`.
    pub fn elevated_main(arg: Option<&str>) -> i32 {
        let request = arg.filter(|a| a.is_ascii()).and_then(|a| {
            let bytes: Option<Vec<u8>> = a.as_bytes().chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()).collect();
            serde_json::from_slice::<(Source, String, bool)>(&bytes?).ok()
        });
        let Some((source, id, on)) = request else { return 2 };
        // only an entry that exists, and is everyone's
        if !source.everyone() || !list().iter().any(|e| e.source == source && e.id == id) {
            return 2;
        }
        if write(&root(source), source, &id, on).is_ok() { 0 } else { 1 }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn finds_the_program() {
            let dir = std::env::temp_dir().join(format!("vantage startup {}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let exe = dir.join("my app.exe");
            std::fs::write(&exe, "x").unwrap();
            let e = exe.display().to_string();
            assert_eq!(program(&format!("\"{e}\" --quiet")), Some(exe.clone()));
            assert_eq!(program(&format!("{e} --quiet")), Some(exe.clone()));
            assert_eq!(program(&format!("{} /x", e.replace(&std::env::var("TEMP").unwrap(), "%TEMP%"))), Some(exe.clone()));
            assert_eq!(program("nothing.exe"), None);
            assert_eq!(program("\"Cargo.toml\""), None, "relative to the current folder");
            std::fs::remove_dir_all(&dir).unwrap();
            assert_eq!(expand("100% %NOPE% é"), "100% %NOPE% é");
        }

        /// In a key of its own: never this computer's real list.
        #[test]
        fn turns_off_and_on() {
            let user = RegKey::predef(HKEY_CURRENT_USER);
            let path = format!(r"Software\VantageTest-{}", std::process::id());
            let (key, _) = user.create_subkey(&path).unwrap();
            let (store, _) = key.create_subkey(format!(r"{STORE}\SystemAppData\A.B_x\T")).unwrap();
            for on in [false, true] {
                write(&key, Source::User, "My \"app\"", on).unwrap();
                assert_eq!(is_on(key.open_subkey(notes(Source::User)).ok().as_ref(), "My \"app\""), on);
                write(&key, Source::Store, r"A.B_x\T", on).unwrap();
                assert_eq!(store.get_value::<u32, _>("State").unwrap(), if on { 2 } else { 1 });
            }
            assert!(write(&key, Source::Store, r"Gone_x\T", true).is_err());
            assert!(is_on(None, "x"));
            user.delete_subkey_all(&path).unwrap();
        }

        #[test]
        fn refuses_bad_requests() {
            let hex = |s: &str| s.bytes().map(|b| format!("{b:02x}")).collect::<String>();
            for a in ["", "zz", "é", &hex("{}"), &hex(r#"["User","x",true]"#), &hex(r#"["Machine","no such entry here",true]"#)] {
                assert_eq!(elevated_main(Some(a)), 2, "{a}");
            }
        }

        /// Prints how many entries this computer has, and how long finding them took.
        #[test]
        #[ignore]
        fn count_here() {
            let t = std::time::Instant::now();
            let l = list();
            println!("{} entries in {:?}", l.len(), t.elapsed());
            for e in l {
                println!("{:?} on={} locked={} file={} name_ok={}", e.source, e.enabled, e.locked, e.file.is_some(), !e.name.is_empty() && !e.name.starts_with("ms-"));
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    pub fn list() -> Vec<Entry> {
        Vec::new()
    }
    pub fn set(_: Source, _: &str, _: bool) -> Result<(), String> {
        Err("Windows only".into())
    }
    pub fn elevated_main(_: Option<&str>) -> i32 {
        2
    }
}

pub use imp::{elevated_main, set};

pub fn list() -> Vec<Entry> {
    if !crate::scan::demo::enabled() {
        return imp::list();
    }
    [("Comet Browser", "--background", Source::User, true), ("Nimbus Sync", "--watch", Source::User, true), ("Orbit Chat", "--minimized", Source::Store, false), ("Tempo Music", "", Source::UserFolder, false), ("audio-service", "--tray", Source::Machine, true), ("update-checker", "--daily", Source::Machine32, true)]
        .into_iter()
        .map(|(name, args, source, enabled)| {
            let exe = format!(r"C:\Demo\{name}\{name}.exe");
            Entry { name: name.into(), command: format!("\"{exe}\" {args}"), file: Some(exe.into()), source, id: name.into(), enabled, locked: false }
        })
        .collect()
}
