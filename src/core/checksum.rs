//! 檔案雜湊計算與校驗（SHA-256 / MD5）。
//!
//! 支援：
//! - 對單一／多個檔案與資料夾（遞迴）計算 SHA-256 或 MD5
//! - 輸出標準 GNU coreutils / Total Commander 相容校驗檔（`<hex> *<rel_path>`）
//! - 選擇輸出單一校驗檔或為每個檔案各建獨立校驗檔
//! - 解析並驗證 `.sha256` / `.md5` 校驗檔（同時相容 GNU 與 BSD 格式）
//! - 進度回報與中途取消（沿用 `JobProgress`）

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use md5::Md5;
use sha2::{Digest, Sha256};

use crate::core::ops::JobProgress;

/// 分塊讀取緩衝區大小（64 KiB）。
const HASH_BUF_SIZE: usize = 64 * 1024;

/// 支援的雜湊演算法。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChecksumAlgo {
    /// SHA-256（64 位十六進位字元，副檔名 `.sha256`）。
    Sha256,
    /// MD5（32 位十六進位字元，副檔名 `.md5`）。
    Md5,
}

impl ChecksumAlgo {
    /// 所有支援的演算法清單。
    pub const ALL: [ChecksumAlgo; 2] = [ChecksumAlgo::Sha256, ChecksumAlgo::Md5];

    /// 對應的小寫副檔名（不含點號）。
    pub fn ext(self) -> &'static str {
        match self {
            ChecksumAlgo::Sha256 => "sha256",
            ChecksumAlgo::Md5 => "md5",
        }
    }

    /// 顯示名稱（純 ASCII）。
    pub fn label(self) -> &'static str {
        match self {
            ChecksumAlgo::Sha256 => "SHA-256",
            ChecksumAlgo::Md5 => "MD5",
        }
    }

    /// 雜湊十六進位字串長度。
    pub fn hex_len(self) -> usize {
        match self {
            ChecksumAlgo::Sha256 => 64,
            ChecksumAlgo::Md5 => 32,
        }
    }

    /// 依檔案副檔名判斷演算法（不分大小寫）。
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "sha256" => Some(ChecksumAlgo::Sha256),
            "md5" => Some(ChecksumAlgo::Md5),
            _ => None,
        }
    }

    /// 依十六進位字串長度推斷演算法。
    pub fn from_hex_len(len: usize) -> Option<Self> {
        match len {
            64 => Some(ChecksumAlgo::Sha256),
            32 => Some(ChecksumAlgo::Md5),
            _ => None,
        }
    }
}

/// 判斷路徑是否為支援的校驗檔（`.sha256` 或 `.md5`）。
pub fn is_checksum_file(path: &Path) -> bool {
    ChecksumAlgo::from_path(path).is_some()
}

/// 雜湊建立或驗證流程的錯誤類型。
#[derive(Debug)]
pub enum ChecksumError {
    /// 使用者中途取消。
    Cancelled {
        /// 取消前已處理完成的檔案數。
        done_files: usize,
        /// 取消前已處理的位元組數。
        done_bytes: u64,
    },
    /// 一般錯誤訊息（I/O、格式錯誤或驗證失敗）。
    Message(String),
}

impl std::fmt::Display for ChecksumError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ChecksumError::Cancelled { done_files, .. } => {
                write!(f, "Cancelled after {done_files} file(s).")
            }
            ChecksumError::Message(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for ChecksumError {}

/// 建立校驗檔的輸出模式。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChecksumOutput {
    /// 全部寫入單一校驗檔。
    SingleFile(PathBuf),
    /// 每個檔案在同目錄各建一個 `<檔名>.<ext>` 校驗檔。
    SeparatePerFile,
}

/// 掃描後的待計算檔案項目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChecksumTarget {
    /// 檔案完整路徑。
    pub path: PathBuf,
    /// 寫入單一校驗檔時使用的相對路徑（POSIX `/` 分隔符）。
    pub rel_path: String,
    /// 檔案大小（位元組）。
    pub size: u64,
}

/// 單筆已計算完成的雜湊紀錄。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChecksumCreateEntry {
    /// 寫入校驗檔的相對路徑。
    pub rel_path: String,
    /// 計算出的小寫十六進位雜湊值。
    pub digest: String,
    /// 寫入的校驗檔路徑。
    pub output_file: PathBuf,
}

/// 建立校驗檔的完成報告。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChecksumCreateReport {
    /// 使用的演算法。
    pub algo: ChecksumAlgo,
    /// 已計算完成的項目列表。
    pub entries: Vec<ChecksumCreateEntry>,
    /// 實際寫出的校驗檔數量（單一模式為 1，個別模式等於檔案數）。
    pub files_written: usize,
    /// 總處理位元組數。
    pub bytes_processed: u64,
}

/// 解析自校驗檔的一筆項目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChecksumLine {
    /// 來源檔案中的行號（1 起算）。
    pub line_no: usize,
    /// 預期的十六進位雜湊值（已轉小寫）。
    pub expected: String,
    /// 檔案相對路徑字串。
    pub rel_path: String,
    /// 該行對應的演算法。
    pub algo: ChecksumAlgo,
    /// 檔名中的 `\` 為字元本身而非路徑分隔符（GNU 跳脫行，非 Windows）。
    pub literal_backslash: bool,
}

/// 單一檔案的驗證狀態。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VerifyStatus {
    /// 雜湊值相符。
    Ok,
    /// 雜湊值不符。
    Mismatch { actual: String },
    /// 目標檔案不存在。
    Missing,
    /// 讀取或路徑檢查發生錯誤。
    Error(String),
}

