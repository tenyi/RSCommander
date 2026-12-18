//! UI-independent state for one file panel tab: directory listing, cursor,
//! selection, history, sorting, filtering and read-only ZIP archive browsing.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

use crate::core::archive::{
    list_archive_directory, normalize_inner_dir, post_process_archive_entries,
};
use crate::core::compare::{CompareFile, CompareSide, CursorTarget};
use crate::core::config::TabConfig;
use crate::core::entry::FileEntry;
use crate::core::listing::{list_directory, ListOptions, SortColumn, SortOrder};
use crate::core::platform::{free_space, path_key, strip_extended_prefix};
use crate::core::wildcard::matches_mask;

/// Location inside a ZIP archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveLocation {
    pub zip_path: PathBuf,
    /// Normalised internal directory: "" or "sub/dir/" (forward slashes).
    pub inner_dir: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum HistoryLocation {
    Fs(PathBuf),
    Archive(ArchiveLocation),
}

#[derive(Clone, Debug, Default)]
struct DirMemory {
    cursor_name: Option<String>,
    selected: Vec<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct Tab {
    /// Filesystem directory; when browsing an archive this is the folder that
    /// contains the archive file.
    pub path: PathBuf,
    pub archive: Option<ArchiveLocation>,
    pub entries: Vec<FileEntry>,
    pub selected: HashSet<PathBuf>,
    pub cursor: usize,
    history: Vec<HistoryLocation>,
    pub hist_index: usize,
    pub sort_column: SortColumn,
    pub sort_order: SortOrder,
    pub filter: String,
    pub error: Option<String>,
    dir_memory: HashMap<String, DirMemory>,
    pub scroll_to_cursor: bool,
    /// Path text box contents (kept in sync with `display_path` by the UI).
    pub path_input: String,
    pub free_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    /// Mark newer, hide same：要隱藏的相同檔名（小寫）。`Some` 表示面板處於
    /// 比較檢視；切換目錄或明確重新整理（F2）時清除。
    pub comparison: Option<HashSet<String>>,
}

impl Tab {
    /// Create a tab rooted at a filesystem directory.
    pub fn new(
        path: &Path,
        sort_column: SortColumn,
        sort_order: SortOrder,
        filter: String,
        show_hidden: bool,
        dirs_first: bool,
    ) -> Tab {
        let start = normalize_dir(path)
            .ok()
            .filter(|p| p.is_dir())
            .unwrap_or_else(fallback_dir);
        let mut tab = Tab {
            path: start,
            archive: None,
            entries: Vec::new(),
            selected: HashSet::new(),
            cursor: 0,
            history: Vec::new(),
            hist_index: 0,
            sort_column,
            sort_order,
            filter,
            error: None,
            dir_memory: HashMap::new(),
            scroll_to_cursor: false,
            path_input: String::new(),
            free_bytes: None,
            total_bytes: None,
            comparison: None,
        };
        tab.history.push(HistoryLocation::Fs(tab.path.clone()));
        tab.hist_index = 0;
        if let Err(err) = tab.reload(show_hidden, dirs_first) {
            tab.error = Some(err.to_string());
        }
        tab.path_input = tab.display_path();
        tab
    }

    /// Create a tab that starts inside a ZIP archive (falls back to the zip's
    /// parent folder if the archive cannot be opened).
    pub fn from_archive(
        zip_path: &Path,
        inner_dir: &str,
        sort_column: SortColumn,
        sort_order: SortOrder,
        filter: String,
        show_hidden: bool,
        dirs_first: bool,
    ) -> Tab {
        let parent = zip_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(fallback_dir);
        let mut tab = Tab::new(
            &parent,
            sort_column,
            sort_order,
            filter,
            show_hidden,
            dirs_first,
        );
        if let Err(err) = tab.open_archive(zip_path, inner_dir, show_hidden, dirs_first) {
            tab.error = Some(err.to_string());
        }
        tab
    }

    pub fn from_config(cfg: &TabConfig, show_hidden: bool, dirs_first: bool) -> Tab {
        let path = if cfg.path.is_empty() {
            fallback_dir()
        } else {
            PathBuf::from(&cfg.path)
        };
        Tab::new(
            &path,
            cfg.sort_column,
            cfg.sort_order,
            cfg.filter.clone(),
            show_hidden,
            dirs_first,
        )
    }

