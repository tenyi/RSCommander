//! 跨平台檔案屬性、權限與修改時間修改（Change Attributes / chmod）。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::format::format_datetime;
use super::platform;

/// 檔案目前屬性的快照，供對話框預填預設值。
#[derive(Clone, Debug)]
pub struct FileAttrsSnapshot {
    pub readonly: bool,
    pub hidden: bool,
    pub archive: bool,
    pub system: bool,
    /// Unix 檔案權限低 12 位元（例如 `0o644`、`0o755`）；Windows 為 `None`。
    pub unix_mode: Option<u32>,
    pub modified: Option<SystemTime>,
    pub modified_text: String,
}

/// 要套用的屬性變更；各欄位 `None` 表示維持原狀不修改。
#[derive(Clone, Debug, Default)]
pub struct AttrChange {
    pub readonly: Option<bool>,
    pub hidden: Option<bool>,
    pub archive: Option<bool>,
    pub system: Option<bool>,
    /// Unix 八進位權限模式（例如 `0o755`）；Windows 忽略。
    pub unix_mode: Option<u32>,
    pub modified: Option<SystemTime>,
    /// 目標為資料夾時是否遞迴套用至所有子項目（不追蹤 symlink 防迴圈）。
    pub recursive: bool,
}

impl AttrChange {
    pub fn is_empty(&self) -> bool {
        self.readonly.is_none()
            && self.hidden.is_none()
            && self.archive.is_none()
            && self.system.is_none()
            && self.unix_mode.is_none()
            && self.modified.is_none()
    }
}

/// 讀取單一檔案／資料夾目前的屬性、權限與修改時間。
pub fn inspect_attrs(path: &Path) -> io::Result<FileAttrsSnapshot> {
    let meta = fs::symlink_metadata(path)?;
    let modified = meta.modified().ok();
    let modified_text = if modified.is_some() {
        format!("{}:00", format_datetime(modified))
    } else {
        String::new()
    };

    #[cfg(windows)]
    {
        use super::entry::{
            FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY,
            FILE_ATTRIBUTE_SYSTEM,
        };
        use std::os::windows::fs::MetadataExt;
        let bits = meta.file_attributes();
        Ok(FileAttrsSnapshot {
            readonly: bits & FILE_ATTRIBUTE_READONLY != 0,
            hidden: bits & FILE_ATTRIBUTE_HIDDEN != 0,
            archive: bits & FILE_ATTRIBUTE_ARCHIVE != 0,
            system: bits & FILE_ATTRIBUTE_SYSTEM != 0,
            unix_mode: None,
            modified,
            modified_text,
        })
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = meta.permissions().mode() & 0o7777;
        Ok(FileAttrsSnapshot {
            readonly: mode & 0o200 == 0,
            hidden: path
                .file_name()
                .map(|n| n.to_string_lossy().starts_with('.'))
                .unwrap_or(false),
            archive: false,
            system: false,
            unix_mode: Some(mode),
            modified,
            modified_text,
        })
    }
}

/// 解析八進位權限字串（如 `755`、`0644`）。
pub fn parse_unix_mode(text: &str) -> Result<u32, String> {
    let trimmed = text
        .trim()
        .trim_start_matches("0o")
        .trim_start_matches("0O");
    if trimmed.is_empty() || trimmed.len() > 4 {
        return Err(tr!("Invalid octal mode (expected e.g. 644 or 0755).").to_string());
    }
    u32::from_str_radix(trimmed, 8)
        .map_err(|_| tr!("Invalid octal mode (expected e.g. 644 or 0755).").to_string())
        .and_then(|v| {
            if v <= 0o7777 {
                Ok(v)
            } else {
                Err(tr!("Invalid octal mode (expected e.g. 644 or 0755).").to_string())
            }
        })
}

