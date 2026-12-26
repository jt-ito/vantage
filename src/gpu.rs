//! GPU readings: NVIDIA through its driver library (ported from NeoHtop's gpu/nvidia.rs),
//! others through what the system reports. Missing counters stay `None` rather than reading as idle.

#[derive(Clone, Debug)]
pub struct GpuDevice {
    pub name: String,
    pub utilization: Option<f32>,
    pub mem_used: Option<u64>,
    pub mem_total: Option<u64>,
    /// Degrees Celsius.
    pub temp: Option<f32>,
}

/// How many GPUs are shown.
pub const MAX: usize = 4;

/// Every GPU: NVIDIA cards first, then the others (built into the processor included).
#[derive(Default)]
pub struct Monitor {
    #[cfg(any(windows, target_os = "linux"))]
    nvidia: nvidia::Nvidia,
    other: other::Other,
}

impl Monitor {
    pub fn collect(&mut self) -> Vec<GpuDevice> {
        #[cfg(any(windows, target_os = "linux"))]
        let mut all = self.nvidia.collect();
        #[cfg(not(any(windows, target_os = "linux")))]
        let mut all = Vec::new();
        // the system also lists NVIDIA cards: leave those out if their driver already answered
        let others = self.other.collect(!all.is_empty());
        all.extend(others);
        all.truncate(MAX);
        all
    }
}

#[cfg(any(windows, target_os = "linux"))]
mod nvidia {
    use super::GpuDevice;
    use nvml_wrapper::{enum_wrappers::device::TemperatureSensor, Nvml};
    use std::time::{Duration, Instant};

    #[derive(Default)]
    pub struct Nvidia {
        lib: Option<Nvml>,
        tried: Option<Instant>,
    }

    impl Nvidia {
        pub fn collect(&mut self) -> Vec<GpuDevice> {
            // NVML is loaded at runtime; retry every 30s if the driver is absent.
            if self.lib.is_none() && self.tried.is_none_or(|t| t.elapsed() >= Duration::from_secs(30)) {
                self.tried = Some(Instant::now());
                self.lib = Nvml::init().ok();
            }
            let Some(nvml) = self.lib.as_ref() else { return Vec::new() };
            let Ok(count) = nvml.device_count() else {
                self.lib = None;
                return Vec::new();
            };
            (0..count.min(8)).filter_map(|i| {
                let d = nvml.device_by_index(i).ok()?;
                let mem = d.memory_info().ok();
                Some(GpuDevice {
                    name: d.name().unwrap_or_else(|_| "NVIDIA graphics".into()),
                    utilization: d.utilization_rates().ok().map(|r| r.gpu as f32).filter(|v| (0.0..=100.0).contains(v)),
                    mem_used: mem.as_ref().map(|m| m.used),
                    mem_total: mem.as_ref().map(|m| m.total).filter(|v| *v > 0),
                    temp: d.temperature(TemperatureSensor::Gpu).ok().map(|v| v as f32),
                })
            })
            .collect()
        }
    }
}

#[cfg(windows)]
pub use other::values as pdh_values;

