//! Files sorted by type, from their extensions: filled by a scan as it goes.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// Name and extensions; the last one takes whatever is left.
pub const TYPES: [(&str, &str); 8] = [
    ("Videos", "mp4 mkv avi mov wmv flv webm m4v mpg mpeg m2ts mts vob 3gp"),
    ("Photos & images", "jpg jpeg png gif bmp tif tiff webp heic heif avif raw cr2 cr3 nef arw dng orf rw2 psd svg ico"),
    ("Music & audio", "mp3 flac wav aac ogg opus m4a wma aiff aif alac mid midi"),
    ("Documents", "pdf doc docx xls xlsx ppt pptx odt ods odp txt rtf md csv epub mobi pages numbers key"),
    ("Archives & disk images", "zip rar 7z tar gz bz2 xz zst iso img dmg cab wim vhd vhdx vmdk vdi qcow2"),
    ("Programs & libraries", "exe msi msix appx dll so dylib sys deb rpm apk ipa appimage jar pak"),
    ("Code", "rs c h cpp hpp cs java kt py js jsx ts tsx go rb php swift sh ps1 bat html css scss json yaml yml toml xml sql"),
    ("Everything else", ""),
];
/// Files listed per type: the largest ones.
pub const KEEP: usize = 500;

pub fn type_of(name: &str) -> usize {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    ext.and_then(|e| TYPES.iter().position(|t| t.1.split(' ').any(|x| x == e))).unwrap_or(TYPES.len() - 1)
}

#[derive(Default)]
pub struct Group {
    pub size: u64,
    pub count: u64,
    /// The largest, smallest on top so it's the one to drop.
    pub top: BinaryHeap<Reverse<(u64, String)>>,
}

#[derive(Default)]
pub struct Index {
    pub groups: [Group; TYPES.len()],
    /// Files whose names the scan didn't keep (servers and cloud storage).
    pub unnamed: u64,
    pub done: bool,
}

impl Index {
    pub fn add(&mut self, name: &str, size: u64, path: impl FnOnce() -> String) {
        let g = &mut self.groups[type_of(name)];
        g.size += size;
        g.count += 1;
        if g.top.len() < KEEP || g.top.peek().is_some_and(|s| s.0 .0 < size) {
            g.top.push(Reverse((size, path())));
            if g.top.len() > KEEP {
                g.top.pop();
            }
        }
    }
}
