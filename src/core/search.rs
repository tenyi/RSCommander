//! Recursive file search used by Find Files (Alt+F7): name mask and optional
//! text content search with progress and cancellation.

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use regex::{Regex, RegexBuilder};

use super::entry::{
    FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN,
    FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_SYSTEM,
};
use super::listing::entry_attributes;
use super::platform::{local_datetime_to_system_time, path_key};
use super::wildcard::matches_mask;

/// 內容搜尋每次讀取的區塊大小（串流處理，不把整個檔案讀進記憶體）。
const CONTENT_CHUNK_BYTES: usize = 1024 * 1024;

/// 檔案大小篩選單位（二進位 1024 進位，與 Total Commander 慣例一致）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SizeUnit {
    Bytes,
    #[default]
    Kilobytes,
    Megabytes,
    Gigabytes,
}

impl SizeUnit {
    /// 全部單位順序，供 UI 下拉選單使用。
    pub const ALL: [SizeUnit; 4] = [
        SizeUnit::Bytes,
        SizeUnit::Kilobytes,
        SizeUnit::Megabytes,
        SizeUnit::Gigabytes,
    ];

    /// 對應的位元組乘數。
    pub fn multiplier(self) -> u64 {
        match self {
            SizeUnit::Bytes => 1,
            SizeUnit::Kilobytes => 1024,
            SizeUnit::Megabytes => 1024 * 1024,
            SizeUnit::Gigabytes => 1024 * 1024 * 1024,
        }
    }

    /// 單位短名稱（ASCII，供 UI 顯示）。
    pub fn label(self) -> &'static str {
        match self {
            SizeUnit::Bytes => "B",
            SizeUnit::Kilobytes => "KB",
            SizeUnit::Megabytes => "MB",
            SizeUnit::Gigabytes => "GB",
        }
    }

    /// 將使用者輸入的數值換算為位元組，溢位時回傳 `None`。
    pub fn to_bytes(self, value: u64) -> Option<u64> {
        value.checked_mul(self.multiplier())
    }
}

/// 「不早於（最近 N 單位）」時間長度單位。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AgeUnit {
    Minutes,
    Hours,
    #[default]
    Days,
    Weeks,
    Months,
    Years,
}

impl AgeUnit {
    /// 全部時間單位順序，供 UI 下拉選單使用。
    pub const ALL: [AgeUnit; 6] = [
        AgeUnit::Minutes,
        AgeUnit::Hours,
        AgeUnit::Days,
        AgeUnit::Weeks,
        AgeUnit::Months,
        AgeUnit::Years,
    ];

    /// 單位對應的秒數（月以 30 天、年以 365 天計）。
    pub fn seconds_per_unit(self) -> u64 {
        match self {
            AgeUnit::Minutes => 60,
            AgeUnit::Hours => 3600,
            AgeUnit::Days => 86_400,
            AgeUnit::Weeks => 7 * 86_400,
            AgeUnit::Months => 30 * 86_400,
            AgeUnit::Years => 365 * 86_400,
        }
    }

    /// 換算為 `Duration`，溢位時回傳 `None`。
    pub fn to_duration(self, value: u64) -> Option<Duration> {
        value
            .checked_mul(self.seconds_per_unit())
            .map(Duration::from_secs)
    }

    /// 單位顯示名稱（依目前語言翻譯）。
    pub fn label(self) -> &'static str {
        match self {
            AgeUnit::Minutes => tr!("Minute(s)"),
            AgeUnit::Hours => tr!("Hour(s)"),
            AgeUnit::Days => tr!("Day(s)"),
            AgeUnit::Weeks => tr!("Week(s)"),
            AgeUnit::Months => tr!("Month(s)"),
            AgeUnit::Years => tr!("Year(s)"),
        }
    }
}

/// 單一檔案屬性的三態篩選條件。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AttrState {
    /// 不限制此屬性。
    #[default]
    Any,
    /// 項目必須具備此屬性。
    Required,
    /// 項目不得具備此屬性。
    Excluded,
}

impl AttrState {
    /// 依序循環切換：`Any -> Required -> Excluded -> Any`。
    pub fn cycle(self) -> Self {
        match self {
            AttrState::Any => AttrState::Required,
            AttrState::Required => AttrState::Excluded,
            AttrState::Excluded => AttrState::Any,
        }
    }

    /// 檢查項目的布林屬性是否符合條件。
    pub fn matches(self, present: bool) -> bool {
        match self {
            AttrState::Any => true,
            AttrState::Required => present,
            AttrState::Excluded => !present,
        }
    }

