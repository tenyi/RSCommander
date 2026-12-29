//! 內建封存支援：純 Rust 實作 ZIP（`zip`）、7z（`sevenz-rust2`）、`tar.zst` / `.zst`（`zstd` + `tar`），
//! 以及遵循 Total Commander 策略的 RAR（壓縮／加密透過外部 `rar`，瀏覽／解壓無外部程式時退回開源工具）。

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{LazyLock, RwLock};
use std::time::SystemTime;

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::Encoding;
use unicode_normalization::UnicodeNormalization;
use zip::read::{ZipArchive, ZipReadOptions};
use zip::result::ZipError;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use super::archive_ext;
pub use super::archive_ext::{
    ExternalArchiveTools, detect_rar_extractor, detect_rar_packer, external_archive_tools,
    rar_tool_status_summary, set_external_archive_tools,
};
use super::entry::{EntryKind, FILE_ATTRIBUTE_DIRECTORY, FileEntry};
use super::listing::{ListOptions, extension_of, sort_entries};
use super::ops::{ConflictPolicy, JobProgress, OpError, OpReport, ProgressFn, scan_paths};
use super::platform::{is_same_or_inside, local_datetime_to_system_time, same_path};
use super::rar_builtin;
use super::wildcard::matches_filter;

pub(super) const COPY_BUFFER_BYTES: usize = 64 * 1024;

/// 支援瀏覽／讀取／解壓的封存格式。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ArchiveFormat {
    Zip,
    SevenZ,
    /// `.tar` 及其壓縮版本。
    Tar(Codec),
    /// 只含一個檔案的壓縮串流，例如 `.gz`。
    Single(Codec),
    Rar,
}

/// tar 與單檔壓縮使用的串流編碼。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Codec {
    Plain,
    Gz,
    Bz2,
    Xz,
    Zst,
}

impl Codec {
    /// 單檔壓縮的副檔名（不含開頭點）。
    pub(super) fn extension(self) -> &'static str {
        match self {
            Self::Plain => "",
            Self::Gz => "gz",
            Self::Bz2 => "bz2",
            Self::Xz => "xz",
            Self::Zst => "zst",
        }
    }
}

/// 封存副檔名對應的格式；複合副檔名必須排在單一副檔名前面。
const ARCHIVE_EXTENSIONS: [(&str, ArchiveFormat); 17] = [
    (".tar.zst", ArchiveFormat::Tar(Codec::Zst)),
    (".tar.bz2", ArchiveFormat::Tar(Codec::Bz2)),
    (".tar.gz", ArchiveFormat::Tar(Codec::Gz)),
    (".tar.xz", ArchiveFormat::Tar(Codec::Xz)),
    (".tzst", ArchiveFormat::Tar(Codec::Zst)),
    (".tbz2", ArchiveFormat::Tar(Codec::Bz2)),
    (".tbz", ArchiveFormat::Tar(Codec::Bz2)),
    (".tgz", ArchiveFormat::Tar(Codec::Gz)),
    (".txz", ArchiveFormat::Tar(Codec::Xz)),
    (".tar", ArchiveFormat::Tar(Codec::Plain)),
    (".zip", ArchiveFormat::Zip),
    (".7z", ArchiveFormat::SevenZ),
    (".rar", ArchiveFormat::Rar),
    (".zst", ArchiveFormat::Single(Codec::Zst)),
    (".bz2", ArchiveFormat::Single(Codec::Bz2)),
    (".gz", ArchiveFormat::Single(Codec::Gz)),
    (".xz", ArchiveFormat::Single(Codec::Xz)),
];

impl ArchiveFormat {
    /// 預覽標題用的格式名稱。
    pub fn title(self) -> &'static str {
        match self {
            Self::Zip => tr!("ZIP archive"),
            Self::SevenZ => tr!("7z archive"),
            Self::Tar(Codec::Plain) => tr!("tar archive"),
            Self::Tar(Codec::Gz) => tr!("tar.gz archive"),
            Self::Tar(Codec::Bz2) => tr!("tar.bz2 archive"),
            Self::Tar(Codec::Xz) => tr!("tar.xz archive"),
            Self::Tar(Codec::Zst) => tr!("tar.zst archive"),
            Self::Single(Codec::Gz) => tr!("gzip archive"),
            Self::Single(Codec::Bz2) => tr!("bzip2 archive"),
            Self::Single(Codec::Xz) => tr!("xz archive"),
            Self::Single(Codec::Plain | Codec::Zst) => tr!("zstd archive"),
            Self::Rar => tr!("RAR archive"),
        }
    }
}

/// 去掉已知封存副檔名（含 `.tar.gz` 等複合副檔名）；不是封存檔名時原樣傳回。
pub fn strip_archive_extension(name: &str) -> &str {
    ARCHIVE_EXTENSIONS
        .iter()
        .find_map(|(ext, _)| {
            let cut = name.len().checked_sub(ext.len())?;
            let tail = name.get(cut..)?;
            tail.eq_ignore_ascii_case(ext).then(|| &name[..cut])
        })
        .unwrap_or(name)
}

/// 支援封存建立（Pack）的格式選項。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PackFormat {
    #[default]
    Zip,
    SevenZ,
    Tar,
    TarGz,
    TarXz,
    TarZst,
    Zst,
    Rar,
}

impl PackFormat {
    /// 設定與對話框列舉用的全部打包格式順序。
    pub const ALL: [PackFormat; 8] = [
        PackFormat::Zip,
        PackFormat::SevenZ,
        PackFormat::Tar,
        PackFormat::TarGz,
        PackFormat::TarXz,
        PackFormat::TarZst,
        PackFormat::Zst,
        PackFormat::Rar,
    ];

    /// 寫入設定檔用的穩定代碼。
    pub fn code(self) -> &'static str {
        match self {
            Self::Zip => "zip",
            Self::SevenZ => "7z",
            Self::Tar => "tar",
            Self::TarGz => "tar.gz",
            Self::TarXz => "tar.xz",
            Self::TarZst => "tar.zst",
            Self::Zst => "zst",
            Self::Rar => "rar",
        }
    }

    /// 由設定檔代碼解析打包格式。
    pub fn from_code(code: &str) -> Option<Self> {
        match code.trim().to_ascii_lowercase().as_str() {
            "zip" => Some(Self::Zip),
            "7z" | "sevenz" => Some(Self::SevenZ),
            "tar" => Some(Self::Tar),
            "tar.gz" | "tgz" => Some(Self::TarGz),
            "tar.xz" | "txz" => Some(Self::TarXz),
            "tar.zst" | "tzst" => Some(Self::TarZst),
            "zst" | "zstd" => Some(Self::Zst),
            "rar" => Some(Self::Rar),
            _ => None,
        }
    }

    /// 對應的標準副檔名（不含開頭點）。
    pub fn extension(self) -> &'static str {
        match self {
            Self::Zip => "zip",
            Self::SevenZ => "7z",
            Self::Tar => "tar",
            Self::TarGz => "tar.gz",
            Self::TarXz => "tar.xz",
            Self::TarZst => "tar.zst",
            Self::Zst => "zst",
            Self::Rar => "rar",
        }
    }

    /// UI 顯示名稱（純 ASCII）。
    pub fn label(self) -> &'static str {
        match self {
            Self::Zip => "ZIP (.zip)",
            Self::SevenZ => "7z (.7z)",
            Self::Tar => "tar (.tar, no compression)",
            Self::TarGz => "tar.gz (.tar.gz)",
            Self::TarXz => "tar.xz (.tar.xz)",
            Self::TarZst => "tar.zst (.tar.zst)",
            Self::Zst => "zstd single file (.zst)",
            Self::Rar => "RAR (.rar, external rar)",
        }
    }

    /// tar 系列使用的壓縮編碼；其他格式為 `None`。
    fn tar_codec(self) -> Option<Codec> {
        match self {
            Self::Tar => Some(Codec::Plain),
            Self::TarGz => Some(Codec::Gz),
            Self::TarXz => Some(Codec::Xz),
            Self::TarZst => Some(Codec::Zst),
            Self::Zip | Self::SevenZ | Self::Zst | Self::Rar => None,
        }
    }

    /// 是否支援密碼加密。
    pub fn supports_password(self) -> bool {
        matches!(self, Self::Zip | Self::SevenZ | Self::Rar)
    }
}

/// 統一打包選項。
#[derive(Clone, Debug)]
pub struct PackOptions {
    /// 目標封存格式。
    pub format: PackFormat,
    /// 是否壓縮（false 則採純儲存或最低壓縮等級）。
    pub compress: bool,
    /// 可選加密密碼（用於 ZIP、7z 與 RAR；空白代表不加密）。
    pub password: String,
    /// 可選覆寫外部 `rar` 路徑（留空沿用全域設定與自動偵測）。
    pub rar_path: String,
}

impl Default for PackOptions {
    fn default() -> Self {
        Self {
            format: PackFormat::Zip,
            compress: true,
            password: String::new(),
            rar_path: String::new(),
        }
    }
}

/// 各封存後端統一產出的原始項目描述。
#[derive(Clone, Debug)]
pub(super) struct RawArchiveEntry {
    pub inner: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

fn zip_err(err: ZipError) -> io::Error {
    match err {
        ZipError::UnsupportedArchive(ZipError::PASSWORD_REQUIRED) => io::Error::new(
            io::ErrorKind::PermissionDenied,
            tr!("The entry is encrypted. View (F3) or extract it to enter the password."),
        ),
        ZipError::InvalidPassword => wrong_password_error(),
        err => io::Error::new(io::ErrorKind::InvalidData, err.to_string()),
    }
}

pub(super) fn wrong_password_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        tr!("Wrong password, or the archive is damaged."),
    )
}

/// 使用者本次執行期間輸入過的 ZIP / 7z / RAR 密碼，以封存檔路徑為鍵。只存於記憶體，不寫入設定或日誌。
static ARCHIVE_PASSWORDS: LazyLock<RwLock<HashMap<PathBuf, String>>> =
    LazyLock::new(RwLock::default);

fn password_key(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

pub(super) fn archive_password(path: &Path) -> Option<String> {
    let guard = ARCHIVE_PASSWORDS.read().ok()?;
    guard.get(&password_key(path)).cloned()
}

pub(super) fn remember_archive_password(path: &Path, password: &str) {
    if let Ok(mut guard) = ARCHIVE_PASSWORDS.write() {
        guard.insert(password_key(path), password.to_string());
    }
}

pub(super) fn forget_archive_password(path: &Path) {
    if let Ok(mut guard) = ARCHIVE_PASSWORDS.write() {
        guard.remove(&password_key(path));
    }
}

/// 封存檔選取項目的密碼狀態。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordStatus {
    /// 沒有加密項目，或密碼正確。
    Ready,
    /// 有加密項目，但尚未提供密碼。
    Required,
    /// 密碼錯誤（或項目損毀）。
    Wrong,
}

/// 驗證密碼時最多完整解密的大小；更大的項目只檢查加密檔頭。
pub(super) const MAX_PASSWORD_PROBE_BYTES: u64 = 4 * 1024 * 1024;

/// 檢查選取的 ZIP / 7z / RAR 項目能否解密。`candidate` 為使用者新輸入的密碼，驗證成功即記住；
/// `None` 或空字串則檢查先前記住的密碼。`selections` 為空時只檢查能否列出檔名（7z 與 RAR 可加密檔名）。
///
/// ZipCrypto 檔頭只有 1 byte 可驗證（1/256 誤判），因此挑最小的加密項目完整讀一次以核對 CRC。
pub fn check_archive_password(
    zip_path: &Path,
    selections: &[String],
    candidate: Option<&str>,
) -> io::Result<PasswordStatus> {
    let candidate = candidate.filter(|text| !text.is_empty());
    match detect_archive_format(zip_path).unwrap_or(ArchiveFormat::Zip) {
        ArchiveFormat::SevenZ => {
            return archive_ext::check_7z_password(zip_path, selections, candidate);
        }
        // 外部 unrar/rar 不接受密碼，只有內建後端能解密。
        ArchiveFormat::Rar if !external_archive_tools().external_rar => {
            return rar_builtin::check_password(zip_path, selections, candidate);
        }
        ArchiveFormat::Zip if !selections.is_empty() => {}
        _ => return Ok(PasswordStatus::Ready),
    }
    let mut archive = ZipArchive::new(File::open(zip_path)?).map_err(zip_err)?;
    let legacy_enc = detect_archive_encoding(&mut archive);
    let mut probe: Option<(bool, u64, usize)> = None;
    for idx in 0..archive.len() {
        let Ok(zf) = archive.by_index_raw(idx) else {
            continue;
        };
        if !zf.encrypted() || zf.is_dir() {
            continue;
        }
        let inner = normalized_archive_name(&entry_name(&zf, legacy_enc));
        if is_macos_metadata_entry(&inner) || !selection_matches(selections, &inner, false) {
            continue;
        }
        // 空檔案沒有內容可核對 CRC，只在沒有其他選擇時使用。
        let key = (zf.size() == 0, zf.size(), idx);
        if probe.is_none_or(|best| key < best) {
            probe = Some(key);
        }
    }
    let Some((_, size, idx)) = probe else {
        return Ok(PasswordStatus::Ready);
    };
    let Some(password) = candidate
        .map(str::to_string)
        .or_else(|| archive_password(zip_path))
    else {
        return Ok(PasswordStatus::Required);
    };
    let mut zf = match archive.by_index_decrypt(idx, password.as_bytes()) {
        Ok(zf) => zf,
        Err(ZipError::InvalidPassword) => return Ok(PasswordStatus::Wrong),
        Err(err) => return Err(zip_err(err)),
    };
    if size <= MAX_PASSWORD_PROBE_BYTES
        && io::copy(&mut (&mut zf).take(size + 1), &mut io::sink()).is_err()
    {
        return Ok(PasswordStatus::Wrong);
    }
    if let Some(candidate) = candidate {
        remember_archive_password(zip_path, candidate);
    }
    Ok(PasswordStatus::Ready)
}

