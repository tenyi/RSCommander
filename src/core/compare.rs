//! Compare two files by content: byte equality, text line diff and binary /
//! large-file summaries. Pure filesystem code shared by the UI compare dialog.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::time::SystemTime;

use super::archive::read_archive_entry;
use super::sync::MTIME_TOLERANCE;

/// Files up to this size are loaded for a line-oriented text diff.
pub const MAX_DIFF_BYTES: u64 = 4 * 1024 * 1024;
/// 封存檔內項目需整個載入記憶體才能比較，超過此大小（任一側）即拒絕。
const MAX_ARCHIVE_COMPARE_BYTES: u64 = 64 * 1024 * 1024;
/// Cap on the LCS table size when running the full alignment; larger inputs
/// use a simple line-by-line fallback.
const MAX_LCS_CELLS: usize = 4_000_000;
const COMPARE_CHUNK: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    Equal,
    Changed,
    LeftOnly,
    RightOnly,
}

#[derive(Clone, Debug)]
pub struct DiffRow {
    /// 1-based line number on the left side.
    pub left_no: Option<usize>,
    /// 1-based line number on the right side.
    pub right_no: Option<usize>,
    pub left: String,
    pub right: String,
    pub kind: RowKind,
}

#[derive(Clone, Debug)]
pub enum CompareKind {
    Identical,
    Text {
        left_encoding: String,
        right_encoding: String,
        rows: Vec<DiffRow>,
        /// Number of unequal rows (Changed + LeftOnly + RightOnly).
        diff_count: usize,
        /// True when all lines match and only BOM/line endings (or ignored whitespace) differ.
        format_only: bool,
        left_line_count: usize,
        right_line_count: usize,
    },
    Binary {
        first_diff_offset: Option<u64>,
        left_size: u64,
        right_size: u64,
    },
    TooLarge {
        left_size: u64,
        right_size: u64,
    },
}

#[derive(Clone, Debug)]
pub struct CompareResult {
    pub left_size: u64,
    pub right_size: u64,
    pub kind: CompareKind,
}

impl CompareResult {
    pub fn is_identical(&self) -> bool {
        matches!(self.kind, CompareKind::Identical)
    }
}

/// Compare by content 的一側來源：磁碟檔案或封存檔內的項目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompareSource {
    File(PathBuf),
    ArchiveEntry { archive: PathBuf, inner: String },
}

impl CompareSource {
    fn load(&self) -> io::Result<Vec<u8>> {
        let (bytes, truncated) = match self {
            CompareSource::File(path) => {
                let bytes = read_at_most(path, MAX_ARCHIVE_COMPARE_BYTES + 1)?;
                let truncated = bytes.len() as u64 > MAX_ARCHIVE_COMPARE_BYTES;
                (bytes, truncated)
            }
            CompareSource::ArchiveEntry { archive, inner } => {
                let data = read_archive_entry(archive, inner, Some(MAX_ARCHIVE_COMPARE_BYTES))?;
                (data.bytes, data.truncated)
            }
        };
        if truncated {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr!(
                    "File is too large to compare with an archive entry (limit: {} MiB).",
                    MAX_ARCHIVE_COMPARE_BYTES / (1024 * 1024)
                ),
            ));
        }
        Ok(bytes)
    }
}

/// 比較兩個來源；兩側都是磁碟檔案時沿用串流比較，不受封存項目大小上限限制。
pub fn compare_sources(
    left: &CompareSource,
    right: &CompareSource,
    ignore_whitespace: bool,
) -> io::Result<CompareResult> {
    if let (CompareSource::File(left), CompareSource::File(right)) = (left, right) {
        return compare_files(left, right, ignore_whitespace);
    }
    let left_bytes = left.load()?;
    let right_bytes = right.load()?;
    let left_size = left_bytes.len() as u64;
    let right_size = right_bytes.len() as u64;
    if left_size <= MAX_DIFF_BYTES && right_size <= MAX_DIFF_BYTES {
        return Ok(compare_bytes(
            &left_bytes,
            &right_bytes,
            left_size,
            right_size,
            ignore_whitespace,
        ));
    }
    Ok(CompareResult {
        left_size,
        right_size,
        kind: if left_bytes == right_bytes {
            CompareKind::Identical
        } else {
            CompareKind::TooLarge {
                left_size,
                right_size,
            }
        },
    })
}

