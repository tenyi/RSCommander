//! 檔案分割與合併（Total Commander 相容 `.001`/`.002`... + `.crc` 格式）。
//!
//! 支援：
//! - 依指定大小（常用預設或自訂 B/KB/MB/GB）或依份數平均分割大檔
//! - 輸出 `<原檔名>.001`、`.002`... 分片與標準 Total Commander `.crc` 描述檔
//! - 由 `.001`（或任意分片）或 `.crc` 檔自動偵測連續分片並合併還原
//! - 合併時同步計算 IEEE CRC-32（透過 `flate2::Crc`）並與 `.crc` 檔比對大小與校驗碼
//! - 進度回報、取消清理殘檔與 `.crc` 路徑穿越防護

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use flate2::Crc;

use crate::core::ops::JobProgress;

/// 分塊讀寫緩衝區大小（64 KiB）。
const IO_BUF_SIZE: usize = 64 * 1024;

/// 單次分割允許的最大分片數量上限（避免誤輸入過小容量產生海量檔案）。
pub const MAX_SPLIT_PARTS: u32 = 9_999;

/// 分割大小單位。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SizeUnit {
    /// 位元組（1 B）。
    Bytes,
    /// KiB（1,024 B）。
    Kilobytes,
    /// MiB（1,048,576 B）。
    Megabytes,
    /// GiB（1,073,741,824 B）。
    Gigabytes,
}

impl SizeUnit {
    /// 所有可選單位。
    pub const ALL: [SizeUnit; 4] = [
        SizeUnit::Bytes,
        SizeUnit::Kilobytes,
        SizeUnit::Megabytes,
        SizeUnit::Gigabytes,
    ];

    /// 介面顯示標籤（純 ASCII）。
    pub fn label(self) -> &'static str {
        match self {
            SizeUnit::Bytes => "B",
            SizeUnit::Kilobytes => "KB",
            SizeUnit::Megabytes => "MB",
            SizeUnit::Gigabytes => "GB",
        }
    }

    /// 換算為位元組的乘數。
    pub fn multiplier(self) -> u64 {
        match self {
            SizeUnit::Bytes => 1,
            SizeUnit::Kilobytes => 1024,
            SizeUnit::Megabytes => 1024 * 1024,
            SizeUnit::Gigabytes => 1024 * 1024 * 1024,
        }
    }
}

/// 常用分割大小預設項目。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SplitPreset {
    /// 顯示名稱（純 ASCII）。
    pub label: &'static str,
    /// 每片位元組數。
    pub bytes: u64,
}

/// 內建常用分割大小預設清單。
pub const SPLIT_PRESETS: &[SplitPreset] = &[
    SplitPreset {
        label: "1.44 MB (Floppy)",
        bytes: 1_457_664,
    },
    SplitPreset {
        label: "10 MB",
        bytes: 10 * 1024 * 1024,
    },
    SplitPreset {
        label: "50 MB",
        bytes: 50 * 1024 * 1024,
    },
    SplitPreset {
        label: "100 MB",
        bytes: 100 * 1024 * 1024,
    },
    SplitPreset {
        label: "650 MB (CD)",
        bytes: 650 * 1024 * 1024,
    },
    SplitPreset {
        label: "700 MB (CD)",
        bytes: 700 * 1024 * 1024,
    },
    SplitPreset {
        label: "4.7 GB (DVD)",
        bytes: 4_700_000_000,
    },
];

/// 分割模式：依每片容量或依總份數平均分割。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitMode {
    /// 依指定最大位元組數分割。
    BySize(u64),
    /// 依指定份數平均分割。
    ByParts(u32),
}

/// 分割或合併流程的錯誤類型。
#[derive(Debug)]
pub enum SplitError {
    /// 使用者中途取消。
    Cancelled {
        /// 取消前已完成的位元組數。
        done_bytes: u64,
    },
    /// 一般錯誤訊息（I/O、參數無效、格式錯誤或目標已存在）。
    Message(String),
}

impl std::fmt::Display for SplitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SplitError::Cancelled { .. } => f.write_str("Cancelled by user."),
            SplitError::Message(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for SplitError {}

/// Total Commander `.crc` 描述檔中繼資料。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrcMetadata {
    /// 原始檔名（已驗證不含路徑分隔符或 `..`）。
    pub filename: String,
    /// 原始檔案總位元組數。
    pub size: u64,
    /// 原始檔案 IEEE CRC-32 校驗碼。
    pub crc32: u32,
}

/// 分割完成報告。
#[derive(Clone, Debug)]
pub struct SplitReport {
    /// 來源檔案路徑。
    pub source: PathBuf,
    /// 輸出目錄。
    pub dest_dir: PathBuf,
    /// 產生的 `.crc` 描述檔路徑。
    pub crc_path: PathBuf,
    /// 產生的所有分片路徑清單（依序 `.001`..`.NNN`）。
    pub parts: Vec<PathBuf>,
    /// 來源檔案總位元組數。
    pub total_bytes: u64,
    /// 來源檔案 CRC-32 校驗碼。
    pub crc32: u32,
}