/// Windows: the performance counters behind Task Manager's own GPU figures.
#[cfg(windows)]
mod other {
    use super::GpuDevice;
    use std::collections::HashMap;
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::{Duration, Instant};
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE};
    use windows_sys::Win32::System::Performance::{
        PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY,
        PDH_MORE_DATA,
    };

    /// From pdh.h: more than 100% stays as it is.
    const PDH_FMT_NOCAP100: u32 = 0x8000;

    struct Adapter {
        name: String,
        id: (i32, u32),
        /// As in the counters' names: "luid_0x00000000_0x0000c2f3".
        luid: String,
        /// Its own memory, or for a GPU built into the processor what it may borrow.
        total: u64,
        shared: bool,
        nvidia: bool,
    }

    /// Every real GPU, those with memory of their own first.
    fn adapters() -> Option<Vec<Adapter>> {
        // SAFETY: plain calls on COM objects the wrapper owns.
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
            let mut all: Vec<Adapter> = (0..16)
                .map_while(|i| factory.EnumAdapters1(i).ok())
                .filter_map(|a| a.GetDesc1().ok())
                .filter(|d| d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0)
                .map(|d| {
                    let shared = d.DedicatedVideoMemory < 512 << 20;
                    Adapter {
                        name: String::from_utf16_lossy(&d.Description).trim_end_matches('\0').trim().to_string(),
                        id: (d.AdapterLuid.HighPart, d.AdapterLuid.LowPart),
                        luid: format!("luid_0x{:08x}_0x{:08x}", d.AdapterLuid.HighPart, d.AdapterLuid.LowPart),
                        total: if shared { d.SharedSystemMemory } else { d.DedicatedVideoMemory } as u64,
                        shared,
                        nvidia: d.VendorId == 0x10DE,
                    }
                })
                .collect();
            all.sort_by_key(|a| (a.shared, std::cmp::Reverse(a.total)));
            Some(all)
        }
    }

    /// What the driver tells Task Manager, any maker's. None when it doesn't say.
    fn temperature(id: (i32, u32)) -> Option<f32> {
        use windows_sys::Wdk::Graphics::Direct3D::*;
        // SAFETY: the structures are the sizes told, and the adapter is closed again.
        unsafe {
            let mut open: D3DKMT_OPENADAPTERFROMLUID = std::mem::zeroed();
            (open.AdapterLuid.HighPart, open.AdapterLuid.LowPart) = id;
            if D3DKMTOpenAdapterFromLuid(&mut open) != 0 {
                return None;
            }
            let mut data: D3DKMT_ADAPTER_PERFDATA = std::mem::zeroed();
            let mut ask = D3DKMT_QUERYADAPTERINFO { hAdapter: open.hAdapter, Type: KMTQAITYPE_ADAPTERPERFDATA, pPrivateDriverData: (&mut data as *mut D3DKMT_ADAPTER_PERFDATA).cast(), PrivateDriverDataSize: size_of::<D3DKMT_ADAPTER_PERFDATA>() as u32 };
            let ok = D3DKMTQueryAdapterInfo(&mut ask) == 0;
            D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: open.hAdapter });
            // in tenths of a degree
            (ok && data.Temperature > 0).then(|| data.Temperature as f32 / 10.0)
        }
    }

    struct Counters {
        query: PDH_HQUERY,
        load: PDH_HCOUNTER,
        dedicated: PDH_HCOUNTER,
        shared: PDH_HCOUNTER,
    }

    impl Drop for Counters {
        fn drop(&mut self) {
            // SAFETY: opened in `new`, closed once.
            unsafe { PdhCloseQuery(self.query) };
        }
    }

    impl Counters {
        fn new() -> Option<Counters> {
            let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
            let mut c = Counters { query: std::ptr::null_mut(), load: std::ptr::null_mut(), dedicated: std::ptr::null_mut(), shared: std::ptr::null_mut() };
            // SAFETY: valid null-terminated strings and out-pointers.
            unsafe {
                if PdhOpenQueryW(std::ptr::null(), 0, &mut c.query) != 0 {
                    std::mem::forget(c);
                    return None;
                }
                let add = |path: &str, counter: &mut PDH_HCOUNTER| PdhAddEnglishCounterW(c.query, wide(path).as_ptr(), 0, counter) == 0;
                let ok = add(r"\GPU Engine(*)\Utilization Percentage", &mut c.load) && add(r"\GPU Adapter Memory(*)\Dedicated Usage", &mut c.dedicated) && add(r"\GPU Adapter Memory(*)\Shared Usage", &mut c.shared);
                ok.then_some(c)
            }
        }
    }

    /// A counter's current values by name (lower case).
    pub fn values(counter: PDH_HCOUNTER) -> Vec<(String, f64)> {
        let (mut size, mut n) = (0u32, 0u32);
        let mut buf: Vec<u64> = Vec::new();
        // the list may grow between two calls
        for _ in 0..4 {
            // SAFETY: the buffer is `size` bytes long and aligned for the items.
            let st = unsafe { PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE | PDH_FMT_NOCAP100, &mut size, &mut n, if buf.is_empty() { std::ptr::null_mut() } else { buf.as_mut_ptr().cast() }) };
            match st {
                0 if !buf.is_empty() => {
                    // SAFETY: PDH filled `n` items, whose names lie in the same buffer.
                    return unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>(), n as usize) }
                        .iter()
                        .filter(|i| i.FmtValue.CStatus <= 1)
                        .map(|i| unsafe {
                            let len = (0..512).take_while(|k| *i.szName.add(*k) != 0).count();
                            (String::from_utf16_lossy(std::slice::from_raw_parts(i.szName, len)).to_lowercase(), i.FmtValue.Anonymous.doubleValue)
                        })
                        .collect();
                }
                PDH_MORE_DATA => {
                    size += 4096;
                    buf = vec![0; size as usize / 8 + 1];
                }
                _ => break,
            }
        }
        Vec::new()
    }

    /// Asks in the background: opening the counters can take half a second.
    #[derive(Default)]
    pub struct Other {
        ask: Option<mpsc::Sender<bool>>,
        last: Arc<Mutex<Vec<GpuDevice>>>,
    }

    impl Other {
        /// The latest answer, while the next one is on its way.
        pub fn collect(&mut self, skip_nvidia: bool) -> Vec<GpuDevice> {
            let ask = self.ask.get_or_insert_with(|| {
                let (tx, rx) = mpsc::channel();
                let last = self.last.clone();
                std::thread::spawn(move || {
                    let mut reader = Reader::default();
                    while let Ok(skip) = rx.recv() {
                        while rx.try_recv().is_ok() {} // one answer for all that wait
                        let gpus = reader.collect(skip);
                        *last.lock().unwrap() = gpus;
                    }
                });
                tx
            });
            let _ = ask.send(skip_nvidia);
            self.last.lock().unwrap().clone()
        }
    }

    #[derive(Default)]
    pub struct Reader {
        gpu: Option<(Vec<Adapter>, Counters)>,
        tried: Option<Instant>,
    }

    impl Reader {
        pub fn collect(&mut self, skip_nvidia: bool) -> Vec<GpuDevice> {
            if self.gpu.is_none() && self.tried.is_none_or(|t| t.elapsed() >= Duration::from_secs(30)) {
                self.tried = Some(Instant::now());
                self.gpu = adapters().zip(Counters::new());
            }
            let Some((adapters, c)) = self.gpu.as_ref() else { return Vec::new() };
            // SAFETY: the query is open.
            if unsafe { PdhCollectQueryData(c.query) } != 0 {
                self.gpu = None; // e.g. the driver was replaced
                return Vec::new();
            }
            let (load, dedicated, shared) = (values(c.load), values(c.dedicated), values(c.shared));
            adapters
                .iter()
                .filter(|a| !(skip_nvidia && a.nvidia))
                .filter_map(|a| {
                    let memory: Vec<f64> = if a.shared { &shared } else { &dedicated }.iter().filter(|(n, _)| n.contains(&a.luid)).map(|m| m.1).collect();
                    let utilization = busiest(&load, &a.luid);
                    // no counters at all: a second listing of a card, e.g. for a virtual screen
                    (utilization.is_some() || !memory.is_empty()).then(|| GpuDevice {
                        name: a.name.clone(),
                        utilization,
                        mem_used: (!memory.is_empty()).then(|| memory.iter().sum::<f64>() as u64),
                        mem_total: Some(a.total).filter(|t| *t > 0),
                        temp: temperature(a.id),
                    })
                })
                .collect()
        }
    }

    /// Like Task Manager: the busiest part of the GPU (3D, video…), over all processes.
    pub fn busiest(values: &[(String, f64)], luid: &str) -> Option<f32> {
        let mut parts: HashMap<&str, f64> = HashMap::new();
        for (name, v) in values {
            if let Some(i) = name.find(luid) {
                *parts.entry(&name[i..]).or_default() += v;
            }
        }
        parts.into_values().max_by(f64::total_cmp).map(|v| v.clamp(0.0, 100.0) as f32)
    }
}