    pub fn to_config(&self) -> TabConfig {
        TabConfig {
            path: strip_extended_prefix(&self.path.to_string_lossy()),
            sort_column: self.sort_column,
            sort_order: self.sort_order,
            filter: self.filter.clone(),
        }
    }

    pub fn is_archive(&self) -> bool {
        self.archive.is_some()
    }

    pub fn display_path(&self) -> String {
        match &self.archive {
            Some(arch) => {
                let base = strip_extended_prefix(&arch.zip_path.to_string_lossy());
                if arch.inner_dir.is_empty() {
                    base
                } else {
                    format!(
                        "{}\\{}",
                        base,
                        arch.inner_dir.trim_end_matches('/').replace('/', "\\")
                    )
                }
            }
            None => strip_extended_prefix(&self.path.to_string_lossy()),
        }
    }

    pub fn tab_title(&self) -> String {
        if let Some(arch) = &self.archive {
            if arch.inner_dir.is_empty() {
                return arch
                    .zip_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "archive.zip".to_string());
            }
            let trimmed = arch.inner_dir.trim_end_matches('/');
            let name = trimmed.rsplit('/').next().unwrap_or(trimmed);
            return format!("{name} [zip]");
        }
        let text = self.display_path();
        let trimmed = text.trim_end_matches(['\\', '/']);
        let title = trimmed
            .rsplit(['\\', '/'])
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(trimmed);
        if title.is_empty() {
            text
        } else {
            title.to_string()
        }
    }

    pub fn options(&self, show_hidden: bool, dirs_first: bool) -> ListOptions {
        ListOptions {
            show_hidden,
            dirs_first,
            sort_column: self.sort_column,
            sort_order: self.sort_order,
            filter: self.filter.clone(),
        }
    }

    fn location_key_for(archive: &Option<ArchiveLocation>, path: &Path) -> String {
        match archive {
            Some(arch) => format!(
                "zip:{}\u{1}{}",
                path_key(&arch.zip_path),
                arch.inner_dir.to_lowercase()
            ),
            None => path_key(path),
        }
    }

    fn location_key(&self) -> String {
        Self::location_key_for(&self.archive, &self.path)
    }

    fn save_current_memory(&mut self) {
        let key = self.location_key();
        let cursor_name = self.entries.get(self.cursor).map(|e| e.name.clone());
        let selected: Vec<PathBuf> = self.selected.iter().cloned().collect();
        self.dir_memory.insert(
            key,
            DirMemory {
                cursor_name,
                selected,
            },
        );
    }

    fn memory_for(
        memory: &HashMap<String, DirMemory>,
        key: &str,
        entries: &[FileEntry],
    ) -> (usize, HashSet<PathBuf>) {
        let mut cursor = 0usize;
        let mut selected: HashSet<PathBuf> = HashSet::new();
        if let Some(saved) = memory.get(key) {
            if let Some(name) = &saved.cursor_name {
                if let Some(pos) = entries.iter().position(|e| &e.name == name) {
                    cursor = pos;
                }
            }
            for path in &saved.selected {
                if entries.iter().any(|e| e.is_selectable() && &e.path == path) {
                    selected.insert(path.clone());
                }
            }
        }
        (cursor, selected)
    }

    fn install_entries(&mut self, entries: Vec<FileEntry>, previous_cursor_name: Option<String>) {
        self.entries = entries;
        self.apply_comparison_filter();
        if let Some(name) = previous_cursor_name {
            if let Some(pos) = self.entries.iter().position(|e| e.name == name) {
                self.cursor = pos;
            }
        }
        if self.cursor >= self.entries.len() {
            self.cursor = self.entries.len().saturating_sub(1);
        }
        self.prune_selection();
        self.path_input = self.display_path();
    }

    /// 進入比較檢視：隱藏名稱（不分大小寫）在 `names` 中的一般檔案。
    /// 回傳隱藏的項目數。
    pub fn set_comparison_hidden(&mut self, names: &[String]) -> usize {
        let before = self.entries.len();
        let previous_name = self.entries.get(self.cursor).map(|e| e.name.clone());
        self.comparison = Some(names.iter().map(|n| n.to_lowercase()).collect());
        self.apply_comparison_filter();
        if let Some(name) = previous_name {
            if let Some(pos) = self.entries.iter().position(|e| e.name == name) {
                self.cursor = pos;
            }
        }
        if self.cursor >= self.entries.len() {
            self.cursor = self.entries.len().saturating_sub(1);
        }
        self.prune_selection();
        self.scroll_to_cursor = true;
        before - self.entries.len()
    }