/// 合併前偵測到的分片計畫。
#[derive(Clone, Debug)]
pub struct CombinePlan {
    /// 依序排列的分片檔案路徑（`.001`、`.002`...）。
    pub parts: Vec<PathBuf>,
    /// 各分片加總後的總位元組數。
    pub total_bytes: u64,
    /// 對應的 `.crc` 描述檔路徑（若有）。
    pub crc_path: Option<PathBuf>,
    /// 解析後的 `.crc` 中繼資料（若有且有效）。
    pub crc: Option<CrcMetadata>,
    /// 建議的輸出檔名（僅檔名，不含目錄）。
    pub suggested_filename: String,
}

/// 合併後的 CRC-32 與大小驗證狀態。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CombineVerification {
    /// 已與 `.crc` 比對，大小與 CRC-32 完全一致。
    VerifiedOk {
        /// 驗證通過的 CRC-32 值。
        crc32: u32,
    },
    /// `.crc` 存在但大小或 CRC-32 不符。
    Mismatch {
        /// `.crc` 記錄的預期大小。
        expected_size: u64,
        /// 實際合併後的大小。
        actual_size: u64,
        /// `.crc` 記錄的預期 CRC-32。
        expected_crc32: u32,
        /// 實際計算出的 CRC-32。
        actual_crc32: u32,
    },
    /// 未找到 `.crc` 檔，無法自動校驗。
    NoCrcFile {
        /// 實際計算出的 CRC-32（供使用者參考）。
        actual_crc32: u32,
    },
}

/// 合併完成報告。
#[derive(Clone, Debug)]
pub struct CombineReport {
    /// 合併後的輸出檔案路徑。
    pub dest_file: PathBuf,
    /// 參與合併的分片數量。
    pub parts_count: usize,
    /// 合併後的總位元組數。
    pub total_bytes: u64,
    /// 校驗結果。
    pub verification: CombineVerification,
}

/// 判斷路徑是否為 `.crc` 描述檔（不分大小寫）。
pub fn is_crc_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("crc"))
}

/// 若路徑為分片檔（例如 `foo.iso.001`、`foo.iso.1000`），回傳 `(基礎路徑, 編號)`。
///
/// 副檔名必須是 `{編號:03}` 的標準寫法（拒絕 `.0001` 這類非標準補零）。
pub fn split_part_stem(path: &Path) -> Option<(PathBuf, u32)> {
    let ext = path.extension()?.to_str()?;
    if ext.len() < 3 || !ext.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let num: u32 = ext.parse().ok()?;
    if num == 0 || format!("{num:03}") != ext {
        return None;
    }
    let file_name = path.file_name()?.to_str()?;
    let suffix_len = ext.len() + 1; // 含 '.'
    if file_name.len() <= suffix_len {
        return None;
    }
    let stem = &file_name[..file_name.len() - suffix_len];
    let base_path = match path.parent() {
        Some(parent) => parent.join(stem),
        None => PathBuf::from(stem),
    };
    Some((base_path, num))
}

/// 判斷路徑是否為可合併的檔案（`.crc`，或同組 `.001` 確實存在的分片檔）。
///
/// 分片需檢查 `.001` 是否存在，避免 `photo.2024` 這類數字副檔名被誤判。
pub fn is_combinable_file(path: &Path) -> bool {
    is_crc_file(path)
        || split_part_stem(path).is_some_and(|(base, _)| part_path(&base, 1).is_file())
}

/// 為基礎路徑加上分片副檔名（`.001`..`.999`，超過則自然延伸為 `.1000`）。
pub fn part_path(base: &Path, index: u32) -> PathBuf {
    let mut os = OsString::from(base.as_os_str());
    os.push(format!(".{index:03}"));
    PathBuf::from(os)
}

/// 為基礎路徑加上 `.crc` 副檔名。
pub fn crc_path_for(base: &Path) -> PathBuf {
    let mut os = OsString::from(base.as_os_str());
    os.push(".crc");
    PathBuf::from(os)
}

