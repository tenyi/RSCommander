//! 內建的 RAR 讀取後端（純 Rust `unrar-rs`）：列出、讀取與解壓，支援加密、固實與分割檔。
//! 只能讀取；建立 RAR 一律使用外部 `rar`（見 `archive_ext`）。

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use unrar_rs::{RarArchive, RarError};

use super::archive::{
    ArchiveEntryData, ArchiveTester, MAX_PASSWORD_PROBE_BYTES, PasswordStatus, RawArchiveEntry,
    archive_password, commit_extract_temp, create_extract_temp, emit, ensure_no_symlink_ancestor,
    forget_archive_password, is_macos_metadata_entry, normalize_nfc, normalized_archive_name,
    remember_archive_password, safe_relative_path, selection_matches, wrong_password_error,
};
use super::archive_ext::nothing_selected_error;
use super::ops::{ConflictPolicy, JobProgress, OpError, OpReport, ProgressFn};

/// 分割檔中第 `index` 卷的路徑：`x.part1.rar` 或舊式的 `x.rar`、`x.r00`、`x.r01`…。
fn volume_path(path: &Path, index: usize) -> Option<PathBuf> {
    let name = path.file_name()?.to_str()?;
    let (stem, ext) = name.rsplit_once('.')?;
    let digits = stem.len() - stem.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let (prefix, number) = stem.split_at(stem.len() - digits);
    let volume = if digits > 0 && prefix.to_ascii_lowercase().ends_with(".part") {
        format!("{prefix}{:0width$}.{ext}", index + 1, width = number.len())
    } else if index == 0 {
        name.to_string()
    } else {
        // r00–r99 之後接 s00。
        let letter = ext.bytes().next()? + u8::try_from((index - 1) / 100).ok()?;
        if !letter.is_ascii_alphabetic() {
            return None;
        }
        format!("{stem}.{}{:02}", letter as char, (index - 1) % 100)
    };
    Some(path.with_file_name(volume))
}

/// 開啟 RAR 並接上所有分割檔；從中間的分卷開啟時改由第一卷開始。
fn open_rar(path: &Path, password: Option<&str>) -> Result<RarArchive, RarError> {
    let first = volume_path(path, 0)
        .filter(|p| p.is_file())
        .unwrap_or_else(|| path.to_path_buf());
    let file = File::open(&first).map_err(RarError::Io)?;
    let mut archive = match password {
        Some(password) => RarArchive::open_with_password(file, password)?,
        None => RarArchive::open(file)?,
    };
    let mut index = 1;
    while archive.more_volumes() {
        let volume = volume_path(&first, index);
        let Some(volume) = volume.filter(|p| p.is_file()) else {
            // 不可默默列出不完整的內容。
            return Err(RarError::Io(io::Error::new(
                io::ErrorKind::NotFound,
                tr!("Missing RAR volume {}.", index + 1),
            )));
        };
        let file = File::open(volume).map_err(RarError::Io)?;
        archive.add_volume(index, Box::new(file))?;
        index += 1;
    }
    Ok(archive)
}

/// 轉成介面用的錯誤；密碼錯誤時忘記該密碼，下次重新詢問。
fn rar_err(path: &Path, password: Option<&str>, err: RarError) -> io::Error {
    match err {
        RarError::Io(err) => err,
        RarError::EncryptedArchive => io::Error::new(
            io::ErrorKind::PermissionDenied,
            tr!("The file list is encrypted. Open the archive to enter the password."),
        ),
        RarError::EncryptedMember { .. } => io::Error::new(
            io::ErrorKind::PermissionDenied,
            tr!("The entry is encrypted. View (F3) or extract it to enter the password."),
        ),
        RarError::InvalidPassword | RarError::WrongPassword { .. } if password.is_some() => {
            forget_archive_password(path);
            wrong_password_error()
        }
        err => io::Error::new(io::ErrorKind::InvalidData, err.to_string()),
    }
}

/// 錯誤是否與密碼無關（格式不支援、超出上限或讀檔失敗）。
fn unrelated_to_password(err: &RarError) -> bool {
    matches!(
        err,
        RarError::Io(_)
            | RarError::UnsupportedFormat { .. }
            | RarError::UnsupportedCompression { .. }
            | RarError::UnsupportedEncryption { .. }
            | RarError::UnsupportedEncryptionKdf { .. }
            | RarError::DictionaryTooLarge { .. }
            | RarError::ResourceLimit { .. }
            | RarError::AllocationFailed { .. }
    )
}

