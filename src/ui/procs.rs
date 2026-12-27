//! Processes tab (NeoHtop, ported to egui): header + toolbar, process table, stat cards.

use super::app::{App, Screen};
use super::lucide::Lu;
use super::theme::{with_alpha, Theme};
use super::widgets::{self, bold, cr, font, Icon};
use crate::tree::fmt_size;
use eframe::egui::{self, Align2, Color32, Id, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, Vec2};
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use sysinfo::{DiskRefreshKind, Disks, Networks, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

pub const HEADER_H: f32 = 48.0;
/// Width of the minimise / maximise / close buttons at the top right.
pub const CAPTION_W: f32 = if cfg!(target_os = "macos") { 0.0 } else { 138.0 };
/// Width of a tab.
const TAB_W: f32 = 88.0;
const TOOLBAR_H: f32 = 56.0;
const ROW_H: f32 = 36.0;
const CARDS_H: f32 = 240.0;
const HIST: usize = 80;
const PAD: f32 = 16.0;
const PER_PAGE: [usize; 4] = [15, 25, 50, 100];
// column weights: name, pid, status, cpu, ram, virt, disk, run time, actions
const COLS: [f32; 9] = [2.7, 0.9, 1.3, 1.0, 1.1, 1.1, 1.2, 1.4, 1.7];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SortBy {
    Name,
    Pid,
    Status,
    Cpu,
    Ram,
    Virt,
    Disk,
    Run,
}

impl SortBy {
    fn label(&self) -> &'static str {
        match self {
            SortBy::Name => "name",
            SortBy::Pid => "PID",
            SortBy::Status => "status",
            SortBy::Cpu => "CPU",
            SortBy::Ram => "RAM",
            SortBy::Virt => "VIRT",
            SortBy::Disk => "disk",
            SortBy::Run => "run time",
        }
    }
}

#[derive(Clone)]
pub struct Row {
    pub pid: u32,
    pub name: String,
    pub status: String,
    pub cpu: f32,
    pub ram: u64,
    pub virt: u64,
    /// Bytes read and written per second. Windows counts reads served from memory too.
    pub disk: f64,
    pub run: u64,
    pub exe: Option<std::path::PathBuf>,
    pub cmd: String,
    pub ppid: Option<u32>,
    /// Start time: tells a process from a later one with the same pid.
    pub start: u64,
}

impl Row {
    /// Processes of the same program belong to one app.
    /// ponytail: helpers with a program of their own (web views) are listed apart
    fn app(&self) -> String {
        self.exe.as_ref().map_or_else(|| self.name.clone(), |e| e.to_string_lossy().to_lowercase())
    }

    /// Ending all of these, or everything they started, would take the session down.
    fn core(&self) -> bool {
        const CORE: &[&str] = &[
            "system", "registry", "memory compression", "secure system", "smss.exe", "csrss.exe", "wininit.exe", "winlogon.exe", "services.exe", "lsass.exe", "lsaiso.exe", "svchost.exe", "explorer.exe",
            "userinit.exe", "sihost.exe", "dwm.exe", "systemd", "init", "launchd", "kernel_task", "windowserver", "loginwindow", "gnome-shell", "gnome-session-binary", "gnome-session-b", "gdm3", "xorg", "plasmashell", "kwin_wayland",
        ];
        self.pid <= 4 || CORE.contains(&self.name.to_lowercase().as_str())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    One,
    /// An app: how many processes it has, and whether they're shown.
    Head(usize, bool),
    /// A process below its app.
    Child,
}

/// A line of the table. For an app, `row` adds up its processes.
struct Line {
    row: Row,
    kind: Kind,
    /// Higher up than the sorting would put it, only because it is open:
    /// the place it has earned, counted from 1.
    held: Option<usize>,
}

/// What a click on "end" is about. Processes go by pid and start time.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum End {
    One(u32, u64),
    /// A process and everything it started.
    Tree(u32, u64),
    /// All processes of an app (see [`Row::app`]).
    App(String),
}

/// The next step of a row on its way to a new place: quick at first, settled in about a fifth of a second.
pub(super) fn glide(from: f32, to: f32, dt: f32) -> f32 {
    let y = to + (from - to) * (-24.0 * dt).exp();
    if (y - to).abs() < 2.0 { to } else { y }
}

/// Something with a history of its own.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Series {
    Cpu,
    Mem,
    /// A drive, by where it is mounted.
    Disk(String),
    /// An adapter, by name; no name: all physical ones together.
    Net(String),
    Gpu(usize),
}

/// One reading: per series a percentage, or bytes received / sent, or read / written.
pub struct Sample {
    pub at: Instant,
    v: Vec<(Series, [f32; 2])>,
}

/// The next of 1, 2, 5, 10 … 1000 (of a KB, MB …): a graph's height then stays
/// put while its highest speed changes a little.
fn round_up(v: f32) -> f32 {
    let unit = 1024f32.powi((v.log2() / 10.0).floor() as i32);
    [1.0, 2.0, 5.0, 10.0, 20.0, 50.0, 100.0, 200.0, 500.0, 1000.0].iter().map(|s| s * unit).find(|s| *s >= v).unwrap_or(1024.0 * unit)
}

/// A line of the Performance tab's list.
pub struct Device {
    pub series: Series,
    pub title: String,
    /// What it is.
    pub name: String,
    /// What it is doing now.
    pub value: String,
}

pub struct Procs {
    sys: System,
    at: Instant,
    pub rows: Vec<Row>,
    pub cores: Vec<f32>,
    pub cpu_total: f32,
    pub mem_total: u64,
    pub mem_used: u64,
    pub disk_total: u64,
    pub disk_used: u64,
    /// The drives the two figures add up.
    drives: Vec<crate::disks::Volume>,
    disk_at: Instant,
    /// The last hour of readings.
    pub hist: VecDeque<Sample>,
    /// What the Performance tab shows, and the minutes its graph covers.
    pub perf: Series,
    /// A second graph shown under the first, when the space is split.
    pub perf_below: Option<Series>,
    /// The processor's temperature, where it can be had.
    cpu_temp: Option<f32>,
    /// What Task Manager also says about each part, read while the Performance
    /// tab is open.
    hw: crate::hardware::Hardware,
    hw_snap: crate::hardware::Snapshot,
    hw_at: Option<Instant>,
    /// Windows: the elevated reader, once asked for.
    pub temps: crate::cputemp::CpuTemp,
    pub graph_min: u64,
    pub gpus: Vec<crate::gpu::GpuDevice>,
    io: Disks,
    /// Each drive: mount point, read and written (bytes/s).
    drive_io: Vec<(String, f64, f64)>,
    gpu_mon: crate::gpu::Monitor,
    nets: Networks,
    net_at: Instant,
    pub net_rx: f64,
    pub net_tx: f64,
    /// Each adapter that has carried anything: name, received and sent (bytes/s), physical; busiest first.
    adapters: Vec<(String, f64, f64, bool)>,
    /// Names of the physical adapters.
    physical: std::collections::HashSet<String>,
    pub load: [f64; 3],
    pub search: String,
    last_search: String,
    pub status: Option<String>,
    pub sort: SortBy,
    pub desc: bool,
    pub page: usize,
    pub per_page: usize,
    pub pinned: Vec<u32>,
    /// Scroll the table back up on the next frame.
    to_top: bool,
    /// What awaits a second click to be ended, and since when.
    pub confirm: Option<(End, Instant)>,
    pub grouped: bool,
    /// Where each line of the table was last drawn (by pid, and whether it's an app's line).
    slide: std::collections::HashMap<(u32, bool), f32>,
    slid_at: Instant,
    /// Apps whose processes are shown.
    open: std::collections::HashSet<String>,
    /// The right-click menu: where, on what, and that process's priority.
    ctx: Option<(Pos2, End, Option<usize>)>,
    /// When disk use was last read, if ever.
    io_at: Option<Instant>,
    pub paused: bool,
    pub interval_ms: u64,
    /// Open dropdown: 1 = themes, 2 = more, 3 = rows per page, 4 = status, 5 = right-click, 6 = its priorities.
    pub menu: u8,
    /// Pid shown in the details dialog.
    pub details: Option<u32>,
    /// When the details dialog last copied a path, and for which pid.
    copied: Option<(u32, Instant)>,
    pub theme_q: String,
    pub error: Option<String>,
    /// Scripts met in names (see [`crate::i18n::scripts_of`]). Only grows:
    /// processes come and go, and fonts shouldn't be reloaded each time.
    pub name_scripts: u32,
    demo_step: u64,
    icons: std::collections::HashMap<std::path::PathBuf, Option<egui::TextureHandle>>,
    /// Processes Windows won't let us open, as of the last refresh.
    #[cfg(windows)]
    nt: (Instant, std::collections::HashMap<u32, NtProc>),
}

/// What Windows tells anyone about a process, even one it won't let us open.
#[cfg(windows)]
#[derive(Clone, Copy)]
struct NtProc {
    /// Start, in seconds since 1970.
    start: u64,
    /// Processor time used, in 100 ns.
    cpu: i64,
    ram: u64,
    private: u64,
    /// Bytes read and written so far.
    io: u64,
}

#[cfg(windows)]
fn nt_processes() -> std::collections::HashMap<u32, NtProc> {
    use windows_sys::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
    use windows_sys::Win32::System::WindowsProgramming::SYSTEM_PROCESS_INFORMATION as Info;
    let mut out = std::collections::HashMap::new();
    let mut buf: Vec<u64> = vec![0; 128 * 1024];
    let mut need = 0u32;
    // the list may grow between two calls
    for _ in 0..6 {
        // SAFETY: the buffer is valid for the length given, and aligned for the struct.
        let st = unsafe { NtQuerySystemInformation(SystemProcessInformation, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32, &mut need) };
        if st == 0 {
            break;
        }
        if st != 0xC000_0004u32 as i32 {
            return out; // anything but "buffer too small"
        }
        buf = vec![0; need as usize / 8 + 16 * 1024];
        need = 0;
    }
    let mut at = 0;
    while at + size_of::<Info>() <= (need as usize).min(buf.len() * 8) {
        // SAFETY: the whole struct lies inside the buffer (checked above); it is plain data.
        let i: Info = unsafe { buf.as_ptr().cast::<u8>().add(at).cast::<Info>().read_unaligned() };
        let time = |k: usize| i64::from_le_bytes(i.Reserved1[k..k + 8].try_into().unwrap());
        // Reserved7 holds: number of reads, writes and others, then the bytes of each.
        // Reserved1 holds: ... creation (24), user (32) and kernel (40) time
        let start = (time(24) / 10_000_000 - 11_644_473_600).max(0) as u64;
        out.insert(i.UniqueProcessId as usize as u32, NtProc { start, cpu: time(32) + time(40), ram: i.WorkingSetSize as u64, private: i.PagefileUsage as u64, io: (i.Reserved7[3] + i.Reserved7[4]) as u64 });
        if i.NextEntryOffset == 0 {
            break;
        }
        at += i.NextEntryOffset as usize;
    }
    out
}