/// 依據來源檔案大小與分割模式，計算 `(每片大小位元組數, 預估分片數量)`。
pub fn compute_part_plan(file_size: u64, mode: SplitMode) -> Result<(u64, u32), SplitError> {
    match mode {
        SplitMode::BySize(part_size) => {
            if part_size == 0 {
                return Err(SplitError::Message(
                    "Part size must be greater than zero.".into(),
                ));
            }
            let parts = if file_size == 0 {
                1u64
            } else {
                file_size.div_ceil(part_size)
            };
            if parts > u64::from(MAX_SPLIT_PARTS) {
                return Err(SplitError::Message(format!(
                    "Too many parts ({parts}); maximum supported is {MAX_SPLIT_PARTS}."
                )));
            }
            Ok((part_size, parts as u32))
        }
        SplitMode::ByParts(requested_parts) => {
            if requested_parts == 0 {
                return Err(SplitError::Message(
                    "Number of parts must be at least 1.".into(),
                ));
            }
            if requested_parts > MAX_SPLIT_PARTS {
                return Err(SplitError::Message(format!(
                    "Too many parts ({requested_parts}); maximum supported is {MAX_SPLIT_PARTS}."
                )));
            }
            if file_size == 0 {
                return Ok((1, 1));
            }
            let effective_parts = u64::from(requested_parts).min(file_size);
            let part_size = file_size.div_ceil(effective_parts);
            let actual_parts = file_size.div_ceil(part_size) as u32;
            Ok((part_size, actual_parts))
        }
    }
}

/// 驗證 `.crc` 內的檔名安全（不可為空、不可含路徑分隔符、不可為 `.` 或 `..`）。
fn validate_crc_filename(name: &str) -> Result<String, SplitError> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
    {
        return Err(SplitError::Message(format!(
            "Unsafe or invalid filename in .crc file: {trimmed:?}"
        )));
    }
    Ok(trimmed.to_string())
}

/// 產生 Total Commander 相容 `.crc` 描述檔內容。
pub fn format_crc_content(meta: &CrcMetadata) -> String {
    format!(
        "filename={}\r\nsize={}\r\ncrc32={:08X}\r\n",
        meta.filename, meta.size, meta.crc32
    )
}

/// 解析 Total Commander `.crc` 描述檔文字內容。
pub fn parse_crc_content(content: &str) -> Result<CrcMetadata, SplitError> {
    let text = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut filename: Option<String> = None;
    let mut size: Option<u64> = None;
    let mut crc32: Option<u32> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let key_lower = key.trim().to_ascii_lowercase();
        let val_trimmed = val.trim();
        match key_lower.as_str() {
            "filename" => {
                filename = Some(validate_crc_filename(val_trimmed)?);
            }
            "size" => {
                let parsed = val_trimmed.parse::<u64>().map_err(|_| {
                    SplitError::Message(format!("Invalid size in .crc file: {val_trimmed:?}"))
                })?;
                size = Some(parsed);
            }
            "crc32" => {
                if val_trimmed.is_empty() || val_trimmed.len() > 8 {
                    return Err(SplitError::Message(format!(
                        "Invalid crc32 in .crc file: {val_trimmed:?}"
                    )));
                }
                let parsed = u32::from_str_radix(val_trimmed, 16).map_err(|_| {
                    SplitError::Message(format!("Invalid crc32 in .crc file: {val_trimmed:?}"))
                })?;
                crc32 = Some(parsed);
            }
            _ => {}
        }
    }

    let filename = filename
        .ok_or_else(|| SplitError::Message("Missing 'filename=' entry in .crc file.".into()))?;
    let size =
        size.ok_or_else(|| SplitError::Message("Missing 'size=' entry in .crc file.".into()))?;
    let crc32 =
        crc32.ok_or_else(|| SplitError::Message("Missing 'crc32=' entry in .crc file.".into()))?;

    Ok(CrcMetadata {
        filename,
        size,
        crc32,
    })
}

/// 讀取並解析磁碟上的 `.crc` 描述檔。
pub fn parse_crc_file(path: &Path) -> Result<CrcMetadata, SplitError> {
    let bytes = fs::read(path).map_err(|e| {
        SplitError::Message(format!(
            "Failed to read .crc file '{}': {e}",
            path.display()
        ))
    })?;
    let content = String::from_utf8_lossy(&bytes);
    parse_crc_content(&content)
}

/// 讀取資料，遇到 `ErrorKind::Interrupted` 時自動重試。
fn read_retry(reader: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        match reader.read(buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            other => return other,
        }
    }
}

/// 若已要求取消，回傳 `SplitError::Cancelled`。
fn check_cancel(cancel: &AtomicBool, done_bytes: u64) -> Result<(), SplitError> {
    if cancel.load(Ordering::Relaxed) {
        Err(SplitError::Cancelled { done_bytes })
    } else {
        Ok(())
    }
}

/// 判斷兩個既有路徑是否指向同一個檔案（涵蓋 `./`、大小寫不敏感檔案系統、symlink 與 hardlink）。
fn is_same_file(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (fs::metadata(a), fs::metadata(b)) {
            (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        match (fs::canonicalize(a), fs::canonicalize(b)) {
            (Ok(x), Ok(y)) => x == y,
            _ => false,
        }
    }
}

/// 在目標檔案同一目錄建立不重複的暫存檔，回傳 `(檔案, 暫存路徑)`。
fn create_temp_beside(dest: &Path) -> Result<(File, PathBuf), SplitError> {
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "combined".to_string());
    let dir = dest.parent().unwrap_or_else(|| Path::new(""));
    let mut last_err = None;
    for n in 0..1000u32 {
        let tmp = dir.join(format!(".{name}.{n}.rscombine-tmp"));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(file) => return Ok((file, tmp)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                last_err = Some(e);
                break;
            }
        }
    }
    Err(SplitError::Message(match last_err {
        Some(e) => format!(
            "Failed to create temporary file in '{}': {e}",
            dir.display()
        ),
        None => format!("Failed to create temporary file in '{}'.", dir.display()),
    }))
}

