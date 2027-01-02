//! Thin platform helpers (drive list, free space, shell open, recycle bin /
//! Trash, file clipboard, local time formatting) for Windows and Unix/macOS.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use super::config::DateFormat;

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

/// 解析成實際路徑並去掉 `\\?\` 前綴；路徑不存在時回傳錯誤。
/// Windows 的網路與 subst 磁碟機保留磁碟代號：解析後是伺服器或別處的路徑，
/// DFS 的子資料夾還會落在不同伺服器，無法再辨認屬於哪個磁碟。
pub fn normalize_path(path: &Path) -> std::io::Result<PathBuf> {
    let canonical = std::fs::canonicalize(path)?;
    let resolved = PathBuf::from(strip_extended_prefix(&canonical.to_string_lossy()));
    #[cfg(windows)]
    if let Some(kept) = path_on_mapped_drive(path, &resolved) {
        return Ok(kept);
    }
    Ok(resolved)
}

/// `path` 位於根目錄會解析到別處的磁碟機（網路、subst）時，回傳保留磁碟代號的絕對路徑。
#[cfg(windows)]
fn path_on_mapped_drive(path: &Path, resolved: &Path) -> Option<PathBuf> {
    use std::path::{Component, Prefix};
    let drive_letter = |p: &Path| match p.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(letter) => Some(letter.to_ascii_uppercase()),
            _ => None,
        },
        _ => None,
    };
    let plain = PathBuf::from(strip_extended_prefix(&path.to_string_lossy()));
    let absolute = std::path::absolute(plain).ok()?;
    let letter = drive_letter(&absolute)?;
    // 解析後仍在同一個磁碟機：一般本機路徑，不必再查根目錄。
    if drive_letter(resolved) == Some(letter) {
        return None;
    }
    let root = PathBuf::from(format!("{}:\\", letter as char));
    // 根目錄沒有變，表示是 junction 或符號連結指到別處，照舊解析。
    if same_path(&std::fs::canonicalize(&root).ok()?, &root) {
        return None;
    }
    // 重組以統一代號大小寫並去掉結尾分隔符號。
    Some(root.join(absolute.components().skip(2).collect::<PathBuf>()))
}

/// 檔名是否不分大小寫：Windows 與 macOS（APFS 預設）是，其他 Unix 區分大小寫。
pub const CASE_INSENSITIVE_FS: bool = cfg!(any(windows, target_os = "macos"));

/// Key used for path equality comparisons (case-insensitive on Windows and
/// macOS, separators normalised, extended prefix removed).
pub fn path_key(path: &Path) -> String {
    let text = strip_extended_prefix(&path.to_string_lossy());
    let text = if cfg!(windows) {
        text.replace('/', "\\")
    } else {
        text
    };
    let text = text.trim_end_matches(KEY_SEP);
    if CASE_INSENSITIVE_FS {
        text.to_lowercase()
    } else {
        text.to_string()
    }
}

#[cfg(windows)]
const KEY_SEP: char = '\\';
#[cfg(not(windows))]
const KEY_SEP: char = '/';

pub fn same_path(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}

/// 兩個路徑是否指向磁碟上的同一個項目，即使寫法不同（途經 symlink 資料夾、
/// bind mount 等）。symlink 本身不追蹤；同一份內容的不同硬連結視為不同項目。
pub fn is_same_entry(a: &Path, b: &Path) -> bool {
    if same_path(a, b) {
        return true;
    }
    let (Ok(meta_a), Ok(meta_b)) = (std::fs::symlink_metadata(a), std::fs::symlink_metadata(b))
    else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (meta_a.dev(), meta_a.ino()) != (meta_b.dev(), meta_b.ino()) {
            return false;
        }
        // 部分網路檔案系統的 inode 編號不可靠，再比對大小與時間以免誤判。
        if (meta_a.is_dir() || meta_a.nlink() == 1)
            && meta_a.len() == meta_b.len()
            && (meta_a.mtime(), meta_a.mtime_nsec()) == (meta_b.mtime(), meta_b.mtime_nsec())
        {
            return true;
        }
    }
    #[cfg(not(unix))]
    if meta_a.file_type() != meta_b.file_type() {
        return false;
    }
    let (Some(parent_a), Some(parent_b)) = (a.parent(), b.parent()) else {
        return false;
    };
    let names_match = match (a.file_name(), b.file_name()) {
        (Some(x), Some(y)) => path_key(Path::new(x)) == path_key(Path::new(y)),
        _ => false,
    };
    names_match && same_path(&resolve_existing(parent_a), &resolve_existing(parent_b))
}

/// True when `child` is `parent` itself or lies inside `parent`. Existing
/// parts of both paths are resolved first, so a symlink cannot hide that the
/// child is really inside the parent.
pub fn is_same_or_inside(parent: &Path, child: &Path) -> bool {
    let inside = |p: &str, c: &str| c == p || c.starts_with(&format!("{p}{KEY_SEP}"));
    inside(&path_key(parent), &path_key(child))
        || inside(
            &path_key(&resolve_existing(parent)),
            &path_key(&resolve_existing(child)),
        )
}

