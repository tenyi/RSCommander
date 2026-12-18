use std::fs;
use std::io;
use std::path::Path;

use super::entry::{EntryKind, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FileEntry};
use super::wildcard::matches_mask;

/// Column by which a file panel is sorted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortColumn {
    Name,
    Ext,
    Size,
    Date,
}

impl Default for SortColumn {
    fn default() -> Self {
        SortColumn::Name
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortOrder {
    Ascending,
    Descending,
}

impl Default for SortOrder {
    fn default() -> Self {
        SortOrder::Ascending
    }
}

#[derive(Clone, Debug)]
pub struct ListOptions {
    pub show_hidden: bool,
    pub dirs_first: bool,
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
        meta.map(|m| m.file_attributes()).unwrap_or({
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
        if !is_dir && !matches_mask(&options.filter, &entry.name) {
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
        let ord = match options.sort_column {
            SortColumn::Name => compare_name(a, b),
            SortColumn::Ext => a
                .extension
                .cmp(&b.extension)
                .then_with(|| compare_name(a, b)),
            SortColumn::Size => a.size.cmp(&b.size).then_with(|| compare_name(a, b)),
            SortColumn::Date => a.modified.cmp(&b.modified).then_with(|| compare_name(a, b)),
        };
        match options.sort_order {
            SortOrder::Ascending => ord,
            SortOrder::Descending => ord.reverse(),
        }
    });
}

fn compare_name(a: &FileEntry, b: &FileEntry) -> std::cmp::Ordering {
    a.name.to_lowercase().cmp(&b.name.to_lowercase())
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
