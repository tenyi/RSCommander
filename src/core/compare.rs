//! 比對兩個檔案的內容（逐行、行內與二進位差異），以及比對兩個資料夾的檔案清單。
//! 不依賴 UI。

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::time::{Duration, Instant, SystemTime};

use similar::{Algorithm, DiffOp, capture_diff_slices_deadline};

use super::archive::read_archive_entry;
use super::sync::MTIME_TOLERANCE;

/// 封存檔內項目需整個載入記憶體才能比較，超過此大小即拒絕。
const MAX_ARCHIVE_COMPARE_BYTES: u64 = 64 * 1024 * 1024;
const COMPARE_CHUNK: usize = 64 * 1024;
/// 逐行比對的時間上限；超過後改用較粗略但仍正確的結果。
const LINE_DIFF_TIME: Duration = Duration::from_millis(500);
/// 超過這個字元數的行只標出頭尾相同部分以外的範圍。
const MAX_INLINE_CHARS: usize = 2000;
/// 二進位比對每列的位元組數。
pub const HEX_ROW: u64 = 16;
/// 二進位比對最多記錄的差異區塊數。
const MAX_BINARY_BLOCKS: usize = 100_000;

/// Compare by content 的一側來源：磁碟檔案或封存檔內的項目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompareSource {
    File(PathBuf),
    ArchiveEntry { archive: PathBuf, inner: String },
}

/// 比對封存檔內項目時解出的唯讀暫存檔；捨棄時一併刪除。
#[derive(Default)]
pub struct CompareTemp {
    dirs: Vec<PathBuf>,
}

impl CompareTemp {
    /// 取得可直接開啟的檔案路徑；封存檔內的項目會先解到暫存資料夾。
    pub fn local_path(&mut self, source: &CompareSource) -> io::Result<PathBuf> {
        let (archive, inner) = match source {
            CompareSource::File(path) => return Ok(path.clone()),
            CompareSource::ArchiveEntry { archive, inner } => (archive, inner),
        };
        let data = read_archive_entry(archive, inner, Some(MAX_ARCHIVE_COMPARE_BYTES))?;
        if data.truncated {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr!(
                    "The file inside the archive is too large to compare (limit: {} MiB).",
                    MAX_ARCHIVE_COMPARE_BYTES / (1024 * 1024)
                ),
            ));
        }
        let dir = self.new_dir()?;
        let path = dir.join(temp_name(inner));
        std::fs::write(&path, &data.bytes)?;
        // 改了也不會寫回封存檔，所以設成唯讀，避免誤以為已存檔。
        let mut permissions = std::fs::metadata(&path)?.permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&path, permissions)?;
        Ok(path)
    }

    fn new_dir(&mut self) -> io::Result<PathBuf> {
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        let mut number = self.dirs.len();
        loop {
            let name = format!("rscommander-compare-{}-{number}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            match builder.create(&dir) {
                Ok(()) => {
                    self.dirs.push(dir.clone());
                    return Ok(dir);
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => number += 1,
                Err(err) => return Err(err),
            }
        }
    }
}

impl Drop for CompareTemp {
    fn drop(&mut self) {
        for dir in &self.dirs {
            // Windows 不能刪除唯讀檔。
            #[cfg(windows)]
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                if let Ok(meta) = entry.metadata() {
                    let mut permissions = meta.permissions();
                    #[allow(clippy::permissions_set_readonly_false)] // 只在 Windows 編譯
                    permissions.set_readonly(false);
                    let _ = std::fs::set_permissions(entry.path(), permissions);
                }
            }
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// 暫存檔沿用原檔名，外部工具才能依副檔名判斷類型；不能當檔名的字元換成底線。
fn temp_name(inner: &str) -> String {
    let name: String = inner
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .chars()
        .map(|c| {
            if c.is_control() || r#"<>:"|?*"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    if name.trim_matches(['.', ' ']).is_empty() {
        "entry".to_string()
    } else {
        name
    }
}

/// 文字比對選項。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextOptions {
    pub match_case: bool,
    /// 連續空白視為一個，行首與行尾的空白不計。
    pub ignore_spaces: bool,
    /// 對齊時不以重複出現的行（空行、單獨的括號等）當依據；內容不同的行仍算差異。
    pub ignore_frequent: bool,
}

impl Default for TextOptions {
    fn default() -> Self {
        Self {
            match_case: true,
            ignore_spaces: false,
            ignore_frequent: false,
        }
    }
}

/// 一段連續的差異。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub rows: Range<usize>,
    /// 左右兩側的行範圍；空範圍的起點是另一側內容應插入的位置。
    pub lines: [Range<usize>; 2],
}

/// 逐行比對結果；陣列索引 0 為左、1 為右。
#[derive(Clone, Debug, Default)]
pub struct TextDiff {
    /// 每一列對應的行；`None` 表示該側沒有對應的行。
    pub lines: [Vec<Option<usize>>; 2],
    /// 每一行所在的列。
    pub row_of: [Vec<usize>; 2],
    pub equal: Vec<bool>,
    pub blocks: Vec<Block>,
}

impl TextDiff {
    pub fn block_at(&self, row: usize) -> Option<usize> {
        let index = self.blocks.partition_point(|b| b.rows.end <= row);
        (self.blocks.get(index)?.rows.start <= row).then_some(index)
    }

    fn push(&mut self, left: Option<usize>, right: Option<usize>, equal: bool) {
        for (side, line) in [left, right].into_iter().enumerate() {
            if line.is_some() {
                self.row_of[side].push(self.equal.len());
            }
            self.lines[side].push(line);
        }
        self.equal.push(equal);
    }
}

fn line_key(line: &str, options: TextOptions) -> Cow<'_, str> {
    let mut key = Cow::Borrowed(line);
    if options.ignore_spaces {
        key = Cow::Owned(line.split_whitespace().collect::<Vec<_>>().join(" "));
    }
    if !options.match_case {
        key = Cow::Owned(key.to_lowercase());
    }
    key
}

