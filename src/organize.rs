//! Folder organizer: proposes where the loose files of a folder should go,
//! moves the ones the user keeps ticked, and can put them back, from its own
//! history or from a log file.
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

/// What one run did: (where a file was, where it went).
#[derive(Serialize, Deserialize, Default)]
pub struct Log {
    moves: Vec<(PathBuf, PathBuf)>,
    /// Folders that did not exist before, outermost first.
    made: Vec<PathBuf>,
    /// Bytes of each file, to notice one that changed since.
    #[serde(default)]
    sizes: Vec<u64>,
}

/// A log that was read, ready to be looked at or reverted.
pub struct Record {
    file: PathBuf,
    pub root: PathBuf,
    log: Log,
    /// One of the app's own, which shrinks as its files go back. A file the
    /// user attached is only read.
    ours: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Ready,
    /// Still there, but not the size it was.
    Changed,
    /// Already where it came from.
    Back,
    /// Moved or deleted since.
    Gone,
    /// Another file has the old name.
    Taken,
}

#[derive(Clone)]
pub struct Back {
    pub from: PathBuf,
    pub to: PathBuf,
    pub state: State,
    pub on: bool,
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

fn history_dir() -> Option<PathBuf> {
    crate::settings::config_dir().map(|d| d.join("organize-history"))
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
        log.sizes.push(m.from.metadata().map_or(0, |md| md.len()));
        save(&log, at)?;
        match std::fs::rename(&m.from, &to) {
            Ok(()) => done += 1,
            Err(e) => {
                log.moves.pop();
                log.sizes.pop();
                failed.push(format!("{}: {e}", name(&m.from)));
            }
        }
    }
    if log.moves.is_empty() {
        let _ = std::fs::remove_file(at);
    } else {
        save(&log, at)?;
    }
    Ok((done, failed))
}

/// Rows of a comma-separated file, with quoted fields.
fn csv(text: &str) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut field, mut quoted) = (Vec::new(), Vec::new(), String::new(), false);
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => field.push(chars.next().unwrap_or('"')),
            '"' if quoted => quoted = false,
            '"' if field.is_empty() => quoted = true,
            ',' if !quoted => row.push(std::mem::take(&mut field)),
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            c => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// A path that stays inside the folder it is joined to.
fn inside(p: &Path) -> bool {
    p.components().next().is_some() && p.components().all(|c| matches!(c, std::path::Component::Normal(_)))
}

/// A log of ours (.json), or a list of "old name, new place" (.csv) lying in
/// the folder it describes. An attached file is not trusted: it may only move
/// things around inside one folder.
pub fn load(file: &Path) -> Result<Record, String> {
    let text = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
    let bad = || "This isn't a log of moves that can be put back.".to_string();
    let (root, log) = if ext(file) == "csv" {
        let root = file.parent().ok_or_else(bad)?.to_path_buf();
        let mut log = Log::default();
        // the first row names the columns
        for row in csv(&text).iter().skip(1).filter(|r| r.iter().any(|f| !f.is_empty())) {
            let [from, to] = row.as_slice() else { return Err(bad()) };
            let (from, to) = (PathBuf::from(from), PathBuf::from(to));
            if !inside(&from) || !inside(&to) {
                return Err(bad());
            }
            log.moves.push((root.join(from), root.join(to)));
        }
        (root, log)
    } else {
        let log: Log = serde_json::from_str(&text).map_err(|_| bad())?;
        let root = log.moves.first().and_then(|m| m.0.parent()).ok_or_else(bad)?.to_path_buf();
        let within = |p: &Path| p.strip_prefix(&root).is_ok_and(inside);
        if !log.moves.iter().all(|(from, to)| within(from) && within(to)) || !log.made.iter().all(|d| within(d)) {
            return Err(bad());
        }
        (root, log)
    };
    if log.moves.is_empty() {
        return Err(bad());
    }
    if let Some(why) = refusal(&root) {
        return Err(why);
    }
    let ours = history_dir().is_some_and(|d| file.parent() == Some(&d));
    Ok(Record { file: file.to_path_buf(), root, log, ours })
}

/// The app's own runs, newest first.
pub fn history() -> Vec<Record> {
    let mut files: Vec<_> = history_dir().and_then(|d| std::fs::read_dir(d).ok()).into_iter().flatten().flatten().map(|e| e.path()).collect();
    // named by the time they were made
    files.sort();
    files.iter().rev().filter_map(|f| load(f).ok()).collect()
}

impl Record {
    pub fn len(&self) -> usize {
        self.log.moves.len()
    }

    /// When the files were moved, in seconds since 1970.
    pub fn time(&self) -> i64 {
        let named = self.file.file_stem().and_then(|s| s.to_string_lossy().parse::<i64>().ok()).filter(|_| self.ours);
        named.map(|ms| ms / 1000).unwrap_or_else(|| self.file.metadata().map_or(0, |md| modified(&md)))
    }

