//! Guard rails against deleting things that would break the system.
//!
//! Three verdicts:
//! * `Forbidden` – never deleted, whatever the user says.
//! * `Caution`   – allowed only after an explicit extra confirmation.
//! * `Ok`.

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Ok,
    Caution(String),
    Forbidden(String),
}

impl Verdict {
    pub fn is_forbidden(&self) -> bool {
        matches!(self, Verdict::Forbidden(_))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Os {
    Mac,
    Linux,
    Windows,
}

impl Os {
    pub fn current() -> Os {
        if cfg!(target_os = "macos") {
            Os::Mac
        } else if cfg!(windows) {
            Os::Windows
        } else {
            Os::Linux
        }
    }
}

/// Normalises a path for comparisons: forward slashes, no trailing slash,
/// lower-case on Windows.
fn norm(p: &str, os: Os) -> String {
    let mut s = p.replace('\\', "/");
    while s.len() > 1 && s.ends_with('/') && !(os == Os::Windows && s.len() == 3) {
        s.pop();
    }
    if os == Os::Windows {
        s = s.to_lowercase();
        if let Some(rest) = s.strip_prefix("//?/").or_else(|| s.strip_prefix("//./")) {
            s = rest.strip_prefix("unc/").map(|r| format!("//{r}")).unwrap_or_else(|| rest.to_string());
        }
        // a whole drive shared for administration: \\pc\c$ is its C:\
        let share = s.strip_prefix("//").and_then(|r| r.split_once('/')).map(|(_, r)| r.to_string());
        if let Some(d) = share.filter(|r| r.as_bytes().get(1) == Some(&b'$') && r.as_bytes()[0].is_ascii_alphabetic() && matches!(r.as_bytes().get(2), None | Some(b'/'))) {
            s = d.replacen('$', ":", 1);
        }
        // Windows ignores dots and spaces at the end of a name
        s = s.split('/').map(|c| if c.trim_matches('.').is_empty() { c } else { c.trim_end_matches(['.', ' ']) }).collect::<Vec<_>>().join("/");
        if s.len() == 2 && s.ends_with(':') {
            s.push('/');
        }
    }
    s
}

fn is_under(path: &str, base: &str) -> bool {
    path == base || (path.starts_with(base) && (base.ends_with('/') || path[base.len()..].starts_with('/')))
}

/// `path` is `base` itself or one of its ancestors.
fn contains(path: &str, base: &str) -> bool {
    is_under(base, path)
}

pub struct Rules {
    /// Deleting these, anything inside them, or any ancestor is forbidden.
    forbidden_trees: Vec<String>,
    /// Deleting these or an ancestor is forbidden; their *content* is fine (with caution).
    forbidden_exact: Vec<String>,
    /// Content of these requires caution.
    caution_trees: Vec<String>,
    os: Os,
}

impl Rules {
    pub fn for_os(os: Os, home: Option<&str>) -> Rules {
        let h = home.map(|h| norm(h, os));
        let mut r = Rules { forbidden_trees: vec![], forbidden_exact: vec![], caution_trees: vec![], os };
        let t = |v: &mut Vec<String>, items: &[&str]| v.extend(items.iter().map(|s| norm(s, os)));
        match os {
            Os::Mac | Os::Linux => {
                t(
                    &mut r.forbidden_trees,
                    &[
                        "/System", "/bin", "/sbin", "/etc", "/boot", "/dev", "/proc", "/sys", "/lib", "/lib32", "/lib64",
                        "/libx32", "/private/etc", "/private/var/db", "/private/var/vm", "/private/var/root",
                        "/usr/bin", "/usr/sbin", "/usr/lib", "/usr/libexec", "/usr/share", "/usr/include",
                        "/Library/Apple", "/var/lib", "/var/db", "/var/vm", "/run", "/srv", "/root", "/efi",
                        "/Library/Keychains", "/Library/Preferences/SystemConfiguration",
                    ],
                );
                t(
                    &mut r.forbidden_exact,
                    &[
                        "/", "/usr", "/usr/local", "/var", "/private", "/private/var", "/private/tmp", "/tmp",
                        "/Applications", "/Library", "/Users", "/home", "/opt", "/Volumes", "/mnt", "/media",
                        "/cores", "/snap", "/var/log", "/var/cache", "/nix",
                    ],
                );
                t(
                    &mut r.caution_trees,
                    &["/Applications", "/Library", "/usr/local", "/opt", "/var", "/private", "/snap", "/nix"],
                );
                if let Some(h) = &h {
                    r.forbidden_exact.push(h.clone());
                    for sub in ["Library", "Documents", "Desktop", "Pictures", "Music", "Movies", "Downloads", ".config", ".local", "Applications"] {
                        r.forbidden_exact.push(format!("{h}/{sub}"));
                    }
                    for sub in [".ssh", ".gnupg", "Library/Keychains", ".password-store", "Library/Mobile Documents"] {
                        r.forbidden_trees.push(format!("{h}/{sub}"));
                    }
                    for sub in ["Library", ".config", ".local/share"] {
                        r.caution_trees.push(format!("{h}/{sub}"));
                    }
                }
            }
            Os::Windows => {
                t(
                    &mut r.forbidden_trees,
                    &[
                        "C:/Windows", "C:/Program Files/WindowsApps", "C:/System Volume Information", "C:/Recovery",
                        "C:/Boot", "C:/pagefile.sys", "C:/hiberfil.sys", "C:/swapfile.sys", "C:/bootmgr",
                        "C:/$Recycle.Bin", "C:/ProgramData/Microsoft",
                    ],
                );
                t(
                    &mut r.forbidden_exact,
                    &["C:/", "C:/Program Files", "C:/Program Files (x86)", "C:/ProgramData", "C:/Users", "C:/Users/Public"],
                );
                t(&mut r.caution_trees, &["C:/Program Files", "C:/Program Files (x86)", "C:/ProgramData"]);
                if let Some(h) = &h {
                    r.forbidden_exact.push(h.clone());
                    for sub in ["AppData", "AppData/Local", "AppData/Roaming", "AppData/LocalLow", "Documents", "Desktop", "Downloads", "Pictures", "Music", "Videos", "OneDrive"] {
                        r.forbidden_exact.push(format!("{h}/{sub}"));
                    }
                    r.protect_cloud(&format!("{h}/onedrive"));
                    r.forbidden_trees.push(format!("{h}/ntuser.dat"));
                    r.caution_trees.push(format!("{h}/AppData"));
                }
            }
        }
        r
    }

    /// OneDrive often holds the real Documents, Desktop…
    fn protect_cloud(&mut self, dir: &str) {
        let dir = norm(dir, self.os);
        self.forbidden_exact.extend(["documents", "desktop", "pictures", "music", "videos"].map(|s| format!("{dir}/{s}")));
        self.forbidden_exact.push(dir);
    }

    pub fn current() -> Rules {
        let home = crate::settings::home_dir().map(|h| h.to_string_lossy().into_owned());
        let mut r = Rules::for_os(Os::current(), home.as_deref());
        if cfg!(windows) {
            for v in ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"] {
                if let Some(d) = std::env::var_os(v).filter(|d| !d.is_empty()) {
                    r.protect_cloud(&d.to_string_lossy());
                }
            }
        }
        // Never delete ourselves.
        if let Ok(exe) = std::env::current_exe() {
            r.forbidden_trees.push(norm(&exe.to_string_lossy(), r.os));
        }
        r
    }

    /// [`Rules::check`] for a path on this computer: also judges the place it
    /// really leads to, through links, `..` or short names (`PROGRA~1`).
    /// The item itself may be a link: removing that leaves its target alone.
    pub fn check_local(&self, path: &str) -> Verdict {
        let said = self.check(path);
        let p = std::path::Path::new(path);
        let link = std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink());
        let real = match (p.parent(), p.file_name()) {
            (Some(dir), Some(name)) if link => std::fs::canonicalize(dir).map(|d| d.join(name)),
            _ => std::fs::canonicalize(p),
        };
        match real {
            Ok(r) if !said.is_forbidden() => match self.check(&r.to_string_lossy()) {
                Verdict::Ok => said,
                real => real,
            },
            _ => said,
        }
    }

