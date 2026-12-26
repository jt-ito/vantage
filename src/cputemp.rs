//! The processor's temperature on Windows (Intel). Only a driver may read it, so
//! this borrows PawnIO when it is installed: an elevated copy of this program
//! (`--temps`) reads the sensor and writes it to a file until the app closes.

#[cfg(windows)]
mod imp {
    use std::io::{Seek, SeekFrom, Write};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    use windows_sys::core::HRESULT;
    use windows_sys::Win32::Foundation::HANDLE;

    /// Signed by PawnIO's maker (LGPL, see assets/pawnio). We only read with it.
    const MODULE: &[u8] = include_bytes!("../assets/pawnio/IntelMSR.bin");
    const TEMPERATURE_TARGET: u64 = 0x1A2;
    const PACKAGE_THERM_STATUS: u64 = 0x1B1;
    const EVERY: Duration = Duration::from_secs(2);

    fn library() -> Option<PathBuf> {
        // only from Program Files, which takes an administrator to write to
        Some(PathBuf::from(std::env::var_os("ProgramFiles")?).join(r"PawnIO\PawnIOLib.dll")).filter(|p| p.is_file())
    }

    pub fn available() -> bool {
        library().is_some()
    }

    /// Degrees from the two registers: how far below the limit the package is.
    pub fn celsius(target: u64, status: u64) -> Option<f32> {
        let (limit, below) = ((target >> 16) & 0xFF, (status >> 16) & 0x7F);
        (limit > below && below > 0).then(|| (limit - below) as f32)
    }

    type Open = unsafe extern "system" fn(*mut HANDLE) -> HRESULT;
    type Load = unsafe extern "system" fn(HANDLE, *const u8, usize) -> HRESULT;
    type Execute = unsafe extern "system" fn(HANDLE, *const u8, *const u64, usize, *mut u64, usize, *mut usize) -> HRESULT;

    /// PawnIO with the module loaded; the process's end closes it.
    struct Sensor {
        handle: HANDLE,
        execute: Execute,
    }

    impl Sensor {
        fn new() -> Result<Sensor, String> {
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
            let path = library().ok_or("PawnIO is not installed.")?;
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            // SAFETY: a null-terminated path; the functions have the types of PawnIOLib.h.
            unsafe {
                let dll = LoadLibraryW(wide.as_ptr());
                let find = |name: &[u8]| GetProcAddress(dll, name.as_ptr()).ok_or("This PawnIO is not one Vantage understands.");
                if dll.is_null() {
                    return Err("PawnIO could not be loaded.".into());
                }
                let open: Open = std::mem::transmute(find(b"pawnio_open\0")?);
                let load: Load = std::mem::transmute(find(b"pawnio_load\0")?);
                let execute: Execute = std::mem::transmute(find(b"pawnio_execute\0")?);
                let mut handle: HANDLE = std::ptr::null_mut();
                if open(&mut handle) < 0 {
                    return Err("PawnIO's driver did not answer.".into());
                }
                if load(handle, MODULE.as_ptr(), MODULE.len()) < 0 {
                    return Err("PawnIO refused the module. It may need updating, or the processor is not Intel.".into());
                }
                Ok(Sensor { handle, execute })
            }
        }

        fn read(&self, register: u64) -> Option<u64> {
            let (mut value, mut n) = (0u64, 0usize);
            // SAFETY: one number in, one out, as the module asks.
            let st = unsafe { (self.execute)(self.handle, b"ioctl_read_msr\0".as_ptr(), &register, 1, &mut value, 1, &mut n) };
            (st >= 0 && n == 1).then_some(value)
        }

        fn temperature(&self) -> Option<f32> {
            celsius(self.read(TEMPERATURE_TARGET)?, self.read(PACKAGE_THERM_STATUS)?)
        }
    }

    fn hex(s: &str) -> String {
        s.bytes().map(|b| format!("{b:02x}")).collect()
    }

