//! 內建文字／十六進位檢視器核心（供 F3 獨立 Lister 視窗與 Quick View 共用）。

use std::fs::File;
use std::io::{ErrorKind, Read};
use std::ops::Range;
use std::path::Path;

use encoding_rs::Encoding;

pub const MAX_HEX_BYTES: usize = 64 * 1024;

/// 讀取檔案前綴位元組的結果（附帶原始檔案完整大小，供判斷是否截斷）。
#[derive(Clone, Debug)]
pub struct LoadedPrefix {
    pub bytes: Vec<u8>,
    pub file_size: u64,
}

/// 位元組解碼後的文字內容。
#[derive(Clone, Debug)]
pub struct DecodedText {
    pub text: String,
    pub encoding: &'static str,
    pub truncated: bool,
    pub bytes_read: usize,
}

#[derive(Clone, Debug)]
pub enum ViewerContent {
    Text {
        text: String,
        encoding: &'static str,
        truncated: bool,
        bytes_read: usize,
    },
    Hex {
        lines: Vec<String>,
        truncated: bool,
        file_size: u64,
    },
    Empty,
    Message(String),
}

/// 安全讀取一般檔案的前 `max_bytes` 位元組（拒絕資料夾、FIFO 與裝置檔，遇到 `EINTR` 自動重試）。
pub fn load_file_prefix(path: &Path, max_bytes: usize) -> Result<LoadedPrefix, String> {
    let limit = max_bytes.max(MAX_HEX_BYTES);
    let meta = std::fs::metadata(path).map_err(|err| tr!("Cannot open file: {}", err))?;
    if meta.is_dir() {
        return Err(tr!("This is a folder.").to_string());
    }
    if !meta.is_file() {
        // FIFO、裝置檔等特殊檔案開啟或讀取時可能永遠阻塞。
        return Err(tr!("This is not a regular file.").to_string());
    }
    let file_size = meta.len();
    let mut file = File::open(path).map_err(|err| tr!("Cannot open file: {}", err))?;
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buffer.extend_from_slice(&chunk[..n]);
                if buffer.len() >= limit {
                    buffer.truncate(limit);
                    break;
                }
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(tr!("Read error: {}", err)),
        }
    }
    Ok(LoadedPrefix {
        bytes: buffer,
        file_size,
    })
}

/// 依指定位元組上限讀取檔案供 F3 檢視器／Quick View 顯示。
pub fn load_viewer_with_limit(path: &Path, max_bytes: usize) -> ViewerContent {
    match load_file_prefix(path, max_bytes) {
        Ok(loaded) => content_from_bytes(loaded.bytes, loaded.file_size, None),
        Err(msg) => ViewerContent::Message(msg),
    }
}

/// 偵測位元組序列是否較可能是二進位檔（非 UTF-16 BOM 且前 8 KiB 含 NUL 位元組）。
pub fn is_binary_bytes(buffer: &[u8]) -> bool {
    if buffer.starts_with(&[0xFF, 0xFE]) || buffer.starts_with(&[0xFE, 0xFF]) {
        return false;
    }
    let body = buffer.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(buffer);
    let probe_len = body.len().min(8192);
    body[..probe_len].contains(&0)
}

/// 將位元組強制解碼為可檢視文字（支援 UTF-16 LE/BE、UTF-8 BOM 與 UTF-8 lossy）。
pub fn decode_text_bytes(buffer: &[u8], file_size: u64) -> DecodedText {
    let truncated = file_size > buffer.len() as u64;
    if let Some(rest) = buffer.strip_prefix(&[0xFF, 0xFE]) {
        return DecodedText {
            text: decode_utf16(rest, true),
            encoding: "UTF-16 LE",
            truncated,
            bytes_read: buffer.len(),
        };
    }
    if let Some(rest) = buffer.strip_prefix(&[0xFE, 0xFF]) {
        return DecodedText {
            text: decode_utf16(rest, false),
            encoding: "UTF-16 BE",
            truncated,
            bytes_read: buffer.len(),
        };
    }
    let (body, encoding) = if let Some(rest) = buffer.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        (rest, "UTF-8 (BOM)")
    } else {
        (buffer, tr!("UTF-8 / ANSI (lossy)"))
    };
    DecodedText {
        text: String::from_utf8_lossy(body).into_owned(),
        encoding,
        truncated,
        bytes_read: buffer.len(),
    }
}