    /// What can still be put back, as things are now.
    pub fn check(&self) -> Vec<Back> {
        let there = |p: &Path| p.symlink_metadata().ok();
        let size = |i: usize| self.log.sizes.get(i);
        let states = self.log.moves.iter().enumerate().map(|(i, (from, to))| {
            let state = match (there(from), there(to)) {
                (None, Some(md)) if size(i).is_some_and(|s| md.is_file() && md.len() != *s) => State::Changed,
                (None, Some(_)) => State::Ready,
                (Some(_), None) => State::Back,
                (Some(_), Some(_)) => State::Taken,
                (None, None) => State::Gone,
            };
            Back { from: from.clone(), to: to.clone(), state, on: state == State::Ready }
        });
        states.collect()
    }

    /// Moves the ticked files back. Never overwrites.
    pub fn put_back(&self, rows: &[Back]) -> Result<(usize, Vec<String>), String> {
        let (mut done, mut failed) = (0, Vec::new());
        // the other way round from how they moved
        for r in rows.iter().rev().filter(|r| r.on && matches!(r.state, State::Ready | State::Changed)) {
            let moved = if r.from.symlink_metadata().is_ok() {
                Err("something else has that name now".into())
            } else {
                r.from.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| std::fs::rename(&r.to, &r.from)).map_err(|e| e.to_string())
            };
            match moved {
                Ok(()) => {
                    done += 1;
                    // folders the move made; an attached list doesn't say, so any left empty
                    for dir in r.to.ancestors().skip(1).take_while(|d| *d != self.root) {
                        if (!self.log.made.is_empty() && !self.log.made.iter().any(|m| m == dir)) || std::fs::remove_dir(dir).is_err() {
                            break;
                        }
                    }
                }
                Err(e) => failed.push(format!("{}: {e}", name(&r.from))),
            }
        }
        if self.ours {
            // keep only what is still away from home
            let states = self.check();
            let mut log = Log { made: self.log.made.clone(), ..Log::default() };
            for (i, b) in states.iter().enumerate().filter(|(_, b)| b.state != State::Back) {
                log.moves.push((b.from.clone(), b.to.clone()));
                log.sizes.extend(self.log.sizes.get(i));
            }
            if log.moves.is_empty() {
                std::fs::remove_file(&self.file).map_err(|e| e.to_string())?;
            } else {
                save(&log, &self.file)?;
            }
        }
        Ok((done, failed))
    }
}

/// Moves the ticked files. Returns how many moved and what didn't.
pub fn apply(root: &Path, moves: &[Move]) -> Result<(usize, Vec<String>), String> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    run(root, moves, &history_dir().ok_or("No settings folder")?.join(format!("{now}.json")))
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
        let log = root.join(".undo.json");
        assert_eq!(run(&root, &moves, &log).unwrap().0, 3);
        // the file that was there is untouched
        assert_eq!(std::fs::read_to_string(root.join("Documents/a.pdf")).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(root.join("Documents/a (2).pdf")).unwrap(), "new");
        assert!(root.join("Music/song.mp3").exists() && root.join("Duplicates/song (1).mp3").exists());
        let record = load(&log).unwrap();
        let rows = record.check();
        assert!(rows.iter().all(|r| r.state == State::Ready && r.on));
        assert_eq!(record.put_back(&rows).unwrap().0, 3);
        assert!(root.join("a.pdf").exists() && root.join("song (1).mp3").exists());
        assert!(!root.join("Music").exists() && !root.join("Duplicates").exists() && root.join("Documents").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn reverts_what_it_can_from_an_attached_list() {
        let root = std::env::temp_dir().join(format!("vantage-attached-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Sorted/Pack")).unwrap();
        for f in ["Sorted/a, b.txt", "Sorted/taken.txt", "taken.txt", "home.txt"] {
            std::fs::write(root.join(f), f).unwrap();
        }
        let list = root.join("_sort-log.csv");
        let text = "\u{feff}Original,Moved to\r\n\"a, b.txt\",\"Sorted/a, b.txt\"\r\nPack,Sorted/Pack\r\ntaken.txt,Sorted/taken.txt\r\nhome.txt,Sorted/home.txt\r\nlost.txt,Sorted/lost.txt\r\n";
        std::fs::write(&list, text).unwrap();
        let record = load(&list).unwrap();
        let rows = record.check();
        let states: Vec<_> = rows.iter().map(|r| r.state).collect();
        assert_eq!(states, [State::Ready, State::Ready, State::Taken, State::Back, State::Gone]);
        assert_eq!(record.put_back(&rows).unwrap().0, 2);
        assert!(root.join("a, b.txt").exists() && root.join("Pack").is_dir());
        // the other file with that name was not replaced, and the list is left as it was
        assert_eq!(std::fs::read_to_string(root.join("taken.txt")).unwrap(), "taken.txt");
        assert_eq!(std::fs::read_to_string(&list).unwrap(), text);
        // a list may not reach outside its folder
        for bad in ["../x.txt,Sorted/taken.txt", "x.txt,../../secret", "C:/x.txt,Sorted/taken.txt"] {
            std::fs::write(&list, format!("a,b\n{bad}\n")).unwrap();
            assert!(load(&list).is_err(), "{bad}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }
}