struct Member {
    /// 內容所在的項目索引；重複檔參照與硬連結指向原始項目。
    source: usize,
    is_reference: bool,
    is_encrypted: bool,
    entry: RawArchiveEntry,
}

/// 可安全使用的項目；略過不安全的名稱與符號連結。
fn members(archive: &RarArchive) -> Vec<Member> {
    let clean = |name: &str| normalized_archive_name(&normalize_nfc(name));
    let infos: Vec<_> = archive.entries().collect();
    let mut out = Vec::new();
    for (index, info) in infos.iter().enumerate() {
        let inner = clean(&info.raw_name);
        if inner.is_empty() || is_macos_metadata_entry(&inner) || info.is_symlink {
            continue;
        }
        let is_reference = info.is_hardlink || info.is_file_copy;
        let source = if is_reference {
            let target = info.link_target.as_deref().map(clean);
            let found = infos[..index]
                .iter()
                .rposition(|other| Some(clean(&other.raw_name)) == target);
            let Some(found) = found else { continue };
            found
        } else {
            index
        };
        let is_dir = info.is_directory;
        out.push(Member {
            source,
            is_reference,
            is_encrypted: infos[source].is_encrypted,
            entry: RawArchiveEntry {
                inner,
                is_dir,
                size: if is_dir {
                    0
                } else {
                    infos[source].unpacked_size.unwrap_or(0)
                },
                modified: info.mtime,
            },
        });
    }
    out
}

/// 接收解碼內容，回傳 `false` 即中止。
type Sink<'a> = dyn FnMut(&[u8]) -> io::Result<bool> + 'a;

struct SinkWriter<'a, 'b> {
    sink: &'a mut Sink<'b>,
    stopped: bool,
}

impl Write for SinkWriter<'_, '_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if (self.sink)(buf)? {
            return Ok(buf.len());
        }
        self.stopped = true;
        Err(io::Error::other("stopped"))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// 解碼單一項目到 `sink`；`sink` 主動中止時回傳 `false`。
fn decode_one(
    archive: &mut RarArchive,
    index: usize,
    sink: &mut Sink<'_>,
) -> Result<bool, RarError> {
    let mut writer = SinkWriter {
        sink,
        stopped: false,
    };
    match archive.by_index(index)?.copy_to(&mut writer) {
        Ok(_) => Ok(true),
        Err(_) if writer.stopped => Ok(false),
        Err(err) => Err(err),
    }
}

/// 依序解碼項目。固實封存檔必須先解前面的項目，期間也會檢查取消旗標。
struct Decoder<'a> {
    archive: RarArchive,
    cancel: &'a AtomicBool,
    next: usize,
}

impl Decoder<'_> {
    fn decode(&mut self, index: usize, sink: &mut Sink<'_>) -> Result<bool, RarError> {
        if self.archive.is_solid() {
            if index < self.next {
                self.archive.reset_solid_state();
                self.next = 0;
            }
            for skipped in self.next..index {
                // 資料夾與連結沒有內容，由 crate 自行跨過。
                if self.archive.entry_info(skipped).is_none_or(|info| {
                    info.is_directory || info.is_symlink || info.is_hardlink || info.is_file_copy
                }) {
                    continue;
                }
                let cancel = self.cancel;
                if !decode_one(&mut self.archive, skipped, &mut |_| {
                    Ok(!cancel.load(Ordering::Relaxed))
                })? {
                    return Ok(false);
                }
            }
            self.next = index + 1;
        }
        decode_one(&mut self.archive, index, sink)
    }
}