/// 檢視器可手動選擇的文字編碼。
pub const TEXT_ENCODINGS: [&Encoding; 10] = [
    encoding_rs::UTF_8,
    encoding_rs::BIG5,
    encoding_rs::GB18030,
    encoding_rs::SHIFT_JIS,
    encoding_rs::EUC_JP,
    encoding_rs::ISO_2022_JP,
    encoding_rs::EUC_KR,
    encoding_rs::WINDOWS_1252,
    encoding_rs::UTF_16LE,
    encoding_rs::UTF_16BE,
];

/// 以指定編碼解碼；無法辨識的位元組顯示為替代字元。
pub fn decode_text_as(buffer: &[u8], file_size: u64, encoding: &'static Encoding) -> DecodedText {
    DecodedText {
        text: encoding.decode_with_bom_removal(buffer).0.into_owned(),
        encoding: encoding.name(),
        truncated: file_size > buffer.len() as u64,
        bytes_read: buffer.len(),
    }
}

/// Build viewer content from a prefix of a file's bytes. `file_size` is the
/// full uncompressed/file size and is used to detect truncation.
/// `encoding` is `None` to use the default decoding.
pub fn content_from_bytes(
    buffer: Vec<u8>,
    file_size: u64,
    encoding: Option<&'static Encoding>,
) -> ViewerContent {
    if buffer.is_empty() && file_size == 0 {
        return ViewerContent::Empty;
    }
    let truncated = file_size > buffer.len() as u64;

    if is_binary_bytes(&buffer) {
        let body = buffer.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&buffer);
        let hex_limit = body.len().min(MAX_HEX_BYTES);
        let lines = hex_dump(&body[..hex_limit]);
        return ViewerContent::Hex {
            lines,
            truncated: truncated || body.len() > MAX_HEX_BYTES,
            file_size,
        };
    }

    let decoded = match encoding {
        Some(encoding) => decode_text_as(&buffer, file_size, encoding),
        None => decode_text_bytes(&buffer, file_size),
    };
    ViewerContent::Text {
        text: decoded.text,
        encoding: decoded.encoding,
        truncated: decoded.truncated,
        bytes_read: decoded.bytes_read,
    }
}

/// 一次掃描建立每行在 `text` 中的位元組區間（去除結尾 `\r\n` 或 `\n`），
/// 供虛擬化捲動以 O(1) 隨機存取任意行。
pub fn line_ranges(text: &str) -> Vec<Range<usize>> {
    if text.is_empty() {
        return Vec::new();
    }
    let bytes = text.as_bytes();
    let mut ranges = Vec::new();
    let mut start = 0usize;
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            let end = if idx > start && bytes[idx - 1] == b'\r' {
                idx - 1
            } else {
                idx
            };
            ranges.push(start..end);
            start = idx + 1;
        }
    }
    if start < bytes.len() {
        let end = if bytes[bytes.len() - 1] == b'\r' {
            bytes.len() - 1
        } else {
            bytes.len()
        };
        ranges.push(start..end);
    }
    ranges
}