/// 單一檔案的驗證結果項目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifyItem {
    /// 校驗檔內記載的相對路徑。
    pub rel_path: String,
    /// 預期的雜湊值（小寫十六進位）。
    pub expected: String,
    /// 使用的演算法。
    pub algo: ChecksumAlgo,
    /// 驗證狀態。
    pub status: VerifyStatus,
}

/// 校驗檔驗證的總結報告。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChecksumVerifyReport {
    /// 驗證的校驗檔路徑。
    pub checksum_file: PathBuf,
    /// 逐筆驗證結果。
    pub items: Vec<VerifyItem>,
    /// 通過數量。
    pub ok_count: usize,
    /// 不符數量。
    pub mismatch_count: usize,
    /// 遺失數量。
    pub missing_count: usize,
    /// 錯誤數量。
    pub error_count: usize,
    /// 總處理位元組數。
    pub bytes_processed: u64,
}

impl ChecksumVerifyReport {
    /// 是否有任何失敗（不符、遺失或錯誤）。
    pub fn has_failures(&self) -> bool {
        self.mismatch_count > 0 || self.missing_count > 0 || self.error_count > 0
    }
}

/// 依來源與基準目錄產生預設的單一校驗檔路徑。
///
/// - 單一來源：`<base_dir>/<來源名稱>.<ext>`
/// - 多個來源：`<base_dir>/<基準目錄名稱>.<ext>`（若無目錄名稱則用 `checksums.<ext>`）
pub fn default_checksum_path(sources: &[PathBuf], base_dir: &Path, algo: ChecksumAlgo) -> PathBuf {
    let ext = algo.ext();
    let stem = if sources.len() == 1 {
        sources[0]
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("checksums")
            .to_string()
    } else {
        base_dir
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("checksums")
            .to_string()
    };
    base_dir.join(format!("{stem}.{ext}"))
}

/// 切換演算法時，若路徑尾端已是 `.sha256` 或 `.md5`，將其替換成新演算法副檔名。
pub fn replace_checksum_ext(raw_path: &str, algo: ChecksumAlgo) -> String {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return trimmed.to_string();
    }
    let lower = trimmed.to_ascii_lowercase();
    for old in [".sha256", ".md5"] {
        if lower.ends_with(old) {
            let prefix = &trimmed[..trimmed.len() - old.len()];
            return format!("{prefix}.{}", algo.ext());
        }
    }
    trimmed.to_string()
}

/// 將位元組切片轉為小寫十六進位字串。
fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// 讀取下一塊資料；遇到 `ErrorKind::Interrupted`（例如網路磁碟上的 EINTR）時重試。
fn read_chunk(file: &mut File, buf: &mut [u8], path: &Path) -> Result<usize, ChecksumError> {
    loop {
        match file.read(buf) {
            Ok(n) => return Ok(n),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(ChecksumError::Message(format!("{}: {e}", path.display()))),
        }
    }
}

/// 計算單一檔案的雜湊值，支援分塊進度回報與取消檢查。
pub fn hash_file(
    path: &Path,
    algo: ChecksumAlgo,
    cancel: &AtomicBool,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<String, ChecksumError> {
    let mut file =
        File::open(path).map_err(|e| ChecksumError::Message(format!("{}: {e}", path.display())))?;
    let mut buf = [0u8; HASH_BUF_SIZE];

    match algo {
        ChecksumAlgo::Sha256 => {
            let mut hasher = Sha256::new();
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return Err(ChecksumError::Cancelled {
                        done_files: 0,
                        done_bytes: 0,
                    });
                }
                let n = read_chunk(&mut file, &mut buf, path)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
                on_bytes(n as u64);
            }
            let digest = hasher.finalize();
            Ok(bytes_to_hex(digest.as_slice()))
        }
        ChecksumAlgo::Md5 => {
            let mut hasher = Md5::new();
            loop {
                if cancel.load(Ordering::Relaxed) {
                    return Err(ChecksumError::Cancelled {
                        done_files: 0,
                        done_bytes: 0,
                    });
                }
                let n = read_chunk(&mut file, &mut buf, path)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
                on_bytes(n as u64);
            }
            let digest = hasher.finalize();
            Ok(bytes_to_hex(digest.as_slice()))
        }
    }
}

/// 將路徑轉為相對於 `base_dir` 的 POSIX `/` 分隔字串；不在 `base_dir` 底下時回傳 `None`。
fn to_rel_posix(path: &Path, base_dir: &Path) -> Option<String> {
    let rel = path.strip_prefix(base_dir).ok()?;
    let mut parts: Vec<String> = Vec::new();
    for comp in rel.components() {
        if let Component::Normal(os) = comp {
            parts.push(os.to_string_lossy().into_owned());
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// 收集待計算檔案時的共用設定。
struct CollectCtx<'a> {
    /// 寫入校驗檔的相對路徑基準目錄。
    rel_base: &'a Path,
    /// 檔案必須位於 `rel_base` 底下（單一校驗檔模式）；否則以檔名代替。
    strict: bool,
    /// 要略過的檔案（單一校驗檔模式下的輸出檔本身）。
    skip: Option<&'a Path>,
    /// 略過既有 `.sha256` / `.md5` 校驗檔（每檔獨立模式，避免產生 `x.sha256.sha256`）。
    skip_checksum_files: bool,
    cancel: &'a AtomicBool,
}

impl CollectCtx<'_> {
    fn cancelled(&self) -> Result<(), ChecksumError> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(ChecksumError::Cancelled {
                done_files: 0,
                done_bytes: 0,
            });
        }
        Ok(())
    }

    fn push(
        &self,
        path: &Path,
        size: u64,
        out: &mut Vec<ChecksumTarget>,
    ) -> Result<(), ChecksumError> {
        if self.skip == Some(path) || (self.skip_checksum_files && is_checksum_file(path)) {
            return Ok(());
        }
        let rel_path = match to_rel_posix(path, self.rel_base) {
            Some(rel) => rel,
            None if self.strict => {
                return Err(ChecksumError::Message(format!(
                    "{} is not inside the checksum file's folder ({}).",
                    path.display(),
                    self.rel_base.display()
                )));
            }
            None => path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string_lossy().into_owned()),
        };
        out.push(ChecksumTarget {
            path: path.to_path_buf(),
            rel_path,
            size,
        });
        Ok(())
    }
}