pub fn diff_lines(left: &[String], right: &[String], options: TextOptions) -> TextDiff {
    let keys = |lines: &'_ [String]| -> Vec<String> {
        lines
            .iter()
            .map(|line| line_key(line, options).into_owned())
            .collect()
    };
    let algorithm = if options.ignore_frequent {
        // 優先以少見的行對齊。
        Algorithm::Histogram
    } else {
        Algorithm::Myers
    };
    let deadline = Some(Instant::now() + LINE_DIFF_TIME);
    let ops = if options.match_case && !options.ignore_spaces {
        capture_diff_slices_deadline(algorithm, left, right, deadline)
    } else {
        capture_diff_slices_deadline(algorithm, &keys(left), &keys(right), deadline)
    };
    let mut diff = TextDiff::default();
    for op in ops {
        let (old, new) = (op.old_range(), op.new_range());
        let start = diff.equal.len();
        if matches!(op, DiffOp::Equal { .. }) {
            for (l, r) in old.zip(new) {
                diff.push(Some(l), Some(r), true);
            }
            continue;
        }
        for k in 0..old.len().max(new.len()) {
            diff.push(old.clone().nth(k), new.clone().nth(k), false);
        }
        let end = diff.equal.len();
        match diff.blocks.last_mut() {
            Some(last) if last.rows.end == start => {
                last.rows.end = end;
                last.lines[0].end = old.end;
                last.lines[1].end = new.end;
            }
            _ => diff.blocks.push(Block {
                rows: start..end,
                lines: [old, new],
            }),
        }
    }
    diff
}

/// 一對不同的行中，左右各自不同的位元組範圍。
pub fn diff_chars(left: &str, right: &str, options: TextOptions) -> [Vec<Range<usize>>; 2] {
    let fold = |c: char| {
        if options.match_case {
            c
        } else {
            c.to_lowercase().next().unwrap_or(c)
        }
    };
    let texts = [left, right];
    let chars = texts.map(|text| text.chars().map(fold).collect::<Vec<char>>());
    let [a, b] = &chars;
    let head = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let middle = [head..a.len() - tail, head..b.len() - tail];
    let mut marks: [Vec<Range<usize>>; 2] = Default::default();
    if middle.iter().all(|m| m.len() <= MAX_INLINE_CHARS) {
        let (x, y) = (&a[middle[0].clone()], &b[middle[1].clone()]);
        let ops = capture_diff_slices_deadline(Algorithm::Myers, x, y, None);
        let same: usize = ops
            .iter()
            .filter(|op| matches!(op, DiffOp::Equal { .. }))
            .map(|op| op.old_range().len())
            .sum();
        // 幾乎沒有共同字元時逐字標示只會變成雜訊，整段標示較清楚。
        if same * 3 >= x.len().min(y.len()) {
            for op in ops.iter().filter(|op| !matches!(op, DiffOp::Equal { .. })) {
                for (side, range) in [op.old_range(), op.new_range()].into_iter().enumerate() {
                    if range.is_empty() {
                        continue;
                    }
                    let range = head + range.start..head + range.end;
                    match marks[side].last_mut() {
                        // 只隔一個字元的差異連成一段。
                        Some(last) if range.start <= last.end + 1 => last.end = range.end,
                        _ => marks[side].push(range),
                    }
                }
            }
        }
    }
    if marks.iter().all(Vec::is_empty) {
        for (side, range) in middle.into_iter().enumerate() {
            if !range.is_empty() {
                marks[side].push(range);
            }
        }
    }
    if options.ignore_spaces {
        let trimmed = [0, 1].map(|side: usize| -> Vec<Range<usize>> {
            marks[side]
                .iter()
                .filter_map(|mark| {
                    let solid = |i: &usize| !chars[side][*i].is_whitespace();
                    let start = mark.clone().find(solid)?;
                    Some(start..mark.clone().rfind(solid)? + 1)
                })
                .collect()
        });
        // 差異只在空白的有無（例如 `ab` 與 `a b`）時仍要標出來。
        if trimmed.iter().any(|list| !list.is_empty()) {
            marks = trimmed;
        }
    }
    let mut side = 0;
    marks.map(|list| {
        let offsets: Vec<usize> = texts[side]
            .char_indices()
            .map(|(byte, _)| byte)
            .chain([texts[side].len()])
            .collect();
        side += 1;
        list.into_iter()
            .map(|m| offsets[m.start]..offsets[m.end])
            .collect()
    })
}

/// 二進位比對的進度與結果。
#[derive(Debug, Default)]
pub struct BinaryScan {
    /// 連續不同的列（每列 `HEX_ROW` 個位元組）。
    pub blocks: Vec<Range<u64>>,
    pub scanned: u64,
    pub done: bool,
    /// 差異太多，後面的沒有記錄。
    pub truncated: bool,
    pub error: Option<String>,
}

impl BinaryScan {
    fn add(&mut self, rows: Range<u64>) {
        let full = self.blocks.len() >= MAX_BINARY_BLOCKS;
        match self.blocks.last_mut() {
            Some(last) if rows.start <= last.end => last.end = last.end.max(rows.end),
            _ if full => self.truncated = true,
            _ => self.blocks.push(rows),
        }
    }
}

/// 依位置逐位元組比對，邊掃描邊把結果放進 `scan`；`cancel` 為 `true` 時停止。
pub fn scan_binary(left: &Path, right: &Path, scan: &Mutex<BinaryScan>, cancel: &AtomicBool) {
    let result = (|| -> io::Result<()> {
        let mut files = [File::open(left)?, File::open(right)?];
        let sizes = [files[0].metadata()?.len(), files[1].metadata()?.len()];
        let mut buffers = [vec![0u8; COMPARE_CHUNK], vec![0u8; COMPARE_CHUNK]];
        let mut offset = 0u64;
        while !cancel.load(AtomicOrdering::Relaxed) {
            let mut read = [0; 2];
            for side in 0..2 {
                read[side] = read_chunk(&mut files[side], &mut buffers[side])?;
            }
            let common = read[0].min(read[1]);
            let (a, b) = (&buffers[0][..common], &buffers[1][..common]);
            let mut scan = scan.lock().unwrap();
            if a != b {
                let row = HEX_ROW as usize;
                for (index, (x, y)) in a.chunks(row).zip(b.chunks(row)).enumerate() {
                    if x != y {
                        let at = offset / HEX_ROW + index as u64;
                        scan.add(at..at + 1);
                    }
                }
            }
            offset += common as u64;
            scan.scanned = offset;
            if read[0] != read[1] {
                let end = sizes[0].max(sizes[1]).max(offset + 1);
                scan.add(offset / HEX_ROW..end.div_ceil(HEX_ROW));
            }
            if read[0] != read[1] || common < COMPARE_CHUNK {
                break;
            }
        }
        Ok(())
    })();
    let mut scan = scan.lock().unwrap();
    scan.done = true;
    scan.error = result.err().map(|err| err.to_string());
}

