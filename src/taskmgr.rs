//! Optional "open Vantage instead of Task Manager" (Windows only).
//!
//! Ctrl+Shift+Esc is reserved by Windows, so it cannot be registered as a hotkey. Instead the
//! `Debugger` value under Image File Execution Options for `taskmgr.exe` makes Windows start
//! this program whenever Task Manager is launched (the same method Process Explorer uses).
//! Writing it needs administrator rights, so the toggle re-runs this exe elevated with
//! `--taskmgr on|off` (Windows shows its UAC prompt).

use std::path::Path;

/// Whether this process was started by Windows in place of taskmgr.exe, and the remaining args.
/// Windows passes the original command line (starting with the taskmgr.exe path) to the debugger.
pub fn split_launch(args: Vec<String>) -> (Vec<String>, bool) {
    let via = args.first().is_some_and(|a| a.trim_matches('"').to_ascii_lowercase().ends_with("taskmgr.exe"));
    if via {
        (Vec::new(), true)
    } else {
        (args, false)
    }
}

#[cfg(windows)]
mod imp {
    use std::path::Path;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    const KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\taskmgr.exe";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// The current `Debugger` value for taskmgr.exe, if any (readable without admin rights).
    pub fn debugger() -> Option<String> {
        unsafe {
            let mut h: HKEY = null_mut();
            if RegOpenKeyExW(HKEY_LOCAL_MACHINE, wide(KEY).as_ptr(), 0, KEY_READ | KEY_WOW64_64KEY, &mut h) != 0 {
                return None;
            }
            let name = wide("Debugger");
            let mut bytes = 0u32;
            let mut out = None;
            if RegQueryValueExW(h, name.as_ptr(), null(), null_mut(), null_mut(), &mut bytes) == 0 && bytes >= 2 {
                let mut buf = vec![0u16; bytes as usize / 2 + 1];
                let mut got = bytes;
                if RegQueryValueExW(h, name.as_ptr(), null(), null_mut(), buf.as_mut_ptr().cast(), &mut got) == 0 {
                    let s = String::from_utf16_lossy(&buf[..(got as usize / 2).min(buf.len())]);
                    out = Some(s.trim_end_matches('\0').to_string());
                }
            }
            RegCloseKey(h);
            out.filter(|s| !s.is_empty())
        }
    }

    /// Needs administrator rights.
    pub fn set(exe: &Path) -> Result<(), String> {
        let value = wide(&format!("\"{}\"", exe.display()));
        unsafe {
            let mut h: HKEY = null_mut();
            let err = RegCreateKeyExW(HKEY_LOCAL_MACHINE, wide(KEY).as_ptr(), 0, null(), REG_OPTION_NON_VOLATILE, KEY_WRITE | KEY_WOW64_64KEY, null(), &mut h, null_mut());
            if err != 0 {
                return Err(format!("could not open the registry key (error {err})"));
            }
            let err = RegSetValueExW(h, wide("Debugger").as_ptr(), 0, REG_SZ, value.as_ptr().cast(), (value.len() * 2) as u32);
            RegCloseKey(h);
            if err != 0 {
                return Err(format!("could not write the registry value (error {err})"));
            }
        }
        Ok(())
    }

    /// Needs administrator rights. Only removes the `Debugger` value, nothing else.
    pub fn clear() -> Result<(), String> {
        unsafe {
            let mut h: HKEY = null_mut();
            let err = RegOpenKeyExW(HKEY_LOCAL_MACHINE, wide(KEY).as_ptr(), 0, KEY_WRITE | KEY_WOW64_64KEY, &mut h);
            if err != 0 {
                return Ok(()); // key absent: already off
            }
            let err = RegDeleteValueW(h, wide("Debugger").as_ptr());
            RegCloseKey(h);
            if err != 0 && err != 2 {
                return Err(format!("could not remove the registry value (error {err})"));
            }
        }
        Ok(())
    }

