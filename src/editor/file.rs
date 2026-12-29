//! 開啟與存檔：編碼偵測、換行格式、外部變更偵測與安全寫入。

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE};

/// 可編輯的檔案大小上限；整份檔案都要載入記憶體。
const MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Newline {
    Lf,
    CrLf,
    Cr,
}

impl Newline {
    pub(crate) const ALL: [Newline; 3] = [Newline::Lf, Newline::CrLf, Newline::Cr];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Newline::Lf => "\n",
            Newline::CrLf => "\r\n",
            Newline::Cr => "\r",
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Newline::Lf => "LF",
            Newline::CrLf => "CRLF",
            Newline::Cr => "CR",
        }
    }
}

/// 檔案的儲存格式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Format {
    pub(crate) encoding: &'static Encoding,
    pub(crate) bom: bool,
    pub(crate) newline: Newline,
}

pub(crate) struct Loaded {
    pub(crate) text: String,
    pub(crate) format: Format,
    /// 同一個檔案混用多種換行，存檔時會統一。
    pub(crate) mixed_newlines: bool,
    /// 有無法解碼的位元組；直接存檔會遺失資料。
    pub(crate) decode_errors: bool,
    pub(crate) stamp: Option<Stamp>,
}

/// 用來判斷檔案是否被其他程式改過。
pub(crate) type Stamp = (Option<SystemTime>, u64);

pub(crate) fn stamp(path: &Path) -> Option<Stamp> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.modified().ok(), meta.len()))
}

/// 讀取檔案；`encoding` 為 `None` 時自動偵測。
pub(crate) fn load(path: &Path, encoding: Option<&'static Encoding>) -> Result<Loaded, String> {
    // 先記下時間再讀內容：讀取期間若檔案被改，存檔前仍會發現。
    let stamp = stamp(path);
    let meta = fs::metadata(path).map_err(|err| err.to_string())?;
    if !meta.is_file() {
        return Err(tr!("This is not a regular file.").to_string());
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(tr!(
            "The file is too large for the built-in editor (limit {} MB).",
            MAX_FILE_BYTES >> 20
        ));
    }
    let bytes = fs::read(path).map_err(|err| err.to_string())?;
    let (encoding, bom) = match (encoding, Encoding::for_bom(&bytes)) {
        (Some(picked), Some((found, _))) => (picked, picked == found),
        (Some(picked), None) => (picked, false),
        (None, Some((found, _))) => (found, true),
        (None, None) => (detect(&bytes), false),
    };
    if encoding != UTF_16LE && encoding != UTF_16BE && bytes.contains(&0) {
        return Err(
            tr!("This looks like a binary file, so it was not opened for editing.").to_string(),
        );
    }
    let body = &bytes[if bom { bom_bytes(encoding).len() } else { 0 }..];
    let (text, decode_errors) = encoding.decode_without_bom_handling(body);
    let (newline, mixed_newlines) = detect_newline(&text);
    Ok(Loaded {
        text: text.into_owned(),
        format: Format {
            encoding,
            bom,
            newline,
        },
        mixed_newlines,
        decode_errors,
        stamp,
    })
}

/// 猜測沒有 BOM 的文字編碼。
pub(crate) fn detect(bytes: &[u8]) -> &'static Encoding {
    let sample = &bytes[..bytes.len().min(64 * 1024)];
    if let Some(utf16) = guess_utf16(sample) {
        return utf16;
    }
    if std::str::from_utf8(bytes).is_ok() {
        return UTF_8;
    }
    let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Allow);
    detector.feed(bytes, true);
    detector.guess(None, chardetng::Utf8Detection::Deny)
}

/// 沒有 BOM 的 UTF-16：英數字會讓零固定出現在奇數或偶數位置。
fn guess_utf16(sample: &[u8]) -> Option<&'static Encoding> {
    let pairs = sample.len() / 2;
    let zeros = |skip: usize| {
        sample
            .iter()
            .skip(skip)
            .step_by(2)
            .filter(|b| **b == 0)
            .count()
    };
    let (even, odd) = (zeros(0), zeros(1));
    if pairs < 2 {
        None
    } else if odd * 10 > pairs * 4 && even * 50 < pairs {
        Some(UTF_16LE)
    } else if even * 10 > pairs * 4 && odd * 50 < pairs {
        Some(UTF_16BE)
    } else {
        None
    }
}