    /// 是否處於比較檢視（Mark newer, hide same）。
    pub fn in_comparison(&self) -> bool {
        self.comparison.is_some()
    }

    fn apply_comparison_filter(&mut self) {
        if let Some(hidden) = &self.comparison {
            self.entries
                .retain(|e| e.is_dir_like() || !hidden.contains(&e.name.to_lowercase()));
        }
    }

    /// Re-read the current directory / archive view, preserving the cursor
    /// (by item name) and selection where possible.
    pub fn reload(&mut self, show_hidden: bool, dirs_first: bool) -> io::Result<()> {
        let opts = self.options(show_hidden, dirs_first);
        let previous_name = self.entries.get(self.cursor).map(|e| e.name.clone());
        if let Some(arch) = self.archive.clone() {
            let mut entries = list_archive_directory(&arch.zip_path, &arch.inner_dir)?;
            post_process_archive_entries(&mut entries, &opts);
            self.install_entries(entries, previous_name);
            self.free_bytes = None;
            self.total_bytes = None;
        } else {
            let entries = list_directory(&self.path, &opts)?;
            self.install_entries(entries, previous_name);
            self.update_free_space();
        }
        self.error = None;
        Ok(())
    }

    fn update_free_space(&mut self) {
        match free_space(&self.path) {
            Some((free, total)) => {
                self.free_bytes = Some(free);
                self.total_bytes = Some(total);
            }
            None => {
                self.free_bytes = None;
                self.total_bytes = None;
            }
        }
    }

    fn prune_selection(&mut self) {
        let existing: HashSet<&PathBuf> = self.entries.iter().map(|e| &e.path).collect();
        self.selected.retain(|p| existing.contains(p));
    }

    /// Navigate to a filesystem directory (relative paths are resolved
    /// against the current filesystem directory).
    pub fn navigate(
        &mut self,
        target: &Path,
        show_hidden: bool,
        dirs_first: bool,
    ) -> io::Result<()> {
        self.navigate_internal(target, show_hidden, dirs_first, true)
    }