/// Linux: AMD reports load and memory. Intel only tells administrators, so just its name.
#[cfg(target_os = "linux")]
mod other {
    use super::GpuDevice;
    use std::path::Path;

    #[derive(Default)]
    pub struct Other;

    impl Other {
        pub fn collect(&mut self, _: bool) -> Vec<GpuDevice> {
            read(Path::new("/sys/class/drm"))
        }
    }

    pub fn read(drm: &Path) -> Vec<GpuDevice> {
        let cards = std::fs::read_dir(drm).into_iter().flatten().flatten().filter(|e| {
            // "card0", not its outputs "card0-DP-1"
            e.file_name().to_str().and_then(|n| n.strip_prefix("card")).is_some_and(|n| n.parse::<u32>().is_ok())
        });
        let mut all: Vec<GpuDevice> = cards
            .filter_map(|e| {
                let dir = e.path().join("device");
                let text = |f: &str| std::fs::read_to_string(dir.join(f)).ok().map(|s| s.trim().to_string());
                let maker = match text("vendor")?.as_str() {
                    "0x1002" => "AMD graphics",
                    "0x8086" => "Intel graphics",
                    _ => return None,
                };
                let number = |f: &str| text(f).and_then(|s| s.parse::<u64>().ok());
                Some(GpuDevice {
                    name: text("product_name").filter(|n| !n.is_empty()).unwrap_or(maker.into()),
                    utilization: number("gpu_busy_percent").map(|v| v.min(100) as f32),
                    mem_used: number("mem_info_vram_used"),
                    mem_total: number("mem_info_vram_total").filter(|v| *v > 0),
                    // thousandths of a degree
                    temp: std::fs::read_dir(dir.join("hwmon")).into_iter().flatten().flatten().find_map(|h| std::fs::read_to_string(h.path().join("temp1_input")).ok()?.trim().parse::<f32>().ok()).map(|v| v / 1000.0),
                })
            })
            .collect();
        // the card with the most memory first; the order folders are listed in isn't fixed
        all.sort_by(|a, b| b.mem_total.cmp(&a.mem_total).then(a.name.cmp(&b.name)));
        all
    }
}

