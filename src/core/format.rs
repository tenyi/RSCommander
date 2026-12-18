use std::path::Path;
use std::time::SystemTime;

use super::config::{DateFormat, SizeFormat};
use super::entry::FileEntry;
use super::platform::{format_local_datetime_with, strip_extended_prefix};

/// Format an integer with comma thousands separators (`1234567` -> `1,234,567`).
pub fn format_number(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    let len = digits.len();
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Exact byte size with thousands separators (the same convention TC uses in
/// its size column).
pub fn format_size(bytes: u64) -> String {
    format_number(bytes)
}

/// 依使用者選擇的格式顯示檔案大小。
pub fn format_size_with(bytes: u64, format: SizeFormat) -> String {
    match format {
        SizeFormat::Exact => format_number(bytes),
        SizeFormat::Auto => format_size_short(bytes),
        SizeFormat::Kilobytes => {
            if bytes == 0 {
                "0 KB".to_string()
            } else {
                format!("{} KB", format_number(bytes.div_ceil(1024)))
            }
        }
    }
}

/// Human friendly size used in status lines.
pub fn format_size_short(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{} B", bytes)
    } else {
        format!("{:.1} {}", value, UNITS[unit])
    }
}

pub fn format_datetime(time: Option<SystemTime>) -> String {
    format_datetime_with(time, DateFormat::Standard)
}

/// 依使用者選擇的日期時間格式顯示時間。
pub fn format_datetime_with(time: Option<SystemTime>, format: DateFormat) -> String {
    match time {
        Some(t) => format_local_datetime_with(t, format),
        None => "".to_string(),
    }
}

/// Compact attribute column similar to TC's attributes view.
pub fn format_attributes(entry: &FileEntry) -> String {
    if entry.is_parent() {
        return String::new();
    }
    let mut flags = String::new();
    if entry.attributes & super::entry::FILE_ATTRIBUTE_DIRECTORY != 0 || entry.is_dir() {
        flags.push('D');
    }
    if entry.is_readonly() {
        flags.push('R');
    }
    if entry.is_hidden() {
        flags.push('H');
    }
    if entry.is_system() {
        flags.push('S');
    }
    if entry.attributes & super::entry::FILE_ATTRIBUTE_ARCHIVE != 0 {
        flags.push('A');
    }
    if entry.attributes & super::entry::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        flags.push('L');
    }
    if flags.is_empty() {
        "-".to_string()
    } else {
        flags
    }
}

/// Textual path for UI display (removes the `\\?\` extended prefix).
pub fn display_path(path: &Path) -> String {
    strip_extended_prefix(&path.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_grouped() {
        assert_eq!(format_number(0), "0");
        assert_eq!(format_number(999), "999");
        assert_eq!(format_number(1000), "1,000");
        assert_eq!(format_number(1234567), "1,234,567");
        assert_eq!(format_size_short(1536), "1.5 KB");
        assert_eq!(format_size_with(1536, SizeFormat::Exact), "1,536");
        assert_eq!(format_size_with(1536, SizeFormat::Auto), "1.5 KB");
        assert_eq!(format_size_with(1536, SizeFormat::Kilobytes), "2 KB");
        assert_eq!(format_size_with(0, SizeFormat::Kilobytes), "0 KB");
    }
}
