use std::path::Path;
use std::time::SystemTime;

use super::entry::FileEntry;
use super::platform::{format_local_datetime, strip_extended_prefix};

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
    match time {
        Some(t) => format_local_datetime(t),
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
    }
}
