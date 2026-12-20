//! 系統字型列舉與 TrueType / OpenType `name` 表解析。
//!
//! 設定畫面要讓使用者挑選「字型名稱」、「字型大小」與「粗體」，因此需要：
//!
//! 1. 列出已安裝的字型家族名稱（例如 `Microsoft JhengHei`）。
//! 2. 由家族名稱找到對應的字型檔，才能把字型載入到 egui。
//! 3. 辨識同一家族的不同字重（Regular / Bold），讓粗體選項能換到粗體字型檔。
//!
//! 這裡刻意不引入外部 crate：直接解析 sfnt（TrueType / OpenType / TrueType
//! Collection）檔案的 `name` 表，取出 nameID 1（Font Family）、nameID 16
//! （Typographic Family）與 nameID 2（Font Subfamily）。只讀取需要的區段，
//! 不會把整個字型檔載入記憶體。

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// 一個已安裝的字型檔：家族名稱、字重名稱與檔案路徑。
///
/// 同一家族的不同字重（Regular / Bold / Italic）家族名稱相同，但 `subfamily`
/// 不同（`Bold`、`Italic` …），因此清單裡會同時保留，用來做粗體切換。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontEntry {
    /// 字型家族名稱，例如 `Consolas`。
    pub family: String,
    /// 字重名稱（nameID 2），例如 `Regular`、`Bold`；部分字型沒有此資料。
    pub subfamily: String,
    /// 字型檔路徑，例如 `C:\Windows\Fonts\consola.ttf`。
    pub path: PathBuf,
}

/// 字型檔的名稱資訊：家族名稱與字重名稱。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontNames {
    pub family: String,
    pub subfamily: String,
}

/// 可能含有字型檔的目錄：系統字型目錄 + 使用者自己的字型目錄。
pub fn font_directories() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(windir) = std::env::var_os("WINDIR") {
        dirs.push(PathBuf::from(windir).join("Fonts"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(
            PathBuf::from(local)
                .join("Microsoft")
                .join("Windows")
                .join("Fonts"),
        );
    }
    if cfg!(target_os = "macos") {
        dirs.push(PathBuf::from("/System/Library/Fonts"));
        dirs.push(PathBuf::from("/System/Library/Fonts/Supplemental"));
        dirs.push(PathBuf::from("/Library/Fonts"));
        if let Some(home) = std::env::var_os("HOME") {
            dirs.push(PathBuf::from(home).join("Library").join("Fonts"));
        }
    } else if cfg!(unix) {
        dirs.push(PathBuf::from("/usr/share/fonts"));
        dirs.push(PathBuf::from("/usr/local/share/fonts"));
        if let Some(home) = std::env::var_os("HOME") {
            dirs.push(PathBuf::from(home).join(".local/share/fonts"));
        }
    }
    dirs
}

/// 副檔名是否為字型檔。
fn is_font_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let ext = ext.to_ascii_lowercase();
    ext == "ttf" || ext == "otf" || ext == "ttc"
}

/// 子目錄最多往下掃幾層（Linux 字型多半在 `/usr/share/fonts/truetype/<family>/`）。
const MAX_FONT_DIR_DEPTH: usize = 6;

/// 掃描一個目錄（含子目錄，不跟隨連結目錄以免循環），回傳其中所有可解析出名稱的字型
/// （同一家族的不同字重都保留）。
pub fn scan_font_directory(dir: &Path) -> Vec<FontEntry> {
    let mut out = Vec::new();
    scan_font_directory_into(dir, 0, &mut out);
    out
}

fn scan_font_directory_into(dir: &Path, depth: usize, out: &mut Vec<FontEntry>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            if depth < MAX_FONT_DIR_DEPTH {
                scan_font_directory_into(&path, depth + 1, out);
            }
            continue;
        }
        if !is_font_file(&path) {
            continue;
        }
        let Some(names) = font_names_from_font_file(&path) else {
            continue;
        };
        out.push(FontEntry {
            family: names.family,
            subfamily: names.subfamily,
            path,
        });
    }
}

