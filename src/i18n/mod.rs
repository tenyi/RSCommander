//! 介面多語系。
//!
//! 原始碼裡的英文字串就是翻譯的 key：`tr!("Copy")` 在英文介面直接回傳原字串，
//! 其他語言查內建對照表，查不到時退回英文。帶參數的字串用 `{}` 依序代入，
//! 例如 `tr!("Copied {} file(s)", n)`；譯文必須保留相同數量的 `{}`。
//!
//! 目前語言是全域狀態（背景工作執行緒產生的訊息也要跟著語言走）。

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

mod zh_tw;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Language {
    #[default]
    English,
    TraditionalChinese,
}

impl Language {
    pub const ALL: [Language; 2] = [Language::English, Language::TraditionalChinese];

    /// 寫入設定檔的代碼。
    pub fn code(self) -> &'static str {
        match self {
            Language::English => "en",
            Language::TraditionalChinese => "zh-TW",
        }
    }

    /// 由設定檔代碼取得語言；不認得的代碼回傳 `None`。
    pub fn from_code(code: &str) -> Option<Language> {
        Language::ALL
            .into_iter()
            .find(|lang| lang.code().eq_ignore_ascii_case(code.trim()))
    }

    /// 以該語言本身書寫的名稱（語言選單用）。
    pub fn native_name(self) -> &'static str {
        match self {
            Language::English => "English",
            Language::TraditionalChinese => "繁體中文",
        }
    }

    fn table(self) -> Option<&'static HashMap<&'static str, &'static str>> {
        static ZH_TW: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
        match self {
            Language::English => None,
            Language::TraditionalChinese => {
                Some(ZH_TW.get_or_init(|| zh_tw::ENTRIES.iter().copied().collect()))
            }
        }
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn set_language(lang: Language) {
    let index = Language::ALL.iter().position(|l| *l == lang).unwrap_or(0);
    CURRENT.store(index as u8, Ordering::Relaxed);
}

pub fn language() -> Language {
    Language::ALL
        .get(CURRENT.load(Ordering::Relaxed) as usize)
        .copied()
        .unwrap_or_default()
}