/// 將單一檔案依指定模式分割至 `dest_dir`，並產生 `.crc` 描述檔（支援進度與取消）。
pub fn split_file_controlled<F>(
    source: &Path,
    dest_dir: &Path,
    mode: SplitMode,
    overwrite: bool,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<SplitReport, SplitError>
where
    F: FnMut(&JobProgress),
{
    let meta = fs::metadata(source).map_err(|e| {
        SplitError::Message(format!("Failed to inspect '{}': {e}", source.display()))
    })?;
    if !meta.is_file() {
        return Err(SplitError::Message(format!(
            "'{}' is not a regular file.",
            source.display()
        )));
    }
    let file_size = meta.len();
    let source_name = source
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| SplitError::Message("Source file has an invalid UTF-8 name.".into()))?
        .to_string();

    let (part_size, expected_parts) = compute_part_plan(file_size, mode)?;

    fs::create_dir_all(dest_dir).map_err(|e| {
        SplitError::Message(format!(
            "Failed to create output directory '{}': {e}",
            dest_dir.display()
        ))
    })?;

    let base_out = dest_dir.join(&source_name);
    let crc_out = crc_path_for(&base_out);

    // 預先計算所有輸出路徑並檢查是否會覆寫既有檔案。
    let planned_parts: Vec<PathBuf> = (1..=expected_parts)
        .map(|i| part_path(&base_out, i))
        .collect();
    // 緊接在最後一片之後的舊分片（例如先前切得較多份）會在合併時被一併串入。
    let stale_parts: Vec<PathBuf> = (expected_parts + 1..=MAX_SPLIT_PARTS)
        .map(|i| part_path(&base_out, i))
        .take_while(|p| p.is_file())
        .collect();
    if overwrite {
        for p in &stale_parts {
            fs::remove_file(p).map_err(|e| {
                SplitError::Message(format!(
                    "Failed to remove stale part '{}': {e}",
                    p.display()
                ))
            })?;
        }
    } else {
        let existing = std::iter::once(&crc_out)
            .chain(&planned_parts)
            .chain(stale_parts.first())
            .find(|p| p.exists());
        if let Some(p) = existing {
            return Err(SplitError::Message(format!(
                "Output file already exists: '{}'",
                p.display()
            )));
        }
    }

    let mut reader = File::open(source)
        .map_err(|e| SplitError::Message(format!("Failed to open '{}': {e}", source.display())))?;

    let mut progress = JobProgress {
        phase: "Splitting".into(),
        current: source_name.clone(),
        items_done: 0,
        items_total: u64::from(expected_parts),
        bytes_done: 0,
        bytes_total: file_size,
        work_ratio: None,
    };
    on_progress(&progress);

    let mut crc = Crc::new();
    let mut buf = vec![0u8; IO_BUF_SIZE];
    let mut created_parts: Vec<PathBuf> = Vec::with_capacity(expected_parts as usize);

    // 取消或發生錯誤時清理已建立的分片檔（寫入端已在閉包結束時關閉，Windows 上才能刪除）。
    let cleanup = |paths: &[PathBuf]| {
        for p in paths {
            let _ = fs::remove_file(p);
        }
    };

    for (idx, out_path) in planned_parts.iter().enumerate() {
        let result = (|| -> Result<(), SplitError> {
            check_cancel(cancel, progress.bytes_done)?;
            progress.current = out_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| source_name.clone());
            on_progress(&progress);

            let mut writer = File::create(out_path).map_err(|e| {
                SplitError::Message(format!("Failed to create '{}': {e}", out_path.display()))
            })?;
            created_parts.push(out_path.clone());

            let mut remaining_in_part =
                part_size.min(file_size.saturating_sub(progress.bytes_done));
            while remaining_in_part > 0 {
                check_cancel(cancel, progress.bytes_done)?;
                let to_read = (remaining_in_part as usize).min(buf.len());
                let n = read_retry(&mut reader, &mut buf[..to_read]).map_err(|e| {
                    SplitError::Message(format!("Failed reading '{}': {e}", source.display()))
                })?;
                if n == 0 {
                    break;
                }
                writer.write_all(&buf[..n]).map_err(|e| {
                    SplitError::Message(format!("Failed writing '{}': {e}", out_path.display()))
                })?;
                crc.update(&buf[..n]);
                remaining_in_part -= n as u64;
                progress.bytes_done += n as u64;
                on_progress(&progress);
            }

            writer.flush().map_err(|e| {
                SplitError::Message(format!("Failed flushing '{}': {e}", out_path.display()))
            })?;
            progress.items_done = (idx + 1) as u64;
            on_progress(&progress);
            Ok(())
        })();
        if let Err(err) = result {
            cleanup(&created_parts);
            return Err(err);
        }
    }

    let crc32 = crc.sum();
    let crc_meta = CrcMetadata {
        filename: source_name,
        size: progress.bytes_done,
        crc32,
    };
    let crc_content = format_crc_content(&crc_meta);
    fs::write(&crc_out, crc_content.as_bytes()).map_err(|e| {
        cleanup(&created_parts);
        SplitError::Message(format!(
            "Failed to write .crc file '{}': {e}",
            crc_out.display()
        ))
    })?;

    Ok(SplitReport {
        source: source.to_path_buf(),
        dest_dir: dest_dir.to_path_buf(),
        crc_path: crc_out,
        parts: created_parts,
        total_bytes: progress.bytes_done,
        crc32,
    })
}