/// 列出所有已安裝的字型（含同一家族的不同字重，依家族與字重排序）。
pub fn installed_fonts() -> Vec<FontEntry> {
    let mut all = Vec::new();
    for dir in font_directories() {
        all.extend(scan_font_directory(&dir));
    }
    all.sort_by(|a, b| {
        a.family
            .to_lowercase()
            .cmp(&b.family.to_lowercase())
            .then_with(|| a.subfamily.to_lowercase().cmp(&b.subfamily.to_lowercase()))
            .then_with(|| a.path.cmp(&b.path))
    });
    // 子目錄遞迴後，同時列出的父子目錄（如 macOS 的 Supplemental）會重複。
    all.dedup_by(|a, b| a.path == b.path);
    all
}

/// 家族名稱清單（去重後排序），供設定畫面的下拉選單使用。
pub fn family_names(fonts: &[FontEntry]) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut names: Vec<String> = Vec::new();
    for entry in fonts {
        if seen.insert(entry.family.to_lowercase()) {
            names.push(entry.family.clone());
        }
    }
    names.sort_by_key(|name| name.to_lowercase());
    names
}

/// 是否為一般字重（Regular / Normal / Book / 空）。
fn is_regular(subfamily: &str) -> bool {
    let sub = subfamily.trim().to_lowercase();
    sub.is_empty() || sub == "regular" || sub == "normal" || sub == "book" || sub == "roman"
}

/// 是否為粗體字重。
fn is_bold(subfamily: &str) -> bool {
    subfamily.trim().to_lowercase().contains("bold")
}

/// 是否為斜體（Italic / Oblique）字型。
fn is_italic(subfamily: &str) -> bool {
    let sub = subfamily.trim().to_lowercase();
    sub.contains("italic") || sub.contains("oblique")
}

/// 由家族名稱找到一般字重的字型檔（不分大小寫）。
///
/// 找不到一般字重時回退到該家族的第一個字型檔。
pub fn find_font_file<'a>(fonts: &'a [FontEntry], family: &str) -> Option<&'a FontEntry> {
    let key = family.trim().to_lowercase();
    let same_family = fonts
        .iter()
        .filter(|entry| entry.family.to_lowercase() == key);
    same_family
        .clone()
        .find(|entry| is_regular(&entry.subfamily))
        .or_else(|| same_family.into_iter().next())
}

/// 由家族名稱精準匹配指定粗體／斜體組合的字型檔（不分大小寫）。
pub fn find_style_variant<'a>(
    fonts: &'a [FontEntry],
    family: &str,
    bold: bool,
    italic: bool,
) -> Option<&'a FontEntry> {
    let key = family.trim().to_lowercase();
    let same_family = fonts
        .iter()
        .filter(|entry| entry.family.to_lowercase() == key);
    match (bold, italic) {
        (false, false) => find_font_file(fonts, family),
        (true, false) => same_family
            .clone()
            .find(|e| is_bold(&e.subfamily) && !is_italic(&e.subfamily))
            .or_else(|| same_family.into_iter().find(|e| is_bold(&e.subfamily))),
        (false, true) => same_family
            .clone()
            .find(|e| is_italic(&e.subfamily) && !is_bold(&e.subfamily))
            .or_else(|| same_family.into_iter().find(|e| is_italic(&e.subfamily))),
        (true, true) => same_family
            .into_iter()
            .find(|e| is_bold(&e.subfamily) && is_italic(&e.subfamily)),
    }
}

/// 由家族名稱找到粗體字重的字型檔（不分大小寫）。
pub fn find_bold_variant<'a>(fonts: &'a [FontEntry], family: &str) -> Option<&'a FontEntry> {
    find_style_variant(fonts, family, true, false)
}

/// 讀取字型檔內容。
pub fn read_font_file(path: &Path) -> std::io::Result<Vec<u8>> {
    fs::read(path)
}

