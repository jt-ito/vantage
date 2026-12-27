//! Folder organizer: proposes where the loose files of a folder should go,
//! moves the ones the user keeps ticked, and can put them back.
//! Subfolders are never moved; nothing is ever deleted or overwritten.

use crate::dupes::hash;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64};

#[derive(Clone)]
pub struct Move {
    pub from: PathBuf,
    /// Folder it goes to, inside the chosen one.
    pub to: PathBuf,
    pub why: String,
    pub on: bool,
}

#[derive(Serialize, Deserialize, Default)]
pub struct Log {
    moves: Vec<(PathBuf, PathBuf)>,
    /// Folders that did not exist before, outermost first.
    made: Vec<PathBuf>,
}

const DUPES: &str = "Duplicates";

fn ext(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Lower-case words with a space at both ends, so `contains` matches whole words.
fn words(s: &str) -> String {
    let w: Vec<_> = s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect();
    format!(" {} ", w.join(" "))
}

/// Without the `[tags]` and `(tags)` release names carry.
fn untagged(s: &str) -> String {
    let mut depth = 0;
    s.chars()
        .filter(|&c| {
            match c {
                '[' | '(' => depth += 1,
                ']' | ')' => {
                    depth -= 1;
                    return false;
                }
                _ => {}
            }
            depth <= 0
        })
        .collect::<String>()
        .trim()
        .to_string()
}

/// `handle-userid-nn-yyyymmdd-postid`, as X media downloaders name files.
fn x_handle(stem: &str) -> Option<&str> {
    let p: Vec<_> = stem.rsplitn(5, '-').collect();
    let digits = |s: &str, min: usize| s.len() >= min && s.bytes().all(|b| b.is_ascii_digit());
    // a browser adds " (1)" to a second download
    let post = p.first()?.split(" (").next()?;
    (p.len() == 5 && digits(post, 15) && digits(p[1], 8) && p[1].len() == 8 && digits(p[2], 1) && digits(p[3], 4)).then(|| p[4])
}

/// "CS 164" or "JTC300" anywhere in the name, as "cs164".
fn course(s: &str) -> Option<String> {
    let w = words(s);
    let w: Vec<_> = w.split_whitespace().collect();
    let letters = |s: &str| (2..=4).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphabetic());
    let number = |s: &str| s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit());
    (0..w.len()).find_map(|i| {
        let a = w[i];
        let split = a.len() > 3 && a.is_ascii() && letters(&a[..a.len() - 3]) && number(&a[a.len() - 3..]);
        let pair = letters(a) && w.get(i + 1).is_some_and(|n| number(n)) && !["img", "vol", "no", "ep", "page", "part"].contains(&a);
        if split {
            Some(a.to_string())
        } else {
            pair.then(|| format!("{a}{}", w[i + 1]))
        }
    })
}

/// The series of a book: its name up to the volume number.
fn series(stem: &str) -> Option<String> {
    let s = untagged(stem).replace('_', " ");
    let w: Vec<_> = s.split_whitespace().collect();
    let number = |s: &str| !s.is_empty() && s.trim_end_matches([':', '.', ',']).chars().all(|c| c.is_ascii_digit() || c == '.');
    let cut = (1..w.len()).find(|&i| {
        let a = w[i].trim_end_matches('.').to_lowercase();
        let marker = ["volume", "vol", "book", "v"].contains(&a.as_str()) && w.get(i + 1).is_some_and(|n| number(n));
        let joined = a.strip_prefix("vol.").or_else(|| a.strip_prefix('v')).is_some_and(number);
        marker || joined || a.starts_with('#')
    })?;
    let out = w[..cut].join(" ");
    let out = out.trim_end_matches([' ', '-', ',', ':']);
    (!out.is_empty()).then(|| out.to_string())
}

/// Year from a `20YYMMDD` run in the name, else from the file's date.
fn year(stem: &str, modified: i64) -> u16 {
    stem.split(|c: char| !c.is_ascii_digit())
        .find(|r| r.len() == 8 && r.starts_with("20") && r[4..6] >= *"01" && r[4..6] <= *"12")
        .and_then(|r| r[..4].parse().ok())
        .unwrap_or_else(|| crate::dupes::ymd(modified).0)
}