/// 開啟 ZIP 項目供讀取；未加密的項目會忽略密碼。
fn open_zip_entry<'a>(
    archive: &'a mut ZipArchive<File>,
    idx: usize,
    password: Option<&str>,
) -> io::Result<zip::read::ZipFile<'a, File>> {
    let options = ZipReadOptions::new().password(password.map(str::as_bytes));
    archive.by_index_with_options(idx, options).map_err(zip_err)
}

/// 在 `dest` 旁建立暫存檔；解壓成功後才取代 `dest`，失敗時不影響既有檔案。
pub(super) fn create_extract_temp(dest: &Path) -> io::Result<(File, PathBuf)> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    loop {
        let temp = dest.with_file_name(format!(
            ".rscmd-extract-{}-{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match File::create_new(&temp) {
            Ok(file) => return Ok((file, temp)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
}

/// 以解壓完成的暫存檔取代 `dest`。
pub(super) fn commit_extract_temp(temp: &Path, dest: &Path) -> io::Result<()> {
    if fs::symlink_metadata(dest).is_ok() {
        super::ops::remove_path(dest)?;
    }
    fs::rename(temp, dest)
}

/// 只依副檔名判斷封存格式，不讀取磁碟。
fn archive_format_from_name(path: &Path) -> Option<ArchiveFormat> {
    let name = path.file_name()?.to_string_lossy().to_ascii_lowercase();
    ARCHIVE_EXTENSIONS
        .iter()
        .find(|(ext, _)| name.ends_with(ext))
        .map(|(_, format)| *format)
}

/// 標題用的封存格式標記，例如 `zip`、`rar`；不讀取磁碟，可在每幀呼叫。
/// 靠檔頭才認得出的檔案（例如 `.jar`）顯示自己的副檔名。
pub fn archive_tag(path: &Path) -> String {
    match archive_format_from_name(path) {
        Some(ArchiveFormat::Zip) => "zip".to_string(),
        Some(ArchiveFormat::SevenZ) => "7z".to_string(),
        Some(ArchiveFormat::Tar(Codec::Plain)) => "tar".to_string(),
        Some(ArchiveFormat::Tar(codec)) => format!("tar.{}", codec.extension()),
        Some(ArchiveFormat::Single(codec)) => codec.extension().to_string(),
        Some(ArchiveFormat::Rar) => "rar".to_string(),
        None => path
            .extension()
            .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_else(|| "archive".to_string()),
    }
}

/// 依副檔名與檔頭魔術位元組偵測檔案的封存格式（僅限一般檔案）。
pub fn detect_archive_format(path: &Path) -> Option<ArchiveFormat> {
    if !path.is_file() {
        return None;
    }
    if let Some(format) = archive_format_from_name(path) {
        return Some(format);
    }
    let mut magic = [0u8; 8];
    let n = File::open(path)
        .and_then(|mut f| f.read(&mut magic))
        .unwrap_or(0);
    if n >= 4 && &magic[..4] == b"PK\x03\x04" {
        return Some(ArchiveFormat::Zip);
    }
    if n >= 6 && &magic[..6] == b"7z\xBC\xAF\x27\x1C" {
        return Some(ArchiveFormat::SevenZ);
    }
    if n >= 7 && &magic[..7] == b"Rar!\x1A\x07\x00" {
        return Some(ArchiveFormat::Rar);
    }
    if n >= 8 && &magic[..8] == b"Rar!\x1A\x07\x01\x00" {
        return Some(ArchiveFormat::Rar);
    }
    if n >= 4 && magic[..4] == [0x28, 0xB5, 0x2F, 0xFD] {
        return Some(ArchiveFormat::Single(Codec::Zst));
    }
    None
}

/// 檔案是否為任何支援的封存格式（ZIP / 7z / tar 系列 / 單檔壓縮 / RAR）。
pub fn is_archive_file(path: &Path) -> bool {
    detect_archive_format(path).is_some()
}

/// True when `path` should be treated as a ZIP archive (`.zip` extension or
/// ZIP local-file magic). Only regular files are considered.
pub fn is_zip_file(path: &Path) -> bool {
    matches!(detect_archive_format(path), Some(ArchiveFormat::Zip))
}

/// Normalise an internal directory prefix: "" or "sub/dir/" (forward slashes,
/// trailing slash).
pub fn normalize_inner_dir(inner: &str) -> String {
    let cleaned = inner.replace('\\', "/");
    let trimmed = cleaned.trim_matches('/');
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("{trimmed}/")
    }
}

/// Convert a zip entry name into a safe relative path, rejecting absolute
/// paths, drive letters, `..` and ADS-like names (zip-slip protection).
pub fn safe_relative_path(name: &str) -> Option<PathBuf> {
    let normalized = name.replace('\\', "/");
    if normalized.starts_with('/') {
        return None;
    }
    let mut out = PathBuf::new();
    for part in normalized.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains(':') {
            return None;
        }
        out.push(part);
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

pub(super) fn normalized_archive_name(name: &str) -> String {
    let slash = name.replace('\\', "/");
    match safe_relative_path(&slash) {
        Some(path) => path
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/"),
        None => String::new(),
    }
}

/// 若字串含有非 ASCII 字元，進行 Unicode NFC 正規化（統一 macOS 的 NFD 分解形式）。
pub(super) fn normalize_nfc(text: &str) -> String {
    if text.is_ascii() {
        text.to_string()
    } else {
        text.nfc().collect()
    }
}

/// 判斷是否為 macOS 壓縮工具產生的 `__MACOSX/` 資源分叉雜訊目錄或其底下項目。
pub(super) fn is_macos_metadata_entry(normalized_inner: &str) -> bool {
    normalized_inner == "__MACOSX" || normalized_inner.starts_with("__MACOSX/")
}

/// 預先掃描壓縮檔內所有非 ASCII 且非合法 UTF-8 的原始檔名位元組，
/// 合併交給 [`detect_legacy_encoding`] 偵測整份壓縮檔的傳統編碼。
fn detect_archive_encoding(archive: &mut ZipArchive<File>) -> Option<&'static Encoding> {
    // 檔名全為 ASCII（最常見）時不必讀任何 local header。
    if archive
        .file_names()
        .all(|name| name.is_ok_and(|name| name.is_ascii()))
    {
        return None;
    }
    let mut legacy_names = Vec::new();
    for idx in 0..archive.len() {
        // by_index_raw 不建立解壓器，加密項目也讀得到檔名。
        let Ok(zf) = archive.by_index_raw(idx) else {
            continue;
        };
        let raw = zf.name_raw();
        if !raw.is_ascii() && std::str::from_utf8(raw).is_err() {
            legacy_names.push(raw.to_vec());
        }
    }
    let tld: Option<&[u8]> = match crate::i18n::language() {
        crate::i18n::Language::TraditionalChinese => Some(b"tw"),
        _ => None,
    };
    detect_legacy_encoding(&legacy_names, tld)
}

/// 以 `chardetng` 偵測舊版東亞編碼（CP950/Big5、GBK、Shift-JIS、EUC-KR、EUC-JP）。
/// 合併整份壓縮檔的檔名可提升短檔名的準確度；`tld` 為語系提示（如 `b"tw"`）。
/// 猜到其他編碼（如 windows-1252），或解碼後多數檔名不含漢字／假名／韓文字時回傳
/// `None`，交由 `zip` crate 以 CP437 解碼（西歐語系 Windows 檔案總管的格式）。
fn detect_legacy_encoding(names: &[Vec<u8>], tld: Option<&[u8]>) -> Option<&'static Encoding> {
    if names.is_empty() {
        return None;
    }
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
    for raw in names {
        // 補上換行作為檔名分隔，避免相鄰檔名的尾/首 byte 湊成不存在的雙位元組字元。
        detector.feed(raw, false);
        detector.feed(b"\n", false);
    }
    detector.feed(&[], true);
    let guess = detector.guess(tld, Utf8Detection::Deny);
    let east_asian = [
        encoding_rs::BIG5,
        encoding_rs::GBK,
        encoding_rs::GB18030,
        encoding_rs::SHIFT_JIS,
        encoding_rs::EUC_KR,
        encoding_rs::EUC_JP,
    ];
    if !east_asian.contains(&guess) {
        return None;
    }
    let mut with_letters = 0usize;
    for raw in names {
        let (decoded, had_errors) = guess.decode_without_bom_handling(raw);
        if had_errors {
            return None;
        }
        if decoded.chars().any(is_cjk_letter) {
            with_letters += 1;
        }
    }
    (with_letters * 2 > names.len()).then_some(guess)
}

/// 漢字、平假名、片假名（含半形）或韓文字。
fn is_cjk_letter(c: char) -> bool {
    matches!(c,
        '\u{3400}'..='\u{4DBF}'
        | '\u{4E00}'..='\u{9FFF}'
        | '\u{F900}'..='\u{FAFF}'
        | '\u{3040}'..='\u{30FF}'
        | '\u{FF66}'..='\u{FF9D}'
        | '\u{1100}'..='\u{11FF}'
        | '\u{3130}'..='\u{318F}'
        | '\u{AC00}'..='\u{D7AF}')
}

/// 取得 ZIP 項目檔名（含跨平台編碼與 Unicode 正規化）。
/// 優先順序：
/// 1. 純 ASCII：直接回傳，避免多餘轉換。
/// 2. 合法 UTF-8（含 bit 11、`0x7075` 擴充欄位，及未標記旗標的舊版 Mac/Linux UTF-8 zip）。
/// 3. 透過 `legacy_encoding`（由 `chardetng` 偵測）使用 `encoding_rs` 解碼舊版 Windows 編碼。
/// 4. Fallback 回 `zf.name()`（`zip` crate 預設 CP437 結果）。
///
/// 最後對非 ASCII 字串做 NFC 正規化，避免 macOS NFD 分解形式影響比對與搜尋。
fn entry_name(
    zf: &zip::read::ZipFile<'_, File>,
    legacy_encoding: Option<&'static Encoding>,
) -> String {
    let raw = zf.name_raw();
    if raw.is_ascii() {
        return zf
            .name()
            .unwrap_or_else(|_| String::from_utf8_lossy(raw))
            .into_owned();
    }
    if let Ok(utf8) = std::str::from_utf8(raw) {
        return normalize_nfc(utf8);
    }
    if let Some(encoding) = legacy_encoding {
        let (decoded, had_errors) = encoding.decode_without_bom_handling(raw);
        if !had_errors {
            return normalize_nfc(&decoded);
        }
    }
    normalize_nfc(&zf.name().unwrap_or_else(|_| String::from_utf8_lossy(raw)))
}

fn entry_modified(zf: &zip::read::ZipFile<'_, File>) -> Option<SystemTime> {
    let dt = zf.last_modified()?;
    local_datetime_to_system_time(
        dt.year(),
        dt.month() as u16,
        dt.day() as u16,
        dt.hour() as u16,
        dt.minute() as u16,
        dt.second() as u16,
    )
}

fn virtual_path(zip_path: &Path, inner_full_no_slash: &str) -> PathBuf {
    let mut path = zip_path.to_path_buf();
    for part in inner_full_no_slash.split('/') {
        if !part.is_empty() {
            path.push(part);
        }
    }
    path
}

/// Compute the inner archive path (forward slashes, no trailing slash) for a
/// virtual `FileEntry.path` produced by `list_archive_directory`.
pub fn inner_path_from_entry(zip_path: &Path, entry_path: &Path) -> Option<String> {
    let rel = entry_path.strip_prefix(zip_path).ok()?;
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    Some(parts.join("/"))
}

/// 依偵測到的封存格式，將內部所有項目轉成統一的 `RawArchiveEntry` 清單。
fn list_raw_archive_entries(archive_path: &Path) -> io::Result<Vec<RawArchiveEntry>> {
    match detect_archive_format(archive_path).unwrap_or(ArchiveFormat::Zip) {
        ArchiveFormat::Zip => {
            let file = File::open(archive_path)?;
            let mut archive = ZipArchive::new(file).map_err(zip_err)?;
            let legacy_enc = detect_archive_encoding(&mut archive);
            let mut out = Vec::new();
            for idx in 0..archive.len() {
                // 只需要中繼資料；by_index 會讓加密項目從清單中消失。
                let Ok(zf) = archive.by_index_raw(idx) else {
                    continue;
                };
                let raw_name = entry_name(&zf, legacy_enc);
                let is_dir = zf.is_dir() || raw_name.ends_with('/') || raw_name.ends_with('\\');
                let inner = normalized_archive_name(&raw_name);
                if inner.is_empty() || is_macos_metadata_entry(&inner) {
                    continue;
                }
                out.push(RawArchiveEntry {
                    inner,
                    is_dir,
                    size: if is_dir { 0 } else { zf.size() },
                    modified: entry_modified(&zf),
                });
            }
            Ok(out)
        }
        ArchiveFormat::SevenZ => archive_ext::list_7z_entries(archive_path),
        ArchiveFormat::Tar(codec) => archive_ext::list_tar_entries(archive_path, codec),
        ArchiveFormat::Single(codec) => archive_ext::list_single_entries(archive_path, codec),
        ArchiveFormat::Rar => archive_ext::list_rar_entries(archive_path),
    }
}

/// 超過此大小的壓縮 tar 視為讀取緩慢，列出內容前要先在背景解碼。
const SLOW_TAR_BYTES: u64 = 4 * 1024 * 1024;

/// 是否為讀取任何項目都可能要解碼大量資料的封存檔。
pub fn is_slow_archive(path: &Path) -> bool {
    matches!(archive_format_from_name(path), Some(ArchiveFormat::Tar(codec)) if codec != Codec::Plain)
        && fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > SLOW_TAR_BYTES)
}

