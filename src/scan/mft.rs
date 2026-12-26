//! Fast scan of a whole NTFS drive: reads the Master File Table (every file's
//! name, folder and size, in one long run) instead of opening each folder, as
//! WizTree does. Windows only lets an administrator read it, so the reading is
//! done by an elevated copy of this program (`--mft`), which writes the tree to
//! a file in the format server scans use; the app itself stays unelevated.

use super::remote::{escape, unescape};
use super::types::Index;
use std::cmp::Reverse;
use std::collections::HashMap;
use super::local::{insert_listing, Listing, SMALL_FILES_NAME};
use super::remote::AgentParser;
use super::{platform, Progress, ScanHandle, ScanLimits};
use crate::tree::{Kind, Source, Tree, F_EXPANDABLE};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};

const ROOT: u32 = 5;
/// Added to the result's file name for the file that says how far it is.
const NOTE: &str = ".progress";
/// Records below this are NTFS's own files; they end up in "Hidden space".
const FIRST_FILE: u32 = 24;

#[derive(Default, Clone)]
struct Rec {
    name: String,
    parent: u32,
    size: u64,
    used: bool,
    dir: bool,
    /// A junction or symbolic link: not listed, as in the normal scan.
    link: bool,
}

/// Where a file's data lies: (first cluster, number of clusters).
type Runs = Vec<(u64, u64)>;

fn u16_at(b: &[u8], at: usize) -> u64 {
    b.get(at..at + 2).map_or(0, |s| u16::from_le_bytes([s[0], s[1]]) as u64)
}
fn u32_at(b: &[u8], at: usize) -> u64 {
    b.get(at..at + 4).map_or(0, |s| u32::from_le_bytes(s.try_into().unwrap()) as u64)
}
fn u64_at(b: &[u8], at: usize) -> u64 {
    b.get(at..at + 8).map_or(0, |s| u64::from_le_bytes(s.try_into().unwrap()))
}

/// NTFS overwrites the end of every 512 bytes of a record with a check value and
/// keeps the real bytes in a table; put them back. False for a torn record.
fn fixup(r: &mut [u8]) -> bool {
    let (at, n) = (u16_at(r, 4) as usize, u16_at(r, 6) as usize);
    if n < 2 || at + n * 2 > r.len() || (n - 1) * 512 > r.len() {
        return false;
    }
    for i in 1..n {
        let end = i * 512 - 2;
        if r[end..end + 2] != r[at..at + 2] {
            return false;
        }
        r.copy_within(at + i * 2..at + i * 2 + 2, end);
    }
    true
}

fn runs(mut b: &[u8]) -> Runs {
    let mut out = Vec::new();
    let mut lcn = 0i64;
    while let Some(&head) = b.first() {
        let (len_n, off_n) = ((head & 15) as usize, (head >> 4) as usize);
        if head == 0 || len_n > 8 || off_n > 8 || b.len() < 1 + len_n + off_n {
            break;
        }
        let number = |s: &[u8]| s.iter().rev().fold(0u64, |v, &x| v << 8 | x as u64);
        let len = number(&b[1..1 + len_n]);
        if off_n > 0 {
            // a signed step from the previous run
            let shift = 64 - off_n * 8;
            lcn += ((number(&b[1 + len_n..1 + len_n + off_n]) << shift) as i64) >> shift;
            out.push((lcn.max(0) as u64, len));
        }
        b = &b[1 + len_n + off_n..];
    }
    out
}