/// 遞迴收集資料夾內的所有一般檔案（不跟隨目錄符號連結，避免迴圈）。
fn collect_dir_files(
    dir: &Path,
    ctx: &CollectCtx,
    out: &mut Vec<ChecksumTarget>,
) -> Result<(), ChecksumError> {
    ctx.cancelled()?;
    let read_dir =
        fs::read_dir(dir).map_err(|e| ChecksumError::Message(format!("{}: {e}", dir.display())))?;
    let mut entries: Vec<PathBuf> = Vec::new();
    for entry in read_dir {
        let entry = entry.map_err(|e| ChecksumError::Message(format!("{}: {e}", dir.display())))?;
        entries.push(entry.path());
    }
    entries.sort_by(|a, b| {
        let an = a
            .file_name()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let bn = b
            .file_name()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        an.cmp(&bn)
    });

    for path in entries {
        ctx.cancelled()?;
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| ChecksumError::Message(format!("{}: {e}", path.display())))?;
        if meta.file_type().is_symlink() {
            // 符號連結指向檔案時仍可計算，指向目錄則略過以免無限迴圈。
            if let Ok(target_meta) = fs::metadata(&path)
                && target_meta.is_file()
            {
                ctx.push(&path, target_meta.len(), out)?;
            }
            continue;
        }
        if meta.is_dir() {
            collect_dir_files(&path, ctx, out)?;
        } else if meta.is_file() {
            ctx.push(&path, meta.len(), out)?;
        }
    }
    Ok(())
}

/// 展開使用者選取的檔案與資料夾為待計算清單。
fn collect_targets(
    sources: &[PathBuf],
    ctx: &CollectCtx,
) -> Result<Vec<ChecksumTarget>, ChecksumError> {
    let mut targets = Vec::new();
    for src in sources {
        ctx.cancelled()?;
        let meta = fs::symlink_metadata(src)
            .map_err(|e| ChecksumError::Message(format!("{}: {e}", src.display())))?;
        if meta.is_dir() {
            collect_dir_files(src, ctx, &mut targets)?;
        } else if meta.is_file() {
            ctx.push(src, meta.len(), &mut targets)?;
        } else if meta.file_type().is_symlink()
            && let Ok(target_meta) = fs::metadata(src)
            && target_meta.is_file()
        {
            ctx.push(src, target_meta.len(), &mut targets)?;
        }
    }
    Ok(targets)
}

/// 驗證單一校驗檔輸出路徑是否合法（父目錄存在且不可為資料夾）。
pub fn validate_checksum_output(dest: &Path) -> io::Result<()> {
    if dest.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Output file path cannot be empty.",
        ));
    }
    if dest.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Output path is a directory, not a file.",
        ));
    }
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
        && !parent.is_dir()
    {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("Output folder does not exist: {}", parent.display()),
        ));
    }
    Ok(())
}