/// Canonicalize the deepest existing ancestor of `path` and append the rest.
fn resolve_existing(path: &Path) -> std::path::PathBuf {
    let mut rest = Vec::new();
    let mut current = path;
    loop {
        if let Ok(canonical) = std::fs::canonicalize(current) {
            let mut out = canonical;
            for part in rest.iter().rev() {
                out.push(part);
            }
            return out;
        }
        match (current.parent(), current.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                current = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// 測試用的 subst 磁碟機；捨棄時移除。
#[cfg(all(test, windows))]
pub(crate) struct TestSubstDrive(PathBuf);

#[cfg(all(test, windows))]
impl TestSubstDrive {
    pub(crate) fn new(target: &Path) -> Self {
        let used = drive_roots();
        for letter in (b'G'..=b'Z').rev().map(char::from) {
            let root = format!("{letter}:\\");
            // 代號可能同時被另一個測試取走，此時 subst 會失敗，改試下一個。
            if !used.contains(&root)
                && std::process::Command::new("subst")
                    .arg(format!("{letter}:"))
                    .arg(target)
                    .output()
                    .is_ok_and(|output| output.status.success())
            {
                return Self(PathBuf::from(root));
            }
        }
        panic!("no free drive letter for subst");
    }

    pub(crate) fn root(&self) -> &Path {
        &self.0
    }
}

#[cfg(all(test, windows))]
impl Drop for TestSubstDrive {
    fn drop(&mut self) {
        let letter = self.0.to_string_lossy().trim_end_matches('\\').to_string();
        let _ = std::process::Command::new("subst")
            .args([letter.as_str(), "/D"])
            .output();
    }
}

#[cfg(all(test, windows))]
pub(crate) fn create_test_dir_junction(target: &Path, link: &Path) {
    let output = std::process::Command::new("cmd")
        .args(["/D", "/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .expect("spawn cmd mklink /J");
    assert!(
        output.status.success(),
        "mklink /J failed: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

#[cfg(windows)]
mod windows_impl {
    use super::DriveInfo;
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::io;
    use std::marker::PhantomData;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{SystemTime, UNIX_EPOCH};
    use windows::Win32::Foundation::{E_ABORT, ERROR_CANCELLED, RPC_E_CHANGED_MODE};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
        CoInitializeEx, CoTaskMemFree, CoUninitialize, IBindCtx,
    };
    use windows::Win32::UI::Shell::{
        COPYENGINE_E_USER_CANCELLED, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
        FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FileOperation, IFileOperation,
        IFileOperationProgressSink, IFileOperationProgressSink_Impl, IShellItem,
        SHCreateItemFromParsingName, SIGDN_FILESYSPATH, SIGDN_NORMALDISPLAY,
    };
    use windows_core::{HRESULT, HSTRING, PCWSTR, PWSTR, Ref};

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
    unsafe extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
        fn GlobalLock(hmem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(hmem: *mut c_void) -> i32;
        fn GlobalFree(hmem: *mut c_void) -> *mut c_void;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(hwnd: *mut c_void) -> i32;
        fn EmptyClipboard() -> i32;
        fn CloseClipboard() -> i32;
        fn SetClipboardData(format: u32, mem: *mut c_void) -> *mut c_void;
        fn GetClipboardData(format: u32) -> *mut c_void;
        fn IsClipboardFormatAvailable(format: u32) -> i32;
        fn RegisterClipboardFormatW(name: *const u16) -> u32;
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn DragQueryFileW(
            hdrop: *mut c_void,
            file_index: u32,
            file_name: *mut u16,
            cch: u32,
        ) -> u32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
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
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: *mut c_void,
            op: *const u16,
            file: *const u16,
            params: *const u16,
            dir: *const u16,
            show: i32,
        ) -> *mut c_void;
    }

    /// Win32 `BY_HANDLE_FILE_INFORMATION`；`FILETIME` 由兩個 32 位元欄位組成。
    #[repr(C)]
    #[derive(Default)]
    struct ByHandleFileInformation {
        attributes: u32,
        creation_time: [u32; 2],
        last_access_time: [u32; 2],
        last_write_time: [u32; 2],
        volume_serial: u32,
        size_high: u32,
        size_low: u32,
        links: u32,
        index_high: u32,
        index_low: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandle(file: *mut c_void, info: *mut ByHandleFileInformation)
        -> i32;
        fn OpenProcess(desired_access: u32, inherit_handle: i32, process_id: u32) -> *mut c_void;
        fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn GetLastError() -> u32;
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
                tr!("No files to copy to the clipboard."),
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
        format_local_datetime_with(time, super::DateFormat::Standard)
    }

    pub fn format_local_datetime_with(time: SystemTime, format: super::DateFormat) -> String {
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
        match format {
            super::DateFormat::Standard => format!(
                "{:04}-{:02}-{:02} {:02}:{:02}",
                st.year, st.month, st.day, st.hour, st.minute
            ),
            super::DateFormat::WithSeconds => format!(
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                st.year, st.month, st.day, st.hour, st.minute, st.second
            ),
            super::DateFormat::DateOnly => {
                format!("{:04}-{:02}-{:02}", st.year, st.month, st.day)
            }
        }
    }

    /// 檔案資料的識別碼；同一個檔案的硬連結會得到相同的值。
    pub fn hard_link_id(path: &Path) -> Option<(u64, u64)> {
        use std::os::windows::io::AsRawHandle;
        let file = std::fs::File::open(path).ok()?;
        let mut info = ByHandleFileInformation::default();
        // SAFETY: 控制代碼在呼叫期間有效，`info` 的配置與 Win32 結構相同。
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle().cast(), &mut info) };
        (ok != 0).then(|| {
            let index = (u64::from(info.index_high) << 32) | u64::from(info.index_low);
            (u64::from(info.volume_serial), index)
        })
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

    /// 只列出磁碟機根目錄，不讀取磁碟機本身（光碟機、網路磁碟可能很慢）。
    pub fn drive_roots() -> Vec<String> {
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
    }

    pub fn drives() -> Vec<DriveInfo> {
        drive_roots()
            .into_iter()
            .map(|root| {
                let w = wide(&root);
                let drive_type = unsafe { GetDriveTypeW(w.as_ptr()) };
                let kind = match drive_type {
                    2 => tr!("Removable"),
                    3 => tr!("Fixed"),
                    4 => tr!("Network"),
                    5 => tr!("CD-ROM"),
                    6 => tr!("RAM disk"),
                    _ => tr!("Drive"),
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

    /// 在 `dir` 啟動程式；主控台程式會有自己的新視窗。
    ///
    /// 不用 `std::process::Command`：它會讓主控台程式（如 `pwsh`）沿用本程式的主控台，
    /// 即使指定新主控台，也會把本程式的標準輸出入傳過去。
    pub(super) fn shell_execute(prog: &str, args: &[String], dir: &Path) -> io::Result<()> {
        let file = wide(prog);
        let params = args
            .iter()
            .map(|arg| quote_arg(arg))
            .collect::<Vec<_>>()
            .join(" ");
        let params = wide(&params);
        let dir = wide(&dir.to_string_lossy());
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                std::ptr::null(),
                file.as_ptr(),
                params.as_ptr(),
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

    /// 透過 Windows UAC（`runas`）以系統管理員身分啟動程式。
    pub(super) fn shell_execute_elevated(
        prog: &Path,
        args: &[String],
        dir: &Path,
    ) -> io::Result<()> {
        let op = wide("runas");
        let file = wide(&prog.to_string_lossy());
        let params = args
            .iter()
            .map(|arg| quote_arg(arg))
            .collect::<Vec<_>>()
            .join(" ");
        let params = wide(&params);
        let dir = wide(&dir.to_string_lossy());
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                file.as_ptr(),
                params.as_ptr(),
                dir.as_ptr(),
                1, // SW_SHOWNORMAL
            )
        };
        let code = result as isize;
        if code <= 32 {
            if code == 5 {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "UAC elevation was cancelled or denied",
                ))
            } else {
                Err(io::Error::from_raw_os_error(code as i32))
            }
        } else {
            Ok(())
        }
    }

    /// 檢查指定 PID 的行程是否仍在執行。
    pub(super) fn is_process_alive(pid: u32) -> bool {
        const SYNCHRONIZE: u32 = 0x0010_0000;
        const WAIT_TIMEOUT: u32 = 0x0000_0102;
        const ERROR_ACCESS_DENIED: u32 = 5;
        let handle = unsafe { OpenProcess(SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            // 無法開啟但原因為存取被拒，代表行程存在（可能是較高權限）。
            return unsafe { GetLastError() } == ERROR_ACCESS_DENIED;
        }
        let status = unsafe { WaitForSingleObject(handle, 0) };
        unsafe { CloseHandle(handle) };
        status == WAIT_TIMEOUT
    }

    /// 等待指定 PID 的行程結束，期間支援逾時與取消旗標。
    pub(super) fn wait_for_process_exit(
        pid: u32,
        timeout: std::time::Duration,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> super::WaitPidOutcome {
        use std::sync::atomic::Ordering;
        use std::time::{Duration, Instant};

        const SYNCHRONIZE: u32 = 0x0010_0000;
        const WAIT_OBJECT_0: u32 = 0;
        const WAIT_TIMEOUT: u32 = 0x0000_0102;
        const ERROR_INVALID_PARAMETER: u32 = 87;

        let deadline = Instant::now() + timeout;
        let handle = unsafe { OpenProcess(SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            let err = unsafe { GetLastError() };
            if err == ERROR_INVALID_PARAMETER {
                return super::WaitPidOutcome::Exited;
            }
            // 其他錯誤（例如暫時性存取受限）改以輪詢檢查。
            while Instant::now() < deadline {
                if cancel.load(Ordering::Relaxed) {
                    return super::WaitPidOutcome::Cancelled;
                }
                if !is_process_alive(pid) {
                    return super::WaitPidOutcome::Exited;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            return super::WaitPidOutcome::TimedOut;
        }

        let outcome = loop {
            if cancel.load(Ordering::Relaxed) {
                break super::WaitPidOutcome::Cancelled;
            }
            let now = Instant::now();
            if now >= deadline {
                break super::WaitPidOutcome::TimedOut;
            }
            let slice = (deadline - now)
                .min(Duration::from_millis(150))
                .as_millis()
                .max(1) as u32;
            let status = unsafe { WaitForSingleObject(handle, slice) };
            if status == WAIT_OBJECT_0 {
                break super::WaitPidOutcome::Exited;
            }
            if status != WAIT_TIMEOUT {
                break super::WaitPidOutcome::Exited;
            }
        };
        unsafe { CloseHandle(handle) };
        outcome
    }

    /// 依 `CommandLineToArgvW` 的規則為參數加上引號。
    pub(super) fn quote_arg(arg: &str) -> String {
        if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
            return arg.to_string();
        }
        let mut out = String::from("\"");
        let mut backslashes = 0;
        for ch in arg.chars() {
            if ch == '\\' {
                backslashes += 1;
            } else {
                if ch == '"' {
                    // 引號前的反斜線要加倍，引號本身再補一個。
                    out.push_str(&"\\".repeat(backslashes + 1));
                }
                backslashes = 0;
            }
            out.push(ch);
        }
        out.push_str(&"\\".repeat(backslashes));
        out.push('"');
        out
    }

    /// 資源回收筒單次進度回報（由 `IFileOperationProgressSink` 產生）。
    #[derive(Clone, Debug, PartialEq)]
    pub struct RecycleUpdate {
        pub current: String,
        pub items_done: u64,
        pub work_ratio: Option<f32>,
    }

    /// 資源回收筒作業錯誤（區分使用者取消與 I/O 失敗，並附帶已移走頂層項目數）。
    #[derive(Debug)]
    pub enum RecycleError {
        Cancelled { removed: u64 },
        Io { err: io::Error, removed: u64 },
    }

    /// 單一執行緒 COM STA 初始化守衛（`IFileOperation` 必須在 STA 上運作）。
    struct ComGuard {
        should_uninit: bool,
        // COM STA 綁定呼叫執行緒，不可跨執行緒傳送。
        _not_send: PhantomData<*mut ()>,
    }

    impl ComGuard {
        fn init_sta() -> io::Result<Self> {
            let hr =
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
            if hr.is_ok() {
                Ok(Self {
                    should_uninit: true,
                    _not_send: PhantomData,
                })
            } else if hr == RPC_E_CHANGED_MODE {
                Ok(Self {
                    should_uninit: false,
                    _not_send: PhantomData,
                })
            } else {
                Err(hresult_to_io_error(hr))
            }
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    fn is_cancel_hresult(hr: HRESULT) -> bool {
        hr == COPYENGINE_E_USER_CANCELLED || hr == E_ABORT || hr == HRESULT::from(ERROR_CANCELLED)
    }

    pub(super) fn hresult_to_io_error(hr: HRESULT) -> io::Error {
        let code = hr.0 as u32;
        if (code & 0xFFFF_0000) == 0x8007_0000 {
            io::Error::from_raw_os_error((code & 0xFFFF) as i32)
        } else {
            let err = windows_core::Error::from_hresult(hr);
            io::Error::other(err.message())
        }
    }

    fn pwstr_to_string_and_free(pwstr: PWSTR) -> Option<String> {
        if pwstr.is_null() {
            return None;
        }
        let text = unsafe { pwstr.to_string() }.ok();
        unsafe { CoTaskMemFree(Some(pwstr.0 as *const c_void)) };
        text
    }

    fn shell_item_display_name(item: &IShellItem) -> Option<String> {
        let pwstr = unsafe { item.GetDisplayName(SIGDN_NORMALDISPLAY) }.ok()?;
        pwstr_to_string_and_free(pwstr)
    }

    fn shell_item_path_key(item: &IShellItem) -> Option<String> {
        let pwstr = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }.ok()?;
        pwstr_to_string_and_free(pwstr).map(|s| super::path_key(Path::new(&s)))
    }

    /// 追蹤 `IFileOperationProgressSink` 進度與頂層完成數的純狀態機（供單元測試直接驗證）。
    pub(super) struct RecycleTracker {
        remaining_top_level: HashMap<String, usize>,
        removed: u64,
        current: String,
        work_ratio: Option<f32>,
        cancelled: bool,
        first_error: Option<HRESULT>,
    }

    impl RecycleTracker {
        pub(super) fn new(top_level_keys: HashMap<String, usize>, initial_current: String) -> Self {
            Self {
                remaining_top_level: top_level_keys,
                removed: 0,
                current: initial_current,
                work_ratio: None,
                cancelled: false,
                first_error: None,
            }
        }

        pub(super) fn on_update_progress(
            &mut self,
            work_total: u32,
            work_sofar: u32,
        ) -> RecycleUpdate {
            if work_total > 0 {
                self.work_ratio = Some((work_sofar as f32 / work_total as f32).clamp(0.0, 1.0));
            }
            self.snapshot()
        }

        pub(super) fn on_pre_delete(&mut self, name: Option<String>) -> RecycleUpdate {
            if let Some(name) = name
                && !name.is_empty()
            {
                self.current = name;
            }
            self.snapshot()
        }

        pub(super) fn on_post_delete(
            &mut self,
            path_key: Option<&str>,
            hr: HRESULT,
        ) -> Option<RecycleUpdate> {
            if hr.is_ok() {
                if let Some(key) = path_key
                    && let Some(count) = self.remaining_top_level.get_mut(key)
                    && *count > 0
                {
                    *count -= 1;
                    self.removed += 1;
                    return Some(self.snapshot());
                }
                None
            } else if is_cancel_hresult(hr) {
                self.cancelled = true;
                None
            } else {
                self.first_error.get_or_insert(hr);
                None
            }
        }

        fn snapshot(&self) -> RecycleUpdate {
            RecycleUpdate {
                current: self.current.clone(),
                items_done: self.removed,
                work_ratio: self.work_ratio,
            }
        }

        pub(super) fn finish(
            self,
            perform_result: windows_core::Result<()>,
            aborted: bool,
            cancel_flag: bool,
        ) -> Result<u64, RecycleError> {
            if cancel_flag
                || self.cancelled
                || aborted
                || matches!(&perform_result, Err(e) if is_cancel_hresult(e.code()))
            {
                return Err(RecycleError::Cancelled {
                    removed: self.removed,
                });
            }
            if let Err(err) = perform_result {
                let hr = self.first_error.unwrap_or_else(|| err.code());
                return Err(RecycleError::Io {
                    err: hresult_to_io_error(hr),
                    removed: self.removed,
                });
            }
            if let Some(hr) = self.first_error {
                return Err(RecycleError::Io {
                    err: hresult_to_io_error(hr),
                    removed: self.removed,
                });
            }
            Ok(self.removed)
        }
    }

    struct ActiveBridge {
        cancel: *const AtomicBool,
        on_update: *mut dyn FnMut(RecycleUpdate),
    }

    // SAFETY: 只在 `PerformOperations()` 同步執行期間由 `BridgeGuard` 啟用，
    // `BridgeGuard::drop` 在 `Unadvise` 之後立刻清空指標，保證離開函式前絕不會被存取。
    unsafe impl Send for ActiveBridge {}

    struct SinkInner {
        tracker: RecycleTracker,
        bridge: Option<ActiveBridge>,
    }

    #[windows_core::implement(IFileOperationProgressSink)]
    struct RecycleProgressSink {
        inner: Arc<Mutex<SinkInner>>,
    }

    impl RecycleProgressSink {
        fn notify_and_check(&self, update: Option<RecycleUpdate>) -> windows_core::Result<()> {
            let bridge = {
                let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.bridge.as_ref().map(|b| (b.cancel, b.on_update))
            };
            let Some((cancel_ptr, cb_ptr)) = bridge else {
                return Ok(());
            };
            // 先釋放 Mutex 再執行回呼（回呼可能因暫停按鈕而阻塞在 PauseGate）。
            if let Some(update) = update {
                unsafe { (*cb_ptr)(update) };
            }
            let cancelled = unsafe { (*cancel_ptr).load(Ordering::Relaxed) };
            if cancelled {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.tracker.cancelled = true;
                return Err(COPYENGINE_E_USER_CANCELLED.into());
            }
            Ok(())
        }
    }

    impl IFileOperationProgressSink_Impl for RecycleProgressSink_Impl {
        fn StartOperations(&self) -> windows_core::Result<()> {
            self.notify_and_check(None)
        }

        fn FinishOperations(&self, _hrresult: HRESULT) -> windows_core::Result<()> {
            Ok(())
        }

        fn PreRenameItem(
            &self,
            _dwflags: u32,
            _psiitem: Ref<IShellItem>,
            _psznewname: &PCWSTR,
        ) -> windows_core::Result<()> {
            Ok(())
        }

        fn PostRenameItem(
            &self,
            _dwflags: u32,
            _psiitem: Ref<IShellItem>,
            _psznewname: &PCWSTR,
            _hrrename: HRESULT,
            _psinewlycreated: Ref<IShellItem>,
        ) -> windows_core::Result<()> {
            Ok(())
        }

        fn PreMoveItem(
            &self,
            _dwflags: u32,
            _psiitem: Ref<IShellItem>,
            _psidestinationfolder: Ref<IShellItem>,
            _psznewname: &PCWSTR,
        ) -> windows_core::Result<()> {
            Ok(())
        }

        fn PostMoveItem(
            &self,
            _dwflags: u32,
            _psiitem: Ref<IShellItem>,
            _psidestinationfolder: Ref<IShellItem>,
            _psznewname: &PCWSTR,
            _hrmove: HRESULT,
            _psinewlycreated: Ref<IShellItem>,
        ) -> windows_core::Result<()> {
            Ok(())
        }

        fn PreCopyItem(
            &self,
            _dwflags: u32,
            _psiitem: Ref<IShellItem>,
            _psidestinationfolder: Ref<IShellItem>,
            _psznewname: &PCWSTR,
        ) -> windows_core::Result<()> {
            Ok(())
        }

        fn PostCopyItem(
            &self,
            _dwflags: u32,
            _psiitem: Ref<IShellItem>,
            _psidestinationfolder: Ref<IShellItem>,
            _psznewname: &PCWSTR,
            _hrcopy: HRESULT,
            _psinewlycreated: Ref<IShellItem>,
        ) -> windows_core::Result<()> {
            Ok(())
        }

        fn PreDeleteItem(
            &self,
            _dwflags: u32,
            psiitem: Ref<IShellItem>,
        ) -> windows_core::Result<()> {
            let name = psiitem.as_ref().and_then(shell_item_display_name);
            let update = {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.tracker.on_pre_delete(name)
            };
            self.notify_and_check(Some(update))
        }

        fn PostDeleteItem(
            &self,
            _dwflags: u32,
            psiitem: Ref<IShellItem>,
            hrdelete: HRESULT,
            _psinewlycreated: Ref<IShellItem>,
        ) -> windows_core::Result<()> {
            let key = psiitem.as_ref().and_then(shell_item_path_key);
            let update = {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.tracker.on_post_delete(key.as_deref(), hrdelete)
            };
            self.notify_and_check(update)
        }

        fn PreNewItem(
            &self,
            _dwflags: u32,
            _psidestinationfolder: Ref<IShellItem>,
            _psznewname: &PCWSTR,
        ) -> windows_core::Result<()> {
            Ok(())
        }

        fn PostNewItem(
            &self,
            _dwflags: u32,
            _psidestinationfolder: Ref<IShellItem>,
            _psznewname: &PCWSTR,
            _psztemplatename: &PCWSTR,
            _dwfileattributes: u32,
            _hrnew: HRESULT,
            _psinewitem: Ref<IShellItem>,
        ) -> windows_core::Result<()> {
            Ok(())
        }

        fn UpdateProgress(&self, iworktotal: u32, iworksofar: u32) -> windows_core::Result<()> {
            let update = {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.tracker.on_update_progress(iworktotal, iworksofar)
            };
            self.notify_and_check(Some(update))
        }

        fn ResetTimer(&self) -> windows_core::Result<()> {
            Ok(())
        }

        fn PauseTimer(&self) -> windows_core::Result<()> {
            Ok(())
        }

        fn ResumeTimer(&self) -> windows_core::Result<()> {
            Ok(())
        }
    }

    struct BridgeGuard<'a> {
        file_op: &'a IFileOperation,
        cookie: u32,
        inner: &'a Arc<Mutex<SinkInner>>,
    }

    impl Drop for BridgeGuard<'_> {
        fn drop(&mut self) {
            let _ = unsafe { self.file_op.Unadvise(self.cookie) };
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.bridge = None;
        }
    }

    /// 資源回收筒工作階段（持有 COM STA 初始化守衛，供單次批次或同步刪除共用）。
    pub struct TrashBin {
        _com: ComGuard,
    }

    impl TrashBin {
        pub fn open() -> io::Result<Self> {
            Ok(Self {
                _com: ComGuard::init_sta()?,
            })
        }

        pub fn recycle(&self, paths: &[std::path::PathBuf]) -> io::Result<()> {
            let cancel = AtomicBool::new(false);
            let mut noop = |_: RecycleUpdate| {};
            self.recycle_controlled(paths, &cancel, &mut noop)
                .map(|_| ())
                .map_err(|err| match err {
                    RecycleError::Cancelled { .. } => {
                        io::Error::new(io::ErrorKind::Interrupted, tr!("operation aborted"))
                    }
                    RecycleError::Io { err, .. } => err,
                })
        }

        /// 使用 `IFileOperation` + `IFileOperationProgressSink` 將 `paths` 移至資源回收筒，
        /// 支援單一大型資料夾內細部進度、暫停與即時取消；無法進回收筒時回報錯誤，不退回永久刪除。
        pub fn recycle_controlled(
            &self,
            paths: &[std::path::PathBuf],
            cancel: &AtomicBool,
            on_update: &mut dyn FnMut(RecycleUpdate),
        ) -> Result<u64, RecycleError> {
            if paths.is_empty() {
                return Ok(0);
            }
            if cancel.load(Ordering::Relaxed) {
                return Err(RecycleError::Cancelled { removed: 0 });
            }

            let file_op: IFileOperation =
                unsafe { CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER) }.map_err(
                    |e| RecycleError::Io {
                        err: hresult_to_io_error(e.code()),
                        removed: 0,
                    },
                )?;
            let flags = FOF_ALLOWUNDO
                | FOFX_RECYCLEONDELETE
                | FOF_SILENT
                | FOF_NOCONFIRMATION
                | FOF_NOERRORUI
                | FOFX_EARLYFAILURE;
            unsafe { file_op.SetOperationFlags(flags) }.map_err(|e| RecycleError::Io {
                err: hresult_to_io_error(e.code()),
                removed: 0,
            })?;

            let mut top_level_keys: HashMap<String, usize> = HashMap::with_capacity(paths.len());
            for path in paths {
                if cancel.load(Ordering::Relaxed) {
                    return Err(RecycleError::Cancelled { removed: 0 });
                }
                // `SHCreateItemFromParsingName` 需要絕對路徑且不接受 `\\?\` 前綴。
                let absolute = std::path::absolute(path)
                    .map_err(|err| RecycleError::Io { err, removed: 0 })?;
                let text = super::strip_extended_prefix(&absolute.to_string_lossy());
                let wide_path = HSTRING::from(&text);
                let item: IShellItem =
                    unsafe { SHCreateItemFromParsingName(&wide_path, None::<&IBindCtx>) }.map_err(
                        |e| RecycleError::Io {
                            err: hresult_to_io_error(e.code()),
                            removed: 0,
                        },
                    )?;
                let key =
                    shell_item_path_key(&item).unwrap_or_else(|| super::path_key(Path::new(&text)));
                *top_level_keys.entry(key).or_insert(0) += 1;
                unsafe { file_op.DeleteItem(&item, None::<&IFileOperationProgressSink>) }.map_err(
                    |e| RecycleError::Io {
                        err: hresult_to_io_error(e.code()),
                        removed: 0,
                    },
                )?;
            }

            let initial_current = paths
                .first()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();

            // SAFETY: 透過 `BridgeGuard` 在離開本函式前先 `Unadvise` 再清掉指標，
            // 確保 `cancel` 與 `on_update` 借用只在 `PerformOperations()` 期間被存取。
            let cb_static: *mut (dyn FnMut(RecycleUpdate) + 'static) =
                unsafe { std::mem::transmute::<*mut dyn FnMut(RecycleUpdate), _>(on_update) };
            let inner = Arc::new(Mutex::new(SinkInner {
                tracker: RecycleTracker::new(top_level_keys, initial_current),
                bridge: Some(ActiveBridge {
                    cancel: cancel as *const AtomicBool,
                    on_update: cb_static,
                }),
            }));
            let sink: IFileOperationProgressSink = RecycleProgressSink {
                inner: Arc::clone(&inner),
            }
            .into();

            let cookie = unsafe { file_op.Advise(&sink) }.map_err(|e| RecycleError::Io {
                err: hresult_to_io_error(e.code()),
                removed: 0,
            })?;
            let guard = BridgeGuard {
                file_op: &file_op,
                cookie,
                inner: &inner,
            };
            let perform_result = unsafe { file_op.PerformOperations() };
            drop(guard);

            let aborted = unsafe { file_op.GetAnyOperationsAborted() }
                .map(|b| b.as_bool())
                .unwrap_or(false);
            let tracker = {
                let mut state = inner.lock().unwrap_or_else(|e| e.into_inner());
                std::mem::replace(
                    &mut state.tracker,
                    RecycleTracker::new(HashMap::new(), String::new()),
                )
            };
            tracker.finish(perform_result, aborted, cancel.load(Ordering::Relaxed))
        }
    }

    pub fn recycle_paths(paths: &[std::path::PathBuf]) -> io::Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        TrashBin::open()?.recycle(paths)
    }

    pub fn spawn_shell_command(command: &str, cwd: &Path) -> io::Result<()> {
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // 用 raw_arg 原樣傳給 cmd，避免整串指令被加引號而變成單一程式名稱。
        Command::new("cmd")
            .current_dir(cwd)
            .raw_arg(format!("/C start \"\" {command}"))
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map(|_| ())
    }

    /// 在 Windows 檔案總管中顯示並選取指定檔案或目錄。
    pub fn reveal_in_file_manager(path: &Path) -> io::Result<()> {
        use std::process::Command;
        let clean = super::strip_extended_prefix(&path.to_string_lossy());
        let mut cmd = Command::new("explorer.exe");
        if path.parent().is_none() {
            cmd.arg(&clean);
        } else {
            cmd.arg(format!("/select,{clean}"));
        }
        cmd.spawn().map(|_| ())
    }

    /// 在指定目錄開啟系統終端機（Windows 命令提示字元）。
    pub fn open_terminal(dir: &Path) -> io::Result<()> {
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let target = if dir.is_dir() {
            dir
        } else {
            dir.parent().unwrap_or(dir)
        };
        Command::new("cmd")
            .current_dir(target)
            .args(["/C", "start", "", "cmd"])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map(|_| ())
    }
}

/// 解析自訂命令列字串為執行檔與參數陣列（支援單／雙引號包住含空白的路徑）。
pub(crate) fn split_command_tokens(cmd: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut in_token = false;

    for ch in cmd.chars() {
        match quote {
            Some(q) if ch == q => {
                quote = None;
            }
            Some(_) => {
                current.push(ch);
            }
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                in_token = true;
            }
            None if ch.is_whitespace() => {
                if in_token {
                    tokens.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            None => {
                current.push(ch);
                in_token = true;
            }
        }
    }
    if in_token {
        tokens.push(current);
    }
    tokens
}

/// 自訂工具列按鈕可代入的路徑。
#[derive(Clone, Debug, Default)]
pub struct CommandPaths {
    /// `%1`：游標所在的檔案或資料夾。
    pub cursor: Option<PathBuf>,
    /// `%s`：所有選取的項目，每個項目是一個獨立參數。
    pub selected: Vec<PathBuf>,
    /// `%d`：目前資料夾。
    pub dir: PathBuf,
    /// `%t`：另一面板的資料夾；另一面板不是本機資料夾時為 `None`。
    pub target: Option<PathBuf>,
}

/// 把命令列拆成參數並代入路徑；代號有 `%1`、`%s`、`%d`、`%t` 與 `%%`（百分號）。
///
/// 先拆參數再代入，而且只代入一次，因此檔名中的空白、引號或 `%d` 都不會被重新解讀。
pub fn expand_command(command: &str, paths: &CommandPaths) -> Result<Vec<OsString>, String> {
    let mut args = Vec::new();
    for token in split_command_tokens(command) {
        if token == "%s" {
            if paths.selected.is_empty() {
                return Err(tr!("Select a file or folder first.").to_string());
            }
            args.extend(paths.selected.iter().map(|p| p.clone().into_os_string()));
            continue;
        }
        let mut arg = OsString::new();
        let mut rest = token.as_str();
        while let Some(pos) = rest.find('%') {
            arg.push(&rest[..pos]);
            let code = rest[pos + 1..].chars().next();
            match code {
                Some('1') => arg.push(
                    paths
                        .cursor
                        .as_ref()
                        .ok_or(tr!("Select a file or folder first."))?,
                ),
                Some('d') => arg.push(&paths.dir),
                Some('t') => arg.push(
                    paths
                        .target
                        .as_ref()
                        .ok_or(tr!("The other panel is not a local folder."))?,
                ),
                Some('%') => arg.push("%"),
                Some('s') => {
                    return Err(tr!("%s must be a separate argument.").to_string());
                }
                // 不認得的代號原樣保留。
                _ => {
                    arg.push("%");
                    rest = &rest[pos + 1..];
                    continue;
                }
            }
            rest = &rest[pos + 2..];
        }
        arg.push(rest);
        args.push(arg);
    }
    if args.first().is_none_or(|program| program.is_empty()) {
        return Err(tr!("The button has no command.").to_string());
    }
    Ok(args)
}

/// 在目前資料夾執行自訂命令。直接啟動程式而不經過 shell，檔名不會被當成指令。
pub fn run_custom_command(command: &str, paths: &CommandPaths) -> Result<(), String> {
    let args = expand_command(command, paths)?;
    spawn_detached(
        std::process::Command::new(&args[0])
            .args(&args[1..])
            .current_dir(&paths.dir),
    )
    .map_err(|err| tr!("Cannot start {}: {}", args[0].to_string_lossy(), err))
}

/// 啟動程式後不等它結束。Unix 上由背景執行緒回收，否則子行程結束後會變成殭屍行程。
pub fn spawn_detached(cmd: &mut std::process::Command) -> std::io::Result<()> {
    #[cfg_attr(windows, allow(unused_mut, unused_variables))]
    let mut child = cmd.spawn()?;
    #[cfg(not(windows))]
    let _ = std::thread::Builder::new()
        .name("reap-child".to_string())
        .spawn(move || child.wait());
    Ok(())
}

/// 透過 Windows UAC（`runas`）以系統管理員身分啟動程式。
#[cfg(windows)]
pub fn shell_execute_elevated(prog: &Path, args: &[String], dir: &Path) -> std::io::Result<()> {
    windows_impl::shell_execute_elevated(prog, args, dir)
}

/// 等待外部行程結束的結果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitPidOutcome {
    /// 目標行程已結束。
    Exited,
    /// 等待逾時，目標行程仍在執行。
    TimedOut,
    /// 等待過程被取消。
    Cancelled,
}

/// 檢查指定 PID 的行程是否仍在執行。
pub fn is_process_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        windows_impl::is_process_alive(pid)
    }
    #[cfg(unix)]
    {
        if pid == 0 {
            return false;
        }
        let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
        if rc == 0 {
            return true;
        }
        let err = std::io::Error::last_os_error();
        err.raw_os_error() != Some(libc::ESRCH)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = pid;
        false
    }
}

/// 等待指定 PID 的行程結束，期間支援逾時與取消旗標。
pub fn wait_for_process_exit(
    pid: u32,
    timeout: std::time::Duration,
    cancel: &std::sync::atomic::AtomicBool,
) -> WaitPidOutcome {
    #[cfg(windows)]
    {
        windows_impl::wait_for_process_exit(pid, timeout, cancel)
    }
    #[cfg(not(windows))]
    {
        use std::sync::atomic::Ordering;
        use std::time::{Duration, Instant};

        let deadline = Instant::now() + timeout;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return WaitPidOutcome::Cancelled;
            }
            if !is_process_alive(pid) {
                return WaitPidOutcome::Exited;
            }
            if Instant::now() >= deadline {
                return WaitPidOutcome::TimedOut;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// 可以交給系統開啟的網址；只接受網頁與郵件連結，避免文件內的連結啟動本機檔案或程式。
fn web_url(url: &str) -> Option<String> {
    let url = url.trim();
    let scheme = url.split_once(':')?.0.to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https" | "mailto") || url.contains(char::is_control) {
        return None;
    }
    // 引號與空白可能讓處理網址的程式多收到參數。
    Some(url.replace('"', "%22").replace(' ', "%20"))
}

/// 用系統預設的瀏覽器或郵件程式開啟網址。
pub fn open_url(url: &str) -> std::io::Result<()> {
    let url = web_url(url).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            tr!("Only web and mail links can be opened"),
        )
    })?;
    #[cfg(windows)]
    return windows_impl::shell_execute(&url, &[], Path::new(""));
    #[cfg(not(windows))]
    open_file(Path::new(&url))
}

/// 用內建編輯器開啟檔案：以另一個行程執行本程式，關閉後記憶體全部歸還系統。
pub fn edit_file_builtin(path: &Path) -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    spawn_detached(std::process::Command::new(exe).arg("--edit").arg(path))
}

/// 用系統的文字編輯器開啟檔案：Windows 為 Notepad，macOS 為預設文字編輯器
/// （`open -t`），其他 Unix 依 `xdg-open`。
pub fn edit_file(path: &Path) -> std::io::Result<()> {
    let mut cmd = if cfg!(windows) {
        std::process::Command::new("notepad.exe")
    } else if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("open");
        c.arg("-t");
        c
    } else {
        std::process::Command::new("xdg-open")
    };
    spawn_detached(cmd.arg(path))
}

/// 以自訂命令列或系統預設編輯器開啟檔案；`custom_cmd` 支援 `%1` 代表目標檔案路徑。
pub fn edit_file_with(path: &Path, custom_cmd: &str) -> std::io::Result<()> {
    let trimmed = custom_cmd.trim();
    if trimmed.is_empty() {
        return edit_file(path);
    }
    let tokens = split_command_tokens(trimmed);
    let Some((prog, rest)) = tokens.split_first() else {
        return edit_file(path);
    };
    let path_str = path.to_string_lossy();
    let mut replaced = false;
    let mut args = Vec::with_capacity(rest.len() + 1);
    for arg in rest {
        if arg.contains("%1") {
            replaced = true;
            args.push(arg.replace("%1", &path_str));
        } else {
            args.push(arg.clone());
        }
    }
    if !replaced {
        args.push(path_str.into_owned());
    }
    spawn_detached(std::process::Command::new(prog).args(&args))
}

/// 用內建比對視窗比對兩個檔案，與內建編輯器一樣在另一個行程執行。
pub fn compare_files_builtin(left: &Path, right: &Path) -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let mut command = std::process::Command::new(exe);
    spawn_detached(command.arg("--compare").arg(left).arg(right))
}

