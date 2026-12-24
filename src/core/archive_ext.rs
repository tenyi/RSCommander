//! 延伸封存格式後端：純 Rust 的 7z（`sevenz-rust2`）、`tar.zst` / `.zst`（`zstd` + `tar`），
//! 以及遵循 Total Commander 策略的 RAR（壓縮／加密使用外部 `rar` 程式，瀏覽與解壓於系統無
//! 外部 `unrar`/`rar` 時退回 open source 程式如 `unar`、`7z`/`7zz`、`bsdtar`）。

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sevenz_rust2::encoder_options::AesEncoderOptions;
use sevenz_rust2::{
    Archive as SevenZArchive, ArchiveEntry as SevenZEntry, ArchiveWriter as SevenZWriter,
    BlockDecoder, EncoderConfiguration, EncoderMethod, NtTime, Password,
};

use super::archive::{
    ArchiveEntryData, COPY_BUFFER_BYTES, MAX_PASSWORD_PROBE_BYTES, PackItem, PasswordStatus,
    RawArchiveEntry, archive_password, commit_extract_temp, create_extract_temp, emit,
    ensure_no_symlink_ancestor, forget_archive_password, is_macos_metadata_entry, normalize_nfc,
    normalized_archive_name, remember_archive_password, safe_relative_path, selection_matches,
    wrong_password_error,
};
use super::ops::{ConflictPolicy, JobProgress, OpError, OpReport, ProgressFn};
use super::platform::local_datetime_to_system_time;

/// 使用者可於設定中覆寫的外部封存工具路徑（空白代表自動從系統偵測）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExternalArchiveTools {
    /// 外部 `rar` 執行檔路徑（用於 RAR 壓縮與加密，亦可用於解壓）。
    pub rar_path: String,
    /// 外部 `unrar` 執行檔路徑（用於 RAR 瀏覽與解壓）。
    pub unrar_path: String,
}

/// 偵測到的 RAR 瀏覽／解壓後端種類。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RarExtractorKind {
    /// 官方外部 `unrar`。
    Unrar,
    /// 官方外部 `rar`。
    Rar,
    /// 開源 `unar`（搭配 `lsar` 列清單）。
    Unar,
    /// 開源 `7z` / `7zz`。
    SevenZip,
    /// 開源 `bsdtar`（libarchive）。
    Bsdtar,
}

impl RarExtractorKind {
    /// 工具顯示名稱（ASCII）。
    pub fn label(self) -> &'static str {
        match self {
            Self::Unrar => "unrar",
            Self::Rar => "rar",
            Self::Unar => "unar (open source)",
            Self::SevenZip => "7z (open source)",
            Self::Bsdtar => "bsdtar (open source)",
        }
    }
}

/// 全域目前的外部封存工具路徑設定（由 `App` 套用設定時更新）。
static EXTERNAL_TOOLS: RwLock<ExternalArchiveTools> = RwLock::new(ExternalArchiveTools {
    rar_path: String::new(),
    unrar_path: String::new(),
});

/// 更新全域外部封存工具路徑設定。
pub fn set_external_archive_tools(tools: ExternalArchiveTools) {
    if let Ok(mut guard) = EXTERNAL_TOOLS.write() {
        *guard = tools;
    }
}

/// 取得目前的全域外部封存工具路徑設定。
pub fn external_archive_tools() -> ExternalArchiveTools {
    EXTERNAL_TOOLS.read().map(|g| g.clone()).unwrap_or_default()
}

// =========================================================================
// 共用串流工具（EINTR 重試、上限截斷、取消與 zip-bomb 防護）
// =========================================================================

/// 帶 `ErrorKind::Interrupted` 重試的單次讀取。
fn read_retry(reader: &mut dyn Read, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        match reader.read(buf) {
            Ok(n) => return Ok(n),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
}

/// 從串流讀取最多 `max_bytes`（多讀 1 byte 以偵測是否截斷）。
pub(super) fn read_limited(
    reader: &mut dyn Read,
    declared_size: u64,
    max_bytes: Option<u64>,
) -> io::Result<ArchiveEntryData> {
    let limit = max_bytes.unwrap_or(u64::MAX - 1);
    let mut bytes = Vec::new();
    let mut remaining = limit.saturating_add(1);
    let mut buffer = vec![0u8; COPY_BUFFER_BYTES];
    while remaining > 0 {
        let want = remaining.min(buffer.len() as u64) as usize;
        let read = read_retry(reader, &mut buffer[..want])?;
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&buffer[..read]);
        remaining -= read as u64;
    }
    let truncated = bytes.len() as u64 > limit;
    if truncated {
        bytes.truncate(limit as usize);
    }
    let size = if declared_size > 0 {
        declared_size
    } else {
        bytes.len() as u64
    };
    Ok(ArchiveEntryData {
        bytes,
        size,
        truncated,
    })
}

/// 將封存項目串流寫入目標檔案，支援取消、`EINTR` 重試與可選宣告大小上限檢查。
/// 先寫入暫存檔，成功後才取代既有目標；失敗或取消時保留原檔。
#[allow(clippy::too_many_arguments)]
fn stream_extract_file(
    reader: &mut dyn Read,
    dest: &Path,
    declared_size: Option<u64>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(&JobProgress),
    state: &mut JobProgress,
    report: &OpReport,
    display_name: &str,
) -> Result<u64, OpError> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(OpError::Io)?;
    }
    let (mut out, temp) = create_extract_temp(dest).map_err(OpError::Io)?;
    let mut buffer = vec![0u8; COPY_BUFFER_BYTES];
    let mut written = 0u64;
    let result = loop {
        if cancel.load(Ordering::Relaxed) {
            break Err(OpError::Cancelled(report.clone()));
        }
        let read = match read_retry(reader, &mut buffer) {
            Ok(n) => n,
            Err(err) => break Err(OpError::Io(err)),
        };
        if read == 0 {
            break Ok(written);
        }
        written = written.saturating_add(read as u64);
        if let Some(max_size) = declared_size
            && written > max_size
        {
            break Err(OpError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                tr!("Archive entry is larger than declared: {}", display_name),
            )));
        }
        if let Err(err) = out.write_all(&buffer[..read]) {
            break Err(OpError::Io(err));
        }
        state.bytes_done = state.bytes_done.saturating_add(read as u64);
        emit(progress, state, display_name);
    };
    drop(out);
    let result = result.and_then(|written| {
        commit_extract_temp(&temp, dest)
            .map(|()| written)
            .map_err(OpError::Io)
    });
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// 支援取消檢查與即時進度回報的檔案讀取包裝器（用於 7z / tar 寫入）。
struct ProgressReader<'a> {
    inner: File,
    cancel: &'a AtomicBool,
    progress: &'a mut dyn FnMut(&JobProgress),
    state: &'a mut JobProgress,
    display: String,
    cancelled: &'a mut bool,
}

impl Read for ProgressReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            *self.cancelled = true;
            // 不可用 `Interrupted`：`io::copy` 會視為暫時中斷而無限重試。
            return Err(io::Error::other("cancelled"));
        }
        let n = read_retry(&mut self.inner, buf)?;
        if n > 0 {
            self.state.bytes_done = self.state.bytes_done.saturating_add(n as u64);
            emit(self.progress, self.state, &self.display);
        }
        Ok(n)
    }
}

// =========================================================================
// 7z（純 Rust `sevenz-rust2`）
// =========================================================================

fn sevenz_err(err: sevenz_rust2::Error) -> io::Error {
    match err {
        sevenz_rust2::Error::PasswordRequired => io::Error::new(
            io::ErrorKind::PermissionDenied,
            tr!("The entry is encrypted. View (F3) or extract it to enter the password."),
        ),
        sevenz_rust2::Error::MaybeBadPassword(_) => wrong_password_error(),
        err => io::Error::new(io::ErrorKind::InvalidData, err.to_string()),
    }
}

/// 錯誤是否與密碼無關（格式不支援或超出記憶體上限）。
fn sevenz_unsupported(err: &sevenz_rust2::Error) -> bool {
    use sevenz_rust2::Error;
    matches!(
        err,
        Error::UnsupportedCompressionMethod(_)
            | Error::Unsupported(_)
            | Error::ExternalUnsupported
            | Error::MaxMemLimited { .. }
    )
}

/// 已開啟的 7z；`password` 為本次執行期間記住的密碼，沒有則為空密碼。
struct OpenSevenZ {
    archive: SevenZArchive,
    source: File,
    password: Password,
}

impl OpenSevenZ {
    fn open(path: &Path, password: Option<&str>) -> Result<Self, sevenz_rust2::Error> {
        let password = password.map_or_else(Password::empty, Password::from);
        let mut source = File::open(path)?;
        let archive = SevenZArchive::read(&mut source, &password)?;
        Ok(Self {
            archive,
            source,
            password,
        })
    }

    /// 依序解碼含有 `wanted` 項目的區塊；`each` 回傳 `false` 即停止。
    /// 不需要的區塊完全不解碼，因此明文項目不受其他加密區塊影響。
    fn for_each_entry(
        &mut self,
        wanted: impl Fn(&SevenZEntry) -> bool,
        mut each: impl FnMut(&SevenZEntry, &mut dyn Read) -> Result<bool, sevenz_rust2::Error>,
    ) -> Result<(), sevenz_rust2::Error> {
        let files = &self.archive.files;
        let block_of = &self.archive.stream_map.file_block_index;
        let mut blocks = vec![false; self.archive.blocks.len()];
        for (file, block) in files.iter().zip(block_of) {
            if let Some(block) = *block
                && wanted(file)
            {
                blocks[block] = true;
            }
        }
        for (block, _) in blocks.iter().enumerate().filter(|(_, needed)| **needed) {
            if !self.block(block).for_each_entries(&mut each)? {
                return Ok(());
            }
        }
        // 空檔與資料夾不屬於任何區塊。
        for (file, block) in self
            .archive
            .files
            .iter()
            .zip(&self.archive.stream_map.file_block_index)
        {
            if block.is_none() && !each(file, &mut io::empty())? {
                return Ok(());
            }
        }
        Ok(())
    }

    fn block(&mut self, index: usize) -> BlockDecoder<'_, File> {
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(256) as u32);
        BlockDecoder::new(
            threads,
            index,
            &self.archive,
            &self.password,
            &mut self.source,
        )
    }
}

/// 正規化後的項目名稱與是否為資料夾。
fn sevenz_name(entry: &SevenZEntry) -> (String, bool) {
    let raw_name = normalize_nfc(entry.name());
    let is_dir = entry.is_directory() || raw_name.ends_with('/') || raw_name.ends_with('\\');
    (normalized_archive_name(&raw_name), is_dir)
}

/// 檢查選取的 7z 項目能否解密，`selections` 為空則只檢查檔名清單。規則同 `check_archive_password`。
///
/// 7z 沒有密碼驗證欄位，只能解碼內容核對 CRC；挑選起始項目最小的加密區塊以減少解碼量。
/// 超過 `MAX_PASSWORD_PROBE_BYTES` 且未壓縮的項目無法在此確認，留待解壓時由 CRC 擋下。
pub(super) fn check_7z_password(
    path: &Path,
    selections: &[String],
    candidate: Option<&str>,
) -> io::Result<PasswordStatus> {
    let password = candidate
        .map(str::to_string)
        .or_else(|| archive_password(path));
    let (mut opened, list_encrypted) = match OpenSevenZ::open(path, None) {
        Ok(opened) => (opened, false),
        Err(sevenz_rust2::Error::PasswordRequired) => {
            let Some(password) = password.as_deref() else {
                return Ok(PasswordStatus::Required);
            };
            match OpenSevenZ::open(path, Some(password)) {
                Ok(opened) => (opened, true),
                Err(err) if sevenz_unsupported(&err) => return Err(sevenz_err(err)),
                Err(_) => return Ok(PasswordStatus::Wrong),
            }
        }
        Err(err) => return Err(sevenz_err(err)),
    };

    let archive = &opened.archive;
    let block_of = &archive.stream_map.file_block_index;
    let probe = archive
        .files
        .iter()
        .enumerate()
        .filter(|(idx, entry)| {
            let (inner, is_dir) = sevenz_name(entry);
            entry.has_stream()
                && archive.is_file_encrypted(*idx)
                && !is_macos_metadata_entry(&inner)
                && selection_matches(selections, &inner, is_dir)
        })
        .filter_map(|(idx, _)| {
            let block = block_of[idx]?;
            let first = block_of.iter().position(|b| *b == Some(block))?;
            Some((archive.files[first].size(), block))
        })
        .min();
    if let Some((_, block)) = probe {
        let Some(password) = password.as_deref() else {
            return Ok(PasswordStatus::Required);
        };
        opened.password = Password::from(password);
        let result = opened.block(block).for_each_entries(&mut |entry, stream| {
            if !entry.has_stream() {
                return Ok(true);
            }
            // 多讀 1 byte 才會讀到結尾並觸發 CRC 核對。
            io::copy(
                &mut stream.take(MAX_PASSWORD_PROBE_BYTES + 1),
                &mut io::sink(),
            )?;
            Ok(false)
        });
        match result {
            Ok(_) => {}
            Err(err) if sevenz_unsupported(&err) => return Err(sevenz_err(err)),
            Err(_) => return Ok(PasswordStatus::Wrong),
        }
    }
    if (list_encrypted || probe.is_some())
        && let Some(candidate) = candidate
    {
        remember_archive_password(path, candidate);
    }
    Ok(PasswordStatus::Ready)
}

/// 使用密碼解碼時的 CRC 錯誤代表密碼可能錯誤：忘記該密碼，下次重新詢問。
fn sevenz_data_err(path: &Path, password: Option<&str>, err: io::Error) -> io::Error {
    let bad_data = err.kind() == io::ErrorKind::PermissionDenied
        || err
            .get_ref()
            .is_some_and(|inner| inner.is::<sevenz_rust2::Error>());
    if password.is_some() && bad_data {
        forget_archive_password(path);
        return wrong_password_error();
    }
    err
}