/// Adds one record to what is known of its file (a file with many attributes
/// spreads over several). `mft` collects where the table itself lies.
fn parse(r: &mut [u8], number: u32, recs: &mut Vec<Rec>, mft: &mut Vec<(u64, Runs)>) {
    if r.len() < 48 || &r[..4] != b"FILE" || !fixup(r) || u16_at(r, 22) & 1 == 0 {
        return;
    }
    let base = u64_at(r, 32) & 0xFFFF_FFFF_FFFF;
    let file = if base == 0 { number as usize } else { base as usize };
    if file >= 1 << 28 {
        return;
    }
    if file >= recs.len() {
        recs.resize(file + 1, Rec::default());
    }
    let rec = &mut recs[file];
    if base == 0 {
        rec.used = true;
        rec.dir = u16_at(r, 22) & 2 != 0;
    }
    let mut at = u16_at(r, 20) as usize;
    while at + 24 <= r.len() {
        let (kind, len) = (u32_at(r, at), u32_at(r, at + 4) as usize);
        if kind == 0xFFFF_FFFF || len < 24 || at + len > r.len() {
            break;
        }
        let a = &r[at..at + len];
        let resident = a[8] == 0;
        let value = if resident { a.get(u16_at(a, 20) as usize..).unwrap_or(&[]) } else { &[] };
        match kind {
            // the name; 2 is the short 8.3 spelling of another one
            0x30 if value.len() >= 66 && (rec.name.is_empty() || value[65] != 2) => {
                let chars = value[66..].chunks_exact(2).take(value[64] as usize);
                rec.name = String::from_utf16_lossy(&chars.map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>());
                rec.parent = u64_at(value, 0) as u32;
            }
            // data, the unnamed stream and the others (compressed system files keep theirs in one)
            0x80 if !resident && a.len() >= 64 => {
                let first = u64_at(a, 16);
                if first == 0 {
                    // compressed and sparse files take less than what is set aside for them
                    let packed = u16_at(a, 12) & 0x80FF != 0 && a.len() >= 72;
                    rec.size += u64_at(a, if packed { 64 } else { 40 });
                }
                if file == 0 && a[9] == 0 {
                    mft.push((first, runs(a.get(u16_at(a, 32) as usize..).unwrap_or(&[]))));
                }
            }
            0xC0 if value.len() >= 4 => rec.link |= matches!(u32_at(value, 0), 0xA000_0003 | 0xA000_000C),
            _ => {}
        }
        at += len;
    }
}

/// Reads the whole table of the volume `dev`.
/// `report` hears how many thousandths of the table are read, every so often.
fn read_mft(dev: &mut (impl Read + Seek), report: &mut dyn FnMut(u32, &[Rec])) -> Result<Vec<Rec>, String> {
    let io = |e: std::io::Error| e.to_string();
    let mut boot = vec![0u8; 4096];
    dev.read_exact(&mut boot).map_err(io)?;
    if &boot[3..11] != b"NTFS    " {
        return Err("Not an NTFS drive.".into());
    }
    let per = boot[13] as u64;
    let cluster = u16_at(&boot, 11) * if per > 128 { 1 << (256 - per) } else { per };
    let c = boot[64] as i8;
    let size = if c < 0 { 1u64 << (-(c as i32)).min(31) } else { c as u64 * cluster };
    if cluster == 0 || !(512..=65536).contains(&size) {
        return Err("Unreadable NTFS boot sector.".into());
    }
    let mut recs = Vec::new();
    // (position in the table in clusters, its runs): record 0 says where the rest is
    let mut mft: Vec<(u64, Runs)> = Vec::new();
    let mut first = vec![0u8; size.max(4096) as usize];
    dev.seek(SeekFrom::Start(u64_at(&boot, 48) * cluster)).map_err(io)?;
    dev.read_exact(&mut first).map_err(io)?;
    parse(&mut first[..size as usize], 0, &mut recs, &mut mft);
    let mut buf = vec![0u8; (4 << 20).max(cluster as usize)];
    let (mut vcn, mut number) = (0u64, 0u32);
    // record 0 is the table itself, so its size is how much there is to read
    let total = recs.first().map_or(0, |r| r.size / cluster).max(1);
    let mut told = 0;
    // further pieces of a very scattered table turn up while reading it
    while let Some(part) = mft.iter().find(|p| p.0 == vcn).map(|p| p.1.clone()) {
        let before = vcn;
        for (lcn, len) in part {
            let mut done = 0;
            while done < len {
                let n = (len - done).min(buf.len() as u64 / cluster);
                let bytes = (n * cluster) as usize;
                dev.seek(SeekFrom::Start((lcn + done) * cluster)).map_err(io)?;
                dev.read_exact(&mut buf[..bytes]).map_err(io)?;
                for r in buf[..bytes].chunks_exact_mut(size as usize) {
                    parse(r, number, &mut recs, &mut mft);
                    number += 1;
                }
                done += n;
                let share = ((vcn + done) * 1000 / total).min(1000) as u32;
                if share >= told + 20 {
                    told = share;
                    report(share, &recs);
                }
            }
            vcn += len;
        }
        if vcn == before {
            break;
        }
    }
    if number == 0 {
        return Err("The file index could not be read.".into());
    }
    Ok(recs)
}

