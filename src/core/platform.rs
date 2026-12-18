//! Thin Windows platform helpers (drive list, free space, shell open,
//! recycle bin, local time formatting) with portable fallbacks.

use std::path::Path;

#[derive(Clone, Debug)]
pub struct DriveInfo {
    /// Root path including trailing separator, e.g. `C:\`.
    pub root: String,
    /// Short kind label, e.g. `Fixed`, `Removable`, `Network`, `CD-ROM`.
    pub kind: &'static str,
    pub free_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
}

/// Strip the Windows extended-length prefix (`\\?\` and `\\?\UNC\`).
pub fn strip_extended_prefix(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{}", rest)
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        path.to_string()
    }
}

/// Key used for path equality comparisons on Windows (case-insensitive,
/// separators normalised, extended prefix removed).
pub fn path_key(path: &Path) -> String {
    let text = strip_extended_prefix(&path.to_string_lossy());
    let text = text.replace('/', "\\");
    let text = text.trim_end_matches('\\');
    if text.is_empty() {
        text.to_string()
    } else {
        text.to_lowercase()
    }
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}

/// True when `child` is `parent` itself or lies inside `parent`.
pub fn is_same_or_inside(parent: &Path, child: &Path) -> bool {
    let p = path_key(parent);
    let c = path_key(child);
    c == p || c.starts_with(&format!("{}\\", p.trim_end_matches('\\')))
}