/// 出現最多的換行格式，以及是否混用。
fn detect_newline(text: &str) -> (Newline, bool) {
    let crlf = text.matches("\r\n").count();
    let lf = text.matches('\n').count() - crlf;
    let cr = text.matches('\r').count() - crlf;
    let mixed = [crlf, lf, cr].iter().filter(|n| **n > 0).count() > 1;
    let newline = if crlf + lf + cr == 0 {
        if cfg!(windows) {
            Newline::CrLf
        } else {
            Newline::Lf
        }
    } else if crlf >= lf && crlf >= cr {
        Newline::CrLf
    } else if lf >= cr {
        Newline::Lf
    } else {
        Newline::Cr
    };
    (newline, mixed)
}

fn bom_bytes(encoding: &'static Encoding) -> &'static [u8] {
    if encoding == UTF_8 {
        b"\xEF\xBB\xBF"
    } else if encoding == UTF_16LE {
        b"\xFF\xFE"
    } else if encoding == UTF_16BE {
        b"\xFE\xFF"
    } else {
        b""
    }
}

/// 轉成要寫入的位元組；有字元無法以該編碼表示時回傳錯誤，不會默默寫入替代文字。
fn encode(text: &str, format: Format) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(text.len() + 3);
    if format.bom {
        out.extend_from_slice(bom_bytes(format.encoding));
    }
    if format.encoding == UTF_16LE {
        out.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    } else if format.encoding == UTF_16BE {
        out.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
    } else {
        let (bytes, _, failed) = format.encoding.encode(text);
        if failed {
            let mut buf = [0; 4];
            let bad = text
                .chars()
                .find(|c| format.encoding.encode(c.encode_utf8(&mut buf)).2)
                .unwrap_or_default();
            return Err(tr!(
                "{} cannot represent the character \"{}\". Choose another encoding, then save again.",
                format.encoding.name(),
                bad
            ));
        }
        out.extend_from_slice(&bytes);
    }
    Ok(out)
}

/// 編碼並寫入，回傳新的時間戳記。失敗時原檔不變。
pub(crate) fn save(path: &Path, text: &str, format: Format) -> Result<Option<Stamp>, String> {
    let bytes = encode(text, format)?;
    write(path, &bytes).map_err(|err| tr!("Cannot save the file: {}", err))?;
    Ok(stamp(path))
}

fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    // 寫到連結指向的檔案，不把連結本身換成一般檔案。
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let meta = fs::metadata(&target).ok();
    if meta.as_ref().is_some_and(|m| m.permissions().readonly()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            tr!("the file is read-only"),
        ));
    }
    let Some(meta) = meta else {
        return write_new(fs::File::create(&target)?, bytes);
    };
    // 換檔會讓硬連結脫離，擁有者不同時也會改變擁有者；這兩種情況只能就地寫入。
    if !replaceable(&meta) {
        return write_new(fs::File::create(&target)?, bytes);
    }
    let temp = temp_path(&target);
    // 先複製再覆寫內容，權限與延伸屬性才會保留。
    match fs::copy(&target, &temp) {
        Ok(_) => {}
        // 資料夾不可寫入但檔案可以。
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            let _ = fs::remove_file(&temp);
            return write_new(fs::File::create(&target)?, bytes);
        }
        Err(err) => {
            let _ = fs::remove_file(&temp);
            return Err(err);
        }
    }
    let result = fs::File::create(&temp)
        .and_then(|file| write_new(file, bytes))
        .and_then(|()| fs::rename(&temp, &target));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn write_new(mut file: fs::File, bytes: &[u8]) -> io::Result<()> {
    file.write_all(bytes)?;
    file.sync_all()
}