/// 列出此封存檔是否會很慢；已讀過的清單在快取中，不算慢。
pub fn archive_listing_is_slow(path: &Path) -> bool {
    is_slow_archive(path) && !archive_ext::tar_list_is_cached(path)
}

/// 讀取封存檔清單並放入快取；供背景執行緒使用。
pub fn warm_archive_listing(path: &Path) -> io::Result<()> {
    list_raw_archive_entries(path).map(|_| ())
}

/// List the immediate children of `inner_dir` inside the archive.
///
/// The returned list starts with a synthetic `..` entry and is sorted with
/// default name sorting (callers usually re-sort with their own options).
pub fn list_archive_directory(zip_path: &Path, inner_dir: &str) -> io::Result<Vec<FileEntry>> {
    let inner = normalize_nfc(&normalize_inner_dir(inner_dir));
    let raw_entries = list_raw_archive_entries(zip_path)?;

    let mut dirs: BTreeMap<String, FileEntry> = BTreeMap::new();
    let mut files: BTreeMap<String, FileEntry> = BTreeMap::new();

    for raw in raw_entries {
        let full_name = raw.inner;
        if !full_name.starts_with(&inner) {
            continue;
        }
        let remainder = &full_name[inner.len()..];
        if remainder.is_empty() {
            continue;
        }
        let mut parts = remainder.split('/');
        let first = match parts.next() {
            Some(first) if !first.is_empty() => first,
            _ => continue,
        };
        let has_more = parts.next().is_some();
        let key = first.to_lowercase();
        if has_more || raw.is_dir {
            let full = format!("{inner}{first}");
            dirs.entry(key).or_insert_with(|| FileEntry {
                name: first.to_string(),
                path: virtual_path(zip_path, &full),
                kind: EntryKind::Directory,
                size: 0,
                modified: raw.modified,
                attributes: FILE_ATTRIBUTE_DIRECTORY,
                extension: String::new(),
            });
        } else {
            let full = format!("{inner}{first}");
            files.entry(key).or_insert_with(|| FileEntry {
                name: first.to_string(),
                path: virtual_path(zip_path, &full),
                kind: EntryKind::File,
                size: raw.size,
                modified: raw.modified,
                attributes: 0,
                extension: extension_of(first),
            });
        }
    }

    let parent_path = if inner.is_empty() {
        zip_path.to_path_buf()
    } else {
        let trimmed = inner.trim_end_matches('/');
        match trimmed.rfind('/') {
            Some(pos) => virtual_path(zip_path, &trimmed[..pos]),
            None => zip_path.to_path_buf(),
        }
    };
    let mut entries = Vec::new();
    entries.push(FileEntry {
        name: "..".to_string(),
        path: parent_path,
        kind: EntryKind::Parent,
        size: 0,
        modified: None,
        attributes: FILE_ATTRIBUTE_DIRECTORY,
        extension: String::new(),
    });
    entries.extend(dirs.into_values());
    entries.extend(files.into_values());
    let options = ListOptions::default();
    sort_entries(&mut entries, &options);
    Ok(entries)
}

/// Re-apply filter and sorting to an archive listing (parent row stays first).
pub fn post_process_archive_entries(entries: &mut Vec<FileEntry>, options: &ListOptions) {
    entries.retain(|entry| {
        if entry.is_parent() || entry.is_dir() {
            return true;
        }
        if entry.is_hidden() && !options.show_hidden {
            return false;
        }
        matches_filter(&options.filter, &entry.name)
    });
    sort_entries(entries, options);
}

#[derive(Clone, Debug)]
pub struct ArchiveEntryData {
    pub bytes: Vec<u8>,
    pub size: u64,
    pub truncated: bool,
}

/// Read one entry (by normalized inner name without trailing slash). Reads at
/// most `max_bytes` (plus one byte to detect truncation) when a limit is given.
pub fn read_archive_entry(
    zip_path: &Path,
    name: &str,
    max_bytes: Option<u64>,
) -> io::Result<ArchiveEntryData> {
    read_archive_entry_cancellable(zip_path, name, max_bytes, &AtomicBool::new(false))
}

/// 同 [`read_archive_entry`]，但 `cancel` 設為 `true` 後會儘早停止並傳回錯誤。
/// 只有必須從頭解碼的格式（壓縮 tar、單檔壓縮與 7z）會中途檢查。
pub fn read_archive_entry_cancellable(
    zip_path: &Path,
    name: &str,
    max_bytes: Option<u64>,
    cancel: &AtomicBool,
) -> io::Result<ArchiveEntryData> {
    match detect_archive_format(zip_path).unwrap_or(ArchiveFormat::Zip) {
        ArchiveFormat::Zip => read_zip_entry(zip_path, name, max_bytes),
        ArchiveFormat::SevenZ => archive_ext::read_7z_entry(zip_path, name, max_bytes, cancel),
        ArchiveFormat::Tar(codec) => {
            archive_ext::read_tar_entry(zip_path, codec, name, max_bytes, cancel)
        }
        ArchiveFormat::Single(codec) => {
            archive_ext::read_single_entry(zip_path, codec, name, max_bytes, cancel)
        }
        ArchiveFormat::Rar => archive_ext::read_rar_entry(zip_path, name, max_bytes),
    }
}

fn read_zip_entry(
    zip_path: &Path,
    name: &str,
    max_bytes: Option<u64>,
) -> io::Result<ArchiveEntryData> {
    let target = normalize_nfc(&normalized_archive_name(name));
    let file = File::open(zip_path)?;
    let mut archive = ZipArchive::new(file).map_err(zip_err)?;
    let legacy_enc = detect_archive_encoding(&mut archive);
    for idx in 0..archive.len() {
        let raw = archive.by_index_raw(idx).map_err(zip_err)?;
        if normalized_archive_name(&entry_name(&raw, legacy_enc)) != target {
            continue;
        }
        drop(raw);
        let mut zf = open_zip_entry(&mut archive, idx, archive_password(zip_path).as_deref())?;
        let size = zf.size();
        return archive_ext::read_limited(&mut zf, size, max_bytes);
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        tr!("Entry not found in archive: {}", name),
    ))
}

pub(super) fn selection_matches(selections: &[String], entry_inner: &str, is_dir: bool) -> bool {
    let name_key = if is_dir {
        format!("{entry_inner}/")
    } else {
        entry_inner.to_string()
    };
    selections.iter().any(|sel| {
        let sel = normalize_nfc(&sel.replace('\\', "/"));
        if sel.ends_with('/') {
            name_key == sel || name_key.starts_with(sel.as_str())
        } else {
            name_key == sel
        }
    })
}

#[derive(Clone, Debug)]
pub struct ArchiveMatch {
    pub inner: String,
    pub is_dir: bool,
    pub size: u64,
}

/// Expand a selection list (full inner names, directories with trailing `/`)
/// against the archive's actual entries.
pub fn expand_archive_selection(
    zip_path: &Path,
    selections: &[String],
) -> io::Result<Vec<ArchiveMatch>> {
    let raw_entries = list_raw_archive_entries(zip_path)?;
    let mut matches = Vec::new();
    let mut seen: BTreeMap<String, ()> = BTreeMap::new();
    for item in raw_entries {
        if !selection_matches(selections, &item.inner, item.is_dir) {
            continue;
        }
        if seen.insert(item.inner.clone(), ()).is_some() {
            continue;
        }
        matches.push(ArchiveMatch {
            inner: item.inner,
            is_dir: item.is_dir,
            size: item.size,
        });
    }
    Ok(matches)
}

/// 在已開啟的壓縮檔上展開選取；同名項目（如 NFD/NFC 兩種寫法）只保留第一個。
fn expand_selection_in(
    archive: &mut ZipArchive<File>,
    legacy_enc: Option<&'static Encoding>,
    selections: &[String],
) -> Vec<ArchiveMatch> {
    let mut matches = Vec::new();
    let mut seen: BTreeMap<String, ()> = BTreeMap::new();
    for idx in 0..archive.len() {
        let zf = match archive.by_index_raw(idx) {
            Ok(zf) => zf,
            Err(_) => continue,
        };
        let raw_name = entry_name(&zf, legacy_enc);
        let inner = normalized_archive_name(&raw_name);
        if inner.is_empty() || is_macos_metadata_entry(&inner) {
            continue;
        }
        let is_dir = zf.is_dir() || raw_name.ends_with('/') || raw_name.ends_with('\\');
        if !selection_matches(selections, &inner, is_dir) {
            continue;
        }
        if seen.insert(inner.clone(), ()).is_some() {
            continue;
        }
        matches.push(ArchiveMatch {
            inner,
            is_dir,
            size: if is_dir { 0 } else { zf.size() },
        });
    }
    matches
}

/// Destination paths that already exist and would be overwritten when
/// extracting the selected entries into `dest_dir`.
pub fn collect_archive_conflicts(
    zip_path: &Path,
    selections: &[String],
    dest_dir: &Path,
) -> io::Result<Vec<PathBuf>> {
    let matches = expand_archive_selection(zip_path, selections)?;
    let mut conflicts = Vec::new();
    let mut seen = BTreeMap::new();
    for item in matches {
        let Some(rel) = safe_relative_path(&item.inner) else {
            continue;
        };
        let dest = dest_dir.join(&rel);
        let Ok(meta) = fs::symlink_metadata(&dest) else {
            continue;
        };
        let counts = if item.is_dir { !meta.is_dir() } else { true };
        if counts {
            let key = dest.to_string_lossy().to_lowercase();
            if seen.insert(key, ()).is_none() {
                conflicts.push(dest);
            }
        }
    }
    Ok(conflicts)
}

/// Totals for the selected archive entries (used for info / dialog).
pub fn archive_selection_stats(zip_path: &Path, selections: &[String]) -> io::Result<(u64, u64)> {
    let matches = expand_archive_selection(zip_path, selections)?;
    let mut entries = 0u64;
    let mut bytes = 0u64;
    for item in matches {
        entries += 1;
        bytes = bytes.saturating_add(item.size);
    }
    Ok((entries, bytes))
}

pub(super) fn emit(progress: &mut dyn FnMut(&JobProgress), state: &JobProgress, current: &str) {
    let mut snap = state.clone();
    snap.current = current.to_string();
    progress(&snap);
}

/// 完整性測試的結果。
#[derive(Clone, Debug, Default)]
pub struct ArchiveTestReport {
    /// 內容完整的檔案數與解開後的大小。
    pub files: u64,
    pub bytes: u64,
    /// 損壞的項目名稱與原因；無法跳過損壞處的格式只會有第一個。
    pub problems: Vec<(String, String)>,
}

/// 測試進行中的狀態：解開每個項目但不寫入磁碟，讀到結尾時由各解碼器核對校驗碼。
pub(super) struct ArchiveTester<'a> {
    pub(super) cancel: &'a AtomicBool,
    progress: ProgressFn<'a>,
    state: JobProgress,
    pub(super) report: ArchiveTestReport,
}

impl<'a> ArchiveTester<'a> {
    pub(super) fn new(cancel: &'a AtomicBool, progress: ProgressFn<'a>) -> Self {
        Self {
            cancel,
            progress,
            state: JobProgress {
                phase: tr!("Testing").to_string(),
                current: String::new(),
                items_done: 0,
                items_total: 0,
                bytes_done: 0,
                bytes_total: 0,
                work_ratio: None,
            },
            report: ArchiveTestReport::default(),
        }
    }