/// 建立校驗檔（支援單一檔或每檔獨立檔、進度回報與中途取消）。
pub fn create_checksums_controlled(
    sources: &[PathBuf],
    base_dir: &Path,
    algo: ChecksumAlgo,
    output: ChecksumOutput,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(JobProgress),
) -> Result<ChecksumCreateReport, ChecksumError> {
    if let ChecksumOutput::SingleFile(ref dest) = output {
        validate_checksum_output(dest).map_err(|e| ChecksumError::Message(e.to_string()))?;
    }

    progress(JobProgress {
        phase: "Preparing".into(),
        current: String::new(),
        items_done: 0,
        items_total: 0,
        bytes_done: 0,
        bytes_total: 0,
        work_ratio: None,
    });

    // 單一校驗檔：相對路徑以校驗檔所在資料夾為基準（驗證時也以此解析），並略過輸出檔本身。
    let single_dest = match &output {
        ChecksumOutput::SingleFile(dest) => {
            let parent = dest
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            // 與面板用同一種正規化，否則與選取檔案的路徑比對 strip_prefix 會失敗。
            let parent = crate::core::platform::normalize_path(parent)
                .map_err(|e| ChecksumError::Message(format!("{}: {e}", parent.display())))?;
            let name = dest.file_name().ok_or_else(|| {
                ChecksumError::Message(format!("Invalid output file: {}", dest.display()))
            })?;
            let dest = parent.join(name);
            Some((parent, dest))
        }
        ChecksumOutput::SeparatePerFile => None,
    };
    let ctx = CollectCtx {
        rel_base: single_dest.as_ref().map_or(base_dir, |(parent, _)| parent),
        strict: single_dest.is_some(),
        skip: single_dest.as_ref().map(|(_, dest)| dest.as_path()),
        skip_checksum_files: single_dest.is_none(),
        cancel,
    };
    let targets = collect_targets(sources, &ctx)?;
    if targets.is_empty() {
        return Err(ChecksumError::Message(
            "No files found to calculate checksums.".into(),
        ));
    }

    let items_total = targets.len() as u64;
    let bytes_total: u64 = targets.iter().map(|t| t.size).sum();
    let mut bytes_done: u64 = 0;
    let mut entries = Vec::with_capacity(targets.len());
    let mut single_lines = String::new();
    let mut files_written: usize = 0;

    for (idx, target) in targets.iter().enumerate() {
        let items_done = idx as u64;
        if cancel.load(Ordering::Relaxed) {
            return Err(ChecksumError::Cancelled {
                done_files: idx,
                done_bytes: bytes_done,
            });
        }

        progress(JobProgress {
            phase: format!("Hashing ({})", algo.label()),
            current: target.rel_path.clone(),
            items_done,
            items_total,
            bytes_done,
            bytes_total,
            work_ratio: None,
        });

        let digest = match hash_file(&target.path, algo, cancel, &mut |chunk| {
            bytes_done = bytes_done.saturating_add(chunk);
            progress(JobProgress {
                phase: format!("Hashing ({})", algo.label()),
                current: target.rel_path.clone(),
                items_done,
                items_total,
                bytes_done,
                bytes_total,
                work_ratio: None,
            });
        }) {
            Ok(d) => d,
            Err(ChecksumError::Cancelled { .. }) => {
                return Err(ChecksumError::Cancelled {
                    done_files: idx,
                    done_bytes: bytes_done,
                });
            }
            Err(err) => return Err(err),
        };

        match &output {
            ChecksumOutput::SingleFile(dest) => {
                let _ = writeln!(&mut single_lines, "{digest} *{}", target.rel_path);
                entries.push(ChecksumCreateEntry {
                    rel_path: target.rel_path.clone(),
                    digest,
                    output_file: dest.clone(),
                });
            }
            ChecksumOutput::SeparatePerFile => {
                let file_name = target
                    .path
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| target.rel_path.clone());
                let sidecar = target
                    .path
                    .with_file_name(format!("{file_name}.{}", algo.ext()));
                let content = format!("{digest} *{file_name}\n");
                fs::write(&sidecar, content.as_bytes())
                    .map_err(|e| ChecksumError::Message(format!("{}: {e}", sidecar.display())))?;
                files_written += 1;
                entries.push(ChecksumCreateEntry {
                    rel_path: target.rel_path.clone(),
                    digest,
                    output_file: sidecar,
                });
            }
        }

        progress(JobProgress {
            phase: format!("Hashing ({})", algo.label()),
            current: target.rel_path.clone(),
            items_done: items_done + 1,
            items_total,
            bytes_done,
            bytes_total,
            work_ratio: None,
        });
    }

    if let ChecksumOutput::SingleFile(dest) = output {
        fs::write(&dest, single_lines.as_bytes())
            .map_err(|e| ChecksumError::Message(format!("{}: {e}", dest.display())))?;
        files_written = 1;
    }

    Ok(ChecksumCreateReport {
        algo,
        entries,
        files_written,
        bytes_processed: bytes_done,
    })
}

/// 檢查字串是否全為 ASCII 十六進位字元。
fn is_hex(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 解析單一 BSD 風格校驗行，例如 `SHA256 (foo.txt) = <hex>` 或 `MD5 (foo.txt) = <hex>`。
fn parse_bsd_line(line: &str, line_no: usize) -> Option<ChecksumLine> {
    let (prefix, rest) = line.split_once(" (")?;
    let algo = match prefix.trim().to_ascii_uppercase().as_str() {
        "SHA256" | "SHA-256" => ChecksumAlgo::Sha256,
        "MD5" => ChecksumAlgo::Md5,
        _ => return None,
    };
    let (rel_path, hex_part) = rest.rsplit_once(") = ")?;
    let hex = hex_part.trim();
    if hex.len() != algo.hex_len() || !is_hex(hex) || rel_path.is_empty() {
        return None;
    }
    Some(ChecksumLine {
        line_no,
        expected: hex.to_ascii_lowercase(),
        rel_path: rel_path.to_string(),
        algo,
        literal_backslash: false,
    })
}

/// 還原 GNU coreutils 的檔名跳脫（行首 `\` 時，檔名中的 `\\`、`\n`、`\r`）。
fn unescape_gnu_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut chars = path.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// 解析單一 GNU coreutils / Total Commander 校驗行：`<hex> *<path>`、`<hex>  <path>` 或 `<hex> <path>`。
fn parse_gnu_line(
    line: &str,
    line_no: usize,
    default_algo: Option<ChecksumAlgo>,
) -> Result<ChecksumLine, String> {
    // 行首 `\` 表示檔名含跳脫字元（sha256sum / md5sum 的輸出格式）。
    let (escaped, line) = match line.strip_prefix('\\') {
        Some(rest) => (true, rest),
        None => (false, line),
    };
    let Some((hex_token, rest)) = line.split_once([' ', '\t']) else {
        return Err("unrecognized checksum format.".into());
    };
    if !is_hex(hex_token) {
        return Err("invalid hex digest.".into());
    }
    let Some(algo) = ChecksumAlgo::from_hex_len(hex_token.len()) else {
        return Err(format!(
            "unsupported digest length ({} hex chars; expected 32 for MD5 or 64 for SHA-256).",
            hex_token.len()
        ));
    };
    if let Some(expected_algo) = default_algo
        && expected_algo != algo
    {
        return Err(format!(
            "digest length matches {}, but file extension expects {}.",
            algo.label(),
            expected_algo.label()
        ));
    }

    // 去除分隔符後的前導空白或二進位標記 `*`（保留檔名本身的前導空白若超過一格）。
    let rel_path = if let Some(after_star) = rest.strip_prefix('*') {
        after_star
    } else if let Some(after_space) = rest.strip_prefix(' ') {
        after_space
    } else {
        rest.trim_start_matches([' ', '\t'])
    };
    if rel_path.is_empty() {
        return Err("missing file path.".into());
    }
    Ok(ChecksumLine {
        line_no,
        expected: hex_token.to_ascii_lowercase(),
        rel_path: if escaped {
            unescape_gnu_path(rel_path)
        } else {
            rel_path.to_string()
        },
        algo,
        // GNU 跳脫行來自 Unix 工具，`\` 是檔名字元；Windows 檔名不能含 `\`，仍視為分隔符。
        literal_backslash: escaped && !cfg!(windows),
    })
}

/// 解析失敗的單行（驗證時以錯誤項目呈現，不中止其他行）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BadLine {
    /// 來源檔案中的行號（1 起算）。
    pub line_no: usize,
    /// 錯誤原因。
    pub message: String,
}