fn sevenz_modified(entry: &SevenZEntry) -> Option<SystemTime> {
    if entry.has_last_modified_date {
        Some(SystemTime::from(entry.last_modified_date()))
    } else {
        None
    }
}

/// 列出 7z 封存檔內的所有有效項目。
pub(super) fn list_7z_entries(path: &Path) -> io::Result<Vec<RawArchiveEntry>> {
    let opened =
        OpenSevenZ::open(path, archive_password(path).as_deref()).map_err(|err| match err {
            sevenz_rust2::Error::PasswordRequired => io::Error::new(
                io::ErrorKind::PermissionDenied,
                tr!("The file list is encrypted. Open the archive to enter the password."),
            ),
            err => sevenz_err(err),
        })?;
    let mut out = Vec::new();
    for entry in &opened.archive.files {
        if entry.is_anti_item() {
            continue;
        }
        let (inner, is_dir) = sevenz_name(entry);
        if inner.is_empty() || is_macos_metadata_entry(&inner) {
            continue;
        }
        out.push(RawArchiveEntry {
            inner,
            is_dir,
            size: if is_dir { 0 } else { entry.size() },
            modified: sevenz_modified(entry),
        });
    }
    Ok(out)
}

/// 讀取 7z 封存檔內的單一項目位元組（最多 `max_bytes`）。
pub(super) fn read_7z_entry(
    path: &Path,
    name: &str,
    max_bytes: Option<u64>,
) -> io::Result<ArchiveEntryData> {
    let target = normalize_nfc(&normalized_archive_name(name));
    let password = archive_password(path);
    let mut opened = OpenSevenZ::open(path, password.as_deref()).map_err(sevenz_err)?;
    let mut found: Option<io::Result<ArchiveEntryData>> = None;
    let is_target = |entry: &SevenZEntry| {
        !entry.is_anti_item() && !entry.is_directory() && sevenz_name(entry).0 == target
    };
    let iter_res = opened.for_each_entry(is_target, |entry, stream| {
        if !is_target(entry) {
            return Ok(true);
        }
        found = Some(read_limited(stream, entry.size(), max_bytes));
        Ok(false)
    });
    if let Some(res) = found {
        return res.map_err(|err| sevenz_data_err(path, password.as_deref(), err));
    }
    iter_res.map_err(|err| sevenz_data_err(path, password.as_deref(), sevenz_err(err)))?;
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        tr!("Entry not found in archive: {}", name),
    ))
}

/// 解壓 7z 封存檔內被選取的項目至 `dest_dir`（含 zip-slip / symlink / 取消防護）。
pub(super) fn extract_7z_controlled(
    archive_path: &Path,
    selections: &[String],
    dest_dir: &Path,
    policy: ConflictPolicy,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<OpReport, OpError> {
    let raw_entries = list_7z_entries(archive_path).map_err(OpError::Io)?;
    let mut selected_names: HashSet<String> = HashSet::new();
    let mut total_entries = 0u64;
    let mut total_bytes = 0u64;
    for item in &raw_entries {
        if selection_matches(selections, &item.inner, item.is_dir)
            && selected_names.insert(item.inner.clone())
        {
            total_entries += 1;
            total_bytes = total_bytes.saturating_add(item.size);
        }
    }

    let mut state = JobProgress {
        phase: tr!("Extracting").to_string(),
        current: String::new(),
        items_done: 0,
        items_total: total_entries,
        bytes_done: 0,
        bytes_total: total_bytes,
    };
    emit(progress, &state, tr!("Preparing..."));

    let mut report = OpReport::default();
    let mut op_error: Option<OpError> = None;
    let password = archive_password(archive_path);
    let mut opened = OpenSevenZ::open(archive_path, password.as_deref())
        .map_err(|e| OpError::Io(sevenz_err(e)))?;
    let wanted = |entry: &SevenZEntry| {
        let (inner, is_dir) = sevenz_name(entry);
        !entry.is_anti_item() && selection_matches(selections, &inner, is_dir)
    };

    let iter_res = opened.for_each_entry(wanted, |entry, stream| {
        if cancel.load(Ordering::Relaxed) {
            op_error = Some(OpError::Cancelled(report.clone()));
            return Ok(false);
        }
        if entry.is_anti_item() {
            return Ok(true);
        }
        let (inner, is_dir) = sevenz_name(entry);
        if inner.is_empty() || is_macos_metadata_entry(&inner) || !selected_names.remove(&inner) {
            return Ok(true);
        }
        let Some(rel) = safe_relative_path(&inner) else {
            return Ok(true);
        };
        let dest = dest_dir.join(&rel);
        let display_name = rel.to_string_lossy().into_owned();
        if let Err(err) = ensure_no_symlink_ancestor(dest_dir, &rel) {
            op_error = Some(OpError::Io(err));
            return Ok(false);
        }

        if is_dir {
            if let Ok(meta) = fs::symlink_metadata(&dest)
                && !meta.is_dir()
            {
                if policy.should_overwrite(&dest) {
                    if let Err(err) = super::ops::remove_path(&dest) {
                        op_error = Some(OpError::Io(err));
                        return Ok(false);
                    }
                } else {
                    report.skipped += 1;
                    state.items_done += 1;
                    emit(progress, &state, &display_name);
                    return Ok(true);
                }
            }
            if let Err(err) = fs::create_dir_all(&dest) {
                op_error = Some(OpError::Io(err));
                return Ok(false);
            }
            state.items_done += 1;
            emit(progress, &state, &display_name);
            return Ok(!selected_names.is_empty());
        }

        if fs::symlink_metadata(&dest).is_ok() && !policy.should_overwrite(&dest) {
            report.skipped += 1;
            state.items_done += 1;
            state.bytes_done = state.bytes_done.saturating_add(entry.size());
            emit(progress, &state, &display_name);
            return Ok(true);
        }

        match stream_extract_file(
            stream,
            &dest,
            Some(entry.size()),
            cancel,
            progress,
            &mut state,
            &report,
            &display_name,
        ) {
            Ok(written) => {
                report.copied_files += 1;
                report.copied_bytes = report.copied_bytes.saturating_add(written);
                state.items_done += 1;
                emit(progress, &state, &display_name);
                Ok(!selected_names.is_empty())
            }
            Err(err) => {
                op_error = Some(err);
                Ok(false)
            }
        }
    });

    let data_err = |err| OpError::Io(sevenz_data_err(archive_path, password.as_deref(), err));
    match op_error {
        Some(OpError::Io(err)) => return Err(data_err(err)),
        Some(err) => return Err(err),
        None => {}
    }
    iter_res.map_err(|e| data_err(sevenz_err(e)))?;
    emit(progress, &state, "");
    Ok(report)
}

/// 金鑰衍生做 2^19 次 SHA-256，與 7-Zip 相同；套件預設的 2^8 次太容易被暴力破解。
const SEVENZ_KDF_CYCLES_POWER: u8 = 19;

/// 將 `items` 打包成 7z 封存檔（支援 LZMA2 / COPY 與可選 AES-256 密碼加密）。
#[allow(clippy::too_many_arguments)]
pub(super) fn write_7z_items(
    temp_path: &Path,
    items: &[PackItem],
    compress: bool,
    password: &str,
    cancel: &AtomicBool,
    progress: ProgressFn,
    state: &mut JobProgress,
    report: &mut OpReport,
) -> Result<(), OpError> {
    let mut writer = SevenZWriter::create(temp_path).map_err(|e| OpError::Io(sevenz_err(e)))?;
    let aes = (!password.is_empty()).then(|| AesEncoderOptions {
        num_cycles_power: SEVENZ_KDF_CYCLES_POWER,
        ..AesEncoderOptions::new(Password::from(password))
    });
    writer.set_encrypt_header(aes.is_some());
    // 每個檔案與檔頭各用新的隨機 IV，否則相同開頭會產生相同密文；
    // salt 共用，金鑰只需衍生一次。
    let methods = || {
        let mut methods = vec![EncoderConfiguration::new(if compress {
            EncoderMethod::LZMA2
        } else {
            EncoderMethod::COPY
        })];
        if let Some(aes) = &aes {
            let iv = AesEncoderOptions::new(Password::empty()).iv;
            methods.push(AesEncoderOptions { iv, ..aes.clone() }.into());
        }
        methods
    };

    for item in items {
        if cancel.load(Ordering::Relaxed) {
            return Err(OpError::Cancelled(report.clone()));
        }
        let entry_name = item.zip_name.trim_end_matches('/');
        if item.is_dir {
            let mut dir_entry = SevenZEntry::new_directory(entry_name);
            if let Ok(meta) = fs::metadata(&item.path)
                && let Ok(mtime) = meta.modified()
                && let Ok(nt) = NtTime::try_from(mtime)
            {
                dir_entry.has_last_modified_date = true;
                dir_entry.last_modified_date = nt;
            }
            writer
                .push_archive_entry::<&[u8]>(dir_entry, None)
                .map_err(|e| OpError::Io(sevenz_err(e)))?;
            state.items_done += 1;
            emit(progress, state, entry_name);
            continue;
        }
        if item.is_symlink {
            // 跳過符號連結以避免追蹤外部路徑；計數仍推進保持進度一致。
            state.items_done += 1;
            state.bytes_done = state.bytes_done.saturating_add(item.size);
            emit(progress, state, entry_name);
            continue;
        }
        let mut file_entry = SevenZEntry::new_file(entry_name);
        file_entry.size = item.size;
        if let Ok(meta) = fs::metadata(&item.path)
            && let Ok(mtime) = meta.modified()
            && let Ok(nt) = NtTime::try_from(mtime)
        {
            file_entry.has_last_modified_date = true;
            file_entry.last_modified_date = nt;
        }
        let src = File::open(&item.path).map_err(OpError::Io)?;
        let mut cancelled = false;
        let reader = ProgressReader {
            inner: src,
            cancel,
            progress,
            state,
            display: entry_name.to_string(),
            cancelled: &mut cancelled,
        };
        writer.set_content_methods(methods());
        let push_res = writer.push_archive_entry(file_entry, Some(reader));
        if cancelled {
            return Err(OpError::Cancelled(report.clone()));
        }
        push_res.map_err(|e| OpError::Io(sevenz_err(e)))?;
        report.copied_files += 1;
        report.copied_bytes = report.copied_bytes.saturating_add(item.size);
        state.items_done += 1;
        emit(progress, state, entry_name);
    }

    writer.set_content_methods(methods());
    writer.finish().map_err(OpError::Io)?;
    Ok(())
}

// =========================================================================
// tar.zst（純 Rust `zstd` + `tar`）
// =========================================================================

fn tar_entry_modified(header: &tar::Header) -> Option<SystemTime> {
    let secs = header.mtime().ok()?;
    Some(UNIX_EPOCH + Duration::from_secs(secs))
}

/// 列出 `.tar.zst` / `.tzst` 封存檔內的所有有效項目。
pub(super) fn list_tar_zst_entries(path: &Path) -> io::Result<Vec<RawArchiveEntry>> {
    let file = File::open(path)?;
    let decoder = zstd::stream::read::Decoder::new(file)?;
    let mut archive = tar::Archive::new(decoder);
    let mut out = Vec::new();
    for entry in archive.entries()? {
        let entry = entry?;
        let kind = entry.header().entry_type();
        let is_dir = kind.is_dir();
        if !is_dir && !kind.is_file() {
            // 略過 symlink、hardlink、FIFO 與裝置節點，避免安全風險。
            continue;
        }
        let raw_path = entry.path()?.to_string_lossy().into_owned();
        let raw_name = normalize_nfc(&raw_path);
        let inner = normalized_archive_name(&raw_name);
        if inner.is_empty() || is_macos_metadata_entry(&inner) {
            continue;
        }
        out.push(RawArchiveEntry {
            inner,
            is_dir,
            size: if is_dir { 0 } else { entry.size() },
            modified: tar_entry_modified(entry.header()),
        });
    }
    Ok(out)
}

/// 讀取 `.tar.zst` / `.tzst` 封存檔內的單一項目（最多 `max_bytes`）。
pub(super) fn read_tar_zst_entry(
    path: &Path,
    name: &str,
    max_bytes: Option<u64>,
) -> io::Result<ArchiveEntryData> {
    let target = normalize_nfc(&normalized_archive_name(name));
    let file = File::open(path)?;
    let decoder = zstd::stream::read::Decoder::new(file)?;
    let mut archive = tar::Archive::new(decoder);
    for entry in archive.entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let raw_path = entry.path()?.to_string_lossy().into_owned();
        let inner = normalized_archive_name(&normalize_nfc(&raw_path));
        if inner != target {
            continue;
        }
        let size = entry.size();
        return read_limited(&mut entry, size, max_bytes);
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        tr!("Entry not found in archive: {}", name),
    ))
}

