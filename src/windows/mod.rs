//! Windows integration: autostart (HKCU Run key), start-minimized and Explorer drag & drop.
//! Compiled only on Windows; the public API has no-op fallbacks elsewhere so callers stay simple.

#![allow(unsafe_code)]

use std::path::PathBuf;

pub const AUTOSTART_SUPPORTED: bool = cfg!(windows);

#[cfg(windows)]
pub mod imp {
    use super::*;
    use std::sync::Mutex;

    use std::os::windows::ffi::OsStringExt;

    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::Registry::{RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_SZ},
        UI::{
            Shell::{DefSubclassProc, DragAcceptFiles, DragFinish, DragQueryFileW, SetWindowSubclass},
            WindowsAndMessaging::WM_DROPFILES,
        },
    };

    const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const VALUE_NAME: &str = "Vaani Studio";
    const SUBCLASS_ID: usize = 0x5661_4e49; // "VaNI"

    static DROP_HANDLER: Mutex<Option<Box<dyn Fn(Vec<PathBuf>) + Send + Sync>>> = Mutex::new(None);

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn exe_path() -> Option<String> {
        std::env::current_exe().ok().map(|p| p.to_string_lossy().to_string())
    }

    /// Enable/disable starting with Windows by writing/removing the HKCU Run value.
    pub fn set_autostart(enable: bool, minimized: bool) -> Result<(), String> {
        unsafe {
            if !enable {
                let mut key: HKEY = std::ptr::null_mut();
                let sub = wide(RUN_KEY);
                let rc = RegCreateKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, std::ptr::null(), 0, KEY_WRITE, std::ptr::null(), &mut key, std::ptr::null_mut());
                if rc != 0 {
                    return Err(format!("RegCreateKeyExW failed ({rc})"));
                }
                let name = wide(VALUE_NAME);
                let _ = RegDeleteValueW(key, name.as_ptr());
                RegCloseKey(key);
                return Ok(());
            }
            let exe = exe_path().ok_or("cannot resolve executable path")?;
            let mut cmd = format!("\"{exe}\"");
            if minimized {
                cmd.push_str(" --minimized");
            }
            let data = wide(&cmd);
            let mut key: HKEY = std::ptr::null_mut();
            let sub = wide(RUN_KEY);
            let rc = RegCreateKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, std::ptr::null(), 0, KEY_WRITE, std::ptr::null(), &mut key, std::ptr::null_mut());
            if rc != 0 {
                return Err(format!("RegCreateKeyExW failed ({rc})"));
            }
            let rc = RegSetValueExW(key, wide(VALUE_NAME).as_ptr(), 0, REG_SZ, data.as_ptr() as *const u8, (data.len() * 2) as u32);
            RegCloseKey(key);
            if rc != 0 {
                return Err(format!("RegSetValueExW failed ({rc})"));
            }
            Ok(())
        }
    }

    pub fn autostart_enabled() -> bool {
        unsafe {
            use windows_sys::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_SZ};
            let mut buf = vec![0u16; 1024];
            let mut len = buf.len() as u32;
            let path = wide(RUN_KEY);
            let name = wide(VALUE_NAME);
            let rc = RegGetValueW(HKEY_CURRENT_USER, path.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr() as *mut _, &mut len);
            rc == 0
        }
    }

    unsafe extern "system" fn subclass_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _id: usize, _ref: usize) -> LRESULT {
        unsafe {

            if msg == WM_DROPFILES {
                let hdrop = wparam as *mut core::ffi::c_void;
                let count = DragQueryFileW(hdrop, u32::MAX, std::ptr::null_mut(), 0);
                let mut paths = Vec::with_capacity(count as usize);
                for i in 0..count {
                    let len = DragQueryFileW(hdrop, i, std::ptr::null_mut(), 0);
                    let mut buf = vec![0u16; len as usize + 1];
                    let got = DragQueryFileW(hdrop, i, buf.as_mut_ptr(), buf.len() as u32);
                    if got > 0 {
                        paths.push(PathBuf::from(std::ffi::OsString::from_wide(&buf[..got as usize])));
                    }
                }
                DragFinish(hdrop);
                if let Ok(mut h) = DROP_HANDLER.lock() {
                    if let Some(cb) = h.as_ref() {
                        cb(paths);
                    }
                }
                return 0;
            }
            DefSubclassProc(hwnd, msg, wparam, lparam)

        }
    }

    /// Accept files dragged from Explorer onto `hwnd`. `on_drop` runs on the window's message thread.
    /// `hwnd` is the native window handle as an integer (as returned by the windowing library).
    pub fn install_drop_target(hwnd: isize, on_drop: Box<dyn Fn(Vec<PathBuf>) + Send + Sync>) -> Result<(), String> {
        if hwnd == 0 {
            return Err("invalid window handle".into());
        }
        *DROP_HANDLER.lock().map_err(|_| "lock")? = Some(on_drop);
        let hwnd = hwnd as *mut core::ffi::c_void;
        unsafe {
            DragAcceptFiles(hwnd, 1);
            if SetWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID, 0) == 0 {
                return Err("SetWindowSubclass failed".into());
            }
        }
        Ok(())
    }

    pub fn remove_drop_target(hwnd: isize) {
        let hwnd = hwnd as *mut core::ffi::c_void;
        unsafe {
            use windows_sys::Win32::UI::Shell::RemoveWindowSubclass;
            RemoveWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID);
            DragAcceptFiles(hwnd, 0);
        }
    }
}

/// Set autostart. No-op (Err) on non-Windows platforms.
pub fn set_autostart(enable: bool, minimized: bool) -> Result<(), String> {
    #[cfg(windows)]
    return imp::set_autostart(enable, minimized);
    #[cfg(not(windows))]
    {
        let _ = (enable, minimized);
        Err("autostart is only available on Windows".into())
    }
}

pub fn autostart_enabled() -> bool {
    #[cfg(windows)]
    return imp::autostart_enabled();
    #[cfg(not(windows))]
    {
        false
    }
}

pub type DropHandler = Box<dyn Fn(Vec<PathBuf>) + Send + Sync>;

/// Install the Explorer drop target for a native window handle.
pub fn install_drop_target(hwnd: isize, on_drop: DropHandler) -> Result<(), String> {
    #[cfg(windows)]
    return imp::install_drop_target(hwnd, on_drop);
    #[cfg(not(windows))]
    {
        let _ = (hwnd, on_drop);
        Err("drag & drop from Explorer is only available on Windows".into())
    }
}