/// 依目前語言翻譯；沒有譯文時回傳原字串。
pub fn tr(text: &'static str) -> &'static str {
    translate(language(), text)
}

/// 英文 key 沿用 Windows 的「Recycle Bin」；macOS 與 Linux 的英文介面改稱「Trash」。
#[cfg(not(windows))]
fn english(text: &'static str) -> &'static str {
    match text {
        "Recycle Bin" => "Trash",
        "Recycling" => "Moving to Trash",
        "Moved {} item(s) to the Recycle Bin" => "Moved {} item(s) to the Trash",
        "{} ({} item(s) already moved to the Recycle Bin)" => {
            "{} ({} item(s) already moved to the Trash)"
        }
        "These items will be moved to the Recycle Bin." => {
            "These items will be moved to the Trash."
        }
        _ => text,
    }
}

#[cfg(windows)]
fn english(text: &'static str) -> &'static str {
    text
}

/// 依指定語言翻譯（不讀全域狀態，方便測試）。
pub fn translate(lang: Language, text: &'static str) -> &'static str {
    lang.table()
        .and_then(|table| table.get(text).copied())
        .unwrap_or_else(|| english(text))
}

/// 把 `template` 裡的 `{}` 依序換成 `args`。
pub fn fill(template: &str, args: &[&dyn Display]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut args = args.iter();
    let mut rest = template;
    while let Some(pos) = rest.find("{}") {
        out.push_str(&rest[..pos]);
        if let Some(arg) = args.next() {
            out.push_str(&arg.to_string());
        }
        rest = &rest[pos + 2..];
    }
    out.push_str(rest);
    out
}

/// `tr!("Text")` 回傳 `&'static str`；`tr!("Text {}", a)` 回傳 `String`。
#[macro_export]
macro_rules! tr {
    ($text:literal) => {
        $crate::i18n::tr($text)
    };
    ($text:literal, $($arg:expr_2021),+ $(,)?) => {
        $crate::i18n::fill($crate::i18n::tr($text), &[$(&$arg as &dyn ::std::fmt::Display),+])
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn english_returns_key_and_chinese_uses_table() {
        assert_eq!(translate(Language::English, "Cancel"), "Cancel");
        assert_eq!(translate(Language::TraditionalChinese, "Cancel"), "取消");
        assert_eq!(
            translate(Language::TraditionalChinese, "no such key 123"),
            "no such key 123"
        );
    }

    #[test]
    fn delete_messages_use_platform_trash_name() {
        let key = "Moved {} item(s) to the Recycle Bin";
        let (zh, en) = if cfg!(windows) {
            ("資源回收筒", "Recycle Bin")
        } else {
            ("垃圾桶", "Trash")
        };
        assert_eq!(
            translate(Language::TraditionalChinese, key),
            format!("已將 {{}} 個項目移至{zh}")
        );
        assert_eq!(
            translate(Language::English, key),
            format!("Moved {{}} item(s) to the {en}")
        );
        // 逐一核對：key 打錯會讓英文介面退回 Windows 用詞。
        for (key, _) in zh_tw::ENTRIES {
            let text = translate(Language::English, key);
            assert_eq!(key.matches("{}").count(), text.matches("{}").count());
            if !cfg!(windows) && !key.contains("Trash") {
                assert!(!text.contains("Recycl"), "{text}");
            }
        }
    }

    #[test]
    fn fill_replaces_placeholders_in_order() {
        assert_eq!(fill("{} of {}", &[&1, &"two"]), "1 of two");
        assert_eq!(fill("no args", &[]), "no args");
        assert_eq!(fill("{} and {}", &[&1]), "1 and ");
    }

    #[test]
    fn language_codes_round_trip() {
        for lang in Language::ALL {
            assert_eq!(Language::from_code(lang.code()), Some(lang));
        }
        assert_eq!(
            Language::from_code("ZH-tw"),
            Some(Language::TraditionalChinese)
        );
        assert_eq!(Language::from_code("xx"), None);
    }

    #[test]
    fn translations_keep_placeholder_count() {
        for (key, value) in zh_tw::ENTRIES {
            assert_eq!(
                key.matches("{}").count(),
                value.matches("{}").count(),
                "placeholder mismatch for {key:?}"
            );
        }
    }

    /// 原始碼裡每個 `tr!("...")` 都要有繁中譯文，避免新字串漏翻。
    #[test]
    fn every_source_string_is_translated() {
        fn rust_files(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    // i18n 模組本身的文件與測試含有範例字串，不列入檢查。
                    if !path.ends_with("i18n") {
                        rust_files(&path, out);
                    }
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    out.push(path);
                }
            }
        }
        let mut files = Vec::new();
        rust_files(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut files,
        );
        let table = Language::TraditionalChinese.table().unwrap();
        let mut missing = Vec::new();
        for file in files {
            let source = std::fs::read_to_string(&file).unwrap();
            for chunk in source.split("tr!(").skip(1) {
                let Some(rest) = chunk.trim_start().strip_prefix('"') else {
                    continue;
                };
                let mut key = String::new();
                let mut chars = rest.chars();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => match chars.next() {
                            Some('n') => key.push('\n'),
                            Some(other) => key.push(other),
                            None => break,
                        },
                        _ => key.push(c),
                    }
                }
                if !table.contains_key(key.as_str()) {
                    missing.push(format!("{}: {key:?}", file.display()));
                }
            }
        }
        assert!(
            missing.is_empty(),
            "untranslated strings:\n{}",
            missing.join("\n")
        );
    }

    #[test]
    fn translation_keys_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for (key, _) in zh_tw::ENTRIES {
            assert!(seen.insert(*key), "duplicate key {key:?}");
        }
    }
}