    pub(super) fn set_totals(&mut self, items: u64, bytes: u64) {
        self.state.items_total = items;
        self.state.bytes_total = bytes;
        emit(self.progress, &self.state, tr!("Preparing..."));
    }

    /// 回報解開了 `len` 位元組；已取消時傳回 `false`。
    pub(super) fn advance(&mut self, name: &str, len: usize) -> bool {
        self.state.bytes_done += len as u64;
        emit(self.progress, &self.state, name);
        !self.cancel.load(Ordering::Relaxed)
    }

    pub(super) fn cancelled() -> OpError {
        OpError::Cancelled(OpReport::default())
    }

    /// 記錄單一項目的結果；密碼問題不算損壞，直接結束測試。
    pub(super) fn finish(&mut self, name: &str, result: io::Result<u64>) -> Result<bool, OpError> {
        self.state.items_done += 1;
        match result {
            Ok(bytes) => {
                self.report.files += 1;
                self.report.bytes += bytes;
                Ok(true)
            }
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => Err(OpError::Io(err)),
            Err(err) => {
                self.report
                    .problems
                    .push((name.to_string(), err.to_string()));
                Ok(false)
            }
        }
    }

    /// 把 `reader` 讀到結尾；`Ok(None)` 代表已取消。
    pub(super) fn drain(&mut self, name: &str, reader: &mut dyn Read) -> io::Result<Option<u64>> {
        let mut buffer = vec![0u8; COPY_BUFFER_BYTES];
        let mut total = 0u64;
        while self.advance(name, 0) {
            match reader.read(&mut buffer) {
                Ok(0) => return Ok(Some(total)),
                Ok(read) => {
                    total += read as u64;
                    self.state.bytes_done += read as u64;
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => return Err(err),
            }
        }
        Ok(None)
    }
}

/// 解開整個封存檔以檢查是否損壞，不寫入任何檔案。
pub fn test_archive_controlled(
    path: &Path,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<ArchiveTestReport, OpError> {
    let mut tester = ArchiveTester::new(cancel, progress);
    match detect_archive_format(path).unwrap_or(ArchiveFormat::Zip) {
        ArchiveFormat::Zip => test_zip(path, &mut tester),
        ArchiveFormat::SevenZ => archive_ext::test_7z(path, &mut tester),
        ArchiveFormat::Tar(codec) => archive_ext::test_tar(path, codec, &mut tester),
        ArchiveFormat::Single(codec) => archive_ext::test_single(path, codec, &mut tester),
        ArchiveFormat::Rar => archive_ext::test_rar(path, &mut tester),
    }?;
    Ok(tester.report)
}

fn test_zip(path: &Path, tester: &mut ArchiveTester) -> Result<(), OpError> {
    let mut archive =
        ZipArchive::new(File::open(path)?).map_err(|err| OpError::Io(zip_err(err)))?;
    let legacy_enc = detect_archive_encoding(&mut archive);
    let password = archive_password(path);
    let total = archive
        .decompressed_size()
        .and_then(|size| u64::try_from(size).ok())
        .unwrap_or(0);
    tester.set_totals(archive.len() as u64, total);
    for idx in 0..archive.len() {
        let name = match archive.by_index_raw(idx) {
            Ok(zf) => entry_name(&zf, legacy_enc),
            Err(err) => {
                tester.finish(&format!("#{}", idx + 1), Err(zip_err(err)))?;
                continue;
            }
        };
        let result = match open_zip_entry(&mut archive, idx, password.as_deref()) {
            Ok(zf) if zf.is_dir() => continue,
            Ok(mut zf) => tester.drain(&name, &mut zf),
            Err(err) => Err(err),
        };
        match result.transpose() {
            Some(result) => tester.finish(&name, result)?,
            None => return Err(ArchiveTester::cancelled()),
        };
    }
    Ok(())
}

/// Extract selected archive entries to `dest_dir` with progress and
/// cancellation. Unsafe entry names (zip-slip) are skipped.
pub fn extract_archive_selection_controlled(
    zip_path: &Path,
    selections: &[String],
    dest_dir: &Path,
    policy: ConflictPolicy,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<OpReport, OpError> {
    let dest_meta = fs::metadata(dest_dir).map_err(|_| {
        io::Error::new(
            io::ErrorKind::NotFound,
            tr!("Target folder not found: {}", dest_dir.display()),
        )
    })?;
    if !dest_meta.is_dir() {
        return Err(OpError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr!("The target is not a folder."),
        )));
    }
    // Resolve the target once so links inside it can be detected below.
    let canonical_dest = fs::canonicalize(dest_dir).map_err(OpError::Io)?;
    match detect_archive_format(zip_path).unwrap_or(ArchiveFormat::Zip) {
        ArchiveFormat::Zip => extract_zip_selection_controlled(
            zip_path,
            selections,
            &canonical_dest,
            policy,
            cancel,
            progress,
        ),
        ArchiveFormat::SevenZ => archive_ext::extract_7z_controlled(
            zip_path,
            selections,
            &canonical_dest,
            policy,
            cancel,
            progress,
        ),
        ArchiveFormat::Tar(codec) => archive_ext::extract_tar_controlled(
            zip_path,
            codec,
            selections,
            &canonical_dest,
            policy,
            cancel,
            progress,
        ),
        ArchiveFormat::Single(codec) => archive_ext::extract_single_controlled(
            zip_path,
            codec,
            selections,
            &canonical_dest,
            policy,
            cancel,
            progress,
        ),
        ArchiveFormat::Rar => archive_ext::extract_rar_controlled(
            zip_path,
            selections,
            &canonical_dest,
            policy,
            cancel,
            progress,
        ),
    }
}

fn extract_zip_selection_controlled(
    zip_path: &Path,
    selections: &[String],
    dest_dir: &Path,
    policy: ConflictPolicy,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<OpReport, OpError> {
    let file = File::open(zip_path).map_err(OpError::Io)?;
    let mut archive = ZipArchive::new(file).map_err(|e| OpError::Io(zip_err(e)))?;
    let legacy_enc = detect_archive_encoding(&mut archive);
    let matches = expand_selection_in(&mut archive, legacy_enc, selections);
    let password = archive_password(zip_path);
    let mut total_entries = 0u64;
    let mut total_bytes = 0u64;
    for item in &matches {
        total_entries += 1;
        total_bytes = total_bytes.saturating_add(item.size);
    }
    let mut state = JobProgress {
        phase: tr!("Extracting").to_string(),
        current: String::new(),
        items_done: 0,
        items_total: total_entries,
        bytes_done: 0,
        bytes_total: total_bytes,
        work_ratio: None,
    };
    emit(progress, &state, tr!("Preparing..."));

    let mut report = OpReport::default();
    // Collection of selected entry metadata keyed by normalized name so we
    // can iterate by index and stream each selected file. Each name is
    // removed once handled, so a later entry with the same name (e.g. the
    // NFD and NFC spellings of one file) is not extracted twice.
    let mut selected_names: std::collections::HashSet<String> =
        matches.iter().map(|m| m.inner.clone()).collect();

    for idx in 0..archive.len() {
        if cancel.load(Ordering::Relaxed) {
            return Err(OpError::Cancelled(report));
        }
        let (inner, is_dir, size) = {
            let Ok(zf) = archive.by_index_raw(idx) else {
                continue;
            };
            let raw_name = entry_name(&zf, legacy_enc);
            let inner = normalized_archive_name(&raw_name);
            if inner.is_empty() || is_macos_metadata_entry(&inner) {
                continue;
            }
            let is_dir = zf.is_dir() || raw_name.ends_with('/') || raw_name.ends_with('\\');
            let included = selected_names.remove(&inner);
            if !included {
                continue;
            }
            (inner, is_dir, zf.size())
        };
        let Some(rel) = safe_relative_path(&inner) else {
            continue;
        };
        let dest = dest_dir.join(&rel);
        let display_name = rel.to_string_lossy().into_owned();
        ensure_no_symlink_ancestor(dest_dir, &rel).map_err(OpError::Io)?;

        if is_dir {
            if let Ok(meta) = fs::symlink_metadata(&dest)
                && !meta.is_dir()
            {
                if policy.should_overwrite(&dest) {
                    super::ops::remove_path(&dest).map_err(OpError::Io)?;
                } else {
                    report.skipped += 1;
                    state.items_done += 1;
                    emit(progress, &state, &display_name);
                    continue;
                }
            }
            fs::create_dir_all(&dest).map_err(OpError::Io)?;
            state.items_done += 1;
            emit(progress, &state, &display_name);
            continue;
        }

        if fs::symlink_metadata(&dest).is_ok() && !policy.should_overwrite(&dest) {
            report.skipped += 1;
            state.items_done += 1;
            state.bytes_done += size;
            emit(progress, &state, &display_name);
            continue;
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(OpError::Io)?;
        }
        let mut zf = open_zip_entry(&mut archive, idx, password.as_deref()).map_err(OpError::Io)?;
        #[cfg(unix)]
        let mode = zf.unix_mode();
        let (mut out, temp) = create_extract_temp(&dest).map_err(OpError::Io)?;
        let mut buffer = vec![0u8; COPY_BUFFER_BYTES];
        let mut written = 0u64;
        let result = loop {
            if cancel.load(Ordering::Relaxed) {
                break Err(OpError::Cancelled(report.clone()));
            }
            let read = match zf.read(&mut buffer) {
                Ok(read) => read,
                Err(err) => break Err(OpError::Io(err)),
            };
            if read == 0 {
                break Ok(());
            }
            written = written.saturating_add(read as u64);
            // Zip-bomb guard: never write more than the entry declares.
            if written > size {
                break Err(OpError::Io(io::Error::new(
                    io::ErrorKind::InvalidData,
                    tr!("Archive entry is larger than declared: {}", display_name),
                )));
            }
            if let Err(err) = out.write_all(&buffer[..read]) {
                break Err(OpError::Io(err));
            }
            state.bytes_done += read as u64;
            emit(progress, &state, &display_name);
        };
        drop(out);
        if let Err(err) =
            result.and_then(|()| commit_extract_temp(&temp, &dest).map_err(OpError::Io))
        {
            let _ = fs::remove_file(&temp);
            return Err(err);
        }
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::PermissionsExt;
            // Keep the execute bits; never create world-writable files.
            let _ = fs::set_permissions(&dest, fs::Permissions::from_mode(mode & 0o755));
        }
        report.copied_files += 1;
        report.copied_bytes += size;
        state.items_done += 1;
        emit(progress, &state, &display_name);
    }
    emit(progress, &state, "");
    Ok(report)
}

/// Refuse to extract through a symlink that already exists below `base`
/// (it could point outside the target folder).
pub(super) fn ensure_no_symlink_ancestor(base: &Path, rel: &Path) -> io::Result<()> {
    let mut current = base.to_path_buf();
    for part in rel.parent().into_iter().flat_map(|p| p.components()) {
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr!("Refusing to extract through a link: {}", current.display()),
                ));
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    Ok(())
}

/// Synchronous convenience wrapper for extraction.
pub fn extract_archive_selection(
    zip_path: &Path,
    selections: &[String],
    dest_dir: &Path,
    policy: ConflictPolicy,
) -> io::Result<OpReport> {
    let cancel = AtomicBool::new(false);
    let mut noop: Box<dyn FnMut(&JobProgress)> = Box::new(|_| {});
    extract_archive_selection_controlled(
        zip_path, selections, dest_dir, policy, &cancel, &mut *noop,
    )
    .map_err(OpError::into_io)
}

#[derive(Clone, Debug)]
pub(super) struct PackItem {
    pub path: PathBuf,
    pub zip_name: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size: u64,
}

fn collect_pack_items(path: &Path, zip_name: &str, out: &mut Vec<PackItem>) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        // Store links as links (do not recurse through them).
        out.push(PackItem {
            path: path.to_path_buf(),
            zip_name: zip_name.to_string(),
            is_dir: false,
            is_symlink: true,
            size: meta.len(),
        });
        return Ok(());
    }
    if meta.is_dir() {
        let dir_name = format!("{zip_name}/");
        out.push(PackItem {
            path: path.to_path_buf(),
            zip_name: dir_name,
            is_dir: true,
            is_symlink: false,
            size: 0,
        });
        let mut children: Vec<fs::DirEntry> = Vec::new();
        for item in fs::read_dir(path)? {
            children.push(item?);
        }
        children.sort_by_key(|entry| entry.file_name().to_string_lossy().to_lowercase());
        for child in children {
            let name = child.file_name().to_string_lossy().into_owned();
            if name.is_empty() {
                continue;
            }
            let child_zip = format!("{zip_name}/{name}");
            collect_pack_items(&child.path(), &child_zip, out)?;
        }
    } else {
        out.push(PackItem {
            path: path.to_path_buf(),
            zip_name: zip_name.to_string(),
            is_dir: false,
            is_symlink: false,
            size: meta.len(),
        });
    }
    Ok(())
}