impl Default for Procs {
    fn default() -> Self {
        let mut sys = System::new();
        sys.refresh_cpu_usage();
        Procs {
            sys,
            at: Instant::now() - Duration::from_secs(10),
            rows: Vec::new(),
            cores: Vec::new(),
            cpu_total: 0.0,
            mem_total: 0,
            mem_used: 0,
            disk_total: 0,
            disk_used: 0,
            drives: Vec::new(),
            disk_at: Instant::now() - Duration::from_secs(60),
            hist: VecDeque::new(),
            perf: Series::Cpu,
            perf_below: None,
            cpu_temp: None,
            temps: Default::default(),
            hw: Default::default(),
            hw_snap: Default::default(),
            hw_at: None,
            graph_min: 5,
            gpus: Vec::new(),
            io: Disks::new(),
            drive_io: Vec::new(),
            gpu_mon: Default::default(),
            nets: Networks::new_with_refreshed_list(),
            net_at: Instant::now(),
            net_rx: 0.0,
            net_tx: 0.0,
            adapters: Vec::new(),
            physical: Default::default(),
            load: [0.0; 3],
            search: String::new(),
            last_search: String::new(),
            status: None,
            sort: SortBy::Cpu,
            desc: true,
            page: 0,
            per_page: 25,
            pinned: Vec::new(),
            to_top: false,
            confirm: None,
            grouped: true,
            slide: Default::default(),
            slid_at: Instant::now(),
            open: Default::default(),
            ctx: None,
            io_at: None,
            paused: false,
            interval_ms: 1500,
            menu: 0,
            details: None,
            copied: None,
            theme_q: String::new(),
            error: None,
            name_scripts: 0,
            demo_step: 0,
            icons: Default::default(),
            #[cfg(windows)]
            nt: (Instant::now(), Default::default()),
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
fn load_icon(ctx: &egui::Context, path: &std::path::Path) -> Option<egui::TextureHandle> {
    // The OS's own icon for the executable, as NeoHtop shows (file_icon_provider).
    let ic = file_icon_provider::get_file_icon(path, 64).ok()?;
    let (w, h) = (ic.width as usize, ic.height as usize);
    if w == 0 || ic.pixels.len() != w * h * 4 {
        return None;
    }
    let img = egui::ColorImage::from_rgba_unmultiplied([w, h], &ic.pixels);
    Some(ctx.load_texture(format!("proc-icon:{}", path.display()), img, egui::TextureOptions::LINEAR))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn load_icon(_: &egui::Context, _: &std::path::Path) -> Option<egui::TextureHandle> {
    None
}

impl Procs {
    /// Cached icon for an executable; at most `budget` new lookups per frame so the UI never stalls.
    pub fn icon_for(&mut self, ctx: &egui::Context, exe: &std::path::Path, budget: &mut u32) -> Option<egui::TextureHandle> {
        if let Some(e) = self.icons.get(exe) {
            return e.clone();
        }
        if *budget == 0 {
            ctx.request_repaint();
            return None;
        }
        *budget -= 1;
        if self.icons.len() > 256 {
            self.icons.clear();
        }
        let tex = load_icon(ctx, exe);
        self.icons.insert(exe.to_path_buf(), tex.clone());
        tex
    }
}

fn status_name(s: String) -> String {
    match s.as_str() {
        "Run" => "Running".into(),
        "Sleep" => "Sleeping".into(),
        "Stop" => "Stopped".into(),
        _ => s,
    }
}

fn fmt_run(secs: u64) -> String {
    format!("{}h {}m {}s", secs / 3600, secs / 60 % 60, secs % 60)
}

fn degrees(c: f32) -> String {
    format!("{c:.0} °C")
}

/// An invented computer's details, for `MARKETING_DEMO`.
fn demo_hardware() -> crate::hardware::Snapshot {
    use crate::hardware::{Part, Snapshot};
    let facts = |f: &[(&'static str, &str)]| f.iter().map(|(a, b)| (*a, b.to_string())).collect::<Vec<_>>();
    let part = |kind: &str, model: &str, f: &[(&'static str, &str)]| Part { kind: kind.into(), model: model.into(), facts: facts(f) };
    let disk = |mount: &str, kind: &str, model: &str, number: &str, system: &str| {
        (mount.to_string(), part(kind, model, &[("Active time", "3%"), ("Response time", "0.4 ms"), ("Type", kind), ("Disk number", number), ("System disk", system), ("Page file", system)]))
    };
    let gpu = |name: &str, kind: &str| (name.to_string(), part(kind, name, &[("3D", "41%"), ("Copy", "2%"), ("Video encode", "0%"), ("Video decode", "6%"), ("Type", kind), ("Driver version", "1.0.0")]));
    let net = |name: &str, kind: &str, model: &str, address: &str| (name.to_string(), part(kind, model, &[("Connection type", kind), ("Link speed", "1 Gbps"), ("IPv4 address", address)]));
    Snapshot {
        cpu: facts(&[("Speed", "3.80 GHz"), ("Base speed", "3.20 GHz"), ("Sockets", "1"), ("Cores", "8"), ("Virtualization", "Enabled"), ("L1 cache", "640 KB"), ("L2 cache", "4.0 MB"), ("L3 cache", "16.0 MB"), ("Threads", "2140"), ("Handles", "68204")]),
        memory: facts(&[("Speed", "3600 MT/s"), ("Slots used", "2 of 4"), ("Form factor", "DIMM"), ("Committed", "21.0 GB of 36.8 GB"), ("Cached", "9.6 GB")]),
        memory_kind: "DDR4".into(),
        disks: [disk("C:\\", "NVMe SSD", "Demo Flash 1TB", "0", "Yes"), disk("D:\\", "SATA SSD", "Demo Solid 2TB", "1", "No"), disk("E:\\", "USB HDD", "Demo Portable 4TB", "2", "No")].into(),
        nets: [net("Ethernet", "Ethernet", "Demo Gigabit Adapter", "192.0.2.10"), net("Wi-Fi", "Wi-Fi", "Demo Wireless Adapter", "192.0.2.11")].into(),
        gpus: [gpu("Demo Graphics", "Dedicated"), gpu("Demo Integrated Graphics", "Integrated")].into(),
    }
}

/// The processor's temperature, from the sensor Linux offers. Windows needs a
/// driver for it: see [`crate::cputemp`].
fn cpu_temperature() -> Option<f32> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    std::fs::read_dir("/sys/class/hwmon")
        .ok()?
        .flatten()
        .filter(|h| std::fs::read_to_string(h.path().join("name")).is_ok_and(|n| matches!(n.trim(), "coretemp" | "k10temp" | "zenpower" | "cpu_thermal")))
        // thousandths of a degree; with several processors, the hottest
        .filter_map(|h| std::fs::read_to_string(h.path().join("temp1_input")).ok()?.trim().parse::<f32>().ok())
        .map(|v| v / 1000.0)
        .max_by(f32::total_cmp)
}

/// The time ranges, in minutes, that there is enough history for: the shortest
/// one always, the others once that much has been recorded.
pub fn ranges(recorded: f32) -> impl DoubleEndedIterator<Item = u64> + Clone {
    // the oldest reading is dropped at an hour, so allow a few seconds
    [2, 5, 15, 60].into_iter().filter(move |m| *m == 2 || recorded + 5.0 >= (*m * 60) as f32)
}

fn fmt_uptime(secs: u64) -> String {
    format!("{}d {}h {}m", secs / 86400, secs / 3600 % 24, secs / 60 % 60)
}

impl Procs {
    /// Refresh at most every 1.5s (sysinfo needs >=200ms between CPU samples).
    pub fn tick(&mut self) {
        if self.paused || self.at.elapsed() < Duration::from_millis(self.interval_ms) {
            return;
        }
        self.at = Instant::now();
        if crate::scan::demo::enabled() {
            return self.demo_tick();
        }
        self.sys.refresh_cpu_usage();
        self.sys.refresh_memory();
        self.sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().without_tasks().with_cpu().with_memory().with_disk_usage().with_exe(UpdateKind::OnlyIfNotSet).with_cmd(UpdateKind::OnlyIfNotSet),
        );
        self.cores = self.sys.cpus().iter().map(|c| c.cpu_usage()).collect();
        self.cpu_total = self.sys.global_cpu_usage();
        self.mem_total = self.sys.total_memory();
        self.mem_used = self.sys.used_memory();
        let el = self.net_at.elapsed().as_secs_f64().max(0.001);
        self.net_at = Instant::now();
        self.nets.refresh(true);
        if self.disk_at.elapsed() > Duration::from_secs(10) {
            self.physical = physical_adapters(self.nets.iter().map(|n| n.0.as_str()));
        }
        let mut used: Vec<_> = self.nets.iter().filter(|(name, n)| n.total_received() + n.total_transmitted() > 0 && !loopback(name)).collect();
        used.sort_by_key(|(name, n)| (std::cmp::Reverse(n.total_received() + n.total_transmitted()), name.to_string()));
        self.adapters = used.into_iter().map(|(name, n)| (name.clone(), n.received() as f64 / el, n.transmitted() as f64 / el, self.physical.contains(name))).collect();
        (self.net_rx, self.net_tx) = total(&self.adapters);
        // a drive's first reading is everything since start-up, not a speed
        let known: Vec<_> = self.io.list().iter().map(|d| d.mount_point().to_path_buf()).collect();
        self.io.refresh_specifics(true, DiskRefreshKind::nothing().with_io_usage());
        self.drive_io = self.io.list().iter().map(|d| {
            let per = if known.iter().any(|k| k == d.mount_point()) { el.recip() } else { 0.0 };
            (d.mount_point().to_string_lossy().into_owned(), d.usage().read_bytes as f64 * per, d.usage().written_bytes as f64 * per)
        }).collect();
        self.gpus = self.gpu_mon.collect();
        self.cpu_temp = match self.temps.state() {
            crate::cputemp::State::On(c) => Some(c),
            _ => cpu_temperature(),
        };
        let la = System::load_average();
        self.load = [la.one, la.five, la.fifteen];
        self.record(self.at);
        if self.disk_at.elapsed() > Duration::from_secs(10) {
            self.disk_at = Instant::now();
            self.read_drives();
        }
        // sysinfo reports 100% per core; Task Manager (Windows) shows share of the whole CPU.
        let scale = if cfg!(windows) { self.cores.len().max(1) as f32 } else { 1.0 };
        // the first reading counts from each program's start: no speed yet
        let io_span = self.io_at.replace(Instant::now()).map_or(f64::INFINITY, |t| t.elapsed().as_secs_f64().max(0.001));
        self.rows = self
            .sys
            .processes()
            .iter()
            .map(|(pid, p)| Row {
                pid: pid.as_u32(),
                name: p.name().to_string_lossy().into_owned(),
                status: status_name(format!("{:?}", p.status())),
                cpu: p.cpu_usage() / scale,
                ram: p.memory(),
                virt: p.virtual_memory(),
                disk: (p.disk_usage().read_bytes + p.disk_usage().written_bytes) as f64 / io_span,
                run: if p.start_time() == 0 { 0 } else { p.run_time() },
                exe: p.exe().map(|e| e.to_path_buf()),
                cmd: p.cmd().iter().map(|a| a.to_string_lossy()).collect::<Vec<_>>().join(" "),
                ppid: p.parent().map(|p| p.as_u32()),
                start: p.start_time(),
            })
            .collect();
        self.name_scripts = self.rows.iter().fold(self.name_scripts, |bits, r| bits | crate::i18n::scripts_of(&r.name) | crate::i18n::scripts_of(&r.cmd));
        #[cfg(windows)]
        self.fill_protected();
    }

    fn record(&mut self, at: Instant) {
        let mem = if self.mem_total > 0 { self.mem_used as f32 / self.mem_total as f32 * 100.0 } else { 0.0 };
        let mut v = vec![(Series::Cpu, [self.cpu_total, 0.0]), (Series::Mem, [mem, 0.0]), (Series::Net(String::new()), [self.net_rx as f32, self.net_tx as f32])];
        v.extend(self.adapters.iter().map(|a| (Series::Net(a.0.clone()), [a.1 as f32, a.2 as f32])));
        v.extend(self.drive_io.iter().map(|d| (Series::Disk(d.0.clone()), [d.1 as f32, d.2 as f32])));
        v.extend(self.gpus.iter().enumerate().filter_map(|(i, g)| Some((Series::Gpu(i), [g.utilization?, 0.0]))));
        self.hist.push_back(Sample { at, v });
        while self.hist.front().is_some_and(|s| at.duration_since(s.at) > Duration::from_secs(3600)) {
            self.hist.pop_front();
        }
    }

    /// The readings a card's small graph shows.
    fn recent(&self, s: &Series) -> Vec<f32> {
        self.hist.iter().skip(self.hist.len().saturating_sub(HIST)).filter_map(|h| h.v.iter().find(|x| x.0 == *s).map(|x| x.1[0])).collect()
    }

    /// Whether to offer reading the processor's temperature.
    pub fn can_ask_temperature(&self) -> bool {
        !crate::scan::demo::enabled() && crate::cputemp::available() && self.sys.cpus().first().is_some_and(|c| c.vendor_id() == "GenuineIntel")
    }

    /// Asks for the hardware's details again, once for each set of readings.
    pub fn read_hardware(&mut self) {
        if self.hw_at == Some(self.at) {
            return;
        }
        self.hw_at = Some(self.at);
        self.hw_snap = if crate::scan::demo::enabled() { demo_hardware() } else { self.hw.collect(self.drives.iter().map(|d| d.mount.clone()).collect()) };
    }

    /// How many seconds of history there are.
    pub fn recorded(&self) -> f32 {
        self.hist.front().map_or(0.0, |s| s.at.elapsed().as_secs_f32())
    }

    /// Where a graph's right edge is, and how far that is behind the clock. It
    /// runs a little late, so the next reading slides in from outside instead of
    /// popping up; paused, it stands on the last one.
    pub fn graph_edge(&self) -> (Instant, f32) {
        let now = Instant::now();
        match self.hist.back() {
            Some(last) if self.paused => (last.at, 0.0),
            _ => {
                // a reading can be a repaint (500 ms) late
                let late = Duration::from_millis(self.interval_ms + 600);
                (now.checked_sub(late).unwrap_or(now), late.as_secs_f32())
            }
        }
    }

    /// A series around the last `span` seconds before `edge`: (seconds before it,
    /// values), oldest first. Includes a little beyond both ends, to be clipped.
    pub fn history(&self, s: &Series, span: f32, edge: Instant) -> Vec<(f32, [f32; 2])> {
        let reach = span + (self.interval_ms as f32 / 250.0).max(10.0);
        self.hist
            .iter()
            .filter_map(|h| {
                let ago = if edge >= h.at { edge.duration_since(h.at).as_secs_f32() } else { -h.at.duration_since(edge).as_secs_f32() };
                (ago <= reach).then(|| h.v.iter().find(|x| x.0 == *s).map(|x| (ago, x.1)))?
            })
            .collect()
    }

    /// The top of a graph: 100%, or a bit above the highest speed.
    pub fn scale(&self, s: &Series, data: &[(f32, [f32; 2])]) -> f32 {
        match s {
            Series::Net(_) | Series::Disk(_) => round_up((data.iter().map(|d| d.1[0].max(d.1[1])).fold(0.0, f32::max) * 1.15).max(1024.0)),
            _ => 100.0,
        }
    }

    /// Everything the Performance tab lists.
    pub fn devices(&self) -> Vec<Device> {
        let pct = |a: u64, b: u64| if b > 0 { a as f32 / b as f32 * 100.0 } else { 0.0 };
        let cpu = if crate::scan::demo::enabled() { "Demo Processor".into() } else { self.sys.cpus().first().map_or_else(String::new, |c| c.brand().trim().to_string()) };
        let mut v = vec![
            Device { series: Series::Cpu, title: "CPU".into(), name: cpu, value: format!("{:.0}%", self.cpu_total) + &self.cpu_temp.map_or_else(String::new, |c| format!(" · {}", degrees(c))) },
            Device { series: Series::Mem, title: "Memory".into(), name: format!("{} {}", fmt_size(self.mem_total), if self.hw_snap.memory_kind.is_empty() { "in all" } else { &self.hw_snap.memory_kind }), value: format!("{} ({:.0}%)", fmt_size(self.mem_used), pct(self.mem_used, self.mem_total)) },
        ];
        for d in &self.drives {
            let (read, write) = self.io_of(&d.mount);
            let title = if cfg!(windows) { format!("Disk {}", d.mount.trim_end_matches('\\')) } else { d.name.clone() };
            let part = self.hw_snap.disks.get(&d.mount);
            let title = part.filter(|p| !p.kind.is_empty()).map_or(title.clone(), |p| format!("{title} · {}", p.kind));
            let name = part.filter(|p| !p.model.is_empty()).map_or(d.name.clone(), |p| format!("{} · {}", p.model, d.name));
            v.push(Device { series: Series::Disk(d.mount.clone()), title, name, value: format!("{} · {:.0}% full", rate(read + write), d.used_frac() * 100.0) });
        }
        for (name, rx, tx, real) in &self.adapters {
            let kind = if *real { "Network adapter" } else { "Virtual adapter, not counted in the total" };
            let kind = self.hw_snap.nets.get(name).filter(|p| !p.model.is_empty()).map_or(kind, |p| p.model.as_str());
            v.push(Device { series: Series::Net(name.clone()), title: name.clone(), name: kind.into(), value: format!("↓ {}  ↑ {}", rate(*rx), rate(*tx)) });
        }
        if self.adapters.is_empty() {
            v.push(Device { series: Series::Net(String::new()), title: "Network".into(), name: "All adapters".into(), value: format!("↓ {}  ↑ {}", rate(self.net_rx), rate(self.net_tx)) });
        }
        for (i, g) in self.gpus.iter().enumerate() {
            let title = if self.gpus.len() > 1 { format!("GPU {}", i + 1) } else { "GPU".into() };
            let name = self.hw_snap.gpus.get(&g.name).map_or(g.name.clone(), |p| format!("{} · {}", g.name, p.kind));
            v.push(Device { series: Series::Gpu(i), title, name, value: g.utilization.map_or("No load reading".into(), |u| format!("{u:.0}%")) + &g.temp.map_or_else(String::new, |c| format!(" · {}", degrees(c))) });
        }
        v
    }

    fn io_of(&self, mount: &str) -> (f64, f64) {
        self.drive_io.iter().find(|d| d.0 == mount).map_or((0.0, 0.0), |d| (d.1, d.2))
    }

    /// The figures below a Performance graph: ours, then what Windows adds.
    pub fn facts(&self, s: &Series) -> Vec<(&'static str, String)> {
        let hw = &self.hw_snap;
        let more = match s {
            Series::Cpu => Some(&hw.cpu),
            Series::Mem => Some(&hw.memory),
            Series::Disk(mount) => hw.disks.get(mount).map(|p| &p.facts),
            Series::Net(name) => hw.nets.get(name).map(|p| &p.facts),
            Series::Gpu(i) => self.gpus.get(*i).and_then(|g| hw.gpus.get(&g.name)).map(|p| &p.facts),
        };
        let mut v = self.own_facts(s);
        if let Some(more) = more {
            // said better there
            v.retain(|f| !more.iter().any(|m| m.0 == f.0 || (m.0 == "Dedicated memory" && matches!(f.0, "Memory in use" | "Memory in all"))));
            v.extend(more.iter().cloned());
        }
        // second, beside the load; without a value it is offered as a button
        if *s == Series::Cpu {
            if let Some(c) = self.cpu_temp.map(degrees).or_else(|| self.can_ask_temperature().then(String::new)) {
                v.insert(1, ("Temperature", c));
            }
        }
        v
    }

    fn own_facts(&self, s: &Series) -> Vec<(&'static str, String)> {
        match s {
            Series::Cpu => [
                ("Utilization", format!("{:.1}%", self.cpu_total)),
                ("Logical processors", self.cores.len().to_string()),
                ("Processes", self.rows.len().to_string()),
                ("Busiest processor", format!("{:.0}%", self.cores.iter().copied().fold(0.0, f32::max))),
                ("Uptime", fmt_uptime(if crate::scan::demo::enabled() { 5 * 3600 + 12 * 60 } else { System::uptime() })),
            ]
            .into_iter()
            .collect(),
            Series::Mem => vec![
                ("In use", fmt_size(self.mem_used)),
                ("Available", fmt_size(self.mem_total.saturating_sub(self.mem_used))),
                ("Installed and usable", fmt_size(self.mem_total)),
                ("Swap in use", format!("{} of {}", fmt_size(self.sys.used_swap()), fmt_size(self.sys.total_swap()))),
            ],
            Series::Disk(mount) => {
                let (read, write) = self.io_of(mount);
                let mut v = vec![("Read speed", rate(read)), ("Write speed (orange)", rate(write))];
                if let Some(d) = self.drives.iter().find(|d| d.mount == *mount) {
                    v.extend([("Capacity", fmt_size(d.total)), ("Free", fmt_size(d.available)), ("Used", fmt_size(d.used())), ("File system", d.fs.clone()), ("Removable", if d.removable { "Yes" } else { "No" }.into())]);
                }
                v
            }
            Series::Net(name) => {
                let a = self.adapters.iter().find(|a| a.0 == *name);
                let (rx, tx) = a.map_or((self.net_rx, self.net_tx), |a| (a.1, a.2));
                let mut v = vec![("Receiving", rate(rx)), ("Sending (orange)", rate(tx))];
                if let Some((_, n)) = self.nets.iter().find(|n| n.0 == name && !crate::scan::demo::enabled()) {
                    let ip = n.ip_networks().iter().find(|i| i.addr.is_ipv4()).map_or("—".into(), |i| i.addr.to_string());
                    v.extend([("Received since start-up", fmt_size(n.total_received())), ("Sent since start-up", fmt_size(n.total_transmitted())), ("IPv4 address", ip), ("Hardware address", n.mac_address().to_string())]);
                }
                v
            }
            Series::Gpu(i) => {
                let Some(g) = self.gpus.get(*i) else { return Vec::new() };
                let mut v = vec![("Utilization", g.utilization.map_or("—".into(), |u| format!("{u:.1}%")))];
                v.extend(g.mem_used.map(|m| ("Memory in use", fmt_size(m))));
                v.extend(g.mem_total.map(|m| ("Memory in all", fmt_size(m))));
                v.extend(g.temp.map(|c| ("Temperature", degrees(c))));
                v
            }
        }
    }

    /// The drives the Disks tab lists, added up.
    fn read_drives(&mut self) {
        let drives = crate::disks::list();
        self.disk_total = drives.iter().map(|d| d.total).sum();
        self.disk_used = drives.iter().map(|d| d.used()).sum();
        self.drives = drives;
    }

    /// `MARKETING_DEMO`: an invented computer, nothing read from this one.
    fn demo_tick(&mut self) {
        const MB: u64 = 1_000_000;
        // name, processor %, memory in MB, minutes running, arguments
        const APPS: &[(&str, f32, u64, u64, &str)] = &[
            ("Aurora Render", 18.4, 4120, 47, "--scene demo-scene.blend --samples 256"),
            ("Pixel Forge", 9.7, 2310, 132, "holiday-poster.pxf"),
            ("Comet Browser", 6.2, 1480, 205, "--profile demo"),
            ("Comet Browser", 3.1, 742, 205, "--type=tab"),
            ("Nebula Code", 2.8, 965, 188, "hello-world"),
            ("rust-builder", 2.4, 612, 3, "build --release"),
            ("Tempo Music", 1.3, 388, 96, "--playlist focus"),
            ("Comet Browser", 0.9, 516, 61, "--type=tab"),
            ("Orbit Chat", 0.7, 431, 240, ""),
            ("Nimbus Sync", 0.5, 164, 312, "--watch"),
            ("demo-server", 0.4, 128, 74, "--port 3000"),
            ("Notes", 0.3, 141, 158, "todo.txt"),
            ("Lantern Mail", 0.2, 287, 240, ""),
            ("window-manager", 0.8, 118, 312, ""),
            ("audio-service", 0.2, 36, 312, ""),
            ("Paperplane", 0.1, 97, 22, ""),
            ("search-indexer", 0.1, 74, 312, ""),
            ("print-service", 0.0, 14, 312, ""),
            ("clock-widget", 0.0, 22, 312, ""),
            ("update-checker", 0.0, 19, 312, ""),
            ("Photo Viewer", 0.0, 203, 9, "sunset.jpg"),
            ("Terminal", 0.0, 58, 74, ""),
            ("backup-agent", 0.0, 44, 312, "--daily"),
            ("font-service", 0.0, 12, 312, ""),
            ("Calculator", 0.0, 31, 5, ""),
            ("network-helper", 0.0, 17, 312, ""),
        ];
        // a smooth, repeatable wobble around 0
        let wave = |k: f32, step: f32| ((step * 0.37 + k * 1.9).sin() + (step * 0.91 + k * 0.7).sin() * 0.6) / 1.6;
        let steps = if self.hist.is_empty() { 600 } else { 1 };
        for k in 0..steps {
            self.demo_step += 1;
            let s = self.demo_step as f32;
            self.cpu_total = 48.0 + 14.0 * wave(0.0, s);
            self.mem_used = (17_400 * MB as i64 + (500.0 * wave(1.0, s * 0.3)) as i64 * MB as i64) as u64;
            self.net_rx = (2.4 + 1.9 * wave(3.0, s) as f64) * MB as f64;
            self.net_tx = (0.42 + 0.3 * wave(4.0, s) as f64) * MB as f64;
            let gpu = 63.0 + 17.0 * wave(2.0, s);
            let built_in = 11.0 + 7.0 * wave(7.0, s);
            self.gpus = [("Demo Graphics", gpu, 6_800, 12_000), ("Demo Integrated Graphics", built_in, 900, 16_000)]
                .map(|(name, load, used, total)| crate::gpu::GpuDevice { name: name.into(), utilization: Some(load), mem_used: Some(used * MB), mem_total: Some(total * MB), temp: Some((30.0 + load * 0.5).round()) })
                .into();
            self.mem_total = 32_000 * MB;
            let ago = Duration::from_millis(self.interval_ms * (steps - 1 - k));
            self.record(self.at.checked_sub(ago).unwrap_or(self.at));
        }
        let s = self.demo_step as f32;
        self.cores = (0..8).map(|k| (self.cpu_total + 30.0 * wave(k as f32 + 5.0, s)).clamp(2.0, 100.0)).collect();
        self.read_drives();
        let (rx, tx) = (self.net_rx, self.net_tx);
        self.adapters = vec![("Ethernet".into(), rx * 0.8, tx * 0.8, true), ("Wi-Fi".into(), rx * 0.2, tx * 0.2, true), ("VPN".into(), rx * 0.3, tx * 0.3, false)];
        self.drive_io = self.drives.iter().enumerate().map(|(i, d)| (d.mount.clone(), (3.0 + 2.5 * wave(i as f32 + 11.0, s) as f64) * MB as f64 / (i + 1) as f64, (1.0 + 0.8 * wave(i as f32 + 14.0, s) as f64) * MB as f64 / (i + 1) as f64)).collect();
        self.rows = APPS
            .iter()
            .enumerate()
            .map(|(k, &(name, cpu, ram, minutes, args))| {
                let exe = format!("C:\\Demo\\{name}\\{name}.exe");
                Row {
                    pid: 1200 + k as u32 * 268,
                    name: name.into(),
                    status: "Running".into(),
                    cpu: cpu * (1.0 + 0.15 * wave(k as f32, s)),
                    ram: ram * MB,
                    virt: ram * MB * 13 / 10,
                    disk: if k < 12 { (cpu * 0.6 * (1.0 + wave(k as f32 + 9.0, s))) as f64 * MB as f64 } else { 0.0 },
                    run: minutes * 60 + self.demo_step * self.interval_ms / 1000,
                    cmd: format!("\"{exe}\" {args}"),
                    exe: Some(exe.into()),
                    ppid: Some(4),
                    start: 1,
                }
            })
            .collect();
    }

    /// Services and system processes can't be opened without administrator
    /// rights, and come back empty: Windows' own list has their figures.
    #[cfg(windows)]
    fn fill_protected(&mut self) {
        let new = nt_processes();
        let (at, old) = std::mem::replace(&mut self.nt, (Instant::now(), new));
        // processor time available since, in 100 ns, over all cores
        let span = at.elapsed().as_nanos() as f64 / 100.0 * self.cores.len().max(1) as f64;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        for r in self.rows.iter_mut().filter(|r| r.start == 0 && r.pid != 0) {
            let Some(p) = self.nt.1.get(&r.pid).filter(|p| p.start != 0) else { continue };
            r.start = p.start;
            r.run = now.saturating_sub(p.start);
            r.ram = p.ram;
            r.virt = p.private;
            let Some(o) = old.get(&r.pid).filter(|o| o.start == p.start) else { continue };
            r.cpu = ((p.cpu - o.cpu) as f64 / span * 100.0).clamp(0.0, 100.0) as f32;
            r.disk = p.io.saturating_sub(o.io) as f64 / at.elapsed().as_secs_f64().max(0.001);
        }
    }

    fn order(&self, a: &Row, b: &Row) -> std::cmp::Ordering {
        let o = match self.sort {
            SortBy::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            SortBy::Pid => a.pid.cmp(&b.pid),
            SortBy::Status => a.status.cmp(&b.status),
            SortBy::Cpu => a.cpu.total_cmp(&b.cpu),
            SortBy::Ram => a.ram.cmp(&b.ram),
            SortBy::Virt => a.virt.cmp(&b.virt),
            SortBy::Disk => a.disk.total_cmp(&b.disk),
            SortBy::Run => a.run.cmp(&b.run),
        };
        if self.desc { o.reverse() } else { o }
    }

    /// The table's lines, and how many processes they stand for.
    fn lines(&self) -> (Vec<Line>, usize) {
        let q = self.search.trim().to_lowercase();
        let mut v: Vec<&Row> = self
            .rows
            .iter()
            .filter(|r| self.status.as_ref().is_none_or(|s| &r.status == s))
            .filter(|r| q.is_empty() || r.name.to_lowercase().contains(&q) || r.pid.to_string() == q)
            .collect();
        let total = v.len();
        v.sort_by(|a, b| self.order(a, b));
        let mut apps: std::collections::HashMap<String, Vec<&Row>> = Default::default();
        for r in v {
            // not grouped: each process is its own "app"
            apps.entry(if self.grouped { r.app() } else { r.pid.to_string() }).or_default().push(r);
        }
        let mut heads: Vec<(Row, String, Vec<&Row>)> = apps
            .into_iter()
            .map(|(key, rows)| {
                // the oldest process speaks for the app
                let mut sum = (*rows.iter().min_by_key(|r| (r.start, r.pid)).unwrap()).clone();
                sum.cpu = rows.iter().map(|r| r.cpu).sum();
                sum.ram = rows.iter().map(|r| r.ram).sum();
                sum.virt = rows.iter().map(|r| r.virt).sum();
                sum.disk = rows.iter().map(|r| r.disk).sum();
                if let Some(r) = rows.iter().find(|r| r.status == "Running") {
                    sum.status = r.status.clone();
                }
                (sum, key, rows)
            })
            .collect();
        // equal ones by pid, so they don't jump about
        heads.sort_by(|a, b| self.order(&a.0, &b.0).then(a.0.pid.cmp(&b.0.pid)));
        // pinned processes always float to the top, then the apps being looked
        // into, so they don't move away as the readings change
        let mut heads: Vec<_> = heads.into_iter().enumerate().collect();
        heads.sort_by_key(|(_, h)| {
            if h.2.iter().any(|r| self.pinned.contains(&r.pid)) {
                0
            } else if h.2.len() > 1 && self.open.contains(&h.1) {
                1
            } else {
                2
            }
        });
        let mut out = Vec::new();
        for (at, (rank, (row, key, rows))) in heads.into_iter().enumerate() {
            if rows.len() == 1 {
                out.push(Line { row, kind: Kind::One, held: None });
                continue;
            }
            let open = self.open.contains(&key);
            let pinned = rows.iter().any(|r| self.pinned.contains(&r.pid));
            let held = (open && !pinned && at < rank).then_some(rank + 1);
            out.push(Line { row, kind: Kind::Head(rows.len(), open), held });
            if open {
                out.extend(rows.into_iter().map(|r| Line { row: r.clone(), kind: Kind::Child, held: None }));
            }
        }
        (out, total)
    }

    /// The processes `end` is about, in the order to end them: Vantage itself last.
    fn targets(&self, end: &End) -> Vec<&Row> {
        let mut v: Vec<&Row> = match end {
            End::One(pid, start) => self.rows.iter().filter(|r| (r.pid, r.start) == (*pid, *start)).collect(),
            End::App(key) => self.rows.iter().filter(|r| r.app() == *key).collect(),
            End::Tree(pid, start) => {
                let mut v: Vec<&Row> = self.rows.iter().filter(|r| (r.pid, r.start) == (*pid, *start)).collect();
                let mut i = 0;
                while i < v.len() {
                    let p = v[i];
                    // a "child" older than its parent belonged to an earlier process with that pid
                    let kids = self.rows.iter().filter(|r| r.ppid == Some(p.pid) && r.start >= p.start && !r.core());
                    let kids: Vec<&Row> = kids.filter(|r| v.iter().all(|x| x.pid != r.pid)).collect();
                    v.extend(kids);
                    i += 1;
                }
                v
            }
        };
        if !matches!(end, End::One(..)) && v.first().is_none_or(|r| r.core()) {
            return Vec::new();
        }
        v.sort_by_key(|r| r.pid == std::process::id());
        v
    }

    /// Is this still the process we listed? The row may be old (paused) and the pid someone else's by now.
    fn same(&mut self, pid: u32, start: u64) -> Option<&sysinfo::Process> {
        let id = sysinfo::Pid::from_u32(pid);
        self.sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[id]), true, ProcessRefreshKind::nothing().without_tasks());
        self.sys.process(id).filter(|p| p.start_time() == start)
    }

    fn end(&mut self, end: &End) {
        self.confirm = None;
        if crate::scan::demo::enabled() {
            return; // the pids are invented: they may be real processes here
        }
        let list: Vec<(u32, u64)> = self.targets(end).iter().map(|r| (r.pid, r.start)).collect();
        let many = list.len();
        let mut failed = Vec::new();
        for (pid, start) in list {
            if self.same(pid, start).is_some_and(|p| p.kill()) {
                self.rows.retain(|r| r.pid != pid);
            } else {
                failed.push((pid, start));
            }
        }
        // of several, some leave by themselves once the others are gone
        if many > 1 {
            failed.retain(|(pid, start)| self.same(*pid, *start).is_some());
        }
        self.error = match (failed.len(), many) {
            (0, 1..) => None,
            (_, 0 | 1) => Some("Could not end the process (access denied or already gone)".into()),
            (n, _) => Some(format!("Could not end {n} of {many} processes (access denied)")),
        };
        self.at = Instant::now() - Duration::from_secs(10);
    }

    fn set_priority(&mut self, pid: u32, start: u64, level: usize) {
        if crate::scan::demo::enabled() {
            return;
        }
        let ok = self.same(pid, start).is_some() && crate::priority::set(pid, level);
        self.error = (!ok).then(|| format!("Could not change the priority of process {pid} (access denied or already gone)"));
    }

    /// "2m · 0–100%": what the history graphs cover at the current speed.
    /// ponytail: older samples keep their old spacing right after a speed change
    fn hist_label(&self, scale: &str) -> String {
        let secs = self.hist.len().min(HIST) as u64 * self.interval_ms / 1000; // the line is stretched to fit these
        let span = if secs % 60 == 0 { format!("{}m", secs / 60) } else { format!("{}m {}s", secs / 60, secs % 60) };
        format!("{span} · {scale}")
    }

}

pub fn pill(ui: &mut Ui, rect: Rect, id: Id, label: &str, t: &Theme, active: bool) -> egui::Response {
    let resp = ui.interact(rect, id, Sense::click());
    let fill = if active { with_alpha(t.accent, 0.25) } else if resp.hovered() { t.surface_hi } else { t.surface };
    let stroke = if active { t.accent } else { t.stroke };
    ui.painter().rect_filled(rect, cr(7.0), fill);
    ui.painter().rect_stroke(rect, cr(7.0), Stroke::new(1.0, stroke), StrokeKind::Inside);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, label, font(12.5), t.text);
    resp
}

fn load_color(pct: f32, t: &Theme) -> Color32 {
    if pct >= 80.0 { t.danger } else if pct >= 50.0 { t.warn } else { t.accent }
}

fn bar(ui: &Ui, rect: Rect, frac: f32, color: Color32, t: &Theme) {
    let p = ui.painter();
    p.rect_filled(rect, cr(rect.height() / 2.0), t.surface_hi);
    let fill = Rect::from_min_size(rect.min, Vec2::new((rect.width() * frac.clamp(0.0, 1.0)).max(if frac > 0.0 { rect.height() } else { 0.0 }), rect.height()));
    p.rect_filled(fill, cr(rect.height() / 2.0), color);
}

fn card_head(ui: &Ui, r: Rect, title: &str, icon: super::lucide::Lu, tint: Color32, badge: Option<&str>, t: &Theme) {
    let p = ui.painter();
    p.rect_filled(r, cr(12.0), t.surface);
    p.rect_stroke(r, cr(12.0), Stroke::new(1.0, t.stroke), StrokeKind::Inside);
    let ib = Rect::from_min_size(Pos2::new(r.left() + 14.0, r.top() + 14.0), Vec2::splat(28.0));
    p.rect_filled(ib, cr(7.0), with_alpha(tint, 0.18));
    super::lucide::draw(p, icon, ib.shrink(6.0), tint);
    let tr = p.text(Pos2::new(ib.right() + 10.0, ib.center().y), Align2::LEFT_CENTER, title, bold(14.0), t.text);
    if let Some(b) = badge {
        let w = p.layout_no_wrap(b.to_string(), font(11.0), t.text).size().x + 14.0;
        let br = Rect::from_center_size(Pos2::new(r.right() - 14.0 - w / 2.0, ib.center().y), Vec2::new(w, 20.0));
        if br.left() < tr.right() + 4.0 {
            return; // narrow window: the title matters more
        }
        p.rect_filled(br, cr(10.0), t.surface_hi);
        p.text(br.center(), Align2::CENTER_CENTER, b, font(11.0), t.text_dim);
    }
}

/// Large figure with a smaller unit after it ("84.5" + "%").
fn big(ui: &Ui, pos: Pos2, value: &str, unit: &str, size: f32, t: &Theme) {
    let rr = ui.painter().text(pos, Align2::LEFT_TOP, value, bold(size), t.text);
    if !unit.is_empty() {
        ui.painter().text(Pos2::new(rr.right() + 4.0, rr.bottom() - 3.0), Align2::LEFT_BOTTOM, unit, font(size * 0.55), t.text_dim);
    }
}

fn row(ui: &Ui, r: Rect, y: f32, k: &str, v: &str, vcol: Color32, t: &Theme) {
    let vr = ui.painter().text(Pos2::new(r.right() - 14.0, y), Align2::RIGHT_CENTER, v, font(12.5), vcol);
    let x = r.left() + 14.0;
    let k = widgets::truncate(ui.painter(), k, &font(12.5), vr.left() - x - 4.0);
    ui.painter().text(Pos2::new(x, y), Align2::LEFT_CENTER, k, font(12.5), t.text_dim);
}

/// Search the web for a program's name.
fn search_url(name: &str) -> String {
    let q: String = name.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    format!("https://duckduckgo.com/?q={q}")
}

/// Area chart of the last samples; "Collecting history…" until there are enough.
fn spark(ui: &Ui, r: Rect, top: f32, data: &[f32], max: f32, color: Color32, label: &str, t: &Theme) {
    let p = ui.painter();
    let chart = Rect::from_min_max(Pos2::new(r.left() + 14.0, top), Pos2::new(r.right() - 14.0, r.bottom() - 30.0));
    if data.len() < 5 {
        ui.painter().text(Pos2::new(r.left() + 14.0, r.bottom() - 14.0), Align2::LEFT_CENTER, "Collecting history…", font(11.0), t.text_faint);
    } else {
        p.text(Pos2::new(r.left() + 14.0, r.bottom() - 14.0), Align2::LEFT_CENTER, label, font(11.0), t.text_faint);
    }
    area(ui, chart, data, max, color);
}

/// The filled line itself, from the left edge to the newest reading just short of the right one.
fn area(ui: &Ui, chart: Rect, data: &[f32], max: f32, color: Color32) {
    let p = ui.painter();
    let plot = super::performance::plot(chart);
    let step = plot.width() / data.len().saturating_sub(1).max(1) as f32;
    let pt = |i: usize, v: f32| Pos2::new(plot.left() + i as f32 * step, chart.bottom() - (v / max).clamp(0.0, 1.0) * chart.height());
    if data.len() < 5 {
        for (i, v) in data.iter().enumerate() {
            p.circle_filled(pt(i, *v), 1.8, color);
        }
        return;
    }
    let pts: Vec<Pos2> = data.iter().enumerate().map(|(i, v)| pt(i, *v)).collect();
    for w in pts.windows(2) {
        let (a, b) = (w[0], w[1]);
        p.add(Shape::convex_polygon(vec![a, b, Pos2::new(b.x, chart.bottom()), Pos2::new(a.x, chart.bottom())], with_alpha(color, 0.16), Stroke::NONE));
    }
    p.add(Shape::line(pts, Stroke::new(1.6, color)));
}

fn loopback(name: &str) -> bool {
    name == "lo" || name == "lo0" || name.starts_with("Loopback")
}

/// What goes over a VPN or a virtual switch also goes over a real adapter, so only those are added up.
fn total(adapters: &[(String, f64, f64, bool)]) -> (f64, f64) {
    let real = adapters.iter().any(|a| a.3);
    adapters.iter().filter(|a| a.3 || !real).fold((0.0, 0.0), |s, a| (s.0 + a.1, s.1 + a.2))
}

#[cfg(windows)]
fn physical_adapters<'a>(_: impl Iterator<Item = &'a str>) -> std::collections::HashSet<String> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2};
    let mut out = std::collections::HashSet::new();
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    // SAFETY: Windows allocates the table, it is read within its count, and freed once.
    unsafe {
        if GetIfTable2(&mut table) != 0 {
            return out;
        }
        for row in std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize) {
            if row.InterfaceAndOperStatusFlags._bitfield & 1 != 0 {
                let len = row.Alias.iter().position(|c| *c == 0).unwrap_or(row.Alias.len());
                out.insert(String::from_utf16_lossy(&row.Alias[..len]));
            }
        }
        FreeMibTable(table.cast());
    }
    out
}