/// The same tree the normal scan makes: big files on their own, the rest folded.
/// Every file goes into `index` by type, the folded ones too.
fn build(recs: &[Rec], tree: &mut Tree, limits: ScanLimits, index: &mut Index) {
    let mut children: Vec<Vec<u32>> = vec![Vec::new(); recs.len()];
    for (i, r) in recs.iter().enumerate().skip(FIRST_FILE as usize) {
        if r.used && !r.link && !r.name.is_empty() {
            if let Some(c) = children.get_mut(r.parent as usize) {
                c.push(i as u32);
            }
        }
    }
    let mut todo = vec![(tree.root, ROOT)];
    while let Some((node, rec)) = todo.pop() {
        let mut list = Listing::default();
        let mut files = Vec::new();
        let mut dirs = Vec::new();
        for &c in children.get(rec as usize).map_or(&[][..], |v| v) {
            let r = &recs[c as usize];
            if r.dir {
                list.dirs.push((r.name.clone(), 0));
                dirs.push(c);
            } else {
                files.push((r.size, c));
            }
        }
        files.sort_unstable_by(|a, b| b.cmp(a));
        let dir = tree.path_buf(node);
        for &(size, c) in &files {
            let name = &recs[c as usize].name;
            index.add(name, size, || dir.join(name).to_string_lossy().into_owned());
        }
        for (i, (size, c)) in files.into_iter().enumerate() {
            if i < limits.max_files_per_dir && size >= limits.keep_min {
                list.files.push((recs[c as usize].name.clone(), size));
            } else {
                list.small_size += size;
                list.small_count += 1;
            }
        }
        // insert_listing keeps the order of `list.dirs`
        for ((id, _), rec) in insert_listing(tree, node, &list).into_iter().zip(dirs) {
            todo.push((id, rec));
        }
    }
}

/// What is known part way through: the sizes of the top two levels of folders,
/// from the records read so far, for the chart to grow with.
fn partial(recs: &[Rec], root: &str) -> Tree {
    let seen = |r: &Rec| r.used && !r.link && !r.name.is_empty();
    let mut total = vec![(0u64, 0u32); recs.len()];
    for r in recs.iter().skip(FIRST_FILE as usize).filter(|r| seen(r) && !r.dir) {
        let mut at = r.parent as usize;
        // bounded: half-read records could point in a circle
        for _ in 0..128 {
            let Some(dir) = recs.get(at).filter(|d| d.used) else { break };
            total[at] = (total[at].0 + r.size, total[at].1 + 1);
            if at == ROOT as usize {
                break;
            }
            at = dir.parent as usize;
        }
    }
    let mut dirs: HashMap<u32, Vec<usize>> = HashMap::new();
    for (i, r) in recs.iter().enumerate().skip(FIRST_FILE as usize).filter(|(_, r)| seen(r) && r.dir) {
        dirs.entry(r.parent).or_default().push(i);
    }
    let mut tree = Tree::new(root, root, Source::Local);
    let (top, files) = total.get(ROOT as usize).copied().unwrap_or_default();
    (tree.nodes[0].size, tree.nodes[0].files) = (top, files);
    let mut todo = vec![(tree.root, ROOT as usize, 0)];
    while let Some((node, rec, depth)) = todo.pop() {
        let (mut size, mut files) = total[rec];
        for &c in dirs.get(&(rec as u32)).map_or(&[][..], |v| v) {
            let id = tree.add_child(node, &recs[c].name, Kind::Dir, total[c].0, total[c].1);
            (size, files) = (size.saturating_sub(total[c].0), files.saturating_sub(total[c].1));
            if depth < 1 {
                todo.push((id, c, depth + 1));
            }
        }
        if files > 0 {
            tree.add_child(node, SMALL_FILES_NAME, Kind::SmallFiles, size, files);
        }
    }
    tree
}

