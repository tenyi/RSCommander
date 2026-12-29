//! 逐行語法上色：只解析看得到的部分，並保留檢查點，編輯後不必從頭解析。

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use syntect::highlighting::{
    FontStyle, HighlightIterator, HighlightState, Highlighter, Theme, ThemeSet,
};
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};

/// 每隔多少行保存一次解析狀態。
const CHECKPOINT_LINES: usize = 64;

/// 單幀的解析時間上限；沒解析完的行先不上色，下一幀繼續。
const PARSE_BUDGET: Duration = Duration::from_millis(8);

/// 太長的行不解析（多半是壓縮過的資料），避免畫面停頓。
const MAX_LINE_BYTES: usize = 2 * 1024;

/// 上色結果快取的行數上限。
const MAX_CACHED_LINES: usize = 4000;

/// 一段相同樣式的文字；`range` 是行內的位元組範圍。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Span {
    pub(crate) range: Range<usize>,
    pub(crate) rgb: [u8; 3],
    pub(crate) italic: bool,
}

fn syntax_set() -> &'static SyntaxSet {
    static SET: OnceLock<SyntaxSet> = OnceLock::new();
    SET.get_or_init(SyntaxSet::load_defaults_newlines)
}

fn theme(dark: bool) -> &'static Theme {
    static SET: OnceLock<ThemeSet> = OnceLock::new();
    let name = if dark {
        "base16-ocean.dark"
    } else {
        "InspiredGitHub"
    };
    &SET.get_or_init(ThemeSet::load_defaults).themes[name]
}

/// 依檔名、副檔名、第一行判斷語法；沒有對應的語法時回傳 `None`。
fn detect(path: &Path, first_line: &str) -> Option<&'static SyntaxReference> {
    let set = syntax_set();
    let name = path.file_name()?.to_str()?;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    // 內建語法集沒有的語言，以相近的語法代替。
    let similar = match ext.as_str() {
        "ts" | "mts" | "cts" | "tsx" | "jsx" | "mjs" | "cjs" => "js",
        "toml" => "yaml",
        "kt" | "kts" => "java",
        "swift" => "rs",
        "csproj" | "vbproj" | "vcxproj" | "props" | "targets" | "xaml" | "resx" | "plist" => "xml",
        other => other,
    };
    set.find_syntax_by_extension(name)
        .or_else(|| set.find_syntax_by_extension(similar))
        .or_else(|| set.find_syntax_by_first_line(first_line))
        .filter(|syntax| syntax.name != "Plain Text")
}

pub(crate) struct Highlight {
    syntax: Option<&'static SyntaxReference>,
    dark: bool,
    /// 第 `i` 筆是第 `i * CHECKPOINT_LINES` 行開始前的狀態。
    checkpoints: Vec<(ParseState, HighlightState)>,
    lines: HashMap<usize, Rc<Vec<Span>>>,
}

impl Highlight {
    pub(crate) fn new(path: &Path, first_line: &str) -> Self {
        Self {
            syntax: detect(path, first_line),
            dark: false,
            checkpoints: Vec::new(),
            lines: HashMap::new(),
        }
    }