    /// Bring an already-running window to the front, like Task Manager's single window.
    /// Only a window of this very program counts (others can have the same title), and
    /// not one that hangs: a fresh one is more use then.
    pub fn focus_existing() -> bool {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION};
        use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetWindowThreadProcessId, IsHungAppWindow, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE};
        let Ok(me) = std::env::current_exe() else { return false };
        let title = wide("Vantage");
        let mut h = null_mut();
        // SAFETY: valid null-terminated strings and out-pointers; the process handle is closed.
        unsafe {
            loop {
                h = FindWindowExW(null_mut(), h, null(), title.as_ptr());
                if h.is_null() {
                    return false;
                }
                let mut pid = 0;
                GetWindowThreadProcessId(h, &mut pid);
                let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                if p.is_null() {
                    continue;
                }
                let mut buf = [0u16; 1024];
                let mut len = buf.len() as u32;
                let ok = QueryFullProcessImageNameW(p, 0, buf.as_mut_ptr(), &mut len) != 0;
                CloseHandle(p);
                let same = ok && String::from_utf16_lossy(&buf[..len as usize]).to_lowercase() == me.to_string_lossy().to_lowercase();
                if same && IsHungAppWindow(h) == 0 {
                    if IsIconic(h) != 0 {
                        ShowWindow(h, SW_RESTORE);
                    }
                    SetForegroundWindow(h);
                    return true;
                }
            }
        }
    }

    /// Task Manager runs at high priority so it still responds when the CPU is saturated; do the same.
    /// Whether this program already has administrator rights.
    pub fn is_elevated() -> bool {
        // SAFETY: a plain question.
        unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
    }

    /// Starts this program again with administrator rights and the same
    /// arguments (UAC prompt). False if that did not happen.
    pub fn relaunch_elevated() -> bool {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        let Ok(exe) = std::env::current_exe() else { return false };
        let wide = |s: &std::ffi::OsStr| s.encode_wide().chain(Some(0)).collect::<Vec<u16>>();
        // quoted by Windows' rules: a backslash before the closing quote is doubled
        let args: Vec<String> = std::env::args_os().skip(1).map(|a| {
            let a = a.to_string_lossy().into_owned();
            let slashes = a.len() - a.trim_end_matches('\\').len();
            format!("\"{a}{}\"", "\\".repeat(slashes))
        }).collect();
        let (verb, exe, args) = (wide("runas".as_ref()), wide(exe.as_os_str()), wide(args.join(" ").as_ref()));
        // SAFETY: null-terminated strings; above 32 means it started.
        unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), exe.as_ptr(), args.as_ptr(), std::ptr::null(), 1) as usize > 32 }
    }

    pub fn raise_priority() {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetPriorityClass, HIGH_PRIORITY_CLASS};
        unsafe {
            SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS);
        }
    }

    /// Re-run this exe elevated (UAC prompt) to change the setting, and wait for it.
    pub fn run_elevated(on: bool) -> Result<(), String> {
        let result = elevate("--taskmgr", if on { "on" } else { "off" });
        // never report success unless the registry really ended up in the requested state
        let now = super::state();
        match result {
            Ok(()) if on && now != super::State::On => Err("The change was not applied (the registry entry is not set).".into()),
            Ok(()) if !on && now == super::State::On => Err("Turning it off failed: the registry entry is still set. Remove it as described in the Replace Task Manager dialog.".into()),
            r => r,
        }
    }

    /// Run `vantage <flag> <value>` as administrator and wait for it. Callers verify the outcome.
    pub fn elevate(flag: &str, value: &str) -> Result<(), String> {
        run_as(flag, value, true)
    }

    /// The same, but only starts it: for a helper that stays.
    pub fn launch_elevated(flag: &str, value: &str) -> Result<(), String> {
        run_as(flag, value, false)
    }

    fn run_as(flag: &str, value: &str, wait: bool) -> Result<(), String> {
        use std::os::windows::process::CommandExt;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let quoted = exe.display().to_string().replace('\'', "''");
        // not waiting: no exit code yet, which PowerShell takes as 0
        let wait = if wait { "-Wait" } else { "" };
        let script = format!(
            "try {{ $p = Start-Process -FilePath '{quoted}' -ArgumentList '{flag}','{value}' -Verb RunAs {wait} -PassThru -ErrorAction Stop; exit $p.ExitCode }} catch {{ exit 1223 }}"
        );
        let status = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script])
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .status()
            .map_err(|e| e.to_string())?;
        match status.code() {
            Some(0) => Ok(()),
            Some(1223) => Err("Cancelled: administrator permission was not granted.".into()),
            c => Err(format!("The change failed (code {}).", c.map_or("?".into(), |c| c.to_string()))),
        }
    }

    const GUARD_TASK: &str = "VantageTaskMgrGuard";

    fn guard_script() -> std::path::PathBuf {
        // Program Files is writable by administrators only: a SYSTEM task must never run a file users can edit.
        std::path::PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into())).join("Vantage").join("taskmgr-guard.cmd")
    }

    fn quiet(cmd: &mut std::process::Command) -> &mut std::process::Command {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000) // CREATE_NO_WINDOW
    }

    /// UTF-8, hence `chcp`. The registry entry is recognised by the program's file name:
    /// findstr can't be trusted with accented letters in the folders before it.
    fn guard_text(exe: &Path) -> String {
        let exe_s = exe.display().to_string().replace('%', "%%");
        let name = exe.file_name().unwrap_or_default().to_string_lossy().replace('%', "%%");
        let key = format!("HKLM\\{KEY}");
        format!(
            "@echo off\r\nchcp 65001 >nul\r\nrem Vantage: undo \"Replace Task Manager\" when Vantage itself is gone\r\nif exist \"{exe_s}\" exit /b 0\r\nreg query \"{key}\" /v Debugger /reg:64 | findstr /i /c:\"{name}\" >nul && reg delete \"{key}\" /v Debugger /f /reg:64 >nul\r\nschtasks /delete /tn {GUARD_TASK} /f >nul 2>&1\r\n(goto) 2>nul & del \"%~f0\"\r\n"
        )
    }

    #[test]
    fn guard_sees_the_program_in_any_folder() {
        let dir = std::env::temp_dir().join(format!("vantage-guard-é照-100%-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("vantage.exe");
        std::fs::write(&exe, "x").unwrap();
        // only the "is it still there?" half: the rest edits the registry
        let text = guard_text(&exe);
        let head = &text[..text.find("reg query").unwrap()];
        let cmd = dir.join("guard.cmd");
        std::fs::write(&cmd, format!("{head}exit /b 7\r\n")).unwrap();
        let run = || std::process::Command::new("cmd").arg("/c").arg(&cmd).status().unwrap().code();
        assert_eq!(run(), Some(0));
        std::fs::remove_file(&exe).unwrap();
        assert_eq!(run(), Some(7));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A SYSTEM task (every minute) that undoes the setting if Vantage has been deleted or uninstalled,
    /// so Task Manager can never be left pointing at a missing program. Deleting a file runs no code,
    /// and the per-user installer has no rights to edit this machine-wide setting, hence the task.
    fn install_guard(exe: &Path) -> Result<(), String> {
        let path = guard_script();
        std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| format!("could not create the guard folder: {e}"))?;
        std::fs::write(&path, guard_text(exe)).map_err(|e| format!("could not write the guard script: {e}"))?;
        let ok = quiet(std::process::Command::new("schtasks").args(["/create", "/tn", GUARD_TASK, "/sc", "minute", "/mo", "1", "/ru", "SYSTEM", "/rl", "HIGHEST", "/f", "/tr"]).arg(format!("\"{}\"", path.display())))
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            return Err("could not create the clean-up task".into());
        }
        Ok(())
    }

    fn remove_guard() {
        let _ = quiet(std::process::Command::new("schtasks").args(["/delete", "/tn", GUARD_TASK, "/f"])).status();
        let path = guard_script();
        let _ = std::fs::remove_file(&path);
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir(dir); // only if empty
        }
    }

    /// Entry point of the elevated child: `vantage --taskmgr on|off`.
    pub fn elevated_main(arg: Option<&str>) -> i32 {
        let result = match arg {
            // the clean-up task is part of "on": without it, roll everything back
            Some("on") => std::env::current_exe().map_err(|e| e.to_string()).and_then(|e| {
                set(&e)?;
                install_guard(&e).map_err(|err| {
                    let _ = clear();
                    remove_guard();
                    err
                })
            }),
            Some("off") => {
                let r = clear();
                remove_guard();
                r
            }
            _ => Err("usage: --taskmgr on|off".into()),
        };
        match result {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("{e}");
                2
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::path::Path;
    pub fn debugger() -> Option<String> {
        None
    }
    pub fn set(_: &Path) -> Result<(), String> {
        Err("Windows only".into())
    }
    pub fn clear() -> Result<(), String> {
        Ok(())
    }
    pub fn focus_existing() -> bool {
        false
    }
    pub fn raise_priority() {}
    pub fn run_elevated(_: bool) -> Result<(), String> {
        Err("Windows only".into())
    }
    pub fn elevated_main(_: Option<&str>) -> i32 {
        2
    }
}

#[cfg(windows)]
pub use imp::{elevate, is_elevated, launch_elevated, relaunch_elevated};
pub use imp::{elevated_main, focus_existing, raise_priority, run_elevated};

/// What currently replaces Task Manager.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Off,
    /// Set to this program.
    On,
    /// Another program (e.g. Process Explorer) already owns it; we never overwrite that.
    Other(String),
}

pub fn state() -> State {
    let Some(d) = imp::debugger() else { return State::Off };
    let me = std::env::current_exe().map(|p| p.display().to_string().to_lowercase()).unwrap_or_default();
    if !me.is_empty() && d.to_lowercase().contains(&me) {
        State::On
    } else {
        State::Other(d)
    }
}

/// Is the registered program still there? A dangling entry would stop Task Manager from opening.
#[allow(dead_code)]
pub fn target_exists(debugger: &str) -> bool {
    Path::new(debugger.trim().trim_matches('"')).exists()
}