    /// 狀態簡稱（依目前語言翻譯）。
    pub fn label(self) -> &'static str {
        match self {
            AttrState::Any => tr!("Any"),
            AttrState::Required => tr!("Yes"),
            AttrState::Excluded => tr!("No"),
        }
    }
}

/// 檔案屬性進階篩選集合。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AttrFilter {
    /// 目錄屬性（`FILE_ATTRIBUTE_DIRECTORY`）。
    pub directory: AttrState,
    /// 隱藏屬性（`FILE_ATTRIBUTE_HIDDEN`；Unix 為點開頭檔名或 macOS `UF_HIDDEN`）。
    pub hidden: AttrState,
    /// 唯讀屬性（`FILE_ATTRIBUTE_READONLY`）。
    pub readonly: AttrState,
    /// 封存屬性（`FILE_ATTRIBUTE_ARCHIVE`，Windows 有效）。
    pub archive: AttrState,
    /// 系統屬性（`FILE_ATTRIBUTE_SYSTEM`，Windows 有效）。
    pub system: AttrState,
}

impl AttrFilter {
    /// 任一屬性條件不為 `Any` 時回傳 `true`。
    pub fn is_active(&self) -> bool {
        self.directory != AttrState::Any
            || self.hidden != AttrState::Any
            || self.readonly != AttrState::Any
            || self.archive != AttrState::Any
            || self.system != AttrState::Any
    }

    /// 檢查計算後的 `FILE_ATTRIBUTE_*` 位元遮罩是否符合全部條件。
    pub fn matches(&self, attrs: u32) -> bool {
        self.directory
            .matches(attrs & FILE_ATTRIBUTE_DIRECTORY != 0)
            && self.hidden.matches(attrs & FILE_ATTRIBUTE_HIDDEN != 0)
            && self.readonly.matches(attrs & FILE_ATTRIBUTE_READONLY != 0)
            && self.archive.matches(attrs & FILE_ATTRIBUTE_ARCHIVE != 0)
            && self.system.matches(attrs & FILE_ATTRIBUTE_SYSTEM != 0)
    }
}

/// 判斷西元年份是否為閏年。
fn is_leap_year(year: u16) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

/// 回傳指定年月的最大天數。
fn days_in_month(year: u16, month: u16) -> u16 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// 解析 `YYYY-MM-DD` 日期字串並驗證年、月、日合法性。
pub fn parse_date_ymd(text: &str) -> Result<(u16, u16, u16), String> {
    let trimmed = text.trim();
    let mut parts = trimmed.split('-');
    let (Some(y_str), Some(m_str), Some(d_str), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(tr!("Invalid date '{}' (use YYYY-MM-DD).", trimmed));
    };
    if y_str.len() != 4
        || m_str.is_empty()
        || m_str.len() > 2
        || d_str.is_empty()
        || d_str.len() > 2
    {
        return Err(tr!("Invalid date '{}' (use YYYY-MM-DD).", trimmed));
    }
    let year: u16 = y_str
        .parse()
        .map_err(|_| tr!("Invalid date '{}' (use YYYY-MM-DD).", trimmed))?;
    let month: u16 = m_str
        .parse()
        .map_err(|_| tr!("Invalid date '{}' (use YYYY-MM-DD).", trimmed))?;
    let day: u16 = d_str
        .parse()
        .map_err(|_| tr!("Invalid date '{}' (use YYYY-MM-DD).", trimmed))?;
    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) {
        return Err(tr!("Invalid date '{}' (use YYYY-MM-DD).", trimmed));
    }
    let max_day = days_in_month(year, month);
    if day < 1 || day > max_day {
        return Err(tr!("Invalid date '{}' (use YYYY-MM-DD).", trimmed));
    }
    Ok((year, month, day))
}

/// 將選填的起始與結束日期字串（`YYYY-MM-DD`）轉換為本地時區的 `[after, before]` `SystemTime` 邊界。
pub fn parse_date_range(
    from_text: &str,
    to_text: &str,
) -> Result<(Option<SystemTime>, Option<SystemTime>), String> {
    let from = if from_text.trim().is_empty() {
        None
    } else {
        let (y, m, d) = parse_date_ymd(from_text)?;
        let time = local_datetime_to_system_time(y, m, d, 0, 0, 0)
            .ok_or_else(|| tr!("Date '{}' is out of supported range.", from_text.trim()))?;
        Some(time)
    };
    let to = if to_text.trim().is_empty() {
        None
    } else {
        let (y, m, d) = parse_date_ymd(to_text)?;
        let time = local_datetime_to_system_time(y, m, d, 23, 59, 59)
            .map(|t| t + Duration::from_nanos(999_999_999))
            .ok_or_else(|| tr!("Date '{}' is out of supported range.", to_text.trim()))?;
        Some(time)
    };
    if let (Some(a), Some(b)) = (from, to)
        && a > b
    {
        return Err(tr!("Start date must not be after end date.").to_string());
    }
    Ok((from, to))
}