    fn navigate_internal(
        &mut self,
        target: &Path,
        show_hidden: bool,
        dirs_first: bool,
        push_history: bool,
    ) -> io::Result<()> {
        let resolved = if target.is_absolute() {
            target.to_path_buf()
        } else {
            self.path.join(target)
        };
        let normalized = normalize_dir(&resolved).map_err(|_| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("Folder not found: {}", resolved.display()),
            )
        })?;
        let meta = std::fs::metadata(&normalized)?;
        if !meta.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "Not a folder: {}",
                    strip_extended_prefix(&normalized.to_string_lossy())
                ),
            ));
        }
        let opts = ListOptions {
            show_hidden,
            dirs_first,
            sort_column: self.sort_column,
            sort_order: self.sort_order,
            filter: self.filter.clone(),
        };
        let entries = list_directory(&normalized, &opts)?;
        self.apply_location(
            HistoryLocation::Fs(normalized.clone()),
            normalized,
            None,
            entries,
            show_hidden,
            dirs_first,
            push_history,
        );
        Ok(())
    }

    /// Open a ZIP archive (optionally inside a sub-directory prefix) in this tab.
    pub fn open_archive(
        &mut self,
        zip_path: &Path,
        inner_dir: &str,
        show_hidden: bool,
        dirs_first: bool,
    ) -> io::Result<()> {
        self.open_archive_internal(zip_path, inner_dir, show_hidden, dirs_first, true)
    }

    fn open_archive_internal(
        &mut self,
        zip_path: &Path,
        inner_dir: &str,
        show_hidden: bool,
        dirs_first: bool,
        push_history: bool,
    ) -> io::Result<()> {
        let canonical = normalize_file(zip_path)?;
        let inner = normalize_inner_dir(inner_dir);
        let mut entries = list_archive_directory(&canonical, &inner)?;
        let opts = ListOptions {
            show_hidden,
            dirs_first,
            sort_column: self.sort_column,
            sort_order: self.sort_order,
            filter: self.filter.clone(),
        };
        post_process_archive_entries(&mut entries, &opts);
        let parent = canonical
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(fallback_dir);
        let location = ArchiveLocation {
            zip_path: canonical,
            inner_dir: inner,
        };
        self.apply_location(
            HistoryLocation::Archive(location.clone()),
            parent,
            Some(location),
            entries,
            show_hidden,
            dirs_first,
            push_history,
        );
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_location(
        &mut self,
        history_location: HistoryLocation,
        new_path: PathBuf,
        new_archive: Option<ArchiveLocation>,
        new_entries: Vec<FileEntry>,
        show_hidden: bool,
        dirs_first: bool,
        push_history: bool,
    ) {
        let _ = (show_hidden, dirs_first);
        self.save_current_memory();
        self.comparison = None;
        let new_key = Self::location_key_for(&new_archive, &new_path);
        let (cursor, selected) = Self::memory_for(&self.dir_memory, &new_key, &new_entries);
        self.path = new_path;
        self.archive = new_archive;
        self.entries = new_entries;
        self.cursor = cursor.min(self.entries.len().saturating_sub(1));
        self.selected = selected;
        self.scroll_to_cursor = true;
        self.error = None;
        if self.archive.is_some() {
            self.free_bytes = None;
            self.total_bytes = None;
        } else {
            self.update_free_space();
        }
        self.path_input = self.display_path();

        if push_history {
            if self.hist_index + 1 < self.history.len() {
                self.history.truncate(self.hist_index + 1);
            }
            if self.history.last() != Some(&history_location) {
                self.history.push(history_location);
            }
            self.hist_index = self.history.len().saturating_sub(1);
            if self.history.len() > 100 {
                let drain = self.history.len() - 100;
                self.history.drain(0..drain);
                self.hist_index = self.history.len().saturating_sub(1);
            }
        }
    }

    pub fn go_up(&mut self, show_hidden: bool, dirs_first: bool) -> io::Result<()> {
        if let Some(arch) = self.archive.clone() {
            if !arch.inner_dir.is_empty() {
                let parent_inner = parent_inner_dir(&arch.inner_dir);
                return self.open_archive_internal(
                    &arch.zip_path,
                    &parent_inner,
                    show_hidden,
                    dirs_first,
                    true,
                );
            }
            // Leave the archive: go to the folder containing the zip and put
            // the cursor on the archive file.
            let zip_parent = arch
                .zip_path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(fallback_dir);
            self.navigate_internal(&zip_parent, show_hidden, dirs_first, true)?;
            let zip_name = arch
                .zip_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if let Some(pos) = self.entries.iter().position(|e| e.name == zip_name) {
                self.cursor = pos;
                self.scroll_to_cursor = true;
            }
            return Ok(());
        }
        match self.path.parent() {
            Some(parent) if parent != self.path => {
                let parent = parent.to_path_buf();
                self.navigate_internal(&parent, show_hidden, dirs_first, true)
            }
            _ => Ok(()),
        }
    }

    pub fn can_go_back(&self) -> bool {
        self.hist_index > 0
    }

    pub fn can_go_forward(&self) -> bool {
        self.hist_index + 1 < self.history.len()
    }

    pub fn go_back(&mut self, show_hidden: bool, dirs_first: bool) -> io::Result<()> {
        if !self.can_go_back() {
            return Ok(());
        }
        let target_index = self.hist_index - 1;
        let target = self.history[target_index].clone();
        self.navigate_to_history(target, show_hidden, dirs_first)?;
        self.hist_index = target_index;
        Ok(())
    }

    pub fn go_forward(&mut self, show_hidden: bool, dirs_first: bool) -> io::Result<()> {
        if !self.can_go_forward() {
            return Ok(());
        }
        let target_index = self.hist_index + 1;
        let target = self.history[target_index].clone();
        self.navigate_to_history(target, show_hidden, dirs_first)?;
        self.hist_index = target_index;
        Ok(())
    }

    fn navigate_to_history(
        &mut self,
        target: HistoryLocation,
        show_hidden: bool,
        dirs_first: bool,
    ) -> io::Result<()> {
        match target {
            HistoryLocation::Fs(path) => {
                self.navigate_internal(&path, show_hidden, dirs_first, false)
            }
            HistoryLocation::Archive(arch) => self.open_archive_internal(
                &arch.zip_path,
                &arch.inner_dir,
                show_hidden,
                dirs_first,
                false,
            ),
        }
    }

    pub fn cursor_entry(&self) -> Option<&FileEntry> {
        self.entries.get(self.cursor)
    }

    pub fn set_cursor(&mut self, index: usize) {
        if self.entries.is_empty() {
            self.cursor = 0;
            return;
        }
        let new_cursor = index.min(self.entries.len() - 1);
        if new_cursor != self.cursor {
            self.cursor = new_cursor;
            self.scroll_to_cursor = true;
        }
    }

    pub fn move_cursor(&mut self, delta: isize) {
        let len = self.entries.len();
        if len == 0 {
            return;
        }
        let current = self.cursor as isize;
        let next = (current + delta).clamp(0, len as isize - 1) as usize;
        if next != self.cursor {
            self.cursor = next;
            self.scroll_to_cursor = true;
        }
    }

    /// Jump to the first entry whose name starts with `prefix`.
    pub fn quick_search(&mut self, prefix: &str) -> bool {
        let prefix = prefix.to_lowercase();
        if prefix.is_empty() {
            return false;
        }
        for (idx, entry) in self.entries.iter().enumerate() {
            if entry.is_parent() {
                continue;
            }
            if entry.name.to_lowercase().starts_with(&prefix) {
                self.set_cursor(idx);
                return true;
            }
        }
        false
    }

    pub fn toggle_select(&mut self, index: usize) -> Option<bool> {
        let entry = self.entries.get(index)?;
        if !entry.is_selectable() {
            return None;
        }
        let path = entry.path.clone();
        let now_selected = if self.selected.contains(&path) {
            self.selected.remove(&path);
            false
        } else {
            self.selected.insert(path);
            true
        };
        Some(now_selected)
    }

    pub fn is_selected(&self, entry: &FileEntry) -> bool {
        self.selected.contains(&entry.path)
    }

    pub fn selected_count(&self) -> usize {
        self.selected.len()
    }

    pub fn selected_bytes(&self) -> u64 {
        self.entries
            .iter()
            .filter(|e| self.selected.contains(&e.path))
            .map(|e| if e.is_dir() { 0 } else { e.size })
            .sum()
    }

    pub fn select_all(&mut self) {
        for entry in &self.entries {
            if entry.is_selectable() {
                self.selected.insert(entry.path.clone());
            }
        }
    }

    pub fn deselect_all(&mut self) {
        self.selected.clear();
    }

    /// 以檔名清單取代目前選取（不分大小寫；只選取非資料夾項目）。
    /// 名單中不存在於目前面板項目的檔名會被忽略（例如被 filter 隱藏）。
    /// 回傳實際被選取的項目數；`names` 為空時等同清除選取。
    pub fn select_files_by_names(&mut self, names: &[String]) -> usize {
        let wanted: HashSet<String> = names.iter().map(|name| name.to_lowercase()).collect();
        self.selected.clear();
        let mut count = 0usize;
        for entry in &self.entries {
            if entry.is_parent() || entry.is_dir_like() {
                continue;
            }
            if wanted.contains(&entry.name.to_lowercase()) {
                self.selected.insert(entry.path.clone());
                count += 1;
            }
        }
        count
    }

    pub fn invert_selection(&mut self) {
        for entry in &self.entries {
            if !entry.is_selectable() {
                continue;
            }
            if self.selected.contains(&entry.path) {
                self.selected.remove(&entry.path);
            } else {
                self.selected.insert(entry.path.clone());
            }
        }
    }

    pub fn select_by_mask(&mut self, mask: &str, select: bool) {
        for entry in &self.entries {
            if !entry.is_selectable() {
                continue;
            }
            if matches_mask(mask, &entry.name) {
                if select {
                    self.selected.insert(entry.path.clone());
                } else {
                    self.selected.remove(&entry.path);
                }
            }
        }
    }

    pub fn select_same_extension(&mut self, select: bool) {
        let Some(ext) = self.entries.get(self.cursor).map(|e| e.extension.clone()) else {
            return;
        };
        if ext.is_empty() {
            return;
        }
        for entry in &self.entries {
            if entry.is_parent() || entry.is_dir() {
                continue;
            }
            if entry.extension == ext {
                if select {
                    self.selected.insert(entry.path.clone());
                } else {
                    self.selected.remove(&entry.path);
                }
            }
        }
    }

    /// Items an operation should act on: the selection when non-empty,
    /// otherwise the item under the cursor. The `..` row is never returned.
    pub fn targets(&self) -> Vec<FileEntry> {
        if !self.selected.is_empty() {
            self.entries
                .iter()
                .filter(|e| e.is_selectable() && self.selected.contains(&e.path))
                .cloned()
                .collect()
        } else {
            self.cursor_entry()
                .filter(|e| e.is_selectable())
                .cloned()
                .into_iter()
                .collect()
        }
    }

    pub fn target_paths(&self) -> Vec<PathBuf> {
        self.targets().into_iter().map(|e| e.path).collect()
    }

    /// 整理 Compare by content 所需的選取 / 游標 / 檔案清單資訊。
    /// 只納入可比較的一般檔案（資料夾、`..` 與指向資料夾的 symlink 排除）；
    /// `selected` 與 `files` 的順序都與面板顯示順序一致，因此「前兩個被選取的
    /// 檔案」與「第一個被選取的檔案」即為清單中較前面的項目。
    pub fn compare_side(&self) -> CompareSide {
        let to_file = |entry: &FileEntry| CompareFile {
            name: entry.name.clone(),
            path: entry.path.clone(),
        };
        let selected = self
            .entries
            .iter()
            .filter(|entry| {
                entry.is_selectable() && !entry.is_dir_like() && self.is_selected(entry)
            })
            .map(to_file)
            .collect();
        let cursor = match self.cursor_entry() {
            None => CursorTarget::Empty,
            Some(entry) if entry.is_parent() || entry.is_dir_like() => CursorTarget::NotAFile,
            Some(entry) => CursorTarget::File(to_file(entry)),
        };
        let files = self
            .entries
            .iter()
            .filter(|entry| entry.is_selectable() && !entry.is_dir_like())
            .map(to_file)
            .collect();
        CompareSide {
            selected,
            cursor,
            files,
        }
    }

    /// Toggle sorting by `column` and reload the listing.
    pub fn sort_by(&mut self, column: SortColumn, show_hidden: bool, dirs_first: bool) {
        if self.sort_column == column {
            self.sort_order = match self.sort_order {
                SortOrder::Ascending => SortOrder::Descending,
                SortOrder::Descending => SortOrder::Ascending,
            };
        } else {
            self.sort_column = column;
            self.sort_order = SortOrder::Ascending;
        }
        let _ = self.reload(show_hidden, dirs_first);
    }

    pub fn set_filter(&mut self, mask: String, show_hidden: bool, dirs_first: bool) {
        self.filter = mask.trim().to_string();
        let _ = self.reload(show_hidden, dirs_first);
    }
}