/// 依 `options.format` 建立封存檔（支援 ZIP / 7z / tar.zst / zst / RAR），
/// 先寫入同層暫存檔成功後原子替換目標檔，取消或失敗不會毀損既有檔案。
pub fn create_archive_controlled(
    archive_path: &Path,
    sources: &[PathBuf],
    options: &PackOptions,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<OpReport, OpError> {
    if sources.is_empty() {
        return Err(OpError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr!("No files or folders selected to pack."),
        )));
    }
    let Some(parent) = archive_path.parent() else {
        return Err(OpError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr!("The archive path has no parent folder."),
        )));
    };
    if !parent.is_dir() {
        return Err(OpError::Io(io::Error::new(
            io::ErrorKind::NotFound,
            tr!("Target folder not found: {}", parent.display()),
        )));
    }
    for source in sources {
        if !source.exists() {
            return Err(OpError::Io(io::Error::new(
                io::ErrorKind::NotFound,
                tr!("Source not found: {}", source.display()),
            )));
        }
        if same_path(source, archive_path) {
            return Err(OpError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr!("The archive cannot be one of the packed files."),
            )));
        }
        if source.is_dir() && is_same_or_inside(source, archive_path) {
            return Err(OpError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr!("Cannot create an archive inside a folder being packed."),
            )));
        }
    }

    let totals = scan_paths(sources);
    let mut state = JobProgress {
        phase: tr!("Compressing").to_string(),
        current: String::new(),
        items_done: 0,
        items_total: totals.entries,
        bytes_done: 0,
        bytes_total: totals.bytes,
        work_ratio: None,
    };
    emit(progress, &state, tr!("Preparing..."));

    let mut items: Vec<PackItem> = Vec::new();
    let tar_codec = options.format.tar_codec();
    if tar_codec.is_some() || matches!(options.format, PackFormat::Zip | PackFormat::SevenZ) {
        for source in sources {
            let Some(name) = source.file_name() else {
                continue;
            };
            let name = name.to_string_lossy().into_owned();
            collect_pack_items(source, &name, &mut items).map_err(OpError::Io)?;
        }
    }

    // 寫入同目錄暫存檔，全部成功才原子替換目標檔；RAR 需維持 `.rar` 副檔名以免外部 rar 自行補尾碼。
    let file_name = archive_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temp_name = if options.format == PackFormat::Rar {
        format!(".{}.rscommander-{}.rar", file_name, std::process::id())
    } else {
        format!(".{}.rscommander-{}.tmp", file_name, std::process::id())
    };
    let temp_path = archive_path.with_file_name(temp_name);
    let mut report = OpReport::default();
    let write_res = match options.format {
        PackFormat::Zip => write_zip_items(
            &temp_path,
            &items,
            options.compress,
            &options.password,
            cancel,
            progress,
            &mut state,
            &mut report,
        ),
        PackFormat::SevenZ => archive_ext::write_7z_items(
            &temp_path,
            &items,
            options.compress,
            &options.password,
            cancel,
            progress,
            &mut state,
            &mut report,
        ),
        PackFormat::Tar | PackFormat::TarGz | PackFormat::TarXz | PackFormat::TarZst => {
            archive_ext::write_tar_items(
                &temp_path,
                tar_codec.unwrap_or(Codec::Plain),
                &items,
                options.compress,
                cancel,
                progress,
                &mut state,
                &mut report,
            )
        }
        PackFormat::Zst => archive_ext::write_zst_single(
            &temp_path,
            sources,
            options.compress,
            cancel,
            progress,
            &mut state,
            &mut report,
        ),
        PackFormat::Rar => archive_ext::pack_rar_controlled(
            &temp_path,
            sources,
            options.compress,
            &options.password,
            &options.rar_path,
            cancel,
            progress,
            &mut state,
            &mut report,
        ),
    };
    let result = write_res.and_then(|()| fs::rename(&temp_path, archive_path).map_err(OpError::Io));
    if let Err(err) = result {
        let _ = fs::remove_file(&temp_path);
        return Err(match err {
            OpError::Cancelled(_) => OpError::Cancelled(report),
            other => other,
        });
    }
    emit(progress, &state, "");
    Ok(report)
}

/// 同步建立封存檔的便利封裝。
pub fn create_archive(
    archive_path: &Path,
    sources: &[PathBuf],
    options: &PackOptions,
) -> io::Result<OpReport> {
    let cancel = AtomicBool::new(false);
    let mut noop: Box<dyn FnMut(&JobProgress)> = Box::new(|_| {});
    create_archive_controlled(archive_path, sources, options, &cancel, &mut *noop)
        .map_err(OpError::into_io)
}

/// Create a ZIP archive at `zip_path` from `sources` (files and/or folders).
/// Existing target files are overwritten. `compress` chooses Deflate vs Store.
pub fn create_zip_controlled(
    zip_path: &Path,
    sources: &[PathBuf],
    compress: bool,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<OpReport, OpError> {
    let options = PackOptions {
        format: PackFormat::Zip,
        compress,
        ..Default::default()
    };
    create_archive_controlled(zip_path, sources, &options, cancel, progress)
}

/// 超過此大小即使用 ZIP64；比 4 GiB 略小，預留加密與不可壓縮資料增加的長度。
const ZIP64_THRESHOLD: u64 = 0xFF00_0000;

/// 將 `items` 打包成 ZIP；`password` 非空時以 AES-256 加密檔案內容（ZIP 無法加密檔名）。
#[allow(clippy::too_many_arguments)]
fn write_zip_items(
    zip_path: &Path,
    items: &[PackItem],
    compress: bool,
    password: &str,
    cancel: &AtomicBool,
    progress: ProgressFn,
    state: &mut JobProgress,
    report: &mut OpReport,
) -> Result<(), OpError> {
    let out_file = File::create(zip_path).map_err(OpError::Io)?;
    let mut writer = ZipWriter::new(out_file);

    let make_options = |is_dir: bool| {
        let method = if is_dir || !compress {
            CompressionMethod::Stored
        } else {
            CompressionMethod::Deflated
        };
        let options = SimpleFileOptions::default()
            .compression_method(method)
            .unix_permissions(if is_dir { 0o755 } else { 0o644 });
        if is_dir || password.is_empty() {
            options
        } else {
            options.with_aes_encryption(zip::AesMode::Aes256, password)
        }
    };

    for item in items {
        if cancel.load(Ordering::Relaxed) {
            return Err(OpError::Cancelled(report.clone()));
        }
        let display = item.zip_name.trim_end_matches('/').to_string();
        if item.is_dir {
            writer
                .add_directory(item.zip_name.as_str(), make_options(true))
                .map_err(|e| OpError::Io(zip_err(e)))?;
            state.items_done += 1;
            emit(progress, state, &display);
            continue;
        }
        if item.is_symlink {
            // Store the link itself instead of following it.
            let target = fs::read_link(&item.path).map_err(OpError::Io)?;
            writer
                .add_symlink(
                    item.zip_name.as_str(),
                    target.to_string_lossy().as_ref(),
                    make_options(false),
                )
                .map_err(|e| OpError::Io(zip_err(e)))?;
            report.copied_files += 1;
            state.items_done += 1;
            state.bytes_done += item.size;
            emit(progress, state, &display);
            continue;
        }
        let options = make_options(false).large_file(item.size >= ZIP64_THRESHOLD);
        writer
            .start_file(item.zip_name.as_str(), options)
            .map_err(|e| OpError::Io(zip_err(e)))?;
        let mut src = File::open(&item.path).map_err(OpError::Io)?;
        let mut buffer = vec![0u8; COPY_BUFFER_BYTES];
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(OpError::Cancelled(report.clone()));
            }
            let read = src.read(&mut buffer).map_err(OpError::Io)?;
            if read == 0 {
                break;
            }
            writer.write_all(&buffer[..read]).map_err(OpError::Io)?;
            state.bytes_done += read as u64;
            emit(progress, state, &display);
        }
        report.copied_files += 1;
        report.copied_bytes += item.size;
        state.items_done += 1;
        emit(progress, state, &display);
    }
    writer.finish().map_err(|e| OpError::Io(zip_err(e)))?;
    Ok(())
}