#[cfg(not(windows))]
fn physical_adapters<'a>(names: impl Iterator<Item = &'a str>) -> std::collections::HashSet<String> {
    names.filter(|n| if cfg!(target_os = "macos") { n.starts_with("en") } else { std::path::Path::new("/sys/class/net").join(n).join("device").exists() }).map(str::to_string).collect()
}

fn rate(bytes: f64) -> String {
    format!("{}/s", fmt_size(bytes as u64))
}

impl App {
    /// Wide invisible resize zones around the undecorated window (the OS border is only ~1px).
    pub fn resize_ui(&mut self, ui: &Ui, screen: Rect) {
        use egui::{CursorIcon as C, ResizeDirection as D};
        if cfg!(target_os = "macos") {
            return;
        }
        let ctx = ui.ctx();
        if ctx.input(|i| i.viewport().maximized.unwrap_or(false) || i.viewport().fullscreen.unwrap_or(false)) {
            return;
        }
        let Some(p) = ctx.input(|i| i.pointer.hover_pos()) else { return };
        let (edge, corner) = (8.0, 18.0);
        let (l, r) = (p.x - screen.left() < edge, screen.right() - p.x < edge);
        let (t, b) = (p.y - screen.top() < edge, screen.bottom() - p.y < edge);
        // corners get a larger square than the straight edges
        let cl = p.x - screen.left() < corner;
        let cr_ = screen.right() - p.x < corner;
        let ct = p.y - screen.top() < corner;
        let cb = screen.bottom() - p.y < corner;
        // keep the caption buttons (top right) clickable
        if ct && p.x > screen.right() - CAPTION_W - 4.0 && p.y < screen.top() + 34.0 {
            return;
        }
        let hit = match (cl && ct, cr_ && ct, cl && cb, cr_ && cb) {
            (true, ..) => Some((D::NorthWest, C::ResizeNorthWest)),
            (_, true, ..) => Some((D::NorthEast, C::ResizeNorthEast)),
            (_, _, true, _) => Some((D::SouthWest, C::ResizeSouthWest)),
            (_, _, _, true) => Some((D::SouthEast, C::ResizeSouthEast)),
            _ if l => Some((D::West, C::ResizeWest)),
            _ if r => Some((D::East, C::ResizeEast)),
            _ if t => Some((D::North, C::ResizeNorth)),
            _ if b => Some((D::South, C::ResizeSouth)),
            _ => None,
        };
        if let Some((dir, cursor)) = hit {
            ctx.set_cursor_icon(cursor);
            if ctx.input(|i| i.pointer.primary_pressed()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
            }
        }
    }