/// Compare two regular files by content.
pub fn compare_files(
    left: &Path,
    right: &Path,
    ignore_whitespace: bool,
) -> io::Result<CompareResult> {
    let left_meta = std::fs::metadata(left)?;
    let right_meta = std::fs::metadata(right)?;
    if !left_meta.is_file() || !right_meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr!("Compare by content requires two files."),
        ));
    }
    let left_size = left_meta.len();
    let right_size = right_meta.len();

    if left_size <= MAX_DIFF_BYTES && right_size <= MAX_DIFF_BYTES {
        // 大小可能在檢查後改變：讀取時仍以上限截斷，避免無上限配置。
        let left_bytes = read_at_most(left, MAX_DIFF_BYTES)?;
        let right_bytes = read_at_most(right, MAX_DIFF_BYTES)?;
        return Ok(compare_bytes(
            &left_bytes,
            &right_bytes,
            left_size,
            right_size,
            ignore_whitespace,
        ));
    }

    // Large files: stream both to detect equality and the first difference.
    let identical = compare_large_files(left, right)?;
    if identical {
        Ok(CompareResult {
            left_size,
            right_size,
            kind: CompareKind::Identical,
        })
    } else {
        Ok(CompareResult {
            left_size,
            right_size,
            kind: CompareKind::TooLarge {
                left_size,
                right_size,
            },
        })
    }
}

/// 比較已載入記憶體的內容：相同、逐行文字差異或二進位差異。
fn compare_bytes(
    left_bytes: &[u8],
    right_bytes: &[u8],
    left_size: u64,
    right_size: u64,
    ignore_whitespace: bool,
) -> CompareResult {
    let kind = if left_bytes == right_bytes {
        CompareKind::Identical
    } else if let (Some((left_text, left_encoding)), Some((right_text, right_encoding))) =
        (decode_text(left_bytes), decode_text(right_bytes))
    {
        let left_lines = split_lines(&left_text);
        let right_lines = split_lines(&right_text);
        let (rows, diff_count) = build_diff_rows(&left_lines, &right_lines, ignore_whitespace);
        CompareKind::Text {
            left_encoding,
            right_encoding,
            rows,
            diff_count,
            format_only: diff_count == 0,
            left_line_count: left_lines.len(),
            right_line_count: right_lines.len(),
        }
    } else {
        CompareKind::Binary {
            first_diff_offset: first_diff_offset(left_bytes, right_bytes),
            left_size,
            right_size,
        }
    };
    CompareResult {
        left_size,
        right_size,
        kind,
    }
}

fn read_at_most(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?.take(limit).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn first_diff_offset(a: &[u8], b: &[u8]) -> Option<u64> {
    let common = a.len().min(b.len());
    for idx in 0..common {
        if a[idx] != b[idx] {
            return Some(idx as u64);
        }
    }
    if a.len() != b.len() {
        Some(common as u64)
    } else {
        None
    }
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

fn compare_large_files(left: &Path, right: &Path) -> io::Result<bool> {
    let mut left_file = File::open(left)?;
    let mut right_file = File::open(right)?;
    let mut left_buf = vec![0u8; COMPARE_CHUNK];
    let mut right_buf = vec![0u8; COMPARE_CHUNK];
    loop {
        let left_n = read_chunk(&mut left_file, &mut left_buf)?;
        let right_n = read_chunk(&mut right_file, &mut right_buf)?;
        if left_n != right_n || left_buf[..left_n] != right_buf[..right_n] {
            return Ok(false);
        }
        if left_n == 0 {
            return Ok(true);
        }
    }
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            if little_endian {
                u16::from_le_bytes([pair[0], pair[1]])
            } else {
                u16::from_be_bytes([pair[0], pair[1]])
            }
        })
        .collect();
    let mut text = String::from_utf16_lossy(&units);
    if bytes.len() % 2 == 1 {
        // 奇數長度的尾端位元組不能丟掉，否則差異會被忽略。
        text.push(char::REPLACEMENT_CHARACTER);
    }
    text
}

