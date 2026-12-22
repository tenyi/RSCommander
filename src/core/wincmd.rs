//! 匯入 Total Commander `wincmd.ini` 的目錄熱清單（`[DirMenu]` 區段）。
//!
//! 只依公開的設定檔慣例解析：`menuN` 為名稱、`cmdN` 為指令、`pathN` 為對面面板路徑；
//! 名稱 `-` 為分隔線、`-名稱` 開始子選單、`--` 結束子選單。

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};

use super::config::HotlistItem;
use crate::i18n::{self, Language};
use crate::viewer::{decode_text_bytes, load_file_prefix};

/// `wincmd.ini` 讀取上限；正常檔案遠小於此值，超過即拒絕而不匯入殘缺內容。
const MAX_INI_BYTES: usize = 4 * 1024 * 1024;
const SECTION: &str = "DirMenu";

/// 匯入結果。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HotlistImport {
    pub items: Vec<HotlistItem>,
    /// 無法對應為本機資料夾而略過的項目數（內部指令、外部程式、虛擬資料夾等）。
    pub unsupported: usize,
}

/// 尋找目前使用者的 `wincmd.ini`：先看 `COMMANDER_INI`，再看 Windows 預設位置。
pub fn default_ini_path() -> Option<PathBuf> {
    let from_env = std::env::var_os("COMMANDER_INI").map(PathBuf::from);
    let standard = std::env::var_os("APPDATA")
        .map(|dir| PathBuf::from(dir).join("GHISLER").join("wincmd.ini"));
    from_env
        .into_iter()
        .chain(standard)
        .find(|path| path.is_file())
}

/// 讀取 `wincmd.ini` 的目錄熱清單；支援以 `RedirectSection` 指向另一個 ini（只跟隨一層）。
pub fn load_hotlist(ini: &Path) -> io::Result<HotlistImport> {
    let env = |name: &str| std::env::var(name).ok();
    let mut section = read_section(ini)?;
    if let Some(target) = section.get("redirectsection") {
        let target = PathBuf::from(expand_env(target, &env));
        let base = ini.parent().unwrap_or(Path::new(""));
        section = read_section(&base.join(target))?;
    }
    Ok(parse_section(&section, &env))
}

fn read_section(path: &Path) -> io::Result<BTreeMap<String, String>> {
    let loaded = load_file_prefix(path, MAX_INI_BYTES)
        .map_err(|err| io::Error::other(format!("{}: {err}", path.display())))?;
    if loaded.file_size > loaded.bytes.len() as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            tr!("The ini file is too large."),
        ));
    }
    section_values(&decode_ini(&loaded.bytes)).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            tr!(
                "No directory hotlist ([DirMenu]) found in {}",
                path.display()
            ),
        )
    })
}

/// 解碼 ini。同一檔案可能混用 ANSI 與 UTF-8（值前帶 BOM），因此逐行判斷；
/// 所有非 UTF-8 的行合併偵測舊版編碼，提升短名稱的準確度。
fn decode_ini(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return decode_text_bytes(bytes, bytes.len() as u64).text;
    }
    let lines: Vec<&[u8]> = bytes.split(|b| *b == b'\n').collect();
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
    for line in lines.iter().filter(|l| std::str::from_utf8(l).is_err()) {
        detector.feed(line, false);
        detector.feed(b"\n", false);
    }
    detector.feed(&[], true);
    let hint: Option<&[u8]> = match i18n::language() {
        Language::TraditionalChinese => Some(b"tw"),
        _ => None,
    };
    let legacy = detector.guess(hint, Utf8Detection::Deny);
    let mut text = String::with_capacity(bytes.len());
    for line in lines {
        match std::str::from_utf8(line) {
            Ok(line) => text.extend(line.chars().filter(|c| *c != '\u{FEFF}')),
            Err(_) => text.push_str(&legacy.decode_without_bom_handling(line).0),
        }
        text.push('\n');
    }
    text
}