/// Brings the tree on screen up to date with a [`partial`] one. Folders keep
/// their places, so someone looking inside one stays there.
#[cfg(any(windows, test))]
fn merge(into: &mut Tree, at: u32, from: &Tree, src: u32) {
    let new = from.get(src);
    let old = into.get_mut(at);
    (old.size, old.files) = (new.size, new.files);
    into.version += 1;
    let mut have: HashMap<Box<str>, u32> = into.children(at).map(|c| (into.get(c).name.clone(), c)).collect();
    for c in from.children(src) {
        let n = from.get(c);
        let id = have.remove(&n.name).unwrap_or_else(|| into.add_child(at, &n.name, n.kind, 0, 0));
        merge(into, id, from, c);
    }
}

fn hex(s: &str) -> String {
    s.bytes().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<String> {
    let b: Option<Vec<u8>> = s.as_bytes().chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()).collect();
    String::from_utf8(b?).ok()
}

/// The administrator's half: `vantage --mft <hex of "C" + output file>`.
pub fn elevated_main(arg: Option<&str>) -> i32 {
    let Some(request) = arg.and_then(unhex) else { return 2 };
    let mut chars = request.chars();
    let Some(letter) = chars.next().filter(char::is_ascii_alphabetic) else { return 2 };
    // only ever a new file: an administrator must not overwrite one a user points at
    let Ok(out) = std::fs::OpenOptions::new().write(true).create_new(true).open(chars.as_str()) else { return 3 };
    let root = format!("{letter}:\\");
    // how far it is and what has turned up, for the app to show: rewritten in place
    let Ok(mut note) = std::fs::OpenOptions::new().write(true).create_new(true).open(format!("{}{NOTE}", chars.as_str())) else { return 3 };
    let began = std::time::Instant::now();
    let mut report = |share: u32, recs: &[Rec]| {
        let (files, bytes) = recs.iter().filter(|r| r.used && !r.dir).fold((0u64, 0u64), |a, r| (a.0 + 1, a.1 + r.size));
        let mut text = Vec::new();
        let _ = writeln!(text, "{share} {files} {bytes} {}", began.elapsed().as_millis());
        crate::agent::dump(&partial(recs, &root), &mut text);
        text.extend_from_slice(b"END\n");
        let _ = note.seek(SeekFrom::Start(0)).and_then(|_| note.write_all(&text)).and_then(|_| note.set_len(text.len() as u64));
    };
    let mut index = Index::default();
    let tree = std::fs::File::open(format!(r"\\.\{letter}:")).map_err(|e| e.to_string()).and_then(|mut dev| read_mft(&mut dev, &mut report)).map(|recs| {
        let used = platform::volume_space(root.as_ref()).map_or(0, |(total, free)| total.saturating_sub(free));
        let mut tree = Tree::new(&root, &root, Source::Local);
        build(&recs, &mut tree, ScanLimits::for_expected(used), &mut index);
        let seen = tree.get(tree.root).size;
        if used > seen {
            tree.add_hidden(tree.root, used - seen, platform::hidden_parts(root.as_ref()));
        }
        tree
    });
    let mut out = std::io::BufWriter::new(out);
    let written = match &tree {
        Ok(t) => {
            crate::agent::dump(t, &mut out);
            write_types(&index, &mut out);
            out.flush()
        }
        Err(e) => writeln!(out, "E\t{e}").and_then(|_| out.flush()),
    };
    if written.is_ok() && tree.is_ok() { 0 } else { 1 }
}

/// The list by type: a `T` line of totals for each, an `F` line for each of its largest.
fn write_types(index: &Index, out: &mut impl Write) {
    for (i, g) in index.groups.iter().enumerate() {
        let _ = writeln!(out, "T\t{i}\t{}\t{}", g.count, g.size);
        for f in &g.top {
            let _ = writeln!(out, "F\t{i}\t{}\t{}", f.0 .0, escape(&f.0 .1));
        }
    }
}