/// 從字型檔讀出家族名稱與字重名稱；只讀取必要的區段（檔頭、表格目錄、`name` 表）。
pub fn font_names_from_font_file(path: &Path) -> Option<FontNames> {
    let mut file = File::open(path).ok()?;
    let mut header = [0u8; 16];
    file.read_exact(&mut header).ok()?;

    // TrueType Collection（ttcf）的第一個字型偏移在 12..16；一般字型則從 0 開始。
    let base = if &header[0..4] == b"ttcf" {
        u32::from_be_bytes([header[12], header[13], header[14], header[15]]) as usize
    } else {
        0
    };

    file.seek(SeekFrom::Start(base.checked_add(4)? as u64))
        .ok()?;
    let mut count_bytes = [0u8; 2];
    file.read_exact(&mut count_bytes).ok()?;
    let num_tables = u16::from_be_bytes(count_bytes) as usize;

    let mut directory = vec![0u8; num_tables.checked_mul(16)?];
    file.seek(SeekFrom::Start(base.checked_add(12)? as u64))
        .ok()?;
    file.read_exact(&mut directory).ok()?;

    let (offset, length) = find_name_table(&directory)?;
    // `name` 表只有字串紀錄，正常情況下是幾 KB；上限避免讀入異常檔案。
    if length > 1 << 20 {
        return None;
    }
    let mut table = vec![0u8; length];
    file.seek(SeekFrom::Start(offset as u64)).ok()?;
    file.read_exact(&mut table).ok()?;
    parse_name_table(&table)
}

/// 從記憶體中的字型資料解析家族名稱與字重名稱（測試與備援路徑使用）。
pub fn font_names_from_font_bytes(data: &[u8]) -> Option<FontNames> {
    let base = if data.len() >= 16 && &data[0..4] == b"ttcf" {
        u32::from_be_bytes(data[12..16].try_into().ok()?) as usize
    } else {
        0
    };
    let num_tables = u16::from_be_bytes(
        data.get(base.checked_add(4)?..base.checked_add(6)?)?
            .try_into()
            .ok()?,
    ) as usize;
    let dir_start = base.checked_add(12)?;
    let directory = data.get(dir_start..dir_start.checked_add(num_tables.checked_mul(16)?)?)?;
    let (offset, length) = find_name_table(directory)?;
    let table = data.get(offset..offset.checked_add(length)?)?;
    parse_name_table(table)
}

/// 只取家族名稱（便利函式）。
pub fn family_from_font_bytes(data: &[u8]) -> Option<String> {
    font_names_from_font_bytes(data).map(|names| names.family)
}

/// 在 sfnt 表格目錄中找出 `name` 表的 (offset, length)。
fn find_name_table(directory: &[u8]) -> Option<(usize, usize)> {
    for record in directory.as_chunks::<16>().0 {
        if &record[0..4] == b"name" {
            let offset = u32::from_be_bytes(record[8..12].try_into().ok()?) as usize;
            let length = u32::from_be_bytes(record[12..16].try_into().ok()?) as usize;
            return Some((offset, length));
        }
    }
    None
}

