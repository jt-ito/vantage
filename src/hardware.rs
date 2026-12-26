//! What Task Manager says about each piece of hardware, asked of Windows
//! without administrator rights. Elsewhere the lists are empty.

use std::collections::HashMap;

pub type Facts = Vec<(&'static str, String)>;

/// One drive, network adapter or graphics card: what it is, and its figures.
#[derive(Clone, Default)]
pub struct Part {
    /// "NVMe SSD", "Integrated" and the like; empty when unknown.
    pub kind: String,
    /// Its model; empty when unknown.
    pub model: String,
    pub facts: Facts,
}

#[derive(Clone, Default)]
pub struct Snapshot {
    pub cpu: Facts,
    pub memory: Facts,
    /// "DDR4".
    pub memory_kind: String,
    /// By mount point, "C:\".
    pub disks: HashMap<String, Part>,
    /// By the adapter's name, "Ethernet".
    pub nets: HashMap<String, Part>,
    /// By the card's name.
    pub gpus: HashMap<String, Part>,
}

/// One memory slot's module, from the firmware's table.
#[derive(Debug, PartialEq)]
pub struct Module {
    pub kind: &'static str,
    pub form: &'static str,
    /// Transfers a second, in millions.
    pub speed: u16,
}

/// The firmware's (SMBIOS) table: how many slots there are and what is in them.
#[cfg(any(windows, test))]
fn slots(mut table: &[u8]) -> (usize, Vec<Module>) {
    let (mut count, mut modules) = (0, Vec::new());
    while table.len() >= 4 {
        let (kind, len) = (table[0], table[1] as usize);
        if len < 4 || len > table.len() || kind == 127 {
            break;
        }
        let s = &table[..len];
        let byte = |at: usize| s.get(at).copied().unwrap_or(0);
        let word = |at: usize| u16::from_le_bytes([byte(at), byte(at + 1)]);
        if kind == 16 {
            count += word(0x0D) as usize;
        }
        // a size of 0 is an empty slot
        if kind == 17 && word(0x0C) != 0 {
            modules.push(Module {
                kind: match byte(0x12) { 0x18 => "DDR3", 0x1A => "DDR4", 0x1B => "LPDDR", 0x1E => "LPDDR4", 0x22 => "DDR5", 0x23 => "LPDDR5", _ => "" },
                form: match byte(0x0E) { 0x09 => "DIMM", 0x0D => "SODIMM", 0x0B => "Soldered", _ => "" },
                speed: Some(word(0x20)).filter(|v| *v > 0).unwrap_or(word(0x15)),
            });
        }
        // the structure's strings follow it, ended by two zeros
        let Some(end) = table[len..].windows(2).position(|w| w == [0, 0]) else { break };
        table = &table[len + end + 2..];
    }
    (count, modules)
}

#[cfg(windows)]
mod imp {
    use super::{slots, Facts, Part, Snapshot};
    use crate::gpu::pdh_values;
    use crate::tree::fmt_size;
    use std::sync::{mpsc, Arc, Mutex};
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
    use windows_sys::Win32::System::Performance::{PdhAddEnglishCounterW, PdhCollectQueryData, PdhOpenQueryW, PDH_HCOUNTER, PDH_HQUERY};
    use windows_sys::Win32::System::IO::DeviceIoControl;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn text(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        // SAFETY: Windows hands out null-terminated strings.
        unsafe { String::from_utf16_lossy(std::slice::from_raw_parts(p, (0..4096).take_while(|i| *p.add(*i) != 0).count())) }
    }

    fn u32_at(b: &[u8], at: usize) -> u32 {
        b.get(at..at + 4).map_or(0, |s| u32::from_le_bytes(s.try_into().unwrap()))
    }

    /// A question to a drive; opened with no access, which needs no rights.
    fn ask(path: &str, code: u32, input: &[u8]) -> Option<Vec<u8>> {
        let mut out = vec![0u8; 1024];
        let mut n = 0u32;
        // SAFETY: buffers of the sizes told; the handle is closed.
        unsafe {
            let h = CreateFileW(wide(path).as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut());
            if h == INVALID_HANDLE_VALUE {
                return None;
            }
            let ok = DeviceIoControl(h, code, input.as_ptr().cast(), input.len() as u32, out.as_mut_ptr().cast(), out.len() as u32, &mut n, std::ptr::null_mut());
            CloseHandle(h);
            (ok != 0).then(|| {
                out.truncate(n as usize);
                out
            })
        }
    }

    struct Disk {
        number: u32,
        part: Part,
    }

    /// The drive behind "C:\".
    fn disk(mount: &str) -> Option<Disk> {
        const DEVICE_NUMBER: u32 = 0x002D_1080;
        const QUERY_PROPERTY: u32 = 0x002D_1400;
        const GEOMETRY: u32 = 0x0007_00A0;
        let volume = format!(r"\\.\{}", mount.trim_end_matches('\\'));
        let number = u32_at(&ask(&volume, DEVICE_NUMBER, &[])?, 4);
        let drive = format!(r"\\.\PhysicalDrive{number}");
        let property = |id: u32| {
            let mut q = [0u8; 12];
            q[..4].copy_from_slice(&id.to_le_bytes());
            ask(&drive, QUERY_PROPERTY, &q)
        };
        let d = property(0)?;
        let string = |at: usize| {
            let from = u32_at(&d, at) as usize;
            d.get(from..).filter(|_| from > 0).map_or(String::new(), |s| String::from_utf8_lossy(&s[..s.iter().position(|c| *c == 0).unwrap_or(s.len())]).trim().to_string())
        };
        let model = format!("{} {}", string(12), string(16)).trim().to_string();
        // whether it has heads that must travel
        let spins = property(7).and_then(|s| s.get(8).map(|b| *b != 0));
        let bus = match u32_at(&d, 28) { 7 => "USB", 8 => "RAID", 10 => "SAS", 11 => "SATA", 12 => "SD card", 13 => "MMC", 14 | 15 => "Virtual", 17 => "NVMe", _ => "" };
        let medium = match spins { Some(true) => "HDD", Some(false) => "SSD", None => "" };
        let kind = match (bus, medium) { ("NVMe", _) => "NVMe SSD".to_string(), _ => format!("{bus} {medium}").trim().to_string() };
        let mut facts: Facts = vec![("Type", if kind.is_empty() { "Unknown".into() } else { kind.clone() }), ("Disk number", number.to_string())];
        if let Some(size) = ask(&drive, GEOMETRY, &[]).and_then(|g| Some(u64::from_le_bytes(g.get(24..32)?.try_into().ok()?))) {
            facts.push(("Drive size", fmt_size(size)));
        }
        let system = std::env::var("SystemDrive").unwrap_or_default();
        facts.push(("System disk", yes(mount.starts_with(&system))));
        facts.push(("Page file", yes(page_files().iter().any(|f| f.to_uppercase().contains(&mount.to_uppercase())))));
        Some(Disk { number, part: Part { kind, model, facts } })
    }

    fn yes(b: bool) -> String {
        if b { "Yes" } else { "No" }.into()
    }

    fn page_files() -> Vec<String> {
        winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
            .open_subkey(r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management")
            .and_then(|k| k.get_value("ExistingPageFiles"))
            .unwrap_or_default()
    }

    fn base_mhz() -> u32 {
        winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE).open_subkey(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0").and_then(|k| k.get_value("~MHz")).unwrap_or(0)
    }

    /// Sockets, cores and caches: figures that don't change.
    fn processor() -> Facts {
        use windows_sys::Win32::System::SystemInformation::{GetLogicalProcessorInformationEx, RelationAll};
        use windows_sys::Win32::System::Threading::IsProcessorFeaturePresent;
        let mut size = 0u32;
        // SAFETY: first asks the size, then fills a buffer of it.
        let buf = unsafe {
            GetLogicalProcessorInformationEx(RelationAll, std::ptr::null_mut(), &mut size);
            let mut buf = vec![0u64; size as usize / 8 + 1];
            if GetLogicalProcessorInformationEx(RelationAll, buf.as_mut_ptr().cast(), &mut size) == 0 {
                return Vec::new();
            }
            std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), size as usize).to_vec()
        };
        let (mut cores, mut sockets, mut cache) = (0, 0, [0u64; 3]);
        let mut at = 0;
        while at + 8 <= buf.len() {
            let len = u32_at(&buf, at + 4) as usize;
            if len == 0 {
                break;
            }
            match u32_at(&buf, at) {
                0 => cores += 1,
                3 => sockets += 1,
                2 => {
                    if let Some(c) = cache.get_mut((buf[at + 8] as usize).wrapping_sub(1)) {
                        *c += u32_at(&buf, at + 12) as u64;
                    }
                }
                _ => {}
            }
            at += len;
        }
        // with Hyper-V running the firmware flag reads off, though it is on
        // SAFETY: plain questions to the processor.
        let virtualization = unsafe { IsProcessorFeaturePresent(21) } != 0 || (std::arch::x86_64::__cpuid(1).ecx >> 31) & 1 == 1;
        let binary = |b: u64| if b >= 1 << 20 { format!("{:.1} MB", b as f64 / 1048576.0) } else { format!("{} KB", b / 1024) };
        vec![
            ("Base speed", format!("{:.2} GHz", base_mhz() as f64 / 1000.0)),
            ("Sockets", sockets.to_string()),
            ("Cores", cores.to_string()),
            ("Virtualization", if virtualization { "Enabled" } else { "Disabled" }.into()),
            ("L1 cache", binary(cache[0])),
            ("L2 cache", binary(cache[1])),
            ("L3 cache", binary(cache[2])),
        ]
    }

    /// Slots, speed and what the hardware keeps to itself; and "DDR4".
    fn modules() -> (Facts, String) {
        use windows_sys::Win32::System::SystemInformation::{GetPhysicallyInstalledSystemMemory, GetSystemFirmwareTable, GlobalMemoryStatusEx, MEMORYSTATUSEX};
        const RSMB: u32 = 0x5253_4D42;
        let mut facts = Facts::new();
        let mut kind = String::new();
        // SAFETY: buffers of the sizes told.
        unsafe {
            let size = GetSystemFirmwareTable(RSMB, 0, std::ptr::null_mut(), 0);
            let mut buf = vec![0u8; size as usize];
            if size > 8 && GetSystemFirmwareTable(RSMB, 0, buf.as_mut_ptr(), size) == size {
                let (count, modules) = slots(&buf[8..]);
                if let Some(m) = modules.first() {
                    kind = m.kind.into();
                    facts.push(("Speed", format!("{} MT/s", modules.iter().map(|m| m.speed).min().unwrap_or(0))));
                    facts.push(("Slots used", format!("{} of {}", modules.len(), count.max(modules.len()))));
                    if !m.form.is_empty() {
                        facts.push(("Form factor", m.form.into()));
                    }
                }
            }
            let (mut installed_kb, mut status) = (0u64, std::mem::zeroed::<MEMORYSTATUSEX>());
            status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
            if GetPhysicallyInstalledSystemMemory(&mut installed_kb) != 0 && GlobalMemoryStatusEx(&mut status) != 0 {
                facts.push(("Hardware reserved", fmt_size((installed_kb * 1024).saturating_sub(status.ullTotalPhys))));
            }
        }
        (facts, kind)
    }

    /// Commit, cache, kernel pools, threads and handles, as they are now.
    fn now(cpu: &mut Facts, memory: &mut Facts) {
        use windows_sys::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
        // SAFETY: a structure of the size told.
        let p = unsafe {
            let mut p: PERFORMANCE_INFORMATION = std::mem::zeroed();
            if GetPerformanceInfo(&mut p, size_of::<PERFORMANCE_INFORMATION>() as u32) == 0 {
                return;
            }
            p
        };
        let pages = |n: usize| fmt_size(n as u64 * p.PageSize as u64);
        cpu.extend([("Threads", p.ThreadCount.to_string()), ("Handles", p.HandleCount.to_string())]);
        memory.extend([
            ("Committed", format!("{} of {}", pages(p.CommitTotal), pages(p.CommitLimit))),
            ("Cached", pages(p.SystemCache)),
            ("Paged pool", pages(p.KernelPaged)),
            ("Non-paged pool", pages(p.KernelNonpaged)),
        ]);
    }

    struct Card {
        name: String,
        luid: String,
        dedicated: u64,
        shared: u64,
        part: Part,
    }

    /// Where the card sits, as the driver stack knows it.
    fn location(luid: (i32, u32)) -> Option<String> {
        use windows_sys::Wdk::Graphics::Direct3D::*;
        // SAFETY: the structures are the sizes told, and the adapter is closed again.
        unsafe {
            let mut open: D3DKMT_OPENADAPTERFROMLUID = std::mem::zeroed();
            (open.AdapterLuid.HighPart, open.AdapterLuid.LowPart) = luid;
            if D3DKMTOpenAdapterFromLuid(&mut open) != 0 {
                return None;
            }
            let mut at = [0u32; 3];
            let mut q = D3DKMT_QUERYADAPTERINFO { hAdapter: open.hAdapter, Type: KMTQAITYPE_ADAPTERADDRESS, pPrivateDriverData: at.as_mut_ptr().cast(), PrivateDriverDataSize: 12 };
            let ok = D3DKMTQueryAdapterInfo(&mut q) == 0;
            D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: open.hAdapter });
            (ok && at[0] != u32::MAX).then(|| format!("Bus {}, device {}, function {}", at[0], at[1], at[2]))
        }
    }

    /// The driver's version and date, from the display adapters' registry class.
    fn driver(name: &str) -> Facts {
        let class = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE).open_subkey(r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}");
        let Ok(class) = class else { return Vec::new() };
        let key = class.enum_keys().flatten().filter_map(|k| class.open_subkey(k).ok()).find(|k| k.get_value::<String, _>("DriverDesc").is_ok_and(|d| d == name));
        let Some(key) = key else { return Vec::new() };
        let get = |v: &str| key.get_value::<String, _>(v).ok();
        [get("DriverVersion").map(|v| ("Driver version", v)), get("DriverDate").map(|v| ("Driver date", v))].into_iter().flatten().collect()
    }

    fn cards() -> Vec<Card> {
        use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE};
        // SAFETY: plain calls on COM objects the wrapper owns.
        let all: Vec<_> = unsafe {
            let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return Vec::new() };
            (0..16).map_while(|i| factory.EnumAdapters1(i).ok()).filter_map(|a| a.GetDesc1().ok()).filter(|d| d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0).collect()
        };
        all.into_iter()
            .map(|d| {
                let name = String::from_utf16_lossy(&d.Description).trim_end_matches('\0').trim().to_string();
                let (high, low) = (d.AdapterLuid.HighPart, d.AdapterLuid.LowPart);
                let kind = if d.DedicatedVideoMemory < 512 << 20 { "Integrated" } else { "Dedicated" }.to_string();
                let mut facts: Facts = vec![("Type", kind.clone())];
                facts.extend(driver(&name));
                facts.extend(location((high, low)).map(|l| ("Location", l)));
                Card {
                    luid: format!("luid_0x{high:08x}_0x{low:08x}"),
                    dedicated: d.DedicatedVideoMemory as u64,
                    shared: d.SharedSystemMemory as u64,
                    part: Part { kind, model: name.clone(), facts },
                    name,
                }
            })
            .collect()
    }

    /// Figures that only Windows' performance counters have. Rates need two looks.
    struct Counters {
        query: PDH_HQUERY,
        speed: PDH_HCOUNTER,
        idle: PDH_HCOUNTER,
        response: PDH_HCOUNTER,
        engines: PDH_HCOUNTER,
        dedicated: PDH_HCOUNTER,
        shared: PDH_HCOUNTER,
    }

    impl Counters {
        fn new() -> Option<Counters> {
            let null = std::ptr::null_mut();
            let mut c = Counters { query: null, speed: null, idle: null, response: null, engines: null, dedicated: null, shared: null };
            // SAFETY: valid strings and out-pointers; open for as long as the thread.
            unsafe {
                if PdhOpenQueryW(std::ptr::null(), 0, &mut c.query) != 0 {
                    return None;
                }
                // a counter this Windows lacks just stays empty
                let add = |path: &str, counter: &mut PDH_HCOUNTER| {
                    PdhAddEnglishCounterW(c.query, wide(path).as_ptr(), 0, counter);
                };
                add(r"\Processor Information(*)\% Processor Performance", &mut c.speed);
                add(r"\PhysicalDisk(*)\% Idle Time", &mut c.idle);
                add(r"\PhysicalDisk(*)\Avg. Disk sec/Transfer", &mut c.response);
                add(r"\GPU Engine(*)\Utilization Percentage", &mut c.engines);
                add(r"\GPU Adapter Memory(*)\Dedicated Usage", &mut c.dedicated);
                add(r"\GPU Adapter Memory(*)\Shared Usage", &mut c.shared);
            }
            Some(c)
        }
    }

    #[derive(Default)]
    struct Reader {
        counters: Option<Counters>,
        fixed: Option<(Facts, (Facts, String), Vec<Card>)>,
        disks: std::collections::HashMap<String, Option<(u32, Part)>>,
    }

    impl Reader {
        fn read(&mut self, mounts: &[String]) -> Snapshot {
            if self.fixed.is_none() {
                self.counters = Counters::new();
                self.fixed = Some((processor(), modules(), cards()));
            }
            let (cpu, (memory, memory_kind), cards) = self.fixed.as_ref().unwrap();
            let mut s = Snapshot { cpu: cpu.clone(), memory: memory.clone(), memory_kind: memory_kind.clone(), ..Default::default() };
            now(&mut s.cpu, &mut s.memory);
            // SAFETY: the query is open.
            let counters = self.counters.as_ref().filter(|c| unsafe { PdhCollectQueryData(c.query) } == 0);
            let values = |pick: fn(&Counters) -> PDH_HCOUNTER| counters.map_or_else(Vec::new, |c| pdh_values(pick(c)));
            if let Some((_, percent)) = values(|c| c.speed).iter().find(|v| v.0 == "_total") {
                s.cpu.insert(0, ("Speed", format!("{:.2} GHz", base_mhz() as f64 * percent / 100_000.0)));
            }
            let (idle, response) = (values(|c| c.idle), values(|c| c.response));
            for mount in mounts {
                let found = self.disks.entry(mount.clone()).or_insert_with(|| disk(mount).map(|d| (d.number, d.part)));
                let Some((number, part)) = found else { continue };
                let mut part = part.clone();
                // the counters call it "0 d:"
                let of = |v: &[(String, f64)]| v.iter().find(|v| v.0.split(' ').next() == Some(&number.to_string())).map(|v| v.1);
                if let Some(v) = of(&idle) {
                    part.facts.insert(0, ("Active time", format!("{:.0}%", (100.0 - v).clamp(0.0, 100.0))));
                }
                if let Some(v) = of(&response) {
                    part.facts.insert(1, ("Response time", format!("{:.1} ms", v * 1000.0)));
                }
                s.disks.insert(mount.clone(), part);
            }
            let (engines, dedicated, shared) = (values(|c| c.engines), values(|c| c.dedicated), values(|c| c.shared));
            for card in cards {
                let mut part = card.part.clone();
                let used = |v: &[(String, f64)]| v.iter().filter(|v| v.0.contains(&card.luid)).map(|v| v.1).sum::<f64>() as u64;
                if counters.is_some() {
                    let mut facts: Facts = [("3D", "engtype_3d"), ("Copy", "engtype_copy"), ("Video encode", "engtype_videoencode"), ("Video decode", "engtype_videodecode")]
                        .into_iter()
                        .map(|(label, kind)| {
                            let load: f64 = engines.iter().filter(|v| v.0.contains(&card.luid) && v.0.ends_with(kind)).map(|v| v.1).sum();
                            (label, format!("{:.0}%", load.clamp(0.0, 100.0)))
                        })
                        .collect();
                    facts.push(("Dedicated memory", format!("{} of {}", fmt_size(used(&dedicated)), fmt_size(card.dedicated))));
                    facts.push(("Shared memory", format!("{} of {}", fmt_size(used(&shared)), fmt_size(card.shared))));
                    facts.append(&mut part.facts);
                    part.facts = facts;
                }
                s.gpus.insert(card.name.clone(), part);
            }
            s.nets = adapters();
            s
        }
    }

    /// Each network adapter's description, addresses and speed.
    fn adapters() -> std::collections::HashMap<String, Part> {
        use windows_sys::Win32::NetworkManagement::IpHelper::{GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH};
        let mut found = std::collections::HashMap::new();
        let mut size = 32 * 1024u32;
        let mut buf = vec![0u64; size as usize / 8];
        for _ in 0..3 {
            // SAFETY: an aligned buffer of `size` bytes.
            match unsafe { GetAdaptersAddresses(0, 0, std::ptr::null(), buf.as_mut_ptr().cast(), &mut size) } {
                0 => break,
                111 => buf = vec![0; size as usize / 8 + 1],
                _ => return found,
            }
        }
        let mut next = buf.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: a list Windows built inside the buffer.
        while let Some(a) = unsafe { next.as_ref() } {
            next = a.Next;
            let (mut v4, mut v6) = (None, None);
            let mut address = a.FirstUnicastAddress;
            // SAFETY: as above; the address family says how long each one is.
            while let Some(u) = unsafe { address.as_ref() } {
                address = u.Next;
                let p = u.Address.lpSockaddr.cast::<u8>();
                unsafe {
                    match (*u.Address.lpSockaddr).sa_family {
                        2 => v4 = v4.or(Some(std::net::Ipv4Addr::from(*p.add(4).cast::<[u8; 4]>()).to_string())),
                        23 => v6 = v6.or(Some(std::net::Ipv6Addr::from(*p.add(8).cast::<[u8; 16]>()).to_string())),
                        _ => {}
                    }
                }
            }
            let kind = match a.IfType { 6 => "Ethernet", 71 => "Wi-Fi", 243 | 244 => "Mobile", 24 => "Loopback", 131 => "Tunnel", _ => "" }.to_string();
            let suffix = text(a.DnsSuffix);
            let speed = a.TransmitLinkSpeed;
            let mut facts: Facts = vec![("Connection type", if kind.is_empty() { "Other".into() } else { kind.clone() })];
            if speed > 0 && speed != u64::MAX {
                facts.push(("Link speed", if speed >= 1_000_000_000 { format!("{} Gbps", speed as f64 / 1e9) } else { format!("{:.0} Mbps", speed as f64 / 1e6) }));
            }
            facts.push(("DNS name", if suffix.is_empty() { "—".into() } else { suffix }));
            facts.push(("IPv4 address", v4.unwrap_or("—".into())));
            facts.push(("IPv6 address", v6.unwrap_or("—".into())));
            found.insert(text(a.FriendlyName), Part { kind, model: text(a.Description), facts });
        }
        found
    }

    /// Asks in the background: the first answers can take a moment.
    #[derive(Default)]
    pub struct Hardware {
        ask: Option<mpsc::Sender<Vec<String>>>,
        last: Arc<Mutex<Snapshot>>,
    }

    impl Hardware {
        /// The latest answer, while the next one is on its way.
        pub fn collect(&mut self, mounts: Vec<String>) -> Snapshot {
            let tx = self.ask.get_or_insert_with(|| {
                let (tx, rx) = mpsc::channel::<Vec<String>>();
                let last = self.last.clone();
                std::thread::spawn(move || {
                    let mut reader = Reader::default();
                    while let Ok(mut mounts) = rx.recv() {
                        while let Ok(later) = rx.try_recv() {
                            mounts = later;
                        }
                        let s = reader.read(&mounts);
                        *last.lock().unwrap() = s;
                    }
                });
                tx
            });
            let _ = tx.send(mounts);
            self.last.lock().unwrap().clone()
        }
    }

    #[cfg(test)]
    mod tests {
        /// Prints what this computer answers, to hold against Task Manager.
        #[test]
        #[ignore]
        fn this_computer() {
            let mut r = super::Reader::default();
            let mounts: Vec<String> = vec![r"C:\".into(), r"D:\".into()];
            r.read(&mounts);
            std::thread::sleep(std::time::Duration::from_secs(1));
            let s = r.read(&mounts);
            println!("cpu {:?}\nmemory {} {:?}", s.cpu, s.memory_kind, s.memory);
            for (title, parts) in [("disk", &s.disks), ("net", &s.nets), ("gpu", &s.gpus)] {
                for (name, p) in parts {
                    println!("{title} {name} | {} | {} | {:?}", p.model, p.kind, p.facts);
                }
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    #[derive(Default)]
    pub struct Hardware;

    impl Hardware {
        pub fn collect(&mut self, _: Vec<String>) -> super::Snapshot {
            Default::default()
        }
    }
}

pub use imp::Hardware;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_memory_slots() {
        let structure = |kind: u8, len: u8, set: &[(usize, u8)]| {
            let mut s = vec![0u8; len as usize];
            (s[0], s[1]) = (kind, len);
            for (at, v) in set {
                s[*at] = *v;
            }
            s.extend([b'x', 0, 0]);
            s
        };
        // four slots; one holds a 3200 DDR4 DIMM, one is empty
        let mut table = structure(16, 0x17, &[(0x0D, 4)]);
        table.extend(structure(17, 0x28, &[(0x0D, 0x40), (0x0E, 0x09), (0x12, 0x1A), (0x20, 0x80), (0x21, 0x0C)]));
        table.extend(structure(17, 0x28, &[]));
        assert_eq!(slots(&table), (4, vec![Module { kind: "DDR4", form: "DIMM", speed: 3200 }]));
        assert_eq!(slots(&[17, 200, 0, 0]), (0, vec![]));
    }
}
