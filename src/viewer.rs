//! Simple built-in text / hex viewer used by F3.

use std::fs::File;
use std::io::Read;
use std::path::Path;

pub const MAX_TEXT_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_HEX_BYTES: usize = 64 * 1024;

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

pub fn load_viewer(path: &Path) -> ViewerContent {
    load_viewer_with_limit(path, MAX_TEXT_BYTES)
}

/// 依指定位元組上限讀取檔案供 F3 檢視器／Quick View 顯示。
pub fn load_viewer_with_limit(path: &Path, max_bytes: usize) -> ViewerContent {
    let limit = max_bytes.max(64 * 1024);
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(err) => return ViewerContent::Message(tr!("Cannot open file: {}", err)),
    };
    if meta.is_dir() {
        return ViewerContent::Message(tr!("This is a folder.").to_string());
    }
    if !meta.is_file() {
        // FIFO、裝置檔等特殊檔案開啟或讀取時可能永遠阻塞。
        return ViewerContent::Message(tr!("This is not a regular file.").to_string());
    }
    let file_size = meta.len();
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(err) => return ViewerContent::Message(tr!("Cannot open file: {}", err)),
    };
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
            Err(err) => return ViewerContent::Message(tr!("Read error: {}", err)),
        }
    }
    content_from_bytes(buffer, file_size)
}

/// Build viewer content from a prefix of a file's bytes. `file_size` is the
/// full uncompressed/file size and is used to detect truncation.
pub fn content_from_bytes(buffer: Vec<u8>, file_size: u64) -> ViewerContent {
    if buffer.is_empty() && file_size == 0 {
        return ViewerContent::Empty;
    }
    let truncated = file_size > buffer.len() as u64;

    // BOM based UTF-16 decoding.
    if buffer.starts_with(&[0xFF, 0xFE]) {
        let text = decode_utf16(&buffer[2..], true);
        return ViewerContent::Text {
            text,
            encoding: "UTF-16 LE",
            truncated,
            bytes_read: buffer.len(),
        };
    }
    if buffer.starts_with(&[0xFE, 0xFF]) {
        let text = decode_utf16(&buffer[2..], false);
        return ViewerContent::Text {
            text,
            encoding: "UTF-16 BE",
            truncated,
            bytes_read: buffer.len(),
        };
    }
    let (body, encoding) = if buffer.starts_with(&[0xEF, 0xBB, 0xBF]) {
        (&buffer[3..], "UTF-8 (BOM)")
    } else {
        (&buffer[..], tr!("UTF-8 / ANSI (lossy)"))
    };

    // Binary detection: NUL byte in the first 8 KiB (after BOM).
    let probe_len = body.len().min(8192);
    let binary = body[..probe_len].contains(&0);
    if binary {
        let hex_limit = body.len().min(MAX_HEX_BYTES);
        let lines = hex_dump(&body[..hex_limit]);
        return ViewerContent::Hex {
            lines,
            truncated: truncated || body.len() > MAX_HEX_BYTES,
            file_size,
        };
    }

    ViewerContent::Text {
        text: String::from_utf8_lossy(body).into_owned(),
        encoding,
        truncated,
        bytes_read: buffer.len(),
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

fn hex_dump(bytes: &[u8]) -> Vec<String> {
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
        match load_viewer(&text_path) {
            ViewerContent::Text { text, .. } => assert_eq!(text, "hello world\n"),
            other => panic!("unexpected {other:?}"),
        }
        let bin_path = temp_file("bin", &[0u8, 1, 2, 3, 0, 65]);
        match load_viewer(&bin_path) {
            ViewerContent::Hex { lines, .. } => assert_eq!(lines.len(), 1),
            other => panic!("unexpected {other:?}"),
        }
        let _ = std::fs::remove_file(text_path);
        let _ = std::fs::remove_file(bin_path);
    }
}