#[derive(Clone, Debug)]
pub struct SearchQuery {
    pub root: PathBuf,
    /// `;` separated file masks (empty / `*.*` matches all).
    pub mask: String,
    /// When non-empty, only files whose content contains this text match.
    pub contains: String,
    /// `mask` 是比對完整檔名的正則表達式，而不是萬用字元遮罩。
    pub mask_regex: bool,
    /// `contains` 是逐行比對的正則表達式。
    pub contains_regex: bool,
    pub case_sensitive: bool,
    pub include_subdirs: bool,
    pub max_results: usize,
    /// 檔案最小大小（含邊界，單位 byte）；設定時不將資料夾列入結果。
    pub min_size: Option<u64>,
    /// 檔案最大大小（含邊界，單位 byte）；設定時不將資料夾列入結果。
    pub max_size: Option<u64>,
    /// 修改時間下限（含邊界，`>= modified_after`）。
    pub modified_after: Option<SystemTime>,
    /// 修改時間上限（含邊界，`<= modified_before`）。
    pub modified_before: Option<SystemTime>,
    /// 檔案屬性三態篩選條件。
    pub attributes: AttrFilter,
}

impl Default for SearchQuery {
    fn default() -> Self {
        Self {
            root: PathBuf::new(),
            mask: "*.*".to_string(),
            contains: String::new(),
            mask_regex: false,
            contains_regex: false,
            case_sensitive: false,
            include_subdirs: true,
            max_results: 5000,
            min_size: None,
            max_size: None,
            modified_after: None,
            modified_before: None,
            attributes: AttrFilter::default(),
        }
    }
}

impl SearchQuery {
    /// 是否啟用了檔案大小篩選。
    fn has_size_filter(&self) -> bool {
        self.min_size.is_some() || self.max_size.is_some()
    }

    /// 檢查檔案大小是否符合上下限條件。
    fn matches_size(&self, size: u64) -> bool {
        if let Some(min) = self.min_size
            && size < min
        {
            return false;
        }
        if let Some(max) = self.max_size
            && size > max
        {
            return false;
        }
        true
    }

    /// 檢查修改時間是否符合區間條件（有設日期條件但讀不到修改時間時不符）。
    fn matches_modified(&self, modified: Option<SystemTime>) -> bool {
        if self.modified_after.is_none() && self.modified_before.is_none() {
            return true;
        }
        let Some(mtime) = modified else {
            return false;
        };
        if let Some(after) = self.modified_after
            && mtime < after
        {
            return false;
        }
        if let Some(before) = self.modified_before
            && mtime > before
        {
            return false;
        }
        true
    }
}

#[derive(Clone, Debug)]
pub struct SearchMatch {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    /// 1-based line number when the match came from a content search.
    pub line_number: Option<u64>,
    /// Preview of the matching line (content search only).
    pub line_preview: Option<String>,
    /// 重複檔群組編號（從 1 起算）；一般搜尋為 `None`。
    pub group: Option<usize>,
}

#[derive(Clone, Debug, Default)]
pub struct SearchProgress {
    pub dirs_scanned: u64,
    pub files_scanned: u64,
    pub matches: u64,
    pub current_dir: String,
    /// 尋找重複檔時已比對與總共要比對的位元組數；一般搜尋為 0。
    pub compared: u64,
    pub compare_total: u64,
}

#[derive(Clone, Debug, Default)]
pub struct SearchResult {
    pub matches: Vec<SearchMatch>,
    pub cancelled: bool,
    pub truncated: bool,
    pub dirs_scanned: u64,
    pub files_scanned: u64,
    /// 尋找重複檔時讀不到內容的檔案數。
    pub unreadable: u64,
}

/// 正則內容搜尋的單行長度上限；更長的行（多半是二進位檔）分段比對。
const REGEX_LINE_BYTES: u64 = 1024 * 1024;

/// 編譯搜尋用的正則表達式；錯誤訊息可直接顯示給使用者。
pub fn compile_regex(pattern: &str, case_sensitive: bool) -> Result<Regex, String> {
    RegexBuilder::new(pattern)
        .case_insensitive(!case_sensitive)
        .build()
        .map_err(|err| tr!("Invalid regular expression: {}", err))
}

/// 遮罩是否代表所有檔案（切換成正則時，預設遮罩仍應可用）。
pub fn is_match_all_mask(mask: &str) -> bool {
    matches!(mask.trim(), "" | "*" | "*.*")
}