/// macOS: what the graphics driver tells `ioreg`, asked in the background.
#[cfg(target_os = "macos")]
mod other {
    use super::GpuDevice;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    pub struct Other {
        last: Arc<Mutex<Vec<GpuDevice>>>,
    }

    impl Other {
        pub fn collect(&mut self, _: bool) -> Vec<GpuDevice> {
            // one question at a time: the thread holds the other reference
            if Arc::strong_count(&self.last) == 1 {
                let last = self.last.clone();
                std::thread::spawn(move || {
                    let out = std::process::Command::new("/usr/sbin/ioreg").args(["-r", "-d", "1", "-w", "0", "-c", "IOAccelerator"]).output();
                    let gpus = out.ok().map(|o| super::from_ioreg(&String::from_utf8_lossy(&o.stdout)));
                    *last.lock().unwrap() = gpus.unwrap_or_default();
                });
            }
            self.last.lock().unwrap().clone()
        }
    }
}

#[cfg(any(target_os = "macos", test))]
fn from_ioreg(text: &str) -> Vec<GpuDevice> {
    // one "+-o" entry per GPU
    text.split("+-o ").filter_map(ioreg_entry).collect()
}

#[cfg(any(target_os = "macos", test))]
fn ioreg_entry(text: &str) -> Option<GpuDevice> {
    let after = |key: &str| text.split_once(key).map(|(_, rest)| rest);
    let number = |key: &str| -> Option<u64> {
        let digits: String = after(key)?.chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse().ok()
    };
    let utilization = number("\"Device Utilization %\"=").map(|v| v.min(100) as f32);
    let name = after("\"model\" = ").and_then(|s| s.split('"').nth(1)).map(str::to_string);
    if utilization.is_none() && name.is_none() {
        return None;
    }
    // Apple's chips share the computer's memory: only what's in use means something
    Some(GpuDevice { name: name.unwrap_or("Graphics".into()), utilization, mem_used: number("\"In use system memory\"="), mem_total: None, temp: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_figures() {
        let text = r#"+-o AGXAcceleratorG13G  <class AGXAcceleratorG13G>
    {
      "model" = "Apple M1"
      "PerformanceStatistics" = {"In use system memory"=436207616,"Device Utilization %"=37,"Renderer Utilization %"=30}
    }"#;
        let g = &from_ioreg(text)[0];
        assert_eq!((g.name.as_str(), g.utilization, g.mem_used), ("Apple M1", Some(37.0), Some(436207616)));
        assert_eq!(from_ioreg(&format!("{text}\n{text}")).len(), 2);
        assert!(from_ioreg("").is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn load_is_the_busiest_part() {
        let v = [("pid_1_luid_0x0_0xa_phys_0_eng_0_engtype_3d", 20.0), ("pid_2_luid_0x0_0xa_phys_0_eng_0_engtype_3d", 15.0), ("pid_1_luid_0x0_0xa_phys_0_eng_1_engtype_copy", 30.0), ("pid_1_luid_0x0_0xb_phys_0_eng_0_engtype_3d", 90.0)];
        let v: Vec<(String, f64)> = v.iter().map(|(n, x)| (n.to_string(), *x)).collect();
        assert_eq!(other::busiest(&v, "luid_0x0_0xa"), Some(35.0));
        assert_eq!(other::busiest(&v, "luid_0x0_0xc"), None);
    }

    /// Prints this computer's figures from both sources side by side.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn compare_sources() {
        let (mut n, mut o) = (nvidia::Nvidia::default(), other::Other::default());
        for _ in 0..5 {
            let t = std::time::Instant::now();
            let g = o.collect(false);
            println!("{:?} in {:?}\n  driver: {:?}", g, t.elapsed(), n.collect());
            std::thread::sleep(std::time::Duration::from_millis(1000));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn amd_files() {
        let dir = std::env::temp_dir().join(format!("vantage-drm-{}", std::process::id()));
        let dev = dir.join("card1/device");
        std::fs::create_dir_all(&dev).unwrap();
        std::fs::create_dir_all(dir.join("card1-DP-1")).unwrap();
        for (f, v) in [("vendor", "0x1002\n"), ("gpu_busy_percent", "42\n"), ("mem_info_vram_used", "1000\n"), ("mem_info_vram_total", "8000\n")] {
            std::fs::write(dev.join(f), v).unwrap();
        }
        // a second one, built into the processor
        std::fs::create_dir_all(dir.join("card0/device")).unwrap();
        std::fs::write(dir.join("card0/device/vendor"), "0x8086\n").unwrap();
        let g = other::read(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!((g.len(), g[1].name.as_str(), g[1].utilization), (2, "Intel graphics", None));
        let g = &g[0];
        assert_eq!((g.name.as_str(), g.utilization, g.mem_used, g.mem_total), ("AMD graphics", Some(42.0), Some(1000), Some(8000)));
    }
}