fn temp_path(target: &Path) -> PathBuf {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    target.with_file_name(format!(".{name}.{}.tmp", std::process::id()))
}

#[cfg(unix)]
fn replaceable(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.nlink() == 1 && meta.uid() == unsafe { libc::geteuid() }
}

#[cfg(not(unix))]
fn replaceable(_: &fs::Metadata) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use encoding_rs::{BIG5, SHIFT_JIS};

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rsc_editor_{}_{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn every_format_round_trips_byte_for_byte() {
        let dir = temp_dir("formats");
        let path = dir.join("a.txt");
        let text = "這是一段用來測試編碼偵測的繁體中文文字。\nabc 123\n";
        for (encoding, bom) in [
            (UTF_8, false),
            (UTF_8, true),
            (UTF_16LE, true),
            (UTF_16BE, true),
            (BIG5, false),
        ] {
            for newline in Newline::ALL {
                let format = Format {
                    encoding,
                    bom,
                    newline,
                };
                let bytes = encode(&text.replace('\n', newline.as_str()), format).unwrap();
                fs::write(&path, &bytes).unwrap();
                let loaded = load(&path, None).unwrap();
                assert_eq!(loaded.format, format);
                assert!(!loaded.decode_errors && !loaded.mixed_newlines);
                let buffer = super::super::buffer::Buffer::new(&loaded.text);
                save(
                    &path,
                    &buffer.text(loaded.format.newline.as_str()),
                    loaded.format,
                )
                .unwrap();
                assert_eq!(fs::read(&path).unwrap(), bytes, "{format:?}");
            }
        }
        // 自動偵測不對時可以指定編碼重新解碼。
        fs::write(&path, SHIFT_JIS.encode("テスト").0).unwrap();
        assert_eq!(load(&path, Some(SHIFT_JIS)).unwrap().text, "テスト");
        assert!(load(&path, Some(UTF_8)).unwrap().decode_errors);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unsafe_saves_are_refused_and_keep_the_file() {
        let dir = temp_dir("refuse");
        let path = dir.join("a.txt");
        fs::write(&path, "old").unwrap();
        let format = Format {
            encoding: BIG5,
            bom: false,
            newline: Newline::Lf,
        };
        let err = save(&path, "中文 \u{1F600}", format).unwrap_err();
        assert!(err.contains('\u{1F600}'), "{err}");
        assert_eq!(fs::read(&path).unwrap(), b"old");

        fs::write(dir.join("b.bin"), b"a\0b\0\0\xFF\x01").unwrap();
        assert!(load(&dir.join("b.bin"), None).is_err());
        assert!(load(&dir, None).is_err());
        fs::write(&path, "a\r\nb\nc\n").unwrap();
        let loaded = load(&path, None).unwrap();
        assert!(loaded.mixed_newlines);
        assert_eq!(loaded.format.newline, Newline::Lf);

        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&path, perms.clone()).unwrap();
        let utf8 = Format {
            encoding: UTF_8,
            ..format
        };
        assert!(save(&path, "new", utf8).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"a\r\nb\nc\n");
        // 復原權限，Windows 才刪得掉。
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(&path, perms).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn saving_keeps_links_and_permissions() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
        let dir = temp_dir("links");
        let (path, soft, hard) = (dir.join("a.sh"), dir.join("soft"), dir.join("hard"));
        fs::write(&path, "old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o750)).unwrap();
        symlink(&path, &soft).unwrap();
        let format = Format {
            encoding: UTF_8,
            bom: false,
            newline: Newline::Lf,
        };
        save(&soft, "one", format).unwrap();
        assert!(fs::symlink_metadata(&soft).unwrap().is_symlink());
        assert_eq!(fs::read(&path).unwrap(), b"one");
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o750);
        fs::hard_link(&path, &hard).unwrap();
        save(&path, "two", format).unwrap();
        assert_eq!(fs::read(&hard).unwrap(), b"two");
        // 不留下暫存檔。
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 3);
        let _ = fs::remove_dir_all(&dir);
    }
}