/// 檢查選取的項目能否解密，`selections` 為空則只檢查檔名清單。規則同 `check_archive_password`。
pub(super) fn check_password(
    path: &Path,
    selections: &[String],
    candidate: Option<&str>,
) -> io::Result<PasswordStatus> {
    let password = candidate
        .map(str::to_string)
        .or_else(|| archive_password(path));
    let (archive, list_encrypted) = match open_rar(path, None) {
        Ok(archive) => (archive, false),
        Err(RarError::EncryptedArchive) => {
            let Some(password) = password.as_deref() else {
                return Ok(PasswordStatus::Required);
            };
            match open_rar(path, Some(password)) {
                Ok(archive) => (archive, true),
                Err(err) if unrelated_to_password(&err) => return Err(rar_err(path, None, err)),
                Err(_) => return Ok(PasswordStatus::Wrong),
            }
        }
        Err(err) => return Err(rar_err(path, None, err)),
    };
    let encrypted: Vec<Member> = members(&archive)
        .into_iter()
        .filter(|m| m.is_encrypted && selection_matches(selections, &m.entry.inner, m.entry.is_dir))
        .collect();
    // 固實封存檔挑最前面的項目，否則挑最小的，以減少解碼量；空檔沒有內容可核對，排在最後。
    let probe = encrypted.iter().map(|m| m.source).min_by_key(|&source| {
        let size = archive
            .entry_info(source)
            .and_then(|i| i.unpacked_size)
            .unwrap_or(0);
        (size == 0, if archive.is_solid() { 0 } else { size }, source)
    });
    if let Some(index) = probe {
        let Some(password) = password.as_deref() else {
            return Ok(PasswordStatus::Required);
        };
        let mut archive = archive;
        archive.set_password(password);
        let mut decoder = Decoder {
            archive,
            cancel: &AtomicBool::new(false),
            next: 0,
        };
        let mut seen = 0u64;
        let result = decoder.decode(index, &mut |chunk| {
            seen += chunk.len() as u64;
            Ok(seen <= MAX_PASSWORD_PROBE_BYTES)
        });
        match result {
            Ok(_) => {}
            Err(err) if unrelated_to_password(&err) => return Err(rar_err(path, None, err)),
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

/// 不帶密碼時是否有內容無法解開：檔名清單已加密，或 `name`（省略則任一項目）已加密。
/// 無法解析的檔案視為沒有加密。
pub(super) fn is_encrypted(path: &Path, name: Option<&str>) -> bool {
    match open_rar(path, None) {
        Ok(archive) => members(&archive)
            .iter()
            .any(|m| m.is_encrypted && name.is_none_or(|name| m.entry.inner == name)),
        Err(err) => matches!(err, RarError::EncryptedArchive),
    }
}

/// 列出 RAR 內的所有有效項目。
pub(super) fn list_entries(path: &Path) -> io::Result<Vec<RawArchiveEntry>> {
    let password = archive_password(path);
    let archive =
        open_rar(path, password.as_deref()).map_err(|e| rar_err(path, password.as_deref(), e))?;
    Ok(members(&archive).into_iter().map(|m| m.entry).collect())
}

/// 讀取 RAR 內的單一項目（最多 `max_bytes`）。
pub(super) fn read_entry(
    path: &Path,
    name: &str,
    max_bytes: Option<u64>,
) -> io::Result<ArchiveEntryData> {
    let target = normalize_nfc(&normalized_archive_name(name));
    let password = archive_password(path);
    let to_io = |err| rar_err(path, password.as_deref(), err);
    let archive = open_rar(path, password.as_deref()).map_err(to_io)?;
    let Some(member) = members(&archive)
        .into_iter()
        .find(|m| !m.entry.is_dir && m.entry.inner == target)
    else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            tr!("Entry not found in archive: {}", name),
        ));
    };
    let mut decoder = Decoder {
        archive,
        cancel: &AtomicBool::new(false),
        next: 0,
    };
    let limit = usize::try_from(max_bytes.unwrap_or(u64::MAX)).unwrap_or(usize::MAX);
    let mut bytes = Vec::new();
    let complete = decoder
        .decode(member.source, &mut |chunk| {
            let room = limit - bytes.len();
            bytes.extend_from_slice(&chunk[..chunk.len().min(room)]);
            Ok(chunk.len() <= room)
        })
        .map_err(to_io)?;
    Ok(ArchiveEntryData {
        size: member.entry.size.max(bytes.len() as u64),
        bytes,
        truncated: !complete,
    })
}