/// 解壓 `.tar.zst` / `.tzst` 封存檔內被選取的項目至 `dest_dir`。
pub(super) fn extract_tar_zst_controlled(
    archive_path: &Path,
    selections: &[String],
    dest_dir: &Path,
    policy: ConflictPolicy,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<OpReport, OpError> {
    let raw_entries = list_tar_zst_entries(archive_path).map_err(OpError::Io)?;
    let mut selected_names: HashSet<String> = HashSet::new();
    let mut total_entries = 0u64;
    let mut total_bytes = 0u64;
    for item in &raw_entries {
        if selection_matches(selections, &item.inner, item.is_dir)
            && selected_names.insert(item.inner.clone())
        {
            total_entries += 1;
            total_bytes = total_bytes.saturating_add(item.size);
        }
    }

    let mut state = JobProgress {
        phase: tr!("Extracting").to_string(),
        current: String::new(),
        items_done: 0,
        items_total: total_entries,
        bytes_done: 0,
        bytes_total: total_bytes,
    };
    emit(progress, &state, tr!("Preparing..."));

    let mut report = OpReport::default();
    let file = File::open(archive_path).map_err(OpError::Io)?;
    let decoder = zstd::stream::read::Decoder::new(file).map_err(OpError::Io)?;
    let mut archive = tar::Archive::new(decoder);

    for entry in archive.entries().map_err(OpError::Io)? {
        if cancel.load(Ordering::Relaxed) {
            return Err(OpError::Cancelled(report));
        }
        let mut entry = entry.map_err(OpError::Io)?;
        let kind = entry.header().entry_type();
        let is_dir = kind.is_dir();
        if !is_dir && !kind.is_file() {
            continue;
        }
        let raw_path = entry
            .path()
            .map_err(OpError::Io)?
            .to_string_lossy()
            .into_owned();
        let inner = normalized_archive_name(&normalize_nfc(&raw_path));
        if inner.is_empty() || is_macos_metadata_entry(&inner) || !selected_names.remove(&inner) {
            continue;
        }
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

        let size = entry.size();
        if fs::symlink_metadata(&dest).is_ok() && !policy.should_overwrite(&dest) {
            report.skipped += 1;
            state.items_done += 1;
            state.bytes_done = state.bytes_done.saturating_add(size);
            emit(progress, &state, &display_name);
            continue;
        }

        #[cfg(unix)]
        let mode = entry.header().mode().ok();
        let written = stream_extract_file(
            &mut entry,
            &dest,
            Some(size),
            cancel,
            progress,
            &mut state,
            &report,
            &display_name,
        )?;
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&dest, fs::Permissions::from_mode(mode & 0o755));
        }
        report.copied_files += 1;
        report.copied_bytes = report.copied_bytes.saturating_add(written);
        state.items_done += 1;
        emit(progress, &state, &display_name);
        if selected_names.is_empty() {
            break;
        }
    }

    emit(progress, &state, "");
    Ok(report)
}

/// 將 `items` 打包成 `.tar.zst` 封存檔。
pub(super) fn write_tar_zst_items(
    temp_path: &Path,
    items: &[PackItem],
    compress: bool,
    cancel: &AtomicBool,
    progress: ProgressFn,
    state: &mut JobProgress,
    report: &mut OpReport,
) -> Result<(), OpError> {
    let out_file = File::create(temp_path).map_err(OpError::Io)?;
    // compress=true 使用標準壓縮等級 3；false 使用快速負等級 -1（接近不壓縮且仍符合 zstd 規格）。
    let level = if compress { 3 } else { -1 };
    let encoder = zstd::stream::write::Encoder::new(out_file, level).map_err(OpError::Io)?;
    let mut builder = tar::Builder::new(encoder);

    for item in items {
        if cancel.load(Ordering::Relaxed) {
            return Err(OpError::Cancelled(report.clone()));
        }
        let display = item.zip_name.trim_end_matches('/').to_string();
        if item.is_dir {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Directory);
            header.set_size(0);
            header.set_mode(0o755);
            if let Ok(meta) = fs::metadata(&item.path)
                && let Ok(mtime) = meta.modified()
                && let Ok(dur) = mtime.duration_since(UNIX_EPOCH)
            {
                header.set_mtime(dur.as_secs());
            }
            header.set_cksum();
            builder
                .append_data(&mut header, item.zip_name.as_str(), io::empty())
                .map_err(OpError::Io)?;
            state.items_done += 1;
            emit(progress, state, &display);
            continue;
        }
        if item.is_symlink {
            let target = fs::read_link(&item.path).map_err(OpError::Io)?;
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            header.set_mode(0o777);
            builder
                .append_link(&mut header, item.zip_name.as_str(), &target)
                .map_err(OpError::Io)?;
            report.copied_files += 1;
            state.items_done += 1;
            state.bytes_done = state.bytes_done.saturating_add(item.size);
            emit(progress, state, &display);
            continue;
        }

        let meta = fs::metadata(&item.path).map_err(OpError::Io)?;
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(item.size);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            header.set_mode(meta.permissions().mode() & 0o777);
        }
        #[cfg(not(unix))]
        {
            header.set_mode(0o644);
        }
        if let Ok(mtime) = meta.modified()
            && let Ok(dur) = mtime.duration_since(UNIX_EPOCH)
        {
            header.set_mtime(dur.as_secs());
        }
        header.set_cksum();

        let src = File::open(&item.path).map_err(OpError::Io)?;
        let mut cancelled = false;
        let bytes_before = state.bytes_done;
        // 多讀 1 byte 即可得知檔案變大，也避免持續增長的檔案讀不完。
        let reader = ProgressReader {
            inner: src,
            cancel,
            progress,
            state,
            display: display.clone(),
            cancelled: &mut cancelled,
        }
        .take(item.size.saturating_add(1));
        let append_res = builder.append_data(&mut header, item.zip_name.as_str(), reader);
        if cancelled {
            return Err(OpError::Cancelled(report.clone()));
        }
        append_res.map_err(OpError::Io)?;
        // 標頭已寫入掃描時的大小，內容長度不符會讓後面的項目全部錯位。
        if state.bytes_done - bytes_before != item.size {
            return Err(OpError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                tr!("File changed while packing: {}", display),
            )));
        }
        report.copied_files += 1;
        report.copied_bytes = report.copied_bytes.saturating_add(item.size);
        state.items_done += 1;
        emit(progress, state, &display);
    }

    let encoder = builder.into_inner().map_err(OpError::Io)?;
    encoder.finish().map_err(OpError::Io)?;
    Ok(())
}

// =========================================================================
// 單檔 `.zst`（純 Rust `zstd`）
// =========================================================================

/// 推導單檔 `.zst` 內部的虛擬檔名（移除尾端 `.zst` 副檔名）。
pub(super) fn zst_inner_name(path: &Path) -> String {
    let fname = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let lower = fname.to_ascii_lowercase();
    let stripped = if lower.ends_with(".zst") {
        &fname[..fname.len() - 4]
    } else {
        fname.as_str()
    };
    let clean = normalized_archive_name(&normalize_nfc(stripped));
    if clean.is_empty() {
        "content".to_string()
    } else {
        clean
    }
}

/// 列出單檔 `.zst` 內的虛擬項目（固定 1 筆）。
pub(super) fn list_zst_entries(path: &Path) -> io::Result<Vec<RawArchiveEntry>> {
    // 先嘗試開啟並驗證為合法的 zstd 串流。
    let file = File::open(path)?;
    let _decoder = zstd::stream::read::Decoder::new(file)?;
    let meta = fs::metadata(path)?;
    let modified = meta.modified().ok();
    Ok(vec![RawArchiveEntry {
        inner: zst_inner_name(path),
        is_dir: false,
        size: meta.len(),
        modified,
    }])
}

/// 讀取單檔 `.zst` 解壓後的位元組（最多 `max_bytes`）。
pub(super) fn read_zst_entry(
    path: &Path,
    name: &str,
    max_bytes: Option<u64>,
) -> io::Result<ArchiveEntryData> {
    let expected = zst_inner_name(path);
    let target = normalize_nfc(&normalized_archive_name(name));
    if !target.is_empty() && target != expected {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            tr!("Entry not found in archive: {}", name),
        ));
    }
    let file = File::open(path)?;
    let mut decoder = zstd::stream::read::Decoder::new(file)?;
    read_limited(&mut decoder, 0, max_bytes)
}

/// 解壓單檔 `.zst` 至 `dest_dir`。
pub(super) fn extract_zst_controlled(
    archive_path: &Path,
    selections: &[String],
    dest_dir: &Path,
    policy: ConflictPolicy,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<OpReport, OpError> {
    let inner = zst_inner_name(archive_path);
    if !selection_matches(selections, &inner, false) {
        return Ok(OpReport::default());
    }
    let Some(rel) = safe_relative_path(&inner) else {
        return Err(OpError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr!("Invalid entry name in zstd archive."),
        )));
    };
    let dest = dest_dir.join(&rel);
    let display_name = rel.to_string_lossy().into_owned();
    ensure_no_symlink_ancestor(dest_dir, &rel).map_err(OpError::Io)?;

    let compressed_size = fs::metadata(archive_path).map(|m| m.len()).unwrap_or(0);
    let mut state = JobProgress {
        phase: tr!("Extracting").to_string(),
        current: display_name.clone(),
        items_done: 0,
        items_total: 1,
        bytes_done: 0,
        bytes_total: compressed_size,
    };
    emit(progress, &state, &display_name);

    let mut report = OpReport::default();
    if fs::symlink_metadata(&dest).is_ok() && !policy.should_overwrite(&dest) {
        report.skipped += 1;
        state.items_done = 1;
        emit(progress, &state, &display_name);
        return Ok(report);
    }

    let file = File::open(archive_path).map_err(OpError::Io)?;
    let mut decoder = zstd::stream::read::Decoder::new(file).map_err(OpError::Io)?;
    let written = stream_extract_file(
        &mut decoder,
        &dest,
        None,
        cancel,
        progress,
        &mut state,
        &report,
        &display_name,
    )?;
    report.copied_files = 1;
    report.copied_bytes = written;
    state.items_done = 1;
    emit(progress, &state, "");
    Ok(report)
}

/// 壓縮單一一般檔案為 `.zst`。
pub(super) fn write_zst_single(
    temp_path: &Path,
    sources: &[PathBuf],
    compress: bool,
    cancel: &AtomicBool,
    progress: ProgressFn,
    state: &mut JobProgress,
    report: &mut OpReport,
) -> Result<(), OpError> {
    if sources.len() != 1 || sources[0].is_dir() {
        return Err(OpError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr!(
                "Single-file .zst only supports one regular file. Use .tar.zst for folders or multiple items."
            ),
        )));
    }
    let src_path = &sources[0];
    let display = src_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut src = File::open(src_path).map_err(OpError::Io)?;
    let out_file = File::create(temp_path).map_err(OpError::Io)?;
    let level = if compress { 3 } else { -1 };
    let mut encoder = zstd::stream::write::Encoder::new(out_file, level).map_err(OpError::Io)?;
    let mut buffer = vec![0u8; COPY_BUFFER_BYTES];
    let mut total_written = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(OpError::Cancelled(report.clone()));
        }
        let read = read_retry(&mut src, &mut buffer).map_err(OpError::Io)?;
        if read == 0 {
            break;
        }
        encoder.write_all(&buffer[..read]).map_err(OpError::Io)?;
        total_written = total_written.saturating_add(read as u64);
        state.bytes_done = state.bytes_done.saturating_add(read as u64);
        emit(progress, state, &display);
    }
    encoder.finish().map_err(OpError::Io)?;
    report.copied_files = 1;
    report.copied_bytes = total_written;
    state.items_done = 1;
    emit(progress, state, &display);
    Ok(())
}

// =========================================================================
// RAR 外部工具偵測、列表解析、讀取、解壓與壓縮
// =========================================================================

/// 檢查指定命令或路徑是否指向實際存在的可執行檔案。
fn resolve_executable(spec: &str) -> Option<PathBuf> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = PathBuf::from(trimmed);
    if path.components().count() > 1 || path.is_absolute() {
        return path.is_file().then_some(path);
    }
    // 搜尋系統 PATH。
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join(trimmed);
            if candidate.is_file() {
                return Some(candidate);
            }
            #[cfg(windows)]
            {
                let exe = dir.join(format!("{trimmed}.exe"));
                if exe.is_file() {
                    return Some(exe);
                }
            }
        }
    }
    // 常見本機安裝路徑備援（GUI 啟動時 PATH 常不含 Homebrew / Program Files）。
    #[cfg(unix)]
    let extra_dirs: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"];
    #[cfg(windows)]
    let extra_dirs: &[&str] = &[
        r"C:\Program Files\WinRAR",
        r"C:\Program Files (x86)\WinRAR",
        r"C:\Program Files\7-Zip",
    ];
    for dir in extra_dirs {
        let candidate = Path::new(dir).join(trimmed);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let exe = Path::new(dir).join(format!("{trimmed}.exe"));
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}

/// 偵測用於 RAR 壓縮與加密的外部 `rar` 程式（嚴格只使用外部官方 `rar`）。
pub fn detect_rar_packer(tools: &ExternalArchiveTools) -> Option<PathBuf> {
    if !tools.rar_path.trim().is_empty() {
        return resolve_executable(&tools.rar_path);
    }
    resolve_executable("rar")
}

/// 偵測用於 RAR 瀏覽與解壓的程式：優先外部 `unrar`/`rar`，系統無外部程式時退回 open source 工具。
pub fn detect_rar_extractor(tools: &ExternalArchiveTools) -> Option<(RarExtractorKind, PathBuf)> {
    if !tools.unrar_path.trim().is_empty()
        && let Some(p) = resolve_executable(&tools.unrar_path)
    {
        return Some((RarExtractorKind::Unrar, p));
    }
    if !tools.rar_path.trim().is_empty()
        && let Some(p) = resolve_executable(&tools.rar_path)
    {
        return Some((RarExtractorKind::Rar, p));
    }
    if let Some(p) = resolve_executable("unrar") {
        return Some((RarExtractorKind::Unrar, p));
    }
    if let Some(p) = resolve_executable("rar") {
        return Some((RarExtractorKind::Rar, p));
    }
    // 系統無外部 rar / unrar 時，依序退回開源解壓程式。
    if let Some(p) = resolve_executable("unar") {
        return Some((RarExtractorKind::Unar, p));
    }
    if let Some(p) = resolve_executable("7zz").or_else(|| resolve_executable("7z")) {
        return Some((RarExtractorKind::SevenZip, p));
    }
    if let Some(p) = resolve_executable("bsdtar") {
        return Some((RarExtractorKind::Bsdtar, p));
    }
    None
}

/// 產生給設定介面顯示的外部 RAR 工具偵測摘要（純 ASCII 原文）。
pub fn rar_tool_status_summary(tools: &ExternalArchiveTools) -> String {
    let packer = match detect_rar_packer(tools) {
        Some(p) => p.display().to_string(),
        None => tr!("not found (pack/encrypt unavailable)").to_string(),
    };
    let extractor = match detect_rar_extractor(tools) {
        Some((kind, p)) => format!("{} ({})", kind.label(), p.display()),
        None => tr!("not found").to_string(),
    };
    tr!("Pack: {} | Extract: {}", packer, extractor)
}