/// A `T` or `F` line of [`write_types`].
fn read_type(line: &str, index: &mut Index) -> Option<()> {
    let mut it = line.splitn(4, '\t');
    let (tag, g) = (it.next()?, index.groups.get_mut(it.next()?.parse::<usize>().ok()?)?);
    let (a, b) = (it.next()?, it.next()?);
    if tag == "T" {
        (g.count, g.size) = (a.parse().ok()?, b.parse().ok()?);
    } else {
        g.top.push(Reverse((a.parse().ok()?, unescape(b))));
    }
    Some(())
}

/// Reads what [`elevated_main`] wrote.
fn load(file: impl Read, tree: &mut Tree, progress: &Progress, index: &mut Index) -> Result<(), String> {
    let mut parser = AgentParser::new();
    for line in BufReader::new(file).lines() {
        let line = line.map_err(|e| e.to_string())?;
        if let Some(e) = line.strip_prefix("E\t") {
            return Err(e.to_string());
        }
        if line.starts_with("T\t") || line.starts_with("F\t") {
            read_type(&line, index);
        } else {
            parser.line(tree, &line, progress);
        }
    }
    index.done = true;
    // unlike a server's, these folded files can be listed again from the drive
    for n in tree.nodes.iter_mut().filter(|n| n.kind == Kind::SmallFiles && &*n.name == SMALL_FILES_NAME) {
        n.flags |= F_EXPANDABLE;
    }
    progress.files.store(tree.get(tree.root).files as u64, Ordering::Relaxed);
    progress.bytes.store(tree.get(tree.root).size, Ordering::Relaxed);
    Ok(())
}

/// News from the other half: a line with the thousandths read, files, bytes and
/// milliseconds in, then what has turned up so far.
#[cfg(any(windows, test))]
fn heard(text: &str, p: &Progress, tree: &RwLock<Tree>) -> Option<()> {
    // caught half written: the next look will do
    let mut lines = text.strip_suffix("END\n")?.lines();
    let mut it = lines.next()?.split(' ').map(|n| n.parse::<u64>());
    let mut next = || it.next()?.ok();
    let (share, files, bytes, ms) = (next()?, next()?, next()?, next()?);
    // reading is most of the work; the rest is putting the tree together and handing it over
    p.share.store((share * 9 / 10).max(1) as u32, Ordering::Relaxed);
    p.files.store(files, Ordering::Relaxed);
    p.bytes.store(bytes, Ordering::Relaxed);
    *p.started.lock().unwrap() = std::time::Instant::now().checked_sub(std::time::Duration::from_millis(ms));
    let mut tree = tree.write().unwrap();
    let mut found = Tree::new(&tree.root_path, &tree.root_path, Source::Local);
    let mut parser = AgentParser::new();
    for line in lines {
        parser.line(&mut found, line, &Progress::default());
    }
    let root = tree.root;
    merge(&mut tree, root, &found, found.root);
    Some(())
}