/// 掃描目標 `.crc` 或 `.001`/`.002`... 分片，產生合併計畫。
pub fn inspect_combine_target(target: &Path) -> Result<CombinePlan, SplitError> {
    let base_path = if is_crc_file(target) {
        let file_name = target
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| SplitError::Message("Invalid .crc file name.".into()))?;
        let stem = &file_name[..file_name.len() - 4]; // 去掉 ".crc"
        if stem.is_empty() {
            return Err(SplitError::Message("Invalid .crc file name.".into()));
        }
        match target.parent() {
            Some(parent) => parent.join(stem),
            None => PathBuf::from(stem),
        }
    } else if let Some((base, _num)) = split_part_stem(target) {
        base
    } else {
        return Err(SplitError::Message(
            "Select a .001 (or .002...) split part or a .crc file to combine.".into(),
        ));
    };

    let first = part_path(&base_path, 1);
    if !first.is_file() {
        return Err(SplitError::Message(format!(
            "First split part '{}' was not found.",
            first.display()
        )));
    }

    let candidate_crc = crc_path_for(&base_path);
    let (crc_path, crc) = if candidate_crc.is_file() {
        let parsed = parse_crc_file(&candidate_crc)?;
        (Some(candidate_crc), Some(parsed))
    } else {
        (None, None)
    };

    let mut parts = Vec::new();
    let mut total_bytes = 0u64;
    for idx in 1..=MAX_SPLIT_PARTS {
        let p = part_path(&base_path, idx);
        match fs::metadata(&p) {
            Ok(m) if m.is_file() => {
                total_bytes = total_bytes.saturating_add(m.len());
                parts.push(p);
            }
            _ => break,
        }
        // 已湊滿 `.crc` 記錄的大小就停止，避免把殘留的舊分片串進來。
        if crc.as_ref().is_some_and(|meta| total_bytes >= meta.size) {
            break;
        }
    }

    let suggested_filename = if let Some(ref meta) = crc {
        meta.filename.clone()
    } else {
        base_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "combined.bin".to_string())
    };

    Ok(CombinePlan {
        parts,
        total_bytes,
        crc_path,
        crc,
        suggested_filename,
    })
}