fn read_chunk(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut total = 0usize;
    while total < buf.len() {
        let n = file.read(&mut buf[total..])?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
}

/// 目錄中參與「Compare file lists」的檔案資訊（只用檔名、大小與修改時間）。
#[derive(Clone, Debug)]
struct ListedFile {
    /// 該側實際顯示的檔名（保留原始大小寫）。
    name: String,
    size: u64,
    modified: Option<SystemTime>,
}

/// 「Compare file lists（Shift+F2）」的比較結果。
/// 各清單內的名稱皆為該側原始檔名，依不分大小寫的檔名排序。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileListComparison {
    /// 只在左目錄存在（在左面板選取）。
    pub left_only: Vec<String>,
    /// 只在右目錄存在（在右面板選取）。
    pub right_only: Vec<String>,
    /// 兩邊都有且左邊較新（在左面板選取）。
    pub left_newer: Vec<String>,
    /// 兩邊都有且右邊較新（在右面板選取）。
    pub right_newer: Vec<String>,
    /// 兩邊都有、修改時間相同（容忍範圍內）但大小不同：無法判斷哪邊較新，
    /// 兩邊都選取。名稱以左側檔名儲存，選取時以不分大小寫比對。
    pub size_diff_same_time: Vec<String>,
    /// 兩邊都有且大小與修改時間皆相同（不選取）。
    pub same_files: u64,
    /// 相同檔案的檔名（以左側檔名儲存）；Mark newer, hide same 用來隱藏。
    pub same_names: Vec<String>,
    /// 左面板應選取的資料夾：只在左邊，或子樹內有左邊獨有／較新的檔案（僅遞迴比較）。
    pub left_dirs: Vec<String>,
    /// 右面板應選取的資料夾（僅遞迴比較）。
    pub right_dirs: Vec<String>,
    /// 兩邊都有但內容不同的資料夾，以左側名稱儲存（僅遞迴比較）。
    pub differing_dirs: Vec<String>,
    /// 因無法讀取而保守視為兩邊不同的子資料夾數（僅遞迴比較）。
    pub unreadable_dirs: u64,
}

/// 差異清單中一個項目的差異原因。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DifferenceKind {
    LeftOnly,
    RightOnly,
    LeftNewer,
    RightNewer,
    /// 修改時間相同但大小不同。
    SizeDiffers,
    /// 兩邊都有的資料夾，內容不同。
    FolderDiffers,
}

impl DifferenceKind {
    pub const ALL: [DifferenceKind; 6] = [
        Self::LeftOnly,
        Self::RightOnly,
        Self::LeftNewer,
        Self::RightNewer,
        Self::SizeDiffers,
        Self::FolderDiffers,
    ];
}

/// 差異清單的一列。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListDifference {
    pub name: String,
    pub is_dir: bool,
    pub kind: DifferenceKind,
}

/// 兩側比對用的檔名：只有不分大小寫的檔案系統才把大小寫不同視為同名。
pub fn name_key(name: &str) -> String {
    if super::platform::CASE_INSENSITIVE_FS {
        name.to_lowercase()
    } else {
        name.to_string()
    }
}

impl FileListComparison {
    /// 所有差異項目：資料夾在前，再依名稱排序。
    pub fn differences(&self) -> Vec<ListDifference> {
        let differing: BTreeSet<String> = self.differing_dirs.iter().map(|n| name_key(n)).collect();
        let one_sided = |dirs: &[String]| -> Vec<String> {
            dirs.iter()
                .filter(|name| !differing.contains(&name_key(name)))
                .cloned()
                .collect()
        };
        let mut rows = Vec::new();
        let mut add = |names: &[String], is_dir: bool, kind: DifferenceKind| {
            rows.extend(names.iter().map(|name| ListDifference {
                name: name.clone(),
                is_dir,
                kind,
            }));
        };
        add(&one_sided(&self.left_dirs), true, DifferenceKind::LeftOnly);
        add(
            &one_sided(&self.right_dirs),
            true,
            DifferenceKind::RightOnly,
        );
        add(&self.differing_dirs, true, DifferenceKind::FolderDiffers);
        add(&self.left_only, false, DifferenceKind::LeftOnly);
        add(&self.right_only, false, DifferenceKind::RightOnly);
        add(&self.left_newer, false, DifferenceKind::LeftNewer);
        add(&self.right_newer, false, DifferenceKind::RightNewer);
        add(
            &self.size_diff_same_time,
            false,
            DifferenceKind::SizeDiffers,
        );
        rows.sort_by_cached_key(|row| (!row.is_dir, row.name.to_lowercase(), row.name.clone()));
        rows
    }

    /// 左面板應選取的檔名：只在左邊、左邊較新、同時間但大小不同。
    pub fn left_selection_names(&self) -> Vec<String> {
        self.left_only
            .iter()
            .chain(self.left_newer.iter())
            .chain(self.size_diff_same_time.iter())
            .cloned()
            .collect()
    }

    /// 右面板應選取的檔名：只在右邊、右邊較新、同時間但大小不同。
    pub fn right_selection_names(&self) -> Vec<String> {
        self.right_only
            .iter()
            .chain(self.right_newer.iter())
            .chain(self.size_diff_same_time.iter())
            .cloned()
            .collect()
    }

    /// 左側是否有任何應選取的檔案或資料夾。
    fn marks_left(&self) -> bool {
        !self.left_dirs.is_empty() || !self.left_selection_names().is_empty()
    }

    /// 右側是否有任何應選取的檔案或資料夾。
    fn marks_right(&self) -> bool {
        !self.right_dirs.is_empty() || !self.right_selection_names().is_empty()
    }

    /// 差異項目數（同時間但大小不同只算 1 項）。
    pub fn difference_count(&self) -> usize {
        self.left_only.len()
            + self.right_only.len()
            + self.left_newer.len()
            + self.right_newer.len()
            + self.size_diff_same_time.len()
    }
}

/// 單一目錄目前層級的一般檔案與資料夾名稱，皆以比對用檔名為 key。
#[derive(Default)]
struct ListedDir {
    files: BTreeMap<String, ListedFile>,
    dirs: BTreeMap<String, String>,
}