/// 取出 `[DirMenu]` 區段（鍵轉小寫）；沒有該區段時回傳 `None`。
fn section_values(text: &str) -> Option<BTreeMap<String, String>> {
    let mut values: Option<BTreeMap<String, String>> = None;
    let mut inside = false;
    for line in text.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            inside = name.trim().eq_ignore_ascii_case(SECTION);
            if inside {
                values.get_or_insert_default();
            }
        } else if inside
            && !line.starts_with(';')
            && let Some((key, value)) = line.split_once('=')
            && let Some(values) = values.as_mut()
        {
            values.insert(key.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    values
}

fn parse_section(
    section: &BTreeMap<String, String>,
    env: &dyn Fn(&str) -> Option<String>,
) -> HotlistImport {
    let mut menus: Vec<(u32, &str)> = section
        .iter()
        .filter_map(|(key, value)| {
            let number = key.strip_prefix("menu")?.parse().ok()?;
            Some((number, value.as_str()))
        })
        .collect();
    menus.sort_unstable_by_key(|(number, _)| *number);

    let mut result = HotlistImport::default();
    let mut groups: Vec<String> = Vec::new();
    for (number, menu) in menus {
        match menu.strip_prefix('-') {
            Some("") => continue,
            Some("-") => {
                groups.pop();
                continue;
            }
            Some(name) => {
                groups.push(strip_accelerator(name));
                continue;
            }
            None => {}
        }
        let command = section.get(&format!("cmd{number}"));
        let Some(path) = command.and_then(|cmd| cd_target(cmd, env)) else {
            result.unsupported += 1;
            continue;
        };
        let target_path = section
            .get(&format!("path{number}"))
            .and_then(|target| local_folder(target.strip_prefix("cd ").unwrap_or(target), env))
            .unwrap_or_default();
        let mut title = groups.clone();
        title.push(strip_accelerator(menu));
        result.items.push(HotlistItem {
            title: title.join(" / "),
            path,
            target_path,
        });
    }
    result
}

/// `cd <資料夾>` 指令的目標；其他指令回傳 `None`。
fn cd_target(command: &str, env: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let (verb, rest) = command.split_once(char::is_whitespace)?;
    verb.eq_ignore_ascii_case("cd")
        .then(|| local_folder(rest, env))
        .flatten()
}

/// 正規化資料夾文字；空值、虛擬資料夾（`::{GUID}`、`\\\外掛`）與 URL 回傳 `None`。
fn local_folder(text: &str, env: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let path = expand_env(text.trim().trim_matches('"'), env);
    let unsupported = path.is_empty()
        || path.starts_with("::")
        || path.starts_with(r"\\\")
        || path.contains("://");
    (!unsupported).then_some(path)
}

/// 移除快速鍵標記 `&`（`&&` 代表文字 `&`）。
fn strip_accelerator(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut chars = name.chars();
    while let Some(c) = chars.next() {
        if c == '&' {
            out.extend(chars.next());
        } else {
            out.push(c);
        }
    }
    out.trim().to_string()
}

/// 展開 `%NAME%`；未定義的變數保留原文。
fn expand_env(text: &str, env: &dyn Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let expanded = after
            .find('%')
            .filter(|end| *end > 0)
            .and_then(|end| env(&after[..end]).map(|value| (value, end)));
        match expanded {
            Some((value, end)) => {
                out.push_str(&value);
                rest = &after[end + 1..];
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> HotlistImport {
        let env = |name: &str| (name == "HOMEDIR").then(|| r"C:\Users\me".to_string());
        parse_section(&section_values(text).unwrap(), &env)
    }

    fn item(title: &str, path: &str, target: &str) -> HotlistItem {
        HotlistItem {
            title: title.to_string(),
            path: path.to_string(),
            target_path: target.to_string(),
        }
    }

    #[test]
    fn parses_submenus_targets_and_skips_unsupported_commands() {
        let result = parse(
            "[Configuration]\r\nmenu1=ignored\r\n[dirmenu]\r\n\
             menu10=Last\r\ncmd10=cd C:\\last\r\n\
             menu1=&Docs && more\r\ncmd1=cd %HOMEDIR%\\docs\r\npath1=D:\\backup\r\n\
             menu2=-\r\nmenu3=-&Work\r\nmenu4=Code\r\ncmd4=CD \"C:\\my code\"\r\n\
             menu5=--\r\nmenu6=Config\r\ncmd6=cm_Config\r\n\
             menu7=Desktop\r\ncmd7=cd ::{GUID}\r\nmenu8=Plugin\r\ncmd8=cd \\\\\\FTP\r\n\
             menu9=Share\r\ncmd9=cd \\\\server\\share\r\n[Other]\r\nmenu11=x\r\ncmd11=cd C:\\x\r\n",
        );
        assert_eq!(
            result.items,
            [
                item("Docs & more", r"C:\Users\me\docs", r"D:\backup"),
                item("Work / Code", r"C:\my code", ""),
                item("Share", r"\\server\share", ""),
                item("Last", r"C:\last", ""),
            ]
        );
        assert_eq!(result.unsupported, 3);
    }

    #[test]
    fn expands_only_known_variables() {
        let env = |name: &str| (name == "A").then(|| "x".to_string());
        assert_eq!(expand_env("%A%/%NOPE%/%A%/100%", &env), "x/%NOPE%/x/100%");
    }

    #[test]
    fn decodes_mixed_ansi_and_utf8_lines() {
        let (big5, _, _) = encoding_rs::BIG5.encode("menu1=工作資料夾與專案文件\r\n");
        let mut bytes = b"[DirMenu]\r\n".to_vec();
        bytes.extend_from_slice(&big5);
        bytes.extend_from_slice("menu2=\u{FEFF}下載\r\n".as_bytes());
        let section = section_values(&decode_ini(&bytes)).unwrap();
        assert_eq!(section["menu1"], "工作資料夾與專案文件");
        assert_eq!(section["menu2"], "下載");
    }

    #[test]
    fn follows_redirect_and_reports_missing_section() {
        let dir = std::env::temp_dir().join(format!("rscommander_wincmd_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ini = dir.join("wincmd.ini");
        std::fs::write(&ini, "[DirMenu]\nRedirectSection=menu.ini\n").unwrap();
        assert!(load_hotlist(&ini).is_err());
        std::fs::write(dir.join("menu.ini"), "[DirMenu]\nmenu1=T\ncmd1=cd /tmp\n").unwrap();
        assert_eq!(load_hotlist(&ini).unwrap().items, [item("T", "/tmp", "")]);
        std::fs::write(&ini, "[Configuration]\n").unwrap();
        assert!(load_hotlist(&ini).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