/// 解析本地日期時間字串：`YYYY-MM-DD HH:MM:SS` 或 `YYYY-MM-DD HH:MM`。
pub fn parse_datetime_input(text: &str) -> Result<SystemTime, String> {
    let trimmed = text.trim();
    let (date_part, time_part) = trimmed
        .split_once(' ')
        .or_else(|| trimmed.split_once('T'))
        .ok_or_else(|| tr!("Invalid date/time (expected YYYY-MM-DD HH:MM:SS).").to_string())?;
    let mut d = date_part.split('-');
    let year: u16 = d
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| tr!("Invalid date/time (expected YYYY-MM-DD HH:MM:SS).").to_string())?;
    let month: u16 = d
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| tr!("Invalid date/time (expected YYYY-MM-DD HH:MM:SS).").to_string())?;
    let day: u16 = d
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| tr!("Invalid date/time (expected YYYY-MM-DD HH:MM:SS).").to_string())?;
    if d.next().is_some()
        || !(1970..=2100).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
    {
        return Err(tr!("Invalid date/time (expected YYYY-MM-DD HH:MM:SS).").to_string());
    }

    let mut t = time_part.trim().split(':');
    let hour: u16 = t
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| tr!("Invalid date/time (expected YYYY-MM-DD HH:MM:SS).").to_string())?;
    let minute: u16 = t
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| tr!("Invalid date/time (expected YYYY-MM-DD HH:MM:SS).").to_string())?;
    let second: u16 = match t.next() {
        Some(s) => s
            .parse()
            .map_err(|_| tr!("Invalid date/time (expected YYYY-MM-DD HH:MM:SS).").to_string())?,
        None => 0,
    };
    if t.next().is_some() || hour > 23 || minute > 59 || second > 59 {
        return Err(tr!("Invalid date/time (expected YYYY-MM-DD HH:MM:SS).").to_string());
    }

    platform::local_datetime_to_system_time(year, month, day, hour, minute, second)
        .ok_or_else(|| tr!("Invalid date/time (expected YYYY-MM-DD HH:MM:SS).").to_string())
}

/// 批次套用屬性、權限與修改時間至目標清單；回傳成功更新的項目數。
pub fn apply_attributes(targets: &[PathBuf], change: &AttrChange) -> Result<usize, String> {
    if change.is_empty() {
        return Ok(0);
    }
    let mut paths = Vec::new();
    for target in targets {
        collect_targets(target, change.recursive, &mut paths);
    }
    let mut updated = 0usize;
    for path in &paths {
        apply_one(path, change).map_err(|err| format!("{}: {}", path.display(), err))?;
        updated += 1;
    }
    Ok(updated)
}

fn collect_targets(path: &Path, recursive: bool, out: &mut Vec<PathBuf>) {
    out.push(path.to_path_buf());
    if !recursive {
        return;
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return;
    }
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            out.push(p.clone());
            if let Ok(ft) = entry.file_type()
                && ft.is_dir()
                && !ft.is_symlink()
            {
                stack.push(p);
            }
        }
    }
}

fn apply_one(path: &Path, change: &AttrChange) -> io::Result<()> {
    // 若原先唯讀且需要修改 mtime，先暫時解除唯讀，最後再套用目標屬性。
    let mut temp_unprotected = false;
    if change.modified.is_some()
        && let Ok(meta) = fs::metadata(path)
        && meta.permissions().readonly()
    {
        let mut perms = meta.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        let _ = fs::set_permissions(path, perms);
        temp_unprotected = true;
    }

    if let Some(mtime) = change.modified {
        set_modified_time(path, mtime)?;
    }

    #[cfg(windows)]
    {
        use super::entry::{
            FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY,
            FILE_ATTRIBUTE_SYSTEM,
        };
        const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::fs::MetadataExt;

        let needs_attr = change.readonly.is_some()
            || change.hidden.is_some()
            || change.archive.is_some()
            || change.system.is_some()
            || temp_unprotected;
        if needs_attr {
            let mut bits = fs::symlink_metadata(path)?.file_attributes();
            let toggle = |bits: &mut u32, flag: u32, val: Option<bool>| {
                if let Some(on) = val {
                    if on {
                        *bits |= flag;
                    } else {
                        *bits &= !flag;
                    }
                }
            };
            toggle(&mut bits, FILE_ATTRIBUTE_READONLY, change.readonly);
            toggle(&mut bits, FILE_ATTRIBUTE_HIDDEN, change.hidden);
            toggle(&mut bits, FILE_ATTRIBUTE_ARCHIVE, change.archive);
            toggle(&mut bits, FILE_ATTRIBUTE_SYSTEM, change.system);
            if temp_unprotected && change.readonly.is_none() {
                bits |= FILE_ATTRIBUTE_READONLY;
            }
            if bits == 0 {
                bits = FILE_ATTRIBUTE_NORMAL;
            }
            let wide: Vec<u16> = path
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            unsafe extern "system" {
                fn SetFileAttributesW(lpFileName: *const u16, dwFileAttributes: u32) -> i32;
            }
            let ok = unsafe { SetFileAttributesW(wide.as_ptr(), bits) };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
        }
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Some(mode) = change.unix_mode {
            fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
        } else if let Some(readonly) = change.readonly {
            let mut mode = fs::metadata(path)?.permissions().mode();
            if readonly {
                mode &= !0o222;
            } else {
                mode |= 0o200;
            }
            fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
        } else if temp_unprotected {
            let mut perms = fs::metadata(path)?.permissions();
            perms.set_readonly(true);
            fs::set_permissions(path, perms)?;
        }
    }

    Ok(())
}

