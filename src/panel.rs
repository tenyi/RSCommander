//! UI-independent state for one file panel tab: directory listing, cursor,
//! selection, history, sorting, filtering and read-only ZIP archive browsing.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use crate::core::archive::{
    archive_tag, list_archive_directory, normalize_inner_dir, post_process_archive_entries,
};
use crate::core::compare::{CompareFile, CompareSide, CursorTarget};
use crate::core::config::TabConfig;
use crate::core::entry::{EntryKind, FILE_ATTRIBUTE_DIRECTORY, FileEntry};
use crate::core::listing::{ListOptions, SortColumn, SortOrder, list_directory, sort_entries};
use crate::core::platform::{free_space, normalize_path, path_key, strip_extended_prefix};
use crate::core::remote::{
    RemoteProtocol, normalize_remote_path, parent_remote_path, remote_file_name,
};
use crate::core::search::SearchMatch;
use crate::core::watch::DirState;
use crate::core::wildcard::{matches_filter, matches_mask};

/// Find Files「Feed to listbox」或 Branch View 所產生的虛擬攤平清單。
#[derive(Clone, Debug)]
pub struct SearchFeed {
    /// 搜尋／分支檢視的根目錄（顯示相對路徑與退出時返回的位置）。
    pub root: PathBuf,
    /// 搜尋條件摘要（例如 `*.rs` 或 `*.rs | TODO`）；Branch View 時可為空。
    pub query_label: String,
    /// `true` 表示這是 `Ctrl+B` Branch View（分支攤平檢視），而非搜尋結果清單。
    pub is_branch: bool,
    /// 清單中的所有項目（真實完整路徑保留在 `FileEntry::path`）。
    pub items: Vec<FileEntry>,
}

const MAX_DIR_MEMORY: usize = 512;

/// Location inside a ZIP archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveLocation {
    pub zip_path: PathBuf,
    /// Normalised internal directory: "" or "sub/dir/" (forward slashes).
    pub inner_dir: String,
    /// ZIP 檔在開啟／重新整理時的修改時間（Quick View 判斷是否需重建，避免每幀 stat）。
    pub zip_mtime: Option<std::time::SystemTime>,
}

/// 遠端連線（FTP / FTPS / SFTP）的虛擬瀏覽位置。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteLocation {
    /// 對應 `App` 連線表中的工作階段識別碼。
    pub session_id: u64,
    /// 傳輸協定（用於分頁標題與介面提示）。
    pub protocol: RemoteProtocol,
    /// 連線顯示名稱（例如 `Prod Server`）。
    pub profile_name: String,
    /// 不含目錄的端點前綴（例如 `sftp://alice@example.com`）。
    pub endpoint: String,
    /// 目前瀏覽的正規化 POSIX 遠端目錄（例如 `/` 或 `/var/www`）。
    pub remote_dir: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum HistoryLocation {
    Fs(PathBuf),
    Archive(ArchiveLocation),
    Remote(RemoteLocation),
}

#[derive(Clone, Debug, Default)]
struct DirMemory {
    cursor_name: Option<String>,
    selected: Vec<PathBuf>,
    /// 離開目錄時記錄的表格垂直捲動偏移量（邏輯像素）。
    scroll_offset_y: Option<f32>,
}

/// 背景讀取資料夾所需的設定。
#[derive(Clone)]
pub struct ListingContext {
    pub show_hidden: bool,
    pub dirs_first: bool,
    /// 先等待這麼久；小資料夾在此期間讀完就直接更新，不會多等一幀。
    pub grace: Duration,
    /// 讀完時在背景執行緒呼叫，用來喚醒 UI。
    pub wake: Arc<dyn Fn() + Send + Sync>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ListingAction {
    /// 重新整理目前資料夾。
    Reload,
    /// 切換到另一個資料夾；`history` 為上一頁／下一頁的目標索引，`None` 表示新增一筆歷史。
    Navigate { history: Option<usize> },
}

/// 背景讀取中的資料夾清單。
#[derive(Debug)]
struct PendingListing {
    rx: mpsc::Receiver<io::Result<Vec<FileEntry>>>,
    path: PathBuf,
    options: ListOptions,
    action: ListingAction,
    /// 讀取途中又要求重新整理：讀完後再讀一次，才不會漏掉較新的變動。
    again: bool,
    /// 讀完後游標要移到的項目名稱。
    focus: Option<String>,
}

/// 複製分頁時不複製進行中的讀取。
#[derive(Debug, Default)]
struct PendingSlot(Option<PendingListing>);

impl Clone for PendingSlot {
    fn clone(&self) -> Self {
        Self(None)
    }
}

/// 已完成並套用的背景讀取。
#[derive(Debug)]
pub struct ListingDone {
    pub navigated: bool,
    pub result: io::Result<()>,
}

#[derive(Clone, Debug)]
pub struct Tab {
    /// Filesystem directory; when browsing an archive this is the folder that
    /// contains the archive file.
    pub path: PathBuf,
    pub archive: Option<ArchiveLocation>,
    /// 遠端連線瀏覽位置（與 `archive`、`search_feed` 互斥）。
    pub remote: Option<RemoteLocation>,
    /// 遠端目前目錄的未排序原始項目快取（調整排序／篩選時免重新連網）。
    remote_raw_entries: Vec<FileEntry>,
    pub entries: Vec<FileEntry>,
    pub selected: HashSet<PathBuf>,
    pub cursor: usize,
    /// Shift 連續區間選取的起始錨點索引。
    pub selection_anchor: Option<usize>,
    history: Vec<HistoryLocation>,
    pub hist_index: usize,
    pub sort_column: SortColumn,
    pub sort_order: SortOrder,
    pub filter: String,
    pub error: Option<String>,
    dir_memory: HashMap<String, DirMemory>,
    pub scroll_to_cursor: bool,
    /// 目前清單對應的磁碟狀態，用來判斷是否需要自動重新讀取。
    pub disk_state: Option<DirState>,
    /// 目前檔案清單的垂直捲動偏移量（由 UI 每幀回寫，供離開目錄或切換分頁時記憶）。
    pub scroll_offset_y: f32,
    /// 下一幀要套用的精確垂直捲動偏移量（切換目錄或分頁時使用）。
    pub pending_scroll_offset_y: Option<f32>,
    /// Path text box contents (kept in sync with `display_path` by the UI).
    pub path_input: String,
    pub free_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    /// Mark newer, hide same：要隱藏的相同檔名（小寫）。`Some` 表示面板處於
    /// 比較檢視；切換目錄或明確重新整理（F2）時清除。
    pub comparison: Option<HashSet<String>>,
    /// Find Files「Feed to listbox」的虛擬搜尋結果清單；切換目錄、按 F2 或 Backspace 時清除。
    pub search_feed: Option<SearchFeed>,
    /// 資料夾永遠依名稱排序（由 App 同步全域設定）。
    pub dirs_sort_by_name: bool,
    /// 自然排序（由 App 同步全域設定）。
    pub natural_sort: bool,
    /// 分頁是否已鎖定（鎖定分頁不可被關閉，直到解除鎖定）。
    pub locked: bool,
    /// 已背景計算完成的資料夾大小快取（路徑 → 位元組數），供 `Size` 欄顯示與排序。
    pub dir_sizes: HashMap<PathBuf, u64>,
    /// `selected_bytes()` 的快取（狀態列每幀讀取）；選取、清單或資料夾大小改變時清為 `None`。
    selected_bytes_cache: Cell<Option<u64>>,
    pending_listing: PendingSlot,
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
            remote: None,
            remote_raw_entries: Vec::new(),
            entries: Vec::new(),
            selected: HashSet::new(),
            cursor: 0,
            selection_anchor: None,
            history: Vec::new(),
            hist_index: 0,
            sort_column,
            sort_order,
            filter,
            error: None,
            dir_memory: HashMap::new(),
            scroll_to_cursor: false,
            disk_state: None,
            scroll_offset_y: 0.0,
            pending_scroll_offset_y: None,
            path_input: String::new(),
            free_bytes: None,
            total_bytes: None,
            comparison: None,
            search_feed: None,
            dirs_sort_by_name: false,
            natural_sort: false,
            locked: false,
            dir_sizes: HashMap::new(),
            selected_bytes_cache: Cell::new(None),
            pending_listing: PendingSlot::default(),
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
        let mut tab = Tab::new(
            &path,
            cfg.sort_column,
            cfg.sort_order,
            cfg.filter.clone(),
            show_hidden,
            dirs_first,
        );
        tab.locked = cfg.locked;
        tab
    }