    pub(crate) fn name(&self) -> Option<&'static str> {
        self.syntax.map(|syntax| syntax.name.as_str())
    }

    /// 第 `line` 行起的內容已變動。
    pub(crate) fn invalidate(&mut self, line: usize) {
        self.checkpoints.truncate(line / CHECKPOINT_LINES + 1);
        self.lines.retain(|l, _| *l < line);
    }

    /// 解析 `range` 內還沒上色的行；回傳是否已全部完成。
    pub(crate) fn update(&mut self, text: &[String], range: Range<usize>, dark: bool) -> bool {
        self.update_within(text, range, dark, PARSE_BUDGET)
    }

    fn update_within(
        &mut self,
        text: &[String],
        range: Range<usize>,
        dark: bool,
        budget: Duration,
    ) -> bool {
        let Some(syntax) = self.syntax else {
            return true;
        };
        if self.dark != dark {
            self.dark = dark;
            self.invalidate(0);
            self.checkpoints.clear();
        }
        let range = range.start..range.end.min(text.len());
        let Some(from) = range.clone().find(|l| !self.lines.contains_key(l)) else {
            return true;
        };
        if self.lines.len() > MAX_CACHED_LINES {
            self.lines.clear();
        }
        let from = if self.lines.is_empty() {
            range.start
        } else {
            from
        };
        let highlighter = Highlighter::new(theme(dark));
        if self.checkpoints.is_empty() {
            self.checkpoints.push((
                ParseState::new(syntax),
                HighlightState::new(&highlighter, ScopeStack::new()),
            ));
        }
        let deadline = Instant::now() + budget;
        let at = (from / CHECKPOINT_LINES).min(self.checkpoints.len() - 1);
        let (mut parse, mut state) = self.checkpoints[at].clone();
        for (line, source) in text
            .iter()
            .enumerate()
            .take(range.end)
            .skip(at * CHECKPOINT_LINES)
        {
            if line % CHECKPOINT_LINES == 0 {
                if line / CHECKPOINT_LINES == self.checkpoints.len() {
                    self.checkpoints.push((parse.clone(), state.clone()));
                }
                // 只在檢查點中斷，下一幀才能從這裡接續。
                if line > at * CHECKPOINT_LINES && Instant::now() >= deadline {
                    return false;
                }
            }
            let mut spans = Vec::new();
            if source.len() <= MAX_LINE_BYTES {
                let with_newline = format!("{source}\n");
                let ops = parse
                    .parse_line(&with_newline, syntax_set())
                    .unwrap_or_default();
                let mut start = 0;
                for (style, piece) in
                    HighlightIterator::new(&mut state, &ops, &with_newline, &highlighter)
                {
                    let end = (start + piece.len()).min(source.len());
                    if start < end {
                        let c = style.foreground;
                        spans.push(Span {
                            range: start..end,
                            rgb: [c.r, c.g, c.b],
                            italic: style.font_style.contains(FontStyle::ITALIC),
                        });
                    }
                    start = end;
                }
            }
            if line >= range.start {
                self.lines.insert(line, Rc::new(spans));
            }
        }
        true
    }

    /// 某一行的上色結果；空的表示用一般文字色。
    pub(crate) fn spans(&self, line: usize) -> Rc<Vec<Span>> {
        self.lines.get(&line).cloned().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.split('\n').map(str::to_string).collect()
    }

    fn all(h: &mut Highlight, text: &[String]) -> Vec<Rc<Vec<Span>>> {
        while !h.update_within(text, 0..text.len(), true, Duration::ZERO) {}
        (0..text.len()).map(|l| h.spans(l)).collect()
    }

    #[test]
    fn spans_cover_every_line_and_differ_by_token() {
        let text = lines("// 中文\nfn main() {\n    let x = \"s\";\n}\n");
        let mut h = Highlight::new(Path::new("a.rs"), "");
        assert_eq!(h.name(), Some("Rust"));
        for (spans, line) in all(&mut h, &text).iter().zip(&text) {
            let joined: String = spans.iter().map(|s| &line[s.range.clone()]).collect();
            assert_eq!(&joined, line);
        }
        assert_ne!(h.spans(0)[0].rgb, h.spans(1)[0].rgb);
        assert_eq!(Highlight::new(Path::new("a.unknown"), "x").name(), None);
        assert!(
            Highlight::new(Path::new("run"), "#!/bin/bash")
                .name()
                .is_some()
        );
        assert!(Highlight::new(Path::new("Cargo.TOML"), "").name().is_some());
    }

    /// 編輯後從檢查點接續的結果，必須與從頭解析相同。
    #[test]
    fn incremental_result_matches_a_full_parse() {
        let mut text = lines(&"let a = 1; /* c */\n".repeat(400));
        let mut h = Highlight::new(Path::new("a.rs"), "");
        all(&mut h, &text);
        for (line, new) in [(200, "/* open"), (300, "close */ fn x() {}"), (63, "\"s\"")] {
            text[line] = new.to_string();
            h.invalidate(line);
            let fresh = all(&mut Highlight::new(Path::new("a.rs"), ""), &text);
            assert_eq!(all(&mut h, &text), fresh, "line {line}");
        }
    }
}