fn set_modified_time(path: &Path, mtime: SystemTime) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::io::FromRawHandle;
        use std::time::UNIX_EPOCH;

        const FILE_WRITE_ATTRIBUTES: u32 = 0x0100;
        const FILE_SHARE_ALL: u32 = 0x1 | 0x2 | 0x4;
        const OPEN_EXISTING: u32 = 3;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const INVALID_HANDLE_VALUE: isize = -1;

        #[repr(C)]
        struct FileTime {
            low: u32,
            high: u32,
        }

        unsafe extern "system" {
            fn CreateFileW(
                lpFileName: *const u16,
                dwDesiredAccess: u32,
                dwShareMode: u32,
                lpSecurityAttributes: *const std::ffi::c_void,
                dwCreationDisposition: u32,
                dwFlagsAndAttributes: u32,
                hTemplateFile: isize,
            ) -> isize;
            fn SetFileTime(
                hFile: isize,
                lpCreationTime: *const FileTime,
                lpLastAccessTime: *const FileTime,
                lpLastWriteTime: *const FileTime,
            ) -> i32;
        }

        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_WRITE_ATTRIBUTES,
                FILE_SHARE_ALL,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                0,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // 交由 File 接管確保離開作用域時 CloseHandle。
        let _guard = unsafe { fs::File::from_raw_handle(handle as *mut std::ffi::c_void) };
        let secs = mtime
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            / 100;
        // Windows FILETIME 紀元為 1601-01-01，比 Unix 1970-01-01 早 11644473600 秒。
        let ticks = (secs as u64).saturating_add(116_444_736_000_000_000);
        let ft = FileTime {
            low: ticks as u32,
            high: (ticks >> 32) as u32,
        };
        let ok = unsafe { SetFileTime(handle, std::ptr::null(), std::ptr::null(), &ft) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        use std::time::UNIX_EPOCH;

        let c_path = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
        let dur = mtime.duration_since(UNIX_EPOCH).unwrap_or_default();
        let times = [
            libc::timespec {
                tv_sec: 0,
                tv_nsec: libc::UTIME_OMIT,
            },
            libc::timespec {
                tv_sec: dur.as_secs() as libc::time_t,
                tv_nsec: dur.subsec_nanos() as libc::c_long,
            },
        ];
        let rc = unsafe { libc::utimensat(libc::AT_FDCWD, c_path.as_ptr(), times.as_ptr(), 0) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rscommander_attrs_{}_{}_{}",
            tag,
            std::process::id(),
            SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        crate::panel::normalize_dir(&dir).unwrap()
    }

    #[test]
    fn parses_octal_modes_and_datetime_inputs() {
        assert_eq!(parse_unix_mode("755").unwrap(), 0o755);
        assert_eq!(parse_unix_mode("0644").unwrap(), 0o644);
        assert!(parse_unix_mode("888").is_err());
        assert!(parse_unix_mode("").is_err());

        let t1 = parse_datetime_input("2025-06-15 14:30:00").unwrap();
        let t2 = parse_datetime_input("2025-06-15 14:30").unwrap();
        assert_eq!(t1, t2);
        assert!(parse_datetime_input("bad-date").is_err());
    }

    #[test]
    fn applies_readonly_mtime_and_recursive_attributes() {
        let root = temp_dir("apply");
        let sub = root.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let file = sub.join("note.txt");
        fs::write(&file, b"hello").unwrap();

        let target_time = parse_datetime_input("2024-03-10 09:15:00").unwrap();
        let change = AttrChange {
            readonly: Some(true),
            modified: Some(target_time),
            recursive: true,
            ..AttrChange::default()
        };
        let count = apply_attributes(std::slice::from_ref(&sub), &change).unwrap();
        assert_eq!(count, 2);

        let snap = inspect_attrs(&file).unwrap();
        assert!(snap.readonly);
        let diff = snap
            .modified
            .unwrap()
            .duration_since(target_time)
            .or_else(|e| Ok::<_, ()>(e.duration()))
            .unwrap();
        assert!(diff.as_secs() <= 2);

        // 還原為可寫以便清理暫存目錄。
        let clear = AttrChange {
            readonly: Some(false),
            recursive: true,
            ..AttrChange::default()
        };
        apply_attributes(std::slice::from_ref(&sub), &clear).unwrap();
        assert!(!inspect_attrs(&file).unwrap().readonly);

        let _ = fs::remove_dir_all(&root);
    }
}