/// 解析校驗檔文字內容（支援 GNU coreutils / Total Commander 與 BSD 風格）。
/// 無法解析的行逐行回報為 `Err(BadLine)`；整份沒有任何項目時才回傳外層錯誤。
pub fn parse_checksum_file(
    content: &str,
    default_algo: Option<ChecksumAlgo>,
) -> Result<Vec<Result<ChecksumLine, BadLine>>, String> {
    let text = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut lines = Vec::new();

    for (idx, raw_line) in text.lines().enumerate() {
        let line_no = idx + 1;
        // 只去除行首空白與 CR：檔名結尾的空白是檔名的一部分。
        let line = raw_line.trim_end_matches('\r').trim_start();
        if line.trim_end().is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }

        // 1. 優先嘗試 BSD 格式：`SHA256 (path) = hex` / `MD5 (path) = hex`
        if let Some(bsd) = parse_bsd_line(line, line_no) {
            lines.push(Ok(bsd));
            continue;
        }

        // 2. 標準 GNU / Total Commander 格式
        lines.push(
            parse_gnu_line(line, line_no, default_algo)
                .map_err(|message| BadLine { line_no, message }),
        );
    }

    if lines.is_empty() {
        return Err("Checksum file contains no entries.".into());
    }
    Ok(lines)
}

/// 讀取校驗檔文字；非 UTF-8 時（例如 Windows 工具以 CP950/Big5 寫入的檔名）自動偵測編碼解碼。
fn read_checksum_text(path: &Path) -> Result<String, ChecksumError> {
    let bytes =
        fs::read(path).map_err(|e| ChecksumError::Message(format!("{}: {e}", path.display())))?;
    match String::from_utf8(bytes) {
        Ok(text) => Ok(text),
        Err(err) => {
            let bytes = err.into_bytes();
            let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
            detector.feed(&bytes, true);
            let encoding = detector.guess(None, Utf8Detection::Deny);
            let (text, _, _) = encoding.decode(&bytes);
            Ok(text.into_owned())
        }
    }
}

/// 安全解析校驗檔內的相對路徑（同時支援 `/` 與 `\`，拒絕絕對路徑與 `..` 穿越）。
/// `literal_backslash` 為真時 `\` 視為檔名字元，只以 `/` 分隔。
fn resolve_safe_relative_path(
    base_dir: &Path,
    rel_path: &str,
    literal_backslash: bool,
) -> Result<PathBuf, String> {
    let normalized = if literal_backslash {
        rel_path.to_string()
    } else {
        rel_path.replace('\\', "/")
    };
    if normalized.starts_with('/') {
        return Err("Absolute path is not allowed in checksum file.".into());
    }
    // 阻擋 Windows 磁碟機代號（例如 `C:foo`）。
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err("Drive-prefixed path is not allowed in checksum file.".into());
    }

    let mut out = base_dir.to_path_buf();
    let mut has_component = false;
    for part in normalized.split('/') {
        match part {
            "" | "." => continue,
            ".." => {
                return Err("Parent directory traversal ('..') is not allowed.".into());
            }
            seg => {
                // 每段必須是單一一般元件（Windows 上 `C:` 等前綴會讓 push 取代整條路徑而跳出基準目錄）。
                let mut comps = Path::new(seg).components();
                if !matches!(
                    (comps.next(), comps.next()),
                    (Some(Component::Normal(_)), None)
                ) {
                    return Err(format!("Unsafe path segment: {seg}"));
                }
                out.push(seg);
                has_component = true;
            }
        }
    }
    if !has_component {
        return Err("Empty relative path.".into());
    }
    Ok(out)
}