    /// Min / maximise / close buttons in the theme colours (replaces the native frame).
    pub fn caption_ui(&mut self, ui: &mut Ui, screen: Rect) {
        if cfg!(target_os = "macos") {
            return;
        }
        let t = self.theme.clone();
        let maximized = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
        // as high as the bar they sit on, so they line up with its icons
        let h = if matches!(self.screen, Screen::Processes | Screen::Performance | Screen::Home | Screen::Startup | Screen::Organize) { HEADER_H } else { self.chrome.0 * 2.0 };
        for i in 0..3 {
            let rect = Rect::from_min_size(Pos2::new(screen.right() - 46.0 * (3 - i) as f32, screen.top()), Vec2::new(46.0, h));
            let resp = ui.interact(rect, Id::new("caption").with(i), Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(rect, 0.0, if i == 2 { t.danger } else { t.surface_hi });
            }
            let c = rect.center();
            let ink = if i == 2 && resp.hovered() { super::theme::ink_on(t.danger) } else { t.text_dim };
            let st = Stroke::new(1.3, ink);
            match i {
                0 => {
                    ui.painter().line_segment([c - Vec2::new(5.0, 0.0), c + Vec2::new(5.0, 0.0)], st);
                }
                1 if maximized => {
                    ui.painter().rect_stroke(Rect::from_center_size(c + Vec2::new(1.5, -1.5), Vec2::splat(7.0)), 0.0, st, StrokeKind::Middle);
                    ui.painter().rect_stroke(Rect::from_center_size(c + Vec2::new(-1.5, 1.5), Vec2::splat(7.0)), 0.0, st, StrokeKind::Middle);
                }
                1 => {
                    ui.painter().rect_stroke(Rect::from_center_size(c, Vec2::splat(10.0)), 0.0, st, StrokeKind::Middle);
                }
                _ => {
                    ui.painter().line_segment([c - Vec2::splat(5.0), c + Vec2::splat(5.0)], st);
                    ui.painter().line_segment([c + Vec2::new(-5.0, 5.0), c + Vec2::new(5.0, -5.0)], st);
                }
            }
            if resp.clicked() {
                let cmd = match i {
                    0 => egui::ViewportCommand::Minimized(true),
                    1 => egui::ViewportCommand::Maximized(!maximized),
                    _ => egui::ViewportCommand::Close,
                };
                ui.ctx().send_viewport_cmd(cmd);
            }
        }
    }

    /// Top bar shared by both tabs: logo, name and the tab switcher, so the tabs never move.
    pub fn header_bar(&mut self, ui: &mut Ui, screen: Rect) -> Rect {
        let t = self.theme.clone();
        let header = Rect::from_min_size(screen.min, Vec2::new(screen.width(), HEADER_H));
        // own id: the Disks screen registers its own "window-drag" area at the same position
        let drag = ui.interact(header, Id::new("hdr-drag"), Sense::click_and_drag());
        if drag.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if drag.double_clicked() {
            let max = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
        }
        ui.painter().rect_filled(header, 0.0, t.surface);
        ui.painter().line_segment([header.left_bottom(), header.right_bottom()], Stroke::new(1.0, t.stroke));
        let logo = widgets::logo(ui.ctx(), t.dark);
        let logo_r = Rect::from_center_size(Pos2::new(header.left() + PAD + 11.0, header.center().y), Vec2::splat(22.0));
        ui.painter().image(logo.id(), logo_r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        ui.painter().text(Pos2::new(logo_r.right() + 8.0, header.center().y), Align2::LEFT_CENTER, "Vantage", bold(15.0), t.text);
        self.tabs_ui(ui, screen, header.top() + (HEADER_H - 28.0) / 2.0);
        header
    }

    fn tabs_right(&self, screen: Rect) -> f32 {
        let n = if cfg!(windows) { 5.0 } else { 4.0 };
        let w = TAB_W * n + 6.0 * (n - 1.0);
        // centred, but in a narrow window moved left, clear of the buttons on the right
        (screen.center().x + w / 2.0).min(screen.right() - CAPTION_W - 130.0)
    }

    /// Processes | Startup | Disks switcher, centred at `y`.
    pub fn tabs_ui(&mut self, ui: &mut Ui, screen: Rect, y: f32) {
        let t = self.theme.clone();
        let tabs = [("Processes", Screen::Processes), ("Performance", Screen::Performance), ("Startup", Screen::Startup), ("Disks", Screen::Home), ("Organize", Screen::Organize)];
        // only Windows keeps a list of startup apps we can change
        let tabs: Vec<_> = tabs.into_iter().filter(|t| cfg!(windows) || t.1 != Screen::Startup).collect();
        let (w, h, gap) = (TAB_W, 28.0, 6.0);
        let x0 = self.tabs_right(screen) - (w + gap) * tabs.len() as f32 + gap;
        for (i, (label, target)) in tabs.iter().enumerate() {
            let rect = Rect::from_min_size(Pos2::new(x0 + i as f32 * (w + gap), y), Vec2::new(w, h));
            let active = self.screen == *target;
            let resp = ui.interact(rect, Id::new("tab").with(i), Sense::click());
            let fill = if active { t.accent } else if resp.hovered() { t.surface_hi } else { t.surface };
            let ink = if active { t.bg_top } else { t.text };
            ui.painter().rect_filled(rect, h / 2.0, fill);
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, *label, bold(13.0), ink);
            if resp.clicked() {
                self.screen = *target;
            }
        }
    }