#[cfg(windows)]
mod windows_impl {
    use super::DriveInfo;
    use std::ffi::c_void;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    #[repr(C)]
    struct FileTimeRaw {
        low: u32,
        high: u32,
    }

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct WinSystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }

    #[repr(C)]
    struct TimeZoneInformation {
        bias: i32,
        standard_name: [u16; 32],
        standard_date: WinSystemTime,
        standard_bias: i32,
        daylight_name: [u16; 32],
        daylight_date: WinSystemTime,
        daylight_bias: i32,
    }

    #[repr(C)]
    struct ShFileOpStructW {
        hwnd: *mut c_void,
        w_func: u32,
        p_from: *const u16,
        p_to: *mut u16,
        f_flags: u16,
        f_any_operations_aborted: i32,
        h_name_mappings: *mut c_void,
        lpsz_progress_title: *const u16,
    }

    #[repr(C)]
    struct DropFiles {
        p_files: u32,
        pt_x: i32,
        pt_y: i32,
        f_nc: i32,
        f_wide: i32,
    }

    const CF_HDROP: u32 = 15;
    const GMEM_MOVEABLE: u32 = 0x0002;

    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
        fn GlobalLock(hmem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(hmem: *mut c_void) -> i32;
        fn GlobalFree(hmem: *mut c_void) -> *mut c_void;
    }

    #[link(name = "user32")]
    extern "system" {
        fn OpenClipboard(hwnd: *mut c_void) -> i32;
        fn EmptyClipboard() -> i32;
        fn CloseClipboard() -> i32;
        fn SetClipboardData(format: u32, mem: *mut c_void) -> *mut c_void;
        fn GetClipboardData(format: u32) -> *mut c_void;
        fn IsClipboardFormatAvailable(format: u32) -> i32;
        fn RegisterClipboardFormatW(name: *const u16) -> u32;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn DragQueryFileW(
            hdrop: *mut c_void,
            file_index: u32,
            file_name: *mut u16,
            cch: u32,
        ) -> u32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn FileTimeToLocalFileTime(ft: *const FileTimeRaw, out: *mut FileTimeRaw) -> i32;
        fn FileTimeToSystemTime(ft: *const FileTimeRaw, out: *mut WinSystemTime) -> i32;
        fn SystemTimeToFileTime(local: *const WinSystemTime, utc: *mut FileTimeRaw) -> i32;
        fn GetTimeZoneInformation(tzi: *mut TimeZoneInformation) -> u32;
        fn GetLogicalDriveStringsW(len: u32, buf: *mut u16) -> u32;
        fn GetDriveTypeW(root: *const u16) -> u32;
        fn GetDiskFreeSpaceExW(
            dir: *const u16,
            free_available: *mut u64,
            total: *mut u64,
            total_free: *mut u64,
        ) -> i32;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: *mut c_void,
            op: *const u16,
            file: *const u16,
            params: *const u16,
            dir: *const u16,
            show: i32,
        ) -> *mut c_void;
        fn SHFileOperationW(op: *mut ShFileOpStructW) -> i32;
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn open_clipboard_with_retry() -> io::Result<()> {
        for _ in 0..10 {
            let ok = unsafe { OpenClipboard(std::ptr::null_mut()) };
            if ok != 0 {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        Err(io::Error::last_os_error())
    }

    pub fn clipboard_write_paths(paths: &[PathBuf], cut: bool) -> io::Result<()> {
        if paths.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "No files to copy to the clipboard.",
            ));
        }
        let mut list: Vec<u16> = Vec::new();
        for path in paths {
            list.extend(path.to_string_lossy().encode_utf16());
            list.push(0);
        }
        list.push(0);
        let header = DropFiles {
            p_files: std::mem::size_of::<DropFiles>() as u32,
            pt_x: 0,
            pt_y: 0,
            f_nc: 0,
            f_wide: 1,
        };
        let total = std::mem::size_of::<DropFiles>() + list.len() * 2;
        let hdrop = unsafe { GlobalAlloc(GMEM_MOVEABLE, total) };
        if hdrop.is_null() {
            return Err(io::Error::last_os_error());
        }
        unsafe {
            let ptr = GlobalLock(hdrop) as *mut u8;
            if ptr.is_null() {
                GlobalFree(hdrop);
                return Err(io::Error::last_os_error());
            }
            std::ptr::copy_nonoverlapping(
                &header as *const DropFiles as *const u8,
                ptr,
                std::mem::size_of::<DropFiles>(),
            );
            std::ptr::copy_nonoverlapping(
                list.as_ptr() as *const u8,
                ptr.add(std::mem::size_of::<DropFiles>()),
                list.len() * 2,
            );
            GlobalUnlock(hdrop);
        }

        open_clipboard_with_retry()?;
        let mut result: io::Result<()> = Ok(());
        let mut hdrop_owned = true;
        unsafe {
            if EmptyClipboard() == 0 {
                result = Err(io::Error::last_os_error());
            }
            if result.is_ok() {
                let stored = SetClipboardData(CF_HDROP, hdrop);
                if stored.is_null() {
                    result = Err(io::Error::last_os_error());
                } else {
                    // Ownership transferred to the clipboard.
                    hdrop_owned = false;
                    let name = wide("Preferred DropEffect");
                    let format_id = RegisterClipboardFormatW(name.as_ptr());
                    if format_id != 0 {
                        let effect_mem = GlobalAlloc(GMEM_MOVEABLE, 4);
                        if !effect_mem.is_null() {
                            let p = GlobalLock(effect_mem) as *mut u32;
                            if !p.is_null() {
                                *p = if cut { 2u32 } else { 1u32 };
                                GlobalUnlock(effect_mem);
                                if SetClipboardData(format_id, effect_mem).is_null() {
                                    GlobalFree(effect_mem);
                                }
                            } else {
                                GlobalFree(effect_mem);
                            }
                        }
                    }
                }
            }
            CloseClipboard();
        }
        if hdrop_owned {
            unsafe {
                GlobalFree(hdrop);
            }
        }
        result
    }

    pub fn clipboard_clear() -> io::Result<()> {
        open_clipboard_with_retry()?;
        let mut result = Ok(());
        unsafe {
            if EmptyClipboard() == 0 {
                result = Err(io::Error::last_os_error());
            }
            CloseClipboard();
        }
        result
    }

    pub fn clipboard_read_paths() -> io::Result<(Vec<PathBuf>, Option<bool>)> {
        open_clipboard_with_retry()?;
        let mut paths: Vec<PathBuf> = Vec::new();
        let mut cut: Option<bool> = None;
        unsafe {
            if IsClipboardFormatAvailable(CF_HDROP) != 0 {
                let hdrop = GetClipboardData(CF_HDROP);
                if !hdrop.is_null() {
                    let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, std::ptr::null_mut(), 0);
                    for idx in 0..count {
                        let len = DragQueryFileW(hdrop, idx, std::ptr::null_mut(), 0);
                        if len == 0 {
                            continue;
                        }
                        let mut buf = vec![0u16; (len + 1) as usize];
                        let copied = DragQueryFileW(hdrop, idx, buf.as_mut_ptr(), len + 1);
                        if copied > 0 {
                            let text = String::from_utf16_lossy(&buf[..copied as usize]);
                            paths.push(PathBuf::from(text));
                        }
                    }
                }
            }
            let name = wide("Preferred DropEffect");
            let format_id = RegisterClipboardFormatW(name.as_ptr());
            if format_id != 0 && IsClipboardFormatAvailable(format_id) != 0 {
                let hmem = GetClipboardData(format_id);
                if !hmem.is_null() {
                    let p = GlobalLock(hmem) as *const u32;
                    if !p.is_null() {
                        let effect = *p;
                        GlobalUnlock(hmem);
                        cut = Some(effect & 2 != 0 && effect & 1 == 0);
                    }
                }
            }
            CloseClipboard();
        }
        Ok((paths, cut))
    }

    pub fn format_local_datetime(time: SystemTime) -> String {
        let Ok(dur) = time.duration_since(UNIX_EPOCH) else {
            return "-".to_string();
        };
        // Windows FILETIME epoch is 1601-01-01.
        let ticks =
            (dur.as_secs() + 11_644_473_600) * 10_000_000 + u64::from(dur.subsec_nanos() / 100);
        let raw = FileTimeRaw {
            low: ticks as u32,
            high: (ticks >> 32) as u32,
        };
        let mut local = FileTimeRaw { low: 0, high: 0 };
        let mut st = WinSystemTime::default();
        unsafe {
            if FileTimeToLocalFileTime(&raw, &mut local) == 0 {
                return "-".to_string();
            }
            if FileTimeToSystemTime(&local, &mut st) == 0 {
                return "-".to_string();
            }
        }
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            st.year, st.month, st.day, st.hour, st.minute
        )
    }

    pub fn local_datetime_to_system_time(
        year: u16,
        month: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
    ) -> Option<SystemTime> {
        let local = WinSystemTime {
            year,
            month,
            day_of_week: 0,
            day,
            hour,
            minute,
            second,
            milliseconds: 0,
        };
        let mut naive = FileTimeRaw { low: 0, high: 0 };
        let ok = unsafe { SystemTimeToFileTime(&local, &mut naive) };
        if ok == 0 {
            return None;
        }
        let naive_ticks = (u64::from(naive.high) << 32) | u64::from(naive.low);
        let mut tz: TimeZoneInformation = unsafe { std::mem::zeroed() };
        let mode = unsafe { GetTimeZoneInformation(&mut tz) };
        let bias_minutes: i32 = if mode == 2 {
            tz.bias.saturating_add(tz.daylight_bias)
        } else {
            tz.bias.saturating_add(tz.standard_bias)
        };
        let delta = i64::from(bias_minutes) * 60 * 10_000_000;
        let ticks = if delta >= 0 {
            naive_ticks.checked_add(delta as u64)?
        } else {
            naive_ticks.checked_sub((-delta) as u64)?
        };
        let unix_ticks = ticks.checked_sub(116_444_736_000_000_000)?;
        let secs = unix_ticks / 10_000_000;
        let nanos = ((unix_ticks % 10_000_000) * 100) as u32;
        UNIX_EPOCH.checked_add(std::time::Duration::new(secs, nanos))
    }

    pub fn free_space(path: &Path) -> Option<(u64, u64)> {
        let w = wide(&path.to_string_lossy());
        let mut free_available: u64 = 0;
        let mut total: u64 = 0;
        let mut total_free: u64 = 0;
        let ok = unsafe {
            GetDiskFreeSpaceExW(w.as_ptr(), &mut free_available, &mut total, &mut total_free)
        };
        if ok == 0 {
            None
        } else {
            Some((free_available, total))
        }
    }

    pub fn drives() -> Vec<DriveInfo> {
        let needed = unsafe { GetLogicalDriveStringsW(0, std::ptr::null_mut()) };
        if needed == 0 {
            return Vec::new();
        }
        let mut buf = vec![0u16; needed as usize + 1];
        let written = unsafe { GetLogicalDriveStringsW(buf.len() as u32, buf.as_mut_ptr()) };
        if written == 0 {
            return Vec::new();
        }
        let mut roots = Vec::new();
        let mut start = 0usize;
        for idx in 0..written as usize {
            if buf[idx] == 0 {
                if idx > start {
                    let root = String::from_utf16_lossy(&buf[start..idx]);
                    roots.push(root);
                }
                start = idx + 1;
            }
        }

        roots
            .into_iter()
            .map(|root| {
                let w = wide(&root);
                let drive_type = unsafe { GetDriveTypeW(w.as_ptr()) };
                let kind = match drive_type {
                    2 => "Removable",
                    3 => "Fixed",
                    4 => "Network",
                    5 => "CD-ROM",
                    6 => "RAM disk",
                    _ => "Drive",
                };
                let (free, total) = match free_space(Path::new(&root)) {
                    Some((free, total)) => (Some(free), Some(total)),
                    None => (None, None),
                };
                DriveInfo {
                    root,
                    kind,
                    free_bytes: free,
                    total_bytes: total,
                }
            })
            .collect()
    }

    pub fn open_file(path: &Path) -> io::Result<()> {
        let file = wide(&path.to_string_lossy());
        let op = wide("open");
        let dir = path
            .parent()
            .map(|p| wide(&p.to_string_lossy()))
            .unwrap_or_else(|| wide(""));
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                dir.as_ptr(),
                1, // SW_SHOWNORMAL
            )
        };
        let code = result as isize;
        if code <= 32 {
            Err(io::Error::from_raw_os_error(code as i32))
        } else {
            Ok(())
        }
    }

    pub fn recycle_paths(paths: &[std::path::PathBuf]) -> io::Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut from: Vec<u16> = Vec::new();
        for path in paths {
            let text = path.to_string_lossy();
            from.extend(text.encode_utf16());
            from.push(0);
        }
        from.push(0); // double-NUL terminator

        let mut op = ShFileOpStructW {
            hwnd: std::ptr::null_mut(),
            w_func: 3, // FO_DELETE
            p_from: from.as_ptr(),
            p_to: std::ptr::null_mut(),
            f_flags: 0x0004 | 0x0010 | 0x0040 | 0x0400, // SILENT|NOCONFIRMATION|ALLOWUNDO|NOERRORUI
            f_any_operations_aborted: 0,
            h_name_mappings: std::ptr::null_mut(),
            lpsz_progress_title: std::ptr::null(),
        };
        let rc = unsafe { SHFileOperationW(&mut op) };
        if rc != 0 {
            Err(io::Error::from_raw_os_error(rc))
        } else if op.f_any_operations_aborted != 0 {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "operation aborted",
            ))
        } else {
            Ok(())
        }
    }

    pub fn spawn_shell_command(command: &str, cwd: &Path) -> io::Result<()> {
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        Command::new("cmd")
            .current_dir(cwd)
            .args(["/C", "start", "", command])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map(|_| ())
    }
}