fn parent_inner_dir(inner: &str) -> String {
    let trimmed = inner.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(pos) => format!("{}/", &trimmed[..pos]),
        None => String::new(),
    }
}

/// A panel holds one or more tabs (folder tabs as in Total Commander).
#[derive(Clone, Debug)]
pub struct Panel {
    pub tabs: Vec<Tab>,
    pub active: usize,
}

impl Panel {
    pub fn new(tab: Tab) -> Panel {
        Panel {
            tabs: vec![tab],
            active: 0,
        }
    }

    pub fn active_tab(&self) -> &Tab {
        &self.tabs[self.active.min(self.tabs.len().saturating_sub(1))]
    }

    pub fn active_tab_mut(&mut self) -> &mut Tab {
        let idx = self.active.min(self.tabs.len().saturating_sub(1));
        &mut self.tabs[idx]
    }

    pub fn new_tab(&mut self, tab: Tab, activate: bool) {
        self.tabs.push(tab);
        if activate {
            self.active = self.tabs.len() - 1;
        }
    }

    pub fn close_tab(&mut self, index: usize) {
        if self.tabs.len() <= 1 || index >= self.tabs.len() {
            return;
        }
        self.tabs.remove(index);
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len() - 1;
        } else if index < self.active {
            self.active -= 1;
        }
    }

    pub fn next_tab(&mut self) {
        if !self.tabs.is_empty() {
            self.active = (self.active + 1) % self.tabs.len();
        }
    }

    pub fn prev_tab(&mut self) {
        if !self.tabs.is_empty() {
            self.active = (self.active + self.tabs.len() - 1) % self.tabs.len();
        }
    }
}

