pub mod demo;
pub mod local;
#[cfg(any(windows, test))]
pub mod mft;
pub mod pathtree;
pub mod platform;
pub mod remote;
pub mod types;

use crate::tree::Tree;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

pub type SharedTree = Arc<RwLock<Tree>>;

/// Live progress of a scan, shared between scanner threads and the UI.
#[derive(Default)]
pub struct Progress {
    pub files: AtomicU64,
    pub dirs: AtomicU64,
    pub bytes: AtomicU64,
    pub errors: AtomicU64,
    /// Expected total bytes (volume used space), 0 if unknown.
    pub expected: AtomicU64,
    pub done: AtomicBool,
    pub cancel: AtomicBool,
    pub error: Mutex<Option<String>>,
    pub status: Mutex<String>,
    /// Directories currently being listed, with the time listing started.
    pub inflight: Mutex<Vec<(usize, String, std::time::Instant)>>,
    /// When a scan of this computer began, for the time left.
    pub started: Mutex<Option<std::time::Instant>>,
    /// Thousandths done, for a scan that knows that better than by its bytes.
    pub share: AtomicU32,
    /// Files by type, filled as they are found (scans of this computer).
    pub types: Option<Arc<Mutex<types::Index>>>,
}

impl Progress {
    pub fn fraction(&self) -> Option<f32> {
        let share = self.share.load(Ordering::Relaxed);
        if share > 0 {
            return Some((share as f32 / 1000.0).min(0.995));
        }
        let exp = self.expected.load(Ordering::Relaxed);
        if exp == 0 {
            return None;
        }
        Some((self.bytes.load(Ordering::Relaxed) as f64 / exp as f64).clamp(0.0, 0.995) as f32)
    }
    /// "about 2 min left", once enough of a drive has been read to tell.
    pub fn time_left(&self) -> Option<String> {
        let started = (*self.started.lock().unwrap())?;
        let (done, spent) = (self.fraction()?, started.elapsed().as_secs_f32());
        (!self.is_done() && done > 0.03 && spent > 3.0).then(|| about(spent * (1.0 - done) / done))
    }
    pub fn is_done(&self) -> bool {
        self.done.load(Ordering::Relaxed)
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    pub fn set_status(&self, s: impl Into<String>) {
        *self.status.lock().unwrap() = s.into();
    }
    /// A directory that has been blocking a worker for longer than `secs`.
    pub fn stuck(&self, secs: f32) -> Option<(String, f32)> {
        let v = self.inflight.lock().unwrap();
        v.iter()
            .map(|(_, p, t)| (p.clone(), t.elapsed().as_secs_f32()))
            .filter(|(_, e)| *e > secs)
            .max_by(|a, b| a.1.total_cmp(&b.1))
    }
    pub fn fail(&self, s: impl Into<String>) {
        *self.error.lock().unwrap() = Some(s.into());
        self.done.store(true, Ordering::Relaxed);
    }
}

/// A rough duration: the estimate behind it is no better than that.
fn about(secs: f32) -> String {
    match secs {
        s if s < 8.0 => "a few seconds left".into(),
        s if s < 55.0 => format!("about {} s left", (s / 10.0).ceil() as u32 * 10),
        s => format!("about {} min left", (s / 60.0).round().max(1.0) as u32),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rough_time_left() {
        assert_eq!([3.0, 31.0, 80.0, 200.0].map(super::about), ["a few seconds left", "about 40 s left", "about 1 min left", "about 3 min left"]);
    }
}

/// Tunables that keep memory bounded.
#[derive(Clone, Copy, Debug)]
pub struct ScanLimits {
    /// Files smaller than this are folded into a "small files" node.
    pub keep_min: u64,
    /// Max individual file nodes per directory.
    pub max_files_per_dir: usize,
}

impl Default for ScanLimits {
    fn default() -> Self {
        ScanLimits { keep_min: 32 * 1024, max_files_per_dir: 48 }
    }
}

impl ScanLimits {
    /// Pick sensible limits from the amount of data we expect to scan.
    pub fn for_expected(bytes: u64) -> Self {
        let keep_min = (bytes / 4_000_000).clamp(16 * 1024, 1024 * 1024);
        ScanLimits { keep_min, max_files_per_dir: 48 }
    }
}

pub struct ScanHandle {
    pub tree: SharedTree,
    pub progress: Arc<Progress>,
}