/// 檔名比對方式。
enum NameMatcher<'a> {
    Mask(&'a str),
    Regex(Regex),
}

impl NameMatcher<'_> {
    fn matches(&self, name: &str) -> bool {
        match self {
            Self::Mask(mask) => matches_mask(mask, name),
            Self::Regex(regex) => regex.is_match(name),
        }
    }
}

/// 內容比對方式。
enum ContentMatcher<'a> {
    Text(&'a str),
    Regex(Regex),
}

/// 整理一行內容供結果清單預覽。
fn line_preview(line: &str) -> String {
    let line = line.trim();
    let mut preview: String = line.chars().take(200).collect();
    if preview.len() < line.len() {
        preview.push_str("...");
    }
    preview
}

fn search_content_regex(
    path: &Path,
    regex: &Regex,
    cancel: &AtomicBool,
) -> io::Result<Option<(u64, String)>> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut line = Vec::new();
    let mut number = 1u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        line.clear();
        if (&mut reader)
            .take(REGEX_LINE_BYTES)
            .read_until(b'\n', &mut line)?
            == 0
        {
            return Ok(None);
        }
        let ended = line.last() == Some(&b'\n');
        let text = String::from_utf8_lossy(&line);
        // 去掉換行，`$` 才會對應到行尾。
        let text = text.trim_end_matches(['\r', '\n']);
        if regex.is_match(text) {
            return Ok(Some((number, line_preview(text))));
        }
        number += u64::from(ended);
    }
}

fn search_content(
    path: &Path,
    needle: &str,
    case_sensitive: bool,
    cancel: &AtomicBool,
) -> io::Result<Option<(u64, String)>> {
    if needle.is_empty() {
        return Ok(None);
    }
    let needle_cmp = if case_sensitive {
        needle.to_string()
    } else {
        needle.to_lowercase()
    };
    // 區塊之間保留足夠的重疊位元組，跨區塊的符合也找得到。
    let overlap = needle.len() * 4 + 4;
    let mut file = File::open(path)?;
    let mut window: Vec<u8> = Vec::new();
    // 視窗開頭之前（已丟棄的位元組）出現的換行數。
    let mut lines_before = 0u64;
    let mut chunk = vec![0u8; CONTENT_CHUNK_BYTES];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let read = file.read(&mut chunk)?;
        if read == 0 {
            return Ok(None);
        }
        window.extend_from_slice(&chunk[..read]);
        let text = String::from_utf8_lossy(&window);
        let haystack = if case_sensitive {
            text.to_string()
        } else {
            text.to_lowercase()
        };
        if let Some(pos) = haystack.find(&needle_cmp) {
            // ASCII 換行不受小寫轉換影響。
            let line_in_window = haystack[..pos].bytes().filter(|b| *b == b'\n').count();
            let line_text = text
                .lines()
                .nth(line_in_window)
                .or_else(|| haystack.lines().nth(line_in_window))
                .unwrap_or("");
            let preview = line_preview(line_text);
            return Ok(Some((lines_before + line_in_window as u64 + 1, preview)));
        }
        if window.len() > overlap {
            let drop = window.len() - overlap;
            lines_before += window[..drop].iter().filter(|b| **b == b'\n').count() as u64;
            window.drain(..drop);
        }
    }
}