    pub fn check(&self, path: &str) -> Verdict {
        let p = norm(path, self.os);
        // Windows can be installed on any drive: judge D:\Windows like C:\Windows too
        if self.os == Os::Windows && p.as_bytes().get(1) == Some(&b':') && !p.starts_with("c:") {
            let as_c = self.check_norm(&format!("c{}", &p[1..]));
            if as_c != Verdict::Ok && !self.check_norm(&p).is_forbidden() {
                return as_c;
            }
        }
        self.check_norm(&p)
    }

    fn check_norm(&self, p: &str) -> Verdict {
        if p.is_empty() {
            return Verdict::Forbidden("empty path".into());
        }
        // Volume roots: "/", "C:/", "/Volumes/X", "/mnt/x", "/media/u/x".
        let depth = p.trim_matches('/').split('/').filter(|s| !s.is_empty()).count();
        if depth == 0 || (self.os == Os::Windows && (p.len() <= 3 || (p.starts_with("//") && depth <= 2))) {
            return Verdict::Forbidden("this is the root of a disk".into());
        }
        if self.os != Os::Windows {
            if (p.starts_with("/Volumes/") && depth == 2) || (p.starts_with("/mnt/") && depth == 2) || (p.starts_with("/media/") && depth <= 3) {
                return Verdict::Forbidden("this is a mounted volume".into());
            }
        }
        if self.os == Os::Windows && depth == 3 && p.starts_with("c:/users/") {
            return Verdict::Forbidden("this is someone's user folder".into());
        }
        for f in &self.forbidden_trees {
            if is_under(p, f) || contains(p, f) {
                return Verdict::Forbidden(format!("protected system location ({f})"));
            }
        }
        for f in &self.forbidden_exact {
            if contains(p, f) {
                return Verdict::Forbidden(format!("essential folder ({f})"));
            }
        }
        for c in &self.caution_trees {
            if is_under(p, c) {
                return Verdict::Caution(format!("inside {c}: apps or system components may stop working"));
            }
        }
        let name = p.rsplit('/').next().unwrap_or("");
        if name.starts_with('.') && depth <= 3 {
            return Verdict::Caution("hidden configuration folder".into());
        }
        Verdict::Ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_rules() {
        let r = Rules::for_os(Os::Mac, Some("/Users/me"));
        assert!(r.check("/").is_forbidden());
        assert!(r.check("/System/Library/x").is_forbidden());
        assert!(r.check("/Users").is_forbidden());
        assert!(r.check("/Users/me").is_forbidden());
        assert!(r.check("/Users/me/").is_forbidden());
        assert!(r.check("/Users/me/.ssh/id_rsa").is_forbidden());
        assert!(r.check("/private").is_forbidden()); // ancestor of /private/etc
        assert!(r.check("/Volumes/Backup").is_forbidden());
        assert!(r.check("/usr").is_forbidden());
        assert!(matches!(r.check("/Applications/Foo.app"), Verdict::Caution(_)));
        assert!(matches!(r.check("/Users/me/Library/Caches/foo"), Verdict::Caution(_)));
        assert_eq!(r.check("/Users/me/Downloads/big.iso"), Verdict::Ok);
        assert_eq!(r.check("/Users/me/projects/node_modules"), Verdict::Ok);
        assert_eq!(r.check("/Users/me/Downloads/big.iso"), Verdict::Ok);
        assert!(r.check("/Users/me/Downloads").is_forbidden());
    }

    #[test]
    fn windows_rules() {
        let r = Rules::for_os(Os::Windows, Some("C:\\Users\\Me"));
        assert!(r.check("C:\\").is_forbidden());
        assert!(r.check("c:\\windows\\system32").is_forbidden());
        assert!(r.check("C:\\Users\\Me").is_forbidden());
        assert!(r.check("C:\\pagefile.sys").is_forbidden());
        assert!(matches!(r.check("C:\\Program Files\\Foo"), Verdict::Caution(_)));
        assert_eq!(r.check("C:\\Users\\Me\\Videos\\x.mp4"), Verdict::Ok);
        assert_eq!(r.check("D:\\stuff"), Verdict::Ok);
        for p in ["D:\\Windows\\System32", "d:\\$Recycle.Bin", "D:\\", "\\\\?\\C:\\Windows", "C:\\Windows. ", "C:\\Users\\other", "D:\\Users\\me", "C:\\Users\\Me\\OneDrive", "C:\\Users\\Me\\OneDrive\\Documents", "\\\\nas\\share"] {
            assert!(r.check(p).is_forbidden(), "{p}");
        }
        for p in ["C:\\Users\\Me\\OneDrive\\Documents\\old", "C:\\Users\\other\\junk", "\\\\nas\\share\\old", "D:\\Windows backups"] {
            assert_eq!(r.check(p), Verdict::Ok, "{p}");
        }
        assert!(matches!(r.check("D:\\Program Files\\Foo"), Verdict::Caution(_)));
    }

    #[test]
    #[cfg(windows)]
    fn other_ways_to_a_protected_folder() {
        let r = Rules::current();
        for p in ["\\\\localhost\\C$\\Windows", "\\\\?\\UNC\\localhost\\C$\\Windows\\System32", "\\\\.\\C:\\Windows", "\\\\nas\\d$"] {
            assert!(r.check(p).is_forbidden(), "{p}");
        }
        assert_eq!(r.check("\\\\nas\\d$\\stuff"), Verdict::Ok);
        let base = std::env::temp_dir().join(format!("sqd-rules-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let link = base.join("link");
        let ok = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg("C:\\Windows").output().unwrap().status.success();
        assert!(ok);
        let inside = r.check_local(&link.join("System32").to_string_lossy());
        let itself = r.check_local(&link.to_string_lossy());
        std::fs::remove_dir(&link).unwrap(); // the link only
        std::fs::remove_dir(&base).unwrap();
        assert!(inside.is_forbidden());
        assert!(!itself.is_forbidden());
        assert!(r.check_local("C:/Users/Public/../../Windows").is_forbidden());
    }
}