    pub fn to_config(&self) -> TabConfig {
        TabConfig {
            path: strip_extended_prefix(&self.path.to_string_lossy()),
            sort_column: self.sort_column,
            sort_order: self.sort_order,
            filter: self.filter.clone(),
            locked: self.locked,
        }
    }

    /// 是否為一般本機資料夾（不是封存檔、遠端目錄或搜尋結果等清單）。
    pub fn is_local_folder(&self) -> bool {
        self.archive.is_none() && self.remote.is_none() && self.search_feed.is_none()
    }

    pub fn is_archive(&self) -> bool {
        self.archive.is_some()
    }

    /// 是否處於遠端連線（FTP / FTPS / SFTP）虛擬瀏覽模式。
    pub fn is_remote(&self) -> bool {
        self.remote.is_some()
    }

    /// 取得目前的遠端位置資訊（若有）。
    pub fn remote_location(&self) -> Option<&RemoteLocation> {
        self.remote.as_ref()
    }

    /// 是否處於 Find Files「Feed to listbox」或 Branch View 虛擬清單檢視。
    pub fn in_search_feed(&self) -> bool {
        self.search_feed.is_some()
    }

    /// 是否處於 `Ctrl+B` Branch View（分支攤平檢視）。
    pub fn in_branch_view(&self) -> bool {
        self.search_feed.as_ref().is_some_and(|f| f.is_branch)
    }