/// 用外部工具比對兩個檔案；直接啟動程式而不經過 shell。
pub fn compare_files_with(left: &Path, right: &Path, command: &str) -> std::io::Result<()> {
    let args = compare_args(left, right, command).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            tr!("Set the compare command in Settings > Tools & Viewer first."),
        )
    })?;
    spawn_detached(std::process::Command::new(&args[0]).args(&args[1..]))
}

/// 拆開命令列並代入 `%1`（左）與 `%2`（右）；都沒寫時附加在最後。沒有命令時回傳 `None`。
fn compare_args(left: &Path, right: &Path, command: &str) -> Option<Vec<OsString>> {
    let command = command.trim();
    // 直接貼上含空白的程式路徑時不必加引號。
    let tokens = if Path::new(command).is_file() {
        vec![command.to_string()]
    } else {
        split_command_tokens(command)
    };
    tokens.first().filter(|program| !program.is_empty())?;
    let mut replaced = false;
    let mut args = Vec::with_capacity(tokens.len() + 2);
    for token in &tokens {
        let mut arg = OsString::new();
        let mut rest = token.as_str();
        // 只代入一次，檔名中的 `%1` 不會再被解讀。
        while let Some(at) = rest.find("%1").into_iter().chain(rest.find("%2")).min() {
            arg.push(&rest[..at]);
            arg.push(if rest[at..].starts_with("%1") {
                left
            } else {
                right
            });
            rest = &rest[at + 2..];
            replaced = true;
        }
        arg.push(rest);
        args.push(arg);
    }
    if !replaced {
        args.extend([left, right].map(|path| path.as_os_str().to_owned()));
    }
    Some(args)
}