/// 驗證校驗檔內列出的所有檔案（支援進度回報與中途取消）。
pub fn verify_checksum_file_controlled(
    checksum_file: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(JobProgress),
) -> Result<ChecksumVerifyReport, ChecksumError> {
    progress(JobProgress {
        phase: "Preparing".into(),
        current: checksum_file
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
        items_done: 0,
        items_total: 0,
        bytes_done: 0,
        bytes_total: 0,
        work_ratio: None,
    });

    let content = read_checksum_text(checksum_file)?;
    let default_algo = ChecksumAlgo::from_path(checksum_file);
    let parsed = parse_checksum_file(&content, default_algo).map_err(ChecksumError::Message)?;

    let base_dir = checksum_file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    // 預先估算總位元組數（僅計入安全且存在的檔案）。
    let mut bytes_total: u64 = 0;
    for line in parsed.iter().flatten() {
        if let Ok(path) =
            resolve_safe_relative_path(base_dir, &line.rel_path, line.literal_backslash)
            && let Ok(meta) = fs::metadata(&path)
            && meta.is_file()
        {
            bytes_total = bytes_total.saturating_add(meta.len());
        }
    }

    let items_total = parsed.len() as u64;
    let mut items_done: u64 = 0;
    let mut bytes_done: u64 = 0;
    let mut items = Vec::with_capacity(parsed.len());
    let mut ok_count = 0usize;
    let mut mismatch_count = 0usize;
    let mut missing_count = 0usize;
    let mut error_count = 0usize;

    for line in parsed {
        if cancel.load(Ordering::Relaxed) {
            return Err(ChecksumError::Cancelled {
                done_files: items_done as usize,
                done_bytes: bytes_done,
            });
        }
        let line = match line {
            Ok(line) => line,
            Err(bad) => {
                error_count += 1;
                items.push(VerifyItem {
                    rel_path: format!("(line {})", bad.line_no),
                    expected: String::new(),
                    algo: default_algo.unwrap_or(ChecksumAlgo::Sha256),
                    status: VerifyStatus::Error(bad.message),
                });
                items_done += 1;
                continue;
            }
        };

        progress(JobProgress {
            phase: format!("Verifying ({})", line.algo.label()),
            current: line.rel_path.clone(),
            items_done,
            items_total,
            bytes_done,
            bytes_total,
            work_ratio: None,
        });

        let status =
            match resolve_safe_relative_path(base_dir, &line.rel_path, line.literal_backslash) {
                Err(err) => {
                    error_count += 1;
                    VerifyStatus::Error(err)
                }
                Ok(target_path) => match fs::metadata(&target_path) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        missing_count += 1;
                        VerifyStatus::Missing
                    }
                    Err(e) => {
                        error_count += 1;
                        VerifyStatus::Error(e.to_string())
                    }
                    Ok(meta) if !meta.is_file() => {
                        error_count += 1;
                        VerifyStatus::Error("Target is not a regular file.".into())
                    }
                    Ok(_) => match hash_file(&target_path, line.algo, cancel, &mut |chunk| {
                        bytes_done = bytes_done.saturating_add(chunk);
                        progress(JobProgress {
                            phase: format!("Verifying ({})", line.algo.label()),
                            current: line.rel_path.clone(),
                            items_done,
                            items_total,
                            bytes_done,
                            bytes_total,
                            work_ratio: None,
                        });
                    }) {
                        Ok(actual) if actual == line.expected => {
                            ok_count += 1;
                            VerifyStatus::Ok
                        }
                        Ok(actual) => {
                            mismatch_count += 1;
                            VerifyStatus::Mismatch { actual }
                        }
                        Err(ChecksumError::Cancelled { .. }) => {
                            return Err(ChecksumError::Cancelled {
                                done_files: items_done as usize,
                                done_bytes: bytes_done,
                            });
                        }
                        Err(ChecksumError::Message(msg)) => {
                            error_count += 1;
                            VerifyStatus::Error(msg)
                        }
                    },
                },
            };

        items.push(VerifyItem {
            rel_path: line.rel_path,
            expected: line.expected,
            algo: line.algo,
            status,
        });
        items_done += 1;
    }

    progress(JobProgress {
        phase: "Verifying".into(),
        current: String::new(),
        items_done,
        items_total,
        bytes_done,
        bytes_total,
        work_ratio: None,
    });

    Ok(ChecksumVerifyReport {
        checksum_file: checksum_file.to_path_buf(),
        items,
        ok_count,
        mismatch_count,
        missing_count,
        error_count,
        bytes_processed: bytes_done,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    /// 建立獨立的測試用暫存目錄。
    fn temp_dir(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "rscommander_checksum_{tag}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        crate::panel::normalize_dir(&dir).unwrap_or(dir)
    }

    #[test]
    fn hashes_known_sha256_and_md5_vectors() {
        let dir = temp_dir("vectors");
        let file = dir.join("hello.txt");
        fs::write(&file, b"hello world").unwrap();
        let cancel = AtomicBool::new(false);

        let mut sha_bytes = 0u64;
        let sha = hash_file(&file, ChecksumAlgo::Sha256, &cancel, &mut |n| {
            sha_bytes += n;
        })
        .unwrap();
        assert_eq!(
            sha,
            "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9"
        );
        assert_eq!(sha_bytes, 11);

        let mut md5_bytes = 0u64;
        let md5 = hash_file(&file, ChecksumAlgo::Md5, &cancel, &mut |n| {
            md5_bytes += n;
        })
        .unwrap();
        assert_eq!(md5, "5eb63bbbe01eeed093cb22bb8f5acdc3");
        assert_eq!(md5_bytes, 11);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn creates_and_verifies_single_file_recursively() {
        let dir = temp_dir("single");
        let sub = dir.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let a = dir.join("a.txt");
        let b = sub.join("b.bin");
        fs::write(&a, b"alpha").unwrap();
        fs::write(&b, b"beta").unwrap();

        let checksum_path = dir.join("all.sha256");
        let cancel = AtomicBool::new(false);
        let mut updates = 0usize;
        let report = create_checksums_controlled(
            &[a.clone(), sub.clone()],
            &dir,
            ChecksumAlgo::Sha256,
            ChecksumOutput::SingleFile(checksum_path.clone()),
            &cancel,
            &mut |_| updates += 1,
        )
        .unwrap();

        assert_eq!(report.files_written, 1);
        assert_eq!(report.entries.len(), 2);
        assert!(updates >= 2);
        let text = fs::read_to_string(&checksum_path).unwrap();
        assert!(text.contains("*a.txt\n"));
        assert!(text.contains("*sub/b.bin\n"));

        // 全數通過驗證
        let verify_ok =
            verify_checksum_file_controlled(&checksum_path, &cancel, &mut |_| {}).unwrap();
        assert_eq!(verify_ok.ok_count, 2);
        assert!(!verify_ok.has_failures());

        // 竄改 a.txt 並刪除 sub/b.bin，確認回報 Mismatch 與 Missing
        fs::write(&a, b"tampered").unwrap();
        fs::remove_file(&b).unwrap();
        let verify_fail =
            verify_checksum_file_controlled(&checksum_path, &cancel, &mut |_| {}).unwrap();
        assert_eq!(verify_fail.ok_count, 0);
        assert_eq!(verify_fail.mismatch_count, 1);
        assert_eq!(verify_fail.missing_count, 1);
        assert!(verify_fail.has_failures());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn creates_separate_checksum_files_per_file() {
        let dir = temp_dir("separate");
        let f1 = dir.join("one.txt");
        let f2 = dir.join("two.txt");
        fs::write(&f1, b"111").unwrap();
        fs::write(&f2, b"222").unwrap();

        let cancel = AtomicBool::new(false);
        let report = create_checksums_controlled(
            &[f1.clone(), f2.clone()],
            &dir,
            ChecksumAlgo::Md5,
            ChecksumOutput::SeparatePerFile,
            &cancel,
            &mut |_| {},
        )
        .unwrap();

        assert_eq!(report.files_written, 2);
        let c1 = dir.join("one.txt.md5");
        let c2 = dir.join("two.txt.md5");
        assert!(c1.is_file());
        assert!(c2.is_file());

        let v1 = verify_checksum_file_controlled(&c1, &cancel, &mut |_| {}).unwrap();
        let v2 = verify_checksum_file_controlled(&c2, &cancel, &mut |_| {}).unwrap();
        assert_eq!(v1.ok_count, 1);
        assert_eq!(v2.ok_count, 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_gnu_bsd_and_rejects_unsafe_paths() {
        let content = "\u{feff}# comment\n\
            5eb63bbbe01eeed093cb22bb8f5acdc3 *sub\\hello.txt\n\
            5EB63BBBE01EEED093CB22BB8F5ACDC3  plain.txt\n\
            MD5 (bsd file.txt) = 5eb63bbbe01eeed093cb22bb8f5acdc3\n";
        let parsed: Vec<ChecksumLine> = parse_checksum_file(content, Some(ChecksumAlgo::Md5))
            .unwrap()
            .into_iter()
            .map(Result::unwrap)
            .collect();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].rel_path, "sub\\hello.txt");
        assert_eq!(parsed[1].rel_path, "plain.txt");
        assert_eq!(parsed[2].rel_path, "bsd file.txt");

        let dir = temp_dir("unsafe");
        assert!(resolve_safe_relative_path(&dir, "../escape.txt", false).is_err());
        assert!(resolve_safe_relative_path(&dir, "/etc/passwd", false).is_err());
        assert!(resolve_safe_relative_path(&dir, "C:\\Windows\\win.ini", false).is_err());
        assert!(resolve_safe_relative_path(&dir, "sub\\hello.txt", false).is_ok());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stops_when_cancelled() {
        let dir = temp_dir("cancel");
        let f = dir.join("sample.txt");
        fs::write(&f, b"data").unwrap();

        let cancel = AtomicBool::new(true);
        let res = create_checksums_controlled(
            &[f],
            &dir,
            ChecksumAlgo::Sha256,
            ChecksumOutput::SingleFile(dir.join("out.sha256")),
            &cancel,
            &mut |_| {},
        );
        assert!(matches!(res, Err(ChecksumError::Cancelled { .. })));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_path_and_extension_replacement() {
        let dir = Path::new("/tmp/project");
        let single = default_checksum_path(&[dir.join("doc.pdf")], dir, ChecksumAlgo::Sha256);
        assert_eq!(single, dir.join("doc.pdf.sha256"));

        let multi = default_checksum_path(
            &[dir.join("a.txt"), dir.join("b.txt")],
            dir,
            ChecksumAlgo::Md5,
        );
        assert_eq!(multi, dir.join("project.md5"));

        assert_eq!(
            replace_checksum_ext("/tmp/doc.pdf.sha256", ChecksumAlgo::Md5),
            "/tmp/doc.pdf.md5"
        );
        assert_eq!(
            replace_checksum_ext("/tmp/doc.pdf.MD5", ChecksumAlgo::Sha256),
            "/tmp/doc.pdf.sha256"
        );
    }

    #[test]
    fn single_file_paths_are_relative_to_output_folder() {
        let dir = temp_dir("relbase");
        let sub = dir.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let f = sub.join("x.txt");
        fs::write(&f, b"x").unwrap();
        let cancel = AtomicBool::new(false);

        // 面板在 sub，輸出檔放在上一層：項目須寫成 `sub/x.txt` 才能驗證。
        let out = dir.join("up.sha256");
        create_checksums_controlled(
            std::slice::from_ref(&f),
            &sub,
            ChecksumAlgo::Sha256,
            ChecksumOutput::SingleFile(out.clone()),
            &cancel,
            &mut |_| {},
        )
        .unwrap();
        assert!(fs::read_to_string(&out).unwrap().contains("*sub/x.txt\n"));
        let v = verify_checksum_file_controlled(&out, &cancel, &mut |_| {}).unwrap();
        assert_eq!(v.ok_count, 1);

        // 來源不在輸出檔資料夾底下：拒絕，而不是寫出無法驗證的檔案。
        let other = dir.join("other");
        fs::create_dir_all(&other).unwrap();
        let res = create_checksums_controlled(
            &[f],
            &sub,
            ChecksumAlgo::Sha256,
            ChecksumOutput::SingleFile(other.join("o.sha256")),
            &cancel,
            &mut |_| {},
        );
        assert!(matches!(res, Err(ChecksumError::Message(_))));

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn creates_single_file_on_mapped_drive() {
        let dir = temp_dir("mapped");
        fs::write(dir.join("a.txt"), b"alpha").unwrap();
        let drive = crate::core::platform::TestSubstDrive::new(&dir);
        let report = create_checksums_controlled(
            &[drive.root().join("a.txt")],
            drive.root(),
            ChecksumAlgo::Sha256,
            ChecksumOutput::SingleFile(drive.root().join("all.sha256")),
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(report.entries[0].rel_path, "a.txt");

        drop(drive);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn output_inside_scanned_folder_is_not_hashed() {
        let dir = temp_dir("selfskip");
        let photos = dir.join("photos");
        fs::create_dir_all(&photos).unwrap();
        fs::write(photos.join("a.jpg"), b"a").unwrap();
        let out = photos.join("photos.sha256");
        let cancel = AtomicBool::new(false);
        for _ in 0..2 {
            let report = create_checksums_controlled(
                std::slice::from_ref(&photos),
                &dir,
                ChecksumAlgo::Sha256,
                ChecksumOutput::SingleFile(out.clone()),
                &cancel,
                &mut |_| {},
            )
            .unwrap();
            assert_eq!(report.entries.len(), 1);
        }
        let v = verify_checksum_file_controlled(&out, &cancel, &mut |_| {}).unwrap();
        assert_eq!(v.ok_count, 1);
        assert!(!v.has_failures());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn separate_mode_skips_existing_checksum_files() {
        let dir = temp_dir("nosidecar");
        let docs = dir.join("docs");
        fs::create_dir_all(&docs).unwrap();
        fs::write(docs.join("a.txt"), b"a").unwrap();
        let cancel = AtomicBool::new(false);
        for _ in 0..2 {
            create_checksums_controlled(
                std::slice::from_ref(&docs),
                &dir,
                ChecksumAlgo::Sha256,
                ChecksumOutput::SeparatePerFile,
                &cancel,
                &mut |_| {},
            )
            .unwrap();
        }
        assert!(docs.join("a.txt.sha256").is_file());
        assert!(!docs.join("a.txt.sha256.sha256").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bad_lines_escapes_and_trailing_spaces() {
        let dir = temp_dir("badlines");
        fs::write(dir.join("sp "), b"hello world").unwrap();
        let md5 = "5eb63bbbe01eeed093cb22bb8f5acdc3";
        let mut content = format!("not a checksum line\n{md5} *sp \n");
        if cfg!(unix) {
            // sha256sum / md5sum 對含換行的檔名輸出：行首 `\`，檔名內 `\n`。
            fs::write(dir.join("a\nb.txt"), b"hello world").unwrap();
            content.push_str(&format!("\\{md5}  a\\nb.txt\n"));
            // 檔名含 `\` 時 sha256sum 寫成 `\\`，須視為檔名字元而非分隔符。
            fs::write(dir.join("c\\d.txt"), b"hello world").unwrap();
            content.push_str(&format!("\\{md5}  c\\\\d.txt\n"));
        }
        let file = dir.join("list.md5");
        fs::write(&file, content).unwrap();
        let cancel = AtomicBool::new(false);
        let v = verify_checksum_file_controlled(&file, &cancel, &mut |_| {}).unwrap();
        assert_eq!(v.error_count, 1);
        assert_eq!(v.ok_count, if cfg!(unix) { 3 } else { 1 }, "{:?}", v.items);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn verifies_big5_encoded_checksum_file() {
        let dir = temp_dir("big5");
        fs::write(dir.join("報告書.txt"), b"hello world").unwrap();
        let line = "5eb63bbbe01eeed093cb22bb8f5acdc3 *報告書.txt\r\n";
        let (bytes, _, had_errors) = encoding_rs::BIG5.encode(line);
        assert!(!had_errors);
        let file = dir.join("list.md5");
        fs::write(&file, &bytes).unwrap();
        let cancel = AtomicBool::new(false);
        let v = verify_checksum_file_controlled(&file, &cancel, &mut |_| {}).unwrap();
        assert_eq!(v.ok_count, 1, "{:?}", v.items);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn rejects_drive_prefix_in_middle_segment() {
        let dir = temp_dir("midprefix");
        assert!(resolve_safe_relative_path(&dir, "sub/C:/Windows/win.ini", false).is_err());
        assert!(resolve_safe_relative_path(&dir, "sub\\C:\\Windows", false).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