    pub fn display_path(&self) -> String {
        if let Some(feed) = &self.search_feed {
            let root = strip_extended_prefix(&feed.root.to_string_lossy());
            if feed.is_branch {
                return format!("Branch: {root}");
            }
            return format!("Search: {} [{}]", feed.query_label, root);
        }
        if let Some(remote) = &self.remote {
            return format!("{}{}", remote.endpoint, remote.remote_dir);
        }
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
        if let Some(feed) = &self.search_feed {
            if feed.is_branch {
                let name = feed
                    .root
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| strip_extended_prefix(&feed.root.to_string_lossy()));
                return format!("Branch: {name}");
            }
            return format!("Search: {}", feed.query_label);
        }
        if let Some(remote) = &self.remote {
            return format!("[{}] {}", remote.protocol.label(), remote.profile_name);
        }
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
            return format!("{} [{}]", name, archive_tag(&arch.zip_path));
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
            dirs_sort_by_name: self.dirs_sort_by_name,
            natural_sort: self.natural_sort,
            sort_column: self.sort_column,
            sort_order: self.sort_order,
            filter: self.filter.clone(),
        }
    }

    fn location_key_for(
        archive: &Option<ArchiveLocation>,
        remote: &Option<RemoteLocation>,
        path: &Path,
    ) -> String {
        if let Some(rem) = remote {
            return format!("remote:{}\u{1}{}", rem.session_id, rem.remote_dir);
        }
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
        Self::location_key_for(&self.archive, &self.remote, &self.path)
    }

    fn save_current_memory(&mut self) {
        let key = self.location_key();
        let cursor_name = self.entries.get(self.cursor).map(|e| e.name.clone());
        let selected: Vec<PathBuf> = self.selected.iter().cloned().collect();
        // 記憶上限：長時間瀏覽大量資料夾時不無限成長。
        if self.dir_memory.len() >= MAX_DIR_MEMORY && !self.dir_memory.contains_key(&key) {
            self.dir_memory.clear();
        }
        self.dir_memory.insert(
            key,
            DirMemory {
                cursor_name,
                selected,
                // 搜尋結果清單的捲動位置不適用於資料夾本身的清單。
                scroll_offset_y: self.search_feed.is_none().then_some(self.scroll_offset_y),
            },
        );
    }

    fn memory_for(
        memory: &HashMap<String, DirMemory>,
        key: &str,
        entries: &[FileEntry],
    ) -> (usize, HashSet<PathBuf>, Option<f32>) {
        let mut cursor = 0usize;
        let mut selected: HashSet<PathBuf> = HashSet::new();
        let mut scroll_offset_y = None;
        if let Some(saved) = memory.get(key) {
            if let Some(name) = &saved.cursor_name
                && let Some(pos) = entries.iter().position(|e| &e.name == name)
            {
                cursor = pos;
            }
            if !saved.selected.is_empty() {
                let existing: HashSet<&PathBuf> = entries
                    .iter()
                    .filter(|e| e.is_selectable())
                    .map(|e| &e.path)
                    .collect();
                selected.extend(
                    saved
                        .selected
                        .iter()
                        .filter(|p| existing.contains(p))
                        .cloned(),
                );
            }
            scroll_offset_y = saved.scroll_offset_y;
        }
        (cursor, selected, scroll_offset_y)
    }

    /// 排程在下一幀還原此分頁最後記錄的垂直捲動偏移量（切換分頁或對調面板時使用）。
    pub fn restore_scroll_offset(&mut self) {
        self.pending_scroll_offset_y = Some(self.scroll_offset_y);
        self.scroll_to_cursor = false;
    }

    /// 離開虛擬或遠端清單前歸零位置，避免被當成底層資料夾的位置還原。
    fn reset_position(&mut self) {
        self.cursor = 0;
        self.scroll_offset_y = 0.0;
    }

    fn install_entries(&mut self, entries: Vec<FileEntry>, previous_cursor_name: Option<String>) {
        self.entries = entries;
        self.selected_bytes_cache.set(None);
        self.apply_comparison_filter();
        if let Some(name) = previous_cursor_name
            && let Some(pos) = self.entries.iter().position(|e| e.name == name)
        {
            self.cursor = pos;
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
        if let Some(name) = previous_name
            && let Some(pos) = self.entries.iter().position(|e| e.name == name)
        {
            self.cursor = pos;
        }
        if self.cursor >= self.entries.len() {
            self.cursor = self.entries.len().saturating_sub(1);
        }
        self.prune_selection();
        self.scroll_to_cursor = true;
        self.pending_scroll_offset_y = None;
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

    /// 將 Find Files 的搜尋結果載入為面板虛擬清單（Feed to listbox）。
    pub fn set_search_feed(
        &mut self,
        root: PathBuf,
        query_label: String,
        matches: &[SearchMatch],
        show_hidden: bool,
        dirs_first: bool,
    ) -> usize {
        self.pending_listing.0 = None;
        self.save_current_memory();
        self.comparison = None;
        self.archive = None;
        self.remote = None;
        self.remote_raw_entries.clear();
        let normalized_root = normalize_dir(&root).unwrap_or(root);
        let items: Vec<FileEntry> = matches
            .iter()
            .map(|m| {
                let display_name = m
                    .path
                    .strip_prefix(&normalized_root)
                    .ok()
                    .map(|rel| rel.to_string_lossy().into_owned())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| strip_extended_prefix(&m.path.to_string_lossy()));
                let extension = if m.is_dir {
                    String::new()
                } else {
                    Path::new(&m.name)
                        .extension()
                        .map(|e| e.to_string_lossy().to_lowercase())
                        .unwrap_or_default()
                };
                FileEntry {
                    name: display_name,
                    path: m.path.clone(),
                    kind: if m.is_dir {
                        EntryKind::Directory
                    } else {
                        EntryKind::File
                    },
                    size: m.size,
                    modified: m.modified,
                    attributes: 0,
                    extension,
                }
            })
            .collect();
        self.path = normalized_root.clone();
        self.search_feed = Some(SearchFeed {
            root: normalized_root,
            query_label,
            is_branch: false,
            items,
        });
        self.cursor = 0;
        self.selection_anchor = None;
        self.selected.clear();
        self.scroll_offset_y = 0.0;
        self.pending_scroll_offset_y = None;
        self.scroll_to_cursor = true;
        let _ = self.reload(show_hidden, dirs_first);
        self.entries.len()
    }

    /// 進入 Branch View（分支攤平檢視）：將 `root` 下所有子資料夾的一般檔案攤平顯示於面板。
    pub fn set_branch_view(
        &mut self,
        root: PathBuf,
        items: Vec<FileEntry>,
        show_hidden: bool,
        dirs_first: bool,
    ) -> usize {
        self.pending_listing.0 = None;
        self.save_current_memory();
        self.comparison = None;
        self.archive = None;
        self.remote = None;
        self.remote_raw_entries.clear();
        let normalized_root = normalize_dir(&root).unwrap_or(root);
        self.path = normalized_root.clone();
        self.search_feed = Some(SearchFeed {
            root: normalized_root,
            query_label: String::new(),
            is_branch: true,
            items,
        });
        self.cursor = 0;
        self.selection_anchor = None;
        self.selected.clear();
        self.scroll_offset_y = 0.0;
        self.pending_scroll_offset_y = None;
        self.scroll_to_cursor = true;
        let _ = self.reload_with(show_hidden, dirs_first, false);
        self.entries.len()
    }

    /// 退出搜尋結果清單或 Branch View 並返回根目錄。
    pub fn clear_search_feed(&mut self, show_hidden: bool, dirs_first: bool) -> io::Result<()> {
        let Some(feed) = self.search_feed.take() else {
            return Ok(());
        };
        self.reset_position();
        self.navigate_internal(&feed.root, show_hidden, dirs_first, false)
    }

    /// Re-read the current directory / archive view, preserving the cursor
    /// (by item name) and selection where possible.
    pub fn reload(&mut self, show_hidden: bool, dirs_first: bool) -> io::Result<()> {
        self.reload_with(show_hidden, dirs_first, true)
    }

    /// `restat_feed == false` 時（只改篩選）不重新 stat 搜尋結果。
    fn reload_with(
        &mut self,
        show_hidden: bool,
        dirs_first: bool,
        restat_feed: bool,
    ) -> io::Result<()> {
        let opts = self.options(show_hidden, dirs_first);
        let previous_name = self.entries.get(self.cursor).map(|e| e.name.clone());
        if let Some(feed) = self.search_feed.as_mut() {
            // 保留磁碟上仍存在的搜尋結果項目，並同步最新的檔案大小與修改時間。
            if restat_feed {
                feed.items
                    .retain_mut(|item| match std::fs::metadata(&item.path) {
                        Ok(meta) => {
                            if !item.is_dir() {
                                item.size = meta.len();
                            }
                            item.modified = meta.modified().ok();
                            true
                        }
                        Err(_) => false,
                    });
            }
            let filter = opts.filter.trim();
            let mut entries: Vec<FileEntry> = feed
                .items
                .iter()
                .filter(|e| {
                    if filter.is_empty() || filter == "*" || filter == "*.*" {
                        true
                    } else {
                        let base = e
                            .path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| e.name.clone());
                        matches_filter(filter, &base)
                    }
                })
                .cloned()
                .collect();
            sort_entries(&mut entries, &opts);
            self.install_entries(entries, previous_name);
            self.update_free_space();
        } else if let Some(remote) = self.remote.clone() {
            let entries = Self::build_remote_display_entries(
                &remote.remote_dir,
                &self.remote_raw_entries,
                &opts,
            );
            self.install_entries(entries, previous_name);
            self.free_bytes = None;
            self.total_bytes = None;
        } else if let Some(arch) = self.archive.clone() {
            let mut entries = list_archive_directory(&arch.zip_path, &arch.inner_dir)?;
            post_process_archive_entries(&mut entries, &opts);
            self.install_entries(entries, previous_name);
            self.free_bytes = None;
            self.total_bytes = None;
        } else {
            let entries = list_directory(&self.path, &opts)?;
            // 這份清單較新，取代進行中的重新整理。
            if !self.is_navigating() {
                self.pending_listing.0 = None;
            }
            self.install_directory(entries, &opts);
        }
        self.error = None;
        Ok(())
    }

    /// 以剛讀到的內容更新目前資料夾，套用已算好的資料夾大小並維持游標項目。
    fn install_directory(&mut self, mut entries: Vec<FileEntry>, opts: &ListOptions) {
        if !self.dir_sizes.is_empty() {
            let mut updated = false;
            for entry in &mut entries {
                if entry.is_dir()
                    && !entry.is_parent()
                    && let Some(&bytes) = self.dir_sizes.get(&entry.path)
                {
                    entry.size = bytes;
                    updated = true;
                }
            }
            if updated && opts.sort_column == SortColumn::Size {
                sort_entries(&mut entries, opts);
            }
        }
        let previous_name = self.entries.get(self.cursor).map(|e| e.name.clone());
        self.install_entries(entries, previous_name);
        self.update_free_space();
    }

    /// 是否有資料夾正在背景讀取。
    pub fn is_loading(&self) -> bool {
        self.pending_listing.0.is_some()
    }

    /// 是否正在背景讀取要切換過去的資料夾。
    pub fn is_navigating(&self) -> bool {
        self.pending_listing
            .0
            .as_ref()
            .is_some_and(|p| matches!(p.action, ListingAction::Navigate { .. }))
    }

    /// 同 [`Tab::reload`]，但一般資料夾在背景讀取。
    /// 回傳 `false` 表示仍在讀取，稍後由 [`Tab::finish_listing`] 套用。
    pub fn reload_in_background(&mut self, ctx: &ListingContext) -> io::Result<bool> {
        if self.search_feed.is_some() || self.remote.is_some() || self.archive.is_some() {
            return self.reload(ctx.show_hidden, ctx.dirs_first).map(|()| true);
        }
        if let Some(pending) = &mut self.pending_listing.0 {
            pending.again = true;
            return Ok(false);
        }
        self.start_listing(self.path.clone(), ListingAction::Reload, None, ctx);
        self.wait_grace(ctx)
    }

    /// 同 [`Tab::navigate`]，但在背景讀取；回傳值同 [`Tab::reload_in_background`]。
    /// `history` 為上一頁／下一頁的目標索引（見 [`Tab::history_folder`]）。
    pub fn navigate_in_background(
        &mut self,
        target: &Path,
        history: Option<usize>,
        ctx: &ListingContext,
    ) -> io::Result<bool> {
        let path = self.resolve_folder(target)?;
        let action = ListingAction::Navigate { history };
        // 重複開啟同一個資料夾（例如連點）時沿用進行中的讀取。
        if let Some(pending) = &self.pending_listing.0
            && pending.path == path
            && pending.action == action
        {
            return Ok(false);
        }
        self.start_listing(path, action, None, ctx);
        self.wait_grace(ctx)
    }

    fn start_listing(
        &mut self,
        path: PathBuf,
        action: ListingAction,
        focus: Option<String>,
        ctx: &ListingContext,
    ) {
        let options = self.options(ctx.show_hidden, ctx.dirs_first);
        let (tx, rx) = mpsc::channel();
        let (dir, opts, wake) = (path.clone(), options.clone(), ctx.wake.clone());
        std::thread::spawn(move || {
            // 分頁已關閉或改去別處時接收端已不在，結果直接丟棄。
            if tx.send(list_directory(&dir, &opts)).is_ok() {
                wake();
            }
        });
        self.pending_listing.0 = Some(PendingListing {
            rx,
            path,
            options,
            action,
            again: false,
            focus,
        });
    }

    fn wait_grace(&mut self, ctx: &ListingContext) -> io::Result<bool> {
        // 不等待時一律留給背景輪詢，結果不受讀取快慢影響。
        if ctx.grace.is_zero() {
            return Ok(false);
        }
        match self.finish_listing(ctx.grace, ctx) {
            Some(done) => done.result.map(|()| true),
            None => Ok(false),
        }
    }

    /// 最多等待 `wait`；讀取完成就套用到分頁。仍在讀取（或需要重讀）時回傳 `None`。
    pub fn finish_listing(&mut self, wait: Duration, ctx: &ListingContext) -> Option<ListingDone> {
        let result = match self.pending_listing.0.as_ref()?.rx.recv_timeout(wait) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => return None,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(io::Error::other("folder listing stopped"))
            }
        };
        let pending = self.pending_listing.0.take()?;
        let navigated = pending.action != ListingAction::Reload;
        let entries = match result {
            Ok(entries) => entries,
            Err(err) => {
                return Some(ListingDone {
                    navigated,
                    result: Err(err),
                });
            }
        };
        let options = self.options(ctx.show_hidden, ctx.dirs_first);
        if options != pending.options {
            // 讀取途中改了排序、篩選或隱藏檔設定。
            self.start_listing(pending.path, pending.action, pending.focus, ctx);
            return None;
        }
        match pending.action {
            ListingAction::Reload => {
                self.install_directory(entries, &options);
                self.error = None;
            }
            ListingAction::Navigate { history } => {
                self.apply_location(
                    HistoryLocation::Fs(pending.path.clone()),
                    pending.path,
                    None,
                    None,
                    entries,
                    ctx.show_hidden,
                    ctx.dirs_first,
                    history.is_none(),
                );
                if let Some(index) = history {
                    self.hist_index = index;
                }
            }
        }
        let focus = pending.focus.filter(|name| !self.set_cursor_by_name(name));
        if pending.again {
            self.start_listing(self.path.clone(), ListingAction::Reload, focus, ctx);
        }
        Some(ListingDone {
            navigated,
            result: Ok(()),
        })
    }

    fn set_cursor_by_name(&mut self, name: &str) -> bool {
        let pos = self.entries.iter().position(|e| e.name == name);
        if let Some(pos) = pos {
            self.set_cursor(pos);
        }
        pos.is_some()
    }

    /// 將游標移到指定名稱的項目；資料夾仍在讀取時，讀完後才移動。
    pub fn focus_name(&mut self, name: &str) {
        match &mut self.pending_listing.0 {
            Some(pending) => pending.focus = Some(name.to_string()),
            None => {
                self.set_cursor_by_name(name);
            }
        }
    }

    /// 「上一層」會到達的本機資料夾；壓縮檔內部、搜尋結果與遠端清單回傳 `None`。
    pub fn parent_folder(&self) -> Option<PathBuf> {
        if self.search_feed.is_some() || self.remote.is_some() {
            return None;
        }
        let from = match &self.archive {
            Some(arch) if !arch.inner_dir.is_empty() => return None,
            Some(arch) => &arch.zip_path,
            None => &self.path,
        };
        from.parent().map(Path::to_path_buf)
    }

    /// 上一頁／下一頁若是本機資料夾，回傳其歷史索引與路徑。
    pub fn history_folder(&self, forward: bool) -> Option<(usize, PathBuf)> {
        let index = if forward {
            self.hist_index + 1
        } else {
            self.hist_index.checked_sub(1)?
        };
        match self.history.get(index)? {
            HistoryLocation::Fs(path) => Some((index, path.clone())),
            _ => None,
        }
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
        if self.selected.is_empty() {
            return;
        }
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
        let normalized = self.resolve_folder(target)?;
        let opts = self.options(show_hidden, dirs_first);
        let entries = list_directory(&normalized, &opts)?;
        self.apply_location(
            HistoryLocation::Fs(normalized.clone()),
            normalized,
            None,
            None,
            entries,
            show_hidden,
            dirs_first,
            push_history,
        );
        Ok(())
    }

    /// 將目標轉為正規化的絕對路徑，並確認它是資料夾。
    fn resolve_folder(&self, target: &Path) -> io::Result<PathBuf> {
        let resolved = if target.is_absolute() {
            target.to_path_buf()
        } else {
            self.path.join(target)
        };
        let normalized = normalize_dir(&resolved).map_err(|_| {
            io::Error::new(
                io::ErrorKind::NotFound,
                tr!("Folder not found: {}", resolved.display()),
            )
        })?;
        let meta = std::fs::metadata(&normalized)?;
        if !meta.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr!(
                    "Not a folder: {}",
                    strip_extended_prefix(&normalized.to_string_lossy())
                ),
            ));
        }
        Ok(normalized)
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
        let opts = self.options(show_hidden, dirs_first);
        post_process_archive_entries(&mut entries, &opts);
        let parent = canonical
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(fallback_dir);
        let zip_mtime = std::fs::metadata(&canonical)
            .and_then(|m| m.modified())
            .ok();
        let location = ArchiveLocation {
            zip_path: canonical,
            inner_dir: inner,
            zip_mtime,
        };
        self.apply_location(
            HistoryLocation::Archive(location.clone()),
            parent,
            Some(location),
            None,
            entries,
            show_hidden,
            dirs_first,
            push_history,
        );
        Ok(())
    }

    /// 依目前的隱藏檔設定、篩選器與排序選項整理遠端項目，並於非根目錄補齊 `..`。
    fn build_remote_display_entries(
        remote_dir: &str,
        raw_entries: &[FileEntry],
        opts: &ListOptions,
    ) -> Vec<FileEntry> {
        let filter = opts.filter.trim();
        let filter_all = filter.is_empty() || filter == "*" || filter == "*.*";
        let mut entries: Vec<FileEntry> = raw_entries
            .iter()
            .filter(|e| opts.show_hidden || !e.is_hidden())
            .filter(|e| e.is_dir_like() || filter_all || matches_filter(filter, &e.name))
            .cloned()
            .collect();
        sort_entries(&mut entries, opts);
        if let Some(parent) = parent_remote_path(remote_dir) {
            entries.insert(
                0,
                FileEntry {
                    name: "..".to_string(),
                    path: PathBuf::from(parent),
                    kind: EntryKind::Parent,
                    size: 0,
                    modified: None,
                    attributes: FILE_ATTRIBUTE_DIRECTORY,
                    extension: String::new(),
                },
            );
        }
        entries
    }

    /// 進入或更新遠端目錄清單（由背景遠端載入完成後呼叫，不進行任何同步網路 I/O）。
    pub fn set_remote_listing(
        &mut self,
        mut location: RemoteLocation,
        raw_entries: Vec<FileEntry>,
        show_hidden: bool,
        dirs_first: bool,
        push_history: bool,
    ) {
        location.remote_dir = normalize_remote_path(&location.remote_dir);
        let same_location = self.remote.as_ref() == Some(&location);
        let opts = self.options(show_hidden, dirs_first);
        let entries = Self::build_remote_display_entries(&location.remote_dir, &raw_entries, &opts);
        self.remote_raw_entries = raw_entries;

        if same_location && !push_history {
            let previous_name = self.entries.get(self.cursor).map(|e| e.name.clone());
            self.remote = Some(location);
            self.archive = None;
            self.search_feed = None;
            self.install_entries(entries, previous_name);
            self.free_bytes = None;
            self.total_bytes = None;
            self.error = None;
            return;
        }

        let current_local = self.path.clone();
        self.apply_location(
            HistoryLocation::Remote(location.clone()),
            current_local,
            None,
            Some(location),
            entries,
            show_hidden,
            dirs_first,
            push_history,
        );
    }

    /// 離開遠端模式並切回此分頁原本的本機目錄。
    pub fn leave_remote(&mut self, show_hidden: bool, dirs_first: bool) -> io::Result<()> {
        if self.remote.is_none() {
            return Ok(());
        }
        self.remote = None;
        self.remote_raw_entries.clear();
        self.reset_position();
        let target = self.path.clone();
        self.navigate_internal(&target, show_hidden, dirs_first, false)
    }

    /// 若上一筆瀏覽歷史指向遠端目錄，回傳該遠端位置（供 `App` 走非同步遠端載入）。
    pub fn peek_back_remote(&self) -> Option<RemoteLocation> {
        if !self.can_go_back() {
            return None;
        }
        match self.history.get(self.hist_index - 1) {
            Some(HistoryLocation::Remote(loc)) => Some(loc.clone()),
            _ => None,
        }
    }

    /// 若下一筆瀏覽歷史指向遠端目錄，回傳該遠端位置（供 `App` 走非同步遠端載入）。
    pub fn peek_forward_remote(&self) -> Option<RemoteLocation> {
        if !self.can_go_forward() {
            return None;
        }
        match self.history.get(self.hist_index + 1) {
            Some(HistoryLocation::Remote(loc)) => Some(loc.clone()),
            _ => None,
        }
    }

    /// 在非同步遠端歷史跳轉完成後推進或回退歷史游標。
    pub fn commit_history_step(&mut self, forward: bool) {
        if forward && self.can_go_forward() {
            self.hist_index += 1;
        } else if !forward && self.can_go_back() {
            self.hist_index -= 1;
        }
    }

    /// 目的地是目前位置的上一層時，回傳剛離開的項目在上一層清單中的名稱。
    fn left_child_name(
        &self,
        new_path: &Path,
        new_archive: &Option<ArchiveLocation>,
        new_remote: &Option<RemoteLocation>,
    ) -> Option<String> {
        let file_name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned());
        match (&self.remote, new_remote) {
            (Some(old), Some(new)) => {
                return (old.session_id == new.session_id
                    && parent_remote_path(&old.remote_dir).as_ref() == Some(&new.remote_dir))
                .then(|| remote_file_name(&old.remote_dir).to_string());
            }
            (None, None) => {}
            _ => return None,
        }
        match (&self.archive, new_archive) {
            (Some(old), Some(new)) => (old.zip_path == new.zip_path
                && !old.inner_dir.is_empty()
                && parent_inner_dir(&old.inner_dir) == new.inner_dir)
                .then(|| remote_file_name(&old.inner_dir).to_string()),
            (Some(old), None) if self.path == new_path => file_name(&old.zip_path),
            (None, None) if self.path.parent() == Some(new_path) => file_name(&self.path),
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_location(
        &mut self,
        history_location: HistoryLocation,
        new_path: PathBuf,
        new_archive: Option<ArchiveLocation>,
        new_remote: Option<RemoteLocation>,
        new_entries: Vec<FileEntry>,
        show_hidden: bool,
        dirs_first: bool,
        push_history: bool,
    ) {
        let _ = (show_hidden, dirs_first);
        self.pending_listing.0 = None;
        self.save_current_memory();
        self.comparison = None;
        self.search_feed = None;
        let new_key = Self::location_key_for(&new_archive, &new_remote, &new_path);
        // 留在原位置，或回到上一層（含離開壓縮檔）時才還原游標與捲動位置；
        // 其他導覽（例如進入子目錄）一律從清單頂端開始。
        let same_location = new_key == self.location_key();
        let left_pos = self
            .left_child_name(&new_path, &new_archive, &new_remote)
            .and_then(|name| new_entries.iter().position(|e| e.name == name));
        let (mut cursor, selected, mut saved_scroll) =
            Self::memory_for(&self.dir_memory, &new_key, &new_entries);
        if let Some(pos) = left_pos {
            // 先前游標不在剛離開的項目上時，記憶的捲動位置不適用，改為捲到該項目。
            if pos != cursor {
                cursor = pos;
                saved_scroll = None;
            }
        } else if !same_location {
            cursor = 0;
            saved_scroll = Some(0.0);
        }
        self.path = new_path;
        self.archive = new_archive;
        self.remote = new_remote;
        if self.remote.is_none() {
            self.remote_raw_entries.clear();
        }
        self.entries = new_entries;
        self.cursor = cursor.min(self.entries.len().saturating_sub(1));
        self.selection_anchor = None;
        self.selected = selected;
        self.selected_bytes_cache.set(None);
        self.scroll_offset_y = saved_scroll.unwrap_or(0.0);
        self.pending_scroll_offset_y = Some(self.scroll_offset_y);
        // 回到上一層時，剛離開的項目一定要可見（例如沒有舊位置，或視窗已縮小）。
        self.scroll_to_cursor = left_pos.is_some();
        self.error = None;
        if self.archive.is_some() || self.remote.is_some() {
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
        if self.search_feed.is_some() {
            return self.clear_search_feed(show_hidden, dirs_first);
        }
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
            return self.navigate_internal(&zip_parent, show_hidden, dirs_first, true);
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
            HistoryLocation::Remote(_) => Err(io::Error::new(
                io::ErrorKind::NotConnected,
                tr!("Remote history entry requires an active remote session."),
            )),
        }
    }

    pub fn cursor_entry(&self) -> Option<&FileEntry> {
        self.entries.get(self.cursor)
    }

    pub fn set_cursor(&mut self, index: usize) {
        if self.entries.is_empty() {
            self.cursor = 0;
            self.selection_anchor = None;
            return;
        }
        let new_cursor = index.min(self.entries.len() - 1);
        self.selection_anchor = Some(new_cursor);
        if new_cursor != self.cursor {
            self.cursor = new_cursor;
            self.scroll_to_cursor = true;
            self.pending_scroll_offset_y = None;
        }
    }

    /// 滑鼠點擊列時移動游標：被點的列必定可見，不捲動清單，以免列從滑鼠下方移開。
    pub fn set_cursor_from_click(&mut self, index: usize) {
        let clamped = index.min(self.entries.len().saturating_sub(1));
        self.cursor = clamped;
        self.selection_anchor = (!self.entries.is_empty()).then_some(clamped);
    }

    pub fn move_cursor(&mut self, delta: isize) {
        let len = self.entries.len();
        if len == 0 {
            self.selection_anchor = None;
            return;
        }
        let current = self.cursor as isize;
        let next = (current + delta).clamp(0, len as isize - 1) as usize;
        self.selection_anchor = Some(next);
        if next != self.cursor {
            self.cursor = next;
            self.scroll_to_cursor = true;
            self.pending_scroll_offset_y = None;
        }
    }

    /// 連續區間選取（`Shift+Click` 或 `Shift+方向鍵`）：從錨點選取至 `target`（含兩端，自動略過 `..`）。
    ///
    /// - `additive == false`：取代既有選取（往回縮減時可取消先前區間尾端）。
    /// - `additive == true`（`Ctrl+Shift+Click`）：保留既有選取並加入新區間。
    pub fn select_range_to(&mut self, target: usize, additive: bool, from_click: bool) {
        let len = self.entries.len();
        if len == 0 {
            self.cursor = 0;
            self.selection_anchor = None;
            return;
        }
        let target = target.min(len - 1);
        let anchor = self.selection_anchor.unwrap_or(self.cursor).min(len - 1);
        self.selection_anchor = Some(anchor);
        self.selected_bytes_cache.set(None);
        if !additive {
            self.selected.clear();
        }
        let (lo, hi) = if anchor <= target {
            (anchor, target)
        } else {
            (target, anchor)
        };
        for entry in &self.entries[lo..=hi] {
            if entry.is_selectable() {
                self.selected.insert(entry.path.clone());
            }
        }
        if target != self.cursor {
            self.cursor = target;
            if !from_click {
                self.scroll_to_cursor = true;
                self.pending_scroll_offset_y = None;
            }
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
        self.selection_anchor = Some(index);
        self.selected_bytes_cache.set(None);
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

    /// 套用背景計算好的資料夾大小，並於目前依大小排序時即時重排（維持游標項目）。
    pub fn apply_dir_size(
        &mut self,
        dir_path: &Path,
        bytes: u64,
        show_hidden: bool,
        dirs_first: bool,
    ) -> bool {
        self.dir_sizes.insert(dir_path.to_path_buf(), bytes);
        self.selected_bytes_cache.set(None);
        let mut matched = false;
        for entry in &mut self.entries {
            if entry.is_dir() && !entry.is_parent() && entry.path == dir_path {
                entry.size = bytes;
                matched = true;
            }
        }
        if matched && self.sort_column == SortColumn::Size {
            self.resort(show_hidden, dirs_first);
        }
        matched
    }

    /// 依目前排序設定重排現有清單，不重新讀取來源；維持游標項目。
    fn resort(&mut self, show_hidden: bool, dirs_first: bool) {
        let previous_name = self.entries.get(self.cursor).map(|e| e.name.clone());
        let opts = self.options(show_hidden, dirs_first);
        sort_entries(&mut self.entries, &opts);
        if let Some(name) = previous_name
            && let Some(pos) = self.entries.iter().position(|e| e.name == name)
        {
            self.cursor = pos;
        }
    }

    /// 清除目前面板已快取的資料夾大小（明確重新整理 F2 時呼叫）。
    pub fn clear_dir_sizes(&mut self) {
        self.dir_sizes.clear();
        self.selected_bytes_cache.set(None);
    }

    pub fn selected_bytes(&self) -> u64 {
        if let Some(bytes) = self.selected_bytes_cache.get() {
            debug_assert_eq!(bytes, self.compute_selected_bytes(), "選取大小快取未清除");
            return bytes;
        }
        let bytes = self.compute_selected_bytes();
        self.selected_bytes_cache.set(Some(bytes));
        bytes
    }

    fn compute_selected_bytes(&self) -> u64 {
        self.entries
            .iter()
            .filter(|e| self.selected.contains(&e.path))
            .map(|e| {
                if e.is_dir() {
                    self.dir_sizes.get(&e.path).copied().unwrap_or(0)
                } else {
                    e.size
                }
            })
            .sum()
    }

    pub fn select_all(&mut self) {
        self.selected_bytes_cache.set(None);
        for entry in &self.entries {
            if entry.is_selectable() {
                self.selected.insert(entry.path.clone());
            }
        }
    }

    pub fn deselect_all(&mut self) {
        self.selected_bytes_cache.set(None);
        self.selected.clear();
    }

    /// 以檔名清單取代目前選取（不分大小寫；只選取非資料夾項目）。
    /// 名單中不存在於目前面板項目的檔名會被忽略（例如被 filter 隱藏）。
    /// 回傳實際被選取的項目數；`names` 為空時等同清除選取。
    pub fn select_files_by_names(&mut self, names: &[String]) -> usize {
        self.selected_bytes_cache.set(None);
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

    /// 將名單中的資料夾加入目前選取（不分大小寫），回傳加入的項目數。
    pub fn add_dirs_to_selection(&mut self, names: &[String]) -> usize {
        self.selected_bytes_cache.set(None);
        let wanted: HashSet<String> = names.iter().map(|name| name.to_lowercase()).collect();
        let before = self.selected.len();
        for entry in &self.entries {
            if entry.is_selectable()
                && entry.is_dir_like()
                && wanted.contains(&entry.name.to_lowercase())
            {
                self.selected.insert(entry.path.clone());
            }
        }
        self.selected.len() - before
    }

    pub fn invert_selection(&mut self) {
        self.selected_bytes_cache.set(None);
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

    /// 選取項目的名稱，供「儲存選取」使用。
    pub fn selected_names(&self) -> HashSet<String> {
        self.entries
            .iter()
            .filter(|e| self.selected.contains(&e.path))
            .map(|e| e.name.clone())
            .collect()
    }

    /// 只選取名稱在 `names` 內的項目，回傳選取的數量。
    pub fn select_names(&mut self, names: &HashSet<String>) -> usize {
        self.selected_bytes_cache.set(None);
        self.selected = self
            .entries
            .iter()
            .filter(|e| e.is_selectable() && names.contains(&e.name))
            .map(|e| e.path.clone())
            .collect();
        self.selected.len()
    }

    pub fn select_by_mask(&mut self, mask: &str, select: bool) {
        self.selected_bytes_cache.set(None);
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
        self.selected_bytes_cache.set(None);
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

    /// 檢視與編輯的對象：只勾選一項時是該項，否則是游標所在項目；
    /// 勾選多項而游標不在檔案上時，改用第一個勾選的檔案。
    pub fn view_target(&self) -> Option<&FileEntry> {
        let mut marked = self
            .entries
            .iter()
            .filter(|e| e.is_selectable() && self.selected.contains(&e.path));
        let cursor = self.cursor_entry();
        match (marked.next(), marked.next()) {
            (None, _) => cursor,
            (Some(only), None) => Some(only),
            (Some(first), Some(second)) => cursor
                .filter(|e| !e.is_dir_like())
                .or_else(|| {
                    [first, second]
                        .into_iter()
                        .chain(marked)
                        .find(|e| !e.is_dir_like())
                })
                .or(cursor),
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

    /// Toggle sorting by `column` and reorder the current listing.
    pub fn sort_by(&mut self, column: SortColumn, show_hidden: bool, dirs_first: bool) {
        if self.sort_column == column {
            self.sort_order = match self.sort_order {
                SortOrder::Ascending => SortOrder::Descending,
                SortOrder::Descending => SortOrder::Ascending,
            };
        } else {
            self.sort_column = column;
            self.sort_order = column.default_order();
        }
        self.resort(show_hidden, dirs_first);
    }

    pub fn set_filter(&mut self, mask: String, show_hidden: bool, dirs_first: bool) {
        self.filter = mask.trim().to_string();
        let _ = self.reload_with(show_hidden, dirs_first, false);
    }
}

fn parent_inner_dir(inner: &str) -> String {
    let trimmed = inner.trim_end_matches('/');
    match trimmed.rfind('/') {
        Some(pos) => format!("{}/", &trimmed[..pos]),
        None => String::new(),
    }
}

const MAX_CLOSED_TABS: usize = 20;

/// A panel holds one or more tabs (folder tabs as in Total Commander).
#[derive(Clone, Debug)]
pub struct Panel {
    pub tabs: Vec<Tab>,
    pub active: usize,
    /// 最近關閉的分頁堆疊（供「還原剛關閉的分頁」使用）。
    closed_tabs: Vec<Tab>,
}

impl Panel {
    pub fn new(tab: Tab) -> Panel {
        Panel {
            tabs: vec![tab],
            active: 0,
            closed_tabs: Vec::new(),
        }
    }

    pub fn from_tabs(tabs: Vec<Tab>, active: usize) -> Panel {
        let clamped = active.min(tabs.len().saturating_sub(1));
        Panel {
            tabs,
            active: clamped,
            closed_tabs: Vec::new(),
        }
    }

    pub fn active_tab(&self) -> &Tab {
        &self.tabs[self.active.min(self.tabs.len().saturating_sub(1))]
    }

    pub fn active_tab_mut(&mut self) -> &mut Tab {
        let idx = self.active.min(self.tabs.len().saturating_sub(1));
        &mut self.tabs[idx]
    }

    pub fn set_active(&mut self, index: usize) {
        if index < self.tabs.len() && index != self.active {
            self.active = index;
            self.active_tab_mut().restore_scroll_offset();
        }
    }

    pub fn new_tab(&mut self, tab: Tab, activate: bool) {
        self.tabs.push(tab);
        if activate {
            self.active = self.tabs.len() - 1;
            self.active_tab_mut().restore_scroll_offset();
        }
    }

    fn push_closed_tab(&mut self, mut tab: Tab) {
        tab.locked = false;
        self.closed_tabs.push(tab);
        if self.closed_tabs.len() > MAX_CLOSED_TABS {
            let drain = self.closed_tabs.len() - MAX_CLOSED_TABS;
            self.closed_tabs.drain(0..drain);
        }
    }

    /// 是否有已關閉的分頁可還原。
    pub fn can_reopen_closed_tab(&self) -> bool {
        !self.closed_tabs.is_empty()
    }

    /// 還原最後關閉的分頁並切換至該分頁。
    pub fn reopen_closed_tab(&mut self, show_hidden: bool, dirs_first: bool) -> bool {
        let Some(mut tab) = self.closed_tabs.pop() else {
            return false;
        };
        if !tab.is_remote() {
            let _ = tab.reload(show_hidden, dirs_first);
        }
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
        self.active_tab_mut().restore_scroll_offset();
        true
    }

    /// 關閉指定分頁並記入已關閉堆疊；僅剩一個分頁或分頁已鎖定時回傳 `false`。
    pub fn close_tab(&mut self, index: usize) -> bool {
        if self.tabs.get(index).is_some_and(|t| t.locked) {
            return false;
        }
        if let Some(tab) = self.take_tab(index) {
            self.push_closed_tab(tab);
            true
        } else {
            false
        }
    }

    /// 移出指定分頁並回傳；僅剩一個分頁時不動作。
    pub fn take_tab(&mut self, index: usize) -> Option<Tab> {
        if self.tabs.len() <= 1 || index >= self.tabs.len() {
            return None;
        }
        let tab = self.tabs.remove(index);
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len() - 1;
        } else if index < self.active {
            self.active -= 1;
        }
        self.active_tab_mut().restore_scroll_offset();
        Some(tab)
    }

    /// 在 `at`（超出範圍時放到最後）插入分頁並切換過去。
    pub fn insert_tab(&mut self, at: usize, tab: Tab) {
        let at = at.min(self.tabs.len());
        self.tabs.insert(at, tab);
        self.active = at;
        self.active_tab_mut().restore_scroll_offset();
    }

    /// 把分頁 `from` 移到插入位置 `to`（以移動前的索引計，0..=len），並切換過去。
    pub fn move_tab(&mut self, from: usize, to: usize) {
        if from >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(from);
        let to = if to > from { to - 1 } else { to };
        self.insert_tab(to, tab);
    }

    pub fn next_tab(&mut self) {
        if self.tabs.len() > 1 {
            self.active = (self.active + 1) % self.tabs.len();
            self.active_tab_mut().restore_scroll_offset();
        }
    }

    pub fn prev_tab(&mut self) {
        if self.tabs.len() > 1 {
            self.active = (self.active + self.tabs.len() - 1) % self.tabs.len();
            self.active_tab_mut().restore_scroll_offset();
        }
    }

    /// 複製指定分頁並插入於右側，同時切換至新分頁（新分頁預設未鎖定）。
    pub fn duplicate_tab(&mut self, index: usize) {
        let Some(mut source) = self.tabs.get(index).cloned() else {
            return;
        };
        source.locked = false;
        let insert_at = index + 1;
        self.tabs.insert(insert_at, source);
        self.active = insert_at;
        self.active_tab_mut().restore_scroll_offset();
    }

    /// 關閉指定分頁以外的所有未鎖定分頁。
    pub fn close_other_tabs(&mut self, keep_index: usize) {
        if self.tabs.len() <= 1 || keep_index >= self.tabs.len() {
            return;
        }
        let old_tabs = std::mem::take(&mut self.tabs);
        let mut kept = Vec::with_capacity(old_tabs.len());
        let mut new_active = 0usize;
        for (i, tab) in old_tabs.into_iter().enumerate() {
            if i == keep_index {
                new_active = kept.len();
                kept.push(tab);
            } else if tab.locked {
                kept.push(tab);
            } else {
                self.push_closed_tab(tab);
            }
        }
        self.tabs = kept;
        self.active = new_active.min(self.tabs.len().saturating_sub(1));
        self.active_tab_mut().restore_scroll_offset();
    }

    /// 關閉指定分頁右側的所有未鎖定分頁。
    pub fn close_tabs_to_right(&mut self, index: usize) {
        if index + 1 >= self.tabs.len() {
            return;
        }
        let right = self.tabs.split_off(index + 1);
        for tab in right {
            if tab.locked {
                self.tabs.push(tab);
            } else {
                self.push_closed_tab(tab);
            }
        }
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len() - 1;
        }
        self.active_tab_mut().restore_scroll_offset();
    }
}

pub fn normalize_dir(path: &Path) -> io::Result<PathBuf> {
    normalize_path(path)
}

pub fn normalize_file(path: &Path) -> io::Result<PathBuf> {
    normalize_path(path)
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
        normalize_dir(&dir).unwrap()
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

    /// 每次改變前都先讀一次，讓快取有值；改變後要得到新的總和。
    #[test]
    fn selected_bytes_follows_every_change() {
        let root = temp_dir("sel_bytes");
        let dir = root.join("dir");
        fs::create_dir(&dir).unwrap();
        fs::write(root.join("a.txt"), [0; 1]).unwrap();
        fs::write(root.join("b.txt"), [0; 10]).unwrap();
        fs::write(root.join("c.rs"), [0; 100]).unwrap();
        let mut tab = Tab::new(
            &root,
            SortColumn::Name,
            SortOrder::Ascending,
            String::new(),
            true,
            true,
        );
        // 順序：..、dir、a.txt、b.txt、c.rs
        assert_eq!(tab.selected_bytes(), 0);
        tab.select_all();
        assert_eq!(tab.selected_bytes(), 111);
        let dir_path = tab.entries[1].path.clone();
        tab.apply_dir_size(&dir_path, 1000, true, true);
        assert_eq!(tab.selected_bytes(), 1111);
        tab.clear_dir_sizes();
        assert_eq!(tab.selected_bytes(), 111);
        tab.toggle_select(2);
        assert_eq!(tab.selected_bytes(), 110);
        tab.invert_selection();
        assert_eq!(tab.selected_bytes(), 1);
        tab.select_by_mask("*.rs", true);
        assert_eq!(tab.selected_bytes(), 101);
        tab.set_cursor(2);
        tab.select_same_extension(true);
        assert_eq!(tab.selected_bytes(), 111);
        tab.select_files_by_names(&["b.txt".to_string()]);
        assert_eq!(tab.selected_bytes(), 10);
        tab.select_range_to(3, false, false);
        assert_eq!(tab.selected_bytes(), 11);

        // 重新整理：檔案變大、選取的檔案消失。
        fs::write(root.join("a.txt"), [0; 5]).unwrap();
        fs::remove_file(root.join("b.txt")).unwrap();
        tab.reload(true, true).unwrap();
        assert_eq!(tab.selected_bytes(), 5);

        // 切換目錄後清空，返回時還原選取。
        tab.navigate(&dir, true, true).unwrap();
        assert_eq!(tab.selected_bytes(), 0);
        tab.go_up(true, true).unwrap();
        assert_eq!(tab.selected_bytes(), 5);

        tab.deselect_all();
        assert_eq!(tab.selected_bytes(), 0);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn remembers_selection_and_puts_cursor_on_left_folder() {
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
        assert_eq!(tab.cursor_entry().unwrap().name, "sub");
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
        assert_eq!(tab.sort_order, SortOrder::Descending);
        let files: Vec<&str> = tab
            .entries
            .iter()
            .filter(|e| !e.is_dir())
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(files, vec!["large.txt", "small.txt", "data.rs"]);

        tab.sort_by(SortColumn::Size, true, true);
        assert_eq!(tab.sort_order, SortOrder::Ascending);
        let files_asc: Vec<&str> = tab
            .entries
            .iter()
            .filter(|e| !e.is_dir())
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(files_asc, vec!["data.rs", "small.txt", "large.txt"]);

        // 排序只重排現有清單：游標留在同一個檔案，也不重新讀取磁碟。
        tab.set_cursor(tab.entries.len() - 1);
        tab.toggle_select(tab.cursor);
        File::create(root.join("new.txt")).unwrap();
        tab.sort_by(SortColumn::Name, true, true);
        let names: Vec<&str> = tab.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["..", "data.rs", "large.txt", "small.txt"]);
        assert_eq!(tab.cursor_entry().unwrap().name, "large.txt");
        assert_eq!(tab.selected_bytes(), 100);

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
        create_zip(&zip_path, std::slice::from_ref(&src), true).unwrap();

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
        // selection (cursor starts at the top), then forward goes to archive root again.
        tab.go_up(true, true).unwrap();
        assert_eq!(tab.archive.as_ref().unwrap().inner_dir, "");
        tab.go_back(true, true).unwrap();
        assert!(tab.is_archive());
        assert_eq!(tab.archive.as_ref().unwrap().inner_dir, "folder/");
        assert_eq!(tab.cursor, 0);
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
        create_zip(&zip_path, std::slice::from_ref(&src), false).unwrap();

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

    #[test]
    fn directory_change_starts_at_top_and_tabs_keep_scroll() {
        let root = temp_dir("scroll_mem");
        let dir_a = root.join("a");
        let dir_b = root.join("b");
        fs::create_dir_all(&dir_a).unwrap();
        fs::create_dir_all(&dir_b).unwrap();
        fs::write(dir_a.join("file1.txt"), b"1").unwrap();
        fs::write(dir_b.join("file2.txt"), b"2").unwrap();

        let mut tab = Tab::new(
            &dir_a,
            SortColumn::Name,
            SortOrder::Ascending,
            String::new(),
            true,
            true,
        );
        // 模擬使用者在目錄 A 向下捲動到 240 px。
        tab.scroll_offset_y = 240.0;
        tab.navigate(&dir_b, true, true).unwrap();
        assert_eq!(tab.scroll_offset_y, 0.0);
        assert_eq!(tab.pending_scroll_offset_y, Some(0.0));

        // 回到目錄 A 不還原先前位置，從頂端開始。
        tab.cursor = 1;
        tab.scroll_offset_y = 80.0;
        tab.go_back(true, true).unwrap();
        assert_eq!(tab.cursor, 0);
        assert_eq!(tab.pending_scroll_offset_y, Some(0.0));

        // 首次回到上一層：游標停在剛離開的資料夾並捲到可見。
        tab.go_up(true, true).unwrap();
        assert_eq!(tab.cursor_entry().unwrap().name, "a");
        assert!(tab.scroll_to_cursor);
        assert_eq!(tab.pending_scroll_offset_y, Some(0.0));

        // 由上一層進入再返回：還原進入前的精確捲動位置。
        tab.scroll_offset_y = 120.0;
        tab.navigate(&dir_a, true, true).unwrap();
        tab.go_up(true, true).unwrap();
        assert_eq!(tab.cursor_entry().unwrap().name, "a");
        assert_eq!(tab.pending_scroll_offset_y, Some(120.0));

        // 再次進入子目錄仍從頂端開始。
        tab.navigate(&dir_a, true, true).unwrap();
        assert_eq!(tab.cursor, 0);
        assert_eq!(tab.pending_scroll_offset_y, Some(0.0));

        // 重新導覽到同一目錄時留在原位。
        tab.cursor = 1;
        tab.scroll_offset_y = 240.0;
        tab.navigate(&dir_a, true, true).unwrap();
        assert_eq!(tab.cursor, 1);
        assert_eq!(tab.pending_scroll_offset_y, Some(240.0));

        // 切換分頁也應保留各自捲動偏移量。
        let mut tab2 = Tab::new(
            &dir_b,
            SortColumn::Name,
            SortOrder::Ascending,
            String::new(),
            true,
            true,
        );
        tab2.scroll_offset_y = 95.5;
        let mut panel = Panel::new(tab);
        panel.new_tab(tab2, true);
        assert_eq!(panel.active_tab().pending_scroll_offset_y, Some(95.5));
        panel.set_active(0);
        assert_eq!(panel.active_tab().pending_scroll_offset_y, Some(240.0));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn going_up_in_and_out_of_archive_keeps_position() {
        let root = temp_dir("scroll_zip");
        let src = root.join("src");
        fs::create_dir_all(src.join("inner")).unwrap();
        fs::write(src.join("inner").join("f.txt"), b"f").unwrap();
        fs::write(root.join("a.txt"), b"a").unwrap();
        let zip = root.join("m.zip");
        create_zip(&zip, &[src], true).unwrap();

        let mut tab = Tab::new(
            &root,
            SortColumn::Name,
            SortOrder::Ascending,
            String::new(),
            true,
            true,
        );
        let zip_pos = tab.entries.iter().position(|e| e.name == "m.zip").unwrap();
        for deep in [false, true] {
            tab.cursor = zip_pos;
            tab.scroll_offset_y = 240.0;
            tab.open_archive(&zip, "", true, true).unwrap();
            assert_eq!(tab.pending_scroll_offset_y, Some(0.0));
            if deep {
                tab.cursor = tab.entries.iter().position(|e| e.name == "src").unwrap();
                tab.scroll_offset_y = 50.0;
                tab.open_archive(&zip, "src", true, true).unwrap();
                assert_eq!(tab.pending_scroll_offset_y, Some(0.0));
                tab.go_up(true, true).unwrap();
                assert_eq!(tab.cursor_entry().unwrap().name, "src");
                assert_eq!(tab.pending_scroll_offset_y, Some(50.0));
            }
            tab.go_up(true, true).unwrap();
            assert_eq!(tab.cursor, zip_pos);
            assert_eq!(tab.pending_scroll_offset_y, Some(240.0));
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn going_up_in_remote_puts_cursor_on_left_folder() {
        let root = temp_dir("remote_up");
        let mut tab = Tab::new(
            &root,
            SortColumn::Name,
            SortOrder::Ascending,
            String::new(),
            true,
            true,
        );
        let location = |dir: &str| RemoteLocation {
            session_id: 1,
            protocol: RemoteProtocol::Sftp,
            profile_name: "p".to_string(),
            endpoint: "sftp://h".to_string(),
            remote_dir: dir.to_string(),
        };
        let folder = |path: &str| FileEntry {
            name: remote_file_name(path).to_string(),
            path: PathBuf::from(path),
            kind: EntryKind::Directory,
            size: 0,
            modified: None,
            attributes: FILE_ATTRIBUTE_DIRECTORY,
            extension: String::new(),
        };
        let listing = vec![folder("/srv/a"), folder("/srv/b")];
        tab.set_remote_listing(location("/srv/b"), vec![], true, true, true);
        tab.set_remote_listing(location("/srv"), listing, true, true, true);
        assert_eq!(tab.cursor_entry().unwrap().name, "b");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn duplicate_close_other_and_close_right_tabs() {
        let root = temp_dir("tab_ops");
        let dir_a = root.join("a");
        let dir_b = root.join("b");
        let dir_c = root.join("c");
        fs::create_dir(&dir_a).unwrap();
        fs::create_dir(&dir_b).unwrap();
        fs::create_dir(&dir_c).unwrap();

        let make = |p: &Path| {
            Tab::new(
                p,
                SortColumn::Name,
                SortOrder::Ascending,
                String::new(),
                true,
                true,
            )
        };

        let mut panel = Panel::new(make(&dir_a));
        panel.duplicate_tab(0);
        assert_eq!(panel.tabs.len(), 2);
        assert_eq!(panel.active, 1);
        assert_eq!(panel.tabs[1].path, dir_a);

        panel.new_tab(make(&dir_b), true);
        panel.new_tab(make(&dir_c), true);
        assert_eq!(panel.tabs.len(), 4);

        // 關閉第 1 個分頁右側（移除 dir_b 與 dir_c）。
        panel.close_tabs_to_right(1);
        assert_eq!(panel.tabs.len(), 2);
        assert_eq!(panel.active, 1);

        // 再加一個分頁並保留 index 2，關閉其他分頁。
        panel.new_tab(make(&dir_c), false);
        panel.close_other_tabs(2);
        assert_eq!(panel.tabs.len(), 1);
        assert_eq!(panel.active, 0);
        assert_eq!(panel.tabs[0].path, dir_c);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn move_take_and_insert_tabs() {
        let root = temp_dir("tab_move");
        let dirs: Vec<PathBuf> = ["a", "b", "c"].iter().map(|n| root.join(n)).collect();
        for d in &dirs {
            fs::create_dir(d).unwrap();
        }
        let make = |p: &Path| {
            Tab::new(
                p,
                SortColumn::Name,
                SortOrder::Ascending,
                String::new(),
                true,
                true,
            )
        };
        let order =
            |panel: &Panel| -> Vec<PathBuf> { panel.tabs.iter().map(|t| t.path.clone()).collect() };

        let mut panel = Panel::new(make(&dirs[0]));
        panel.new_tab(make(&dirs[1]), false);
        panel.new_tab(make(&dirs[2]), false);

        // a 拖到 c 之後：b c a，並切換到被移動的分頁。
        panel.move_tab(0, 3);
        assert_eq!(
            order(&panel),
            vec![dirs[1].clone(), dirs[2].clone(), dirs[0].clone()]
        );
        assert_eq!(panel.active, 2);

        // a 拖回最前面：a b c。
        panel.move_tab(2, 0);
        assert_eq!(order(&panel), dirs);
        assert_eq!(panel.active, 0);

        // 放回原位不改變順序。
        panel.move_tab(1, 2);
        assert_eq!(order(&panel), dirs);
        assert_eq!(panel.active, 1);

        let taken = panel.take_tab(1).unwrap();
        assert_eq!(taken.path, dirs[1]);
        panel.insert_tab(99, taken);
        assert_eq!(
            order(&panel),
            vec![dirs[0].clone(), dirs[2].clone(), dirs[1].clone()]
        );
        assert_eq!(panel.active, 2);

        // 只剩一個分頁時不能移出。
        let mut single = Panel::new(make(&dirs[0]));
        assert!(single.take_tab(0).is_none());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn shift_range_selection_expands_shrinks_and_supports_additive() {
        let root = temp_dir("shift_range");
        for name in ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"] {
            File::create(root.join(name)).unwrap();
        }
        let mut tab = Tab::new(
            &root,
            SortColumn::Name,
            SortOrder::Ascending,
            String::new(),
            true,
            true,
        );
        let idx = |t: &Tab, name: &str| t.entries.iter().position(|e| e.name == name).unwrap();
        let selected_names = |t: &Tab| -> Vec<String> {
            t.entries
                .iter()
                .filter(|e| t.selected.contains(&e.path))
                .map(|e| e.name.clone())
                .collect()
        };

        let ia = idx(&tab, "a.txt");
        let ib = idx(&tab, "b.txt");
        let ic = idx(&tab, "c.txt");
        let id = idx(&tab, "d.txt");
        let ie = idx(&tab, "e.txt");

        // 設定游標於 b.txt 並向下區間選取至 d.txt。
        tab.set_cursor(ib);
        tab.select_range_to(id, false, false);
        assert_eq!(tab.cursor, id);
        assert_eq!(selected_names(&tab), vec!["b.txt", "c.txt", "d.txt"]);

        // 往回縮減至 c.txt，應移除 d.txt。
        tab.select_range_to(ic, false, false);
        assert_eq!(tab.cursor, ic);
        assert_eq!(selected_names(&tab), vec!["b.txt", "c.txt"]);

        // 跨過錨點向上選至 `..`（索引 0），應略過 `..` 僅選 a.txt 與 b.txt。
        tab.select_range_to(0, false, false);
        assert_eq!(selected_names(&tab), vec!["a.txt", "b.txt"]);

        // Ctrl+Shift 累加選取：先單獨切換 e.txt（錨點移到 e），再累加選 d..e 不會清除既有選取。
        tab.set_cursor(ia);
        tab.select_range_to(ib, false, false);
        tab.toggle_select(id);
        tab.select_range_to(ie, true, true);
        assert_eq!(
            selected_names(&tab),
            vec!["a.txt", "b.txt", "d.txt", "e.txt"]
        );

        let _ = fs::remove_dir_all(&root);
    }
}