/// 避免相對檔名以 `-` 開頭被外部程式誤認為參數旗標。
fn safe_cli_arg(path: &Path) -> String {
    let s = path.to_string_lossy();
    if s.starts_with('-') {
        format!("./{s}")
    } else {
        s.into_owned()
    }
}

/// 驗證密碼字串不含會破壞命令列引數的控制字元。
fn validate_password(password: &str) -> io::Result<()> {
    if password.contains('\0') || password.contains('\n') || password.contains('\r') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr!("Password cannot contain line breaks or NUL characters."),
        ));
    }
    Ok(())
}

/// 解析 `YYYY-MM-DD HH:MM:SS` 格式的本地時間字串。
fn parse_iso_datetime(text: &str) -> Option<SystemTime> {
    let trimmed = text.trim();
    if trimmed.len() < 16 {
        return None;
    }
    let (date_part, time_part) = trimmed.split_once(' ')?;
    let mut d = date_part.split('-');
    let year: u16 = d.next()?.parse().ok()?;
    let month: u16 = d.next()?.parse().ok()?;
    let day: u16 = d.next()?.parse().ok()?;
    let mut t = time_part.split(':');
    let hour: u16 = t.next()?.parse().ok()?;
    let minute: u16 = t.next()?.parse().ok()?;
    let sec_str = t.next().unwrap_or("0");
    let second: u16 = sec_str.split('.').next().unwrap_or("0").parse().ok()?;
    local_datetime_to_system_time(year, month, day, hour, minute, second)
}

/// 解析 `unrar l` / `rar l` 的表格輸出。
/// 標題文字會隨 unrar 的語言改變，因此只依每行的格式判讀：
/// `[*]屬性 大小 YYYY-MM-DD HH:MM  名稱`（`*` 代表加密），其他行一律略過。
fn parse_rar_list_output(stdout: &str) -> Vec<RawArchiveEntry> {
    stdout.lines().filter_map(parse_rar_list_line).collect()
}

fn parse_rar_list_line(line: &str) -> Option<RawArchiveEntry> {
    let mut rest = line.strip_prefix('*').unwrap_or(line);
    let mut fields = [""; 4];
    for field in &mut fields {
        (*field, rest) = rest.trim_start().split_once(' ')?;
    }
    let [attrs, size, date, time] = fields;
    if date.split('-').count() != 3 || time.split(':').count() != 2 {
        return None;
    }
    // 時間與名稱之間固定兩個空格，其餘空格屬於名稱。
    let name = rest.strip_prefix(' ')?;
    let inner = normalized_archive_name(&normalize_nfc(name));
    if inner.is_empty() || is_macos_metadata_entry(&inner) {
        return None;
    }
    // Windows 屬性如 `...D...`，Unix 屬性如 `drwxr-xr-x`。
    let is_dir = attrs.contains('D') || attrs.starts_with('d');
    Some(RawArchiveEntry {
        inner,
        is_dir,
        size: if is_dir { 0 } else { size.parse().unwrap_or(0) },
        modified: parse_iso_datetime(&format!("{date} {time}")),
    })
}

/// 解析 `7z l -slt` / `7zz l -slt` 的鍵值列表輸出。
pub(super) fn parse_7z_slt_output(stdout: &str) -> Vec<RawArchiveEntry> {
    let mut entries = Vec::new();
    let mut in_body = false;
    let mut cur_name: Option<String> = None;
    let mut cur_is_dir = false;
    let mut cur_size = 0u64;
    let mut cur_mtime: Option<SystemTime> = None;

    let flush = |entries: &mut Vec<RawArchiveEntry>,
                 cur_name: &mut Option<String>,
                 cur_is_dir: &mut bool,
                 cur_size: &mut u64,
                 cur_mtime: &mut Option<SystemTime>| {
        if let Some(raw_name) = cur_name.take() {
            let inner = normalized_archive_name(&normalize_nfc(&raw_name));
            if !inner.is_empty() && !is_macos_metadata_entry(&inner) {
                entries.push(RawArchiveEntry {
                    inner,
                    is_dir: *cur_is_dir,
                    size: if *cur_is_dir { 0 } else { *cur_size },
                    modified: *cur_mtime,
                });
            }
        }
        *cur_is_dir = false;
        *cur_size = 0;
        *cur_mtime = None;
    };

    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed == "----------" {
            in_body = true;
            continue;
        }
        if !in_body {
            continue;
        }
        if trimmed.is_empty() {
            flush(
                &mut entries,
                &mut cur_name,
                &mut cur_is_dir,
                &mut cur_size,
                &mut cur_mtime,
            );
            continue;
        }
        if let Some((key, val)) = trimmed.split_once('=') {
            let key = key.trim();
            let val = val.trim();
            match key {
                "Path" => {
                    flush(
                        &mut entries,
                        &mut cur_name,
                        &mut cur_is_dir,
                        &mut cur_size,
                        &mut cur_mtime,
                    );
                    cur_name = Some(val.to_string());
                }
                "Folder" => {
                    cur_is_dir = val == "+";
                }
                "Attributes" if val.starts_with('D') => {
                    cur_is_dir = true;
                }
                "Size" => {
                    if let Ok(sz) = val.parse::<u64>() {
                        cur_size = sz;
                    }
                }
                "Modified" => {
                    cur_mtime = parse_iso_datetime(val);
                }
                _ => {}
            }
        }
    }
    flush(
        &mut entries,
        &mut cur_name,
        &mut cur_is_dir,
        &mut cur_size,
        &mut cur_mtime,
    );
    entries
}

/// 解析 `bsdtar tf` 或 `lsar` 每行一筆路徑的簡易列表輸出。
pub(super) fn parse_plain_list_output(stdout: &str) -> Vec<RawArchiveEntry> {
    let mut entries = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let is_dir = trimmed.ends_with('/') || trimmed.ends_with('\\');
        let inner = normalized_archive_name(&normalize_nfc(trimmed));
        if inner.is_empty() || is_macos_metadata_entry(&inner) {
            continue;
        }
        entries.push(RawArchiveEntry {
            inner,
            is_dir,
            size: 0,
            modified: None,
        });
    }
    entries
}

/// 列出 RAR 封存檔內的所有項目。
pub(super) fn list_rar_entries(path: &Path) -> io::Result<Vec<RawArchiveEntry>> {
    let tools = external_archive_tools();
    let Some((kind, bin)) = detect_rar_extractor(&tools) else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            tr!(
                "No RAR extractor found. Install unrar/rar or an open source tool (unar, 7z, bsdtar), or configure its path in Settings > Archives."
            ),
        ));
    };
    list_rar_entries_with(kind, &bin, path)
}

/// 以指定的工具列出 RAR 項目。
fn list_rar_entries_with(
    kind: RarExtractorKind,
    bin: &Path,
    path: &Path,
) -> io::Result<Vec<RawArchiveEntry>> {
    let archive_arg = safe_cli_arg(path);
    let output = match kind {
        RarExtractorKind::Unrar | RarExtractorKind::Rar => Command::new(bin)
            .args(["l", "-p-", "--", &archive_arg])
            .stdin(Stdio::null())
            .output()?,
        RarExtractorKind::SevenZip => Command::new(bin)
            .args(["l", "-slt", "-p", "--", &archive_arg])
            .stdin(Stdio::null())
            .output()?,
        RarExtractorKind::Bsdtar => Command::new(bin)
            .args(["tf", &archive_arg])
            .stdin(Stdio::null())
            .output()?,
        RarExtractorKind::Unar => {
            let lsar = bin
                .parent()
                .map(|d| d.join("lsar"))
                .filter(|p| p.is_file())
                .or_else(|| resolve_executable("lsar"))
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        tr!("Found unar, but lsar is missing to list RAR contents."),
                    )
                })?;
            Command::new(lsar)
                .args(["--", &archive_arg])
                .stdin(Stdio::null())
                .output()?
        }
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let detail = if stderr.is_empty() {
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        } else {
            stderr
        };
        return Err(io::Error::other(tr!(
            "Failed to list RAR archive via {}: {}",
            kind.label(),
            detail
        )));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let entries = match kind {
        RarExtractorKind::Unrar | RarExtractorKind::Rar => parse_rar_list_output(&stdout),
        RarExtractorKind::SevenZip => parse_7z_slt_output(&stdout),
        RarExtractorKind::Bsdtar => parse_plain_list_output(&stdout),
        RarExtractorKind::Unar => {
            // lsar 第一行常是 "<archive>: RAR" 標題，跳過它。
            let body = stdout
                .lines()
                .skip_while(|l| l.ends_with(": RAR") || l.ends_with(": RAR 5"))
                .collect::<Vec<_>>()
                .join("\n");
            parse_plain_list_output(&body)
        }
    };
    Ok(entries)
}

/// 從外部解壓工具的 stdout 串流讀取最多 `max_bytes`；未達上限時驗證結束碼，避免靜默回傳空檔。
fn read_child_stdout_limited(
    mut child: std::process::Child,
    tool_label: &str,
    max_bytes: Option<u64>,
) -> io::Result<ArchiveEntryData> {
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("stdout pipe unavailable"))?;
    // stderr 要同時讀，否則警告塞滿管線後工具會停住，stdout 也等不到結尾。
    let stderr = drain_pipe(child.stderr.take());
    let data = read_limited(&mut stdout, 0, max_bytes)?;
    drop(stdout);
    if data.truncated {
        let _ = child.kill();
        let _ = child.wait();
        return Ok(data);
    }
    let status = child.wait()?;
    if !status.success() {
        let stderr_buf = stderr
            .join()
            .unwrap_or_else(|_| Ok(Vec::new()))
            .unwrap_or_default();
        let detail = String::from_utf8_lossy(&stderr_buf).trim().to_string();
        return Err(io::Error::other(tr!(
            "Failed to read RAR entry via {}: {}",
            tool_label,
            detail
        )));
    }
    Ok(data)
}

/// 讀取 RAR 封存檔內的單一項目位元組（最多 `max_bytes`）。
pub(super) fn read_rar_entry(
    path: &Path,
    name: &str,
    max_bytes: Option<u64>,
) -> io::Result<ArchiveEntryData> {
    let tools = external_archive_tools();
    let Some((kind, bin)) = detect_rar_extractor(&tools) else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            tr!(
                "No RAR extractor found. Install unrar/rar or an open source tool (unar, 7z, bsdtar)."
            ),
        ));
    };
    read_rar_entry_with(kind, &bin, path, name, max_bytes)
}

/// 以指定的工具讀取 RAR 內的單一項目。
fn read_rar_entry_with(
    kind: RarExtractorKind,
    bin: &Path,
    path: &Path,
    name: &str,
    max_bytes: Option<u64>,
) -> io::Result<ArchiveEntryData> {
    let target = normalize_nfc(&normalized_archive_name(name));
    let Some(rel) = safe_relative_path(&target) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr!("Invalid archive entry path: {}", name),
        ));
    };
    let archive_arg = safe_cli_arg(path);
    match kind {
        RarExtractorKind::Unrar | RarExtractorKind::Rar => {
            // Windows 版只認得 `\` 分隔的項目路徑。
            let target = target.replace('/', std::path::MAIN_SEPARATOR_STR);
            let child = Command::new(bin)
                .args(["p", "-inul", "-p-", "--", &archive_arg, &target])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            read_child_stdout_limited(child, kind.label(), max_bytes)
        }
        RarExtractorKind::SevenZip => {
            let child = Command::new(bin)
                .args(["x", "-so", "-p", "--", &archive_arg, &target])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            read_child_stdout_limited(child, kind.label(), max_bytes)
        }
        RarExtractorKind::Bsdtar => {
            let child = Command::new(bin)
                .args(["xOf", &archive_arg, &target])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            read_child_stdout_limited(child, kind.label(), max_bytes)
        }
        RarExtractorKind::Unar => {
            // unar 不支援輸出至 stdout，改解壓到隔離暫存目錄後讀取並立即清除。
            let stage = make_staging_dir("rar_view")?;
            let status = Command::new(bin)
                .args([
                    "-quiet",
                    "-no-directory",
                    "-o",
                    &stage.to_string_lossy(),
                    "--",
                    &archive_arg,
                    &target,
                ])
                .stdin(Stdio::null())
                .status();
            let res = match status {
                Ok(st) if st.success() => {
                    let file_path = stage.join(rel);
                    let mut f = File::open(&file_path)?;
                    let sz = f.metadata().map(|m| m.len()).unwrap_or(0);
                    read_limited(&mut f, sz, max_bytes)
                }
                Ok(_) => Err(io::Error::other(tr!("Failed to read RAR entry via unar."))),
                Err(e) => Err(e),
            };
            let _ = fs::remove_dir_all(&stage);
            res
        }
    }
}

/// 建立獨立的暫存目錄（用於外部 RAR 工具安全隔離解壓）。
fn make_staging_dir(tag: &str) -> io::Result<PathBuf> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "rscommander_{}_{}_{}",
        tag,
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// 在背景執行緒讀完子行程的一條輸出管線。
fn drain_pipe(
    pipe: Option<impl Read + Send + 'static>,
) -> std::thread::JoinHandle<io::Result<Vec<u8>>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            pipe.read_to_end(&mut bytes)?;
        }
        Ok(bytes)
    })
}