/// Decode bytes that look like text. Returns `None` for binary data (a NUL
/// byte in the first 8 KiB without a UTF-16 BOM).
fn decode_text(bytes: &[u8]) -> Option<(String, String)> {
    if bytes.is_empty() {
        return Some((String::new(), "UTF-8".to_string()));
    }
    if bytes.starts_with(&[0xFF, 0xFE, 0x00, 0x00]) {
        // UTF-32 LE BOM：不當成 UTF-16 解碼，改以二進位比較。
        return None;
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return Some((decode_utf16(&bytes[2..], true), "UTF-16 LE".to_string()));
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return Some((decode_utf16(&bytes[2..], false), "UTF-16 BE".to_string()));
    }
    let (body, encoding) = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        (&bytes[3..], "UTF-8 (BOM)")
    } else {
        (bytes, tr!("UTF-8 / ANSI (lossy)"))
    };
    let probe = &body[..body.len().min(8192)];
    if probe.contains(&0) {
        return None;
    }
    Some((
        String::from_utf8_lossy(body).into_owned(),
        encoding.to_string(),
    ))
}

/// Split text into lines for side-by-side comparison. Line endings (`\r\n` vs
/// `\n`) are normalised away; a trailing newline therefore creates a trailing
/// empty line, which is shown as a difference when only one side has it.
fn split_lines(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line).to_string())
        .collect()
}

#[derive(Clone, Copy, Debug)]
enum Op {
    Equal(usize, usize),
    Delete(usize),
    Insert(usize),
}

/// 逐行比對用的鍵值；忽略空白時移除行內所有空白字元，顯示仍使用原始內容。
fn line_keys(lines: &[String], ignore_whitespace: bool) -> Vec<Cow<'_, str>> {
    lines
        .iter()
        .map(|line| {
            if ignore_whitespace {
                Cow::Owned(line.split_whitespace().collect())
            } else {
                Cow::Borrowed(line.as_str())
            }
        })
        .collect()
}

fn lcs_ops(left: &[Cow<'_, str>], right: &[Cow<'_, str>]) -> Option<Vec<Op>> {
    let n = left.len();
    let m = right.len();
    if n.saturating_mul(m) > MAX_LCS_CELLS {
        return None;
    }
    let width = m + 1;
    let mut table = vec![0u32; (n + 1) * width];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            let value = if left[i] == right[j] {
                table[(i + 1) * width + j + 1] + 1
            } else {
                table[(i + 1) * width + j].max(table[i * width + j + 1])
            };
            table[i * width + j] = value;
        }
    }
    let mut ops = Vec::with_capacity(n + m);
    let mut i = 0usize;
    let mut j = 0usize;
    while i < n && j < m {
        if left[i] == right[j] {
            ops.push(Op::Equal(i, j));
            i += 1;
            j += 1;
        } else if table[(i + 1) * width + j] >= table[i * width + j + 1] {
            ops.push(Op::Delete(i));
            i += 1;
        } else {
            ops.push(Op::Insert(j));
            j += 1;
        }
    }
    while i < n {
        ops.push(Op::Delete(i));
        i += 1;
    }
    while j < m {
        ops.push(Op::Insert(j));
        j += 1;
    }
    Some(ops)
}