/// Asks for administrator rights and scans the drive mounted at `root` ("C:\").
/// The handle is done when the answer is in; `error` says why it failed.
#[cfg(windows)]
pub fn start(root: String, display_name: String) -> ScanHandle {
    let progress = Arc::new(Progress { types: Some(Default::default()), ..Default::default() });
    let tree = Arc::new(RwLock::new(Tree::new(&root, &display_name, Source::Local)));
    let (t, p) = (tree.clone(), progress.clone());
    std::thread::spawn(move || {
        let started = std::time::Instant::now();
        p.set_status("Fast scan");
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let out = std::env::temp_dir().join(format!("vantage-mft-{}-{stamp}.txt", std::process::id()));
        let letter = root.chars().next().unwrap_or(' ');
        let request = hex(&format!("{letter}{}", out.display()));
        let other = std::thread::spawn(move || crate::taskmgr::elevate("--mft", &request));
        let note = format!("{}{NOTE}", out.display());
        while !other.is_finished() {
            std::thread::sleep(std::time::Duration::from_millis(200));
            if let Ok(line) = std::fs::read_to_string(&note) {
                heard(&line, &p, &t);
            }
        }
        let ran = other.join().unwrap_or_else(|_| Err("The fast scan stopped.".into()));
        let _ = std::fs::remove_file(&note);
        // the file says why, if the other half got as far as writing it
        // read into a tree of its own: the screen may already be showing the other
        let mut found = Tree::new(&root, &display_name, Source::Local);
        let mut index = Index::default();
        let read = match std::fs::File::open(&out) {
            Ok(f) => load(f, &mut found, &p, &mut index).and(ran),
            Err(e) => ran.and(Err(e.to_string())),
        };
        let _ = std::fs::remove_file(&out);
        let read = if p.cancelled() { Err("cancelled".into()) } else { read };
        if read.is_ok() {
            let mut shown = t.write().unwrap();
            // newer than anything drawn from the half-way picture
            found.version += shown.version;
            *shown = found;
            drop(shown);
            if let Some(types) = &p.types {
                *types.lock().unwrap() = index;
            }
        }
        match read {
            Ok(()) => p.set_status(format!("Scanned in {:.1}s", started.elapsed().as_secs_f32())),
            Err(e) => *p.error.lock().unwrap() = Some(e),
        }
        p.done.store(true, Ordering::Relaxed);
    });
    ScanHandle { tree, progress }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attr(kind: u32, resident: bool, body: &[u8]) -> Vec<u8> {
        let head = if resident { 24 } else { 16 };
        let len = (head + body.len() + 7) & !7;
        let mut a = vec![0u8; len];
        a[..4].copy_from_slice(&kind.to_le_bytes());
        a[4..8].copy_from_slice(&(len as u32).to_le_bytes());
        a[8] = !resident as u8;
        if resident {
            a[20] = 24;
        }
        a[head..head + body.len()].copy_from_slice(body);
        a
    }

    fn name(parent: u32, n: &str, space: u8) -> Vec<u8> {
        let mut v = vec![0u8; 66];
        v[..4].copy_from_slice(&parent.to_le_bytes());
        v[64] = n.encode_utf16().count() as u8;
        v[65] = space;
        v.extend(n.encode_utf16().flat_map(u16::to_le_bytes));
        attr(0x30, true, &v)
    }

    /// Non-resident data of `alloc` bytes in one run of `len` clusters at `lcn`.
    fn data(alloc: u64, lcn: u8, len: u8) -> Vec<u8> {
        let mut v = vec![0u8; 56];
        // offsets count from the start of the attribute, 16 bytes before `v`
        v[16] = 64;
        v[24..32].copy_from_slice(&alloc.to_le_bytes());
        v[48..52].copy_from_slice(&[0x11, len, lcn, 0]);
        attr(0x80, false, &v)
    }

    fn record(flags: u16, attrs: &[Vec<u8>]) -> Vec<u8> {
        let mut r = vec![0u8; 1024];
        r[..4].copy_from_slice(b"FILE");
        r[4] = 48; // the table of the bytes moved away
        r[6] = 3;
        r[20] = 56;
        r[22..24].copy_from_slice(&flags.to_le_bytes());
        let mut at = 56;
        for a in attrs {
            r[at..at + a.len()].copy_from_slice(a);
            at += a.len();
        }
        r[at..at + 4].copy_from_slice(&[0xFF; 4]);
        for (i, end) in [510, 1022].into_iter().enumerate() {
            let real = [r[end], r[end + 1]];
            r[50 + i * 2..52 + i * 2].copy_from_slice(&real);
            r[end..end + 2].copy_from_slice(&[7, 0]);
        }
        r[48] = 7;
        r
    }

    #[test]
    fn reads_a_small_volume() {
        // 512-byte clusters, the table at cluster 8, 1 KiB records
        let mut disk = vec![0u8; 8 * 512 + 32 * 1024];
        disk[3..11].copy_from_slice(b"NTFS    ");
        disk[11..13].copy_from_slice(&512u16.to_le_bytes());
        disk[13] = 1;
        disk[48] = 8;
        disk[64] = (-10i8) as u8;
        let mut put = |n: usize, r: Vec<u8>| disk[4096 + n * 1024..4096 + (n + 1) * 1024].copy_from_slice(&r);
        put(0, record(1, &[name(5, "$MFT", 3), data(32 * 1024, 8, 64)]));
        put(5, record(3, &[name(5, ".", 3)]));
        put(24, record(3, &[name(5, "Films", 1)]));
        // long name first, then the short one, which must not replace it
        put(25, record(1, &[name(24, "holiday video.mkv", 1), name(24, "HOLIDA~1.MKV", 2), data(5_000_000, 100, 1)]));
        put(26, record(1, &[name(24, "note.txt", 3), data(4096, 101, 1)]));
        // deleted
        put(27, record(0, &[name(24, "gone.bin", 3), data(9_000_000, 102, 1)]));
        let mut heard_of = Vec::new();
        let recs = read_mft(&mut std::io::Cursor::new(disk), &mut |share, _| heard_of.push(share)).unwrap();
        assert_eq!(heard_of.last(), Some(&1000));
        let p = Progress::default();
        let shown = RwLock::new(Tree::new("C:\\", "C:\\", Source::Local));
        let mut text = b"500 3 4096 1000\n".to_vec();
        crate::agent::dump(&partial(&recs, "C:\\"), &mut text);
        assert!(heard(&String::from_utf8_lossy(&text), &p, &shown).is_none(), "half written");
        text.extend_from_slice(b"END\n");
        let text = String::from_utf8(text).unwrap();
        heard(&text, &p, &shown).unwrap();
        assert_eq!((p.fraction(), p.files.load(Ordering::Relaxed)), (Some(0.45), 3));
        let films = shown.read().unwrap().find_child(0, "Films").unwrap();
        heard(&text, &p, &shown).unwrap();
        let t = shown.read().unwrap();
        assert_eq!((t.get(0).size, t.get(films).size, t.child_count(0), t.find_child(0, "Films")), (5_004_096, 5_004_096, 1, Some(films)));
        let mut tree = Tree::new("C:\\", "C:\\", Source::Local);
        let mut index = Index::default();
        build(&recs, &mut tree, ScanLimits { keep_min: 100_000, max_files_per_dir: 48 }, &mut index);
        // by type counts the folded files too
        assert_eq!(index.groups.iter().map(|g| g.count).sum::<u64>(), 2);
        assert_eq!((tree.get(0).size, tree.get(0).files), (5_004_096, 2));
        let films = tree.find_child(0, "Films").unwrap();
        assert!(tree.find_child(films, "holiday video.mkv").is_some());
        assert!(tree.find_child(films, SMALL_FILES_NAME).is_some());

        // and it survives the trip from the administrator's half
        let mut sent = Vec::new();
        crate::agent::dump(&tree, &mut sent);
        write_types(&index, &mut sent);
        let mut got = Tree::new("C:\\", "C:\\", Source::Local);
        let mut types = Index::default();
        load(&sent[..], &mut got, &Progress::default(), &mut types).unwrap();
        let videos = &types.groups[0];
        assert_eq!((videos.count, videos.size), (1, 5_000_000));
        assert!(videos.top.peek().is_some_and(|f| f.0 .1.ends_with("holiday video.mkv")));
        let films = got.find_child(0, "Films").unwrap();
        let small = got.find_child(films, SMALL_FILES_NAME).unwrap();
        assert_eq!(got.get(0).size, 5_004_096);
        assert!(got.get(small).flags & F_EXPANDABLE != 0);
        assert_eq!(load(&b"E\tNo.\n"[..], &mut got, &Progress::default(), &mut types), Err("No.".into()));
    }

    #[test]
    fn run_offsets_are_signed_steps() {
        assert_eq!(runs(&[0x11, 4, 100, 0x11, 2, 0xF6, 0]), [(100, 4), (90, 2)]);
        assert_eq!(unhex(&hex("CC:\\Users\\é\\a b.txt")).unwrap(), "CC:\\Users\\é\\a b.txt");
    }
}