    /// The right-click menu of a process or app. Returns its frame, and whether to close it.
    fn proc_menu(&mut self, ui: &mut Ui, screen: Rect, t: &Theme, shadow: &dyn Fn(&Ui, Rect)) -> (Rect, bool) {
        #[derive(Clone, Copy, PartialEq)]
        enum Do {
            Details,
            Open,
            Reveal,
            Search,
            Priorities,
            Priority(usize),
            End,
            Tree,
        }
        let Some((pos, end, level)) = self.procs.ctx.clone() else { return (Rect::NOTHING, true) };
        let targets = self.procs.targets(&end);
        let app = matches!(end, End::App(_));
        // an app of Windows itself has no targets, but its other entries still work
        let first = targets.first().copied().or_else(|| self.procs.rows.iter().find(|r| app && End::App(r.app()) == end));
        let Some(first) = first.cloned() else { return (Rect::NOTHING, true) };
        let n = targets.len();
        let tree = End::Tree(first.pid, first.start);
        let below = if app { 0 } else { self.procs.targets(&tree).len().saturating_sub(1) };
        let armed = |e: &End| self.procs.confirm.as_ref().is_some_and(|c| c.0 == *e);
        let mut items: Vec<(Do, String, Option<Lu>, bool)> = Vec::new();
        if self.procs.menu == 6 {
            for (i, name) in crate::priority::LEVELS.iter().enumerate() {
                items.push((Do::Priority(i), name.to_string(), (level == Some(i)).then_some(Lu::Check), false));
            }
        } else {
            if app {
                let open = matches!(&end, End::App(k) if self.procs.open.contains(k));
                items.push((Do::Open, if open { "Hide processes" } else { "Show processes" }.into(), Some(Lu::ListTree), false));
            } else {
                items.push((Do::Details, "Details".into(), Some(Lu::Info), false));
            }
            if first.exe.is_some() {
                items.push((Do::Reveal, "Open file location".into(), Some(Lu::Folder), false));
            }
            items.push((Do::Search, "Search online".into(), Some(Lu::Search), false));
            if !app {
                items.push((Do::Priorities, "Priority…".into(), Some(Lu::Gauge), false));
            }
            if n > 0 {
                let what = if app { format!("End all {n} processes") } else { "End process".into() };
                items.push((Do::End, if armed(&end) { "Click again to end".into() } else { what }, Some(Lu::X), true));
            }
            if below > 0 {
                let what = format!("End with {below} it started");
                items.push((Do::Tree, if armed(&tree) { format!("Click again to end {}", below + 1) } else { what }, Some(Lu::X), true));
            }
        }
        let size = Vec2::new(228.0, items.len() as f32 * 32.0 + 8.0);
        let at = Pos2::new(pos.x.min(screen.right() - size.x - 8.0), pos.y.min(screen.bottom() - size.y - 8.0));
        let rect = Rect::from_min_size(at, size);
        shadow(ui, rect);
        let mut act = None;
        for (i, (what, label, icon, danger)) in items.iter().enumerate() {
            let r = Rect::from_min_size(Pos2::new(rect.left() + 4.0, rect.top() + 4.0 + i as f32 * 32.0), Vec2::new(size.x - 8.0, 32.0));
            let resp = ui.interact(r, Id::new("proc-menu").with((self.procs.menu, i)), Sense::click());
            let hot = (*what == Do::End && armed(&end)) || (*what == Do::Tree && armed(&tree));
            if hot || resp.hovered() {
                ui.painter().rect_filled(r, cr(6.0), if hot { t.danger } else { t.surface_hi });
            }
            let ink = if hot { super::theme::ink_on(t.danger) } else if *danger { t.danger } else { t.text };
            if let Some(icon) = icon {
                super::lucide::draw(ui.painter(), *icon, Rect::from_center_size(Pos2::new(r.left() + 18.0, r.center().y), Vec2::splat(15.0)), if *danger { ink } else { t.text_dim });
            }
            ui.painter().text(Pos2::new(r.left() + 36.0, r.center().y), Align2::LEFT_CENTER, label, font(13.5), ink);
            if resp.clicked() {
                act = Some(*what);
            }
        }
        // the first click on an "end" entry only arms it
        let finish = |p: &mut Procs, e: End| {
            if p.confirm.as_ref().is_some_and(|c| c.0 == e) {
                p.end(&e);
                return true;
            }
            p.confirm = Some((e, Instant::now()));
            p.error = None;
            false
        };
        let close = match act {
            None => false,
            Some(Do::Priorities) => {
                self.procs.menu = 6;
                false
            }
            Some(Do::End) => finish(&mut self.procs, end),
            Some(Do::Tree) => finish(&mut self.procs, tree),
            Some(Do::Priority(i)) => {
                self.procs.set_priority(first.pid, first.start, i);
                true
            }
            Some(Do::Details) => {
                self.procs.details = Some(first.pid);
                true
            }
            Some(Do::Open) => {
                if let End::App(k) = end {
                    if !self.procs.open.remove(&k) {
                        self.procs.open.insert(k);
                    }
                }
                true
            }
            // in the demo, the program doesn't exist
            Some(Do::Reveal | Do::Search) if crate::scan::demo::enabled() => true,
            Some(Do::Reveal) => {
                super::app::os_open(&first.exe.unwrap_or_default().to_string_lossy(), true);
                true
            }
            Some(Do::Search) => {
                super::app::os_open(&search_url(&first.name), false);
                true
            }
        };
        (rect, close)
    }