fn build_diff_rows(
    left: &[String],
    right: &[String],
    ignore_whitespace: bool,
) -> (Vec<DiffRow>, usize) {
    let left_keys = line_keys(left, ignore_whitespace);
    let right_keys = line_keys(right, ignore_whitespace);
    let ops = match lcs_ops(&left_keys, &right_keys) {
        Some(ops) => ops,
        None => {
            // Fallback for very large line counts: pair lines by index.
            let mut ops = Vec::with_capacity(left.len().max(right.len()));
            let common = left.len().min(right.len());
            for i in 0..common {
                if left_keys[i] == right_keys[i] {
                    ops.push(Op::Equal(i, i));
                } else {
                    ops.push(Op::Delete(i));
                    ops.push(Op::Insert(i));
                }
            }
            for i in common..left.len() {
                ops.push(Op::Delete(i));
            }
            for j in common..right.len() {
                ops.push(Op::Insert(j));
            }
            ops
        }
    };
    let mut rows = Vec::new();
    let mut idx = 0usize;
    while idx < ops.len() {
        match ops[idx] {
            Op::Equal(i, j) => {
                rows.push(DiffRow {
                    left_no: Some(i + 1),
                    right_no: Some(j + 1),
                    left: left[i].clone(),
                    right: right[j].clone(),
                    kind: RowKind::Equal,
                });
                idx += 1;
            }
            _ => {
                let mut deletes: Vec<usize> = Vec::new();
                let mut inserts: Vec<usize> = Vec::new();
                while idx < ops.len() {
                    match ops[idx] {
                        Op::Equal(_, _) => break,
                        Op::Delete(i) => deletes.push(i),
                        Op::Insert(j) => inserts.push(j),
                    }
                    idx += 1;
                }
                let pair_count = deletes.len().max(inserts.len());
                for k in 0..pair_count {
                    match (deletes.get(k), inserts.get(k)) {
                        (Some(&i), Some(&j)) => rows.push(DiffRow {
                            left_no: Some(i + 1),
                            right_no: Some(j + 1),
                            left: left[i].clone(),
                            right: right[j].clone(),
                            kind: RowKind::Changed,
                        }),
                        (Some(&i), None) => rows.push(DiffRow {
                            left_no: Some(i + 1),
                            right_no: None,
                            left: left[i].clone(),
                            right: String::new(),
                            kind: RowKind::LeftOnly,
                        }),
                        (None, Some(&j)) => rows.push(DiffRow {
                            left_no: None,
                            right_no: Some(j + 1),
                            left: String::new(),
                            right: right[j].clone(),
                            kind: RowKind::RightOnly,
                        }),
                        (None, None) => unreachable!(),
                    }
                }
            }
        }
    }
    let diff_count = rows.iter().filter(|r| r.kind != RowKind::Equal).count();
    (rows, diff_count)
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

    #[test]
    fn identical_text_diff_and_line_endings() {
        let root = temp_dir("text");
        let a = root.join("a.txt");
        let b = root.join("b.txt");

        std::fs::write(&a, b"one\ntwo\nthree\n").unwrap();
        std::fs::write(&b, b"one\ntwo\nthree\n").unwrap();
        let same = compare_files(&a, &b, false).unwrap();
        assert!(same.is_identical());

        std::fs::write(&b, b"one\nTWO\nthree\nfour\n").unwrap();
        let diff = compare_files(&a, &b, false).unwrap();
        match &diff.kind {
            CompareKind::Text {
                rows, diff_count, ..
            } => {
                assert!(!diff.is_identical());
                assert!(*diff_count >= 2);
                assert!(
                    rows.iter()
                        .any(|row| row.kind == RowKind::Changed && row.right == "TWO")
                );
                assert!(
                    rows.iter()
                        .any(|row| row.kind == RowKind::RightOnly && row.right == "four")
                );
            }
            other => panic!("unexpected {other:?}"),
        }

        std::fs::write(&a, b"one\r\ntwo\r\n").unwrap();
        std::fs::write(&b, b"one\ntwo\n").unwrap();
        match compare_files(&a, &b, false).unwrap().kind {
            CompareKind::Text {
                format_only,
                diff_count,
                ..
            } => {
                assert!(format_only);
                assert_eq!(diff_count, 0);
            }
            other => panic!("unexpected {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ignoring_whitespace_only_reports_real_changes() {
        let root = temp_dir("whitespace");
        let a = root.join("a.txt");
        let b = root.join("b.txt");
        std::fs::write(&a, b"if (x) {\n\treturn 1;\n}\n").unwrap();
        std::fs::write(&b, b"if(x)  {\n    return 1; \n}\n").unwrap();
        let diffs = |ignore| match compare_files(&a, &b, ignore).unwrap().kind {
            CompareKind::Text {
                diff_count, rows, ..
            } => (diff_count, rows),
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(diffs(false).0, 2);
        let (count, rows) = diffs(true);
        assert_eq!(count, 0);
        // 顯示內容必須保留各側原始空白。
        assert_eq!(rows[1].left, "\treturn 1;");
        assert_eq!(rows[1].right, "    return 1; ");

        std::fs::write(&b, b"if (x) {\n    return 2;\n}\n").unwrap();
        assert_eq!(diffs(true).0, 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn compares_archive_entry_with_file_and_rejects_oversized() {
        use std::io::Write;
        let root = temp_dir("archive");
        let zip_path = root.join("a.zip");
        let mut writer = zip::ZipWriter::new(File::create(&zip_path).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        writer.start_file("sub/note.txt", opts).unwrap();
        writer.write_all(b"one\ntwo\n").unwrap();
        writer.finish().unwrap();
        let entry = CompareSource::ArchiveEntry {
            archive: zip_path,
            inner: "sub/note.txt".to_string(),
        };
        let path = root.join("note.txt");
        let file = CompareSource::File(path.clone());

        std::fs::write(&path, b"one\ntwo\n").unwrap();
        assert!(
            compare_sources(&entry, &file, false)
                .unwrap()
                .is_identical()
        );
        std::fs::write(&path, b"one\nTWO\n").unwrap();
        assert!(matches!(
            compare_sources(&file, &entry, false).unwrap().kind,
            CompareKind::Text { diff_count: 1, .. }
        ));
        // 稀疏檔：不實際寫入 64 MiB。
        File::create(&path)
            .unwrap()
            .set_len(MAX_ARCHIVE_COMPARE_BYTES + 1)
            .unwrap();
        assert!(compare_sources(&entry, &file, false).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn binary_and_large_files_are_classified() {
        let root = temp_dir("bin");
        let a = root.join("a.bin");
        let b = root.join("b.bin");
        std::fs::write(&a, [0u8, 1, 2, 3, 4]).unwrap();
        std::fs::write(&b, [0u8, 1, 9, 3, 4, 5]).unwrap();
        match compare_files(&a, &b, false).unwrap().kind {
            CompareKind::Binary {
                first_diff_offset,
                left_size,
                right_size,
            } => {
                assert_eq!(first_diff_offset, Some(2));
                assert_eq!(left_size, 5);
                assert_eq!(right_size, 6);
            }
            other => panic!("unexpected {other:?}"),
        }

        let big = (MAX_DIFF_BYTES + 16) as usize;
        std::fs::write(&a, vec![1u8; big]).unwrap();
        std::fs::write(&b, vec![1u8; big]).unwrap();
        assert!(compare_files(&a, &b, false).unwrap().is_identical());
        let mut changed = vec![1u8; big];
        changed[big - 1] = 2;
        std::fs::write(&b, changed).unwrap();
        assert!(matches!(
            compare_files(&a, &b, false).unwrap().kind,
            CompareKind::TooLarge { .. }
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn decodes_utf16_text() {
        let root = temp_dir("utf16");
        let a = root.join("a.txt");
        let b = root.join("b.txt");
        let mut left = vec![0xFF, 0xFE];
        for unit in "alpha\r\nbeta\r\n".encode_utf16() {
            left.extend_from_slice(&unit.to_le_bytes());
        }
        let mut right = vec![0xFF, 0xFE];
        for unit in "alpha\nbeta\n".encode_utf16() {
            right.extend_from_slice(&unit.to_le_bytes());
        }
        std::fs::write(&a, left).unwrap();
        std::fs::write(&b, right).unwrap();
        match compare_files(&a, &b, false).unwrap().kind {
            CompareKind::Text {
                left_encoding,
                right_encoding,
                format_only,
                ..
            } => {
                assert_eq!(left_encoding, "UTF-16 LE");
                assert_eq!(right_encoding, "UTF-16 LE");
                assert!(format_only);
            }
            other => panic!("unexpected {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 設定檔案修改時間（以 UNIX epoch 起的秒數表示）。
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