/// 等待外部子行程結束，期間每 50ms 檢查取消旗標並在取消時終止行程。
/// 輸出必須邊跑邊讀，否則塞滿管線緩衝區後子行程會停住，雙方互等。
fn wait_child_cancellable(
    mut child: std::process::Child,
    cancel: &AtomicBool,
    report: &OpReport,
) -> Result<std::process::Output, OpError> {
    let stdout = drain_pipe(child.stdout.take());
    let stderr = drain_pipe(child.stderr.take());
    let join = |handle: std::thread::JoinHandle<io::Result<Vec<u8>>>| {
        handle
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("output reader panicked")))
            .map_err(OpError::Io)
    };
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(OpError::Cancelled(report.clone()));
        }
        match child.try_wait().map_err(OpError::Io)? {
            Some(status) => break status,
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    Ok(std::process::Output {
        status,
        stdout: join(stdout)?,
        stderr: join(stderr)?,
    })
}

/// 遞迴收集暫存解壓目錄中的所有檔案與空資料夾（嚴格略過符號連結）。
fn collect_staged_files(
    stage_root: &Path,
    current: &Path,
    out: &mut Vec<(PathBuf, PathBuf, bool)>,
) -> io::Result<()> {
    let mut children: Vec<fs::DirEntry> = Vec::new();
    for entry in fs::read_dir(current)? {
        children.push(entry?);
    }
    children.sort_by_key(|e| e.file_name().to_string_lossy().to_lowercase());
    for entry in children {
        let p = entry.path();
        let meta = fs::symlink_metadata(&p)?;
        if meta.file_type().is_symlink() {
            // 絕不將外部工具解出的符號連結搬進目標資料夾。
            continue;
        }
        let rel = p
            .strip_prefix(stage_root)
            .map_err(|_| io::Error::other("strip_prefix failed"))?
            .to_path_buf();
        if meta.is_dir() {
            out.push((p.clone(), rel, true));
            collect_staged_files(stage_root, &p, out)?;
        } else {
            out.push((p, rel, false));
        }
    }
    Ok(())
}