/// 設定畫面可選的常見比對工具：（名稱, 執行檔, 檔案之前的參數）。
///
/// Windows 的執行檔是相對於 Program Files 的路徑。
#[cfg(windows)]
const KNOWN_COMPARE_TOOLS: &[(&str, &str, &str)] = &[
    ("WinMerge", r"WinMerge\WinMergeU.exe", ""),
    ("Beyond Compare 5", r"Beyond Compare 5\BCompare.exe", ""),
    ("Beyond Compare 4", r"Beyond Compare 4\BCompare.exe", ""),
    ("DiffMerge", r"SourceGear\Common\DiffMerge\sgdm.exe", ""),
    ("KDiff3", r"KDiff3\bin\kdiff3.exe", ""),
    ("KDiff3", r"KDiff3\kdiff3.exe", ""),
    ("Meld", r"Meld\Meld.exe", ""),
    ("P4Merge", r"Perforce\p4merge.exe", ""),
    (
        "Visual Studio Code",
        r"Microsoft VS Code\Code.exe",
        "--diff ",
    ),
];
#[cfg(target_os = "macos")]
const KNOWN_COMPARE_TOOLS: &[(&str, &str, &str)] = &[
    ("FileMerge", "/usr/bin/opendiff", ""),
    (
        "Beyond Compare",
        "/Applications/Beyond Compare.app/Contents/MacOS/bcomp",
        "",
    ),
    (
        "DiffMerge",
        "/Applications/DiffMerge.app/Contents/MacOS/DiffMerge",
        "",
    ),
    (
        "KDiff3",
        "/Applications/kdiff3.app/Contents/MacOS/kdiff3",
        "",
    ),
    ("Meld", "/Applications/Meld.app/Contents/MacOS/Meld", ""),
    (
        "Visual Studio Code",
        "/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code",
        "--diff ",
    ),
];
#[cfg(not(any(windows, target_os = "macos")))]
const KNOWN_COMPARE_TOOLS: &[(&str, &str, &str)] = &[
    ("Meld", "meld", ""),
    ("KDiff3", "kdiff3", ""),
    ("Kompare", "kompare", ""),
    ("Beyond Compare", "bcompare", ""),
    ("DiffMerge", "diffmerge", ""),
    ("Visual Studio Code", "code", "--diff "),
];