/// 解析 `name` 表，挑出家族名稱與字重名稱。
///
/// 家族名稱優先順序：Windows 平台的英文（languageID 0x0409）nameID 16
/// （Typographic Family）> nameID 1（Font Family），其次是其他語系與平台。
fn parse_name_table(table: &[u8]) -> Option<FontNames> {
    if table.len() < 6 {
        return None;
    }
    let count = u16::from_be_bytes(table[2..4].try_into().ok()?) as usize;
    let string_offset = u16::from_be_bytes(table[4..6].try_into().ok()?) as usize;

    // 家族名稱候選（nameID 1 / 16）與字重名稱候選（nameID 2）。
    let mut family: Option<(u8, String)> = None;
    let mut subfamily: Option<(u8, String)> = None;

    for index in 0..count {
        let record = table.get(6 + index * 12..6 + index * 12 + 12)?;
        let platform = u16::from_be_bytes(record[0..2].try_into().ok()?);
        let language = u16::from_be_bytes(record[4..6].try_into().ok()?);
        let name_id = u16::from_be_bytes(record[6..8].try_into().ok()?);
        let length = u16::from_be_bytes(record[8..10].try_into().ok()?) as usize;
        let offset = u16::from_be_bytes(record[10..12].try_into().ok()?) as usize;

        // 只在意家族名稱與字重名稱。
        let is_family = name_id == 1 || name_id == 16;
        if !is_family && name_id != 2 {
            continue;
        }
        let start = string_offset.checked_add(offset)?;
        let bytes = table.get(start..start + length)?;
        let text = decode_name(platform, bytes).trim().to_string();
        if text.is_empty() {
            continue;
        }

        let score = name_score(platform, language, name_id);
        if is_family {
            if family.as_ref().is_none_or(|(prev, _)| score > *prev) {
                family = Some((score, text));
            }
        } else if subfamily.as_ref().is_none_or(|(prev, _)| score > *prev) {
            subfamily = Some((score, text));
        }
    }

    let (score, family) = family?;
    let subfamily = subfamily.map(|(_, text)| text).unwrap_or_default();
    let _ = score;
    Some(FontNames { family, subfamily })
}

/// 名稱的挑選分數：分數越高越優先。
fn name_score(platform: u16, language: u16, name_id: u16) -> u8 {
    let platform_score = match platform {
        3 => 40, // Windows
        0 => 20, // Unicode
        1 => 10, // Macintosh
        _ => 0,
    };
    let language_score = if platform == 3 && language == 0x0409 {
        8
    } else {
        0
    };
    // Typographic Family 通常比 Font Family 更精確（例如 "MS Gothic" 家族）。
    let id_score = match name_id {
        16 => 2,
        2 => 2,
        _ => 1,
    };
    platform_score + language_score + id_score
}