/// Where a file goes by its name and type; `None` leaves it where it is.
/// `folders` are the ones already there, relative to the chosen folder.
fn place(file: &str, modified: i64, folders: &[PathBuf]) -> Option<(PathBuf, String)> {
    let path = Path::new(file);
    let stem = path.file_stem()?.to_string_lossy().into_owned();
    let ext = ext(path);
    let kind = match ext.as_str() {
        "epub" | "mobi" | "azw3" | "cbz" | "cbr" => "Books",
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "heic" | "bmp" | "tif" | "tiff" | "avif" => "Pictures",
        "mp4" | "mkv" | "mov" | "avi" | "webm" | "m4v" | "wmv" => "Videos",
        "mp3" | "flac" | "wav" | "m4a" | "ogg" | "opus" | "aac" => "Music",
        "pdf" | "doc" | "docx" | "ppt" | "pptx" | "xls" | "xlsx" | "odt" | "ods" | "odp" | "txt" | "md" | "rtf" | "csv" => "Documents",
        "exe" | "msi" | "msix" | "iso" | "apk" | "dmg" | "pkg" | "deb" | "rpm" | "appimage" => "Software and Games",
        "zip" | "rar" | "7z" | "tar" | "gz" | "xz" | "bz2" | "zst" => "Archives",
        _ => return None,
    };
    let called = |f: &PathBuf, want: &str| name(f).eq_ignore_ascii_case(want);

    if let Some(h) = x_handle(&stem) {
        let to = folders.iter().find(|f| called(f, h)).cloned().unwrap_or_else(|| Path::new("Social Media Saves").join(h));
        return Some((to, format!("Saved from X: {h}")));
    }
    if kind == "Documents" || kind == "Archives" {
        if let Some(code) = course(&stem) {
            if let Some(f) = folders.iter().find(|f| course(&name(f)).as_deref() == Some(&code)) {
                return Some((f.clone(), "Course code matches a folder".into()));
            }
        }
    }
    // the longest folder name found in the file name; words that only say a type don't count
    const GENERIC: [&str; 24] = ["books", "pictures", "photos", "images", "videos", "music", "documents", "software and games", "archives", "duplicates", "downloads", "projects", "school", "temp", "data", "slides", "practice", "samples", "other", "new folder", "screenshots", "social media saves", "personal documents", "source code"];
    let in_name = words(&stem);
    let own = folders
        .iter()
        .map(|f| (words(&untagged(&name(f))), f))
        .filter(|(w, _)| w.trim().len() >= 5 && !GENERIC.contains(&w.trim()) && in_name.contains(w.as_str()))
        .max_by_key(|(w, _)| w.len());
    if let Some((_, f)) = own {
        return Some((f.clone(), "Name matches a folder".into()));
    }

    // an existing "books" is used rather than a new "Books" beside it
    let top = |want: &str| folders.iter().find(|f| f.components().count() == 1 && called(f, want)).cloned().unwrap_or_else(|| want.into());
    let lower = stem.to_lowercase();
    Some(match kind {
        "Books" => match series(&stem) {
            Some(s) => (top("Books").join(&s), format!("Book in the series {s}")),
            None => (top("Books"), "Book".into()),
        },
        "Pictures" if ["screenshot", "screen shot", "snip"].iter().any(|p| lower.starts_with(p)) => (top("Pictures").join("Screenshots"), "Screenshot".into()),
        "Pictures" => {
            let y = year(&stem, modified);
            (top("Pictures").join(y.to_string()), format!("Picture from {y}"))
        }
        k => {
            let why = match k {
                "Videos" => "Video",
                "Music" => "Audio",
                "Documents" => "Document",
                "Archives" => "Archive",
                _ => "Installer or disk image",
            };
            (top(k), why.into())
        }
    })
}

/// Why this folder must not be rearranged, if it must not.
pub fn refusal(root: &Path) -> Option<String> {
    let home = crate::settings::home_dir();
    let system = root.components().any(|c| ["windows", "program files", "program files (x86)", "programdata", "appdata"].contains(&c.as_os_str().to_string_lossy().to_lowercase().as_str()));
    // a temporary folder is under AppData, and the tests use one
    let system = system && !(cfg!(test) && root.starts_with(std::env::temp_dir()));
    if root.parent().is_none() || home.as_deref() == Some(root) {
        return Some("Choose a folder inside your user folder or drive, not the whole of it.".into());
    }
    if system || crate::safety::Rules::current().check_local(&root.join("x").to_string_lossy()).is_forbidden() {
        return Some("This folder belongs to Windows or to installed programs.".into());
    }
    if [".git", "Cargo.toml", "package.json"].iter().any(|m| root.join(m).exists()) {
        return Some("This is a code project; moving its files would break it.".into());
    }
    None
}

/// Files the organizer leaves alone.
fn skip(n: &str, md: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    let hidden = std::os::windows::fs::MetadataExt::file_attributes(md) & 0x6 != 0;
    #[cfg(not(windows))]
    let hidden = false;
    let e = ext(Path::new(n));
    hidden || md.file_type().is_symlink() || n.starts_with('.') || n.starts_with("~$") || n == "_sort-log.csv"
        || ["lnk", "url", "ini", "crdownload", "part", "partial", "tmp", "download", "!qb", "aria2"].contains(&e.as_str())
}

