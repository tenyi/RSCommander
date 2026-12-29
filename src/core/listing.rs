use std::fs;
use std::io;
use std::path::Path;

use super::entry::{EntryKind, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FileEntry};
use super::wildcard::matches_filter;

/// Column by which a file panel is sorted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SortColumn {
    #[default]
    Name,
    Ext,
    Size,
    Date,
}

impl SortColumn {
    /// 初次切換到此排序欄位時的預設方向：大小與日期預設降冪（最大／最新優先），其餘升冪。
    pub fn default_order(self) -> SortOrder {
        match self {
            SortColumn::Name | SortColumn::Ext => SortOrder::Ascending,
            SortColumn::Size | SortColumn::Date => SortOrder::Descending,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SortOrder {
    #[default]
    Ascending,
    Descending,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListOptions {
    pub show_hidden: bool,
    pub dirs_first: bool,
    /// 資料夾永遠依名稱排序（不隨目前排序欄位變化）。
    pub dirs_sort_by_name: bool,
    /// 啟用自然排序（`file2` 排在 `file10` 之前）。
    pub natural_sort: bool,
    pub sort_column: SortColumn,
    pub sort_order: SortOrder,
    /// `;` separated file masks. Directories are always displayed.
    pub filter: String,
}

impl Default for ListOptions {
    fn default() -> Self {
        Self {
            show_hidden: true,
            dirs_first: true,
            dirs_sort_by_name: false,
            natural_sort: false,
            sort_column: SortColumn::Name,
            sort_order: SortOrder::Ascending,
            filter: String::new(),
        }
    }
}

/// 跨平台計算檔案項目屬性位元（對應 `FILE_ATTRIBUTE_*` 常數），供目錄列表與檔案搜尋共用。
pub(crate) fn entry_attributes(
    name: &str,
    item_path: &Path,
    is_dir: bool,
    is_symlink: bool,
    meta: Option<&fs::Metadata>,
) -> u32 {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let _ = name;
        meta.map(|m| m.file_attributes()).unwrap_or_else(|| {
            let mut attr = 0;
            if is_dir {
                attr |= FILE_ATTRIBUTE_DIRECTORY;
            }
            if is_symlink || (item_path.exists() && meta.is_none()) {
                attr |= FILE_ATTRIBUTE_REPARSE_POINT;
            }
            attr
        })
    }
    #[cfg(not(windows))]
    {
        use super::entry::{FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY};
        let _ = item_path;
        let mut attr = if is_dir { FILE_ATTRIBUTE_DIRECTORY } else { 0 };
        if is_symlink {
            attr |= FILE_ATTRIBUTE_REPARSE_POINT;
        }
        // Unix 慣例：點開頭為隱藏檔；macOS 另有 Finder 隱藏旗標 UF_HIDDEN。
        if name.starts_with('.') {
            attr |= FILE_ATTRIBUTE_HIDDEN;
        }
        if let Some(m) = meta {
            use std::os::unix::fs::PermissionsExt;
            if m.permissions().mode() & 0o200 == 0 {
                attr |= FILE_ATTRIBUTE_READONLY;
            }
            #[cfg(target_os = "macos")]
            {
                use std::os::macos::fs::MetadataExt;
                const UF_HIDDEN: u32 = 0x8000;
                if m.st_flags() & UF_HIDDEN != 0 {
                    attr |= FILE_ATTRIBUTE_HIDDEN;
                }
            }
        }
        attr
    }
}

/// Read a directory and return entries sorted according to `options`.
///
/// The synthetic `..` entry (if the directory has a parent) is always first
/// and is never filtered or sorted.
pub fn list_directory(path: &Path, options: &ListOptions) -> io::Result<Vec<FileEntry>> {
    let mut entries: Vec<FileEntry> = Vec::new();

    for item in fs::read_dir(path)? {
        let item = match item {
            Ok(item) => item,
            Err(_) => continue,
        };
        let name = item.file_name().to_string_lossy().into_owned();
        let item_path = item.path();
        let file_type = match item.file_type() {
            Ok(t) => t,
            Err(_) => continue,
        };
        let is_symlink = file_type.is_symlink();

        // DirEntry::metadata does not follow symlinks; for links we try the
        // target so that display size/type reflect what the user sees.
        let meta = if is_symlink {
            fs::metadata(&item_path).ok()
        } else {
            item.metadata().ok()
        };

        let is_dir = file_type.is_dir() || (is_symlink && item_path.is_dir());
        let kind = if is_symlink {
            EntryKind::Symlink
        } else if is_dir {
            EntryKind::Directory
        } else {
            EntryKind::File
        };

        let attributes = entry_attributes(&name, &item_path, is_dir, is_symlink, meta.as_ref());

        let entry = FileEntry {
            extension: if is_dir {
                String::new()
            } else {
                extension_of(&name)
            },
            name,
            path: item_path,
            kind,
            size: meta
                .as_ref()
                .map(|m| if is_dir { 0 } else { m.len() })
                .unwrap_or(0),
            modified: meta.as_ref().and_then(|m| m.modified().ok()),
            attributes,
        };

        if entry.is_hidden() && !options.show_hidden {
            continue;
        }
        if !is_dir && !matches_filter(&options.filter, &entry.name) {
            continue;
        }

        entries.push(entry);
    }

    sort_entries(&mut entries, options);

    let mut result = Vec::with_capacity(entries.len() + 1);
    if let Some(parent) = FileEntry::parent_entry(path) {
        result.push(parent);
    }
    result.extend(entries);
    Ok(result)
}

/// Sort a list of entries in place. `..` entries are pinned to the front.
pub fn sort_entries(entries: &mut [FileEntry], options: &ListOptions) {
    let start = usize::from(entries.first().is_some_and(FileEntry::is_parent));
    let slice = &mut entries[start..];

    slice.sort_by(|a, b| {
        if options.dirs_first {
            let dir_cmp = b.is_dir_like().cmp(&a.is_dir_like());
            if dir_cmp != std::cmp::Ordering::Equal {
                return dir_cmp;
            }
        }
        let cmp_name = |x: &FileEntry, y: &FileEntry| {
            if options.natural_sort {
                compare_name_natural(&x.name, &y.name)
            } else {
                compare_name(x, y)
            }
        };
        // 若啟用「資料夾永遠依名稱排序」，兩個資料夾一律依名稱升冪排。
        if options.dirs_sort_by_name && a.is_dir_like() && b.is_dir_like() {
            return cmp_name(a, b);
        }
        let ord = match options.sort_column {
            SortColumn::Name => cmp_name(a, b),
            SortColumn::Ext => a.extension.cmp(&b.extension).then_with(|| cmp_name(a, b)),
            SortColumn::Size => a.size.cmp(&b.size).then_with(|| cmp_name(a, b)),
            SortColumn::Date => a.modified.cmp(&b.modified).then_with(|| cmp_name(a, b)),
        };
        match options.sort_order {
            SortOrder::Ascending => ord,
            SortOrder::Descending => ord.reverse(),
        }
    });
}

fn compare_name(a: &FileEntry, b: &FileEntry) -> std::cmp::Ordering {
    // 逐字元比較小寫，不為每次比較配置兩個字串。
    a.name
        .chars()
        .flat_map(char::to_lowercase)
        .cmp(b.name.chars().flat_map(char::to_lowercase))
}

/// 自然排序比較：連續 ASCII 數字依數值大小比較（例如 `file2` < `file10`），其餘字元不分大小寫。
pub(crate) fn compare_name_natural(a: &str, b: &str) -> std::cmp::Ordering {
    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(ac), Some(bc)) if ac.is_ascii_digit() && bc.is_ascii_digit() => {
                // 取出兩側連續數字區段（忽略前導零後比長度與字元，避免大數字溢位）。
                let mut a_digits = String::new();
                while let Some(&c) = ai.peek() {
                    if c.is_ascii_digit() {
                        a_digits.push(c);
                        ai.next();
                    } else {
                        break;
                    }
                }
                let mut b_digits = String::new();
                while let Some(&c) = bi.peek() {
                    if c.is_ascii_digit() {
                        b_digits.push(c);
                        bi.next();
                    } else {
                        break;
                    }
                }
                let a_trim = a_digits.trim_start_matches('0');
                let b_trim = b_digits.trim_start_matches('0');
                let ord = a_trim
                    .len()
                    .cmp(&b_trim.len())
                    .then_with(|| a_trim.cmp(b_trim))
                    .then_with(|| a_digits.len().cmp(&b_digits.len()));
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
            }
            (Some(ac), Some(bc)) => {
                ai.next();
                bi.next();
                let ord = ac.to_lowercase().cmp(bc.to_lowercase());
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

pub fn extension_of(name: &str) -> String {
    Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::io::Write;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rscommander_test_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn lists_dirs_and_files_sorted() {
        let dir = temp_dir("listing");
        fs::create_dir(dir.join("zdir")).unwrap();
        fs::create_dir(dir.join("adir")).unwrap();
        File::create(dir.join("b.txt")).unwrap();
        let mut f = File::create(dir.join("a.txt")).unwrap();
        writeln!(f, "hello").unwrap();
        // Windows 的目錄列舉在檔案關閉前不會更新大小。
        drop(f);

        let opts = ListOptions::default();
        let entries = list_directory(&dir, &opts).unwrap();
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names[0], "..");
        assert_eq!(names[1], "adir");
        assert_eq!(names[2], "zdir");
        assert_eq!(names[3], "a.txt");
        assert_eq!(names[4], "b.txt");

        let mut by_size = opts.clone();
        by_size.sort_column = SortColumn::Size;
        let entries = list_directory(&dir, &by_size).unwrap();
        let files: Vec<&str> = entries
            .iter()
            .filter(|e| !e.is_dir())
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(files, vec!["b.txt", "a.txt"]);

        let mut filtered = opts.clone();
        filtered.filter = "*.txt".to_string();
        let entries = list_directory(&dir, &filtered).unwrap();
        assert_eq!(entries.iter().filter(|e| e.is_dir()).count(), 3); // .., adir, zdir
        assert_eq!(entries.iter().filter(|e| !e.is_dir()).count(), 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn natural_sort_and_dirs_sort_by_name() {
        let dir = temp_dir("natsort");
        fs::create_dir(dir.join("dir_b")).unwrap();
        fs::create_dir(dir.join("dir_a")).unwrap();
        File::create(dir.join("file10.txt")).unwrap();
        File::create(dir.join("file2.txt")).unwrap();
        File::create(dir.join("file1.txt")).unwrap();

        let opts = ListOptions {
            natural_sort: true,
            ..ListOptions::default()
        };
        let entries = list_directory(&dir, &opts).unwrap();
        let files: Vec<&str> = entries
            .iter()
            .filter(|e| !e.is_dir())
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(files, vec!["file1.txt", "file2.txt", "file10.txt"]);

        // 即使主排序改為降冪大小，啟用 dirs_sort_by_name 後資料夾仍依名稱升冪排。
        let opts = ListOptions {
            sort_column: SortColumn::Size,
            sort_order: SortOrder::Descending,
            dirs_sort_by_name: true,
            ..ListOptions::default()
        };
        let entries = list_directory(&dir, &opts).unwrap();
        let dirs: Vec<&str> = entries
            .iter()
            .filter(|e| e.is_dir() && !e.is_parent())
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(dirs, vec!["dir_a", "dir_b"]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn unix_dotfiles_are_hidden_and_readonly_is_reported() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("unixattr");
        File::create(dir.join(".secret")).unwrap();
        File::create(dir.join("ro.txt")).unwrap();
        fs::set_permissions(dir.join("ro.txt"), fs::Permissions::from_mode(0o444)).unwrap();

        let entries = list_directory(&dir, &ListOptions::default()).unwrap();
        let secret = entries.iter().find(|e| e.name == ".secret").unwrap();
        assert!(secret.is_hidden());
        let ro = entries.iter().find(|e| e.name == "ro.txt").unwrap();
        assert!(!ro.is_hidden());
        assert_ne!(
            ro.attributes & super::super::entry::FILE_ATTRIBUTE_READONLY,
            0
        );

        let opts = ListOptions {
            show_hidden: false,
            ..ListOptions::default()
        };
        let entries = list_directory(&dir, &opts).unwrap();
        assert!(entries.iter().all(|e| e.name != ".secret"));

        fs::set_permissions(dir.join("ro.txt"), fs::Permissions::from_mode(0o644)).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }
}