/// 這台電腦已安裝的常見比對工具：（名稱, 命令列）。
pub fn installed_compare_tools() -> Vec<(&'static str, String)> {
    KNOWN_COMPARE_TOOLS
        .iter()
        .filter_map(|&(name, program, options)| {
            let path = compare_tool_path(program)?;
            let command = format!(r#""{}" {options}"%1" "%2""#, path.display());
            Some((name, command))
        })
        .collect()
}

/// 命令列對應的常見比對工具名稱；自訂命令回傳 `None`。
pub fn compare_tool_name(command: &str) -> Option<&'static str> {
    KNOWN_COMPARE_TOOLS
        .iter()
        .find(|(_, program, options)| {
            command
                .trim()
                .ends_with(&format!(r#"{program}" {options}"%1" "%2""#))
        })
        .map(|&(name, _, _)| name)
}

#[cfg(windows)]
fn compare_tool_path(program: &str) -> Option<PathBuf> {
    let user = std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("Programs"));
    ["ProgramFiles", "ProgramFiles(x86)"]
        .into_iter()
        .filter_map(|name| std::env::var_os(name).map(PathBuf::from))
        .chain(user)
        .map(|dir| dir.join(program))
        .find(|path| path.is_file())
}

#[cfg(not(windows))]
fn compare_tool_path(program: &str) -> Option<PathBuf> {
    super::archive_ext::resolve_executable(program)
}

/// 以自訂命令列或系統預設終端機在指定目錄開啟；`custom_cmd` 支援 `%d` 代表目標目錄路徑。
pub fn open_terminal_with(dir: &Path, custom_cmd: &str) -> std::io::Result<()> {
    let trimmed = custom_cmd.trim();
    if trimmed.is_empty() {
        return open_terminal(dir);
    }
    let target = if dir.is_dir() {
        dir
    } else {
        dir.parent().unwrap_or(dir)
    };
    let tokens = split_command_tokens(trimmed);
    let Some((prog, rest)) = tokens.split_first() else {
        return open_terminal(dir);
    };
    let dir_str = target.to_string_lossy();
    let args: Vec<String> = rest.iter().map(|a| a.replace("%d", &dir_str)).collect();
    #[cfg(windows)]
    return windows_impl::shell_execute(prog, &args, target);
    #[cfg(not(windows))]
    spawn_detached(
        std::process::Command::new(prog)
            .current_dir(target)
            .args(&args),
    )
}

/// 設定畫面可選的常見終端機：（名稱, 偵測用的 App 或執行檔名稱, `open_terminal_with` 的命令列）。
#[cfg(target_os = "macos")]
const KNOWN_TERMINALS: &[(&str, &str, &str)] = &[
    ("Terminal", "Terminal", r#"open -a Terminal "%d""#),
    ("iTerm", "iTerm", r#"open -a iTerm "%d""#),
    ("Ghostty", "Ghostty", r#"open -a Ghostty "%d""#),
    ("Warp", "Warp", r#"open -a Warp "%d""#),
    (
        "WezTerm",
        "WezTerm",
        r#"open -na WezTerm --args start --cwd "%d""#,
    ),
    (
        "kitty",
        "kitty",
        r#"open -na kitty --args --directory "%d""#,
    ),
    (
        "Alacritty",
        "Alacritty",
        r#"open -na Alacritty --args --working-directory "%d""#,
    ),
];
#[cfg(windows)]
const KNOWN_TERMINALS: &[(&str, &str, &str)] = &[
    // 用 `.`（目前目錄）而不是 `%d`：`wt` 會把路徑裡的 `;` 當成指令分隔。
    ("Windows Terminal", "wt", "wt -d ."),
    ("PowerShell 7", "pwsh", "pwsh"),
    ("Windows PowerShell", "powershell", "powershell"),
];
#[cfg(not(any(windows, target_os = "macos")))]
const KNOWN_TERMINALS: &[(&str, &str, &str)] = &[
    ("GNOME Terminal", "gnome-terminal", "gnome-terminal"),
    ("Konsole", "konsole", "konsole"),
    ("Xfce Terminal", "xfce4-terminal", "xfce4-terminal"),
    ("Ghostty", "ghostty", r#"ghostty --working-directory="%d""#),
    ("WezTerm", "wezterm", r#"wezterm start --cwd "%d""#),
    ("kitty", "kitty", "kitty"),
    ("Alacritty", "alacritty", "alacritty"),
    ("foot", "foot", "foot"),
    ("xterm", "xterm", "xterm"),
];

/// 這台電腦已安裝的常見終端機：（名稱, 命令列）。
pub fn installed_terminals() -> Vec<(&'static str, &'static str)> {
    KNOWN_TERMINALS
        .iter()
        .filter(|(_, program, _)| terminal_installed(program))
        .map(|&(name, _, command)| (name, command))
        .collect()
}

/// 命令列對應的常見終端機名稱；自訂命令回傳 `None`。
pub fn terminal_name(command: &str) -> Option<&'static str> {
    KNOWN_TERMINALS
        .iter()
        .find(|(_, _, known)| *known == command.trim())
        .map(|&(name, _, _)| name)
}

#[cfg(target_os = "macos")]
fn terminal_installed(app: &str) -> bool {
    let bundle = format!("{app}.app");
    let home_apps = std::env::home_dir().map(|home| home.join("Applications"));
    [
        "/Applications",
        "/Applications/Utilities",
        "/System/Applications/Utilities",
    ]
    .into_iter()
    .map(std::path::PathBuf::from)
    .chain(home_apps)
    .any(|dir| dir.join(&bundle).is_dir())
}

#[cfg(not(target_os = "macos"))]
fn terminal_installed(program: &str) -> bool {
    super::archive_ext::resolve_executable(program).is_some()
}

#[cfg(not(windows))]
mod unix_impl {
    use super::{DriveInfo, spawn_detached};
    use std::ffi::CString;
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    #[cfg(target_os = "macos")]
    use std::process::Stdio;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    // macOS：透過 JXA（osascript -l JavaScript）讀寫 NSPasteboard 的檔案 URL，
    // 讓 Finder 可以互相貼上。其他 Unix 沒有統一的檔案剪貼簿，只用程式內剪貼簿。
    #[cfg(target_os = "macos")]
    const PB_WRITE: &str = r#"ObjC.import("AppKit");
function run(argv) {
  var pb = $.NSPasteboard.generalPasteboard;
  pb.clearContents;
  var items = $.NSMutableArray.array;
  for (var i = 0; i < argv.length; i++) { items.addObject($.NSURL.fileURLWithPath(argv[i])); }
  if (argv.length > 0) { pb.writeObjects(items); }
  return "";
}"#;

    #[cfg(target_os = "macos")]
    const PB_READ: &str = r#"ObjC.import("AppKit");
function run(argv) {
  var pb = $.NSPasteboard.generalPasteboard;
  var urls = pb.readObjectsForClassesOptions($([$.NSURL]), $({}));
  var out = [];
  if (urls) {
    for (var i = 0; i < urls.count; i++) {
      var u = urls.objectAtIndex(i);
      if (u.isFileURL) { out.push(ObjC.unwrap(u.path)); }
    }
  }
  return out.join("\u0000");
}"#;

    #[cfg(target_os = "macos")]
    fn run_jxa(script: &str, args: &[&std::ffi::OsStr]) -> io::Result<String> {
        let output = Command::new("osascript")
            .args(["-l", "JavaScript", "-e", script])
            .args(args)
            .stdin(Stdio::null())
            .output()?;
        if !output.status.success() {
            return Err(io::Error::other(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    #[cfg(target_os = "macos")]
    pub fn clipboard_clear() -> io::Result<()> {
        // 單元測試不動使用者真實的系統剪貼簿。
        if cfg!(test) {
            return Ok(());
        }
        run_jxa(PB_WRITE, &[]).map(|_| ())
    }

    #[cfg(target_os = "macos")]
    pub fn clipboard_write_paths(paths: &[PathBuf], _cut: bool) -> io::Result<()> {
        if cfg!(test) {
            return Ok(());
        }
        let args: Vec<&std::ffi::OsStr> = paths.iter().map(|p| p.as_os_str()).collect();
        run_jxa(PB_WRITE, &args).map(|_| ())
    }

    #[cfg(target_os = "macos")]
    pub fn clipboard_read_paths() -> io::Result<(Vec<PathBuf>, Option<bool>)> {
        // 單元測試不讀使用者真實的系統剪貼簿，否則結果會隨本機剪貼簿內容而變。
        if cfg!(test) {
            return Ok((Vec::new(), None));
        }
        let text = run_jxa(PB_READ, &[])?;
        // 以 NUL 分隔：檔名本身可能含換行。
        let paths = text
            .trim_end_matches('\n')
            .split('\0')
            .filter(|line| !line.is_empty())
            .map(PathBuf::from)
            .collect();
        // macOS 剪貼簿沒有「剪下」語意。
        Ok((paths, None))
    }

    // 單元測試不動使用者真實的系統剪貼簿。
    #[cfg(target_os = "linux")]
    pub fn clipboard_clear() -> io::Result<()> {
        if cfg!(test) {
            return Ok(());
        }
        crate::core::clipboard_linux::clear()
    }

    #[cfg(target_os = "linux")]
    pub fn clipboard_write_paths(paths: &[PathBuf], cut: bool) -> io::Result<()> {
        if cfg!(test) {
            return Ok(());
        }
        crate::core::clipboard_linux::write_paths(paths, cut)
    }

    #[cfg(target_os = "linux")]
    pub fn clipboard_read_paths() -> io::Result<(Vec<PathBuf>, Option<bool>)> {
        if cfg!(test) {
            return Ok((Vec::new(), None));
        }
        crate::core::clipboard_linux::read_paths()
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    pub fn clipboard_clear() -> io::Result<()> {
        Ok(())
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    pub fn clipboard_write_paths(_paths: &[PathBuf], _cut: bool) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            tr!("file clipboard is not implemented on this platform"),
        ))
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    pub fn clipboard_read_paths() -> io::Result<(Vec<PathBuf>, Option<bool>)> {
        Ok((Vec::new(), None))
    }

    pub fn format_local_datetime(time: SystemTime) -> String {
        format_local_datetime_with(time, super::DateFormat::Standard)
    }

    pub fn format_local_datetime_with(time: SystemTime, format: super::DateFormat) -> String {
        let secs = match time.duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_secs() as libc::time_t,
            Err(e) => -(e.duration().as_secs() as libc::time_t),
        };
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        if unsafe { libc::localtime_r(&secs, &mut tm) }.is_null() {
            return "-".to_string();
        }
        match format {
            super::DateFormat::Standard => format!(
                "{:04}-{:02}-{:02} {:02}:{:02}",
                tm.tm_year + 1900,
                tm.tm_mon + 1,
                tm.tm_mday,
                tm.tm_hour,
                tm.tm_min
            ),
            super::DateFormat::WithSeconds => format!(
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                tm.tm_year + 1900,
                tm.tm_mon + 1,
                tm.tm_mday,
                tm.tm_hour,
                tm.tm_min,
                tm.tm_sec
            ),
            super::DateFormat::DateOnly => format!(
                "{:04}-{:02}-{:02}",
                tm.tm_year + 1900,
                tm.tm_mon + 1,
                tm.tm_mday
            ),
        }
    }

    /// 檔案資料的識別碼；同一個檔案的硬連結會得到相同的值。
    pub fn hard_link_id(path: &Path) -> Option<(u64, u64)> {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path).ok()?;
        #[allow(clippy::unnecessary_cast)]
        Some((meta.dev() as u64, meta.ino() as u64))
    }

    pub fn local_datetime_to_system_time(
        year: u16,
        month: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
    ) -> Option<SystemTime> {
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        tm.tm_year = i32::from(year) - 1900;
        tm.tm_mon = i32::from(month) - 1;
        tm.tm_mday = i32::from(day);
        tm.tm_hour = i32::from(hour);
        tm.tm_min = i32::from(minute);
        tm.tm_sec = i32::from(second);
        tm.tm_isdst = -1;
        let secs = unsafe { libc::mktime(&mut tm) };
        if secs == -1 {
            return None;
        }
        if secs >= 0 {
            UNIX_EPOCH.checked_add(Duration::from_secs(secs as u64))
        } else {
            UNIX_EPOCH.checked_sub(Duration::from_secs(secs.unsigned_abs()))
        }
    }

    pub fn free_space(path: &Path) -> Option<(u64, u64)> {
        let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c_path.as_ptr(), &mut st) } != 0 {
            return None;
        }
        let frsize = if st.f_frsize == 0 {
            st.f_bsize
        } else {
            st.f_frsize
        } as u64;
        Some((
            (st.f_bavail as u64).saturating_mul(frsize),
            (st.f_blocks as u64).saturating_mul(frsize),
        ))
    }

    fn drive(root: String, kind: &'static str) -> DriveInfo {
        let space = free_space(Path::new(&root));
        DriveInfo {
            root,
            kind,
            free_bytes: space.map(|s| s.0),
            total_bytes: space.map(|s| s.1),
        }
    }

    /// 掛載點：根目錄 + macOS 家目錄與 `/Volumes/*`（略過指回 `/` 的開機磁碟連結與系統隱藏的磁碟區）、
    /// Linux `/run/media/<user>/*`（Arch、Fedora）、`/media/<user>/*`（Debian、Ubuntu）、`/mnt/*`，
    /// 以及 `/proc/mounts` 中的 SMB/CIFS 與 GVFS 網路掛載點。
    pub fn drives() -> Vec<DriveInfo> {
        let mut out = vec![drive("/".to_string(), tr!("Fixed"))];
        if cfg!(target_os = "macos")
            && let Some(home) = std::env::home_dir()
        {
            out.push(drive(home.display().to_string(), tr!("Home")));
        }
        let root_dev = device_of(Path::new("/"));
        for base in ["/Volumes", "/mnt"] {
            push_mounts(&mut out, Path::new(base), &[root_dev]);
        }
        if let Some(user) = std::env::var_os("USER") {
            for base in ["/media", "/run/media"] {
                let base = Path::new(base).join(&user);
                // `/run` 是 tmpfs：卸載後殘留的空目錄與上層同裝置，不是掛載點。
                push_mounts(&mut out, &base, &[root_dev, device_of(&base)]);
            }
        }
        #[cfg(target_os = "linux")]
        push_linux_network_mounts(&mut out);
        out
    }

    #[cfg(target_os = "linux")]
    fn push_linux_network_mounts(out: &mut Vec<DriveInfo>) {
        use crate::core::smb_native::parse_proc_smb_mounts;

        let push_or_mark_network = |out: &mut Vec<DriveInfo>, dir: &Path| {
            let trimmed = dir.to_string_lossy().trim_end_matches('/').to_string();
            if trimmed.is_empty() {
                return;
            }
            let root = format!("{trimmed}/");
            if let Some(existing) = out.iter_mut().find(|d| d.root == root) {
                existing.kind = tr!("Network");
            } else {
                out.push(drive(root, tr!("Network")));
            }
        };

        if let Ok(content) = std::fs::read_to_string("/proc/mounts") {
            let mut mounts = parse_proc_smb_mounts(&content);
            mounts.sort_by(|a, b| a.mount_point.cmp(&b.mount_point));
            for mount in mounts {
                if mount.mount_point.is_dir() {
                    push_or_mark_network(out, &mount.mount_point);
                }
            }
        }

        let gvfs_root = if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
            PathBuf::from(dir).join("gvfs")
        } else {
            let uid = unsafe { libc::getuid() };
            PathBuf::from(format!("/run/user/{uid}/gvfs"))
        };
        if let Ok(entries) = std::fs::read_dir(&gvfs_root) {
            let mut gvfs_dirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            gvfs_dirs.sort();
            for dir in gvfs_dirs {
                push_or_mark_network(out, &dir);
            }
        }
    }

    pub fn drive_roots() -> Vec<String> {
        drives().into_iter().map(|drive| drive.root).collect()
    }

    fn device_of(path: &Path) -> Option<u64> {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).ok().map(|m| m.dev())
    }

    fn push_mounts(out: &mut Vec<DriveInfo>, base: &Path, exclude: &[Option<u64>]) {
        for mount in mounted_dirs(base, exclude) {
            #[cfg(target_os = "macos")]
            if is_nobrowse(&mount) {
                continue;
            }
            out.push(drive(format!("{}/", mount.display()), tr!("Volume")));
        }
    }

    /// 磁碟區是否以 `nobrowse` 掛載（例如 Recovery）；Finder 同樣不顯示這類磁碟區。
    #[cfg(target_os = "macos")]
    pub(super) fn is_nobrowse(path: &Path) -> bool {
        let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        let mut st: libc::statfs = unsafe { std::mem::zeroed() };
        let ok = unsafe { libc::statfs(c_path.as_ptr(), &mut st) } == 0;
        ok && st.f_flags & libc::MNT_DONTBROWSE as u32 != 0
    }

    /// `base` 底下裝置不在 `exclude` 內的資料夾，依名稱排序。
    pub(super) fn mounted_dirs(base: &Path, exclude: &[Option<u64>]) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(base) else {
            return Vec::new();
        };
        let mut mounts: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir() && !exclude.contains(&device_of(p)))
            .collect();
        mounts.sort();
        mounts
    }

    pub fn open_file(path: &Path) -> io::Result<()> {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        spawn_detached(Command::new(opener).arg(path))
    }

    fn trash_dir() -> io::Result<(PathBuf, Option<PathBuf>)> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, tr!("HOME is not set")))?;
        if cfg!(target_os = "macos") {
            return Ok((home.join(".Trash"), None));
        }
        let base = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share"))
            .join("Trash");
        Ok((base.join("files"), Some(base.join("info"))))
    }

    /// 垃圾桶工作階段（macOS `~/.Trash`；其他 Unix 為 XDG Trash）。
    /// 開啟時只建立一次目錄，後續逐項搬移不重複查詢或建立目錄。
    pub struct TrashBin {
        files_dir: PathBuf,
        info_dir: Option<PathBuf>,
        /// 其他磁碟區的垃圾桶所屬的磁碟區根目錄；家目錄垃圾桶為 `None`。
        /// XDG 規格要求前者的 `Path=` 寫成相對於此目錄的路徑，隨身碟換掛載點後仍可還原。
        volume_root: Option<PathBuf>,
    }

    impl TrashBin {
        pub fn open() -> io::Result<Self> {
            let (files_dir, info_dir) = trash_dir()?;
            std::fs::create_dir_all(&files_dir)?;
            if let Some(info) = &info_dir {
                std::fs::create_dir_all(info)?;
            }
            Ok(Self {
                files_dir,
                info_dir,
                volume_root: None,
            })
        }

        /// 開啟（必要時建立）磁碟區根目錄 `root` 上的 XDG 垃圾桶：
        /// 優先用管理者建立的 `.Trash/<uid>`，否則用 `.Trash-<uid>`。
        #[cfg_attr(target_os = "macos", allow(dead_code))] // macOS 只有測試使用。
        pub(super) fn open_on_volume(root: &Path) -> io::Result<Self> {
            use std::os::unix::fs::MetadataExt;
            const STICKY_BIT: u32 = 0o1000;
            let uid = unsafe { libc::getuid() };
            let shared = root.join(".Trash");
            // 規格要求共用的 `.Trash` 不得是符號連結且須有 sticky bit，否則其他使用者可能動手腳。
            let shared_ok = shared
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir() && m.mode() & STICKY_BIT != 0);
            if shared_ok && let Ok(bin) = Self::create_private(root, &shared.join(uid.to_string()))
            {
                return Ok(bin);
            }
            Self::create_private(root, &root.join(format!(".Trash-{uid}")))
        }

        /// 建立只有自己能存取的垃圾桶目錄；既有目錄若是符號連結或屬於別人則拒絕使用。
        #[cfg_attr(target_os = "macos", allow(dead_code))]
        fn create_private(root: &Path, base: &Path) -> io::Result<Self> {
            use std::os::unix::fs::{DirBuilderExt, MetadataExt};
            let mut builder = std::fs::DirBuilder::new();
            builder.mode(0o700);
            match builder.create(base) {
                Err(err) if err.kind() != io::ErrorKind::AlreadyExists => return Err(err),
                _ => {}
            }
            let meta = base.symlink_metadata()?;
            if !meta.is_dir() || meta.uid() != unsafe { libc::getuid() } {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    tr!("{} is not a Trash folder you own", base.display()),
                ));
            }
            let (files_dir, info_dir) = (base.join("files"), base.join("info"));
            builder.recursive(true);
            builder.create(&files_dir)?;
            builder.create(&info_dir)?;
            Ok(Self {
                files_dir,
                info_dir: Some(info_dir),
                volume_root: Some(root.to_path_buf()),
            })
        }

        #[cfg(test)]
        pub(super) fn with_dirs(files_dir: PathBuf, info_dir: Option<PathBuf>) -> Self {
            Self {
                files_dir,
                info_dir,
                volume_root: None,
            }
        }

        /// 把指定路徑移進垃圾桶；項目在其他磁碟區時改用該磁碟區自己的垃圾桶。
        /// 失敗時原檔不變，不會改為永久刪除。
        pub fn recycle(&self, paths: &[PathBuf]) -> io::Result<()> {
            for path in paths {
                match self.recycle_one(path) {
                    Err(err) if err.raw_os_error() == Some(libc::EXDEV) => {
                        recycle_on_own_volume(path).map_err(|err| {
                            io::Error::new(
                                err.kind(),
                                tr!(
                                    "Cannot use the Trash on the volume of {}: {}",
                                    path.display(),
                                    err
                                ),
                            )
                        })?;
                    }
                    result => result?,
                }
            }
            Ok(())
        }

        /// 把單一項目移進這個垃圾桶；跨磁碟區時傳回 `EXDEV`。
        pub(super) fn recycle_one(&self, path: &Path) -> io::Result<()> {
            let name = path
                .file_name()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, tr!("invalid path")))?
                .to_string_lossy()
                .into_owned();
            let (stem, ext) = match name.rfind('.') {
                Some(i) if i > 0 => (&name[..i], &name[i..]),
                _ => (name.as_str(), ""),
            };
            let origin_line = match &self.info_dir {
                Some(_) => {
                    let origin = resolve_trash_origin(path)?;
                    let recorded = self
                        .volume_root
                        .as_ref()
                        .and_then(|root| origin.strip_prefix(root).ok())
                        .unwrap_or(&origin);
                    Some(percent_encode_path(recorded))
                }
                None => None,
            };
            let mut target_name = name.clone();
            let mut n = 1;
            // 先以 create_new 建立 XDG `.trashinfo`（僅非 macOS Unix）作為名稱的原子鎖，
            // 若後續 rename 失敗則清掉避免殘留孤兒檔。
            let trashinfo_path = loop {
                if self
                    .files_dir
                    .join(&target_name)
                    .symlink_metadata()
                    .is_err()
                {
                    match (&self.info_dir, &origin_line) {
                        (Some(info), Some(origin)) => {
                            let info_path = info.join(format!("{}.trashinfo", target_name));
                            match std::fs::OpenOptions::new()
                                .write(true)
                                .create_new(true)
                                .open(&info_path)
                            {
                                Ok(mut file) => {
                                    use std::io::Write;
                                    let content = format!(
                                        "[Trash Info]\nPath={}\nDeletionDate={}\n",
                                        origin,
                                        trash_timestamp()
                                    );
                                    if let Err(err) = file.write_all(content.as_bytes()) {
                                        let _ = std::fs::remove_file(&info_path);
                                        return Err(err);
                                    }
                                    break Some(info_path);
                                }
                                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                                Err(err) => return Err(err),
                            }
                        }
                        _ => break None,
                    }
                }
                n += 1;
                target_name = format!("{stem} {n}{ext}");
            };
            if let Err(err) = std::fs::rename(path, self.files_dir.join(&target_name)) {
                if let Some(info_path) = trashinfo_path {
                    let _ = std::fs::remove_file(info_path);
                }
                return Err(err);
            }
            Ok(())
        }
    }

    /// 移進項目所在磁碟區的垃圾桶（`.Trashes/<uid>`），由系統建立目錄與處理同名。
    #[cfg(target_os = "macos")]
    fn recycle_on_own_volume(path: &Path) -> io::Result<()> {
        use objc2_foundation::{NSFileManager, NSURL};
        let url = NSURL::from_file_path(path)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, tr!("invalid path")))?;
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|err| io::Error::other(err.localizedDescription().to_string()))
    }

    /// 移進項目所在磁碟區的 XDG 垃圾桶。
    #[cfg(not(target_os = "macos"))]
    fn recycle_on_own_volume(path: &Path) -> io::Result<()> {
        TrashBin::open_on_volume(&volume_root(path)?)?.recycle_one(path)
    }

    /// 項目所在磁碟區的根目錄：從上層資料夾往上找，直到裝置改變為止。
    /// 不看項目本身，因為符號連結要跟著它所在的磁碟區，而不是它指向的位置。
    #[cfg(not(target_os = "macos"))]
    fn volume_root(path: &Path) -> io::Result<PathBuf> {
        let origin = resolve_trash_origin(path)?;
        let mut root = origin
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, tr!("invalid path")))?;
        let device = device_of(root);
        while let Some(parent) = root.parent()
            && device_of(parent) == device
        {
            root = parent;
        }
        Ok(root.to_path_buf())
    }

    /// XDG Trash 規格要求 `Path=` 以 RFC 2396 percent-encoding 編碼原始位元組。
    pub(in crate::core) fn percent_encode_path(path: &Path) -> String {
        let mut out = String::new();
        for &b in path.as_os_str().as_bytes() {
            if b.is_ascii_alphanumeric() || b"/-_.!~*'()".contains(&b) {
                out.push(b as char);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    }

    /// 解析要寫入 XDG `.trashinfo` 的原始絕對路徑，不跟隨目標本身的符號連結（壞掉的 symlink 也能處理）。
    fn resolve_trash_origin(path: &Path) -> io::Result<PathBuf> {
        let abs = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()?.join(path)
        };
        if let (Some(parent), Some(file_name)) = (abs.parent(), abs.file_name())
            && let Ok(canon_parent) = std::fs::canonicalize(parent)
        {
            return Ok(canon_parent.join(file_name));
        }
        Ok(abs)
    }

    /// 把項目移到垃圾桶（macOS `~/.Trash`；其他 Unix 為 XDG Trash）。
    /// 跨磁碟區的處理見 `TrashBin::recycle`。
    pub fn recycle_paths(paths: &[PathBuf]) -> io::Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        TrashBin::open()?.recycle(paths)
    }

    fn trash_timestamp() -> String {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as libc::time_t)
            .unwrap_or(0);
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        unsafe { libc::localtime_r(&secs, &mut tm) };
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec
        )
    }

    pub fn spawn_shell_command(command: &str, cwd: &Path) -> io::Result<()> {
        // spawn 本身不會等待；不再附加 `&`（會被 `#` 註解吃掉或與指令尾端的 `&` 衝突）。
        spawn_detached(Command::new("sh").current_dir(cwd).args(["-c", command]))
    }

    /// 在系統檔案管理員中顯示並選取指定項目（macOS 使用 `open -R`；Linux 使用 D-Bus 的
    /// `FileManager1.ShowItems`，不支援時改以 `xdg-open` 開啟所在資料夾）。
    pub fn reveal_in_file_manager(path: &Path) -> io::Result<()> {
        if cfg!(target_os = "macos") {
            return spawn_detached(Command::new("open").arg("-R").arg(path));
        }
        // 根目錄沒有上層資料夾可供選取，直接開啟。
        #[cfg(target_os = "linux")]
        if path.parent().is_some() {
            let path = path.to_path_buf();
            // 檔案管理員可能要先啟動才會回應，放到背景執行緒等待，避免卡住畫面。
            // 此時已無法把錯誤回報給 UI，所以只記錄到 stderr。
            return std::thread::Builder::new()
                .name("show-items".to_string())
                .spawn(move || {
                    if show_items(&path).is_err()
                        && let Err(err) = open_containing_dir(&path)
                    {
                        eprintln!("xdg-open: {err}");
                    }
                })
                .map(|_| ());
        }
        open_containing_dir(path)
    }

    /// 以 `xdg-open` 開啟資料夾；`path` 是檔案時開啟它所在的資料夾。
    fn open_containing_dir(path: &Path) -> io::Result<()> {
        let dir = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        spawn_detached(Command::new("xdg-open").arg(dir))
    }

    /// 透過 session bus 請檔案管理員開啟上層資料夾並選取 `path`，會等到對方回應才返回。
    #[cfg(target_os = "linux")]
    fn show_items(path: &Path) -> Result<(), Box<dyn std::error::Error>> {
        let uri = file_uri(path)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            let connection = zbus::Connection::session().await?;
            connection
                .call_method(
                    Some("org.freedesktop.FileManager1"),
                    "/org/freedesktop/FileManager1",
                    Some("org.freedesktop.FileManager1"),
                    "ShowItems",
                    // 參數為 URI 清單與 startup ID（沒有則為空字串）。
                    &(vec![uri], ""),
                )
                .await?;
            Ok(())
        })
    }

    /// 把路徑轉成 `file://` URI；相對路徑先補成絕對路徑，不跟隨符號連結。
    #[cfg(target_os = "linux")]
    pub(super) fn file_uri(path: &Path) -> io::Result<String> {
        let abs = std::path::absolute(path)?;
        Ok(format!("file://{}", percent_encode_path(&abs)))
    }

    /// 在指定目錄開啟系統終端機（macOS 開啟 Terminal.app；Linux 依序嘗試常見終端機）。
    pub fn open_terminal(dir: &Path) -> io::Result<()> {
        let target = if dir.is_dir() {
            dir
        } else {
            dir.parent().unwrap_or(dir)
        };
        if cfg!(target_os = "macos") {
            return spawn_detached(Command::new("open").args(["-a", "Terminal"]).arg(target));
        }
        let candidates = [
            // 桌面設定的預設終端機優先。
            "xdg-terminal-exec",
            "x-terminal-emulator",
            "gnome-terminal",
            "konsole",
            "xfce4-terminal",
            "alacritty",
            "kitty",
            "foot",
            "ghostty",
            "xterm",
        ];
        spawn_first_available(&candidates, target)
    }

    /// 在 `dir` 啟動第一個能執行的程式。
    pub(super) fn spawn_first_available(programs: &[&str], dir: &Path) -> io::Result<()> {
        let mut last_err = None;
        for program in programs {
            match spawn_detached(Command::new(program).current_dir(dir)) {
                Ok(()) => return Ok(()),
                Err(err) => last_err = Some(err),
            }
        }
        Err(last_err.unwrap_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, tr!("No terminal emulator found"))
        }))
    }
}