/// Search `query.root` recursively. Individual unreadable files/folders are
/// skipped; a missing/unreadable root is an error.
pub fn search_files(
    query: &SearchQuery,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&SearchProgress),
) -> io::Result<SearchResult> {
    let root_meta = fs::metadata(&query.root).map_err(|_| {
        io::Error::new(
            io::ErrorKind::NotFound,
            tr!("Search root not found: {}", query.root.display()),
        )
    })?;
    if !root_meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr!("The search root is not a folder."),
        ));
    }
    let mut result = SearchResult::default();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut stats = SearchProgress::default();
    let content_needle = query.contains.trim().to_string();
    let invalid = |err| io::Error::new(io::ErrorKind::InvalidInput, err);
    let names = if query.mask_regex && !is_match_all_mask(&query.mask) {
        let regex = compile_regex(&query.mask, query.case_sensitive).map_err(invalid)?;
        NameMatcher::Regex(regex)
    } else {
        NameMatcher::Mask(&query.mask)
    };
    let content = if query.contains_regex && !query.contains.is_empty() {
        // 正則內的前後空白有意義，不修剪。
        let regex = compile_regex(&query.contains, query.case_sensitive).map_err(invalid)?;
        Some(ContentMatcher::Regex(regex))
    } else {
        (!content_needle.is_empty()).then_some(ContentMatcher::Text(&content_needle))
    };
    let max_results = if query.max_results == 0 {
        5000
    } else {
        query.max_results
    };

    #[allow(clippy::too_many_arguments)]
    fn walk(
        dir: &Path,
        query: &SearchQuery,
        names: &NameMatcher,
        content: Option<&ContentMatcher>,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(&SearchProgress),
        result: &mut SearchResult,
        seen: &mut std::collections::HashSet<String>,
        stats: &mut SearchProgress,
        max_results: usize,
    ) {
        if cancel.load(Ordering::Relaxed) || result.truncated {
            return;
        }
        stats.dirs_scanned += 1;
        stats.current_dir = dir.to_string_lossy().into_owned();
        progress(stats);
        let reader = match fs::read_dir(dir) {
            Ok(reader) => reader,
            Err(_) => return,
        };
        let mut entries: Vec<fs::DirEntry> = reader.flatten().collect();
        entries.sort_by_key(|entry| entry.file_name().to_string_lossy().to_lowercase());
        for entry in entries {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            if result.matches.len() >= max_results {
                result.truncated = true;
                return;
            }
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                // 設定了內容搜尋或檔案大小條件時，目錄不列入結果（仍會依 include_subdirs 繼續遞迴）。
                if content.is_none()
                    && !query.has_size_filter()
                    && names.matches(&name)
                    && !name.is_empty()
                {
                    let meta = entry.metadata().ok();
                    let modified = meta.as_ref().and_then(|m| m.modified().ok());
                    let attrs = entry_attributes(&name, &path, true, false, meta.as_ref());
                    if query.matches_modified(modified) && query.attributes.matches(attrs) {
                        let key = path_key(&path);
                        if seen.insert(key) {
                            result.matches.push(SearchMatch {
                                path: path.clone(),
                                name: name.clone(),
                                is_dir: true,
                                size: 0,
                                modified,
                                line_number: None,
                                line_preview: None,
                                group: None,
                            });
                            stats.matches = result.matches.len() as u64;
                            progress(stats);
                        }
                    }
                }
                if query.include_subdirs {
                    walk(
                        &path,
                        query,
                        names,
                        content,
                        cancel,
                        progress,
                        result,
                        seen,
                        stats,
                        max_results,
                    );
                    if result.truncated {
                        return;
                    }
                }
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            stats.files_scanned += 1;
            if stats.files_scanned.is_multiple_of(32) {
                progress(stats);
            }
            if !names.matches(&name) {
                continue;
            }
            let meta = entry.metadata().ok();
            let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            let modified = meta.as_ref().and_then(|m| m.modified().ok());
            // 讀不到大小時，只有在任何大小都符合條件下才保留（不把未知當成 0）。
            let size_ok = match &meta {
                Some(m) => query.matches_size(m.len()),
                None => query.matches_size(0) && query.matches_size(u64::MAX),
            };
            if !size_ok || !query.matches_modified(modified) {
                continue;
            }
            if query.attributes.is_active() {
                let attrs = entry_attributes(&name, &path, false, false, meta.as_ref());
                if !query.attributes.matches(attrs) {
                    continue;
                }
            }
            if let Some(content) = content {
                let found = match content {
                    ContentMatcher::Text(needle) => {
                        search_content(&path, needle, query.case_sensitive, cancel)
                    }
                    ContentMatcher::Regex(regex) => search_content_regex(&path, regex, cancel),
                };
                match found {
                    Ok(Some((line_number, line_preview))) => {
                        let key = path_key(&path);
                        if seen.insert(key) {
                            result.matches.push(SearchMatch {
                                path: path.clone(),
                                name: name.clone(),
                                is_dir: false,
                                size,
                                modified,
                                line_number: Some(line_number),
                                line_preview: Some(line_preview),
                                group: None,
                            });
                            stats.matches = result.matches.len() as u64;
                            progress(stats);
                        }
                    }
                    Ok(None) => {}
                    Err(_) => continue,
                }
            } else {
                let key = path_key(&path);
                if seen.insert(key) {
                    result.matches.push(SearchMatch {
                        path: path.clone(),
                        name: name.clone(),
                        is_dir: false,
                        size,
                        modified,
                        line_number: None,
                        line_preview: None,
                        group: None,
                    });
                    stats.matches = result.matches.len() as u64;
                    progress(stats);
                }
            }
        }
    }

    walk(
        &query.root,
        query,
        &names,
        content.as_ref(),
        cancel,
        progress,
        &mut result,
        &mut seen,
        &mut stats,
        max_results,
    );
    result.cancelled = cancel.load(Ordering::Relaxed);
    result.dirs_scanned = stats.dirs_scanned;
    result.files_scanned = stats.files_scanned;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rscommander_search_{}_{}_{}",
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
    fn content_search_streams_across_chunks() {
        let dir = temp_dir("chunks");
        let path = dir.join("big.txt");
        let mut data = "line\n".repeat(3);
        data.push_str(&"x".repeat(CONTENT_CHUNK_BYTES - data.len() - 3));
        data.push_str("NeEDle here\n");
        fs::write(&path, &data).unwrap();
        let cancel = AtomicBool::new(false);
        let (line, preview) = search_content(&path, "needle", false, &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(line, 4);
        assert!(preview.ends_with("NeEDle here"));
        assert!(
            search_content(&path, "absent", false, &cancel)
                .unwrap()
                .is_none()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    fn names(result: &SearchResult) -> Vec<String> {
        let mut names: Vec<String> = result.matches.iter().map(|m| m.name.clone()).collect();
        names.sort();
        names
    }

    #[test]
    fn finds_files_by_mask_recursively() {
        let root = temp_dir("mask");
        fs::create_dir_all(root.join("sub").join("deep")).unwrap();
        fs::write(root.join("a.txt"), b"a").unwrap();
        fs::write(root.join("b.rs"), b"b").unwrap();
        fs::write(root.join("c.txt"), b"c").unwrap();
        fs::write(root.join("sub").join("d.txt"), b"d").unwrap();
        fs::write(root.join("sub").join("deep").join("e.txt"), b"e").unwrap();

        let query = SearchQuery {
            root: root.clone(),
            mask: "*.txt".to_string(),
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        let mut noop = |_p: &SearchProgress| {};
        let result = search_files(&query, &cancel, &mut noop).unwrap();
        assert_eq!(names(&result), vec!["a.txt", "c.txt", "d.txt", "e.txt"]);
        assert!(result.dirs_scanned >= 3);
        assert!(!result.cancelled);
        assert!(!result.truncated);

        let shallow = SearchQuery {
            include_subdirs: false,
            ..query
        };
        let result = search_files(&shallow, &cancel, &mut noop).unwrap();
        assert_eq!(names(&result), vec!["a.txt", "c.txt"]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn searches_content_case_and_line_numbers() {
        let root = temp_dir("content");
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::write(
            root.join("docs").join("note.txt"),
            b"first line\nHello Needle world\nthird line\n",
        )
        .unwrap();
        fs::write(root.join("docs").join("other.txt"), b"nothing here\n").unwrap();
        fs::write(root.join("docs").join("code.rs"), b"let needle = 1;\n").unwrap();

        let query = SearchQuery {
            root: root.clone(),
            mask: "*.txt".to_string(),
            contains: "needle".to_string(),
            case_sensitive: false,
            include_subdirs: true,
            max_results: 100,
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        let mut noop = |_p: &SearchProgress| {};
        let result = search_files(&query, &cancel, &mut noop).unwrap();
        assert_eq!(result.matches.len(), 1);
        let m = &result.matches[0];
        assert_eq!(m.name, "note.txt");
        assert_eq!(m.line_number, Some(2));
        assert!(m.line_preview.as_deref().unwrap().contains("Hello Needle"));

        let case_sensitive = SearchQuery {
            case_sensitive: true,
            ..query.clone()
        };
        let result = search_files(&case_sensitive, &cancel, &mut noop).unwrap();
        assert!(result.matches.is_empty());

        // Directories are not matched during a content search; code.rs is
        // excluded by the mask.
        let all = SearchQuery {
            mask: "*.*".to_string(),
            contains: "needle".to_string(),
            ..Default::default()
        };
        let all = SearchQuery {
            root: root.clone(),
            ..all
        };
        let result = search_files(&all, &cancel, &mut noop).unwrap();
        assert_eq!(names(&result), vec!["code.rs", "note.txt"]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn regex_matches_names_and_content_by_line() {
        let root = temp_dir("regex");
        fs::write(root.join("log1.txt"), "ok\r\nerror 42\r\nerror 7\r\n").unwrap();
        fs::write(root.join("LOG22.txt"), "error x\n").unwrap();
        fs::write(root.join("notes.md"), "ERROR 5").unwrap();
        fs::write(
            root.join("bin.dat"),
            [&[0xFF, 0xFE, 0x00][..], b"error 9"].concat(),
        )
        .unwrap();
        let cancel = AtomicBool::new(false);
        let search = |mask: &str, contains: &str, case_sensitive: bool| {
            let query = SearchQuery {
                root: root.clone(),
                mask: mask.to_string(),
                contains: contains.to_string(),
                mask_regex: true,
                contains_regex: true,
                case_sensitive,
                ..Default::default()
            };
            search_files(&query, &cancel, &mut |_| {})
        };
        assert_eq!(
            names(&search(r"^log\d+\.txt$", "", false).unwrap()),
            ["LOG22.txt", "log1.txt"]
        );
        assert_eq!(names(&search(r"^log\d", "", true).unwrap()), ["log1.txt"]);
        // 預設遮罩 `*.*` 不是合法的正則，仍代表所有檔案。
        let result = search("*.*", r"^error \d+$", false).unwrap();
        assert_eq!(names(&result), ["log1.txt", "notes.md"]);
        assert_eq!(result.matches[0].line_number, Some(2));
        assert_eq!(result.matches[0].line_preview.as_deref(), Some("error 42"));
        assert_eq!(names(&search("", r"error \d", true).unwrap()).len(), 2);

        for (mask, contains) in [("(", ""), ("", "[a")] {
            let err = search(mask, contains, false).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        }
        let _ = fs::remove_dir_all(&root);
    }

    /// 超過上限的單行分段比對時，行號不可因此增加。
    #[test]
    fn regex_line_numbers_survive_very_long_lines() {
        let root = temp_dir("regex_long");
        let mut data = vec![b'x'; REGEX_LINE_BYTES as usize * 2 + 10];
        data.extend_from_slice(b"\nneedle\n");
        let path = root.join("long.txt");
        fs::write(&path, data).unwrap();
        let regex = compile_regex("^needle$", true).unwrap();
        let found = search_content_regex(&path, &regex, &AtomicBool::new(false)).unwrap();
        assert_eq!(found, Some((2, "needle".to_string())));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reports_progress_cancellation_truncation_and_missing_root() {
        let root = temp_dir("cancel");
        for i in 0..10 {
            fs::write(root.join(format!("f{i}.txt")), b"x").unwrap();
        }
        let query = SearchQuery {
            root: root.clone(),
            mask: "*.txt".to_string(),
            max_results: 3,
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        let mut updates = 0usize;
        let mut sink = |_p: &SearchProgress| updates += 1;
        let result = search_files(&query, &cancel, &mut sink).unwrap();
        assert_eq!(result.matches.len(), 3);
        assert!(result.truncated);
        assert!(updates > 0);

        let cancel = AtomicBool::new(true);
        let mut noop = |_p: &SearchProgress| {};
        let result = search_files(&query, &cancel, &mut noop).unwrap();
        assert!(result.cancelled);
        assert!(result.matches.is_empty());

        let missing = SearchQuery {
            root: root.join("does-not-exist"),
            ..Default::default()
        };
        assert!(search_files(&missing, &AtomicBool::new(false), &mut noop).is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn filters_by_size_range_and_excludes_directories() {
        let root = temp_dir("size");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("tiny.bin"), vec![0u8; 10]).unwrap();
        fs::write(root.join("mid.bin"), vec![0u8; 500]).unwrap();
        fs::write(root.join("sub").join("large.bin"), vec![0u8; 2048]).unwrap();

        let cancel = AtomicBool::new(false);
        let mut noop = |_p: &SearchProgress| {};

        // 區間 [100, 1024] 只應符合 mid.bin，且不應包含資料夾 sub。
        let range_query = SearchQuery {
            root: root.clone(),
            min_size: Some(100),
            max_size: Some(1024),
            ..Default::default()
        };
        let res = search_files(&range_query, &cancel, &mut noop).unwrap();
        assert_eq!(names(&res), vec!["mid.bin"]);

        // 僅下限 >= 1 KB（1024 bytes）應找到子資料夾內的 large.bin。
        let min_only = SearchQuery {
            root: root.clone(),
            min_size: SizeUnit::Kilobytes.to_bytes(1),
            ..Default::default()
        };
        let res = search_files(&min_only, &cancel, &mut noop).unwrap();
        assert_eq!(names(&res), vec!["large.bin"]);

        // 僅上限 <= 50 bytes 應只找到 tiny.bin。
        let max_only = SearchQuery {
            root: root.clone(),
            max_size: Some(50),
            ..Default::default()
        };
        let res = search_files(&max_only, &cancel, &mut noop).unwrap();
        assert_eq!(names(&res), vec!["tiny.bin"]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn filters_by_modified_date_and_parses_date_strings() {
        assert_eq!(parse_date_ymd("2024-02-29").unwrap(), (2024, 2, 29));
        assert!(parse_date_ymd("2023-02-29").is_err());
        assert!(parse_date_ymd("2024-13-01").is_err());
        assert!(parse_date_ymd("24-01-01").is_err());
        assert!(parse_date_range("2025-05-10", "2025-05-01").is_err());

        let root = temp_dir("date");
        let old_path = root.join("old.txt");
        let mid_path = root.join("mid.txt");
        let new_path = root.join("new.txt");
        fs::write(&old_path, b"old").unwrap();
        fs::write(&mid_path, b"mid").unwrap();
        fs::write(&new_path, b"new").unwrap();

        let t_old = local_datetime_to_system_time(2022, 3, 15, 12, 0, 0).unwrap();
        let t_mid = local_datetime_to_system_time(2024, 6, 20, 12, 0, 0).unwrap();
        let t_new = local_datetime_to_system_time(2026, 1, 10, 12, 0, 0).unwrap();
        File::options()
            .write(true)
            .open(&old_path)
            .unwrap()
            .set_modified(t_old)
            .unwrap();
        File::options()
            .write(true)
            .open(&mid_path)
            .unwrap()
            .set_modified(t_mid)
            .unwrap();
        File::options()
            .write(true)
            .open(&new_path)
            .unwrap()
            .set_modified(t_new)
            .unwrap();

        let (after, before) = parse_date_range("2024-01-01", "2024-12-31").unwrap();
        let query = SearchQuery {
            root: root.clone(),
            modified_after: after,
            modified_before: before,
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        let mut noop = |_p: &SearchProgress| {};
        let res = search_files(&query, &cancel, &mut noop).unwrap();
        assert_eq!(names(&res), vec!["mid.txt"]);

        let (after_only, _) = parse_date_range("2025-01-01", "").unwrap();
        let query = SearchQuery {
            root: root.clone(),
            modified_after: after_only,
            ..Default::default()
        };
        let res = search_files(&query, &cancel, &mut noop).unwrap();
        assert_eq!(names(&res), vec!["new.txt"]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn filters_by_attributes() {
        let root = temp_dir("attrs");
        fs::create_dir_all(root.join("folder")).unwrap();
        let normal = root.join("normal.txt");
        let ro_file = root.join("readonly.txt");
        let hidden_file = root.join(".secret.txt");
        fs::write(&normal, b"a").unwrap();
        fs::write(&ro_file, b"b").unwrap();
        fs::write(&hidden_file, b"c").unwrap();

        let mut perms = fs::metadata(&ro_file).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&ro_file, perms).unwrap();

        let cancel = AtomicBool::new(false);
        let mut noop = |_p: &SearchProgress| {};

        // 僅資料夾
        let dirs_only = SearchQuery {
            root: root.clone(),
            attributes: AttrFilter {
                directory: AttrState::Required,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            names(&search_files(&dirs_only, &cancel, &mut noop).unwrap()),
            vec!["folder"]
        );

        // 僅唯讀檔
        let ro_only = SearchQuery {
            root: root.clone(),
            attributes: AttrFilter {
                readonly: AttrState::Required,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            names(&search_files(&ro_only, &cancel, &mut noop).unwrap()),
            vec!["readonly.txt"]
        );

        // 排除資料夾與唯讀檔
        #[cfg_attr(windows, allow(unused_mut))]
        let mut query_no_dir_no_ro = SearchQuery {
            root: root.clone(),
            attributes: AttrFilter {
                directory: AttrState::Excluded,
                readonly: AttrState::Excluded,
                ..Default::default()
            },
            ..Default::default()
        };
        #[cfg(not(windows))]
        {
            // Unix 上點開頭檔為隱藏檔：測試必須隱藏與排除隱藏。
            let hidden_only = SearchQuery {
                root: root.clone(),
                attributes: AttrFilter {
                    hidden: AttrState::Required,
                    ..Default::default()
                },
                ..Default::default()
            };
            assert_eq!(
                names(&search_files(&hidden_only, &cancel, &mut noop).unwrap()),
                vec![".secret.txt"]
            );
            query_no_dir_no_ro.attributes.hidden = AttrState::Excluded;
            assert_eq!(
                names(&search_files(&query_no_dir_no_ro, &cancel, &mut noop).unwrap()),
                vec!["normal.txt"]
            );
        }
        #[cfg(windows)]
        {
            assert_eq!(
                names(&search_files(&query_no_dir_no_ro, &cancel, &mut noop).unwrap()),
                vec![".secret.txt", "normal.txt"]
            );
        }

        // 還原唯讀權限以便清理暫存目錄。
        let mut perms = fs::metadata(&ro_file).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        let _ = fs::set_permissions(&ro_file, perms);
        let _ = fs::remove_dir_all(&root);
    }
}