/// 依平台解碼字串：Windows / Unicode 平台用 UTF-16BE，Macintosh 用 Latin-1。
fn decode_name(platform: u16, bytes: &[u8]) -> String {
    match platform {
        3 | 0 => {
            let units: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|chunk| u16::from_be_bytes([chunk[0], chunk[1]]))
                .collect();
            String::from_utf16_lossy(&units)
        }
        _ => bytes.iter().map(|&byte| byte as char).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 產生一份最小可用的 sfnt 檔案：檔頭 + 表格目錄 + `name` 表。
    ///
    /// 只用於測試解析器，並非真正的字型。
    fn fake_font(family: &str, subfamily: &str) -> Vec<u8> {
        let utf16 = |text: &str| -> Vec<u8> {
            text.encode_utf16()
                .flat_map(|unit| unit.to_be_bytes())
                .collect()
        };
        let family_bytes = utf16(family);
        let subfamily_bytes = utf16(subfamily);

        // name 表：format、count、stringOffset，兩筆 name record（家族 + 字重）。
        let mut table = Vec::new();
        table.extend_from_slice(&0u16.to_be_bytes()); // format
        table.extend_from_slice(&2u16.to_be_bytes()); // count
        table.extend_from_slice(&(6u16 + 12 * 2).to_be_bytes()); // stringOffset
        // 紀錄一：Font Family（nameID 1）
        table.extend_from_slice(&3u16.to_be_bytes()); // platformID: Windows
        table.extend_from_slice(&1u16.to_be_bytes()); // encodingID: UCS-2
        table.extend_from_slice(&0x0409u16.to_be_bytes()); // languageID: en-US
        table.extend_from_slice(&1u16.to_be_bytes()); // nameID: Font Family
        table.extend_from_slice(&(family_bytes.len() as u16).to_be_bytes());
        table.extend_from_slice(&0u16.to_be_bytes()); // offset
        // 紀錄二：Font Subfamily（nameID 2）
        table.extend_from_slice(&3u16.to_be_bytes());
        table.extend_from_slice(&1u16.to_be_bytes());
        table.extend_from_slice(&0x0409u16.to_be_bytes());
        table.extend_from_slice(&2u16.to_be_bytes()); // nameID: Font Subfamily
        table.extend_from_slice(&(subfamily_bytes.len() as u16).to_be_bytes());
        table.extend_from_slice(&(family_bytes.len() as u16).to_be_bytes()); // offset
        table.extend_from_slice(&family_bytes);
        table.extend_from_slice(&subfamily_bytes);

        let header_len = 12usize;
        let dir_len = 16usize;
        let table_offset = header_len + dir_len;

        let mut data = Vec::new();
        data.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // sfnt version
        data.extend_from_slice(&1u16.to_be_bytes()); // numTables
        data.extend_from_slice(&0u16.to_be_bytes()); // searchRange
        data.extend_from_slice(&0u16.to_be_bytes()); // entrySelector
        data.extend_from_slice(&0u16.to_be_bytes()); // rangeShift
        data.extend_from_slice(b"name"); // table tag
        data.extend_from_slice(&0u32.to_be_bytes()); // checksum
        data.extend_from_slice(&(table_offset as u32).to_be_bytes());
        data.extend_from_slice(&(table.len() as u32).to_be_bytes());
        data.extend_from_slice(&table);
        data
    }

    #[test]
    fn reads_family_and_subfamily_from_font_bytes() {
        let data = fake_font("Fake Family", "Bold");
        let names = font_names_from_font_bytes(&data).unwrap();
        assert_eq!(names.family, "Fake Family");
        assert_eq!(names.subfamily, "Bold");
    }

    #[test]
    fn ignores_garbage_and_truncated_data() {
        assert!(font_names_from_font_bytes(b"not a font at all").is_none());
        assert!(font_names_from_font_bytes(&[]).is_none());
        let mut truncated = fake_font("Fake Family", "Regular");
        truncated.truncate(20);
        assert!(font_names_from_font_bytes(&truncated).is_none());
    }

    #[test]
    fn scans_directory_and_finds_font_file() {
        let root = temp_root("fonts");
        let regular = root.join("Fake.ttf");
        let bold = root.join("FakeBold.ttf");
        let italic = root.join("FakeItalic.ttf");
        let bold_italic = root.join("FakeBoldItalic.ttf");
        std::fs::write(&regular, fake_font("Fake Family", "Regular")).unwrap();
        std::fs::write(&bold, fake_font("Fake Family", "Bold")).unwrap();
        std::fs::write(&italic, fake_font("Fake Family", "Italic")).unwrap();
        std::fs::write(&bold_italic, fake_font("Fake Family", "Bold Italic")).unwrap();
        // 副檔名不是字型，應該被忽略。
        std::fs::write(root.join("readme.txt"), b"hello").unwrap();

        let entries = scan_font_directory(&root);
        assert_eq!(entries.len(), 4);
        // 家族名稱去重後只剩一個，但粗體與斜體仍要能精準找到。
        assert_eq!(family_names(&entries), vec!["Fake Family".to_string()]);
        assert_eq!(
            find_font_file(&entries, "fake family").map(|e| e.path.clone()),
            Some(regular.clone())
        );
        assert_eq!(
            find_bold_variant(&entries, "Fake Family").map(|e| e.path.clone()),
            Some(bold.clone())
        );
        assert_eq!(
            find_style_variant(&entries, "Fake Family", false, true).map(|e| e.path.clone()),
            Some(italic.clone())
        );
        assert_eq!(
            find_style_variant(&entries, "Fake Family", true, true).map(|e| e.path.clone()),
            Some(bold_italic.clone())
        );
        assert!(find_bold_variant(&entries, "Missing Font").is_none());

        std::fs::remove_dir_all(&root).ok();
    }

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "rscommander_fonts_{}_{}_{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }
}