/// 掃描單一目錄「目前層級」的一般檔案與資料夾。
/// symlink 與非 UTF-8 檔名略過；`show_hidden == false` 時略過隱藏項目
/// （Windows 隱藏屬性、Unix 以 `.` 開頭；與 `list_directory` 的顯示規則一致）。
fn scan_listed(dir: &Path, show_hidden: bool) -> io::Result<ListedDir> {
    let mut listed = ListedDir::default();
    for item in std::fs::read_dir(dir)? {
        let Ok(item) = item else {
            continue;
        };
        let Ok(file_type) = item.file_type() else {
            continue;
        };
        // symlink 不跟隨（避免循環 / 目標差異）。
        if !file_type.is_file() && !file_type.is_dir() {
            continue;
        }
        let Some(name) = item.file_name().to_str().map(|s| s.to_string()) else {
            continue;
        };
        let Ok(meta) = item.metadata() else {
            continue;
        };
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if !show_hidden && (meta.file_attributes() & super::entry::FILE_ATTRIBUTE_HIDDEN) != 0 {
                continue;
            }
        }
        #[cfg(not(windows))]
        if !show_hidden && name.starts_with('.') {
            continue;
        }
        let key = name_key(&name);
        if file_type.is_dir() {
            listed.dirs.insert(key, name);
            continue;
        }
        listed.files.insert(
            key,
            ListedFile {
                name,
                size: meta.len(),
                modified: meta.modified().ok(),
            },
        );
    }
    Ok(listed)
}

/// 比較兩檔案修改時間：差距在 `MTIME_TOLERANCE` 內視為相同。
/// 回傳 `Greater` 表示左邊較新、`Less` 表示左邊較舊、`Equal` 表示相同；
/// 任一邊缺少修改時間時也視為相同（無法判斷新舊）。
fn time_relation(left: Option<SystemTime>, right: Option<SystemTime>) -> Ordering {
    let (Some(left), Some(right)) = (left, right) else {
        return Ordering::Equal;
    };
    match left.duration_since(right) {
        Ok(diff) => {
            if diff > MTIME_TOLERANCE {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        }
        Err(err) => {
            if err.duration() > MTIME_TOLERANCE {
                Ordering::Less
            } else {
                Ordering::Equal
            }
        }
    }
}

/// 比較兩個資料夾目前層級的檔案清單（非遞迴），對應 Total Commander 的
/// Compare file lists（Shift+F2 / cm_CompareDirs）。
///
/// 規則：
/// - 只在單邊存在的檔案：在該側選取。
/// - 兩邊都有：修改時間較新的一側選取；差距 <= 2 秒視為相同時間。
/// - 修改時間相同但大小不同：無法判斷新舊，兩邊都選取。
/// - 大小與時間皆相同：不選取，計入 `same_files`。
///
/// 檔名比對在 Windows／macOS 不分大小寫；資料夾與 symlink 不參與比較。
pub fn compare_file_lists(
    left_dir: &Path,
    right_dir: &Path,
    show_hidden: bool,
) -> io::Result<FileListComparison> {
    let left = scan_listed(left_dir, show_hidden)?;
    let right = scan_listed(right_dir, show_hidden)?;
    Ok(compare_listed_files(&left.files, &right.files))
}

/// 遞迴版 Compare file lists：除目前層級的檔案外，也標記資料夾。
///
/// - 只在單邊存在的資料夾：在該側選取。
/// - 兩邊都有：子樹內有該側獨有或較新的檔案時選取該側；兩側都有差異則兩邊都選取。
/// - 無法讀取的子資料夾視為兩邊不同，並計入 `unreadable_dirs`。
///
/// `on_dir` 於進入每個資料夾時呼叫；取消時回傳 `Ok(None)`。
pub fn compare_file_lists_recursive(
    left_dir: &Path,
    right_dir: &Path,
    show_hidden: bool,
    cancel: &AtomicBool,
    on_dir: &mut dyn FnMut(&Path),
) -> io::Result<Option<FileListComparison>> {
    if cancel.load(AtomicOrdering::Relaxed) {
        return Ok(None);
    }
    on_dir(left_dir);
    let left = scan_listed(left_dir, show_hidden)?;
    let right = scan_listed(right_dir, show_hidden)?;
    let mut result = compare_listed_files(&left.files, &right.files);
    let keys: BTreeSet<&String> = left.dirs.keys().chain(right.dirs.keys()).collect();
    for key in keys {
        match (left.dirs.get(key), right.dirs.get(key)) {
            (Some(name), None) => result.left_dirs.push(name.clone()),
            (None, Some(name)) => result.right_dirs.push(name.clone()),
            (Some(left_name), Some(right_name)) => {
                let (in_left, in_right) = match compare_file_lists_recursive(
                    &left_dir.join(left_name),
                    &right_dir.join(right_name),
                    show_hidden,
                    cancel,
                    on_dir,
                ) {
                    Ok(None) => return Ok(None),
                    Ok(Some(sub)) => {
                        result.unreadable_dirs += sub.unreadable_dirs;
                        (sub.marks_left(), sub.marks_right())
                    }
                    Err(_) => {
                        result.unreadable_dirs += 1;
                        (true, true)
                    }
                };
                if in_left || in_right {
                    result.differing_dirs.push(left_name.clone());
                }
                if in_left {
                    result.left_dirs.push(left_name.clone());
                }
                if in_right {
                    result.right_dirs.push(right_name.clone());
                }
            }
            (None, None) => {}
        }
    }
    Ok(Some(result))
}

fn compare_listed_files(
    left_files: &BTreeMap<String, ListedFile>,
    right_files: &BTreeMap<String, ListedFile>,
) -> FileListComparison {
    // 以兩邊 key（小寫檔名）的聯集排序後逐一比較，確保輸出名單順序穩定。
    let mut names: BTreeSet<&str> = BTreeSet::new();
    names.extend(left_files.keys().map(String::as_str));
    names.extend(right_files.keys().map(String::as_str));
    let mut result = FileListComparison::default();
    for key in names {
        match (left_files.get(key), right_files.get(key)) {
            (Some(left), None) => result.left_only.push(left.name.clone()),
            (None, Some(right)) => result.right_only.push(right.name.clone()),
            (Some(left), Some(right)) => match time_relation(left.modified, right.modified) {
                Ordering::Greater => result.left_newer.push(left.name.clone()),
                Ordering::Less => result.right_newer.push(right.name.clone()),
                Ordering::Equal => {
                    if left.size != right.size {
                        result.size_diff_same_time.push(left.name.clone());
                    } else {
                        result.same_files += 1;
                        result.same_names.push(left.name.clone());
                    }
                }
            },
            (None, None) => {}
        }
    }
    result
}

/// Compare by content 選取配對用的一個候選檔案（只保留檔名與路徑）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompareFile {
    /// 面板顯示的檔名（保留原始大小寫），用於另一側的同名比對。
    pub name: String,
    pub path: PathBuf,
}