/// Synchronous convenience wrapper for packing.
pub fn create_zip(zip_path: &Path, sources: &[PathBuf], compress: bool) -> io::Result<OpReport> {
    let cancel = AtomicBool::new(false);
    let mut noop: Box<dyn FnMut(&JobProgress)> = Box::new(|_| {});
    create_zip_controlled(zip_path, sources, compress, &cancel, &mut *noop)
        .map_err(OpError::into_io)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rscommander_archive_{}_{}_{}",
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

    /// 建立一個含明文、AES-256 與 ZipCrypto 項目的 ZIP；加密項目的密碼都是 `secret`。
    pub(crate) fn write_encrypted_zip(path: &Path) {
        use zip::unstable::write::FileOptionsExt;
        let mut zip = ZipWriter::new(File::create(path).unwrap());
        let plain = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("plain.txt", plain).unwrap();
        zip.write_all(b"plain").unwrap();
        zip.start_file(
            "aes.txt",
            plain.with_aes_encryption(zip::AesMode::Aes256, "secret"),
        )
        .unwrap();
        zip.write_all(b"aes content").unwrap();
        zip.start_file(
            "old/crypto.txt",
            plain.with_deprecated_encryption(b"secret").unwrap(),
        )
        .unwrap();
        zip.write_all(b"zipcrypto content").unwrap();
        zip.finish().unwrap();
    }

    #[test]
    fn encrypted_zip_lists_and_extracts_with_password() {
        let dir = temp_dir("encrypted_zip");
        let zip_path = dir.join("enc.zip");
        let dest = dir.join("out");
        fs::create_dir_all(&dest).unwrap();
        write_encrypted_zip(&zip_path);

        let names: Vec<String> = list_archive_directory(&zip_path, "")
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        for name in ["plain.txt", "aes.txt", "old"] {
            assert!(names.iter().any(|n| n == name), "{name} missing: {names:?}");
        }

        // 未提供密碼：明文可讀，加密項目回報錯誤而非略過。
        let plain = ["plain.txt".to_string()];
        let all: Vec<String> = ["plain.txt", "aes.txt", "old/"].map(String::from).into();
        let check = |sel: &[String], pw| check_archive_password(&zip_path, sel, pw).unwrap();
        assert_eq!(check(&plain, None), PasswordStatus::Ready);
        assert_eq!(check(&all, None), PasswordStatus::Required);
        assert!(read_archive_entry(&zip_path, "plain.txt", None).is_ok());
        let err = read_archive_entry(&zip_path, "aes.txt", None).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

        // 沒有密碼時覆寫解壓失敗，既有檔案必須保留且不留暫存檔。
        fs::write(dest.join("aes.txt"), b"keep me").unwrap();
        let aes = ["aes.txt".to_string()];
        assert!(
            extract_archive_selection(&zip_path, &aes, &dest, ConflictPolicy::Overwrite).is_err()
        );
        assert_eq!(fs::read(dest.join("aes.txt")).unwrap(), b"keep me");
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 1);

        // 錯誤密碼不會被記住；ZipCrypto 1/256 的檔頭誤判要靠 CRC 擋下。
        for n in 0..600 {
            let wrong = format!("wrong{n}");
            let status = check_archive_password(&zip_path, &["old/".into()], Some(&wrong));
            assert_eq!(status.unwrap(), PasswordStatus::Wrong, "{wrong}");
        }
        assert_eq!(check(&all, None), PasswordStatus::Required);

        assert_eq!(check(&all, Some("secret")), PasswordStatus::Ready);
        assert_eq!(check(&all, None), PasswordStatus::Ready);
        let data = read_archive_entry(&zip_path, "old/crypto.txt", None).unwrap();
        assert_eq!(data.bytes, b"zipcrypto content");
        let report =
            extract_archive_selection(&zip_path, &all, &dest, ConflictPolicy::Overwrite).unwrap();
        assert_eq!(report.copied_files, 3);
        assert_eq!(fs::read(dest.join("aes.txt")).unwrap(), b"aes content");
        assert_eq!(
            fs::read(dest.join("old/crypto.txt")).unwrap(),
            b"zipcrypto content"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// 建立含明文與加密項目的 7z，密碼為 `secret`；`encrypt_list` 決定是否連檔名清單一起加密。
    pub(crate) fn write_encrypted_7z(path: &Path, encrypt_list: bool) {
        use sevenz_rust2::encoder_options::AesEncoderOptions;
        use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderConfiguration, EncoderMethod};
        let mut writer = ArchiveWriter::create(path).unwrap();
        writer.set_encrypt_header(encrypt_list);
        let lzma = || EncoderConfiguration::new(EncoderMethod::LZMA2);
        let aes = || AesEncoderOptions::new("secret".into()).into();
        let stored = EncoderConfiguration::new(EncoderMethod::COPY);
        for (name, body, methods) in [
            ("plain.txt", "plain", vec![lzma()]),
            ("dir/stored.txt", "stored content", vec![stored, aes()]),
            ("aes.txt", "aes content", vec![lzma(), aes()]),
        ] {
            writer.set_content_methods(methods);
            writer
                .push_archive_entry(ArchiveEntry::new_file(name), Some(body.as_bytes()))
                .unwrap();
        }
        writer.finish().unwrap();
    }

    #[test]
    fn encrypted_7z_lists_and_extracts_with_password() {
        for encrypt_list in [false, true] {
            let dir = temp_dir("encrypted_7z");
            let path = dir.join("enc.7z");
            let dest = dir.join("out");
            fs::create_dir_all(&dest).unwrap();
            write_encrypted_7z(&path, encrypt_list);
            let check = |sel: &[&str], pw| {
                let sel: Vec<String> = sel.iter().map(|s| s.to_string()).collect();
                check_archive_password(&path, &sel, pw).unwrap()
            };
            let all = ["plain.txt", "aes.txt", "dir/"];

            if encrypt_list {
                assert_eq!(check(&[], None), PasswordStatus::Required);
                assert_eq!(check(&[], Some("nope")), PasswordStatus::Wrong);
                let err = list_archive_directory(&path, "").unwrap_err();
                assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
            } else {
                // 明文項目不受加密區塊影響。
                assert_eq!(check(&[], None), PasswordStatus::Ready);
                assert_eq!(check(&["plain.txt"], None), PasswordStatus::Ready);
                let data = read_archive_entry(&path, "plain.txt", None).unwrap();
                assert_eq!(data.bytes, b"plain");
                let plain = ["plain.txt".to_string()];
                extract_archive_selection(&path, &plain, &dest, ConflictPolicy::Overwrite).unwrap();
                let err = read_archive_entry(&path, "aes.txt", None).unwrap_err();
                assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
            }
            assert_eq!(check(&all, None), PasswordStatus::Required);
            for item in ["aes.txt", "dir/"] {
                assert_eq!(
                    check(&[item], Some("nope")),
                    PasswordStatus::Wrong,
                    "{item}"
                );
            }
            assert_eq!(check(&all, None), PasswordStatus::Required);

            // 記住的密碼錯誤時（例如檔案被換掉）：保留既有檔案，並重新詢問密碼。
            fs::write(dest.join("aes.txt"), b"keep me").unwrap();
            let selections = all.map(String::from);
            let extract =
                || extract_archive_selection(&path, &selections, &dest, ConflictPolicy::Overwrite);
            remember_archive_password(&path, "nope");
            assert!(extract().is_err());
            assert_eq!(fs::read(dest.join("aes.txt")).unwrap(), b"keep me");
            assert!(matches!(
                check(&all, None),
                PasswordStatus::Required | PasswordStatus::Wrong
            ));

            assert_eq!(check(&all, Some("secret")), PasswordStatus::Ready);
            assert_eq!(check(&all, None), PasswordStatus::Ready);
            assert_eq!(list_archive_directory(&path, "").unwrap().len(), 4);
            let data = read_archive_entry(&path, "dir/stored.txt", None).unwrap();
            assert_eq!(data.bytes, b"stored content");
            assert_eq!(extract().unwrap().copied_files, 3);
            assert_eq!(fs::read(dest.join("aes.txt")).unwrap(), b"aes content");
            assert_eq!(fs::read_dir(&dest).unwrap().count(), 3);
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn packed_encrypted_7z_uses_strong_key_derivation() {
        let dir = temp_dir("packed_7z_kdf");
        let src = dir.join("a.txt");
        fs::write(&src, b"secret content").unwrap();
        let path = dir.join("a.7z");
        let opts = PackOptions {
            format: PackFormat::SevenZ,
            password: "secret".to_string(),
            ..Default::default()
        };
        create_archive(&path, &[src], &opts).unwrap();

        // 檔尾明文的 AES coder：方法 ID、屬性長度 34、旗標 0xC0 加上次數指數 19。
        let coder = [0x06, 0xF1, 0x07, 0x01, 34, 0xC0 | 19];
        let bytes = fs::read(&path).unwrap();
        assert!(bytes.windows(coder.len()).any(|w| w == coder));

        let all = ["a.txt".to_string()];
        let check = |pw| check_archive_password(&path, &all, pw).unwrap();
        assert_eq!(check(None), PasswordStatus::Required);
        assert_eq!(check(Some("nope")), PasswordStatus::Wrong);
        assert_eq!(check(Some("secret")), PasswordStatus::Ready);
        let data = read_archive_entry(&path, "a.txt", None).unwrap();
        assert_eq!(data.bytes, b"secret content");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn packed_7z_uses_different_iv_per_file() {
        let dir = temp_dir("packed_7z_iv");
        let sources = ["a.txt", "b.txt"].map(|name| dir.join(name));
        for src in &sources {
            fs::write(src, [b'x'; 64]).unwrap();
        }
        let path = dir.join("same.7z");
        let opts = PackOptions {
            format: PackFormat::SevenZ,
            compress: false,
            password: "secret".to_string(),
            ..Default::default()
        };
        create_archive(&path, &sources, &opts).unwrap();
        // 內容相同且不壓縮的兩個檔案，密文從 32 bytes 的簽章之後依序存放。
        let bytes = fs::read(&path).unwrap();
        assert_ne!(bytes[32..48], bytes[96..112]);

        let all = ["a.txt", "b.txt"].map(String::from);
        let status = check_archive_password(&path, &all, Some("secret")).unwrap();
        assert_eq!(status, PasswordStatus::Ready);
        for name in &all {
            let data = read_archive_entry(&path, name, None).unwrap();
            assert_eq!(data.bytes, [b'x'; 64]);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn packed_encrypted_zip_roundtrip() {
        for compress in [true, false] {
            let dir = temp_dir("packed_enc_zip");
            let src = dir.join("docs");
            fs::create_dir_all(src.join("sub")).unwrap();
            fs::write(src.join("a.txt"), b"UNIQUE-SECRET-PAYLOAD").unwrap();
            fs::write(src.join("sub/empty"), b"").unwrap();
            let path = dir.join("enc.zip");
            let opts = PackOptions {
                compress,
                password: "密碼secret".to_string(),
                ..Default::default()
            };
            create_archive(&path, &[src], &opts).unwrap();
            let bytes = fs::read(&path).unwrap();
            assert!(!bytes.windows(13).any(|w| w == b"UNIQUE-SECRET"));

            let all = ["docs/".to_string()];
            let check = |pw| check_archive_password(&path, &all, pw).unwrap();
            assert_eq!(check(None), PasswordStatus::Required);
            assert_eq!(check(Some("nope")), PasswordStatus::Wrong);
            assert_eq!(check(Some("密碼secret")), PasswordStatus::Ready);
            let out = dir.join("out");
            fs::create_dir_all(&out).unwrap();
            let report =
                extract_archive_selection(&path, &all, &out, ConflictPolicy::Overwrite).unwrap();
            assert_eq!(report.copied_files, 2);
            assert_eq!(
                fs::read(out.join("docs/a.txt")).unwrap(),
                b"UNIQUE-SECRET-PAYLOAD"
            );
            assert_eq!(fs::read(out.join("docs/sub/empty")).unwrap(), b"");
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn damaged_7z_and_zst_keep_existing_file_on_overwrite() {
        for (format, name) in [
            (PackFormat::SevenZ, "bad.7z"),
            (PackFormat::TarZst, "bad.tar.zst"),
            (PackFormat::Zst, "a.txt.zst"),
        ] {
            let dir = temp_dir("damaged_other");
            let dest = dir.join("out");
            fs::create_dir_all(&dest).unwrap();
            // 不可壓縮的內容，確保壞掉的位置落在檔案資料而非標頭。
            let mut seed = 1u32;
            let body: Vec<u8> = std::iter::repeat_with(|| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            })
            .take(600_000)
            .collect();
            fs::write(dir.join("a.txt"), &body).unwrap();
            let path = dir.join(name);
            let opts = PackOptions {
                format,
                compress: false,
                ..Default::default()
            };
            create_archive(&path, &[dir.join("a.txt")], &opts).unwrap();
            let mut bytes = fs::read(&path).unwrap();
            if format == PackFormat::SevenZ {
                bytes[300_000] ^= 0xFF;
            } else {
                bytes.truncate(300_000);
            }
            fs::write(&path, bytes).unwrap();
            fs::write(dest.join("a.txt"), b"keep me").unwrap();
            let selection = ["a.txt".to_string()];
            let result =
                extract_archive_selection(&path, &selection, &dest, ConflictPolicy::Overwrite);
            assert!(result.is_err(), "{name}");
            assert_eq!(fs::read(dest.join("a.txt")).unwrap(), b"keep me", "{name}");
            assert_eq!(fs::read_dir(&dest).unwrap().count(), 1, "{name}");
            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn damaged_entry_keeps_existing_file_on_overwrite() {
        let dir = temp_dir("damaged_zip");
        let zip_path = dir.join("bad.zip");
        let dest = dir.join("out");
        fs::create_dir_all(&dest).unwrap();
        fs::write(dir.join("a.txt"), b"UNIQUE-PAYLOAD").unwrap();
        create_zip(&zip_path, &[dir.join("a.txt")], false).unwrap();
        let mut bytes = fs::read(&zip_path).unwrap();
        let pos = bytes
            .windows(14)
            .position(|w| w == b"UNIQUE-PAYLOAD")
            .unwrap();
        bytes[pos] = b'X';
        fs::write(&zip_path, bytes).unwrap();
        fs::write(dest.join("a.txt"), b"keep me").unwrap();
        let selection = ["a.txt".to_string()];
        assert!(
            extract_archive_selection(&zip_path, &selection, &dest, ConflictPolicy::Overwrite)
                .is_err()
        );
        assert_eq!(fs::read(dest.join("a.txt")).unwrap(), b"keep me");
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancelled_pack_keeps_existing_archive() {
        let root = temp_dir("keepzip");
        let src = root.join("a.txt");
        fs::write(&src, "a").unwrap();
        let zip_path = root.join("out.zip");
        fs::write(&zip_path, "old archive").unwrap();
        let cancel = AtomicBool::new(true);
        let mut noop = |_: &JobProgress| {};
        assert!(create_zip_controlled(&zip_path, &[src], true, &cancel, &mut noop).is_err());
        assert_eq!(fs::read_to_string(&zip_path).unwrap(), "old archive");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn extraction_refuses_existing_links_in_target() {
        let root = temp_dir("ziplink");
        let staging = root.join("staging");
        fs::create_dir_all(staging.join("sub")).unwrap();
        fs::write(staging.join("sub").join("f.txt"), "payload").unwrap();
        let zip_path = root.join("x.zip");
        create_zip(&zip_path, &[staging.join("sub")], true).unwrap();
        let target = root.join("target");
        let outside = root.join("outside");
        fs::create_dir_all(&target).unwrap();
        fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, target.join("sub")).unwrap();
        let result = extract_archive_selection(
            &zip_path,
            &["sub/f.txt".to_string()],
            &target,
            ConflictPolicy::Overwrite,
        );
        assert!(result.is_err());
        assert!(!outside.join("f.txt").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn packs_and_lists_zip_contents() {
        let root = temp_dir("pack");
        let src = root.join("folder");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("a.txt"), b"hello").unwrap();
        fs::write(src.join("sub").join("b.bin"), vec![5u8; 4096]).unwrap();
        let zip_path = root.join("out.zip");

        // Empty dir entries and files are both recorded.
        let report = create_zip(&zip_path, std::slice::from_ref(&src), true).unwrap();
        assert_eq!(report.copied_files, 2);
        assert!(is_zip_file(&zip_path));

        let root_listing = list_archive_directory(&zip_path, "").unwrap();
        let names: Vec<&str> = root_listing.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["..", "folder"]);
        assert!(root_listing[1].is_dir());

        let folder_listing = list_archive_directory(&zip_path, "folder/").unwrap();
        let names: Vec<&str> = folder_listing.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["..", "sub", "a.txt"]);
        assert_eq!(folder_listing[2].size, 5);
        assert!(folder_listing[2].modified.is_some());

        let data = read_archive_entry(&zip_path, "folder/a.txt", None).unwrap();
        assert_eq!(data.bytes, b"hello");
        assert_eq!(data.size, 5);
        assert!(!data.truncated);

        // Read with a tiny limit reports truncation.
        let data = read_archive_entry(&zip_path, "folder/sub/b.bin", Some(100)).unwrap();
        assert_eq!(data.bytes.len(), 100);
        assert!(data.truncated);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn stored_and_deflated_round_trip() {
        let root = temp_dir("stored");
        let src = root.join("data.txt");
        let content = "repeat repeat repeat repeat\n".repeat(200);
        fs::write(&src, &content).unwrap();
        for (name, compress) in [("stored.zip", false), ("deflate.zip", true)] {
            let zip_path = root.join(name);
            create_zip(&zip_path, std::slice::from_ref(&src), compress).unwrap();
            let out = root.join(format!("out_{name}"));
            fs::create_dir_all(&out).unwrap();
            let report = extract_archive_selection(
                &zip_path,
                &["data.txt".to_string()],
                &out,
                ConflictPolicy::Overwrite,
            )
            .unwrap();
            assert_eq!(report.copied_files, 1);
            assert_eq!(fs::read_to_string(out.join("data.txt")).unwrap(), content);
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn extracts_directory_selection_and_handles_conflicts() {
        let root = temp_dir("extract");
        let src = root.join("dir");
        fs::create_dir_all(src.join("nested")).unwrap();
        fs::write(src.join("one.txt"), b"one").unwrap();
        fs::write(src.join("nested").join("two.txt"), b"two").unwrap();
        let zip_path = root.join("a.zip");
        create_zip(&zip_path, std::slice::from_ref(&src), false).unwrap();

        let dest = root.join("dest");
        fs::create_dir_all(&dest).unwrap();
        fs::create_dir_all(dest.join("dir")).unwrap();
        fs::write(dest.join("dir").join("one.txt"), b"old").unwrap();

        let conflicts = collect_archive_conflicts(&zip_path, &["dir/".to_string()], &dest).unwrap();
        assert_eq!(conflicts.len(), 1);
        assert!(conflicts[0].ends_with("one.txt"));

        let report = extract_archive_selection(
            &zip_path,
            &["dir/".to_string()],
            &dest,
            ConflictPolicy::Skip,
        )
        .unwrap();
        assert_eq!(report.skipped, 1);
        assert_eq!(
            fs::read_to_string(dest.join("dir").join("one.txt")).unwrap(),
            "old"
        );
        assert_eq!(
            fs::read_to_string(dest.join("dir").join("nested").join("two.txt")).unwrap(),
            "two"
        );

        // Overwrite existing file.
        let report = extract_archive_selection(
            &zip_path,
            &["dir/one.txt".to_string()],
            &dest,
            ConflictPolicy::Overwrite,
        )
        .unwrap();
        assert_eq!(report.copied_files, 1);
        assert_eq!(
            fs::read_to_string(dest.join("dir").join("one.txt")).unwrap(),
            "one"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cancel_removes_partial_archive_and_progress_is_reported() {
        let root = temp_dir("cancel");
        let src = root.join("big.bin");
        fs::write(&src, vec![9u8; 200_000]).unwrap();
        let zip_path = root.join("big.zip");
        let cancel = AtomicBool::new(true);
        let mut sink = |_p: &JobProgress| {};
        let err = create_zip_controlled(
            &zip_path,
            std::slice::from_ref(&src),
            true,
            &cancel,
            &mut sink,
        )
        .unwrap_err();
        assert!(err.is_cancelled());
        assert!(!zip_path.exists());

        let cancel = AtomicBool::new(false);
        let mut updates: Vec<JobProgress> = Vec::new();
        let mut sink = |p: &JobProgress| updates.push(p.clone());
        create_zip_controlled(
            &zip_path,
            std::slice::from_ref(&src),
            true,
            &cancel,
            &mut sink,
        )
        .unwrap();
        assert!(updates.iter().any(|p| p.bytes_total == 200_000));
        assert!(updates.last().unwrap().items_done >= 1);

        // Cancel during extraction leaves no partial destination file.
        let dest = root.join("dest");
        fs::create_dir_all(&dest).unwrap();
        let cancel = AtomicBool::new(true);
        let mut sink = |_p: &JobProgress| {};
        let err = extract_archive_selection_controlled(
            &zip_path,
            &["big.bin".to_string()],
            &dest,
            ConflictPolicy::Overwrite,
            &cancel,
            &mut sink,
        )
        .unwrap_err();
        assert!(err.is_cancelled());
        assert!(!dest.join("big.bin").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_unsafe_entry_names_and_packing_inside_source() {
        assert!(safe_relative_path("../evil.txt").is_none());
        assert!(safe_relative_path("/absolute.txt").is_none());
        assert!(safe_relative_path("C:/drive.txt").is_none());
        assert!(safe_relative_path("sub/file.txt").is_some());

        let root = temp_dir("unsafe");
        let src = root.join("folder");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("a.txt"), b"a").unwrap();
        let inside = src.join("out.zip");
        assert!(create_zip(&inside, std::slice::from_ref(&src), true).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reads_utf8_filename_with_and_without_utf8_flag() {
        let root = temp_dir("utf8");
        let dir_name = "測試資料夾";
        let file_name = "中文檔案_日本語.txt";
        let inner_file = format!("{dir_name}/{file_name}");
        let src = root.join(dir_name);
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join(file_name), "哈囉 Unicode").unwrap();

        let zip_path = root.join("unicode.zip");
        create_zip(&zip_path, std::slice::from_ref(&src), true).unwrap();

        // 驗證一般（有標記 UTF-8 flag）的打包與讀取。
        let listing = list_archive_directory(&zip_path, &format!("{dir_name}/")).unwrap();
        assert!(listing.iter().any(|e| e.name == file_name));

        // 複製一份並手動清除所有 Local/Central Header 的 UTF-8 flag (bit 11 = 0x0800)，
        // 模擬舊版 Mac/Linux 工具塞入 UTF-8 檔名卻未標記旗標的情境。
        let mut bytes = fs::read(&zip_path).unwrap();
        let mut i = 0;
        let mut cleared = 0usize;
        while i + 8 <= bytes.len() {
            if &bytes[i..i + 4] == b"PK\x03\x04" && i + 8 <= bytes.len() {
                bytes[i + 7] &= !0x08;
                cleared += 1;
            } else if &bytes[i..i + 4] == b"PK\x01\x02" && i + 10 <= bytes.len() {
                bytes[i + 9] &= !0x08;
                cleared += 1;
            }
            i += 1;
        }
        assert!(cleared >= 2);
        let unflagged_zip = root.join("unflagged_utf8.zip");
        fs::write(&unflagged_zip, &bytes).unwrap();

        let listing = list_archive_directory(&unflagged_zip, &format!("{dir_name}/")).unwrap();
        assert!(
            listing.iter().any(|e| e.name == file_name),
            "expected UTF-8 filename in listing, got: {:?}",
            listing.iter().map(|e| &e.name).collect::<Vec<_>>()
        );

        let data = read_archive_entry(&unflagged_zip, &inner_file, None).unwrap();
        assert_eq!(String::from_utf8(data.bytes).unwrap(), "哈囉 Unicode");

        let dest = root.join("dest");
        fs::create_dir_all(&dest).unwrap();
        extract_archive_selection(
            &unflagged_zip,
            &[format!("{dir_name}/")],
            &dest,
            ConflictPolicy::Overwrite,
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(dest.join(dir_name).join(file_name)).unwrap(),
            "哈囉 Unicode"
        );

        let _ = fs::remove_dir_all(&root);
    }

    /// 簡易建立未標記 UTF-8 flag（bit 11 = 0）的 Stored ZIP，直接寫入指定的原始檔名位元組，
    /// 用於模擬舊版 Windows 工具產生的 CP950/Big5、GBK、Shift-JIS 壓縮檔。
    fn write_raw_stored_zip(path: &Path, entries: &[(&[u8], &[u8])]) {
        fn crc32(data: &[u8]) -> u32 {
            let mut crc = 0xFFFF_FFFFu32;
            for &byte in data {
                crc ^= byte as u32;
                for _ in 0..8 {
                    let mask = (crc & 1).wrapping_neg();
                    crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
                }
            }
            !crc
        }

        let mut out = Vec::new();
        let mut cd = Vec::new();
        for (name, data) in entries {
            let offset = out.len() as u32;
            let crc = crc32(data);
            let len = data.len() as u32;
            let name_len = name.len() as u16;

            // Local File Header（flags = 0，明確不設 UTF-8 bit 11）
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes()); // version needed
            out.extend_from_slice(&0u16.to_le_bytes()); // general purpose flags
            out.extend_from_slice(&0u16.to_le_bytes()); // method = Stored
            out.extend_from_slice(&0u16.to_le_bytes()); // mod time
            out.extend_from_slice(&0u16.to_le_bytes()); // mod date
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&name_len.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // extra len
            out.extend_from_slice(name);
            out.extend_from_slice(data);

            // Central Directory Header
            cd.extend_from_slice(b"PK\x01\x02");
            cd.extend_from_slice(&20u16.to_le_bytes()); // version made by
            cd.extend_from_slice(&20u16.to_le_bytes()); // version needed
            cd.extend_from_slice(&0u16.to_le_bytes()); // flags
            cd.extend_from_slice(&0u16.to_le_bytes()); // method = Stored
            cd.extend_from_slice(&0u16.to_le_bytes()); // mod time
            cd.extend_from_slice(&0u16.to_le_bytes()); // mod date
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&len.to_le_bytes());
            cd.extend_from_slice(&len.to_le_bytes());
            cd.extend_from_slice(&name_len.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes()); // extra len
            cd.extend_from_slice(&0u16.to_le_bytes()); // comment len
            cd.extend_from_slice(&0u16.to_le_bytes()); // disk number
            cd.extend_from_slice(&0u16.to_le_bytes()); // internal attr
            cd.extend_from_slice(&0u32.to_le_bytes()); // external attr
            cd.extend_from_slice(&offset.to_le_bytes());
            cd.extend_from_slice(name);
        }

        let cd_offset = out.len() as u32;
        let cd_size = cd.len() as u32;
        let count = entries.len() as u16;
        out.extend_from_slice(&cd);

        // End of Central Directory
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());

        fs::write(path, out).unwrap();
    }

    /// (zip 檔名, 標籤, 原始檔名位元組, 預期解碼結果)
    type LegacyCase<'a> = (&'a str, &'a str, &'a [&'a [u8]], &'a [&'a str]);

    #[test]
    fn decodes_legacy_windows_encodings() {
        let root = temp_dir("legacy_enc");
        let cases: &[LegacyCase] = &[
            (
                "big5.zip",
                "big5",
                &[
                    b"\xb4\xfa\xb8\xd5\xa4\xe5\xa5\xf3.txt", // 測試文件.txt (CP950/Big5)
                    b"\xad\xab\xad\x6e\xb8\xea\xae\xc6\xb3\xc6\xa5\xf7.txt", // 重要資料備份.txt (CP950/Big5)
                ],
                &["測試文件.txt", "重要資料備份.txt"],
            ),
            (
                "sjis.zip",
                "sjis",
                &[
                    b"\x83\x65\x83\x58\x83\x67\x8f\x91\x97\xde.txt", // テスト書類.txt (Shift-JIS)
                    b"\x93\xfa\x96\x7b\x8c\xea\x83\x74\x83\x40\x83\x43\x83\x8b.txt", // 日本語ファイル.txt (Shift-JIS)
                ],
                &["テスト書類.txt", "日本語ファイル.txt"],
            ),
            (
                // 西歐語系 Windows 檔案總管：CP437，應交由 zip crate 解碼而非誤判成 windows-1252。
                "cp437.zip",
                "cp437",
                &[
                    b"M\x81ller Bericht.doc", // Müller Bericht.doc
                    b"\x9Abersicht.xls",      // Übersicht.xls
                    b"Gr\x94\xE1e.txt",       // Größe.txt
                ],
                &["Müller Bericht.doc", "Übersicht.xls", "Größe.txt"],
            ),
            (
                // 單一 CP437 檔名曾被 chardetng 誤判成 Shift_JIS（"M〕ler"）。
                "cp437_single.zip",
                "cp437_single",
                &[b"M\x81ller Bericht.doc"],
                &["Müller Bericht.doc"],
            ),
            (
                "gbk.zip",
                "gbk",
                &[
                    b"\xb2\xe2\xca\xd4\xce\xc4\xb5\xb5\xd7\xca\xc1\xcf.txt", // 测试文档资料.txt (GBK)
                    b"\xd6\xd0\xce\xc4\xce\xc4\xbc\xfe\xc3\xfb\xc1\xd0\xb1\xed.txt", // 中文文件名列表.txt (GBK)
                ],
                &["测试文档资料.txt", "中文文件名列表.txt"],
            ),
        ];

        for (zip_name, label, raw_names, expected_names) in cases {
            let zip_path = root.join(zip_name);
            let entries: Vec<(&[u8], &[u8])> =
                raw_names.iter().map(|&n| (n, b"ok".as_slice())).collect();
            write_raw_stored_zip(&zip_path, &entries);

            let listing = list_archive_directory(&zip_path, "").unwrap();
            let got: Vec<&str> = listing.iter().map(|e| e.name.as_str()).collect();
            for &expected in *expected_names {
                assert!(
                    got.contains(&expected),
                    "[{label}] expected {expected:?} in listing, got {got:?}"
                );
            }

            let dest = root.join(format!("out_{label}"));
            fs::create_dir_all(&dest).unwrap();
            let selections: Vec<String> = expected_names.iter().map(|s| s.to_string()).collect();
            extract_archive_selection(&zip_path, &selections, &dest, ConflictPolicy::Overwrite)
                .unwrap();
            for &expected in *expected_names {
                assert_eq!(fs::read_to_string(dest.join(expected)).unwrap(), "ok");
            }
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn normalizes_macos_nfd_filenames_to_nfc() {
        let root = temp_dir("nfd");
        let nfd_cafe = "cafe\u{0301}.txt";
        let nfc_cafe = "caf\u{00e9}.txt";
        let nfd_ga = "\u{304b}\u{3099}.txt";
        let nfc_ga = "\u{304c}.txt";

        let zip_path = root.join("nfd.zip");
        write_raw_stored_zip(
            &zip_path,
            &[
                (nfd_cafe.as_bytes(), b"latte"),
                (nfd_ga.as_bytes(), b"kana"),
            ],
        );

        let listing = list_archive_directory(&zip_path, "").unwrap();
        let names: Vec<&str> = listing.iter().map(|e| e.name.as_str()).collect();
        assert!(names.contains(&nfc_cafe), "got {names:?}");
        assert!(names.contains(&nfc_ga), "got {names:?}");

        // 無論用 NFC 或 NFD 查詢都能讀到同一個項目。
        let data_nfc = read_archive_entry(&zip_path, nfc_cafe, None).unwrap();
        assert_eq!(data_nfc.bytes, b"latte");
        let data_nfd = read_archive_entry(&zip_path, nfd_cafe, None).unwrap();
        assert_eq!(data_nfd.bytes, b"latte");

        let dest = root.join("out");
        fs::create_dir_all(&dest).unwrap();
        extract_archive_selection(
            &zip_path,
            &[nfc_cafe.to_string(), nfc_ga.to_string()],
            &dest,
            ConflictPolicy::Overwrite,
        )
        .unwrap();
        assert_eq!(fs::read_to_string(dest.join(nfc_cafe)).unwrap(), "latte");
        assert_eq!(fs::read_to_string(dest.join(nfc_ga)).unwrap(), "kana");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn filters_macos_metadata_directory() {
        let root = temp_dir("macosx");
        let zip_path = root.join("finder.zip");
        write_raw_stored_zip(
            &zip_path,
            &[
                (b"__MACOSX/", b""),
                (b"__MACOSX/._hello.txt", b"appledouble"),
                (b"__MACOSX/sub/._nested.txt", b"appledouble"),
                (b"hello.txt", b"world"),
            ],
        );

        let listing = list_archive_directory(&zip_path, "").unwrap();
        let names: Vec<&str> = listing.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["..", "hello.txt"]);

        let matches = expand_archive_selection(
            &zip_path,
            &["__MACOSX/".to_string(), "hello.txt".to_string()],
        )
        .unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].inner, "hello.txt");

        let dest = root.join("out");
        fs::create_dir_all(&dest).unwrap();
        extract_archive_selection(
            &zip_path,
            &["__MACOSX/".to_string(), "hello.txt".to_string()],
            &dest,
            ConflictPolicy::Overwrite,
        )
        .unwrap();
        assert!(!dest.join("__MACOSX").exists());
        assert_eq!(fs::read_to_string(dest.join("hello.txt")).unwrap(), "world");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn short_big5_name_uses_locale_hint() {
        // 測試.txt (CP950/Big5)：樣本太短，無提示時 chardetng 會猜成 EUC-KR。
        let names = vec![b"\xb4\xfa\xb8\xd5.txt".to_vec()];
        assert_eq!(
            detect_legacy_encoding(&names, Some(b"tw")),
            Some(encoding_rs::BIG5)
        );
        // 解碼後不含漢字／假名／韓文字的結果一律不採用。
        let cp437 = vec![b"M\x81ller Bericht.doc".to_vec()];
        assert_eq!(detect_legacy_encoding(&cp437, None), None);
        assert_eq!(detect_legacy_encoding(&cp437, Some(b"tw")), None);
        assert_eq!(detect_legacy_encoding(&[], Some(b"tw")), None);
    }

    #[test]
    fn nfd_selection_matches_nfc_entry() {
        let root = temp_dir("nfd_sel");
        let zip_path = root.join("sel.zip");
        write_raw_stored_zip(
            &zip_path,
            &[("caf\u{00e9}/a.txt".as_bytes(), b"a"), (b"other.txt", b"o")],
        );
        let matches = expand_archive_selection(&zip_path, &["cafe\u{0301}/".to_string()]).unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].inner, "caf\u{00e9}/a.txt");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn nfd_and_nfc_duplicates_extract_once() {
        let root = temp_dir("nfd_dup");
        let zip_path = root.join("dup.zip");
        write_raw_stored_zip(
            &zip_path,
            &[
                ("cafe\u{0301}.txt".as_bytes(), b"first"),
                ("caf\u{00e9}.txt".as_bytes(), b"second"),
            ],
        );
        let nfc = "caf\u{00e9}.txt".to_string();
        let matches = expand_archive_selection(&zip_path, std::slice::from_ref(&nfc)).unwrap();
        assert_eq!(matches.len(), 1);

        let dest = root.join("out");
        fs::create_dir_all(&dest).unwrap();
        let report = extract_archive_selection(
            &zip_path,
            std::slice::from_ref(&nfc),
            &dest,
            ConflictPolicy::Overwrite,
        )
        .unwrap();
        assert_eq!(report.copied_files, 1);
        assert_eq!(report.skipped, 0);
        assert_eq!(fs::read_to_string(dest.join(&nfc)).unwrap(), "first");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sevenz_pack_list_read_and_extract_roundtrip() {
        let root = temp_dir("7z_roundtrip");
        let src_dir = root.join("project");
        fs::create_dir_all(src_dir.join("sub")).unwrap();
        fs::write(src_dir.join("readme.txt"), "hello 7z world").unwrap();
        fs::write(src_dir.join("sub/data.bin"), vec![42u8; 4096]).unwrap();

        let archive = root.join("bundle.7z");
        let opts = PackOptions {
            format: PackFormat::SevenZ,
            compress: true,
            ..Default::default()
        };
        let pack_report = create_archive(&archive, std::slice::from_ref(&src_dir), &opts).unwrap();
        assert_eq!(pack_report.copied_files, 2);
        assert_eq!(detect_archive_format(&archive), Some(ArchiveFormat::SevenZ));
        assert!(is_archive_file(&archive));

        let top = list_archive_directory(&archive, "").unwrap();
        assert!(top.iter().any(|e| e.name == "project" && e.is_dir()));
        let inside = list_archive_directory(&archive, "project").unwrap();
        assert!(inside.iter().any(|e| e.name == "readme.txt" && !e.is_dir()));
        assert!(inside.iter().any(|e| e.name == "sub" && e.is_dir()));

        let partial = read_archive_entry(&archive, "project/readme.txt", Some(5)).unwrap();
        assert_eq!(&partial.bytes, b"hello");
        assert!(partial.truncated);

        let full = read_archive_entry(&archive, "project/sub/data.bin", None).unwrap();
        assert_eq!(full.bytes.len(), 4096);
        assert!(!full.truncated);

        let out = root.join("out");
        fs::create_dir_all(&out).unwrap();
        let ext_report = extract_archive_selection(
            &archive,
            &["project/".to_string()],
            &out,
            ConflictPolicy::Overwrite,
        )
        .unwrap();
        assert_eq!(ext_report.copied_files, 2);
        assert_eq!(
            fs::read_to_string(out.join("project/readme.txt")).unwrap(),
            "hello 7z world"
        );
        assert_eq!(
            fs::read(out.join("project/sub/data.bin")).unwrap().len(),
            4096
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn tar_family_pack_list_read_and_extract_roundtrip() {
        for (pack, codec) in [
            (PackFormat::Tar, Codec::Plain),
            (PackFormat::TarGz, Codec::Gz),
            (PackFormat::TarXz, Codec::Xz),
            (PackFormat::TarZst, Codec::Zst),
        ] {
            assert_eq!(PackFormat::from_code(pack.code()), Some(pack));
            let root = temp_dir("tar_zst_roundtrip");
            let src_dir = root.join("docs");
            fs::create_dir_all(src_dir.join("nested")).unwrap();
            fs::write(src_dir.join("a.txt"), "alpha content").unwrap();
            fs::write(src_dir.join("nested/b.txt"), "beta content").unwrap();

            let archive = root.join(format!("docs.{}", pack.extension()));
            let opts = PackOptions {
                format: pack,
                compress: true,
                ..Default::default()
            };
            let pack_report =
                create_archive(&archive, std::slice::from_ref(&src_dir), &opts).unwrap();
            assert_eq!(pack_report.copied_files, 2);
            assert_eq!(
                detect_archive_format(&archive),
                Some(ArchiveFormat::Tar(codec))
            );

            let listing = list_archive_directory(&archive, "docs").unwrap();
            assert!(listing.iter().any(|e| e.name == "a.txt"));
            assert!(listing.iter().any(|e| e.name == "nested" && e.is_dir()));

            let data = read_archive_entry(&archive, "docs/nested/b.txt", None).unwrap();
            assert_eq!(data.bytes, b"beta content");
            assert!(!data.truncated);

            let out = root.join("out");
            fs::create_dir_all(&out).unwrap();
            let report = extract_archive_selection(
                &archive,
                &["docs/nested/".to_string()],
                &out,
                ConflictPolicy::Overwrite,
            )
            .unwrap();
            assert_eq!(report.copied_files, 1);
            assert_eq!(
                fs::read_to_string(out.join("docs/nested/b.txt")).unwrap(),
                "beta content"
            );
            assert!(!out.join("docs/a.txt").exists());
            let _ = fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn single_zst_pack_list_read_and_extract_roundtrip() {
        let root = temp_dir("single_zst");
        let src = root.join("notes.txt");
        fs::write(&src, "zstd single file payload").unwrap();

        let archive = root.join("notes.txt.zst");
        let opts = PackOptions {
            format: PackFormat::Zst,
            compress: true,
            ..Default::default()
        };
        create_archive(&archive, std::slice::from_ref(&src), &opts).unwrap();
        assert_eq!(
            detect_archive_format(&archive),
            Some(ArchiveFormat::Single(Codec::Zst))
        );

        let entries = list_archive_directory(&archive, "").unwrap();
        assert!(entries.iter().any(|e| e.name == "notes.txt" && !e.is_dir()));

        let read = read_archive_entry(&archive, "notes.txt", Some(4)).unwrap();
        assert_eq!(&read.bytes, b"zstd");
        assert!(read.truncated);

        let out = root.join("out");
        fs::create_dir_all(&out).unwrap();
        let report = extract_archive_selection(
            &archive,
            &["notes.txt".to_string()],
            &out,
            ConflictPolicy::Overwrite,
        )
        .unwrap();
        assert_eq!(report.copied_files, 1);
        assert_eq!(
            fs::read_to_string(out.join("notes.txt")).unwrap(),
            "zstd single file payload"
        );

        // 單檔 .zst 拒絕多檔或資料夾打包。
        let dir_err = create_archive(&root.join("bad.zst"), std::slice::from_ref(&out), &opts);
        assert!(dir_err.is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn external_rar_pack_passes_encryption_flag_and_creates_file() {
        use std::os::unix::fs::PermissionsExt;

        let root = temp_dir("fake_rar");
        let args_log = root.join("args.log");
        let fake_rar = root.join("fake_rar.sh");
        // 模擬外部 rar：記錄參數並在目標位置寫入 RAR5 檔頭。
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{}\"\nwhile [ \"$1\" != \"--\" ] && [ $# -gt 0 ]; do shift; done\nshift\nout=\"$1\"\nprintf 'Rar!\\032\\007\\001\\000' > \"$out\"\n",
            args_log.display()
        );
        fs::write(&fake_rar, script).unwrap();
        fs::set_permissions(&fake_rar, fs::Permissions::from_mode(0o755)).unwrap();

        let src = root.join("secret.txt");
        fs::write(&src, "top secret").unwrap();
        let rar_out = root.join("secret.rar");
        let opts = PackOptions {
            format: PackFormat::Rar,
            compress: true,
            password: "my-secret-pw".to_string(),
            rar_path: fake_rar.to_string_lossy().into_owned(),
        };
        create_archive(&rar_out, std::slice::from_ref(&src), &opts).unwrap();
        assert_eq!(detect_archive_format(&rar_out), Some(ArchiveFormat::Rar));
        let recorded = fs::read_to_string(&args_log).unwrap();
        assert!(recorded.lines().any(|l| l == "-hpmy-secret-pw"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn archive_tag_names_the_real_format() {
        for (name, tag) in [
            ("a.zip", "zip"),
            ("A.RAR", "rar"),
            ("a.7z", "7z"),
            ("a.tar.zst", "tar.zst"),
            ("a.tzst", "tar.zst"),
            ("a.txt.zst", "zst"),
            ("a.tar", "tar"),
            ("A.TGZ", "tar.gz"),
            ("a.tar.xz", "tar.xz"),
            ("a.tbz2", "tar.bz2"),
            ("a.log.gz", "gz"),
            ("a.jar", "jar"),
            ("noext", "archive"),
        ] {
            assert_eq!(archive_tag(Path::new(name)), tag, "{name}");
        }
    }
}