/// 透過外部 `unrar`/`rar` 或開源退回工具安全解壓 RAR 封存檔中選取的項目。
pub(super) fn extract_rar_controlled(
    archive_path: &Path,
    selections: &[String],
    dest_dir: &Path,
    policy: ConflictPolicy,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<OpReport, OpError> {
    let tools = external_archive_tools();
    let Some((kind, bin)) = detect_rar_extractor(&tools) else {
        return Err(OpError::Io(io::Error::new(
            io::ErrorKind::NotFound,
            tr!(
                "No RAR extractor found. Install unrar/rar or an open source tool (unar, 7z, bsdtar)."
            ),
        )));
    };
    extract_rar_with(
        kind,
        &bin,
        archive_path,
        selections,
        dest_dir,
        policy,
        cancel,
        progress,
    )
}

/// 以指定的工具解壓 RAR 中選取的項目。
#[allow(clippy::too_many_arguments)]
fn extract_rar_with(
    kind: RarExtractorKind,
    bin: &Path,
    archive_path: &Path,
    selections: &[String],
    dest_dir: &Path,
    policy: ConflictPolicy,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<OpReport, OpError> {
    let running_msg = tr!("Running {}...", kind.label());
    let mut state = JobProgress {
        phase: tr!("Extracting").to_string(),
        current: running_msg.clone(),
        items_done: 0,
        items_total: 1,
        bytes_done: 0,
        bytes_total: 0,
    };
    emit(progress, &state, &running_msg);

    let stage = make_staging_dir("rar_extract").map_err(OpError::Io)?;
    let report = OpReport::default();
    let archive_arg = safe_cli_arg(archive_path);
    let stage_str = stage.to_string_lossy().into_owned();

    let mut cmd = Command::new(bin);
    match kind {
        RarExtractorKind::Unrar | RarExtractorKind::Rar => {
            let mut dest_with_sep = stage_str.clone();
            if !dest_with_sep.ends_with(std::path::MAIN_SEPARATOR) {
                dest_with_sep.push(std::path::MAIN_SEPARATOR);
            }
            cmd.args(["x", "-y", "-p-", "--", &archive_arg, &dest_with_sep]);
        }
        RarExtractorKind::SevenZip => {
            cmd.args([
                "x",
                "-y",
                "-p",
                &format!("-o{stage_str}"),
                "--",
                &archive_arg,
            ]);
        }
        RarExtractorKind::Unar => {
            cmd.args([
                "-quiet",
                "-no-directory",
                "-o",
                &stage_str,
                "--",
                &archive_arg,
            ]);
        }
        RarExtractorKind::Bsdtar => {
            cmd.args(["xf", &archive_arg, "-C", &stage_str]);
        }
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            let _ = fs::remove_dir_all(&stage);
            return Err(OpError::Io(err));
        }
    };
    let output = match wait_child_cancellable(child, cancel, &report) {
        Ok(o) => o,
        Err(err) => {
            let _ = fs::remove_dir_all(&stage);
            return Err(err);
        }
    };
    if !output.status.success() {
        let _ = fs::remove_dir_all(&stage);
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(OpError::Io(io::Error::other(tr!(
            "Failed to extract RAR via {}: {}",
            kind.label(),
            stderr
        ))));
    }

    let mut staged = Vec::new();
    if let Err(err) = collect_staged_files(&stage, &stage, &mut staged) {
        let _ = fs::remove_dir_all(&stage);
        return Err(OpError::Io(err));
    }

    let mut filtered = Vec::new();
    let mut total_bytes = 0u64;
    for (src, rel, is_dir) in staged {
        let inner = normalized_archive_name(&normalize_nfc(&rel.to_string_lossy()));
        if inner.is_empty() || is_macos_metadata_entry(&inner) {
            continue;
        }
        if !selection_matches(selections, &inner, is_dir) {
            continue;
        }
        let sz = if is_dir {
            0
        } else {
            fs::metadata(&src).map(|m| m.len()).unwrap_or(0)
        };
        total_bytes = total_bytes.saturating_add(sz);
        filtered.push((src, inner, is_dir, sz));
    }

    state.items_total = filtered.len() as u64;
    state.bytes_total = total_bytes;
    let mut report = OpReport::default();

    for (src, inner, is_dir, size) in filtered {
        if cancel.load(Ordering::Relaxed) {
            let _ = fs::remove_dir_all(&stage);
            return Err(OpError::Cancelled(report));
        }
        let Some(rel) = safe_relative_path(&inner) else {
            continue;
        };
        let dest = dest_dir.join(&rel);
        let display_name = rel.to_string_lossy().into_owned();
        if let Err(err) = ensure_no_symlink_ancestor(dest_dir, &rel) {
            let _ = fs::remove_dir_all(&stage);
            return Err(OpError::Io(err));
        }
        if is_dir {
            if let Ok(meta) = fs::symlink_metadata(&dest)
                && !meta.is_dir()
            {
                if policy.should_overwrite(&dest) {
                    if let Err(err) = super::ops::remove_path(&dest) {
                        let _ = fs::remove_dir_all(&stage);
                        return Err(OpError::Io(err));
                    }
                } else {
                    report.skipped += 1;
                    state.items_done += 1;
                    emit(progress, &state, &display_name);
                    continue;
                }
            }
            if let Err(err) = fs::create_dir_all(&dest) {
                let _ = fs::remove_dir_all(&stage);
                return Err(OpError::Io(err));
            }
            state.items_done += 1;
            emit(progress, &state, &display_name);
            continue;
        }
        if fs::symlink_metadata(&dest).is_ok() && !policy.should_overwrite(&dest) {
            report.skipped += 1;
            state.items_done += 1;
            state.bytes_done = state.bytes_done.saturating_add(size);
            emit(progress, &state, &display_name);
            continue;
        }
        if let Some(parent) = dest.parent()
            && let Err(err) = fs::create_dir_all(parent)
        {
            let _ = fs::remove_dir_all(&stage);
            return Err(OpError::Io(err));
        }
        // 同磁碟區直接 rename，跨磁碟區退回 copy；完成後才取代既有檔案。
        let placed = create_extract_temp(&dest).and_then(|(file, temp)| {
            drop(file);
            fs::rename(&src, &temp)
                .or_else(|_| fs::copy(&src, &temp).map(|_| ()))
                .and_then(|()| commit_extract_temp(&temp, &dest))
                .inspect_err(|_| {
                    let _ = fs::remove_file(&temp);
                })
        });
        if let Err(err) = placed {
            let _ = fs::remove_dir_all(&stage);
            return Err(OpError::Io(err));
        }
        report.copied_files += 1;
        report.copied_bytes = report.copied_bytes.saturating_add(size);
        state.items_done += 1;
        state.bytes_done = state.bytes_done.saturating_add(size);
        emit(progress, &state, &display_name);
    }

    let _ = fs::remove_dir_all(&stage);
    emit(progress, &state, "");
    Ok(report)
}

/// 透過外部 `rar` 程式壓縮並（可選）加密建立 RAR 封存檔。
#[allow(clippy::too_many_arguments)]
pub(super) fn pack_rar_controlled(
    temp_path: &Path,
    sources: &[PathBuf],
    compress: bool,
    password: &str,
    rar_override: &str,
    cancel: &AtomicBool,
    progress: ProgressFn,
    state: &mut JobProgress,
    report: &mut OpReport,
) -> Result<(), OpError> {
    validate_password(password).map_err(OpError::Io)?;
    let mut tools = external_archive_tools();
    if !rar_override.trim().is_empty() {
        tools.rar_path = rar_override.trim().to_string();
    }
    let Some(rar_bin) = detect_rar_packer(&tools) else {
        return Err(OpError::Io(io::Error::new(
            io::ErrorKind::NotFound,
            tr!(
                "External rar program not found. Install RAR or configure its path in Settings > Archives."
            ),
        )));
    };

    emit(progress, state, tr!("Running external rar..."));
    let mut cmd = Command::new(&rar_bin);
    // 不加 -r：RAR 對資料夾參數會自動遞迴，加 -r 反而在單檔時誤搜子目錄同名檔。
    cmd.args(["a", "-ep1", "-y"]);
    if !compress {
        cmd.arg("-m0");
    }
    if !password.is_empty() {
        // -hp 同時加密檔案資料與檔頭清單。
        cmd.arg(format!("-hp{password}"));
    }
    cmd.arg("--");
    cmd.arg(safe_cli_arg(temp_path));
    for src in sources {
        let abs = fs::canonicalize(src).unwrap_or_else(|_| src.clone());
        cmd.arg(safe_cli_arg(&abs));
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let child = cmd.spawn().map_err(OpError::Io)?;
    let output = wait_child_cancellable(child, cancel, report)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let detail = if stderr.is_empty() {
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        } else {
            stderr
        };
        return Err(OpError::Io(io::Error::other(tr!(
            "External rar failed: {}",
            detail
        ))));
    }
    report.copied_files = state.items_total;
    report.copied_bytes = state.bytes_total;
    state.items_done = state.items_total;
    state.bytes_done = state.bytes_total;
    emit(progress, state, "");
    Ok(())
}

/// 確保同一 `RawArchiveEntry` 清單依正規化路徑去重（供各格式共用）。
#[allow(dead_code)]
pub(super) fn dedup_raw_entries(raw: Vec<RawArchiveEntry>) -> Vec<RawArchiveEntry> {
    let mut seen: BTreeMap<String, ()> = BTreeMap::new();
    let mut out = Vec::new();
    for item in raw {
        if seen.insert(item.inner.clone(), ()).is_none() {
            out.push(item);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 表格取自 UnRAR 7.30 的實際輸出，另加 Unix 屬性與不安全路徑。
    #[test]
    fn parses_rar_list_output_files_and_dirs() {
        let sample = r"
Archive comment:
-----------
fake: 1

Archive: demo.rar
Details: RAR 5

 Attributes       Size     Date    Time   Name
----------- ----------  ---------- -----  ----
*   ..A....       1234  2026-01-15 10:21  dir\a  b.txt
    ...D...          0  2026-01-15 10:20  dir
 -rw-r--r--          5  2026-01-15 10:20  unix.txt
 drwxr-xr-x          0  2026-01-15 10:20  sub
    ..A....         10  2026-01-15 10:20  ..\evil.txt
    ..A....          ?  ????-??-?? ??:??  odd.txt
----------- ----------  ---------- -----  ----
                  1249                    6
";
        let entries = parse_rar_list_output(sample);
        let got: Vec<_> = entries
            .iter()
            .map(|e| (e.inner.as_str(), e.is_dir, e.size))
            .collect();
        assert_eq!(
            got,
            [
                ("dir/a  b.txt", false, 1234),
                ("dir", true, 0),
                ("unix.txt", false, 5),
                ("sub", true, 0),
                ("odd.txt", false, 0),
            ]
        );
        assert_eq!(
            entries[0].modified,
            parse_iso_datetime("2026-01-15 10:21:00")
        );
        assert!(entries[0].modified.is_some());
        assert!(entries[4].modified.is_none());
    }

    #[test]
    fn parses_7z_slt_output_and_skips_unsafe_paths() {
        let sample = "\
7-Zip 24.08

Scanning the drive for archives:
1 file, 512 bytes

Listing archive: test.rar
--
Path = test.rar
Type = Rar5

----------
Path = docs
Folder = +
Size = 0
Modified = 2026-03-04 08:09:10

Path = docs/readme.md
Folder = -
Size = 42
Modified = 2026-03-04 08:10:00

Path = /etc/passwd
Folder = -
Size = 99
";
        let entries = parse_7z_slt_output(sample);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].inner, "docs");
        assert!(entries[0].is_dir);
        assert_eq!(entries[1].inner, "docs/readme.md");
        assert!(!entries[1].is_dir);
        assert_eq!(entries[1].size, 42);
        assert!(entries[1].modified.is_some());
    }

    #[test]
    fn parses_plain_list_and_strips_unsafe_entries() {
        let sample = "sub/\nsub/a.txt\n../escape.txt\n__MACOSX/._a.txt\n";
        let entries = parse_plain_list_output(sample);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].inner, "sub");
        assert!(entries[0].is_dir);
        assert_eq!(entries[1].inner, "sub/a.txt");
        assert!(!entries[1].is_dir);
    }

    #[test]
    fn zst_inner_name_strips_extension_safely() {
        assert_eq!(zst_inner_name(Path::new("/tmp/notes.txt.zst")), "notes.txt");
        assert_eq!(zst_inner_name(Path::new("/tmp/DATA.ZST")), "DATA");
        assert_eq!(zst_inner_name(Path::new("/tmp/.zst")), "content");
    }

    // ---- 測試輔助 ----

    /// 離開測試（含失敗）時自動刪除的暫存目錄。
    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new(tag: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "rscommander_ext_{tag}_{}_{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn join(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }

        fn dir(&self, name: &str) -> PathBuf {
            let dir = self.join(name);
            fs::create_dir_all(&dir).unwrap();
            dir
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// 目錄內的檔名（排序後），用來確認沒有殘留暫存檔。
    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn sels(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    fn file_item(path: &Path, name: &str) -> PackItem {
        PackItem {
            path: path.to_path_buf(),
            zip_name: name.to_string(),
            is_dir: false,
            is_symlink: false,
            size: fs::metadata(path).unwrap().len(),
        }
    }

    fn dir_item(path: &Path, name: &str) -> PackItem {
        PackItem {
            path: path.to_path_buf(),
            zip_name: name.to_string(),
            is_dir: true,
            is_symlink: false,
            size: 0,
        }
    }

    /// 直接寫入標頭名稱位元組，繞過 `tar::Builder` 對 `..` 與絕對路徑的檢查。
    fn write_raw_tar_zst(path: &Path, entries: &[(&str, tar::EntryType, &[u8])]) {
        let encoder = zstd::stream::write::Encoder::new(File::create(path).unwrap(), 3).unwrap();
        let mut builder = tar::Builder::new(encoder);
        for (name, kind, data) in entries {
            let mut header = tar::Header::new_gnu();
            header.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
            header.set_entry_type(*kind);
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            if matches!(kind, tar::EntryType::Symlink | tar::EntryType::Link) {
                header.set_link_name("outside.txt").unwrap();
            }
            header.set_cksum();
            builder.append(&header, *data).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap();
    }

    fn extract_tar(
        archive: &Path,
        names: &[&str],
        dest: &Path,
        policy: ConflictPolicy,
    ) -> Result<OpReport, OpError> {
        extract_tar_zst_controlled(
            archive,
            &sels(names),
            dest,
            policy,
            &AtomicBool::new(false),
            &mut |_| {},
        )
    }

    fn pack_7z(archive: &Path, items: &[PackItem]) {
        write_7z_items(
            archive,
            items,
            true,
            "",
            &AtomicBool::new(false),
            &mut |_| {},
            &mut JobProgress::default(),
            &mut OpReport::default(),
        )
        .unwrap();
    }

    fn extract_7z(
        archive: &Path,
        names: &[&str],
        dest: &Path,
        policy: ConflictPolicy,
    ) -> Result<OpReport, OpError> {
        extract_7z_controlled(
            archive,
            &sels(names),
            dest,
            policy,
            &AtomicBool::new(false),
            &mut |_| {},
        )
    }

    // ---- 共用串流工具 ----

    #[test]
    fn read_limited_reports_truncation_only_past_limit() {
        let data = b"12345";
        let exact = read_limited(&mut &data[..], 0, Some(5)).unwrap();
        assert_eq!(exact.bytes, data);
        assert!(!exact.truncated);
        assert_eq!(exact.size, 5);

        let over = read_limited(&mut &data[..], 5, Some(4)).unwrap();
        assert_eq!(over.bytes, b"1234");
        assert!(over.truncated);
        assert_eq!(over.size, 5);

        let all = read_limited(&mut &data[..], 0, None).unwrap();
        assert_eq!(all.bytes, data);
        assert!(!all.truncated);
    }

    /// 先給一段資料，下一次讀取改回報錯誤（可選先回報一次 `Interrupted`）。
    struct FlakyReader {
        steps: Vec<io::Result<&'static [u8]>>,
    }

    impl Read for FlakyReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.steps.is_empty() {
                return Ok(0);
            }
            let data = self.steps.remove(0)?;
            buf[..data.len()].copy_from_slice(data);
            Ok(data.len())
        }
    }

    fn stream_to(
        reader: &mut dyn Read,
        dest: &Path,
        declared: Option<u64>,
        cancel: bool,
    ) -> Result<u64, OpError> {
        stream_extract_file(
            reader,
            dest,
            declared,
            &AtomicBool::new(cancel),
            &mut |_| {},
            &mut JobProgress::default(),
            &OpReport::default(),
            "x",
        )
    }

    #[test]
    fn stream_extract_retries_interrupted_reads() {
        let root = TempRoot::new("interrupted");
        let dest = root.join("sub/a.txt");
        let mut reader = FlakyReader {
            steps: vec![
                Ok(b"ab"),
                Err(io::Error::from(io::ErrorKind::Interrupted)),
                Ok(b"cd"),
            ],
        };
        assert_eq!(stream_to(&mut reader, &dest, Some(4), false).unwrap(), 4);
        assert_eq!(fs::read(&dest).unwrap(), b"abcd");
        assert_eq!(names_in(&root.join("sub")), ["a.txt"]);
    }

    /// 超過宣告大小、讀取失敗與取消都不可破壞既有檔案，也不可留下暫存檔。
    #[test]
    fn stream_extract_failure_keeps_existing_file_and_cleans_temp() {
        let root = TempRoot::new("stream_fail");
        let dest = root.join("a.txt");
        fs::write(&dest, "old").unwrap();

        let err = stream_to(&mut &b"too long"[..], &dest, Some(3), false).unwrap_err();
        assert!(matches!(err, OpError::Io(e) if e.kind() == io::ErrorKind::InvalidData));

        let mut broken = FlakyReader {
            steps: vec![Ok(b"new"), Err(io::Error::other("disk error"))],
        };
        let err = stream_to(&mut broken, &dest, None, false).unwrap_err();
        assert!(matches!(err, OpError::Io(e) if e.to_string() == "disk error"));

        let err = stream_to(&mut &b"new"[..], &dest, None, true).unwrap_err();
        assert!(matches!(err, OpError::Cancelled(_)));

        assert_eq!(fs::read_to_string(&dest).unwrap(), "old");
        assert_eq!(names_in(&root.0), ["a.txt"]);
    }

    // ---- 7z ----

    #[test]
    fn sevenz_handles_empty_entries_and_missing_names() {
        let root = TempRoot::new("7z_empty");
        let src = root.dir("src");
        fs::write(src.join("empty.txt"), "").unwrap();
        fs::write(src.join("a.txt"), "aaa").unwrap();
        fs::write(src.join("b.txt"), "bbbb").unwrap();
        let archive = root.join("t.7z");
        pack_7z(
            &archive,
            &[
                dir_item(&src, "void/"),
                file_item(&src.join("empty.txt"), "empty.txt"),
                file_item(&src.join("a.txt"), "a.txt"),
                file_item(&src.join("b.txt"), "b.txt"),
            ],
        );

        assert_eq!(
            read_7z_entry(&archive, "b.txt", None).unwrap().bytes,
            b"bbbb"
        );
        assert!(
            read_7z_entry(&archive, "empty.txt", None)
                .unwrap()
                .bytes
                .is_empty()
        );
        let missing = read_7z_entry(&archive, "nope.txt", None).err().unwrap();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);

        // 只選其中幾項：未選的不可寫出，空檔與空資料夾也要建立。
        let out = root.dir("out");
        let names = ["void/", "empty.txt", "b.txt"];
        let report = extract_7z(&archive, &names, &out, ConflictPolicy::Overwrite).unwrap();
        assert_eq!((report.copied_files, report.copied_bytes), (2, 4));
        assert_eq!(names_in(&out), ["b.txt", "empty.txt", "void"]);
        assert!(out.join("void").is_dir());
        assert_eq!(fs::read(out.join("b.txt")).unwrap(), b"bbbb");
    }

    #[test]
    fn sevenz_skip_policy_keeps_existing_and_extracts_the_rest() {
        let root = TempRoot::new("7z_skip");
        let src = root.dir("src");
        fs::write(src.join("a.txt"), "new a").unwrap();
        fs::write(src.join("b.txt"), "new b").unwrap();
        let archive = root.join("t.7z");
        pack_7z(
            &archive,
            &[
                file_item(&src.join("a.txt"), "a.txt"),
                file_item(&src.join("b.txt"), "b.txt"),
            ],
        );
        let out = root.dir("out");
        fs::write(out.join("a.txt"), "mine").unwrap();
        let report = extract_7z(&archive, &["a.txt", "b.txt"], &out, ConflictPolicy::Skip).unwrap();
        assert_eq!((report.copied_files, report.skipped), (1, 1));
        assert_eq!(fs::read_to_string(out.join("a.txt")).unwrap(), "mine");
        assert_eq!(fs::read_to_string(out.join("b.txt")).unwrap(), "new b");
    }

    /// 檔案寫到一半取消：要立即回報取消，不可當成一般錯誤。
    #[test]
    fn sevenz_pack_cancelled_midway_reports_cancelled() {
        let root = TempRoot::new("7z_cancel");
        let src = root.join("big.bin");
        fs::write(&src, vec![7u8; 1024 * 1024]).unwrap();
        let cancel = AtomicBool::new(false);
        let result = write_7z_items(
            &root.join("t.7z"),
            &[file_item(&src, "big.bin")],
            false,
            "",
            &cancel,
            &mut |p| {
                if p.bytes_done > 0 {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
            &mut JobProgress::default(),
            &mut OpReport::default(),
        );
        assert!(matches!(result, Err(OpError::Cancelled(_))));
    }

    // ---- tar.zst ----

    /// 連結、`..` 與絕對路徑項目不可列出、讀取或寫到目標目錄之外。
    #[test]
    fn tar_zst_ignores_links_and_unsafe_names() {
        let root = TempRoot::new("tar_unsafe");
        let archive = root.join("t.tar.zst");
        let file = tar::EntryType::Regular;
        write_raw_tar_zst(
            &archive,
            &[
                ("../escape.txt", file, b"bad"),
                ("/abs.txt", file, b"bad"),
                ("sub/../../escape2.txt", file, b"bad"),
                ("link.txt", tar::EntryType::Symlink, b""),
                ("hard.txt", tar::EntryType::Link, b""),
                ("ok.txt", file, b"good"),
            ],
        );
        let names: Vec<String> = list_tar_zst_entries(&archive)
            .unwrap()
            .into_iter()
            .map(|e| e.inner)
            .collect();
        assert_eq!(names, ["ok.txt"]);
        let err = read_tar_zst_entry(&archive, "link.txt", None)
            .err()
            .unwrap();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);

        let out = root.dir("out");
        let all = [
            "../escape.txt",
            "/abs.txt",
            "sub/../../escape2.txt",
            "link.txt",
            "hard.txt",
            "ok.txt",
        ];
        let report = extract_tar(&archive, &all, &out, ConflictPolicy::Overwrite).unwrap();
        assert_eq!(report.copied_files, 1);
        assert_eq!(names_in(&out), ["ok.txt"]);
        assert_eq!(names_in(&root.0), ["out", "t.tar.zst"]);
    }

    /// 封存檔的資料夾與磁碟上的同名檔案衝突：Skip 保留檔案，Overwrite 換成資料夾。
    #[test]
    fn tar_zst_conflicts_follow_policy() {
        let root = TempRoot::new("tar_conflict");
        let archive = root.join("t.tar.zst");
        write_raw_tar_zst(
            &archive,
            &[
                ("d/", tar::EntryType::Directory, b""),
                ("a.txt", tar::EntryType::Regular, b"new"),
            ],
        );
        let out = root.dir("out");
        fs::write(out.join("d"), "a file").unwrap();
        fs::write(out.join("a.txt"), "old").unwrap();

        let report = extract_tar(&archive, &["d/", "a.txt"], &out, ConflictPolicy::Skip).unwrap();
        assert_eq!((report.copied_files, report.skipped), (0, 2));
        assert_eq!(fs::read_to_string(out.join("d")).unwrap(), "a file");
        assert_eq!(fs::read_to_string(out.join("a.txt")).unwrap(), "old");

        let names = ["d/", "a.txt"];
        let report = extract_tar(&archive, &names, &out, ConflictPolicy::Overwrite).unwrap();
        assert_eq!((report.copied_files, report.skipped), (1, 0));
        assert!(out.join("d").is_dir());
        assert_eq!(fs::read_to_string(out.join("a.txt")).unwrap(), "new");
        assert_eq!(names_in(&out), ["a.txt", "d"]);
    }

    #[test]
    fn tar_zst_cancel_and_truncated_archive_keep_existing_file() {
        let root = TempRoot::new("tar_damaged");
        let archive = root.join("t.tar.zst");
        // 不易壓縮的內容，截斷才會落在檔案資料中間。
        let mut seed = 1u32;
        let data: Vec<u8> = (0..300_000)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            })
            .collect();
        write_raw_tar_zst(&archive, &[("a.bin", tar::EntryType::Regular, &data)]);
        let out = root.dir("out");
        fs::write(out.join("a.bin"), "old").unwrap();

        let cancelled = extract_tar_zst_controlled(
            &archive,
            &sels(&["a.bin"]),
            &out,
            ConflictPolicy::Overwrite,
            &AtomicBool::new(true),
            &mut |_| {},
        );
        assert!(matches!(cancelled, Err(OpError::Cancelled(_))));

        let bytes = fs::read(&archive).unwrap();
        fs::write(&archive, &bytes[..bytes.len() / 2]).unwrap();
        let damaged = extract_tar(&archive, &["a.bin"], &out, ConflictPolicy::Overwrite);
        assert!(matches!(damaged, Err(OpError::Io(_))));

        assert_eq!(fs::read_to_string(out.join("a.bin")).unwrap(), "old");
        assert_eq!(names_in(&out), ["a.bin"]);
    }

    /// 打包途中取消必須很快結束。
    #[test]
    fn tar_zst_pack_cancelled_midway_reports_cancelled() {
        use std::sync::{Arc, mpsc};

        let root = TempRoot::new("tar_cancel");
        let src = root.join("big.bin");
        fs::write(&src, vec![7u8; 1024 * 1024]).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let worker = {
            let cancel = cancel.clone();
            let (temp, item) = (root.join("t.tmp"), file_item(&src, "big.bin"));
            std::thread::spawn(move || {
                let mut fired = false;
                let result = write_tar_zst_items(
                    &temp,
                    &[item],
                    true,
                    &cancel,
                    &mut |p| {
                        if p.bytes_done > 0 && !fired {
                            fired = true;
                            cancel.store(true, Ordering::Relaxed);
                        }
                    },
                    &mut JobProgress::default(),
                    &mut OpReport::default(),
                );
                let _ = tx.send(matches!(result, Err(OpError::Cancelled(_))));
            })
        };
        let outcome = rx.recv_timeout(Duration::from_secs(5));
        // 逾時的話清掉取消旗標，讓卡住的執行緒能結束。
        cancel.store(false, Ordering::Relaxed);
        worker.join().unwrap();
        assert_eq!(outcome, Ok(true), "取消後 5 秒內沒有回報已取消");
    }

    /// 掃描後檔案又變大或變小（例如寫入中的記錄檔）：必須回報錯誤，不可留下損壞的封存檔。
    #[test]
    fn tar_zst_pack_rejects_file_changed_after_scan() {
        let root = TempRoot::new("tar_changed");
        let src = root.join("log.txt");
        fs::write(&src, vec![b'x'; 2000]).unwrap();
        for scanned in [0, 1, 1999, 2000, 2001, 5000] {
            let mut item = file_item(&src, "log.txt");
            item.size = scanned;
            let packed = write_tar_zst_items(
                &root.join("t.tar.zst"),
                &[item],
                true,
                &AtomicBool::new(false),
                &mut |_| {},
                &mut JobProgress::default(),
                &mut OpReport::default(),
            );
            if scanned == 2000 {
                packed.unwrap();
            } else {
                assert!(
                    matches!(&packed, Err(OpError::Io(e)) if e.kind() == io::ErrorKind::InvalidData),
                    "掃描時 {scanned} bytes：{packed:?}"
                );
            }
        }
    }

    // ---- 單檔 .zst ----

    #[test]
    fn zst_selection_name_and_skip_rules() {
        let root = TempRoot::new("zst_rules");
        let archive = root.join("notes.txt.zst");
        fs::write(&archive, zstd::encode_all(&b"new"[..], 3).unwrap()).unwrap();
        let out = root.dir("out");
        let extract = |name: &str, policy| {
            extract_zst_controlled(
                &archive,
                &sels(&[name]),
                &out,
                policy,
                &AtomicBool::new(false),
                &mut |_| {},
            )
            .unwrap()
        };

        assert_eq!(
            extract("other.txt", ConflictPolicy::Overwrite).copied_files,
            0
        );
        assert!(names_in(&out).is_empty());

        fs::write(out.join("notes.txt"), "old").unwrap();
        assert_eq!(extract("notes.txt", ConflictPolicy::Skip).skipped, 1);
        assert_eq!(fs::read_to_string(out.join("notes.txt")).unwrap(), "old");
        assert_eq!(
            extract("notes.txt", ConflictPolicy::Overwrite).copied_files,
            1
        );
        assert_eq!(fs::read_to_string(out.join("notes.txt")).unwrap(), "new");

        let err = read_zst_entry(&archive, "other.txt", None).err().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    // ---- RAR 外部工具 ----

    #[test]
    fn slt_parser_tolerates_odd_fields_and_missing_trailing_blank() {
        let seven = parse_7z_slt_output(
            "Path = ignored.rar\n----------\nPath = dir\nAttributes = D_ drwxr-xr-x\nSize = 9\n\nPath = dir\\k = v.txt\nSize = bad\nModified = 2026",
        );
        assert_eq!(seven.len(), 2);
        assert!(seven[0].is_dir);
        assert_eq!(seven[0].size, 0);
        // 只在第一個 `=` 切開，反斜線正規化為 `/`。
        assert_eq!(seven[1].inner, "dir/k = v.txt");
        assert!(!seven[1].is_dir);
        assert_eq!(seven[1].size, 0);
        assert!(seven[1].modified.is_none());
    }

    #[test]
    fn iso_datetime_rejects_malformed_text() {
        for ok in ["2026-01-15 10:20", " 2026-01-15 10:20:30.1234567 "] {
            assert!(parse_iso_datetime(ok).is_some(), "{ok}");
        }
        for bad in [
            "",
            "2026-01-15",
            "2026-01-15T10:20:30",
            "2026-xx-15 10:20:30",
        ] {
            assert!(parse_iso_datetime(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn cli_arguments_and_passwords_are_sanitized() {
        assert_eq!(safe_cli_arg(Path::new("-hp.rar")), "./-hp.rar");
        assert_eq!(safe_cli_arg(Path::new("a-b.rar")), "a-b.rar");
        assert!(validate_password("p@ss word").is_ok());
        for bad in ["a\0b", "a\nb", "a\rb"] {
            assert!(validate_password(bad).is_err());
        }
    }

    /// 只檢查明確指定的路徑；自動偵測的結果依機器而異。
    #[test]
    fn configured_rar_tools_are_preferred() {
        let root = TempRoot::new("rar_tools");
        let (rar, unrar) = (root.join("my-rar"), root.join("my-unrar"));
        fs::write(&rar, "").unwrap();
        fs::write(&unrar, "").unwrap();
        let mut tools = ExternalArchiveTools {
            rar_path: format!("  {}  ", rar.display()),
            unrar_path: unrar.display().to_string(),
        };
        assert_eq!(detect_rar_packer(&tools), Some(rar.clone()));
        assert_eq!(
            detect_rar_extractor(&tools),
            Some((RarExtractorKind::Unrar, unrar))
        );
        tools.unrar_path = root.join("missing").display().to_string();
        assert_eq!(
            detect_rar_extractor(&tools),
            Some((RarExtractorKind::Rar, rar))
        );
        // 指定的 rar 不存在時不可默默改用別的程式。
        tools.rar_path = root.join("missing").display().to_string();
        assert_eq!(detect_rar_packer(&tools), None);
    }

    #[test]
    fn staged_files_are_collected_with_parents_first() {
        let root = TempRoot::new("staged");
        let sub = root.dir("Sub");
        root.dir("empty");
        fs::write(sub.join("x.txt"), "x").unwrap();
        fs::write(root.join("a.txt"), "a").unwrap();
        let mut out = Vec::new();
        collect_staged_files(&root.0, &root.0, &mut out).unwrap();
        let got: Vec<(PathBuf, bool)> = out.into_iter().map(|(_, rel, dir)| (rel, dir)).collect();
        assert_eq!(
            got,
            [
                (PathBuf::from("a.txt"), false),
                (PathBuf::from("empty"), true),
                (PathBuf::from("Sub"), true),
                (Path::new("Sub").join("x.txt"), false),
            ]
        );
    }

    /// 啟動系統殼層執行 `script`，輸出接到管線。
    fn spawn_shell(windows: &str, unix: &str) -> std::process::Child {
        let mut cmd = if cfg!(windows) {
            let mut cmd = Command::new("cmd");
            cmd.args(["/D", "/C", windows]);
            cmd
        } else {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", unix]);
            cmd
        };
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    #[test]
    fn child_output_reports_exit_status_and_truncation() {
        let ok = spawn_shell("echo hello", "echo hello");
        let data = read_child_stdout_limited(ok, "tool", None).unwrap();
        assert_eq!(String::from_utf8_lossy(&data.bytes).trim(), "hello");

        let cut = spawn_shell("echo hello", "echo hello");
        let data = read_child_stdout_limited(cut, "tool", Some(2)).unwrap();
        assert_eq!(data.bytes, b"he");
        assert!(data.truncated);

        // 失敗時不可把空輸出當成空檔，錯誤要帶出 stderr。
        let failed = spawn_shell("echo broken 1>&2 & exit 3", "echo broken 1>&2; exit 3");
        let err = read_child_stdout_limited(failed, "tool", None)
            .err()
            .unwrap();
        assert!(err.to_string().contains("broken"), "{err}");
    }

    #[test]
    fn waiting_child_can_be_cancelled() {
        let child = spawn_shell("ping -n 30 127.0.0.1", "exec sleep 30");
        let started = std::time::Instant::now();
        let result = wait_child_cancellable(child, &AtomicBool::new(true), &OpReport::default());
        assert!(matches!(result, Err(OpError::Cancelled(_))));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    /// 外部工具每個檔案印一行；檔案很多時輸出會超過管線緩衝區。
    #[test]
    fn waiting_child_drains_large_output() {
        use std::sync::{Arc, mpsc};

        let line = "Extracting  some/long/path/inside/the/archive/file.txt  OK";
        let child = spawn_shell(
            &format!("for /L %i in (1,1,4000) do @echo {line}"),
            &format!("i=0; while [ $i -lt 4000 ]; do echo '{line}'; i=$((i+1)); done"),
        );
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let worker = {
            let cancel = cancel.clone();
            std::thread::spawn(move || {
                let result = wait_child_cancellable(child, &cancel, &OpReport::default());
                let _ = tx.send(result.map(|o| o.stdout.len()).ok());
            })
        };
        let outcome = rx.recv_timeout(Duration::from_secs(10));
        // 逾時的話用取消旗標終止子行程。
        cancel.store(true, Ordering::Relaxed);
        worker.join().unwrap();
        assert!(
            matches!(outcome, Ok(Some(len)) if len >= 4000 * line.len()),
            "10 秒內沒有結束：{outcome:?}"
        );
    }

    // ---- RAR 完整流程（假工具，不碰全域設定與系統上的程式） ----

    /// 建立假的外部工具：把收到的引數逐行記到同目錄的 `args.log`，再執行 `windows`／`unix` 內容。
    fn fake_tool(root: &TempRoot, name: &str, windows: &str, unix: &str) -> PathBuf {
        if cfg!(windows) {
            let tool = root.join(&format!("{name}.cmd"));
            let mut script = String::from("@echo off\r\ntype nul >\"%~dp0args.log\"\r\n");
            for i in 1..=9 {
                script += &format!(">>\"%~dp0args.log\" echo(%~{i}\r\n");
            }
            script += windows;
            fs::write(&tool, script).unwrap();
            tool
        } else {
            let tool = root.join(name);
            let source = root.join(&format!("{name}.src"));
            let head = "#!/bin/sh\nD=$(dirname \"$0\")\nprintf '%s\\n' \"$@\" > \"$D/args.log\"\n";
            fs::write(&source, format!("{head}{unix}\n")).unwrap();
            // 由子行程寫出執行檔，避免其他測試同時 fork 時造成 ETXTBSY。
            let made = Command::new("sh")
                .args(["-c", "cp \"$1\" \"$2\" && chmod 755 \"$2\"", "sh"])
                .args([&source, &tool])
                .status()
                .unwrap();
            assert!(made.success());
            tool
        }
    }

    /// 印出同目錄 `out.txt` 的假工具。
    fn printing_tool(root: &TempRoot, output: &str) -> PathBuf {
        fs::write(root.join("out.txt"), output).unwrap();
        fake_tool(root, "tool", "type \"%~dp0out.txt\"", "cat \"$D/out.txt\"")
    }

    /// 印錯誤訊息並失敗的假工具。
    fn failing_tool(root: &TempRoot) -> PathBuf {
        fake_tool(
            root,
            "tool",
            "echo broken 1>&2\r\nexit /b 3",
            "echo broken 1>&2; exit 3",
        )
    }

    /// 把 `payload` 目錄複製到暫存目錄的假解壓工具；暫存目錄的引數位置依工具而異。
    fn extracting_tool(root: &TempRoot, kind: RarExtractorKind) -> PathBuf {
        let (windows, unix) = match kind {
            RarExtractorKind::Unrar | RarExtractorKind::Rar => ("set \"S=%~6\"", "S=$6"),
            RarExtractorKind::SevenZip => ("set \"S=%~4\"\r\nset \"S=%S:~2%\"", "S=${4#-o}"),
            RarExtractorKind::Unar | RarExtractorKind::Bsdtar => ("set \"S=%~4\"", "S=$4"),
        };
        // `%S:~2%` 必須在 set 之後另起一行才會展開。
        fake_tool(
            root,
            "tool",
            &format!("{windows}\r\nxcopy \"%~dp0payload\" \"%S%\\.\" /E /I /Q /Y >nul"),
            &format!("{unix}; cp -R \"$D/payload/.\" \"$S\""),
        )
    }

    fn logged_args(root: &TempRoot) -> Vec<String> {
        let log = fs::read_to_string(root.join("args.log")).unwrap();
        let mut args: Vec<String> = log.lines().map(str::to_string).collect();
        while args.last().is_some_and(|a| a.is_empty()) {
            args.pop();
        }
        args
    }

    /// 從記錄的引數取出解壓用的暫存目錄。
    fn logged_stage(root: &TempRoot) -> PathBuf {
        let args = logged_args(root);
        let stage = args
            .iter()
            .find(|a| a.contains("rscommander_rar_"))
            .unwrap_or_else(|| panic!("沒有暫存目錄引數：{args:?}"));
        PathBuf::from(stage.strip_prefix("-o").unwrap_or(stage))
    }

    fn extract_rar(
        kind: RarExtractorKind,
        tool: &Path,
        names: &[&str],
        dest: &Path,
        policy: ConflictPolicy,
        cancel: &AtomicBool,
    ) -> Result<OpReport, OpError> {
        extract_rar_with(
            kind,
            tool,
            Path::new("demo.rar"),
            &sels(names),
            dest,
            policy,
            cancel,
            &mut |_| {},
        )
    }

    #[test]
    fn rar_listing_runs_each_tool_and_parses_its_output() {
        let rar_list = "\r\nArchive: demo.rar\r\nDetails: RAR 5\r\n\r\n Attributes       Size     Date    Time   Name\r\n----------- ----------  ---------- -----  ----\r\n    ...D...          0  2026-01-15 10:20  dir\r\n    ..A....          8  2026-01-15 10:20  dir\\sub.txt\r\n----------- ----------  ---------- -----  ----\r\n                     8                    2\r\n";
        let seven_list = "\nListing archive: demo.rar\n\n--\nPath = demo.rar\nType = Rar5\n\n----------\nPath = dir\nFolder = +\nSize = 0\nAttributes = D\n\nPath = dir\\sub.txt\nFolder = -\nSize = 8\nAttributes = A\n\n";
        let cases = [
            (
                RarExtractorKind::Unrar,
                rar_list,
                &["l", "-p-", "--", "demo.rar"][..],
                8,
            ),
            (
                RarExtractorKind::Rar,
                rar_list,
                &["l", "-p-", "--", "demo.rar"][..],
                8,
            ),
            (
                RarExtractorKind::SevenZip,
                seven_list,
                &["l", "-slt", "-p", "--", "demo.rar"][..],
                8,
            ),
            (
                RarExtractorKind::Bsdtar,
                "dir/\r\ndir/sub.txt\r\n",
                &["tf", "demo.rar"][..],
                0,
            ),
        ];
        for (kind, output, args, size) in cases {
            let root = TempRoot::new("rar_list");
            let tool = printing_tool(&root, output);
            let entries = list_rar_entries_with(kind, &tool, Path::new("demo.rar")).unwrap();
            let got: Vec<_> = entries
                .iter()
                .map(|e| (e.inner.as_str(), e.is_dir, e.size))
                .collect();
            assert_eq!(
                got,
                [("dir", true, 0), ("dir/sub.txt", false, size)],
                "{kind:?}"
            );
            assert_eq!(logged_args(&root), args, "{kind:?}");
        }
    }

    /// unar 要靠旁邊的 lsar 列清單；Windows 不能直接執行沒有副檔名的 lsar 腳本。
    #[cfg(unix)]
    #[test]
    fn rar_listing_with_unar_uses_sibling_lsar() {
        let root = TempRoot::new("rar_lsar");
        fs::write(root.join("out.txt"), "demo.rar: RAR 5\ndir/\ndir/sub.txt\n").unwrap();
        fake_tool(&root, "lsar", "", "cat \"$D/out.txt\"");
        let unar = root.join("unar");
        let entries =
            list_rar_entries_with(RarExtractorKind::Unar, &unar, Path::new("demo.rar")).unwrap();
        let got: Vec<_> = entries
            .iter()
            .map(|e| (e.inner.as_str(), e.is_dir))
            .collect();
        assert_eq!(got, [("dir", true), ("dir/sub.txt", false)]);
        assert_eq!(logged_args(&root), ["--", "demo.rar"]);
    }

    #[test]
    fn rar_listing_failure_reports_tool_message() {
        let root = TempRoot::new("rar_list_fail");
        let tool = failing_tool(&root);
        let list = |tool: &Path| {
            list_rar_entries_with(RarExtractorKind::Unrar, tool, Path::new("demo.rar"))
                .err()
                .unwrap()
                .to_string()
        };
        assert!(list(&tool).contains("broken"));
        // stderr 沒內容時改用 stdout 的訊息。
        let tool = fake_tool(
            &root,
            "tool",
            "echo not RAR archive\r\nexit /b 1",
            "echo not RAR archive; exit 1",
        );
        assert!(list(&tool).contains("not RAR archive"));
    }

    #[test]
    fn rar_entry_is_read_from_tool_output() {
        let cases = [
            (
                RarExtractorKind::Unrar,
                &["p", "-inul", "-p-", "--", "demo.rar", "a.txt"][..],
            ),
            (
                RarExtractorKind::Rar,
                &["p", "-inul", "-p-", "--", "demo.rar", "a.txt"][..],
            ),
            (
                RarExtractorKind::SevenZip,
                &["x", "-so", "-p", "--", "demo.rar", "a.txt"][..],
            ),
            (RarExtractorKind::Bsdtar, &["xOf", "demo.rar", "a.txt"][..]),
        ];
        for (kind, args) in cases {
            let root = TempRoot::new("rar_read");
            let tool = printing_tool(&root, "hello world");
            let read = |max| read_rar_entry_with(kind, &tool, Path::new("demo.rar"), "a.txt", max);
            let data = read(None).unwrap();
            assert_eq!(
                (data.bytes.as_slice(), data.truncated),
                (&b"hello world"[..], false)
            );
            assert_eq!(logged_args(&root), args, "{kind:?}");
            let data = read(Some(5)).unwrap();
            assert_eq!(
                (data.bytes.as_slice(), data.truncated),
                (&b"hello"[..], true)
            );

            let tool = failing_tool(&root);
            let err = read_rar_entry_with(kind, &tool, Path::new("demo.rar"), "a.txt", None)
                .err()
                .unwrap();
            assert!(err.to_string().contains("broken"), "{kind:?}: {err}");
        }
    }

    #[test]
    fn rar_entry_with_unsafe_name_never_starts_the_tool() {
        let root = TempRoot::new("rar_unsafe");
        let tool = printing_tool(&root, "secret");
        let err = read_rar_entry_with(
            RarExtractorKind::Unrar,
            &tool,
            Path::new("demo.rar"),
            "../a.txt",
            None,
        )
        .err()
        .unwrap();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(!root.join("args.log").exists());
    }

    #[test]
    fn rar_entry_via_unar_reads_staged_file_and_cleans_up() {
        let root = TempRoot::new("rar_unar_read");
        fs::write(root.dir("payload").join("a.txt"), "hello").unwrap();
        let read = |tool: &Path| {
            read_rar_entry_with(
                RarExtractorKind::Unar,
                tool,
                Path::new("demo.rar"),
                "a.txt",
                None,
            )
        };
        let data = read(&extracting_tool(&root, RarExtractorKind::Unar)).unwrap();
        assert_eq!(data.bytes, b"hello");
        assert!(!logged_stage(&root).exists());

        assert!(read(&failing_tool(&root)).is_err());
        assert!(!logged_stage(&root).exists());
    }

    /// 每種工具都先解到暫存目錄，再只搬出選取的項目。
    #[test]
    fn rar_extraction_moves_only_selected_items_from_stage() {
        for kind in [
            RarExtractorKind::Unrar,
            RarExtractorKind::Rar,
            RarExtractorKind::SevenZip,
            RarExtractorKind::Unar,
            RarExtractorKind::Bsdtar,
        ] {
            let root = TempRoot::new("rar_extract");
            let payload = root.dir("payload");
            fs::write(payload.join("a.txt"), "hello").unwrap();
            fs::write(payload.join("other.txt"), "no").unwrap();
            fs::write(root.dir("payload/dir").join("sub.txt"), "sub").unwrap();
            root.dir("payload/dir/empty");
            let out = root.dir("out");
            let tool = extracting_tool(&root, kind);
            let report = extract_rar(
                kind,
                &tool,
                &["a.txt", "dir/"],
                &out,
                ConflictPolicy::Skip,
                &AtomicBool::new(false),
            )
            .unwrap();
            assert_eq!(
                (report.copied_files, report.copied_bytes),
                (2, 8),
                "{kind:?}"
            );
            assert_eq!(names_in(&out), ["a.txt", "dir"], "{kind:?}");
            assert_eq!(names_in(&out.join("dir")), ["empty", "sub.txt"], "{kind:?}");
            assert_eq!(fs::read_to_string(out.join("a.txt")).unwrap(), "hello");
            assert!(!logged_stage(&root).exists(), "{kind:?}");
        }
    }

    /// 封存檔的資料夾與磁碟上的同名檔案衝突：Skip 保留檔案，Overwrite 換成資料夾。
    #[test]
    fn rar_extraction_conflicts_follow_policy() {
        let kind = RarExtractorKind::Unrar;
        let root = TempRoot::new("rar_conflict");
        fs::write(root.dir("payload").join("a.txt"), "new").unwrap();
        root.dir("payload/d");
        let tool = extracting_tool(&root, kind);
        let out = root.dir("out");
        fs::write(out.join("d"), "a file").unwrap();
        fs::write(out.join("a.txt"), "old").unwrap();
        let run = |policy| {
            let never = AtomicBool::new(false);
            extract_rar(kind, &tool, &["a.txt", "d/"], &out, policy, &never).unwrap()
        };

        let report = run(ConflictPolicy::Skip);
        assert_eq!((report.copied_files, report.skipped), (0, 2));
        assert_eq!(fs::read_to_string(out.join("d")).unwrap(), "a file");
        assert_eq!(fs::read_to_string(out.join("a.txt")).unwrap(), "old");

        let report = run(ConflictPolicy::Overwrite);
        assert_eq!((report.copied_files, report.skipped), (1, 0));
        assert!(out.join("d").is_dir());
        assert_eq!(fs::read_to_string(out.join("a.txt")).unwrap(), "new");
        assert_eq!(names_in(&out), ["a.txt", "d"]);
    }

    /// 工具失敗或使用者取消時，既有檔案不變，暫存目錄也要清掉。
    #[test]
    fn rar_extraction_failure_and_cancel_leave_destination_untouched() {
        let kind = RarExtractorKind::Unrar;
        let root = TempRoot::new("rar_abort");
        let out = root.dir("out");
        fs::write(out.join("a.txt"), "old").unwrap();
        let policy = ConflictPolicy::Overwrite;

        // 先解出部分檔案才失敗，也不可搬進目的地。
        fs::write(root.dir("payload").join("a.txt"), "partial").unwrap();
        let tool = fake_tool(
            &root,
            "tool",
            "xcopy \"%~dp0payload\" \"%~6\\.\" /E /I /Q /Y >nul\r\necho broken 1>&2\r\nexit /b 3",
            "cp -R \"$D/payload/.\" \"$6\"; echo broken 1>&2; exit 3",
        );
        let never = AtomicBool::new(false);
        match extract_rar(kind, &tool, &["a.txt"], &out, policy.clone(), &never) {
            Err(OpError::Io(err)) => assert!(err.to_string().contains("broken"), "{err}"),
            _ => panic!("工具失敗應回報 I/O 錯誤"),
        }
        assert!(!logged_stage(&root).exists());
        assert_eq!(fs::read_to_string(out.join("a.txt")).unwrap(), "old");

        // 工具結束後、搬移第一個檔案時取消：第一個進度回呼是啟動工具，之後才是搬移。
        fs::write(root.join("payload").join("b.txt"), "b").unwrap();
        let tool = extracting_tool(&root, kind);
        let cancel = AtomicBool::new(false);
        let result = extract_rar_with(
            kind,
            &tool,
            Path::new("demo.rar"),
            &sels(&["a.txt", "b.txt"]),
            &out,
            policy,
            &cancel,
            &mut |p| {
                if p.items_done == 1 {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
        );
        match result {
            Err(OpError::Cancelled(report)) => assert_eq!(report.copied_files, 1),
            _ => panic!("應回報取消"),
        }
        assert!(!logged_stage(&root).exists());
        assert_eq!(names_in(&out), ["a.txt"]);
    }

    /// 工具先印大量警告到 stderr，才輸出檔案內容。
    #[test]
    fn rar_entry_read_survives_large_stderr() {
        use std::sync::mpsc;

        let line = "Warning: some long message about the archive being slightly damaged";
        let root = TempRoot::new("rar_stderr");
        fs::write(root.join("err.txt"), format!("{line}\n").repeat(4000)).unwrap();
        let tool = fake_tool(
            &root,
            "tool",
            "type \"%~dp0err.txt\" 1>&2\r\necho hello",
            "cat \"$D/err.txt\" 1>&2; echo hello",
        );
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let data = read_rar_entry_with(
                RarExtractorKind::Unrar,
                &tool,
                Path::new("demo.rar"),
                "a.txt",
                None,
            );
            let _ = tx.send(data.map(|d| String::from_utf8_lossy(&d.bytes).trim().to_string()));
        });
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(text) => assert_eq!(text.unwrap(), "hello"),
            Err(_) => panic!("10 秒內沒有讀完"),
        }
    }

    /// 文字取自繁體中文版 UnRAR 7.30 的實際輸出。
    #[test]
    fn rar_listing_understands_localized_unrar() {
        let root = TempRoot::new("rar_zh");
        let tool = printing_tool(
            &root,
            "\r\nUNRAR 7.30 x64 自由軟體\r\n\r\n壓縮檔: demo.rar\r\n詳細內容: RAR 5\r\n\r\n 屬性             大小     日期    時間   名稱\r\n----------- ----------  ---------- -----  ----\r\n    ..A....          5  2026-01-15 10:20  中文.txt\r\n    ...D...          0  2026-01-15 10:20  dir\r\n----------- ----------  ---------- -----  ----\r\n                     5                    2\r\n",
        );
        let entries =
            list_rar_entries_with(RarExtractorKind::Unrar, &tool, Path::new("demo.rar")).unwrap();
        let got: Vec<_> = entries
            .iter()
            .map(|e| (e.inner.as_str(), e.is_dir, e.size))
            .collect();
        assert_eq!(got, [("中文.txt", false, 5), ("dir", true, 0)]);
        assert!(entries.iter().all(|e| e.modified.is_some()));
    }

    /// Windows 版 unrar 只接受 `\`：實測 `dir/sub.txt` 回傳 10，`dir\sub.txt` 成功。
    #[cfg(windows)]
    #[test]
    fn rar_entry_in_subfolder_uses_native_separator_for_unrar() {
        let root = TempRoot::new("rar_sep");
        let tool = printing_tool(&root, "sub");
        read_rar_entry_with(
            RarExtractorKind::Unrar,
            &tool,
            Path::new("demo.rar"),
            "dir/sub.txt",
            None,
        )
        .unwrap();
        assert_eq!(logged_args(&root).last().unwrap(), r"dir\sub.txt");
    }
}