/// Folders (to three deep) and all files below `dir`, without hidden ones or links.
fn walk(dir: &Path, depth: usize, root: &Path, folders: &mut Vec<PathBuf>, files: &mut Vec<(PathBuf, std::fs::Metadata)>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(md) = e.metadata() else { continue };
        let n = e.file_name().to_string_lossy().into_owned();
        if skip(&n, &md) {
            continue;
        }
        let p = e.path();
        if md.is_dir() {
            let rel = p.strip_prefix(root).unwrap_or(&p).to_path_buf();
            if depth < 3 && rel != Path::new(DUPES) {
                folders.push(rel);
            }
            // what is set aside as a duplicate is not a copy to keep
            if depth < 16 && n != DUPES {
                walk(&p, depth + 1, root, folders, files);
            }
        } else if md.is_file() {
            files.push((p, md));
        }
    }
}

fn modified(md: &std::fs::Metadata) -> i64 {
    md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64)
}

/// Loose files that are byte for byte the same as one that stays.
fn duplicates(root: &Path, files: &[(PathBuf, std::fs::Metadata)]) -> HashMap<PathBuf, PathBuf> {
    let loose = |p: &Path| p.parent() == Some(root);
    let mut sizes: HashMap<u64, Vec<&PathBuf>> = HashMap::new();
    for (p, md) in files {
        sizes.entry(md.len()).or_default().push(p);
    }
    let (no, read) = (AtomicBool::new(false), AtomicU64::new(0));
    let mut out = HashMap::new();
    for (size, mut group) in sizes {
        if size == 0 || group.len() < 2 || !group.iter().any(|p| loose(p)) {
            continue;
        }
        // keep one already filed away, else the shortest name ("a" over "a (1)")
        group.sort_by_key(|p| (loose(p), name(p).len(), name(p)));
        let mut seen: HashMap<Vec<u8>, &PathBuf> = HashMap::new();
        for p in group {
            let Ok(h) = hash::file(p, hash::Kind::Full, size, &no, &read) else { continue };
            match seen.get(&h) {
                Some(kept) if loose(p) => {
                    out.insert(p.clone(), (*kept).clone());
                }
                Some(_) => {}
                None => {
                    seen.insert(h, p);
                }
            }
        }
    }
    out
}

/// What would move where. Reads only.
pub fn plan(root: &Path) -> Result<Vec<Move>, String> {
    if let Some(why) = refusal(root) {
        return Err(why);
    }
    std::fs::read_dir(root).map_err(|e| e.to_string())?;
    let (mut folders, mut files) = (Vec::new(), Vec::new());
    walk(root, 0, root, &mut folders, &mut files);
    folders.sort();
    let dupes = duplicates(root, &files);
    let mut out: Vec<Move> = files
        .iter()
        .filter(|(p, _)| p.parent() == Some(root))
        .filter_map(|(p, md)| {
            let (to, why) = match dupes.get(p) {
                Some(kept) => (PathBuf::from(DUPES), format!("Same as {}", kept.strip_prefix(root).unwrap_or(kept).display())),
                None => place(&name(p), modified(md), &folders)?,
            };
            Some(Move { from: p.clone(), to, why, on: true })
        })
        .collect();
    out.sort_by(|a, b| (&a.to, name(&a.from)).cmp(&(&b.to, name(&b.from))));
    Ok(out)
}

/// `dir/name`, or `dir/name (2)` and so on while taken.
fn free(dir: &Path, file: &Path) -> PathBuf {
    let mut to = dir.join(file.file_name().unwrap_or_default());
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    let dot = file.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let mut n = 2;
    while to.symlink_metadata().is_ok() {
        to = dir.join(format!("{stem} ({n}){dot}"));
        n += 1;
    }
    to
}

fn log_file() -> Option<PathBuf> {
    crate::settings::config_dir().map(|d| d.join("organize-undo.json"))
}

fn save(log: &Log, at: &Path) -> Result<(), String> {
    let text = serde_json::to_string(log).map_err(|e| e.to_string())?;
    at.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| std::fs::write(at, text)).map_err(|e| format!("Couldn't save the undo list: {e}"))
}