/// 搜尋符合關鍵字的行索引（0-based）。
///
/// 不區分大小寫時改在每行小寫複本上比對，不回推原始字串的位元組索引，
/// 避免 Unicode 大小寫轉換改變位元組長度造成切字 panic。
pub fn find_matching_lines(
    text: &str,
    ranges: &[Range<usize>],
    query: &str,
    case_sensitive: bool,
) -> Vec<usize> {
    if query.is_empty() {
        return Vec::new();
    }
    if case_sensitive {
        ranges
            .iter()
            .enumerate()
            .filter_map(|(idx, range)| text[range.clone()].contains(query).then_some(idx))
            .collect()
    } else {
        let needle = query.to_lowercase();
        ranges
            .iter()
            .enumerate()
            .filter_map(|(idx, range)| {
                text[range.clone()]
                    .to_lowercase()
                    .contains(&needle)
                    .then_some(idx)
            })
            .collect()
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
    String::from_utf16_lossy(&units)
}

/// 將位元組轉換為每列 16 位元組的十六進位＋ASCII 檢視行。
pub fn hex_dump(bytes: &[u8]) -> Vec<String> {
    let mut lines = Vec::with_capacity(bytes.len().div_ceil(16));
    for (row, chunk) in bytes.chunks(16).enumerate() {
        let mut hex = String::with_capacity(48);
        for i in 0..16 {
            if let Some(byte) = chunk.get(i) {
                hex.push_str(&format!("{:02X} ", byte));
            } else {
                hex.push_str("   ");
            }
        }
        let mut ascii = String::new();
        for &byte in chunk {
            let ch = if (0x20..=0x7E).contains(&byte) {
                byte as char
            } else {
                '.'
            };
            ascii.push(ch);
        }
        lines.push(format!("{:08X}  {} |{}|", row * 16, hex, ascii));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_file(tag: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "rscommander_viewer_{}_{}_{}.bin",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(bytes).unwrap();
        path
    }

    #[test]
    fn reads_utf8_and_binary() {
        let text_path = temp_file("text", b"hello world\n");
        match load_viewer_with_limit(&text_path, 1024) {
            ViewerContent::Text { text, .. } => assert_eq!(text, "hello world\n"),
            other => panic!("unexpected {other:?}"),
        }
        let bin_path = temp_file("bin", &[0u8, 1, 2, 3, 0, 65]);
        match load_viewer_with_limit(&bin_path, 1024) {
            ViewerContent::Hex { lines, .. } => assert_eq!(lines.len(), 1),
            other => panic!("unexpected {other:?}"),
        }
        let _ = std::fs::remove_file(text_path);
        let _ = std::fs::remove_file(bin_path);
    }

    #[test]
    fn line_ranges_and_find_matches_handle_crlf_and_unicode() {
        assert!(line_ranges("").is_empty());

        let text = "Alpha\r\nBeta 台北\nİstanbul gamma\nALPHA";
        let ranges = line_ranges(text);
        let lines: Vec<&str> = ranges.iter().map(|r| &text[r.clone()]).collect();
        assert_eq!(lines, ["Alpha", "Beta 台北", "İstanbul gamma", "ALPHA"]);

        // 區分大小寫。
        assert_eq!(find_matching_lines(text, &ranges, "Alpha", true), vec![0]);
        // 不區分大小寫（含 Unicode 變長字元 İ，不得 panic）。
        assert_eq!(
            find_matching_lines(text, &ranges, "alpha", false),
            vec![0, 3]
        );
        assert_eq!(find_matching_lines(text, &ranges, "GAMMA", false), vec![2]);
        assert_eq!(find_matching_lines(text, &ranges, "台北", false), vec![1]);
        assert!(find_matching_lines(text, &ranges, "", false).is_empty());
    }

    #[test]
    fn is_binary_bytes_skips_utf16_bom_and_detects_nul() {
        // UTF-16 LE BOM 含 NUL 位元組，不應誤判為二進位。
        assert!(!is_binary_bytes(&[0xFF, 0xFE, b'A', 0x00, b'B', 0x00]));
        assert!(!is_binary_bytes(&[0xFE, 0xFF, 0x00, b'A', 0x00, b'B']));
        // 一般 NUL 位元組應判為二進位。
        assert!(is_binary_bytes(b"abc\0def"));
        assert!(!is_binary_bytes(b"\xEF\xBB\xBFhello utf8"));
    }
}