/// 測試所有檔案內容；固實檔後面的項目依賴前面的內容，遇到第一個問題就停止。
pub(super) fn test(path: &Path, tester: &mut ArchiveTester) -> Result<(), OpError> {
    let password = archive_password(path);
    let to_io = |err| rar_err(path, password.as_deref(), err);
    let archive = open_rar(path, password.as_deref()).map_err(to_io)?;
    let files: Vec<Member> = members(&archive)
        .into_iter()
        .filter(|m| !m.entry.is_dir && !m.is_reference)
        .collect();
    tester.set_totals(files.len() as u64, files.iter().map(|m| m.entry.size).sum());
    let mut decoder = Decoder {
        archive,
        cancel: tester.cancel,
        next: 0,
    };
    for member in files {
        let name = member.entry.inner;
        let mut bytes = 0u64;
        let result = match decoder.decode(member.source, &mut |chunk| {
            bytes += chunk.len() as u64;
            Ok(tester.advance(&name, chunk.len()))
        }) {
            Ok(false) => return Err(ArchiveTester::cancelled()),
            Ok(true) => Ok(bytes),
            Err(err) => Err(to_io(err)),
        };
        if !tester.finish(&name, result)? && decoder.archive.is_solid() {
            break;
        }
    }
    Ok(())
}