fn run(root: &Path, moves: &[Move], at: &Path) -> Result<(usize, Vec<String>), String> {
    let mut log = Log::default();
    let (mut done, mut failed) = (0, Vec::new());
    // if the undo list can't be written, nothing moves
    save(&log, at)?;
    for m in moves.iter().filter(|m| m.on) {
        let dir = root.join(&m.to);
        let new: Vec<_> = dir.ancestors().take_while(|a| *a != root && !a.exists()).map(Path::to_path_buf).collect();
        if let Err(e) = std::fs::create_dir_all(&dir) {
            failed.push(format!("{}: {e}", name(&m.from)));
            continue;
        }
        log.made.extend(new.into_iter().rev());
        let to = free(&dir, &m.from);
        // written down first, so a crash part way can still be undone
        log.moves.push((m.from.clone(), to.clone()));
        save(&log, at)?;
        match std::fs::rename(&m.from, &to) {
            Ok(()) => done += 1,
            Err(e) => {
                log.moves.pop();
                failed.push(format!("{}: {e}", name(&m.from)));
            }
        }
    }
    save(&log, at)?;
    Ok((done, failed))
}

fn revert(at: &Path) -> Result<(usize, Vec<String>), String> {
    let text = std::fs::read_to_string(at).map_err(|e| e.to_string())?;
    let log: Log = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let (mut done, mut failed, mut left) = (0, Vec::new(), Vec::new());
    for (from, to) in log.moves.iter().rev() {
        if from.symlink_metadata().is_ok() {
            failed.push(format!("{}: something else has that name now", name(from)));
        } else if let Err(e) = std::fs::rename(to, from) {
            failed.push(format!("{}: {e}", name(from)));
        } else {
            done += 1;
            continue;
        }
        left.push((from.clone(), to.clone()));
    }
    for d in log.made.iter().rev() {
        let _ = std::fs::remove_dir(d); // only goes when empty
    }
    if left.is_empty() {
        let _ = std::fs::remove_file(at);
    } else {
        left.reverse();
        save(&Log { moves: left, made: log.made }, at)?;
    }
    Ok((done, failed))
}

/// Moves the ticked files. Returns how many moved and what didn't.
pub fn apply(root: &Path, moves: &[Move]) -> Result<(usize, Vec<String>), String> {
    run(root, moves, &log_file().ok_or("No settings folder")?)
}

pub fn can_undo() -> bool {
    log_file().is_some_and(|f| f.exists())
}

pub fn undo() -> Result<(usize, Vec<String>), String> {
    revert(&log_file().ok_or("No settings folder")?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_by_name_and_type() {
        let folders: Vec<PathBuf> = ["Social Media Saves/SomeOne", "School", "School/CS 164 Java", "Books/The Long Road [Club]", "videos"].iter().map(PathBuf::from).collect();
        let to = |f: &str| place(f, 0, &folders).map(|p| p.0.to_string_lossy().replace('\\', "/"));
        let is = |f: &str, want: &str| assert_eq!(to(f).as_deref(), Some(want), "{f}");
        is("someone-1526978638616346628-01-20260909-2097854834980385137.jpg", "Social Media Saves/SomeOne");
        is("new_one-3386305277-02-20260822-2091150466138656880 (1).mp4", "Social Media Saves/new_one");
        is("CS164 syllabus.pdf", "School/CS 164 Java");
        is("The Long Road Volume 03.epub", "Books/The Long Road [Club]");
        is("Other Tale - v02 [x].epub", "Books/Other Tale");
        is("Screenshot 2026-01-02.png", "Pictures/Screenshots");
        is("IMG_20250314_101010.jpg", "Pictures/2025");
        is("clip.mp4", "videos");
        is("setup.exe", "Software and Games");
        assert_eq!(to("mystery.bin"), None);
    }

    #[test]
    fn moves_and_puts_back() {
        let root = std::env::temp_dir().join(format!("vantage-organize-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Documents")).unwrap();
        std::fs::write(root.join("Documents/a.pdf"), "old").unwrap();
        std::fs::write(root.join("a.pdf"), "new").unwrap();
        std::fs::write(root.join("song.mp3"), "tune").unwrap();
        std::fs::write(root.join("song (1).mp3"), "tune").unwrap();
        std::fs::write(root.join("half.part"), "x").unwrap();
        let moves = plan(&root).unwrap();
        assert_eq!(moves.len(), 3);
        let log = root.join(".undo");
        assert_eq!(run(&root, &moves, &log).unwrap().0, 3);
        // the file that was there is untouched
        assert_eq!(std::fs::read_to_string(root.join("Documents/a.pdf")).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(root.join("Documents/a (2).pdf")).unwrap(), "new");
        assert!(root.join("Music/song.mp3").exists() && root.join("Duplicates/song (1).mp3").exists());
        assert_eq!(revert(&log).unwrap().0, 3);
        assert!(root.join("a.pdf").exists() && root.join("song (1).mp3").exists());
        assert!(!root.join("Music").exists() && !root.join("Duplicates").exists() && root.join("Documents").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