/// 依 `CombinePlan` 將所有分片依序合併為單一檔案，並進行 CRC-32 校驗（支援進度與取消）。
///
/// 先寫入同目錄暫存檔，完成後才 rename 為目標檔；失敗或取消時既有目標檔保持不變。
pub fn combine_files_controlled<F>(
    plan: &CombinePlan,
    dest_file: &Path,
    overwrite: bool,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<CombineReport, SplitError>
where
    F: FnMut(&JobProgress),
{
    if plan.parts.is_empty() {
        return Err(SplitError::Message("No split parts to combine.".into()));
    }

    // 避免輸出檔案與任一輸入檔相同（含不同寫法、大小寫或連結指向同一檔案）。
    if plan
        .parts
        .iter()
        .chain(plan.crc_path.iter())
        .any(|p| p == dest_file || is_same_file(p, dest_file))
    {
        return Err(SplitError::Message(
            "Output file cannot be the same as one of the input split parts.".into(),
        ));
    }

    if !overwrite && dest_file.exists() {
        return Err(SplitError::Message(format!(
            "Output file already exists: '{}'",
            dest_file.display()
        )));
    }

    if let Some(parent) = dest_file.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| {
            SplitError::Message(format!(
                "Failed to create output directory '{}': {e}",
                parent.display()
            ))
        })?;
    }

    let (tmp_file, tmp_path) = create_temp_beside(dest_file)?;

    let mut progress = JobProgress {
        phase: "Combining".into(),
        current: dest_file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        items_done: 0,
        items_total: plan.parts.len() as u64,
        bytes_done: 0,
        bytes_total: plan.total_bytes,
        work_ratio: None,
    };
    on_progress(&progress);

    // 寫入端在閉包內持有，結束時即關閉，之後才刪除或 rename 暫存檔。
    let result = (|| -> Result<u32, SplitError> {
        let mut writer = tmp_file;
        let mut crc = Crc::new();
        let mut buf = vec![0u8; IO_BUF_SIZE];
        for (idx, part) in plan.parts.iter().enumerate() {
            check_cancel(cancel, progress.bytes_done)?;
            progress.current = part
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            on_progress(&progress);

            let mut reader = File::open(part).map_err(|e| {
                SplitError::Message(format!("Failed to open part '{}': {e}", part.display()))
            })?;
            loop {
                check_cancel(cancel, progress.bytes_done)?;
                let n = read_retry(&mut reader, &mut buf).map_err(|e| {
                    SplitError::Message(format!("Failed reading part '{}': {e}", part.display()))
                })?;
                if n == 0 {
                    break;
                }
                writer.write_all(&buf[..n]).map_err(|e| {
                    SplitError::Message(format!("Failed writing '{}': {e}", dest_file.display()))
                })?;
                crc.update(&buf[..n]);
                progress.bytes_done += n as u64;
                on_progress(&progress);
            }
            progress.items_done = (idx + 1) as u64;
            on_progress(&progress);
        }
        writer.flush().map_err(|e| {
            SplitError::Message(format!("Failed flushing '{}': {e}", dest_file.display()))
        })?;
        Ok(crc.sum())
    })();

    let actual_crc32 = match result {
        Ok(crc32) => crc32,
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
    };
    if !overwrite && dest_file.exists() {
        let _ = fs::remove_file(&tmp_path);
        return Err(SplitError::Message(format!(
            "Output file already exists: '{}'",
            dest_file.display()
        )));
    }
    fs::rename(&tmp_path, dest_file).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        SplitError::Message(format!(
            "Failed to move combined file to '{}': {e}",
            dest_file.display()
        ))
    })?;

    let actual_size = progress.bytes_done;
    let verification = match &plan.crc {
        Some(meta) if meta.size == actual_size && meta.crc32 == actual_crc32 => {
            CombineVerification::VerifiedOk {
                crc32: actual_crc32,
            }
        }
        Some(meta) => CombineVerification::Mismatch {
            expected_size: meta.size,
            actual_size,
            expected_crc32: meta.crc32,
            actual_crc32,
        },
        None => CombineVerification::NoCrcFile { actual_crc32 },
    };

    Ok(CombineReport {
        dest_file: dest_file.to_path_buf(),
        parts_count: plan.parts.len(),
        total_bytes: actual_size,
        verification,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "rscommander_split_test_{tag}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn split_and_combine_roundtrip_verifies_crc() {
        let dir = make_temp_dir("roundtrip");
        let src = dir.join("sample.bin");
        let out_parts = dir.join("parts");
        let out_combined = dir.join("restored");

        // 建立 250 KiB 可重複驗證的測試資料。
        let data: Vec<u8> = (0..(250 * 1024)).map(|i| (i % 251) as u8).collect();
        fs::write(&src, &data).unwrap();

        let cancel = AtomicBool::new(false);
        let report = split_file_controlled(
            &src,
            &out_parts,
            SplitMode::BySize(100 * 1024),
            false,
            &cancel,
            |_| {},
        )
        .unwrap();

        assert_eq!(report.parts.len(), 3);
        assert_eq!(report.total_bytes, data.len() as u64);
        assert!(report.crc_path.is_file());

        // 從 .001 觸發合併。
        let plan = inspect_combine_target(&report.parts[0]).unwrap();
        assert_eq!(plan.parts.len(), 3);
        assert_eq!(plan.suggested_filename, "sample.bin");
        assert!(plan.crc.is_some());

        let dest_file = out_combined.join(&plan.suggested_filename);
        let combine_report =
            combine_files_controlled(&plan, &dest_file, false, &cancel, |_| {}).unwrap();
        assert_eq!(
            combine_report.verification,
            CombineVerification::VerifiedOk {
                crc32: report.crc32
            }
        );
        assert_eq!(fs::read(&dest_file).unwrap(), data);

        // 也確認從 .crc 觸發 inspect_combine_target 會得到相同結果。
        let plan_from_crc = inspect_combine_target(&report.crc_path).unwrap();
        assert_eq!(plan_from_crc.parts, plan.parts);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn split_by_parts_handles_remainder_and_empty_file() {
        let dir = make_temp_dir("by_parts");
        let src = dir.join("odd.dat");
        let data = b"0123456789abc"; // 13 bytes / 4 parts -> 4, 4, 4, 1
        fs::write(&src, data).unwrap();

        let cancel = AtomicBool::new(false);
        let report =
            split_file_controlled(&src, &dir, SplitMode::ByParts(4), false, &cancel, |_| {})
                .unwrap();
        assert_eq!(report.parts.len(), 4);
        let sizes: Vec<u64> = report
            .parts
            .iter()
            .map(|p| fs::metadata(p).unwrap().len())
            .collect();
        assert_eq!(sizes, vec![4, 4, 4, 1]);

        // 空檔案應切成 1 個空分片與 .crc。
        let empty = dir.join("empty.txt");
        fs::write(&empty, b"").unwrap();
        let empty_dir = dir.join("empty_out");
        let empty_report = split_file_controlled(
            &empty,
            &empty_dir,
            SplitMode::ByParts(5),
            false,
            &cancel,
            |_| {},
        )
        .unwrap();
        assert_eq!(empty_report.parts.len(), 1);
        assert_eq!(empty_report.total_bytes, 0);
        assert_eq!(empty_report.crc32, 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn combine_detects_corrupted_part_mismatch() {
        let dir = make_temp_dir("mismatch");
        let src = dir.join("doc.txt");
        fs::write(&src, b"Hello Total Commander split and combine test!").unwrap();

        let cancel = AtomicBool::new(false);
        let report =
            split_file_controlled(&src, &dir, SplitMode::BySize(16), false, &cancel, |_| {})
                .unwrap();

        // 竄改第二片的一個位元組。
        let mut part2 = fs::read(&report.parts[1]).unwrap();
        part2[0] ^= 0xFF;
        fs::write(&report.parts[1], &part2).unwrap();

        let plan = inspect_combine_target(&report.crc_path).unwrap();
        let dest = dir.join("restored.txt");
        let combine_report =
            combine_files_controlled(&plan, &dest, false, &cancel, |_| {}).unwrap();
        assert!(matches!(
            combine_report.verification,
            CombineVerification::Mismatch { .. }
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn combine_without_crc_succeeds_with_no_crc_status() {
        let dir = make_temp_dir("no_crc");
        let p1 = dir.join("archive.tar.001");
        let p2 = dir.join("archive.tar.002");
        fs::write(&p1, b"part-one-").unwrap();
        fs::write(&p2, b"part-two").unwrap();

        let plan = inspect_combine_target(&p1).unwrap();
        assert!(plan.crc.is_none());
        assert_eq!(plan.suggested_filename, "archive.tar");

        let dest = dir.join("out").join(&plan.suggested_filename);
        let cancel = AtomicBool::new(false);
        let report = combine_files_controlled(&plan, &dest, false, &cancel, |_| {}).unwrap();
        assert!(matches!(
            report.verification,
            CombineVerification::NoCrcFile { .. }
        ));
        assert_eq!(fs::read(&dest).unwrap(), b"part-one-part-two");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_crc_rejects_path_traversal_and_accepts_bom() {
        let bom_ok = "\u{feff}filename=report.pdf\r\nsize=42\r\ncrc32=00a1b2c3\r\n";
        let meta = parse_crc_content(bom_ok).unwrap();
        assert_eq!(meta.filename, "report.pdf");
        assert_eq!(meta.size, 42);
        assert_eq!(meta.crc32, 0x00A1_B2C3);

        let evil = "filename=../evil.sh\r\nsize=10\r\ncrc32=12345678\r\n";
        assert!(parse_crc_content(evil).is_err());

        let evil_win = "filename=sub\\evil.exe\r\nsize=10\r\ncrc32=12345678\r\n";
        assert!(parse_crc_content(evil_win).is_err());
    }

    #[test]
    fn split_enforces_max_parts_and_cleans_up_on_cancel() {
        let err = compute_part_plan(100_000, SplitMode::BySize(1)).unwrap_err();
        assert!(err.to_string().contains("Too many parts"));

        let dir = make_temp_dir("cancel");
        let src = dir.join("big.bin");
        fs::write(&src, vec![0xAB; 128 * 1024]).unwrap();

        let cancel = AtomicBool::new(true);
        let err = split_file_controlled(
            &src,
            &dir,
            SplitMode::BySize(32 * 1024),
            false,
            &cancel,
            |_| {},
        )
        .unwrap_err();
        assert!(matches!(err, SplitError::Cancelled { .. }));
        assert!(!dir.join("big.bin.001").exists());
        assert!(!dir.join("big.bin.crc").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn combine_rejects_output_that_is_an_input_part_under_another_spelling() {
        let dir = make_temp_dir("same_file");
        let p1 = dir.join("data.bin.001");
        let p2 = dir.join("data.bin.002");
        fs::write(&p1, b"first").unwrap();
        fs::write(&p2, b"second").unwrap();

        let plan = inspect_combine_target(&p1).unwrap();
        let cancel = AtomicBool::new(false);
        let alias = dir.join(".").join("data.bin.001");
        let err = combine_files_controlled(&plan, &alias, true, &cancel, |_| {}).unwrap_err();
        assert!(err.to_string().contains("same as one of the input"));

        #[cfg(unix)]
        {
            let link = dir.join("link.bin");
            std::os::unix::fs::symlink(&p1, &link).unwrap();
            assert!(combine_files_controlled(&plan, &link, true, &cancel, |_| {}).is_err());
        }
        assert_eq!(fs::read(&p1).unwrap(), b"first");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resplit_handles_stale_trailing_parts() {
        let dir = make_temp_dir("stale");
        let src = dir.join("src").join("movie.mkv");
        fs::create_dir_all(src.parent().unwrap()).unwrap();
        fs::write(&src, vec![7u8; 50]).unwrap();
        let out = dir.join("out");
        let cancel = AtomicBool::new(false);

        split_file_controlled(&src, &out, SplitMode::ByParts(5), false, &cancel, |_| {}).unwrap();
        assert!(out.join("movie.mkv.005").is_file());

        // 未勾覆寫：殘留的 .004 會被合併串入，應拒絕。
        fs::remove_file(out.join("movie.mkv.001")).unwrap();
        fs::remove_file(out.join("movie.mkv.002")).unwrap();
        fs::remove_file(out.join("movie.mkv.003")).unwrap();
        fs::remove_file(out.join("movie.mkv.crc")).unwrap();
        let err = split_file_controlled(&src, &out, SplitMode::ByParts(3), false, &cancel, |_| {})
            .unwrap_err();
        assert!(err.to_string().contains("movie.mkv.004"));

        // 勾覆寫：舊的 .004/.005 會被刪除。
        split_file_controlled(&src, &out, SplitMode::ByParts(3), true, &cancel, |_| {}).unwrap();
        assert!(out.join("movie.mkv.003").is_file());
        assert!(!out.join("movie.mkv.004").exists());
        assert!(!out.join("movie.mkv.005").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn combine_stops_at_crc_size_and_ignores_leftover_parts() {
        let dir = make_temp_dir("crc_stop");
        let src = dir.join("a.txt");
        fs::write(&src, b"abcdefghij").unwrap();
        let cancel = AtomicBool::new(false);
        let report =
            split_file_controlled(&src, &dir, SplitMode::BySize(4), false, &cancel, |_| {})
                .unwrap();
        assert_eq!(report.parts.len(), 3);
        fs::write(dir.join("a.txt.004"), b"STALE").unwrap();

        let plan = inspect_combine_target(&report.crc_path).unwrap();
        assert_eq!(plan.parts.len(), 3);
        let dest = dir.join("restored.txt");
        let combined = combine_files_controlled(&plan, &dest, false, &cancel, |_| {}).unwrap();
        assert!(matches!(
            combined.verification,
            CombineVerification::VerifiedOk { .. }
        ));
        assert_eq!(fs::read(&dest).unwrap(), b"abcdefghij");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancelled_overwrite_keeps_existing_output_and_leaves_no_temp() {
        let dir = make_temp_dir("keep_dest");
        let p1 = dir.join("x.bin.001");
        fs::write(&p1, b"new-data").unwrap();
        let dest = dir.join("x.bin");
        fs::write(&dest, b"old-data").unwrap();

        let plan = inspect_combine_target(&p1).unwrap();
        let cancel = AtomicBool::new(true);
        let err = combine_files_controlled(&plan, &dest, true, &cancel, |_| {}).unwrap_err();
        assert!(matches!(err, SplitError::Cancelled { .. }));
        assert_eq!(fs::read(&dest).unwrap(), b"old-data");
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with("rscombine-tmp"))
            .collect();
        assert!(leftovers.is_empty());

        // 未取消時覆寫成功。
        let cancel = AtomicBool::new(false);
        combine_files_controlled(&plan, &dest, true, &cancel, |_| {}).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"new-data");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn part_names_use_three_digits_and_reject_unrelated_numeric_extensions() {
        let base = Path::new("dir/file.iso");
        assert_eq!(part_path(base, 7), Path::new("dir/file.iso.007"));
        assert_eq!(part_path(base, 1000), Path::new("dir/file.iso.1000"));
        assert_eq!(
            split_part_stem(Path::new("dir/file.iso.1000")),
            Some((PathBuf::from("dir/file.iso"), 1000))
        );
        assert_eq!(split_part_stem(Path::new("dir/file.iso.0001")), None);
        assert_eq!(split_part_stem(Path::new("dir/file.iso.000")), None);

        let dir = make_temp_dir("numeric_ext");
        let photo = dir.join("photo.2024");
        fs::write(&photo, b"x").unwrap();
        assert!(!is_combinable_file(&photo));
        fs::write(dir.join("photo.001"), b"x").unwrap();
        assert!(is_combinable_file(&photo));

        let _ = fs::remove_dir_all(&dir);
    }
}