pub fn normalize_dir(path: &Path) -> io::Result<PathBuf> {
    let canonical = std::fs::canonicalize(path)?;
    let text = strip_extended_prefix(&canonical.to_string_lossy());
    Ok(PathBuf::from(text))
}

pub fn normalize_file(path: &Path) -> io::Result<PathBuf> {
    let canonical = std::fs::canonicalize(path)?;
    let text = strip_extended_prefix(&canonical.to_string_lossy());
    Ok(PathBuf::from(text))
}

pub fn fallback_dir() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| {
        #[cfg(windows)]
        {
            PathBuf::from(r"C:\")
        }
        #[cfg(not(windows))]
        {
            PathBuf::from("/")
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::archive::create_zip;
    use std::fs::{self, File};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rscommander_panel_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    #[test]
    fn navigation_and_history() {
        let root = temp_dir("nav");
        let sub = root.join("sub");
        fs::create_dir(&sub).unwrap();
        File::create(root.join("a.txt")).unwrap();
        File::create(sub.join("b.txt")).unwrap();

        let mut tab = Tab::new(
            &root,
            SortColumn::Name,
            SortOrder::Ascending,
            String::new(),
            true,
            true,
        );
        assert_eq!(tab.entries.len(), 3); // .., sub, a.txt
        assert_eq!(tab.entries[tab.cursor].name, "..");

        tab.navigate(&sub, true, true).unwrap();
        assert_eq!(tab.path, sub);
        assert!(tab.entries.iter().any(|e| e.name == "b.txt"));
        assert!(tab.can_go_back());

        tab.go_back(true, true).unwrap();
        assert_eq!(tab.path, root);
        assert!(tab.can_go_forward());

        tab.go_forward(true, true).unwrap();
        assert_eq!(tab.path, sub);

        tab.go_up(true, true).unwrap();
        assert_eq!(tab.path, root);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn selection_targets_and_masks() {
        let root = temp_dir("sel");
        File::create(root.join("a.txt")).unwrap();
        File::create(root.join("b.txt")).unwrap();
        File::create(root.join("c.rs")).unwrap();

        let mut tab = Tab::new(
            &root,
            SortColumn::Name,
            SortOrder::Ascending,
            String::new(),
            true,
            true,
        );
        tab.select_by_mask("*.txt", true);
        assert_eq!(tab.selected_count(), 2);
        assert_eq!(tab.targets().len(), 2);

        tab.invert_selection();
        assert_eq!(tab.selected_count(), 1);
        assert_eq!(tab.targets()[0].name, "c.rs");

        tab.deselect_all();
        let idx = tab.entries.iter().position(|e| e.name == "a.txt").unwrap();
        tab.set_cursor(idx);
        assert_eq!(tab.targets().len(), 1);
        assert_eq!(tab.targets()[0].name, "a.txt");

        tab.set_cursor(0); // ".." is never a target
        assert!(tab.targets().is_empty());

        tab.quick_search("c.r");
        assert_eq!(tab.cursor_entry().unwrap().name, "c.rs");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn remembers_cursor_and_selection_per_directory() {
        let root = temp_dir("memory");
        let sub = root.join("sub");
        fs::create_dir(&sub).unwrap();
        File::create(root.join("a.txt")).unwrap();
        File::create(root.join("b.txt")).unwrap();
        File::create(sub.join("c.txt")).unwrap();

        let mut tab = Tab::new(
            &root,
            SortColumn::Name,
            SortOrder::Ascending,
            String::new(),
            true,
            true,
        );
        let b_idx = tab.entries.iter().position(|e| e.name == "b.txt").unwrap();
        tab.set_cursor(b_idx);
        tab.toggle_select(b_idx);
        assert_eq!(tab.selected_count(), 1);

        tab.navigate(&sub, true, true).unwrap();
        assert_eq!(tab.selected_count(), 0);
        assert_eq!(tab.cursor, 0);

        tab.go_back(true, true).unwrap();
        assert_eq!(tab.cursor_entry().unwrap().name, "b.txt");
        assert_eq!(tab.selected_count(), 1);
        assert!(tab.selected.iter().any(|p| p.ends_with("b.txt")));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sorting_and_filtering() {
        let root = temp_dir("sort");
        File::create(root.join("small.txt")).unwrap();
        fs::write(root.join("large.txt"), vec![0u8; 100]).unwrap();
        File::create(root.join("data.rs")).unwrap();

        let mut tab = Tab::new(
            &root,
            SortColumn::Name,
            SortOrder::Ascending,
            String::new(),
            true,
            true,
        );
        tab.sort_by(SortColumn::Size, true, true);
        assert_eq!(tab.sort_column, SortColumn::Size);
        assert_eq!(tab.sort_order, SortOrder::Ascending);
        let files: Vec<&str> = tab
            .entries
            .iter()
            .filter(|e| !e.is_dir())
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(files, vec!["data.rs", "small.txt", "large.txt"]);

        tab.sort_by(SortColumn::Size, true, true);
        assert_eq!(tab.sort_order, SortOrder::Descending);
        let first_file = tab.entries.iter().find(|e| !e.is_dir()).unwrap();
        assert_eq!(first_file.name, "large.txt");

        tab.set_filter("*.rs".to_string(), true, true);
        let files: Vec<&str> = tab
            .entries
            .iter()
            .filter(|e| !e.is_dir())
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(files, vec!["data.rs"]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn browses_zip_archive_and_returns_to_parent() {
        let root = temp_dir("zipnav");
        let src = root.join("folder");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("a.txt"), b"hello").unwrap();
        fs::write(src.join("sub").join("b.txt"), b"world").unwrap();
        let zip_path = root.join("test.zip");
        create_zip(&zip_path, &[src.clone()], true).unwrap();

        let mut tab = Tab::new(
            &root,
            SortColumn::Name,
            SortOrder::Ascending,
            String::new(),
            true,
            true,
        );
        tab.open_archive(&zip_path, "", true, true).unwrap();
        assert!(tab.is_archive());
        assert_eq!(tab.display_path(), zip_path.display().to_string());
        let names: Vec<&str> = tab.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["..", "folder"]);
        assert_eq!(tab.path, root);

        // Enter the folder inside the archive.
        let folder_idx = tab.entries.iter().position(|e| e.name == "folder").unwrap();
        tab.set_cursor(folder_idx);
        tab.open_archive(&zip_path, "folder/", true, true).unwrap();
        let names: Vec<&str> = tab.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["..", "sub", "a.txt"]);
        let a_idx = tab.entries.iter().position(|e| e.name == "a.txt").unwrap();
        tab.set_cursor(a_idx);
        tab.toggle_select(a_idx);
        assert_eq!(tab.targets()[0].name, "a.txt");
        assert_eq!(tab.targets()[0].size, 5);

        // Up inside archive -> archive root, then back restores the folder
        // cursor and selection, then forward goes to archive root again.
        tab.go_up(true, true).unwrap();
        assert_eq!(tab.archive.as_ref().unwrap().inner_dir, "");
        tab.go_back(true, true).unwrap();
        assert!(tab.is_archive());
        assert_eq!(tab.archive.as_ref().unwrap().inner_dir, "folder/");
        assert_eq!(tab.cursor_entry().unwrap().name, "a.txt");
        assert_eq!(tab.selected_count(), 1);
        tab.go_forward(true, true).unwrap();
        assert_eq!(tab.archive.as_ref().unwrap().inner_dir, "");

        // Up at archive root -> filesystem parent with cursor on the zip file.
        tab.go_up(true, true).unwrap();
        assert!(!tab.is_archive());
        assert_eq!(tab.path, root);
        assert_eq!(tab.cursor_entry().unwrap().name, "test.zip");

        // Back returns to the archive root.
        tab.go_back(true, true).unwrap();
        assert!(tab.is_archive());
        assert_eq!(tab.archive.as_ref().unwrap().inner_dir, "");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn archive_filtering_and_sorting() {
        let root = temp_dir("zipfilter");
        let src = root.join("d");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("small.txt"), b"1").unwrap();
        fs::write(src.join("large.txt"), vec![0u8; 50]).unwrap();
        fs::write(src.join("data.rs"), b"rs").unwrap();
        let zip_path = root.join("f.zip");
        create_zip(&zip_path, &[src.clone()], false).unwrap();

        let mut tab = Tab::new(
            &root,
            SortColumn::Size,
            SortOrder::Descending,
            "*.txt".to_string(),
            true,
            true,
        );
        tab.open_archive(&zip_path, "d/", true, true).unwrap();
        let files: Vec<&str> = tab
            .entries
            .iter()
            .filter(|e| !e.is_dir())
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(files, vec!["large.txt", "small.txt"]);
        assert!(tab.entries.iter().any(|e| e.is_parent()));

        let _ = fs::remove_dir_all(&root);
    }
}