#[cfg(target_os = "linux")]
pub(super) use unix_impl::percent_encode_path;
#[cfg(not(windows))]
pub use unix_impl::{
    TrashBin, clipboard_clear, clipboard_read_paths, clipboard_write_paths, drive_roots, drives,
    format_local_datetime, format_local_datetime_with, free_space, hard_link_id,
    local_datetime_to_system_time, open_file, open_terminal, recycle_paths, reveal_in_file_manager,
    spawn_shell_command,
};
#[cfg(windows)]
pub use windows_impl::{
    RecycleError, RecycleUpdate, TrashBin, clipboard_clear, clipboard_read_paths,
    clipboard_write_paths, drive_roots, drives, format_local_datetime, format_local_datetime_with,
    free_space, hard_link_id, local_datetime_to_system_time, open_file, open_terminal,
    recycle_paths, reveal_in_file_manager, spawn_shell_command,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn only_web_and_mail_urls_can_be_opened() {
        for url in [
            "http://a.test",
            "HTTPS://a.test/x?a=1&b=2",
            "mailto:a@b.test",
        ] {
            assert_eq!(super::web_url(url).as_deref(), Some(url));
        }
        assert_eq!(
            super::web_url(" https://a.test/x \"y ").as_deref(),
            Some("https://a.test/x%20%22y")
        );
        for url in [
            "",
            "#top",
            "../b.html",
            "/bin/sh",
            "C:\\a.exe",
            "\\\\host\\a.exe",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "-a",
            "https://a.test/\nx",
        ] {
            assert_eq!(super::web_url(url), None, "{url}");
        }
    }

    #[test]
    fn path_key_normalises_trailing_separator_and_nesting() {
        #[cfg(windows)]
        let (parent, child, other) = (r"C:\Work\", r"c:\work\sub", r"C:\Workshop");
        #[cfg(not(windows))]
        let (parent, child, other) = ("/work/", "/work/sub", "/workshop");
        assert!(same_path(
            Path::new(parent),
            &PathBuf::from(parent.trim_end_matches(['/', '\\']))
        ));
        assert!(is_same_or_inside(Path::new(parent), Path::new(child)));
        assert!(!is_same_or_inside(Path::new(parent), Path::new(other)));
        #[cfg(not(windows))]
        assert!(is_same_or_inside(Path::new("/"), Path::new("/any/thing")));
    }

    #[test]
    fn local_datetime_round_trips() {
        let t = local_datetime_to_system_time(2024, 7, 15, 13, 45, 0).unwrap();
        assert_eq!(format_local_datetime(t), "2024-07-15 13:45");
    }

    #[test]
    fn reports_free_space_and_drives() {
        let (free, total) = free_space(&std::env::temp_dir()).expect("free space");
        assert!(total > 0 && free <= total);
        assert!(!drives().is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn drives_offer_home_and_hide_nobrowse_volumes() {
        use std::path::Path;
        // `/dev` 一律以 nobrowse 掛載，`/` 則否。
        assert!(unix_impl::is_nobrowse(Path::new("/dev")));
        assert!(!unix_impl::is_nobrowse(Path::new("/")));

        let drives = drives();
        let home = std::env::home_dir().unwrap();
        assert!(drives.iter().any(|d| Path::new(&d.root) == home));
        assert!(
            drives
                .iter()
                .filter(|d| d.root.starts_with("/Volumes/"))
                .all(|d| !unix_impl::is_nobrowse(Path::new(&d.root)))
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn mounted_dirs_skip_files_and_excluded_devices() {
        use std::os::unix::fs::MetadataExt;
        let root = std::env::temp_dir().join(format!("rscommander_mounts_{}", std::process::id()));
        for name in ["b", "a"] {
            std::fs::create_dir_all(root.join(name)).unwrap();
        }
        std::fs::write(root.join("file"), "x").unwrap();
        let device = std::fs::metadata(&root).unwrap().dev();
        assert_eq!(
            unix_impl::mounted_dirs(&root, &[None]),
            [root.join("a"), root.join("b")]
        );
        assert!(unix_impl::mounted_dirs(&root, &[Some(device)]).is_empty());
        assert!(unix_impl::mounted_dirs(&root.join("missing"), &[]).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 找不到的程式要跳過；啟動的程式在指定目錄執行，結束後不留下殭屍行程。
    #[cfg(not(windows))]
    #[test]
    fn first_available_program_runs_in_dir_and_is_reaped() {
        use std::time::{Duration, Instant};
        let root = std::env::temp_dir().join(format!("rscommander_spawn_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let script = root.join("tool");
        // 由子行程寫出執行檔，避免其他測試同時 fork 時造成 ETXTBSY。
        let made = std::process::Command::new("sh")
            .arg("-c")
            .arg("printf '#!/bin/sh\\necho $$ > pid.tmp\\nmv pid.tmp pid\\n' > \"$1\"; chmod 755 \"$1\"")
            .arg("sh")
            .arg(&script)
            .status()
            .unwrap();
        assert!(made.success());
        let program = script.to_str().unwrap();
        unix_impl::spawn_first_available(&["rscommander-no-such-program", program], &root).unwrap();

        let deadline = Instant::now() + Duration::from_secs(10);
        let wait_for = |done: &dyn Fn() -> bool, what: &str| {
            while !done() {
                assert!(Instant::now() < deadline, "{what}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        wait_for(&|| root.join("pid").exists(), "程式沒有在指定目錄執行");
        let pid: libc::pid_t = std::fs::read_to_string(root.join("pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // 殭屍行程仍可收到訊號 0；回收後才會回報不存在。
        wait_for(&|| unsafe { libc::kill(pid, 0) } != 0, "子行程沒有被回收");

        assert!(unix_impl::spawn_first_available(&["rscommander-no-such-program"], &root).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_trash_bin_handles_broken_symlink_and_cleans_orphan_trashinfo() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!(
            "rscommander_trash_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let files_dir = root.join("trash/files");
        let info_dir = root.join("trash/info");
        std::fs::create_dir_all(&files_dir).unwrap();
        std::fs::create_dir_all(&info_dir).unwrap();

        let bin = unix_impl::TrashBin::with_dirs(files_dir.clone(), Some(info_dir.clone()));

        // 壞掉的 symlink 應可順利移進垃圾桶，且 .trashinfo 保留該 symlink 本身路徑。
        let broken_link = root.join("dangling.lnk");
        symlink(root.join("does_not_exist"), &broken_link).unwrap();
        bin.recycle(std::slice::from_ref(&broken_link)).unwrap();
        assert!(broken_link.symlink_metadata().is_err());
        assert!(files_dir.join("dangling.lnk").symlink_metadata().is_ok());
        let info_text = std::fs::read_to_string(info_dir.join("dangling.lnk.trashinfo")).unwrap();
        assert!(info_text.contains("dangling.lnk"));

        // rename 失敗（來源不存在）時，不應殘留孤兒 .trashinfo。
        let missing = root.join("missing.txt");
        assert!(bin.recycle(std::slice::from_ref(&missing)).is_err());
        assert!(!info_dir.join("missing.txt.trashinfo").exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 以暫時掛載的磁碟映像檔實測；映像檔外的垃圾桶用暫存目錄代替。
    #[cfg(target_os = "macos")]
    #[test]
    fn items_on_another_volume_go_to_that_volumes_trash() {
        use std::os::unix::fs::symlink;
        use std::process::Command;

        struct Image(PathBuf);
        impl Image {
            fn hdiutil(&self, args: &[&str]) -> bool {
                Command::new("hdiutil")
                    .args(args)
                    .current_dir(&self.0)
                    .output()
                    .unwrap()
                    .status
                    .success()
            }
        }
        impl Drop for Image {
            fn drop(&mut self) {
                // 卸載失敗時保留暫存目錄，避免刪到仍掛載中的內容。
                if self.hdiutil(&["detach", "-force", "vol"]) {
                    let _ = std::fs::remove_dir_all(&self.0);
                }
            }
        }

        let root = std::env::temp_dir().join(format!("rscommander_dmg_{}", std::process::id()));
        std::fs::create_dir_all(root.join("home_trash")).unwrap();
        let image = Image(root.clone());
        assert!(image.hdiutil(&["create", "-size", "8m", "-fs", "HFS+", "t.dmg"]));
        assert!(image.hdiutil(&["attach", "-nobrowse", "-mountpoint", "vol", "t.dmg"]));
        let vol = root.join("vol");
        let bin = unix_impl::TrashBin::with_dirs(root.join("home_trash"), None);
        let trash = vol.join(format!(".Trashes/{}", unsafe { libc::getuid() }));

        let file = vol.join("中 文.txt");
        std::fs::write(&file, "first").unwrap();
        let dir = vol.join("dir");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("inner.txt"), "inner").unwrap();
        // 符號連結只移動連結本身，不動它指向的檔案。
        let target = vol.join("target.txt");
        std::fs::write(&target, "target").unwrap();
        let link = vol.join("link");
        symlink(&target, &link).unwrap();
        let dangling = vol.join("dangling");
        symlink(vol.join("nowhere"), &dangling).unwrap();

        bin.recycle(&[file.clone(), dir.clone(), link.clone(), dangling.clone()])
            .unwrap();
        for path in [&file, &dir, &link, &dangling] {
            assert!(path.symlink_metadata().is_err(), "{}", path.display());
        }
        assert_eq!(
            std::fs::read_to_string(trash.join("中 文.txt")).unwrap(),
            "first"
        );
        assert!(trash.join("dir/inner.txt").exists());
        assert!(trash.join("link").is_symlink() && trash.join("dangling").is_symlink());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "target");

        // 垃圾桶內已有同名項目時兩份都保留。
        std::fs::write(&file, "second").unwrap();
        bin.recycle(std::slice::from_ref(&file)).unwrap();
        assert!(!file.exists());
        assert_eq!(
            std::fs::read_to_string(trash.join("中 文.txt")).unwrap(),
            "first"
        );
        // `.DS_Store` 由系統寫入，供 Finder「放回原處」使用。
        let names = || {
            let mut names: Vec<_> = std::fs::read_dir(&trash)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .filter(|n| n != ".DS_Store")
                .collect();
            names.sort();
            names
        };
        assert_eq!(names().len(), 5, "{:?}", names());
        assert_eq!(
            std::fs::read_dir(root.join("home_trash")).unwrap().count(),
            0
        );

        // 唯讀磁碟區回報錯誤，原檔不變。
        assert!(image.hdiutil(&["detach", "-force", "vol"]));
        assert!(image.hdiutil(&[
            "attach",
            "-readonly",
            "-nobrowse",
            "-mountpoint",
            "vol",
            "t.dmg"
        ]));
        assert!(bin.recycle(std::slice::from_ref(&target)).is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "target");
    }

    #[cfg(unix)]
    #[test]
    fn volume_trash_follows_xdg_layout_and_rejects_symlinks() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root =
            std::env::temp_dir().join(format!("rscommander_voltrash_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sub dir")).unwrap();
        // macOS 的暫存目錄是符號連結，先取得實際路徑。
        let root = std::fs::canonicalize(&root).unwrap();
        let uid = unsafe { libc::getuid() };
        let private = root.join(format!(".Trash-{uid}"));
        let shared = root.join(".Trash");
        let recycle = |name: &str| {
            let file = root.join("sub dir").join(name);
            std::fs::write(&file, name).unwrap();
            unix_impl::TrashBin::open_on_volume(&root)?.recycle_one(&file)?;
            assert!(!file.exists());
            Ok::<_, std::io::Error>(())
        };

        // `.Trash-<uid>` 是符號連結時拒絕使用，原檔保留。
        symlink(root.join("sub dir"), &private).unwrap();
        assert!(recycle("a.txt").is_err());
        assert!(root.join("sub dir/a.txt").exists());
        std::fs::remove_file(&private).unwrap();

        // 建立僅自己可存取的 `.Trash-<uid>`，還原路徑相對於磁碟區根目錄。
        recycle("a.txt").unwrap();
        let mode = std::fs::metadata(&private).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        assert_eq!(
            std::fs::read_to_string(private.join("files/a.txt")).unwrap(),
            "a.txt"
        );
        let info = std::fs::read_to_string(private.join("info/a.txt.trashinfo")).unwrap();
        assert!(info.contains("\nPath=sub%20dir/a.txt\n"), "{info}");

        // 共用的 `.Trash` 沒有 sticky bit 時不可使用，有才改用 `.Trash/<uid>`。
        std::fs::create_dir(&shared).unwrap();
        recycle("b.txt").unwrap();
        assert!(private.join("files/b.txt").exists());
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o1777)).unwrap();
        recycle("c.txt").unwrap();
        assert!(shared.join(format!("{uid}/files/c.txt")).exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn known_terminals_parse_and_resolve_to_their_name() {
        for (name, _, command) in KNOWN_TERMINALS {
            assert_eq!(terminal_name(command), Some(*name));
            assert!(!split_command_tokens(command).is_empty());
        }
        assert_eq!(terminal_name("my-terminal --here"), None);
        #[cfg(target_os = "macos")]
        assert!(
            installed_terminals()
                .iter()
                .any(|(name, _)| *name == "Terminal")
        );
    }

    #[cfg(windows)]
    #[test]
    fn quote_arg_follows_windows_rules() {
        for (arg, quoted) in [
            ("-d", "-d"),
            ("", r#""""#),
            (r"C:\a b\", r#""C:\a b\\""#),
            (r#"a\"b"#, r#""a\\\"b""#),
        ] {
            assert_eq!(windows_impl::quote_arg(arg), quoted);
        }
    }

    #[cfg(windows)]
    #[test]
    fn missing_terminal_reports_an_error() {
        let dir = std::env::temp_dir();
        assert!(open_terminal_with(&dir, "no-such-terminal-xyz").is_err());
    }

    #[cfg(not(windows))]
    #[test]
    fn expand_command_substitutes_paths_once_per_argument() {
        let paths = CommandPaths {
            cursor: Some(PathBuf::from("/w/a b'%d\";$(x).txt")),
            selected: vec![PathBuf::from("/w/一 二.txt"), PathBuf::from("/w/%t")],
            dir: PathBuf::from("/w"),
            target: Some(PathBuf::from("/other dir")),
        };
        let expand = |cmd: &str| -> Result<Vec<String>, String> {
            expand_command(cmd, &paths).map(|args| {
                args.iter()
                    .map(|a| a.to_str().unwrap().to_string())
                    .collect()
            })
        };
        assert_eq!(
            expand(r#""my tool" --in="%1" %s %d:%t 100%% %x %"#).unwrap(),
            [
                "my tool",
                "--in=/w/a b'%d\";$(x).txt",
                "/w/一 二.txt",
                "/w/%t",
                "/w:/other dir",
                "100%",
                "%x",
                "%"
            ]
        );
        assert!(expand("tool --files=%s").is_err());
        assert!(expand("  ").is_err());
        assert!(expand("\"\"").is_err());

        let empty = CommandPaths {
            dir: PathBuf::from("/w"),
            ..Default::default()
        };
        for cmd in ["t %1", "t %s", "t %t"] {
            assert!(expand_command(cmd, &empty).is_err(), "{cmd}");
        }
        assert_eq!(expand_command("t %d", &empty).unwrap().len(), 2);
        assert!(run_custom_command("rscommander-no-such-program", &empty).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn custom_command_receives_exact_file_names() {
        let dir = std::env::temp_dir().join(format!("rscommander_cmd_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let name = "a b $(touch hacked) \"q\".txt";
        std::fs::write(dir.join(name), "content").unwrap();
        let paths = CommandPaths {
            selected: vec![dir.join(name)],
            dir: dir.clone(),
            ..Default::default()
        };
        run_custom_command("cp %s copied.txt", &paths).unwrap();
        let copied = dir.join("copied.txt");
        for _ in 0..200 {
            if std::fs::read(&copied).is_ok_and(|data| data == b"content") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(std::fs::read(&copied).unwrap(), b"content");
        assert!(!dir.join("hacked").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compare_args_substitutes_both_files_once() {
        let (left, right) = (Path::new("a %2 b.txt"), Path::new("c&d.txt"));
        let args = |command: &str| compare_args(left, right, command);
        let expect = |list: &[&str]| Some(list.iter().map(OsString::from).collect::<Vec<_>>());
        assert_eq!(args("meld"), expect(&["meld", "a %2 b.txt", "c&d.txt"]));
        assert_eq!(
            args(r#""my tool" /r:"%2" --l=%1 100%"#),
            expect(&["my tool", "/r:c&d.txt", "--l=a %2 b.txt", "100%"])
        );
        assert_eq!(args("  "), None);
        assert_eq!(args("\"\""), None);
        // 含空白的程式路徑可以不加引號。
        let dir = std::env::temp_dir().join(format!("rsc compare {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tool = dir.join("tool.exe");
        std::fs::write(&tool, "").unwrap();
        assert_eq!(args(tool.to_str().unwrap()).unwrap()[0], tool.as_os_str());
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(compare_files_with(left, right, "").is_err());
        assert!(compare_files_with(left, right, "rscommander-no-such-program").is_err());
    }

    #[test]
    fn compare_presets_are_recognized_by_name() {
        for (name, program, options) in KNOWN_COMPARE_TOOLS {
            let command = format!(r#""{program}" {options}"%1" "%2""#);
            assert_eq!(compare_tool_name(&command), Some(*name));
        }
        assert_eq!(compare_tool_name("mytool"), None);
    }

    #[test]
    fn split_command_tokens_respects_quotes() {
        assert_eq!(
            split_command_tokens(r#"code -g "%1""#),
            vec!["code", "-g", "%1"]
        );
        assert_eq!(
            split_command_tokens(
                r#""/Applications/Sublime Text.app/Contents/SharedSupport/bin/subl" '%1'"#
            ),
            vec![
                "/Applications/Sublime Text.app/Contents/SharedSupport/bin/subl",
                "%1"
            ]
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn trashinfo_paths_are_percent_encoded() {
        let encoded = unix_impl::percent_encode_path(Path::new("/tmp/a b/中\n.txt"));
        assert_eq!(encoded, "/tmp/a%20b/%E4%B8%AD%0A.txt");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn file_uri_is_absolute_and_percent_encoded() {
        let uri = unix_impl::file_uri(Path::new("/tmp/a b/100%#中.txt")).unwrap();
        assert_eq!(uri, "file:///tmp/a%20b/100%25%23%E4%B8%AD.txt");
        // 相對路徑要補成絕對路徑，否則不是合法的 file URI。
        let relative = unix_impl::file_uri(Path::new("x.txt")).unwrap();
        assert!(relative.starts_with("file:///") && relative.ends_with("/x.txt"));
    }

    #[cfg(unix)]
    #[test]
    fn inside_check_sees_through_symlinks() {
        let root = std::env::temp_dir().join(format!("rscommander_inside_{}", std::process::id()));
        let parent = root.join("parent");
        std::fs::create_dir_all(parent.join("child")).unwrap();
        let link = root.join("link");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(parent.join("child"), &link).unwrap();
        assert!(is_same_or_inside(&parent, &link));
        assert!(is_same_or_inside(&parent, &link.join("not_yet")));
        assert!(!is_same_or_inside(&parent.join("child"), &root));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn normalize_path_keeps_letter_of_mapped_drive_only() {
        let root = std::env::temp_dir().join(format!("rscommander_mapped_{}", std::process::id()));
        let real = root.join("real");
        let share = root.join("share");
        std::fs::create_dir_all(real.join("sub")).unwrap();
        std::fs::create_dir_all(&share).unwrap();
        let link = share.join("link");
        create_test_dir_junction(&real, &link);
        let drive = TestSubstDrive::new(&share);
        let text = |p: &Path| normalize_path(p).unwrap().to_string_lossy().into_owned();
        let letter = drive.root().to_string_lossy().into_owned();

        assert_eq!(text(drive.root()), letter);
        assert_eq!(text(&drive.root().join("link")), format!("{letter}link"));
        // 統一代號大小寫、分隔符號、`..` 與結尾分隔符號。
        let messy = format!("{}link/sub/../sub/", letter.to_lowercase());
        assert_eq!(text(Path::new(&messy)), format!("{letter}link\\sub"));
        assert!(normalize_path(&drive.root().join("missing")).is_err());
        // 實際路徑相同時仍視為同一個項目，複製與搬移的保護不受影響。
        assert!(is_same_entry(
            &drive.root().join("link").join("sub"),
            &real.join("sub")
        ));
        assert!(is_same_or_inside(
            &real,
            &drive.root().join("link").join("sub")
        ));
        // 本機磁碟上的 junction 照舊解析。
        assert_eq!(text(&link), text(&real));

        drop(drive);
        let _ = std::fs::remove_dir(&link);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn windows_junction_is_same_entry_and_inside_check() {
        let root = std::env::temp_dir().join(format!(
            "rscommander_junction_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let real = root.join("real");
        let dir = real.join("dir");
        let other = root.join("other");
        let link = root.join("link");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let file = real.join("f.txt");
        std::fs::write(&file, "precious").unwrap();
        let hardlink = other.join("f.txt");
        std::fs::hard_link(&file, &hardlink).unwrap();
        create_test_dir_junction(&real, &link);

        // 途經目錄 Junction 指向同一檔案／資料夾（含大小寫差異）。
        assert!(is_same_entry(&file, &link.join("f.txt")));
        assert!(is_same_entry(&file, &link.join("F.TXT")));
        assert!(is_same_entry(&dir, &link.join("dir")));
        assert!(is_same_entry(&dir, &link.join("DIR")));
        // Junction 本身與目標資料夾不同；不同資料夾的硬連結視為不同項目。
        assert!(!is_same_entry(&real, &link));
        assert!(!is_same_entry(&file, &hardlink));
        // is_same_or_inside 須穿透目錄 Junction（包含尚未存在的子路徑）。
        assert!(is_same_or_inside(&real, &link));
        assert!(is_same_or_inside(&real, &link.join("dir")));
        assert!(is_same_or_inside(&real, &link.join("not_yet")));
        assert!(!is_same_or_inside(&dir, &root));

        let _ = std::fs::remove_dir(&link);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn windows_recycle_tracker_tracks_single_folder_work_progress_and_cancel() {
        use std::collections::HashMap;
        use windows::Win32::Foundation::E_ACCESSDENIED;
        use windows::Win32::UI::Shell::COPYENGINE_E_USER_CANCELLED;
        use windows_core::HRESULT;

        let dir_key = path_key(Path::new(r"C:\Work\HugeFolder"));
        let child_key = path_key(Path::new(r"C:\Work\HugeFolder\nested\a.bin"));
        let mut keys = HashMap::new();
        keys.insert(dir_key.clone(), 1);
        let mut tracker = windows_impl::RecycleTracker::new(keys, "HugeFolder".into());

        // 單一大型資料夾內：UpdateProgress 尚未得知總量（0）時不產生 NaN 或除以零。
        let u0 = tracker.on_update_progress(0, 0);
        assert_eq!(u0.work_ratio, None);
        assert_eq!(u0.items_done, 0);

        // 資料夾內進度推進到 25% 與 75%，頂層完成數仍為 0。
        let u1 = tracker.on_update_progress(1000, 250);
        assert_eq!(u1.work_ratio, Some(0.25));
        assert_eq!(u1.items_done, 0);
        let u2 = tracker.on_pre_delete(Some("a.bin".into()));
        assert_eq!(u2.current, "a.bin");
        assert_eq!(u2.work_ratio, Some(0.25));

        // 子項目完成不應膨脹頂層項目計數。
        assert!(
            tracker
                .on_post_delete(Some(&child_key), HRESULT(0))
                .is_none()
        );
        let u3 = tracker.on_update_progress(1000, 750);
        assert_eq!(u3.work_ratio, Some(0.75));
        assert_eq!(u3.items_done, 0);

        // 頂層資料夾完成後才把 items_done 推進為 1。
        let u4 = tracker
            .on_post_delete(Some(&dir_key), HRESULT(0))
            .expect("top-level completion emits update");
        assert_eq!(u4.items_done, 1);
        assert_eq!(tracker.finish(Ok(()), false, false).unwrap(), 1);

        // 多項目中斷取消：保留已移走的數量。
        let k1 = path_key(Path::new(r"C:\Work\one.txt"));
        let k2 = path_key(Path::new(r"C:\Work\two.txt"));
        let mut multi = HashMap::new();
        multi.insert(k1.clone(), 1);
        multi.insert(k2, 1);
        let mut tracker = windows_impl::RecycleTracker::new(multi, "one.txt".into());
        tracker.on_post_delete(Some(&k1), HRESULT(0));
        let err = tracker
            .finish(Err(COPYENGINE_E_USER_CANCELLED.into()), true, true)
            .unwrap_err();
        assert!(matches!(err, RecycleError::Cancelled { removed: 1 }));

        // 中途 I/O 失敗：保留已移走的數量與錯誤碼。
        let mut multi2 = HashMap::new();
        multi2.insert(k1.clone(), 1);
        let mut tracker = windows_impl::RecycleTracker::new(multi2, "one.txt".into());
        tracker.on_post_delete(Some(&k1), HRESULT(0));
        tracker.on_post_delete(None, E_ACCESSDENIED);
        let err = tracker
            .finish(Err(E_ACCESSDENIED.into()), false, false)
            .unwrap_err();
        match err {
            RecycleError::Io { err, removed } => {
                assert_eq!(removed, 1);
                assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
            }
            other => panic!("expected Io error, got {other:?}"),
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_ifileoperation_reports_progress_and_cancels_before_deleting() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let root = std::env::temp_dir().join(format!(
            "rscommander_ifileop_cancel_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let folder = root.join("large_folder");
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        for i in 0..20 {
            std::fs::write(folder.join("sub").join(format!("file_{i}.txt")), b"payload").unwrap();
        }

        let bin = TrashBin::open().unwrap();
        let cancel = AtomicBool::new(false);
        let mut seen: Vec<RecycleUpdate> = Vec::new();
        let result = bin.recycle_controlled(std::slice::from_ref(&folder), &cancel, &mut |u| {
            seen.push(u);
            // 一收到 IFileOperation 回呼（UpdateProgress 或 PreDeleteItem）立刻取消，
            // 驗證能即時中斷且不將資料夾移入使用者真實的資源回收筒。
            cancel.store(true, Ordering::Relaxed);
        });

        assert!(
            matches!(result, Err(RecycleError::Cancelled { removed: 0 })),
            "expected Cancelled with removed=0, got {result:?}"
        );
        assert!(
            !seen.is_empty(),
            "expected at least one IFileOperationProgressSink callback"
        );
        assert!(
            folder.join("sub").join("file_0.txt").exists(),
            "cancelled recycle must leave the folder intact on disk"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn windows_ifileoperation_nonexistent_path_returns_not_found() {
        use std::sync::atomic::AtomicBool;

        let missing =
            std::env::temp_dir().join(format!("rscommander_missing_{}.tmp", std::process::id()));
        let _ = std::fs::remove_file(&missing);
        let bin = TrashBin::open().unwrap();
        let cancel = AtomicBool::new(false);
        let mut noop = |_: RecycleUpdate| {};
        let err = bin
            .recycle_controlled(std::slice::from_ref(&missing), &cancel, &mut noop)
            .unwrap_err();
        match err {
            RecycleError::Io { err, removed } => {
                assert_eq!(removed, 0);
                assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
            }
            other => panic!("expected NotFound Io error, got {other:?}"),
        }
    }
}