#[cfg(not(windows))]
mod unix_impl {
    use super::DriveInfo;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::time::SystemTime;

    pub fn clipboard_clear() -> io::Result<()> {
        Ok(())
    }

    pub fn clipboard_write_paths(_paths: &[PathBuf], _cut: bool) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "file clipboard is only implemented on Windows",
        ))
    }

    pub fn clipboard_read_paths() -> io::Result<(Vec<PathBuf>, Option<bool>)> {
        Ok((Vec::new(), None))
    }

    pub fn format_local_datetime(_time: SystemTime) -> String {
        "-".to_string()
    }

    pub fn local_datetime_to_system_time(
        year: u16,
        month: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
    ) -> Option<SystemTime> {
        use std::time::{Duration, UNIX_EPOCH};
        let y = i64::from(year) - if month <= 2 { 1 } else { 0 };
        let era = if y >= 0 { y } else { y - 399 } / 400;
        let yoe = y - era * 400;
        let mp = (i64::from(month) + 9) % 12;
        let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146_097 + doe - 719_468;
        let secs =
            days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second);
        if secs >= 0 {
            UNIX_EPOCH.checked_add(Duration::new(secs as u64, 0))
        } else {
            UNIX_EPOCH.checked_sub(Duration::new((-secs) as u64, 0))
        }
    }

    pub fn free_space(_path: &Path) -> Option<(u64, u64)> {
        None
    }

    pub fn drives() -> Vec<DriveInfo> {
        vec![DriveInfo {
            root: "/".to_string(),
            kind: "Filesystem",
            free_bytes: None,
            total_bytes: None,
        }]
    }

    pub fn open_file(path: &Path) -> io::Result<()> {
        std::process::Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map(|_| ())
    }

    pub fn recycle_paths(_paths: &[PathBuf]) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "recycle bin is only available on Windows",
        ))
    }

    pub fn spawn_shell_command(command: &str, cwd: &Path) -> io::Result<()> {
        std::process::Command::new("sh")
            .current_dir(cwd)
            .args(["-c", &format!("{} &", command)])
            .spawn()
            .map(|_| ())
    }
}

#[cfg(not(windows))]
pub use unix_impl::{
    clipboard_clear, clipboard_read_paths, clipboard_write_paths, drives, format_local_datetime,
    free_space, local_datetime_to_system_time, open_file, recycle_paths, spawn_shell_command,
};
#[cfg(windows)]
pub use windows_impl::{
    clipboard_clear, clipboard_read_paths, clipboard_write_paths, drives, format_local_datetime,
    free_space, local_datetime_to_system_time, open_file, recycle_paths, spawn_shell_command,
};
