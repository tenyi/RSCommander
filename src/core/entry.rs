use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Kind of an item shown in a file panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    /// Synthetic `..` entry used to navigate to the parent directory.
    Parent,
    Directory,
    File,
    /// Symbolic link / junction / other reparse point.
    Symlink,
}

/// One row of a directory listing.
#[derive(Clone, Debug)]
pub struct FileEntry {
    pub name: String,
    pub path: PathBuf,
    pub kind: EntryKind,
    pub size: u64,
    pub modified: Option<SystemTime>,
    /// Raw Windows file attribute bits (0 on other platforms).
    pub attributes: u32,
    /// Lower-cased extension without the dot (empty for directories).
    pub extension: String,
}

impl FileEntry {
    pub fn is_parent(&self) -> bool {
        self.kind == EntryKind::Parent
    }

    pub fn is_dir(&self) -> bool {
        matches!(self.kind, EntryKind::Directory | EntryKind::Parent)
    }

    pub fn is_dir_like(&self) -> bool {
        match self.kind {
            EntryKind::Directory | EntryKind::Parent => true,
            // 列表建立時已依連結目標設好目錄屬性位元，不必每幀再 stat。
            EntryKind::Symlink => self.attributes & FILE_ATTRIBUTE_DIRECTORY != 0,
            EntryKind::File => false,
        }
    }

    /// Splits the name into stem and extension for display, keeping the original case.
    pub fn split_name(&self) -> (&str, &str) {
        if self.extension.is_empty() {
            return (&self.name, "");
        }
        self.name.rsplit_once('.').unwrap_or((&self.name, ""))
    }

    pub fn is_hidden(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_HIDDEN != 0
    }

    pub fn is_system(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_SYSTEM != 0
    }

    pub fn is_readonly(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_READONLY != 0
    }

    /// True if the entry can be selected / operated on (everything except `..`).
    pub fn is_selectable(&self) -> bool {
        !self.is_parent()
    }

    /// Build the synthetic `..` row for `path`, if it has a parent.
    pub fn parent_entry(path: &Path) -> Option<FileEntry> {
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty())?;
        Some(FileEntry {
            name: "..".to_string(),
            path: parent.to_path_buf(),
            kind: EntryKind::Parent,
            size: 0,
            modified: None,
            attributes: FILE_ATTRIBUTE_DIRECTORY,
            extension: String::new(),
        })
    }
}

pub const FILE_ATTRIBUTE_READONLY: u32 = 0x1;
pub const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
pub const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
pub const FILE_ATTRIBUTE_ARCHIVE: u32 = 0x20;
pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