    pub fn procs_ui(&mut self, ui: &mut Ui, screen: Rect) {
        self.procs.grouped = self.settings.group_apps;
        let t = self.theme.clone();

        // ---- header bar (shared with the Disks tab)
        let header = self.header_bar(ui, screen);
        // header controls, as in NeoHtop: [Live] [pause] | [theme] [more]; 32px ghost icon buttons
        let cy = header.center().y;
        let mut x = header.right() - CAPTION_W - 12.0;
        let icon_btn = |ui: &mut Ui, id: &str, active: bool, x: &mut f32| -> (Rect, bool) {
            let r = Rect::from_center_size(Pos2::new(*x - 16.0, cy), Vec2::splat(32.0));
            *x -= 36.0;
            let resp = ui.interact(r, Id::new(id), Sense::click());
            if active || resp.hovered() {
                ui.painter().rect_filled(r, cr(8.0), t.surface_hi);
            }
            (r, resp.clicked())
        };
        let ink = Stroke::new(1.6, t.text);
        let (more_r, more_c) = icon_btn(ui, "hdr-more", self.procs.menu == 2, &mut x);
        for dx in [-5.3, 0.0, 5.3] {
            ui.painter().circle_filled(more_r.center() + Vec2::new(dx, 0.0), 1.4, t.text);
        }
        let (theme_r, theme_c) = icon_btn(ui, "hdr-theme", self.procs.menu == 1, &mut x);
        ui.painter().circle_stroke(theme_r.center(), 6.7, ink);
        for (dx, dy) in [(1.0, -3.7), (3.7, -1.0), (-2.3, -3.0), (-3.7, 0.3)] {
            ui.painter().circle_filled(theme_r.center() + Vec2::new(dx, dy), 1.0, t.text);
        }
        x -= 9.0;
        ui.painter().line_segment([Pos2::new(x + 4.0, cy - 8.0), Pos2::new(x + 4.0, cy + 8.0)], Stroke::new(1.0, t.stroke));
        let (pause_r, pause_c) = icon_btn(ui, "hdr-pause", self.procs.paused, &mut x);
        let pc = pause_r.center();
        if self.procs.paused {
            ui.painter().add(Shape::closed_line(vec![pc + Vec2::new(-3.5, -5.5), pc + Vec2::new(-3.5, 5.5), pc + Vec2::new(5.0, 0.0)], ink));
        } else {
            for dx in [-4.0, 4.0] {
                ui.painter().rect_stroke(Rect::from_center_size(pc + Vec2::new(dx, 0.0), Vec2::new(2.8, 10.0)), 1.0, ink, StrokeKind::Middle);
            }
        }
        if pause_c {
            self.procs.paused = !self.procs.paused;
        }
        if theme_c {
            self.procs.menu = if self.procs.menu == 1 { 0 } else { 1 };
            self.procs.theme_q.clear();
        }
        if more_c {
            self.procs.menu = if self.procs.menu == 2 { 0 } else { 2 };
        }
        let secs = self.procs.interval_ms as f32 / 1000.0;
        let live = if self.procs.paused { "Paused".to_string() } else { format!("Live · {secs}s") };
        let lw = ui.painter().layout_no_wrap(live.clone(), font(12.0), t.text_dim).size().x;
        // narrow window: only the dot, or it would run into the tabs
        let (live, lw) = if x - lw - 24.0 < self.tabs_right(screen) { (String::new(), 0.0) } else { (live, lw) };
        let live_r = Rect::from_min_max(Pos2::new(x - lw - 24.0, cy - 14.0), Pos2::new(x - 4.0, cy + 14.0));
        if ui.interact(live_r, Id::new("hdr-live"), Sense::click()).clicked() {
            // click the pill to cycle the refresh interval
            self.procs.interval_ms = match self.procs.interval_ms { 1000 => 1500, 1500 => 3000, _ => 1000 };
        }
        ui.painter().circle_filled(Pos2::new(live_r.left() + 8.0, cy), 3.0, if self.procs.paused { t.text_faint } else { t.ok });
        ui.painter().text(Pos2::new(live_r.left() + 18.0, cy), Align2::LEFT_CENTER, live, font(12.0), t.text_dim);
        let menu_anchor = if self.procs.menu == 1 { theme_r } else { more_r };

        // ---- toolbar
        let tb_y = header.bottom() + (TOOLBAR_H - 32.0) / 2.0;
        let search = Rect::from_min_size(Pos2::new(screen.left() + PAD, tb_y), Vec2::new((screen.width() - 732.0).clamp(128.0, 260.0), 32.0));
        widgets::text_input(ui, search, Id::new("proc-search"), &mut self.procs.search, "Search processes", &t);
        if self.procs.search != self.procs.last_search {
            self.procs.last_search = self.procs.search.clone();
            self.procs.page = 0;
        }
        let mut statuses: Vec<String> = self.procs.rows.iter().map(|r| r.status.clone()).collect();
        statuses.sort();
        statuses.dedup();
        let status_label = self.procs.status.clone().unwrap_or_else(|| "All Statuses".into());
        let sp = Rect::from_min_size(Pos2::new(search.right() + 10.0, tb_y), Vec2::new(130.0, 32.0));
        if pill(ui, sp, Id::new("status-pill"), &status_label, &t, self.procs.menu == 4).clicked() {
            self.procs.menu = if self.procs.menu == 4 { 0 } else { 4 };
        }
        let pp = Rect::from_min_size(Pos2::new(sp.right() + 10.0, tb_y), Vec2::new(130.0, 32.0));
        if pill(ui, pp, Id::new("per-page"), &format!("{} per page", self.procs.per_page), &t, self.procs.menu == 3).clicked() {
            self.procs.menu = if self.procs.menu == 3 { 0 } else { 3 };
        }
        for r in [sp, pp] {
            widgets::draw_icon(ui.painter(), Icon::Expand, Rect::from_center_size(Pos2::new(r.right() - 14.0, r.center().y), Vec2::splat(12.0)), t.text_dim);
        }

        let gb = Rect::from_min_size(Pos2::new(pp.right() + 10.0, tb_y), Vec2::splat(32.0));
        let grouped = self.settings.group_apps;
        if pill(ui, gb, Id::new("group-apps"), "", &t, grouped).on_hover_text(if grouped { "Show every process" } else { "Group by app" }).clicked() {
            self.settings.group_apps = !grouped;
            self.settings.save();
            self.procs.page = 0;
        }
        super::lucide::draw(ui.painter(), Lu::ListTree, gb.shrink(8.0), if grouped { t.accent } else { t.text_dim });

        // ---- layout of table + cards
        let cards_top = screen.bottom() - CARDS_H - PAD;
        let table_top = header.bottom() + TOOLBAR_H;
        let head_y = table_top;
        let rows_y = head_y + ROW_H;
        let page_size = self.procs.per_page;
        let (lines, total) = self.procs.lines();
        let pages = lines.len().div_ceil(page_size).max(1);
        let page = self.procs.page.min(pages - 1);
        let page_rows: Vec<Line> = lines.into_iter().skip(page * page_size).take(page_size).collect();
        self.procs.page = page;

        // pagination (right side of toolbar)
        let mut x = screen.right() - PAD;
        let nav = |ui: &mut Ui, label: &str, enabled: bool, id: &str, x: &mut f32| -> bool {
            let r = Rect::from_min_size(Pos2::new(*x - 34.0, tb_y), Vec2::new(34.0, 32.0));
            *x -= 40.0;
            enabled && pill(ui, r, Id::new(id), label, &t, false).clicked() || {
                if !enabled {
                    ui.painter().rect_filled(r, cr(7.0), with_alpha(t.surface, 0.5));
                    ui.painter().text(r.center(), Align2::CENTER_CENTER, label, font(12.5), t.text_faint);
                }
                false
            }
        };
        let p = self.procs.page;
        if nav(ui, "»»", p + 1 < pages, "pg-last", &mut x) {
            self.procs.page = pages - 1;
        }
        if nav(ui, "»", p + 1 < pages, "pg-next", &mut x) {
            self.procs.page += 1;
        }
        let label = format!("Page {} of {}  ({} {})", p + 1, pages, total, if total == 1 { "process" } else { "processes" });
        ui.painter().text(Pos2::new(x - 4.0, tb_y + 16.0), Align2::RIGHT_CENTER, &label, font(12.5), t.text_dim);
        x -= ui.painter().layout_no_wrap(label, font(12.5), t.text).size().x + 12.0;
        if nav(ui, "«", p > 0, "pg-prev", &mut x) {
            self.procs.page -= 1;
        }
        if nav(ui, "««", p > 0, "pg-first", &mut x) {
            self.procs.page = 0;
        }

        // ---- table header
        let inner_w = screen.width() - PAD * 2.0;
        let sum: f32 = COLS.iter().sum();
        let col_x: Vec<f32> = COLS.iter().scan(screen.left() + PAD, |acc, w| { let x = *acc; *acc += inner_w * w / sum; Some(x) }).collect();
        let col_w = |i: usize| inner_w * COLS[i] / sum;
        ui.painter().rect_filled(Rect::from_min_size(Pos2::new(screen.left(), head_y), Vec2::new(screen.width(), ROW_H)), 0.0, t.surface);
        let heads = [("Process Name", Some(SortBy::Name)), ("PID", Some(SortBy::Pid)), ("Status", Some(SortBy::Status)), ("CPU %", Some(SortBy::Cpu)), ("RAM", Some(SortBy::Ram)), ("VIRT", Some(SortBy::Virt)), ("Disk", Some(SortBy::Disk)), ("Run Time", Some(SortBy::Run)), ("Actions", None)];
        for (i, (label, key)) in heads.iter().enumerate() {
            let rect = Rect::from_min_size(Pos2::new(col_x[i], head_y), Vec2::new(col_w(i), ROW_H));
            let active = *key == Some(self.procs.sort);
            let ink = if active { t.accent } else { t.text_dim };
            let tr = ui.painter().text(Pos2::new(rect.left() + 6.0, rect.center().y), Align2::LEFT_CENTER, *label, bold(12.5), ink);
            if active {
                let (cx, cy) = (tr.right() + 10.0, rect.center().y);
                let d = if self.procs.desc { 1.0 } else { -1.0 };
                ui.painter().add(Shape::convex_polygon(vec![Pos2::new(cx - 4.0, cy - 2.5 * d), Pos2::new(cx + 4.0, cy - 2.5 * d), Pos2::new(cx, cy + 3.0 * d)], ink, Stroke::NONE));
            }
            if let Some(k) = key {
                let mut head = ui.interact(rect, Id::new("sort").with(i), Sense::click());
                if *k == SortBy::Disk {
                    head = head.on_hover_text(if cfg!(windows) { "Data read and written per second, including reads that Windows serves from memory" } else { "Data read and written per second" });
                }
                if head.clicked() {
                    if self.procs.sort == *k {
                        self.procs.desc = !self.procs.desc;
                    } else {
                        self.procs.sort = *k;
                        self.procs.desc = *k != SortBy::Name;
                    }
                }
            }
        }
        ui.painter().line_segment([Pos2::new(screen.left(), rows_y), Pos2::new(screen.right(), rows_y)], Stroke::new(1.0, t.stroke));

        // ---- rows
        let mut do_kill: Option<End> = None;
        let mut toggle_app = None;
        let mut toggle_pin = None;
        let ctx = ui.ctx().clone();
        let mut budget = 4u32;
        // an open menu or dialog keeps the table still
        let blocked = self.procs.menu != 0 || self.procs.details.is_some();
        self.procs.confirm = self.procs.confirm.take().filter(|c| c.1.elapsed() < Duration::from_secs(4));
        let note = match (&self.procs.error, &self.procs.confirm) {
            (Some(e), _) => Some(e.clone()),
            // the menu says it itself
            (None, Some(_)) if self.procs.menu != 0 => None,
            (None, Some((End::One(pid, _), _))) => Some(format!("Click the red X again to end process {pid}")),
            (None, Some((end, _))) => {
                let v = self.procs.targets(end);
                Some(format!("Click the red X again to end all {} processes of {}", v.len(), v.first().map_or("this app", |r| &r.name)))
            }
            _ => None,
        };
        let list = Rect::from_min_max(Pos2::new(screen.left(), rows_y), Pos2::new(screen.right(), cards_top - if note.is_some() { 30.0 } else { 8.0 }));
        let mut table = ui.new_child(egui::UiBuilder::new().max_rect(list));
        let scroll = egui::ScrollArea::vertical().id_salt(("proc-rows", page)).auto_shrink([false, false]);
        let scroll = if blocked { scroll.scroll_source(egui::containers::scroll_area::ScrollSource::NONE) } else { scroll };
        let scroll = if std::mem::take(&mut self.procs.to_top) { scroll.vertical_scroll_offset(0.0) } else { scroll };
        scroll.show(&mut table, |ui| {
        let (area, _) = ui.allocate_exact_size(Vec2::new(list.width(), page_rows.len() as f32 * ROW_H), Sense::hover());
        // rows that change place glide there; drawn frames are only asked for while one is moving
        let dt = std::mem::replace(&mut self.procs.slid_at, Instant::now()).elapsed().as_secs_f32().min(1.0 / 30.0);
        let before = std::mem::take(&mut self.procs.slide);
        for (n, Line { row: Row { pid, start, name, status, cpu, ram, virt, disk, run, exe, .. }, kind, .. }) in page_rows.iter().enumerate() {
            let held = page_rows[n].held;
            let key = (*pid, matches!(kind, Kind::Head(..)));
            let to = n as f32 * ROW_H;
            let at = before.get(&key).map_or(to, |from| glide(*from, to, dt));
            self.procs.slide.insert(key, at);
            if at != to {
                // 30 frames a second is smooth enough, at half the work of 60
                ui.ctx().request_repaint_after(Duration::from_millis(33));
            }
            let y = area.top() + at;
            if y > list.bottom() || y + ROW_H < list.top() {
                continue;
            }
            let row = Rect::from_min_size(Pos2::new(screen.left(), y), Vec2::new(screen.width(), ROW_H));
            // an app and its oldest process share a pid
            let is_app = matches!(kind, Kind::Head(..));
            let end = if is_app { End::App(page_rows[n].row.app()) } else { End::One(*pid, *start) };
            let clicks = ui.interact(row, Id::new("proc-row").with((*pid, is_app)), Sense::click());
            if clicks.secondary_clicked() {
                let level = if is_app || crate::scan::demo::enabled() { None } else { crate::priority::get(*pid) };
                self.procs.ctx = Some((clicks.interact_pointer_pos().unwrap_or(row.center()), end.clone(), level));
                self.procs.menu = 5;
                self.procs.confirm = None;
            }
            if is_app && clicks.clicked() {
                toggle_app = Some(page_rows[n].row.app());
            }
            // on the move it passes over others: cover them
            if at != to {
                ui.painter().rect_filled(row, 0.0, t.bg_top);
            }
            let hover = !blocked && ui.rect_contains_pointer(row);
            if hover {
                ui.painter().rect_filled(row, 0.0, with_alpha(t.surface, 0.7));
            }
            ui.painter().line_segment([row.left_bottom(), row.right_bottom()], Stroke::new(1.0, with_alpha(t.stroke, 0.6)));
            let cy = row.center().y;
            let members: Vec<u32> = if let End::App(_) = end { self.procs.targets(&end).iter().map(|r| r.pid).collect() } else { vec![*pid] };
            let pinned = members.iter().any(|p| self.procs.pinned.contains(p));
            let nf = font(13.0);
            // grouped: room for the arrow, and processes one step further in
            let indent = match kind { _ if !grouped => 0.0, Kind::Child => 34.0, _ => 14.0 };
            if let Kind::Head(_, open) = kind {
                super::lucide::draw(ui.painter(), if *open { Lu::ChevronDown } else { Lu::ChevronRight }, Rect::from_center_size(Pos2::new(col_x[0] + 7.0, cy), Vec2::splat(15.0)), t.text_dim);
            }
            let icon_r = Rect::from_center_size(Pos2::new(col_x[0] + 16.0 + indent, cy), Vec2::splat(20.0));
            let tex = exe.as_ref().and_then(|e| self.procs.icon_for(&ctx, e, &mut budget));
            let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
            match (&tex, widgets::logo(ui.ctx(), t.dark)) {
                (Some(t_), _) => {
                    ui.painter().image(t_.id(), icon_r, uv, Color32::WHITE);
                }
                // no icon available: Vantage's mark, faded
                (None, l) => {
                    ui.painter().image(l.id(), icon_r, uv, with_alpha(Color32::WHITE, 0.35));
                }
            }
            let count = if let Kind::Head(n, _) = kind { format!("{n}") } else { String::new() };
            let count_w = if is_app { ui.painter().layout_no_wrap(count.clone(), font(11.0), t.text).size().x + 12.0 } else { 0.0 };
            let name_t = widgets::truncate(ui.painter(), name, &nf, col_w(0) - 44.0 - indent - if is_app { count_w + 6.0 } else { 0.0 });
            let sdot = match status.as_str() { "Running" => t.ok, "Sleeping" | "Idle" => t.text_faint, _ => t.warn };
            let cpu_col = if *cpu >= 50.0 { t.danger } else if *cpu >= 20.0 { t.warn } else { t.text };
            let mono = egui::FontId::monospace(12.5);
            let name_r = ui.painter().text(Pos2::new(col_x[0] + 34.0 + indent, cy), Align2::LEFT_CENTER, name_t, nf, t.text);
            if is_app {
                let b = Rect::from_min_size(Pos2::new(name_r.right() + 6.0, cy - 8.5), Vec2::new(count_w, 17.0));
                ui.painter().rect_filled(b, cr(8.5), t.surface_hi);
                ui.painter().text(b.center(), Align2::CENTER_CENTER, count, font(11.0), t.text_dim);
            } else {
                ui.painter().text(Pos2::new(col_x[1] + 6.0, cy), Align2::LEFT_CENTER, pid.to_string(), mono.clone(), t.text_dim);
            }
            // say why it is up here: it has not earned the place
            if let Some(rank) = held {
                let by = self.procs.sort.label();
                let galley = ui.painter().layout_no_wrap(format!("#{rank} by {by}"), font(11.0), t.accent);
                // the pin goes when the words need the whole column
                let icon = if galley.size().x + 26.0 <= col_w(1) + 6.0 { 14.0 } else { 0.0 };
                let chip = Rect::from_min_size(Pos2::new(col_x[1], cy - 8.5), Vec2::new(galley.size().x + 12.0 + icon, 17.0));
                ui.painter().rect_filled(chip, cr(8.5), with_alpha(t.accent, 0.18));
                if icon > 0.0 {
                    super::lucide::draw(ui.painter(), Lu::Pin, Rect::from_center_size(Pos2::new(chip.left() + 11.0, cy), Vec2::splat(11.0)), t.accent);
                }
                ui.painter().galley(Pos2::new(chip.left() + 6.0 + icon, cy - galley.size().y / 2.0), galley, t.accent);
                ui.interact(chip, Id::new(("held", *pid)), Sense::hover()).on_hover_text(format!("Held at the top while open. Sorted by {by} it is number {rank}."));
            }
            ui.painter().circle_filled(Pos2::new(col_x[2] + 9.0, cy), 3.5, sdot);
            ui.painter().text(Pos2::new(col_x[2] + 20.0, cy), Align2::LEFT_CENTER, status, font(13.0), t.text);
            ui.painter().text(Pos2::new(col_x[3] + 6.0, cy), Align2::LEFT_CENTER, format!("{cpu:.1}%"), mono.clone(), cpu_col);
            ui.painter().text(Pos2::new(col_x[4] + 6.0, cy), Align2::LEFT_CENTER, fmt_size(*ram), mono.clone(), t.text);
            ui.painter().text(Pos2::new(col_x[5] + 6.0, cy), Align2::LEFT_CENTER, fmt_size(*virt), mono.clone(), t.text_dim);
            ui.painter().text(Pos2::new(col_x[6] + 6.0, cy), Align2::LEFT_CENTER, if *disk < 1.0 { "0".into() } else { rate(*disk) }, mono.clone(), if *disk < 1.0 { t.text_faint } else { t.text });
            ui.painter().text(Pos2::new(col_x[7] + 6.0, cy), Align2::LEFT_CENTER, if *start == 0 { "—".into() } else { fmt_run(*run) }, mono, t.text_dim);

            // actions: pin, info, kill (28px bordered buttons, lucide icons)
            let btn = |ui: &mut Ui, i: usize, id: &str, icon: Lu, fill: Option<Color32>, ink: Color32, edge: Color32, tip: &str| -> bool {
                let r = Rect::from_center_size(Pos2::new(col_x[8] + 18.0 + i as f32 * 36.0, cy), Vec2::splat(28.0));
                let resp = ui.interact(r, Id::new(id).with((*pid, is_app)), Sense::click());
                let bg = fill.unwrap_or(if resp.hovered() { t.surface_hi } else { t.surface });
                ui.painter().rect_filled(r, cr(7.0), bg);
                ui.painter().rect_stroke(r, cr(7.0), Stroke::new(1.0, edge), StrokeKind::Inside);
                super::lucide::draw(ui.painter(), icon, r.shrink(7.0), ink);
                resp.on_hover_text(tip).clicked()
            };
            if btn(ui, 0, "pin", Lu::Pin, pinned.then(|| with_alpha(t.accent, 0.25)), if pinned { t.accent } else { t.text_dim }, if pinned { t.accent } else { t.stroke }, if pinned { "Unpin" } else { "Pin to the top" }) {
                toggle_pin = Some((members, pinned));
            }
            if btn(ui, 1, "info", Lu::Info, None, t.text_dim, t.stroke, "Details") {
                self.procs.details = Some(*pid);
            }
            let armed = self.procs.confirm.as_ref().is_some_and(|c| c.0 == end);
            // Windows itself can't be ended as a whole
            let allowed = !(is_app && page_rows[n].row.core());
            if !allowed {
                btn(ui, 2, "kill", Lu::X, None, t.text_faint, t.stroke, "Windows' own processes can't all be ended at once");
            } else if btn(ui, 2, "kill", Lu::X, armed.then_some(t.danger), if armed { super::theme::ink_on(t.danger) } else { t.danger }, with_alpha(t.danger, 0.7), match (armed, is_app) { (true, _) => "Click again to force stop", (_, true) => "Force stop the app and all its processes", _ => "Force stop" }) {
                if armed {
                    do_kill = Some(end);
                } else {
                    self.procs.confirm = Some((end, Instant::now()));
                    self.procs.error = None;
                }
            }
        }
        });
        if let Some((members, pinned)) = toggle_pin {
            self.procs.pinned.retain(|p| !members.contains(p));
            if !pinned {
                self.procs.pinned.extend(members);
            }
        }
        if let Some(key) = toggle_app {
            if !self.procs.open.remove(&key) {
                self.procs.open.insert(key);
                (self.procs.page, self.procs.to_top) = (0, true);
            }
        }
        if let Some(end) = do_kill {
            self.procs.end(&end);
        }
        if let Some(n) = note {
            ui.painter().text(Pos2::new(screen.left() + PAD, cards_top - 10.0), Align2::LEFT_BOTTOM, n, font(12.0), t.danger);
        }

        // ---- stat cards: CPU, Memory, GPU, Storage, System, Network (NeoHtop's row)
        let gap = 12.0;
        let cw = (screen.width() - PAD * 2.0 - gap * 5.0) / 6.0;
        let cr_of = |i: usize| Rect::from_min_size(Pos2::new(screen.left() + PAD + i as f32 * (cw + gap), cards_top), Vec2::new(cw, CARDS_H));
        // a click opens the card's device on the Performance tab
        let drive = self.procs.drives.first().map(|d| Series::Disk(d.mount.clone()));
        let adapter = self.procs.adapters.first().map_or_else(String::new, |a| a.0.clone());
        for (i, series) in [(0, Some(Series::Cpu)), (1, Some(Series::Mem)), (2, (!self.procs.gpus.is_empty()).then_some(Series::Gpu(0))), (3, drive), (5, Some(Series::Net(adapter)))] {
            let resp = ui.interact(cr_of(i), Id::new("card").with(i), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            if let (true, Some(series)) = (resp.clicked(), series) {
                self.procs.perf = series;
                self.screen = Screen::Performance;
            }
        }
        let pr = &self.procs;
        let split = |s: String| -> (String, String) { s.split_once(' ').map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or((s.clone(), String::new())) };
        let hist_label = &pr.hist_label("0–100%");

        // CPU
        let r = cr_of(0);
        card_head(ui, r, "CPU", Lu::Cpu, t.accent, Some(&format!("{} cores", pr.cores.len())), &t);
        big(ui, Pos2::new(r.left() + 14.0, r.top() + 56.0), &format!("{:.1}", pr.cpu_total), "%", 30.0, &t);
        ui.painter().text(Pos2::new(r.left() + 14.0, r.top() + 100.0), Align2::LEFT_CENTER, "Average utilization", font(12.5), t.text_dim);
        let n = pr.cores.len().min(16).max(1);
        let step = (r.width() - 28.0) / n as f32;
        for (i, c) in pr.cores.iter().take(n).enumerate() {
            let x = r.left() + 14.0 + i as f32 * step;
            let b = Rect::from_min_size(Pos2::new(x, r.top() + 120.0), Vec2::new((step - 4.0).max(2.0), 4.0));
            ui.painter().rect_filled(b, cr(2.0), t.surface_hi);
            ui.painter().rect_filled(Rect::from_min_size(b.min, Vec2::new(b.width() * (c / 100.0).clamp(0.0, 1.0), 4.0)), cr(2.0), load_color(*c, &t));
            ui.painter().text(Pos2::new(b.center().x, r.top() + 135.0), Align2::CENTER_CENTER, i.to_string(), font(10.0), t.text_faint);
        }
        spark(ui, r, r.top() + 152.0, &pr.recent(&Series::Cpu), 100.0, t.accent, hist_label, &t);

        // Memory
        let r = cr_of(1);
        card_head(ui, r, "Memory", Lu::MemoryStick, t.danger, None, &t);
        let (v, u) = split(fmt_size(pr.mem_used));
        big(ui, Pos2::new(r.left() + 14.0, r.top() + 56.0), &v, &u, 30.0, &t);
        ui.painter().text(Pos2::new(r.left() + 14.0, r.top() + 100.0), Align2::LEFT_CENTER, format!("used of {}", fmt_size(pr.mem_total)), font(12.5), t.text_dim);
        let mem_pct = if pr.mem_total > 0 { pr.mem_used as f32 / pr.mem_total as f32 * 100.0 } else { 0.0 };
        row(ui, r, r.top() + 126.0, "Not in use", &fmt_size(pr.mem_total.saturating_sub(pr.mem_used)), t.text, &t);
        row(ui, r, r.top() + 148.0, "Utilization", &format!("{mem_pct:.1}%"), t.text, &t);
        spark(ui, r, r.top() + 164.0, &pr.recent(&Series::Mem), 100.0, t.danger, hist_label, &t);

        // GPU
        let r = cr_of(2);
        let more = (pr.gpus.len() > 1).then(|| format!("+{} more", pr.gpus.len() - 1));
        card_head(ui, r, "GPU", Lu::Gpu, t.ok, more.as_deref(), &t);
        match pr.gpus.first() {
            Some(g) => {
                let (val, unit) = g.utilization.map(|u| (format!("{u:.1}"), "%")).unwrap_or(("—".into(), ""));
                big(ui, Pos2::new(r.left() + 14.0, r.top() + 56.0), &val, unit, 30.0, &t);
                let name = widgets::truncate(ui.painter(), &g.name, &font(12.5), r.width() - 28.0);
                ui.painter().text(Pos2::new(r.left() + 14.0, r.top() + 100.0), Align2::LEFT_CENTER, name, font(12.5), t.text_dim);
                if let Some(m) = g.mem_used {
                    ui.painter().text(Pos2::new(r.left() + 14.0, r.top() + 124.0), Align2::LEFT_CENTER, match g.mem_total { Some(tot) => format!("{} of {}", fmt_size(m), fmt_size(tot)), None => format!("Memory · {}", fmt_size(m)) }, font(12.5), t.text_dim);
                }
                if g.utilization.is_some() {
                    spark(ui, r, r.top() + 164.0, &pr.recent(&Series::Gpu(0)), 100.0, t.ok, hist_label, &t);
                }
            }
            None => {
                big(ui, Pos2::new(r.left() + 14.0, r.top() + 56.0), "—", "", 30.0, &t);
                ui.painter().text(Pos2::new(r.left() + 14.0, r.top() + 100.0), Align2::LEFT_CENTER, "No GPU data", font(12.5), t.text_dim);
            }
        }

        // Storage
        let r = cr_of(3);
        card_head(ui, r, "Storage", Lu::HardDrive, t.accent2, None, &t);
        let free = pr.disk_total.saturating_sub(pr.disk_used);
        let (v, u) = split(fmt_size(free));
        big(ui, Pos2::new(r.left() + 14.0, r.top() + 56.0), &v, &u, 30.0, &t);
        ui.painter().text(Pos2::new(r.left() + 14.0, r.top() + 100.0), Align2::LEFT_CENTER, format!("free of {}", fmt_size(pr.disk_total)), font(12.5), t.text_dim);
        let d_pct = if pr.disk_total > 0 { pr.disk_used as f32 / pr.disk_total as f32 * 100.0 } else { 0.0 };
        let mut used_y = 126.0;
        if pr.drives.len() > 1 {
            ui.painter().text(Pos2::new(r.left() + 14.0, r.top() + 118.0), Align2::LEFT_CENTER, format!("across {} drives", pr.drives.len()), font(12.5), t.text_dim);
            used_y = 142.0;
        }
        row(ui, r, r.top() + used_y, "Used", &fmt_size(pr.disk_used), t.warn, &t);
        bar(ui, Rect::from_min_size(Pos2::new(r.left() + 14.0, r.bottom() - 46.0), Vec2::new(r.width() - 28.0, 8.0)), d_pct / 100.0, t.accent2, &t);
        ui.painter().circle_filled(Pos2::new(r.left() + 18.0, r.bottom() - 22.0), 3.0, t.accent2);
        ui.painter().text(Pos2::new(r.left() + 28.0, r.bottom() - 22.0), Align2::LEFT_CENTER, format!("{d_pct:.1}% used"), font(11.0), t.text_dim);
        if r.width() > 170.0 {
            ui.painter().text(Pos2::new(r.right() - 14.0, r.bottom() - 22.0), Align2::RIGHT_CENTER, format!("{:.1}% free", 100.0 - d_pct), font(11.0), t.text_dim);
        }

        // System
        let r = cr_of(4);
        card_head(ui, r, "System", Lu::Server, t.text_dim, None, &t);
        let up = fmt_uptime(if crate::scan::demo::enabled() { 5 * 3600 + 12 * 60 } else { System::uptime() });
        // smaller in a narrow window, so weeks of uptime stay inside the card
        let wide = ui.painter().layout_no_wrap(up.clone(), bold(22.0), t.text).size().x;
        big(ui, Pos2::new(r.left() + 14.0, r.top() + 60.0), &up, "", 22.0 * ((r.width() - 24.0) / wide).min(1.0), &t);
        ui.painter().text(Pos2::new(r.left() + 14.0, r.top() + 100.0), Align2::LEFT_CENTER, "Uptime", font(12.5), t.text_dim);
        ui.painter().line_segment([Pos2::new(r.left() + 14.0, r.top() + 150.0), Pos2::new(r.right() - 14.0, r.top() + 150.0)], Stroke::new(1.0, t.stroke));
        ui.painter().text(Pos2::new(r.left() + 14.0, r.top() + 172.0), Align2::LEFT_CENTER, "Load average", font(12.5), t.text_dim);
        let load = if cfg!(windows) { "Not provided on Windows.".to_string() } else { format!("{:.2} · {:.2} · {:.2}", pr.load[0], pr.load[1], pr.load[2]) };
        let g = ui.painter().layout(load, font(12.5), t.text, r.width() - 28.0);
        ui.painter().galley(Pos2::new(r.left() + 14.0, r.top() + 190.0), g, t.text);

        // Network
        let r = cr_of(5);
        card_head(ui, r, "Network", Lu::Network, t.accent, None, &t);
        let (v, u) = split(fmt_size(pr.net_rx as u64));
        big(ui, Pos2::new(r.left() + 14.0, r.top() + 56.0), &v, &format!("{u}/s"), 30.0, &t);
        ui.painter().text(Pos2::new(r.left() + 14.0, r.top() + 100.0), Align2::LEFT_CENTER, "↓ Received", font(12.5), t.text_dim);
        row(ui, r, r.top() + 126.0, "↑ Sent", &rate(pr.net_tx), t.text, &t);
        let net = pr.recent(&Series::Net(String::new()));
        let nmax = (net.iter().cloned().fold(0.0_f32, f32::max) * 1.2).max(1024.0);
        spark(ui, r, r.top() + 150.0, &net, nmax, t.accent, &pr.hist_label("auto"), &t);

        // ---- header popovers (drawn last so they sit on top)
        if self.procs.menu != 0 {
            let top = header.bottom() + 4.0;
            // clicks beside the menu only close it, they never reach the table
            ui.interact(Rect::from_min_max(Pos2::new(screen.left(), table_top), screen.max), Id::new("menu-scrim"), Sense::click_and_drag());
            let shadow = |ui: &Ui, r: Rect| {
                ui.interact(r, Id::new("menu-back"), Sense::click_and_drag());
                ui.painter().rect_filled(r.translate(Vec2::new(0.0, 4.0)).expand(1.0), cr(10.0), with_alpha(Color32::BLACK, 0.35));
                ui.painter().rect_filled(r, cr(10.0), t.surface);
                ui.painter().rect_stroke(r, cr(10.0), Stroke::new(1.0, t.stroke), StrokeKind::Inside);
            };
            let rect;
            let mut close = false;
            if self.procs.menu == 1 {
                // theme popover: "Choose a theme", search, grouped 2-column theme buttons
                let w = 384.0_f32.min(screen.width() - 32.0);
                let h = (screen.height() * 0.55).min(440.0) + 100.0;
                rect = Rect::from_min_size(Pos2::new((menu_anchor.right() - w).max(screen.left() + 8.0), top), Vec2::new(w, h));
                shadow(ui, rect);
                ui.painter().text(Pos2::new(rect.left() + 16.0, rect.top() + 26.0), Align2::LEFT_CENTER, "Choose a theme", bold(14.0), t.text);
                let search = Rect::from_min_size(Pos2::new(rect.left() + 16.0, rect.top() + 46.0), Vec2::new(w - 32.0, 36.0));
                widgets::text_input(ui, search, Id::new("theme-search"), &mut self.procs.theme_q, "Find a theme…", &t);
                let list = Rect::from_min_max(Pos2::new(rect.left() + 16.0, search.bottom() + 12.0), Pos2::new(rect.right() - 12.0, rect.bottom() - 16.0));
                let q = self.procs.theme_q.trim().to_lowercase();
                let mut groups: Vec<(String, Vec<&'static str>)> = super::neothemes::GROUPS.iter().map(|(g, n)| (g.to_string(), n.to_vec())).collect();
                groups.push(("SquirrelDisk".into(), super::theme::squirrel_names()));
                let mut pick: Option<String> = None;
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list));
                egui::ScrollArea::vertical().id_salt("theme-scroll").auto_shrink([false, false]).show(&mut child, |ui| {
                    let cw = list.width() - 14.0;
                    let mut any = false;
                    for (g, names) in &groups {
                        let names: Vec<&str> = names.iter().copied().filter(|n| q.is_empty() || n.to_lowercase().contains(&q)).collect();
                        if names.is_empty() {
                            continue;
                        }
                        any = true;
                        let (r, _) = ui.allocate_exact_size(Vec2::new(cw, 24.0), Sense::hover());
                        ui.painter().text(Pos2::new(r.left() + 8.0, r.center().y), Align2::LEFT_CENTER, g, font(12.0), t.text_dim);
                        for pair in names.chunks(2) {
                            let (row, _) = ui.allocate_exact_size(Vec2::new(cw, 40.0), Sense::hover());
                            for (c, name) in pair.iter().enumerate() {
                                let r = Rect::from_min_size(Pos2::new(row.left() + c as f32 * (cw / 2.0), row.top()), Vec2::new(cw / 2.0 - 2.0, 36.0));
                                let resp = ui.interact(r, Id::new("theme-btn").with(*name), Sense::click());
                                let current = *name == t.name;
                                if current {
                                    ui.painter().rect_filled(r, cr(8.0), t.surface_hi);
                                } else if resp.hovered() {
                                    ui.painter().rect_filled(r, cr(8.0), with_alpha(t.surface_hi, 0.6));
                                }
                                if let Some(th) = self.themes.iter().find(|th| th.name == *name) {
                                    for (d, col) in [th.accent, th.danger, th.ok].into_iter().enumerate() {
                                        ui.painter().circle_filled(Pos2::new(r.left() + 14.0 + d as f32 * 10.0, r.center().y), 4.0, col);
                                    }
                                }
                                ui.painter().text(Pos2::new(r.left() + 44.0, r.center().y), Align2::LEFT_CENTER, *name, font(12.0), t.text);
                                if current {
                                    widgets::draw_icon(ui.painter(), Icon::Check, Rect::from_center_size(Pos2::new(r.right() - 14.0, r.center().y), Vec2::splat(12.0)), t.text);
                                }
                                if resp.clicked() {
                                    pick = Some(name.to_string());
                                }
                            }
                        }
                        ui.allocate_exact_size(Vec2::new(cw, 12.0), Sense::hover());
                    }
                    if !any {
                        let (r, _) = ui.allocate_exact_size(Vec2::new(cw, 48.0), Sense::hover());
                        ui.painter().text(r.center(), Align2::CENTER_CENTER, "No matching themes.", font(13.0), t.text_dim);
                    }
                });
                if let Some(name) = pick {
                    if let Some(th) = self.themes.iter().find(|th| th.name == name).cloned() {
                        self.settings.theme = name;
                        self.settings.save();
                        self.theme = th;
                    }
                    close = true;
                }
            } else if self.procs.menu >= 5 {
                (rect, close) = self.proc_menu(ui, screen, &t, &shadow);
            } else if self.procs.menu >= 3 {
                // select-style dropdowns: rows per page (3) and status filter (4)
                let (anchor, labels, cur): (Rect, Vec<String>, usize) = if self.procs.menu == 3 {
                    (pp, PER_PAGE.iter().map(|n| format!("{n} per page")).collect(), PER_PAGE.iter().position(|n| *n == self.procs.per_page).unwrap_or(0))
                } else {
                    let mut l = vec!["All Statuses".to_string()];
                    l.extend(statuses.iter().cloned());
                    let cur = self.procs.status.as_ref().and_then(|s| statuses.iter().position(|x| x == s)).map_or(0, |i| i + 1);
                    (sp, l, cur)
                };
                let w = anchor.width().max(170.0);
                rect = Rect::from_min_size(Pos2::new(anchor.left(), anchor.bottom() + 4.0), Vec2::new(w, labels.len() as f32 * 32.0 + 8.0));
                shadow(ui, rect);
                for (n, label) in labels.iter().enumerate() {
                    let r = Rect::from_min_size(Pos2::new(rect.left() + 4.0, rect.top() + 4.0 + n as f32 * 32.0), Vec2::new(w - 8.0, 32.0));
                    let resp = ui.interact(r, Id::new("dd-item").with(n), Sense::click());
                    if resp.hovered() {
                        ui.painter().rect_filled(r, cr(6.0), t.surface_hi);
                    }
                    ui.painter().text(Pos2::new(r.left() + 10.0, r.center().y), Align2::LEFT_CENTER, label, font(13.5), t.text);
                    if n == cur {
                        widgets::draw_icon(ui.painter(), Icon::Check, Rect::from_center_size(Pos2::new(r.right() - 14.0, r.center().y), Vec2::splat(12.0)), t.text);
                    }
                    if resp.clicked() {
                        if self.procs.menu == 3 {
                            self.procs.per_page = PER_PAGE[n];
                        } else {
                            self.procs.status = if n == 0 { None } else { statuses.get(n - 1).cloned() };
                        }
                        self.procs.page = 0;
                        close = true;
                    }
                }
            } else {
                // more menu: 240px dropdown with icons and shortcut hints
                let w = 240.0;
                rect = Rect::from_min_size(Pos2::new((menu_anchor.right() - w).max(screen.left() + 8.0), top), Vec2::new(w, 81.0));
                shadow(ui, rect);
                let item = |ui: &mut Ui, y: f32, id: &str, label: &str, icon: Option<Icon>, hint: &str| -> bool {
                    let r = Rect::from_min_size(Pos2::new(rect.left() + 4.0, y), Vec2::new(w - 8.0, 32.0));
                    let resp = ui.interact(r, Id::new(id), Sense::click());
                    if resp.hovered() {
                        ui.painter().rect_filled(r, cr(6.0), t.surface_hi);
                    }
                    let mut x = r.left() + 10.0;
                    if let Some(ic) = icon {
                        widgets::draw_icon(ui.painter(), ic, Rect::from_center_size(Pos2::new(x + 8.0, r.center().y), Vec2::splat(16.0)), t.text_dim);
                        x += 24.0;
                    }
                    ui.painter().text(Pos2::new(x, r.center().y), Align2::LEFT_CENTER, label, font(13.5), t.text);
                    ui.painter().text(Pos2::new(r.right() - 10.0, r.center().y), Align2::RIGHT_CENTER, hint, font(11.5), t.text_faint);
                    resp.clicked()
                };
                if item(ui, rect.top() + 4.0, "mi-settings", "Settings…", Some(Icon::Gear), if cfg!(target_os = "macos") { "⌘," } else { "Ctrl+," }) {
                    self.open_modal(super::app::Modal::Settings);
                    close = true;
                }
                let sep = rect.top() + 4.0 + 32.0 + 4.0;
                ui.painter().line_segment([Pos2::new(rect.left(), sep), Pos2::new(rect.right(), sep)], Stroke::new(1.0, t.stroke));
                if item(ui, sep + 4.0, "mi-quit", "Quit Vantage", None, "") {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            let outside = ui.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| ![rect, theme_r, more_r, sp, pp].iter().any(|r| r.contains(p))));
            if close || outside || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.procs.menu = 0;
                self.procs.ctx = None;
                self.procs.confirm = None;
            }
        }