    fn unhex(s: &str) -> Option<String> {
        let b: Option<Vec<u8>> = s.as_bytes().chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()).collect();
        String::from_utf8(b?).ok()
    }

    /// The administrator's half: `vantage --temps <hex of "app's pid|output file">`.
    pub fn elevated_main(arg: Option<&str>) -> i32 {
        use windows_sys::Win32::Foundation::WAIT_TIMEOUT;
        use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject};
        const SYNCHRONIZE: u32 = 0x0010_0000;
        let Some(request) = arg.and_then(unhex) else { return 2 };
        let Some((pid, path)) = request.split_once('|').and_then(|(p, f)| Some((p.parse::<u32>().ok()?, f))) else { return 2 };
        // SAFETY: only asks to be told when the app ends.
        let app = unsafe { OpenProcess(SYNCHRONIZE, 0, pid) };
        if app.is_null() {
            return 2;
        }
        // only ever a new file: an administrator must not overwrite one a user points at
        let Ok(mut out) = std::fs::OpenOptions::new().write(true).create_new(true).open(path) else { return 3 };
        let mut say = |text: String| out.seek(SeekFrom::Start(0)).and_then(|_| out.write_all(text.as_bytes())).and_then(|_| out.set_len(text.len() as u64)).is_ok();
        let sensor = match Sensor::new() {
            Ok(s) => s,
            Err(e) => {
                say(format!("E {e}\n"));
                return 1;
            }
        };
        loop {
            let ok = match sensor.temperature() {
                Some(c) => say(format!("{c}\n")),
                None => say("E The processor gave no temperature.\n".into()),
            };
            // SAFETY: the handle is open.
            if !ok || unsafe { WaitForSingleObject(app, EVERY.as_millis() as u32) } != WAIT_TIMEOUT {
                break;
            }
        }
        drop(out);
        let _ = std::fs::remove_file(path);
        0
    }

    #[derive(Clone, Default)]
    pub enum State {
        #[default]
        Off,
        /// Waiting for the permission prompt and the first reading.
        Asking,
        On(f32),
        Failed(String),
    }

    /// The app's half.
    #[derive(Default)]
    pub struct CpuTemp(Arc<Mutex<State>>);

    impl CpuTemp {
        pub fn state(&self) -> State {
            self.0.lock().unwrap().clone()
        }

        /// Asks for administrator rights, then keeps the latest reading.
        pub fn start(&self) {
            let state = self.0.clone();
            *state.lock().unwrap() = State::Asking;
            std::thread::spawn(move || {
                if let Err(e) = follow(&state) {
                    *state.lock().unwrap() = State::Failed(e);
                }
            });
        }
    }

    fn follow(state: &Mutex<State>) -> Result<(), String> {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let out = std::env::temp_dir().join(format!("vantage-temps-{}-{stamp}.txt", std::process::id()));
        crate::taskmgr::launch_elevated("--temps", &hex(&format!("{}|{}", std::process::id(), out.display())))?;
        let started = Instant::now();
        loop {
            std::thread::sleep(Duration::from_secs(1));
            // the helper rewrites it every two seconds: an old one means it has gone
            let age = std::fs::metadata(&out).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
            match age {
                Some(age) if age < EVERY * 5 => {}
                None if started.elapsed() < Duration::from_secs(15) => continue,
                _ => return Err("The temperature reader stopped.".into()),
            }
            let text = std::fs::read_to_string(&out).unwrap_or_default();
            // caught half written: the next look will do
            let Some(line) = text.strip_suffix('\n') else { continue };
            if let Some(e) = line.strip_prefix("E ") {
                return Err(e.to_string());
            }
            if let Ok(c) = line.parse() {
                *state.lock().unwrap() = State::On(c);
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    #[derive(Clone, Default)]
    pub enum State {
        #[default]
        Off,
        Asking,
        On(f32),
        Failed(String),
    }

    #[derive(Default)]
    pub struct CpuTemp;

    impl CpuTemp {
        pub fn state(&self) -> State {
            State::Off
        }
        pub fn start(&self) {}
    }

    pub fn available() -> bool {
        false
    }

    pub fn elevated_main(_: Option<&str>) -> i32 {
        2
    }
}

pub use imp::*;

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn degrees_from_the_registers() {
        // a limit of 100, and 63 below it
        assert_eq!(super::celsius(100 << 16, 63 << 16), Some(37.0));
        assert_eq!(super::celsius(0, 63 << 16), None);
        assert_eq!(super::celsius(100 << 16, 0), None);
    }
}
