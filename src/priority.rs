//! Reading and changing a process's priority.

/// From most to least important.
pub const LEVELS: [&str; 5] = ["High", "Above normal", "Normal", "Below normal", "Low"];

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        GetPriorityClass, OpenProcess, SetPriorityClass, ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, HIGH_PRIORITY_CLASS, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION,
    };

    const CLASSES: [u32; 5] = [HIGH_PRIORITY_CLASS, ABOVE_NORMAL_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, IDLE_PRIORITY_CLASS];

    pub fn get(pid: u32) -> Option<usize> {
        // SAFETY: the handle is checked and closed.
        let class = unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let c = GetPriorityClass(h);
            CloseHandle(h);
            c
        };
        CLASSES.iter().position(|c| *c == class)
    }

    pub fn set(pid: u32, level: usize) -> bool {
        // SAFETY: the handle is checked and closed.
        unsafe {
            let h = OpenProcess(PROCESS_SET_INFORMATION, 0, pid);
            if h.is_null() {
                return false;
            }
            let ok = SetPriorityClass(h, CLASSES[level]) != 0;
            CloseHandle(h);
            ok
        }
    }
}

#[cfg(unix)]
mod imp {
    const NICE: [i32; 5] = [-10, -5, 0, 5, 15];

    pub fn get(pid: u32) -> Option<usize> {
        // SAFETY: a plain system call. An error reads as -1, close to normal.
        let nice = unsafe { libc::getpriority(libc::PRIO_PROCESS, pid as _) };
        (0..NICE.len()).min_by_key(|i| (NICE[*i] - nice).abs())
    }

    pub fn set(pid: u32, level: usize) -> bool {
        // SAFETY: a plain system call.
        let one = |id: u32| unsafe { libc::setpriority(libc::PRIO_PROCESS, id as _, NICE[level]) == 0 };
        let ok = one(pid);
        // Linux keeps a priority per thread
        #[cfg(target_os = "linux")]
        for t in std::fs::read_dir(format!("/proc/{pid}/task")).into_iter().flatten().flatten() {
            if let Some(id) = t.file_name().to_str().and_then(|s| s.parse().ok()) {
                one(id);
            }
        }
        ok
    }
}

pub use imp::{get, set};

#[test]
fn changes_a_childs_priority() {
    #[cfg(windows)]
    let mut child = std::process::Command::new("ping").args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
    #[cfg(unix)]
    let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
    let ok = set(child.id(), 4);
    let now = get(child.id());
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(ok);
    assert_eq!(now, Some(4));
}