/// 作用中面板的游標狀態（決定沒有選取時要比對哪個檔案）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CursorTarget {
    /// 面板清單是空的，游標沒有任何項目。
    Empty,
    /// 游標在資料夾、`..` 等不可比較的項目上。
    NotAFile,
    /// 游標在一般檔案上。
    File(CompareFile),
}

/// 單一面板的 Compare by content 輸入資料。
/// `selected` 與 `files` 都需依面板顯示順序排列，且只含一般檔案。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompareSide {
    /// 已選取的檔案（依顯示順序）。
    pub selected: Vec<CompareFile>,
    /// 游標所在項目。
    pub cursor: CursorTarget,
    /// 面板內所有一般檔案（依顯示順序），用於尋找另一側的同名檔。
    pub files: Vec<CompareFile>,
}

/// `pick_compare_pair` 無法決定配對時的原因（錯誤字串與 UI 狀態列一致）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComparePickError {
    /// 作用中面板清單為空，沒有游標項目可比較。
    NoFileUnderCursor,
    /// 作用中面板的游標在資料夾 / `..` 上。
    CursorNotFile,
    /// 另一側找不到同名檔案（附上找不到的檔名）。
    NoMatchingFile(String),
}

impl std::fmt::Display for ComparePickError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ComparePickError::NoFileUnderCursor => {
                f.write_str(tr!("No file under the cursor to compare."))
            }
            ComparePickError::CursorNotFile => {
                f.write_str(tr!("Place the cursor on a file to compare by content."))
            }
            ComparePickError::NoMatchingFile(name) => write!(
                f,
                "No matching file '{name}' in the other panel. Select one file in each panel to compare different names."
            ),
        }
    }
}

/// 決定要並排比較的兩個檔案；`left` / `right` 是最終顯示在左、右欄的檔案。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComparePair {
    pub left: CompareFile,
    pub right: CompareFile,
}

/// 在另一側面板尋找與 `name` 同名的檔案（不分大小寫，沿用既有同名比對規則）。
fn find_file_by_name<'a>(side: &'a CompareSide, name: &str) -> Option<&'a CompareFile> {
    side.files
        .iter()
        .find(|file| file.name.eq_ignore_ascii_case(name))
}