/// 解壓選取的項目至 `dest_dir`（含不安全路徑、符號連結與取消防護）。
pub(super) fn extract(
    path: &Path,
    selections: &[String],
    dest_dir: &Path,
    policy: ConflictPolicy,
    cancel: &AtomicBool,
    progress: ProgressFn,
) -> Result<OpReport, OpError> {
    let password = archive_password(path);
    let to_op = |err| OpError::Io(rar_err(path, password.as_deref(), err));
    let archive = open_rar(path, password.as_deref()).map_err(to_op)?;
    let mut wanted: Vec<Member> = members(&archive)
        .into_iter()
        .filter(|m| selection_matches(selections, &m.entry.inner, m.entry.is_dir))
        .collect();
    if wanted.is_empty() && !selections.is_empty() {
        return Err(nothing_selected_error());
    }
    // RAR 的資料夾排在檔案之後且子資料夾在前，改為先由外而內建立資料夾；
    // 參照會讓固實檔重頭解碼，放到最後。
    wanted.sort_by_key(|m| {
        let dir = m.entry.is_dir.then(|| m.entry.inner.clone());
        (dir.is_none(), dir, m.is_reference, m.source)
    });

    let mut state = JobProgress {
        phase: tr!("Extracting").to_string(),
        current: String::new(),
        items_done: 0,
        items_total: wanted.len() as u64,
        bytes_done: 0,
        bytes_total: wanted.iter().map(|m| m.entry.size).sum(),
        work_ratio: None,
    };
    emit(progress, &state, tr!("Preparing..."));
    let mut report = OpReport::default();
    let mut decoder = Decoder {
        archive,
        cancel,
        next: 0,
    };

    for member in wanted {
        if cancel.load(Ordering::Relaxed) {
            return Err(OpError::Cancelled(report));
        }
        let RawArchiveEntry {
            inner,
            is_dir,
            size,
            ..
        } = member.entry;
        let Some(rel) = safe_relative_path(&inner) else {
            continue;
        };
        let dest = dest_dir.join(&rel);
        ensure_no_symlink_ancestor(dest_dir, &rel).map_err(OpError::Io)?;
        let existing = fs::symlink_metadata(&dest).ok();
        let conflicts = existing.is_some_and(|meta| !is_dir || !meta.is_dir());
        if conflicts && !policy.should_overwrite(&dest) {
            report.skipped += 1;
            state.items_done += 1;
            state.bytes_done += size;
            emit(progress, &state, &inner);
            continue;
        }
        if is_dir {
            if conflicts {
                super::ops::remove_path(&dest).map_err(OpError::Io)?;
            }
            fs::create_dir_all(&dest).map_err(OpError::Io)?;
        } else {
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(OpError::Io)?;
            }
            let (mut file, temp) = create_extract_temp(&dest).map_err(OpError::Io)?;
            let mut written = 0u64;
            let result = decoder.decode(member.source, &mut |chunk| {
                if cancel.load(Ordering::Relaxed) {
                    return Ok(false);
                }
                file.write_all(chunk)?;
                written += chunk.len() as u64;
                state.bytes_done += chunk.len() as u64;
                emit(progress, &state, &inner);
                Ok(true)
            });
            drop(file);
            let result = match result {
                Ok(true) if !cancel.load(Ordering::Relaxed) => {
                    commit_extract_temp(&temp, &dest).map_err(OpError::Io)
                }
                Ok(_) => Err(OpError::Cancelled(report.clone())),
                Err(err) => Err(to_op(err)),
            };
            if let Err(err) = result {
                let _ = fs::remove_file(&temp);
                return Err(err);
            }
            report.copied_files += 1;
            report.copied_bytes += written;
        }
        state.items_done += 1;
        emit(progress, &state, &inner);
    }
    emit(progress, &state, "");
    Ok(report)
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use super::*;

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/rar")
            .join(name)
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "rscommander_rar_{tag}_{}_{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        /// 複製測試檔；密碼以路徑為鍵，各測試需用自己的路徑。
        fn copy(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            fs::copy(fixture(name), &path).unwrap();
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sels(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn listing(path: &Path) -> Vec<(String, bool, u64)> {
        let mut list: Vec<_> = list_entries(path)
            .unwrap()
            .into_iter()
            .map(|e| {
                assert!(e.modified.is_some(), "{}", e.inner);
                (e.inner, e.is_dir, e.size)
            })
            .collect();
        list.sort();
        list
    }

    fn run(
        path: &Path,
        names: &[&str],
        dest: &Path,
        policy: ConflictPolicy,
    ) -> Result<OpReport, OpError> {
        let never = AtomicBool::new(false);
        extract(path, &sels(names), dest, policy, &never, &mut |_| {})
    }

    const BIG: u64 = 3 * 1024 * 1024;
    const NESTED: &str = "dir/深 層/a  b.txt";

    fn nested_text() -> Vec<u8> {
        "中文內容\n".repeat(30).into_bytes()
    }

    #[test]
    fn volume_names_follow_both_schemes() {
        let name = |path: &str, index| {
            volume_path(Path::new(path), index).map(|p| p.to_string_lossy().into_owned())
        };
        assert_eq!(name("a.part3.rar", 0).unwrap(), "a.part1.rar");
        assert_eq!(name("a.part01.rar", 9).unwrap(), "a.part10.rar");
        assert_eq!(name("a.rar", 0).unwrap(), "a.rar");
        assert_eq!(name("a.rar", 1).unwrap(), "a.r00");
        assert_eq!(name("a1.RAR", 101).unwrap(), "a1.S00");
        assert!(name("a.rar", 100_000).is_none());
    }

    #[test]
    fn lists_and_reads_rar5_rar4_and_solid() {
        for file in ["plain.rar", "rar4.rar", "solid_ref.rar"] {
            let path = fixture(file);
            let list = listing(&path);
            for expected in [
                ("big.bin", false, BIG),
                ("dir", true, 0),
                ("dir/empty", true, 0),
                (NESTED, false, nested_text().len() as u64),
                ("top.txt", false, 400),
            ] {
                let expected = (expected.0.to_string(), expected.1, expected.2);
                assert!(list.contains(&expected), "{file}: {expected:?} / {list:?}");
            }
            let read = |name, max| read_entry(&path, name, max).unwrap();
            assert_eq!(read(NESTED, None).bytes, nested_text(), "{file}");
            assert_eq!(read("top.txt", None).bytes, b"hello rar\n".repeat(40));
            let exact = read("top.txt", Some(400));
            assert!(!exact.truncated, "{file}");
            let cut = read("big.bin", Some(10));
            assert_eq!(cut.bytes, b"0123456789");
            assert_eq!((cut.truncated, cut.size), (true, BIG));
            let missing = read_entry(&path, "none.txt", None).err().unwrap();
            assert_eq!(missing.kind(), io::ErrorKind::NotFound);
        }
        assert!(
            read_entry(&fixture("plain.rar"), "empty.txt", None).is_ok_and(|d| d.bytes.is_empty())
        );
    }

    /// `rar -oi` 把相同內容的檔案存成參照，讀取時要拿到原始內容。
    #[test]
    fn duplicate_file_references_resolve_to_their_content() {
        let path = fixture("solid_ref.rar");
        for name in ["top.txt", "dup.txt"] {
            assert_eq!(
                read_entry(&path, name, None).unwrap().bytes,
                b"hello rar\n".repeat(40)
            );
        }
        let out = TempDir::new("ref");
        let report = run(
            &path,
            &["top.txt", "dup.txt", "dir/", "big.bin"],
            &out.0,
            ConflictPolicy::Skip,
        )
        .unwrap();
        assert_eq!(report.copied_files, 4);
        for name in ["top.txt", "dup.txt"] {
            assert_eq!(
                fs::read(out.0.join(name)).unwrap(),
                b"hello rar\n".repeat(40)
            );
        }
        assert_eq!(fs::read(out.0.join(NESTED)).unwrap(), nested_text());
        assert_eq!(fs::metadata(out.0.join("big.bin")).unwrap().len(), BIG);
    }

    #[test]
    fn split_archives_are_joined_and_missing_volumes_reported() {
        for (first, middle, last) in [
            ("vol.part1.rar", "vol.part2.rar", "vol.part3.rar"),
            ("old.rar", "old.r00", "old.r01"),
        ] {
            let dir = TempDir::new("vol");
            let path = dir.copy(first);
            let middle = dir.copy(middle);
            let last = dir.copy(last);
            let open_from = if first == "old.rar" { &path } else { &middle };
            assert_eq!(
                listing(open_from),
                [
                    ("noise.bin".to_string(), false, 40000),
                    ("top.txt".to_string(), false, 400)
                ]
            );
            assert_eq!(
                read_entry(&path, "noise.bin", None).unwrap().bytes.len(),
                40000
            );
            fs::remove_file(last).unwrap();
            let err = list_entries(&path).err().unwrap();
            assert_eq!(err.kind(), io::ErrorKind::NotFound, "{first}: {err}");
        }
    }

    #[test]
    fn encrypted_entries_need_the_right_password() {
        for file in ["enc.rar", "rar4_enc.rar"] {
            let dir = TempDir::new("enc");
            let path = dir.copy(file);
            let all = sels(&["top.txt", "big.bin"]);
            let check = |pw| check_password(&path, &all, pw).unwrap();
            assert_eq!(
                check_password(&path, &[], None).unwrap(),
                PasswordStatus::Ready
            );
            assert_eq!(listing(&path).len(), 2);
            let err = read_entry(&path, "top.txt", None).err().unwrap();
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{file}");
            assert_eq!(check(None), PasswordStatus::Required, "{file}");
            assert_eq!(check(Some("nope")), PasswordStatus::Wrong, "{file}");
            assert_eq!(check(None), PasswordStatus::Required, "{file}");
            assert_eq!(check(Some("secret")), PasswordStatus::Ready, "{file}");
            assert_eq!(check(None), PasswordStatus::Ready, "{file}");
            assert_eq!(read_entry(&path, "top.txt", None).unwrap().bytes.len(), 400);
        }
    }

    #[test]
    fn encrypted_file_list_needs_the_right_password() {
        for file in ["enc_names.rar", "rar4_enc_names.rar"] {
            let dir = TempDir::new("hp");
            let path = dir.copy(file);
            let check = |pw| check_password(&path, &[], pw).unwrap();
            let err = list_entries(&path).err().unwrap();
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied, "{file}");
            assert_eq!(check(None), PasswordStatus::Required, "{file}");
            assert_eq!(check(Some("nope")), PasswordStatus::Wrong, "{file}");
            assert_eq!(check(Some("secret")), PasswordStatus::Ready, "{file}");
            assert!(listing(&path).iter().any(|(name, ..)| name == "top.txt"));
            assert_eq!(read_entry(&path, "top.txt", None).unwrap().bytes.len(), 400);
        }
    }

    #[test]
    fn unsafe_names_are_ignored() {
        let path = fixture("unsafe.rar");
        assert_eq!(listing(&path), [("ok.txt".to_string(), false, 2)]);
        let dir = TempDir::new("unsafe");
        let out = dir.0.join("out");
        fs::create_dir(&out).unwrap();
        let names = ["../evil.txt", "evil.txt", "ok.txt"];
        run(&path, &names, &out, ConflictPolicy::Overwrite).unwrap();
        assert_eq!(names_in(&dir.0), ["out"]);
        assert_eq!(names_in(&out), ["ok.txt"]);
    }

    #[test]
    fn extraction_reports_when_nothing_was_selected() {
        let out = TempDir::new("none");
        let path = fixture("plain.rar");
        match run(&path, &["missing.txt"], &out.0, ConflictPolicy::Skip) {
            Err(OpError::Io(err)) => assert_eq!(err.kind(), io::ErrorKind::NotFound),
            _ => panic!("一個項目都沒解出時應回報錯誤"),
        }
        assert!(names_in(&out.0).is_empty());
    }

    /// 封存檔的資料夾與磁碟上的同名檔案衝突：Skip 保留檔案，Overwrite 換成資料夾。
    #[test]
    fn extraction_conflicts_follow_policy() {
        let path = fixture("plain.rar");
        let out = TempDir::new("conflict");
        fs::write(out.0.join("dir"), "a file").unwrap();
        fs::write(out.0.join("top.txt"), "old").unwrap();
        let report = run(&path, &["top.txt"], &out.0, ConflictPolicy::Skip).unwrap();
        assert_eq!((report.copied_files, report.skipped), (0, 1));
        assert_eq!(fs::read_to_string(out.0.join("top.txt")).unwrap(), "old");

        let names = ["top.txt", "dir/"];
        let report = run(&path, &names, &out.0, ConflictPolicy::Overwrite).unwrap();
        assert_eq!((report.copied_files, report.skipped), (2, 0));
        assert_eq!(fs::read(out.0.join(NESTED)).unwrap(), nested_text());
        assert!(out.0.join("dir/empty").is_dir());
        assert_eq!(names_in(&out.0), ["dir", "top.txt"]);
    }

    /// 解壓途中取消或內容損毀時，既有檔案不變，也不留暫存檔。
    #[test]
    fn cancel_and_damage_keep_existing_file() {
        for file in ["plain.rar", "rar4.rar", "solid_ref.rar"] {
            let out = TempDir::new("cancel");
            fs::write(out.0.join("big.bin"), "old").unwrap();
            let cancel = AtomicBool::new(false);
            let result = extract(
                &fixture(file),
                &sels(&["big.bin"]),
                &out.0,
                ConflictPolicy::Overwrite,
                &cancel,
                &mut |p| {
                    if p.bytes_done > 0 {
                        cancel.store(true, Ordering::Relaxed);
                    }
                },
            );
            assert!(matches!(result, Err(OpError::Cancelled(_))), "{file}");
            assert_eq!(names_in(&out.0), ["big.bin"], "{file}");
            assert_eq!(fs::read_to_string(out.0.join("big.bin")).unwrap(), "old");
        }

        let dir = TempDir::new("damage");
        let mut bytes = fs::read(fixture("vol.part1.rar")).unwrap();
        bytes[8000] ^= 0xff;
        let path = dir.0.join("vol.part1.rar");
        fs::write(&path, bytes).unwrap();
        dir.copy("vol.part2.rar");
        dir.copy("vol.part3.rar");
        let out = dir.0.join("out");
        fs::create_dir(&out).unwrap();
        fs::write(out.join("noise.bin"), "old").unwrap();
        let result = run(&path, &["noise.bin"], &out, ConflictPolicy::Overwrite);
        assert!(matches!(result, Err(OpError::Io(_))));
        assert_eq!(names_in(&out), ["noise.bin"]);
        assert_eq!(fs::read_to_string(out.join("noise.bin")).unwrap(), "old");
    }

    #[test]
    fn testing_reports_damage_and_missing_password() {
        let check = |path: &Path| {
            super::super::archive::test_archive_controlled(
                path,
                &AtomicBool::new(false),
                &mut |_| {},
            )
        };
        for file in ["plain.rar", "rar4.rar", "solid_ref.rar"] {
            let report = check(&fixture(file)).ok().unwrap();
            assert!(report.problems.is_empty(), "{file}: {:?}", report.problems);
            assert!(report.files >= 3 && report.bytes > BIG, "{file}");
        }
        let enc_dir = TempDir::new("test_enc");
        let encrypted = enc_dir.copy("enc.rar");
        assert!(matches!(
            check(&encrypted),
            Err(OpError::Io(err)) if err.kind() == io::ErrorKind::PermissionDenied
        ));

        let dir = TempDir::new("test_damage");
        let mut bytes = fs::read(fixture("vol.part1.rar")).unwrap();
        bytes[8000] ^= 0xff;
        let path = dir.0.join("vol.part1.rar");
        fs::write(&path, bytes).unwrap();
        dir.copy("vol.part2.rar");
        dir.copy("vol.part3.rar");
        let report = check(&path).ok().unwrap();
        assert!(!report.problems.is_empty());
        assert_eq!(report.problems[0].0, "noise.bin");
    }
}