        // ---- process details dialog (the info button)
        if let Some(pid) = self.procs.details {
            let row = self.procs.rows.iter().find(|r| r.pid == pid);
            let w = 560.0_f32.min(screen.width() - 40.0);
            let scrim = ui.interact(screen, Id::new("details-scrim"), Sense::click_and_drag());
            ui.painter().rect_filled(screen, 0.0, with_alpha(Color32::BLACK, 0.55));
            let lines: Vec<(&str, String)> = match row {
                Some(r) => vec![
                    ("PID", r.pid.to_string()),
                    ("Parent PID", r.ppid.map_or("—".into(), |p| p.to_string())),
                    ("Status", r.status.clone()),
                    ("CPU", format!("{:.1}%", r.cpu)),
                    ("Memory (RAM)", fmt_size(r.ram)),
                    ("Virtual memory", fmt_size(r.virt)),
                    ("Disk", rate(r.disk)),
                    ("Run time", if r.start == 0 { "—".into() } else { fmt_run(r.run) }),
                    ("Executable", r.exe.as_ref().map_or("Not available".into(), |e| e.display().to_string())),
                    ("Command", if r.cmd.is_empty() { "Not available".into() } else { r.cmd.clone() }),
                ],
                None => vec![("", "This process is no longer available.".into())],
            };
            // lay the rows out first to learn the dialog height (long paths wrap)
            let label_w = 130.0;
            let exe = row.and_then(|r| r.exe.as_ref()).map(|e| e.display().to_string());
            let copyable = |label: &str| label == "Executable" && exe.is_some();
            let galleys: Vec<_> = lines.iter().map(|(l, v)| ui.painter().layout(v.clone(), egui::FontId::monospace(12.0), t.text, w - 32.0 - label_w - 8.0 - if copyable(l) { 36.0 } else { 0.0 })).collect();
            let h = 64.0 + galleys.iter().map(|g| g.size().y.max(18.0) + 10.0).sum::<f32>() + 16.0;
            let rect = Rect::from_center_size(screen.center(), Vec2::new(w, h.min(screen.height() - 40.0)));
            ui.painter().rect_filled(rect.translate(Vec2::new(0.0, 6.0)).expand(1.0), cr(14.0), with_alpha(Color32::BLACK, 0.4));
            ui.painter().rect_filled(rect, cr(14.0), t.surface);
            ui.painter().rect_stroke(rect, cr(14.0), Stroke::new(1.0, t.stroke), StrokeKind::Inside);
            let title = row.map_or("Process details".to_string(), |r| r.name.clone());
            let title = widgets::truncate(ui.painter(), &title, &bold(16.0), w - 80.0);
            ui.painter().text(Pos2::new(rect.left() + 16.0, rect.top() + 28.0), Align2::LEFT_CENTER, title, bold(16.0), t.text);
            let x = Rect::from_center_size(Pos2::new(rect.right() - 28.0, rect.top() + 28.0), Vec2::splat(28.0));
            let rx = ui.interact(x, Id::new("details-close"), Sense::click());
            if rx.hovered() {
                ui.painter().rect_filled(x, cr(7.0), t.surface_hi);
            }
            super::lucide::draw(ui.painter(), Lu::X, x.shrink(8.0), t.text_dim);
            ui.painter().line_segment([Pos2::new(rect.left(), rect.top() + 56.0), Pos2::new(rect.right(), rect.top() + 56.0)], Stroke::new(1.0, t.stroke));
            // a very long command line scrolls inside the dialog
            let body = Rect::from_min_max(Pos2::new(rect.left(), rect.top() + 57.0), Pos2::new(rect.right() - 2.0, rect.bottom() - 8.0));
            let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(body));
            egui::ScrollArea::vertical().id_salt(("details-scroll", pid)).auto_shrink([false, false]).show(&mut inner, |ui| {
            let (area, _) = ui.allocate_exact_size(Vec2::new(body.width(), h - 57.0 - 8.0), Sense::hover());
            let mut y = area.top() + 9.0;
            for ((label, _), g) in lines.iter().zip(galleys) {
                let hh = g.size().y.max(18.0);
                ui.painter().text(Pos2::new(rect.left() + 16.0, y + 9.0), Align2::LEFT_CENTER, *label, font(12.5), t.text_dim);
                ui.painter().galley(Pos2::new(rect.left() + 16.0 + label_w + 8.0, y), g, t.text);
                if copyable(label) {
                    let b = Rect::from_center_size(Pos2::new(rect.right() - 30.0, y + 9.0), Vec2::splat(28.0));
                    let resp = ui.interact(b, Id::new("details-copy"), Sense::click()).on_hover_text("Copy path");
                    if resp.hovered() {
                        ui.painter().rect_filled(b, cr(7.0), t.surface_hi);
                    }
                    if resp.clicked() {
                        ui.ctx().copy_text(exe.clone().unwrap_or_default());
                        self.procs.copied = Some((pid, Instant::now()));
                    }
                    // green check for 2 s, then cross-fade back to the copy icon
                    let check = self.procs.copied.filter(|c| c.0 == pid).map_or(0.0, |c| ((2.5 - c.1.elapsed().as_secs_f32()) / 0.5).clamp(0.0, 1.0));
                    if check > 0.0 {
                        ui.ctx().request_repaint();
                        super::lucide::draw(ui.painter(), Lu::Check, b.shrink(7.0), t.ok.gamma_multiply(check));
                    }
                    if check < 1.0 {
                        super::lucide::draw(ui.painter(), Lu::Copy, b.shrink(7.0), t.text_dim.gamma_multiply(1.0 - check));
                    }
                }
                y += hh + 10.0;
            }
            });
            let outside = scrim.clicked() && ui.input(|i| i.pointer.interact_pos().is_some_and(|p| !rect.contains(p)));
            if rx.clicked() || outside || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.procs.details = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pid: u32, ppid: u32, start: u64, name: &str) -> Row {
        let exe = Some(format!("/apps/{name}").into());
        Row { pid, name: name.into(), status: "Running".into(), cpu: 1.0, ram: 10, virt: 10, disk: 5.0, run: 0, exe, cmd: String::new(), ppid: Some(ppid), start }
    }

    #[test]
    fn apps_and_what_they_started() {
        let mut p = Procs { grouped: true, ..Default::default() };
        p.rows = vec![
            row(100, 50, 10, "browser"),
            row(101, 100, 11, "browser"),
            row(102, 101, 12, "helper"),
            // older than its "parent": that pid was someone else's then
            row(103, 100, 5, "editor"),
            row(50, 1, 1, "explorer.exe"),
        ];
        let (lines, total) = p.lines();
        assert_eq!((lines.len(), total), (4, 5));
        let app = lines.iter().find(|l| l.kind == Kind::Head(2, false)).unwrap();
        assert_eq!((app.row.pid, app.row.cpu, app.row.ram, app.row.disk), (100, 2.0, 20, 10.0));
        let key = app.row.app();
        p.open.insert(key.clone());
        assert_eq!(p.lines().0.len(), 6);
        // an open app is held at the top, and says where the sorting would have it
        let first = |p: &Procs| {
            let l = &p.lines().0[0];
            (l.row.app(), l.held)
        };
        assert_eq!(first(&p).0, key);
        let earned = first(&p).1;
        p.open.clear();
        let lines = p.lines().0;
        assert_eq!(earned, lines.iter().position(|l| l.row.app() == key).filter(|at| *at > 0).map(|at| at + 1));
        // earned on its own: nothing to say
        (p.sort, p.desc) = (SortBy::Ram, true);
        p.open.insert(key.clone());
        assert_eq!(first(&p), (key.clone(), None));
        (p.sort, p.desc) = (SortBy::Cpu, true);
        p.grouped = false;
        assert_eq!(p.lines().0.len(), 5);

        let pids = |e: End| p.targets(&e).iter().map(|r| r.pid).collect::<Vec<_>>();
        assert_eq!(pids(End::App(key)), [100, 101]);
        assert_eq!(pids(End::Tree(100, 10)), [100, 101, 102]);
        assert_eq!(pids(End::One(100, 9)), [0u32; 0], "a later process with the same pid");
        // the desktop: alone, but never with all it started
        assert_eq!(pids(End::One(50, 1)), [50]);
        assert_eq!(pids(End::Tree(50, 1)), [0u32; 0]);
    }

    /// Really ends processes: a shell started here, and what it started.
    #[test]
    fn ends_a_process_with_its_children() {
        #[cfg(windows)]
        let mut shell = std::process::Command::new("cmd").args(["/c", "ping -n 60 127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        #[cfg(unix)]
        let mut shell = std::process::Command::new("sh").args(["-c", "sleep 60; true"]).spawn().unwrap();
        let mut p = Procs::default();
        let mut found = Vec::new();
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(300));
            p.at = Instant::now() - Duration::from_secs(10);
            p.tick();
            if let Some(r) = p.rows.iter().find(|r| r.pid == shell.id()) {
                found = p.targets(&End::Tree(r.pid, r.start)).iter().map(|r| (r.pid, r.start)).collect();
                if found.len() > 1 {
                    break;
                }
            }
        }
        assert!(found.len() > 1, "{found:?}");
        p.end(&End::Tree(found[0].0, found[0].1));
        let status = shell.wait().unwrap();
        assert!(!status.success());
        assert_eq!(p.error, None);
        std::thread::sleep(Duration::from_millis(300));
        for (pid, start) in found {
            assert!(p.same(pid, start).is_none_or(|x| x.status() == sysinfo::ProcessStatus::Zombie), "{pid} still runs");
        }
    }

    #[test]
    fn readings_that_are_missing_are_left_out() {
        let mut p = Procs::default();
        let gpu = |load| crate::gpu::GpuDevice { name: String::new(), utilization: load, mem_used: None, mem_total: None, temp: None };
        p.gpus = vec![gpu(None), gpu(Some(7.0))];
        p.drive_io = vec![("C:".into(), 3.0, 4.0)];
        p.record(Instant::now());
        assert!(p.recent(&Series::Gpu(0)).is_empty());
        assert_eq!(p.recent(&Series::Gpu(1)), [7.0]);
        let h = p.history(&Series::Disk("C:".into()), 60.0, Instant::now());
        assert_eq!((round_up(1024.0), round_up(3000.0 * 1024.0)), (1024.0, 5.0 * 1024.0 * 1024.0));
        assert_eq!((h.len(), h[0].1), (1, [3.0, 4.0]));
        assert_eq!(p.scale(&Series::Disk("C:".into()), &h), 1024.0);
        assert!(p.devices().iter().any(|d| d.series == Series::Gpu(1) && d.title == "GPU 2"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn threads_are_not_listed_as_processes() {
        let (stop, wait) = std::sync::mpsc::channel::<()>();
        let thread = std::thread::spawn(move || wait.recv());
        let mut p = Procs::default();
        p.tick();
        let me = std::process::id();
        let exe = p.rows.iter().find(|r| r.pid == me).unwrap().app();
        assert_eq!(p.rows.iter().filter(|r| r.app() == exe).count(), 1);
        drop(stop);
        let _ = thread.join();
    }

    #[test]
    fn rows_glide_and_settle() {
        let (mut y, mut frames) = (0.0, 0);
        while y != 360.0 {
            let next = glide(y, 360.0, 1.0 / 30.0);
            assert!(next > y && next <= 360.0);
            (y, frames) = (next, frames + 1);
        }
        assert!((4..10).contains(&frames), "{frames}");
    }

    #[test]
    fn virtual_adapters_are_not_counted_twice() {
        let a = |rx, real| (String::new(), rx, 1.0, real);
        assert_eq!(total(&[a(10.0, true), a(9.0, false), a(2.0, true)]), (12.0, 2.0));
        assert_eq!(total(&[a(9.0, false)]), (9.0, 1.0), "nothing known to be physical");
    }

    #[test]
    fn search_address() {
        assert_eq!(search_url("a b&c.exe"), "https://duckduckgo.com/?q=a%20b%26c.exe");
    }

    #[cfg(windows)]
    #[test]
    fn windows_list_covers_protected_processes() {
        let all = nt_processes();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let me = all[&std::process::id()];
        assert!(me.ram > 0 && me.private > 0 && now - me.start < 3600, "{} {}", me.start, now);
        // "System": never openable, always there
        assert!(all[&4].cpu > 0 && all[&4].start > 0);
    }
}