/// 依 Total Commander「Compare by content」的四條規則決定要比對的檔案配對。
/// `active_is_left` 表示目前作用中的面板是否為左側（鍵盤焦點所在）。
///
/// 規則依優先順序：
/// 1. 作用中面板選取兩個以上檔案 → 比較前兩個被選取的檔案（依面板顯示順序）。
/// 2. 作用中面板只選取一個檔案 → 與另一面板第一個被選取的檔案比較。
/// 3. 作用中面板只選取一個檔案、另一面板沒有選取 → 與另一面板同名檔案比較。
/// 4. 作用中面板沒有任何選取 → 游標上的檔案與另一面板同名檔案比較。
///
/// 跨面板配對時回傳的 `left` 一定來自左面板、`right` 來自右面板；
/// 同側多選時 `left` 是第一個被選取的檔案、`right` 是第二個。
pub fn pick_compare_pair(
    left: &CompareSide,
    right: &CompareSide,
    active_is_left: bool,
) -> Result<ComparePair, ComparePickError> {
    let (source, target) = if active_is_left {
        (left, right)
    } else {
        (right, left)
    };
    // 規則 1：作用中面板多選 → 前兩個選取檔互相比較（不參考另一側）。
    // 第一個選取檔顯示在左欄、第二個在右欄。
    if source.selected.len() >= 2 {
        return Ok(ComparePair {
            left: source.selected[0].clone(),
            right: source.selected[1].clone(),
        });
    }
    // 規則 2 / 3 / 4：先決定作用中面板的來源檔（單選檔或游標檔）。
    // `use_target_selection` 僅在單選時為真：只有「只選取一個檔案」才與
    // 另一面板第一個選取檔比較；完全沒有選取時只看同名檔（規則 4）。
    let (source_file, use_target_selection) = match source.selected.first() {
        Some(only) => (only.clone(), true),
        None => match &source.cursor {
            CursorTarget::File(file) => (file.clone(), false),
            CursorTarget::NotAFile => return Err(ComparePickError::CursorNotFile),
            CursorTarget::Empty => return Err(ComparePickError::NoFileUnderCursor),
        },
    };
    let target_selected = if use_target_selection {
        target.selected.first()
    } else {
        None
    };
    let target_file = match target_selected {
        Some(first_selected) => first_selected.clone(),
        None => find_file_by_name(target, &source_file.name)
            .cloned()
            .ok_or_else(|| ComparePickError::NoMatchingFile(source_file.name.clone()))?,
    };
    // 跨面板配對：作用中在右側時對調，確保 `left` 永遠來自主畫面左側。
    Ok(if active_is_left {
        ComparePair {
            left: source_file,
            right: target_file,
        }
    } else {
        ComparePair {
            left: target_file,
            right: source_file,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rscommander_compare_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn lines(text: &str) -> Vec<String> {
        text.split('\n').map(str::to_string).collect()
    }

    #[test]
    fn diff_lines_aligns_rows_and_groups_blocks() {
        let left = lines("alpha\nbeta\ngamma\ndelta\nend");
        let right = lines("alpha\nBETA\nextra\ngamma\nend");
        let diff = diff_lines(&left, &right, TextOptions::default());
        assert_eq!(
            diff.lines[0],
            [Some(0), Some(1), None, Some(2), Some(3), Some(4)]
        );
        assert_eq!(
            diff.lines[1],
            [Some(0), Some(1), Some(2), Some(3), None, Some(4)]
        );
        assert_eq!(diff.row_of[1], [0, 1, 2, 3, 5]);
        let blocks: Vec<_> = diff.blocks.iter().map(|b| b.lines.clone()).collect();
        assert_eq!(blocks, [[1..2, 1..3], [3..4, 4..4]]);
        assert_eq!(diff.block_at(0), None);
        assert_eq!(diff.block_at(2), Some(0));
        assert_eq!(diff.block_at(4), Some(1));
        assert_eq!(diff.block_at(5), None);
    }

    #[test]
    fn options_control_what_counts_as_a_difference() {
        let left = lines("  Alpha  one\nab\n");
        let right = lines("alpha one\na b\n");
        let count = |match_case, ignore_spaces| {
            let options = TextOptions {
                match_case,
                ignore_spaces,
                ..Default::default()
            };
            let diff = diff_lines(&left, &right, options);
            diff.equal.iter().filter(|equal| !**equal).count()
        };
        assert_eq!(count(true, false), 2);
        assert_eq!(count(true, true), 2);
        // 空白的有無仍是差異，只忽略重複的空白。
        assert_eq!(count(false, true), 1);
    }

    #[test]
    fn ignoring_frequent_lines_never_hides_a_difference() {
        let left = lines("{\n}\n\nfn a\n{\n}\n");
        let right = lines("{\n}\n\nfn b\n{\n}\n\nfn a\n{\n}\n");
        for ignore_frequent in [false, true] {
            let options = TextOptions {
                ignore_frequent,
                ..Default::default()
            };
            let diff = diff_lines(&left, &right, options);
            for (row, equal) in diff.equal.iter().enumerate() {
                let pair = (
                    diff.lines[0][row].map(|l| &left[l]),
                    diff.lines[1][row].map(|r| &right[r]),
                );
                assert_eq!(*equal, pair.0 == pair.1, "{pair:?}");
            }
            assert_eq!(diff.row_of[0].len(), left.len());
            assert_eq!(diff.row_of[1].len(), right.len());
        }
    }

    #[test]
    fn diff_chars_marks_changed_text_on_char_boundaries() {
        let mark = |left: &str, right: &str, options| {
            let [a, b] = diff_chars(left, right, options);
            let pick = |text: &str, ranges: Vec<Range<usize>>| -> Vec<String> {
                ranges.into_iter().map(|r| text[r].to_string()).collect()
            };
            (pick(left, a), pick(right, b))
        };
        let strict = TextOptions::default();
        assert_eq!(
            mark("<r>最早與最晚</r>", "<r></r>", strict),
            (vec!["最早與最晚".to_string()], vec![])
        );
        let (a, b) = mark("used預產期9天", "used預產期60天", strict);
        assert_eq!((a, b), (vec!["9".to_string()], vec!["60".to_string()]));
        let loose = TextOptions {
            match_case: false,
            ignore_spaces: true,
            ..strict
        };
        assert_eq!(
            mark("  Value = 1", "value =  2", loose),
            (vec!["1".to_string()], vec!["2".to_string()])
        );
        assert_eq!(mark("ab", "a b", loose).1, [" "]);
        let long = "x".repeat(MAX_INLINE_CHARS * 2);
        let (_, b) = mark("=", &format!("={long}"), strict);
        assert_eq!(b, [long]);
    }

    #[test]
    fn binary_scan_reports_rows_and_size_difference() {
        let dir = temp_dir("binary");
        let scan = |left: &[u8], right: &[u8]| {
            std::fs::write(dir.join("l"), left).unwrap();
            std::fs::write(dir.join("r"), right).unwrap();
            let scan = Mutex::new(BinaryScan::default());
            scan_binary(
                &dir.join("l"),
                &dir.join("r"),
                &scan,
                &AtomicBool::new(false),
            );
            let scan = scan.into_inner().unwrap();
            assert!(scan.done && scan.error.is_none());
            let rows = scan.blocks.iter().map(|b| (b.start, b.end));
            rows.collect::<Vec<_>>()
        };
        let base = vec![7u8; COMPARE_CHUNK * 2 + 5];
        assert!(scan(&base, &base).is_empty());
        assert!(scan(b"", b"").is_empty());
        let mut changed = base.clone();
        changed[0] = 0;
        changed[16] = 0;
        changed[COMPARE_CHUNK + 40] = 0;
        let far = COMPARE_CHUNK as u64 / HEX_ROW + 2;
        assert_eq!(scan(&base, &changed), [(0, 2), (far, far + 1)]);
        assert_eq!(scan(&[1; 16], &[1; 40]), [(1, 3)]);
        assert_eq!(scan(&[1; 20], &[1; 21]), [(1, 2)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn archive_entry_becomes_a_read_only_file_until_dropped() {
        use std::io::Write;
        let dir = temp_dir("archive_entry");
        let archive = dir.join("bundle.zip");
        let mut writer = zip::ZipWriter::new(File::create(&archive).unwrap());
        writer
            .start_file("sub/a.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"alpha\n").unwrap();
        writer.finish().unwrap();
        let mut temp = CompareTemp::default();
        let source = CompareSource::ArchiveEntry {
            archive,
            inner: "sub/a.txt".to_string(),
        };
        let first = temp.local_path(&source).unwrap();
        let second = temp.local_path(&source).unwrap();
        assert_ne!(first, second);
        assert_eq!(first.file_name().unwrap(), "a.txt");
        assert_eq!(std::fs::read(&first).unwrap(), b"alpha\n");
        assert!(std::fs::metadata(&first).unwrap().permissions().readonly());
        let file = CompareSource::File(dir.join("x"));
        assert_eq!(temp.local_path(&file).unwrap(), dir.join("x"));
        drop(temp);
        assert!(!first.parent().unwrap().exists());
        assert!(!second.parent().unwrap().exists());
        assert_eq!(temp_name("a/.."), "entry");
        assert_eq!(temp_name("a/b:c?.txt"), "b_c_.txt");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn set_modified(path: &Path, secs: u64) {
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_times(
            std::fs::FileTimes::new()
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs)),
        )
        .unwrap();
    }

    #[test]
    fn names_differing_only_in_case_are_distinct_on_case_sensitive_fs() {
        if crate::core::platform::CASE_INSENSITIVE_FS {
            return;
        }
        let root = temp_dir("case-sensitive");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("ReadMe.TXT"), b"case").unwrap();
        std::fs::write(right.join("readme.txt"), b"case").unwrap();

        let cmp = compare_file_lists(&left, &right, true).unwrap();
        assert_eq!(cmp.left_only, vec!["ReadMe.TXT"]);
        assert_eq!(cmp.right_only, vec!["readme.txt"]);
        assert!(cmp.same_names.is_empty());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn recursive_lists_mark_folders_by_side_and_honor_cancel() {
        let root = temp_dir("lists_recursive");
        let left = root.join("left");
        let right = root.join("right");
        let base = 1_700_000_000u64;
        let write = |dir: &Path, name: &str, secs: u64| {
            let path = dir.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"data").unwrap();
            set_modified(&path, secs);
        };
        for side in [&left, &right] {
            write(side, "same/deep/a.txt", base);
            write(side, "both/shared.txt", base);
        }
        write(&left, "newer/deep/a.txt", base + 10);
        write(&right, "newer/deep/a.txt", base);
        write(&left, "both/l.txt", base);
        write(&right, "both/r.txt", base);
        write(&right, "hidden/.secret", base);
        std::fs::create_dir_all(left.join("hidden")).unwrap();
        std::fs::create_dir_all(left.join("only_left")).unwrap();
        std::fs::create_dir_all(right.join("only_right")).unwrap();

        let cancel = AtomicBool::new(false);
        let compare = |show_hidden| {
            compare_file_lists_recursive(&left, &right, show_hidden, &cancel, &mut |_| {})
                .unwrap()
                .unwrap()
        };
        let result = compare(true);
        assert_eq!(result.left_dirs, ["both", "newer", "only_left"]);
        assert_eq!(result.right_dirs, ["both", "hidden", "only_right"]);
        assert_eq!(result.unreadable_dirs, 0);
        let rows: Vec<_> = result
            .differences()
            .into_iter()
            .map(|row| (row.name, row.is_dir, row.kind))
            .collect();
        assert_eq!(
            rows,
            [
                ("both".to_string(), true, DifferenceKind::FolderDiffers),
                ("hidden".to_string(), true, DifferenceKind::FolderDiffers),
                ("newer".to_string(), true, DifferenceKind::FolderDiffers),
                ("only_left".to_string(), true, DifferenceKind::LeftOnly),
                ("only_right".to_string(), true, DifferenceKind::RightOnly),
            ]
        );
        // 以 `.` 開頭在 Windows 不代表隱藏。
        #[cfg(not(windows))]
        assert_eq!(compare(false).right_dirs, ["both", "only_right"]);

        // 掃描途中取消。
        let mut visited = 0;
        let cancelled = compare_file_lists_recursive(&left, &right, true, &cancel, &mut |_| {
            visited += 1;
            cancel.store(true, AtomicOrdering::Relaxed);
        })
        .unwrap();
        assert!(cancelled.is_none());
        assert_eq!(visited, 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn compare_file_lists_classifies_missing_newer_and_size_mismatch() {
        let root = temp_dir("lists");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(left.join("only_left_dir")).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let base = 1_700_000_000u64;

        let write = |dir: &Path, name: &str, bytes: &[u8], secs: u64| {
            let path = dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            set_modified(&path, secs);
        };

        write(&left, "only_left.txt", b"L", base);
        write(&right, "only_right.txt", b"R", base);
        // 左邊較新（差 10 秒，超過容忍範圍）。
        write(&left, "left_newer.txt", b"new", base + 10);
        write(&right, "left_newer.txt", b"old", base);
        // 右邊較新。
        write(&left, "right_newer.txt", b"old", base);
        write(&right, "right_newer.txt", b"new", base + 10);
        // 差 1 秒在容忍範圍內 → 視為相同時間；大小相同 → identical。
        write(&left, "same.txt", b"same", base);
        write(&right, "same.txt", b"same", base + 1);
        // 同時間但大小不同 → 兩邊都要選取。
        write(&left, "size_diff.txt", b"short", base);
        write(&right, "size_diff.txt", b"longer content", base);
        // 檔名大小寫不同在不分大小寫的檔案系統上視為同一檔案（相同時間與大小）；
        // 區分大小寫的系統另有測試。
        if crate::core::platform::CASE_INSENSITIVE_FS {
            write(&left, "ReadMe.TXT", b"case", base);
            write(&right, "readme.txt", b"case", base);
        }
        // 大小相同但時間不同 → 以較新的一側選取（左邊較新）。
        write(&left, "same_size_diff_time.txt", b"aa", base + 10);
        write(&right, "same_size_diff_time.txt", b"bb", base);

        let cmp = compare_file_lists(&left, &right, true).unwrap();
        assert_eq!(cmp.left_only, vec!["only_left.txt"]); // 資料夾不列入
        assert_eq!(cmp.right_only, vec!["only_right.txt"]);
        assert_eq!(
            cmp.left_newer,
            vec!["left_newer.txt", "same_size_diff_time.txt"]
        );
        assert_eq!(cmp.right_newer, vec!["right_newer.txt"]);
        assert_eq!(cmp.size_diff_same_time, vec!["size_diff.txt"]);
        // same.txt；不分大小寫的檔案系統上再加 readme.txt（大小寫不同）。
        let expected_same: usize = if crate::core::platform::CASE_INSENSITIVE_FS {
            2
        } else {
            1
        };
        assert_eq!(cmp.same_files as usize, expected_same);
        assert_eq!(cmp.same_names.len(), expected_same);
        assert!(cmp.same_names.iter().any(|n| n == "same.txt"));
        assert_eq!(cmp.difference_count(), 6);

        let left_names = cmp.left_selection_names();
        assert!(left_names.contains(&"only_left.txt".to_string()));
        assert!(left_names.contains(&"left_newer.txt".to_string()));
        assert!(left_names.contains(&"same_size_diff_time.txt".to_string()));
        assert!(left_names.contains(&"size_diff.txt".to_string()));
        assert!(!left_names.contains(&"right_newer.txt".to_string()));
        let right_names = cmp.right_selection_names();
        assert!(right_names.contains(&"only_right.txt".to_string()));
        assert!(right_names.contains(&"right_newer.txt".to_string()));
        assert!(right_names.contains(&"size_diff.txt".to_string()));
        assert!(!right_names.contains(&"left_newer.txt".to_string()));

        // 不存在的目錄要回傳錯誤。
        assert!(compare_file_lists(&left, &root.join("missing"), true).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 建立測試用 CompareFile（路徑簡化為與檔案名稱相同，方便直接比對）。
    fn cf(name: &str) -> CompareFile {
        CompareFile {
            name: name.to_string(),
            path: PathBuf::from(name),
        }
    }

    /// 建立測試用 CompareSide；檔名清單依傳入順序即面板顯示順序。
    fn side(selected: &[&str], cursor: CursorTarget, files: &[&str]) -> CompareSide {
        CompareSide {
            selected: selected.iter().map(|name| cf(name)).collect(),
            cursor,
            files: files.iter().map(|name| cf(name)).collect(),
        }
    }

    #[test]
    fn pick_compare_pair_prefers_first_two_selected_on_active_side() {
        // 作用中（左）選取三個檔案 → 取前兩個；目標側有選取也不影響。
        let left = side(
            &["a.txt", "b.txt", "c.txt"],
            CursorTarget::NotAFile,
            &["a.txt", "b.txt", "c.txt"],
        );
        let right = side(&["z.txt"], CursorTarget::NotAFile, &["a.txt", "z.txt"]);
        let pair = pick_compare_pair(&left, &right, true).unwrap();
        assert_eq!(pair.left, cf("a.txt"));
        assert_eq!(pair.right, cf("b.txt"));

        // 作用中為右側多選 → 同樣取該側前兩個，第一個選取檔顯示在左欄。
        let left = side(&[], CursorTarget::File(cf("a.txt")), &["a.txt"]);
        let right = side(
            &["x.txt", "y.txt", "z.txt"],
            CursorTarget::File(cf("z.txt")),
            &["a.txt", "x.txt", "y.txt", "z.txt"],
        );
        let pair = pick_compare_pair(&left, &right, false).unwrap();
        assert_eq!(pair.left, cf("x.txt"));
        assert_eq!(pair.right, cf("y.txt"));
    }

    #[test]
    fn pick_compare_pair_single_selection_uses_first_target_selection() {
        // 作用中（左）單選 + 目標（右）多選 → 與右側第一個選取檔比較，而非同名檔。
        let left = side(&["only.txt"], CursorTarget::NotAFile, &["only.txt"]);
        let right = side(
            &["first.txt", "second.txt"],
            CursorTarget::NotAFile,
            &["first.txt", "only.txt", "second.txt"],
        );
        let pair = pick_compare_pair(&left, &right, true).unwrap();
        assert_eq!(pair.left, cf("only.txt"));
        assert_eq!(pair.right, cf("first.txt"));

        // 作用中（右）單選 + 目標（左）多選 → 回傳值仍以左面板在前。
        let left = side(
            &["alpha.txt", "beta.txt"],
            CursorTarget::NotAFile,
            &["alpha.txt", "beta.txt"],
        );
        let right = side(&["pick.txt"], CursorTarget::NotAFile, &["pick.txt"]);
        let pair = pick_compare_pair(&left, &right, false).unwrap();
        assert_eq!(pair.left, cf("alpha.txt"));
        assert_eq!(pair.right, cf("pick.txt"));
    }

    #[test]
    fn pick_compare_pair_falls_back_to_same_name_file() {
        // 單選 + 目標無選取 → 找目標側同名檔（不分大小寫）。
        let left = side(&["ReadMe.TXT"], CursorTarget::NotAFile, &["ReadMe.TXT"]);
        let right = side(&[], CursorTarget::Empty, &["readme.txt"]);
        let pair = pick_compare_pair(&left, &right, true).unwrap();
        assert_eq!(pair.left, cf("ReadMe.TXT"));
        assert_eq!(pair.right, cf("readme.txt"));

        // 單選 + 目標無同名檔 → NoMatchingFile（錯誤訊息沿用既有字串）。
        let right = side(&[], CursorTarget::Empty, &["other.txt"]);
        let err = pick_compare_pair(&left, &right, true).unwrap_err();
        assert_eq!(
            err,
            ComparePickError::NoMatchingFile("ReadMe.TXT".to_string())
        );
        assert_eq!(
            err.to_string(),
            "No matching file 'ReadMe.TXT' in the other panel. Select one file in each panel to compare different names."
        );

        // 作用中為右側單選、左側無選取 → 左側同名檔顯示在左欄。
        let left = side(&[], CursorTarget::File(cf("note.txt")), &["note.txt"]);
        let right = side(&["note.txt"], CursorTarget::NotAFile, &["note.txt"]);
        let pair = pick_compare_pair(&left, &right, false).unwrap();
        assert_eq!(pair.left, cf("note.txt"));
        assert_eq!(pair.right, cf("note.txt"));
    }

    #[test]
    fn pick_compare_pair_cursor_fallback_and_errors() {
        // 完全沒有選取 → 作用中面板游標檔與另一側同名檔比較；
        // 即使另一側有選取，仍以同名規則為準（規則 4）。
        let left = side(&[], CursorTarget::File(cf("a.txt")), &["a.txt", "b.txt"]);
        let right = side(
            &["other.txt"],
            CursorTarget::NotAFile,
            &["a.txt", "other.txt"],
        );
        let pair = pick_compare_pair(&left, &right, true).unwrap();
        assert_eq!(pair.left, cf("a.txt"));
        assert_eq!(pair.right, cf("a.txt"));

        // 作用中面板無選取、游標在資料夾 / `..` → CursorNotFile。
        let left = side(&[], CursorTarget::NotAFile, &["a.txt"]);
        let right = side(&[], CursorTarget::Empty, &["a.txt"]);
        assert_eq!(
            pick_compare_pair(&left, &right, true).unwrap_err(),
            ComparePickError::CursorNotFile
        );
        // 作用中面板清單為空 → NoFileUnderCursor。
        let left = side(&[], CursorTarget::Empty, &[]);
        assert_eq!(
            pick_compare_pair(&left, &right, true).unwrap_err(),
            ComparePickError::NoFileUnderCursor
        );
        // 游標檔在另一側沒有同名檔 → NoMatchingFile。
        let left = side(&[], CursorTarget::File(cf("missing.txt")), &["missing.txt"]);
        let right = side(&[], CursorTarget::Empty, &["other.txt"]);
        assert_eq!(
            pick_compare_pair(&left, &right, true).unwrap_err(),
            ComparePickError::NoMatchingFile("missing.txt".to_string())
        );
    }
}
