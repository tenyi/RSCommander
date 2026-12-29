//! 將 HTML 轉成 Markdown，供 [`crate::mdview::MarkdownView`] 顯示閱讀用的內容。
//!
//! 只取文字、標題、清單、表格、引言、程式碼與連結；不執行腳本，也不載入任何外部資源。
//! 直接處理 `html5ever` 的標記串流，不建立文件樹也不遞迴，因此過深的巢狀不會耗盡堆疊。

use std::cell::RefCell;
use std::path::Path;

use encoding_rs::Encoding;
use html5ever::TokenizerResult;
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::states::RawKind;
use html5ever::tokenizer::{
    BufferQueue, CharacterTokens, StartTag, Tag, TagToken, Token, TokenSink, TokenSinkResult,
    Tokenizer, TokenizerOpts,
};

/// 轉換結果的長度上限；第一次顯示時要排版整份內容。
const MAX_OUTPUT: usize = 1024 * 1024;
/// 每段的目標長度；檢視器以段為單位略過看不到的內容。
const CHUNK_SIZE: usize = 4 * 1024;
/// 實際縮排的清單與引言層數；更深的內容仍會顯示，只是不再縮排。
const MAX_INDENT: usize = 8;
/// 記錄的清單與引言層數上限。
const MAX_NESTING: usize = 64;
/// 表格儲存格超過此字數就視為排版用表格，改以段落顯示。
const MAX_CELL_CHARS: usize = 120;
/// 單一表格保留的欄數上限。
const MAX_COLUMNS: usize = 32;

pub(crate) fn is_html_extension(name: &str) -> bool {
    let ext = Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    matches!(ext.as_str(), "html" | "htm" | "xhtml" | "xht" | "shtml")
}

/// 網頁沒有 BOM 時採用的編碼：先看 `<meta>` 宣告，再依內容猜測；`None` 表示照 UTF-8 處理。
pub(crate) fn page_encoding(bytes: &[u8]) -> Option<&'static Encoding> {
    if Encoding::for_bom(bytes).is_some() {
        return None;
    }
    if let Some(encoding) = declared_encoding(&bytes[..bytes.len().min(4096)]) {
        return Some(encoding);
    }
    match std::str::from_utf8(bytes) {
        Ok(_) => None,
        // 只讀檔案開頭時，最後一個字元可能不完整。
        Err(err) if err.error_len().is_none() => None,
        Err(_) => Some(crate::editor::file::detect(bytes)),
    }
}

fn declared_encoding(head: &[u8]) -> Option<&'static Encoding> {
    let head = head.to_ascii_lowercase();
    let mut rest = &head[..];
    while let Some(at) = rest.windows(7).position(|w| w == b"charset") {
        rest = &rest[at + 7..];
        let Some(value) = rest.trim_ascii_start().strip_prefix(b"=") else {
            continue;
        };
        let value = value.trim_ascii_start();
        let value = value.strip_prefix(b"\"").unwrap_or(value);
        let value = value.strip_prefix(b"'").unwrap_or(value);
        let len = value
            .iter()
            .position(|b| !(b.is_ascii_alphanumeric() || b"-_:.".contains(b)))
            .unwrap_or(value.len());
        if let Some(encoding) = Encoding::for_label_no_replacement(&value[..len]) {
            // 能讀到這段 ASCII 宣告，就不會是 UTF-16。
            let utf16 = encoding == encoding_rs::UTF_16LE || encoding == encoding_rs::UTF_16BE;
            return Some(if utf16 { encoding_rs::UTF_8 } else { encoding });
        }
    }
    None
}

/// 傳回依序顯示的 Markdown 片段，每段都能單獨解析。
pub(crate) fn html_to_markdown(html: &str) -> Vec<String> {
    let tokenizer = Tokenizer::new(Sink::default(), TokenizerOpts::default());
    let input = BufferQueue::default();
    // 分段輸入：達到長度上限後就不必再讀剩下的內容。
    let mut rest = html;
    while !rest.is_empty() && !tokenizer.sink.0.borrow().truncated {
        let end = rest.ceil_char_boundary(64 * 1024);
        input.push_back(StrTendril::from_slice(&rest[..end]));
        while !matches!(tokenizer.feed(&input), TokenizerResult::Done) {}
        rest = &rest[end..];
    }
    tokenizer.end();
    let mut converter = tokenizer.sink.0.take();
    converter.finish();
    converter.chunks.push(converter.out);
    converter.chunks
}

#[derive(Default)]
struct Sink(RefCell<Converter>);

impl TokenSink for Sink {
    type Handle = ();

    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let mut converter = self.0.borrow_mut();
        match token {
            TagToken(tag) => {
                let start = tag.kind == StartTag;
                converter.tag(&tag);
                // 沒有文件樹時要自行告知解析器：這些標籤的內容不是一般標記。
                let raw = match &*tag.name {
                    "script" => RawKind::ScriptData,
                    "style" | "xmp" | "iframe" | "noembed" | "noframes" => RawKind::Rawtext,
                    "title" | "textarea" => RawKind::Rcdata,
                    _ => return TokenSinkResult::Continue,
                };
                if start && !tag.self_closing && !converter.in_svg() {
                    return TokenSinkResult::RawData(raw);
                }
            }
            CharacterTokens(text) => converter.text(&text),
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

/// 行內文字的樣式；`link` 是 [`Converter::links`] 的索引。
#[derive(Clone, Copy, Default, PartialEq)]
struct Style {
    strong: bool,
    em: bool,
    code: bool,
    link: Option<usize>,
}

struct Run {
    text: String,
    style: Style,
}

enum Container {
    Quote,
    List {
        next: Option<u32>,
    },
    /// `marker` 在第一個區塊輸出後取走，之後只縮排 `width`。
    Item {
        marker: Option<String>,
        width: usize,
    },
}

#[derive(Default)]
struct Table {
    rows: Vec<Vec<Vec<Run>>>,
    /// 開啟中的儲存格在最後一列的位置。
    cell: Option<usize>,
    /// 內含標題、清單或另一個表格，屬於排版用途，改以一般區塊輸出。
    layout: bool,
}

#[derive(Default)]
struct Converter {
    /// 已完成的片段與其總長度。
    chunks: Vec<String>,
    chunks_len: usize,
    out: String,
    truncated: bool,
    /// 目前區塊尚未輸出的行內文字與其總長度。
    runs: Vec<Run>,
    pending: usize,
    style: Style,
    strong_depth: usize,
    em_depth: usize,
    links: Vec<String>,
    heading: usize,
    containers: Vec<Container>,
    /// 上一個輸出的區塊位於清單項目內。
    after_item: bool,
    tables: Vec<Table>,
    pre: Option<String>,
    /// 正在略過的元素名稱與同名巢狀層數。
    skip: Option<(String, usize)>,
}

impl Converter {
    fn in_svg(&self) -> bool {
        self.skip.as_ref().is_some_and(|(name, _)| name == "svg")
    }

    fn tag(&mut self, tag: &Tag) {
        if self.truncated {
            return;
        }
        let name = &*tag.name;
        let start = tag.kind == StartTag;
        if let Some((skipped, depth)) = &mut self.skip {
            if skipped == name && !(start && tag.self_closing) {
                *depth = if start { *depth + 1 } else { *depth - 1 };
                if *depth == 0 {
                    self.skip = None;
                }
            }
            return;
        }
        if self.pre.is_some() && !matches!(name, "script" | "style") {
            match name {
                "br" => self.push_pre("\n"),
                "pre" | "xmp" | "listing" if !start => self.end_pre(),
                _ => {}
            }
            return;
        }
        match name {
            "script" | "style" | "title" | "textarea" | "select" | "template" | "svg" | "math"
            | "iframe" | "noembed" | "noframes" | "object" | "audio" | "video" | "canvas" => {
                if start && !tag.self_closing {
                    self.skip = Some((name.to_string(), 1));
                }
            }
            "b" | "strong" => {
                self.strong_depth = step(self.strong_depth, start);
                self.style.strong = self.strong_depth > 0;
            }
            "i" | "em" | "cite" | "dfn" => {
                self.em_depth = step(self.em_depth, start);
                self.style.em = self.em_depth > 0;
            }
            "code" | "kbd" | "samp" | "tt" => self.style.code = start,
            "a" => {
                self.style.link = None;
                if start && let Some(url) = attr(tag, "href").and_then(safe_url) {
                    self.style.link = Some(self.links.len());
                    self.links.push(url);
                }
            }
            "br" => self.push_run("\n", Style::default()),
            "img" => {
                if let Some(alt) = attr(tag, "alt").filter(|alt| !alt.trim().is_empty()) {
                    self.text(&format!("[{}]", alt.trim()));
                }
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.structure();
                self.heading = if start {
                    usize::from(name.as_bytes()[1] - b'0')
                } else {
                    0
                };
            }
            "hr" => {
                self.structure();
                self.emit(&["---"]);
            }
            "ul" | "ol" | "menu" | "dir" => {
                self.structure();
                if start {
                    let first = attr(tag, "start").and_then(|s| s.trim().parse().ok());
                    let next = (name == "ol").then(|| first.unwrap_or(1).min(99_999_999));
                    if next.is_some_and(|number| number != 1) {
                        // 不從 1 開始的清單前面一定要有空行，否則會接到上一段文字。
                        self.after_item = false;
                    }
                    self.push_container(Container::List { next });
                } else {
                    self.close_container(|c| matches!(c, Container::List { .. }));
                }
            }
            "li" => {
                self.structure();
                self.close_item();
                if start {
                    self.open_item(attr(tag, "value").and_then(|s| s.trim().parse().ok()));
                }
            }
            "blockquote" => {
                self.structure();
                if start {
                    self.push_container(Container::Quote);
                } else {
                    self.close_container(|c| matches!(c, Container::Quote));
                }
            }
            "pre" | "xmp" | "listing" if start => {
                self.structure();
                self.pre = Some(String::new());
            }
            "table" => self.table(start),
            "tr" => {
                self.end_cell();
                if start && let Some(table) = self.open_table() {
                    table.rows.push(Vec::new());
                }
            }
            "td" | "th" => {
                self.end_cell();
                if start {
                    self.start_cell(attr(tag, "colspan"));
                }
            }
            "caption" | "thead" | "tbody" | "tfoot" => self.end_cell(),
            "p" | "div" | "section" | "article" | "header" | "footer" | "main" | "nav"
            | "aside" | "dl" | "dt" | "dd" | "form" | "fieldset" | "legend" | "address"
            | "figure" | "figcaption" | "details" | "summary" | "center" | "body" | "html"
            | "head" | "option" => {
                if self.open_table().is_some() {
                    self.push_run(" ", Style::default());
                } else {
                    self.flush();
                }
            }
            _ => {}
        }
    }

    fn text(&mut self, text: &str) {
        if self.truncated || self.skip.is_some() {
            return;
        }
        if self.pre.is_some() {
            self.push_pre(text);
            return;
        }
        // 連續空白（含 `&nbsp;`）合併為一格；換行只由 `<br>` 產生。
        let mut collapsed = String::with_capacity(text.len());
        for ch in text.chars() {
            if !ch.is_whitespace() && !ch.is_control() {
                collapsed.push(ch);
            } else if !collapsed.ends_with(' ') {
                collapsed.push(' ');
            }
        }
        self.push_run(&collapsed, self.style);
        if self.pending > MAX_OUTPUT {
            self.structure();
        }
    }

    fn push_run(&mut self, text: &str, style: Style) {
        let after_space = self
            .runs
            .last()
            .is_none_or(|run| run.text.ends_with([' ', '\n']));
        let text = if after_space {
            text.trim_start_matches(' ')
        } else {
            text
        };
        if text.is_empty() {
            return;
        }
        self.pending += text.len();
        match self.runs.last_mut() {
            Some(run) if run.style == style => run.text.push_str(text),
            _ => self.runs.push(Run {
                text: text.to_string(),
                style,
            }),
        }
    }

    fn push_pre(&mut self, text: &str) {
        if let Some(pre) = &mut self.pre {
            pre.push_str(text);
            if pre.len() > MAX_OUTPUT {
                self.end_pre();
            }
        }
    }

    fn end_pre(&mut self) {
        let Some(text) = self.pre.take() else {
            return;
        };
        let text = text.replace("\r\n", "\n");
        let text = text.strip_prefix('\n').unwrap_or(&text).trim_end();
        if text.is_empty() {
            return;
        }
        let fence = "`".repeat(longest_backticks(text).max(2) + 1);
        let mut lines = vec![fence.as_str()];
        lines.extend(text.lines());
        lines.push(&fence);
        self.emit(&lines);
    }

    /// 最內層仍以表格輸出的表格。
    fn open_table(&mut self) -> Option<&mut Table> {
        self.tables.last_mut().filter(|table| !table.layout)
    }

    /// 開始或結束一個不能放進 Markdown 儲存格的區塊。
    fn structure(&mut self) {
        if self.open_table().is_some() {
            self.demote_table();
        }
        self.flush();
    }

    /// 將表格改以一般區塊輸出，先補上已收集的儲存格。
    fn demote_table(&mut self) {
        let current = std::mem::take(&mut self.runs);
        if let Some(table) = self.tables.last_mut() {
            table.layout = true;
            for cell in std::mem::take(&mut table.rows).into_iter().flatten() {
                self.runs = cell;
                self.flush();
            }
        }
        self.runs = current;
    }

    fn table(&mut self, start: bool) {
        if start {
            self.structure();
            if self.tables.len() < MAX_NESTING {
                self.tables.push(Table::default());
            }
            return;
        }
        self.end_cell();
        let too_wide = |cell: &Vec<Run>| {
            let chars = cell.iter().map(|run| run.text.chars().count());
            chars.sum::<usize>() > MAX_CELL_CHARS
        };
        if let Some(table) = self.open_table() {
            table.rows.retain(|row| !row.is_empty());
            let columns = table.rows.iter().map(Vec::len).max().unwrap_or(0);
            if columns < 2 || table.rows.iter().flatten().any(too_wide) {
                self.demote_table();
            }
        }
        self.flush();
        let Some(table) = self.tables.pop() else {
            return;
        };
        if !table.layout {
            self.emit_table(&table.rows);
        }
    }

    fn start_cell(&mut self, colspan: Option<&str>) {
        let span = colspan.and_then(|s| s.trim().parse().ok()).unwrap_or(1);
        if let Some(table) = self.open_table() {
            if table.rows.is_empty() {
                table.rows.push(Vec::new());
            }
            if let Some(row) = table.rows.last_mut() {
                table.cell = Some(row.len());
                // 內容寫入跨欄的第一格，其餘留空。
                for _ in 0..usize::clamp(span, 1, MAX_COLUMNS) {
                    if row.len() < MAX_COLUMNS {
                        row.push(Vec::new());
                    }
                }
            }
        }
    }

    /// 結束目前的儲存格；不在儲存格內的文字（例如 `<caption>`）成為表格前的段落。
    fn end_cell(&mut self) {
        if self.open_table().is_none() {
            self.flush();
            return;
        }
        let runs = std::mem::take(&mut self.runs);
        self.pending = 0;
        let cell = self.open_table().and_then(|table| {
            let index = table.cell.take()?;
            table.rows.last_mut()?.get_mut(index)
        });
        match cell {
            Some(cell) => *cell = runs,
            None => {
                self.runs = runs;
                self.flush();
            }
        }
    }

    fn emit_table(&mut self, rows: &[Vec<Vec<Run>>]) {
        let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
        let mut lines = Vec::with_capacity(rows.len() + 1);
        for (index, row) in rows.iter().enumerate() {
            let mut line = String::from("|");
            for column in 0..columns {
                let text = row.get(column).map(|cell| self.inline(cell, true));
                line.push(' ');
                line.push_str(text.as_deref().unwrap_or_default().trim());
                line.push_str(" |");
            }
            lines.push(line);
            if index == 0 {
                lines.push(format!("|{}", " --- |".repeat(columns)));
            }
        }
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        self.emit(&lines);
    }

    fn push_container(&mut self, container: Container) {
        if self.containers.len() < MAX_NESTING {
            self.containers.push(container);
        }
    }

    fn close_container(&mut self, matches: impl Fn(&Container) -> bool) {
        if let Some(at) = self.containers.iter().rposition(matches) {
            self.containers.truncate(at);
        }
    }

    /// 關閉最內層清單中尚未結束的項目。
    fn close_item(&mut self) {
        let open = self
            .containers
            .iter()
            .rposition(|c| !matches!(c, Container::Quote));
        if let Some(at) = open
            && matches!(self.containers[at], Container::Item { .. })
        {
            self.containers.truncate(at);
        }
    }

    fn open_item(&mut self, value: Option<u32>) {
        if !matches!(self.containers.last(), Some(Container::List { .. })) {
            self.push_container(Container::List { next: None });
        }
        let marker = match self.containers.last_mut() {
            Some(Container::List { next: Some(next) }) => {
                let number = value.unwrap_or(*next).min(99_999_999);
                *next = number + 1;
                format!("{number}. ")
            }
            _ => "- ".to_string(),
        };
        self.push_container(Container::Item {
            width: marker.len(),
            marker: Some(marker),
        });
    }

    /// 輸出累積的行內文字為一個段落或標題。
    fn flush(&mut self) {
        let runs = std::mem::take(&mut self.runs);
        self.pending = 0;
        let heading = self.heading;
        let text = self.inline(&runs, heading > 0);
        let text = text.trim_matches(['\n', ' ']);
        if text.is_empty() {
            return;
        }
        if heading > 0 {
            self.emit(&[&format!("{} {text}", "#".repeat(heading))]);
            return;
        }
        // 行尾的反斜線代表強制換行；連續空行只留一個換行。
        let lines: Vec<&str> = text
            .split('\n')
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        let last = lines.len().saturating_sub(1);
        let lines: Vec<String> = lines
            .iter()
            .enumerate()
            .map(|(i, line)| {
                let line = escape_line_start(line);
                if i < last { line + "\\" } else { line }
            })
            .collect();
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        self.emit(&lines);
    }

    /// 輸出一個區塊，並加上清單與引言的前綴。
    fn emit(&mut self, lines: &[&str]) {
        if self.truncated {
            return;
        }
        // 只在最外層切開，清單與引言才不會被拆散。
        if self.containers.is_empty() && self.out.len() > CHUNK_SIZE {
            self.chunks_len += self.out.len();
            self.chunks.push(std::mem::take(&mut self.out));
        }
        let mut first = String::new();
        let mut rest = String::new();
        let mut new_item = false;
        let mut in_item = false;
        for container in self.containers.iter_mut().take(MAX_INDENT) {
            match container {
                Container::Quote => {
                    first.push_str("> ");
                    rest.push_str("> ");
                }
                Container::List { .. } => {}
                Container::Item { marker, width } => {
                    in_item = true;
                    let indent = " ".repeat(*width);
                    match marker.take() {
                        Some(marker) => {
                            new_item = true;
                            first.push_str(&marker);
                        }
                        None => first.push_str(&indent),
                    }
                    rest.push_str(&indent);
                }
            }
        }
        if !self.out.is_empty() {
            // 清單項目之間不留空行，才會排得緊密。
            if !(new_item && self.after_item) {
                self.out.push_str(rest.trim_end());
                self.out.push('\n');
            }
        }
        for (i, line) in lines.iter().enumerate() {
            self.out.push_str(if i == 0 { &first } else { &rest });
            self.out.push_str(line);
            self.out.push('\n');
            if self.chunks_len + self.out.len() > MAX_OUTPUT {
                self.truncated = true;
                break;
            }
        }
        self.after_item = in_item;
    }

    /// 組合行內文字；`single_line` 用於標題與儲存格，換行改為空白。
    fn inline(&self, runs: &[Run], single_line: bool) -> String {
        let mut out = String::new();
        let mut link = None;
        for run in runs {
            if run.style.link != link {
                self.close_link(&mut out, link);
                link = run.style.link;
                if link.is_some() {
                    out.push('[');
                }
            }
            if run.style.code {
                push_code(&mut out, &run.text.replace('\n', " "), single_line);
            } else {
                let text = if single_line {
                    run.text.replace('\n', " ")
                } else {
                    run.text.clone()
                };
                push_text(&mut out, &text, run.style);
            }
        }
        self.close_link(&mut out, link);
        out
    }

    fn close_link(&self, out: &mut String, link: Option<usize>) {
        let Some(url) = link.and_then(|index| self.links.get(index)) else {
            return;
        };
        // 連結內沒有文字（例如只有圖片）時整個拿掉。
        if out.ends_with('[') && !out.ends_with("\\[") {
            out.pop();
        } else {
            out.push_str(&format!("](<{url}>)"));
        }
    }

    fn finish(&mut self) {
        self.end_pre();
        while !self.tables.is_empty() {
            self.table(false);
        }
        self.flush();
        if self.truncated {
            // 截斷處可能在程式碼區塊內，先補上結尾。
            if let Some(fence) = open_fence(&self.out) {
                self.out.push_str(&format!("{fence}\n"));
            }
            self.out
                .push_str(&format!("\n---\n\n{}\n", tr!("(truncated preview)")));
        }
    }
}

fn step(depth: usize, start: bool) -> usize {
    if start {
        depth.saturating_add(1)
    } else {
        depth.saturating_sub(1)
    }
}

fn attr<'a>(tag: &'a Tag, name: &str) -> Option<&'a str> {
    let attr = tag.attrs.iter().find(|attr| &*attr.name.local == name)?;
    Some(&attr.value)
}

/// 只保留網頁與郵件連結；相對路徑、`file:`、`javascript:` 等都只顯示文字。
fn safe_url(url: &str) -> Option<String> {
    let url = url.trim();
    let scheme = url.split_once(':')?.0.to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https" | "mailto") {
        return None;
    }
    let mut out = String::with_capacity(url.len());
    for ch in url.chars() {
        match ch {
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            '\\' => out.push_str("%5C"),
            '|' => out.push_str("%7C"),
            '&' => out.push_str("&amp;"),
            ' ' => out.push_str("%20"),
            ch if ch.is_control() => {}
            ch => out.push(ch),
        }
    }
    Some(out)
}

fn push_text(out: &mut String, text: &str, style: Style) {
    // 強調符號只包住頭尾都是文字的部分，標點與空白移到外面；否則中文標點旁的 `**` 不會生效。
    let marker = match style {
        Style { strong: true, .. } => "**",
        Style { em: true, .. } => "*",
        _ => "",
    };
    let start = text.find(char::is_alphanumeric);
    let end = text.rfind(char::is_alphanumeric);
    // 緊接在另一段強調之後時，兩組星號會混在一起，後者就不加。
    let (Some(start), Some(end)) = (start, end) else {
        push_escaped(out, text);
        return;
    };
    let end = text.ceil_char_boundary(end + 1);
    let emphasis = !marker.is_empty()
        && !text[start..end].contains('\n')
        && !(start == 0 && out.ends_with('*') && !out.ends_with("\\*"));
    if !emphasis {
        push_escaped(out, text);
        return;
    }
    push_escaped(out, &text[..start]);
    out.push_str(marker);
    push_escaped(out, &text[start..end]);
    out.push_str(marker);
    push_escaped(out, &text[end..]);
}

fn push_escaped(out: &mut String, text: &str) {
    for ch in text.chars() {
        if matches!(
            ch,
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '&' | '~' | '|' | '#' | '$'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
}

fn push_code(out: &mut String, text: &str, in_cell: bool) {
    let core = text.trim();
    if core.is_empty() {
        out.push_str(text);
        return;
    }
    if text.starts_with(' ') {
        out.push(' ');
    }
    let fence = "`".repeat(longest_backticks(core) + 1);
    let pad = if core.starts_with('`') || core.ends_with('`') {
        " "
    } else {
        ""
    };
    out.push_str(&fence);
    out.push_str(pad);
    if in_cell {
        out.push_str(&core.replace('|', "\\|"));
    } else {
        out.push_str(core);
    }
    out.push_str(pad);
    out.push_str(&fence);
    if text.ends_with(' ') {
        out.push(' ');
    }
}

fn longest_backticks(text: &str) -> usize {
    text.split(|ch| ch != '`').map(str::len).max().unwrap_or(0)
}

/// 避免行首文字被當成清單、標題底線或定義清單。
fn escape_line_start(line: &str) -> String {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let at = if line.starts_with(['-', '+', '=', ':']) {
        0
    } else if digits > 0 && line[digits..].starts_with(['.', ')']) {
        digits
    } else {
        return line.to_string();
    };
    format!("{}\\{}", &line[..at], &line[at..])
}

/// 尚未結束的程式碼區塊所用的前綴與圍欄。
fn open_fence(markdown: &str) -> Option<String> {
    let mut open: Option<String> = None;
    for line in markdown.lines() {
        let body = line.trim_start_matches(|c: char| "> -.".contains(c) || c.is_ascii_digit());
        if body.len() >= 3 && body.bytes().all(|b| b == b'`') {
            open = match open {
                Some(fence) if fence == body => None,
                Some(fence) => Some(fence),
                None => Some(body.to_string()),
            };
        }
    }
    open
}

#[cfg(test)]
mod tests {
    use super::*;

    #[track_caller]
    fn check(html: &str, markdown: &str) {
        assert_eq!(html_to_markdown(html).concat(), markdown, "{html}");
    }

    #[test]
    fn converts_common_blocks_and_inline_styles() {
        check(
            "<html><head><title>T</title><style>p{}</style></head><body>\n<h1>Big  title</h1>\n\
             <p>One <b>bold</b> and <i>slanted</i>\n text &amp; <code>a|b</code>.<br>Next",
            "# Big title\n\nOne **bold** and *slanted* text \\& `a|b`.\\\nNext\n",
        );
        check(
            "<ul><li>a<li>b<ol start=3><li>c</li><li>d</li></ol></li></ul><p>end",
            "- a\n- b\n\n  3. c\n  4. d\n\nend\n",
        );
        check(
            "<blockquote><p>q</p><p>r</p></blockquote><hr><pre>\nx  &lt;\n ```\n</pre>",
            "> q\n>\n> r\n\n---\n\n````\nx  <\n ```\n````\n",
        );
    }

    #[test]
    fn keeps_only_web_links_and_drops_active_content() {
        check(
            "<a href='https://a.test/x y?a=1&amp;b=2'>web</a> <a href='../b.html'>rel</a> \
             <a href='javascript:alert(1)'>js</a> <a href='file:///etc/passwd'>file</a>\
             <a href='https://a.test'><img src='https://a.test/i.png'></a>\
             <img src=x alt=Photo><script>if (a < b) alert('<p>no</p>')</script><script src=x />ok",
            "[web](<https://a.test/x%20y?a=1&amp;b=2>) rel js file\\[Photo\\]ok\n",
        );
        check("<svg><title>x</title><text>no</text></svg>yes", "yes\n");
    }

    /// 內文中的 Markdown 符號要照原樣顯示；中文標點旁的粗體也要生效。
    #[test]
    fn escapes_markdown_syntax() {
        check(
            "<p>1. not a list</p><p># * _ `</p><p>- dash<br>+ plus",
            "1\\. not a list\n\n\\# \\* \\_ \\`\n\n\\- dash\\\n\\+ plus\n",
        );
        check("<b>注意：</b>內容", "**注意**：內容\n");
        check("<b>a</b><i>b</i>", "**a**b\n");
    }

    #[test]
    fn data_tables_stay_tables_and_layout_tables_become_text() {
        check(
            "<table><tr><th>A<th>B<tr><td><td>x|y<tr><td colspan=2>z</table>",
            "| A | B |\n| --- | --- |\n|  | x\\|y |\n| z |  |\n",
        );
        check(
            "<table><tr><td>menu<td><h2>Title</h2><table><tr><td>1<td>2</table>tail</table>",
            "menu\n\n## Title\n\n| 1 | 2 |\n| --- | --- |\n\ntail\n",
        );
        let long = "字".repeat(MAX_CELL_CHARS + 1);
        check(
            &format!("<table><tr><td>a<td>{long}</table>"),
            &format!("a\n\n{long}\n"),
        );
    }

    #[test]
    fn survives_broken_and_hostile_pages() {
        check(
            "</td></table></ul></p>text<table><tr><td>a<td>b",
            "text\n\n| a | b |\n| --- | --- |\n",
        );
        check("<p>a<!-- open comment", "a\n");
        for tag in [
            "<div>",
            "<blockquote>",
            "<ul><li>",
            "<table><tr><td>",
            "<b>",
            "<a href=http://x>",
        ] {
            let page = format!("{}deep", tag.repeat(100_000));
            assert!(html_to_markdown(&page).concat().contains("deep"), "{tag}");
        }
        let chunks = html_to_markdown(&"<p>paragraph</p>".repeat(100_000));
        assert!(chunks.iter().all(|chunk| chunk.len() < 2 * CHUNK_SIZE));
        let long = chunks.concat();
        assert!(long.len() < MAX_OUTPUT + 1024);
        assert!(long.trim_end().ends_with("(truncated preview)"));
        let code = html_to_markdown(&format!("<pre>{}</pre>", "line\n".repeat(300_000)));
        let code = code.concat();
        assert!(code.contains("\n```\n\n---\n"));
    }

    #[test]
    fn detects_page_encoding() {
        let page = "<meta http-equiv=Content-Type content=\"text/html; charset=Big5\">測試";
        let (bytes, ..) = encoding_rs::BIG5.encode(page);
        assert_eq!(page_encoding(&bytes), Some(encoding_rs::BIG5));
        assert_eq!(
            page_encoding(b"<meta charset='utf-8'>"),
            Some(encoding_rs::UTF_8)
        );
        assert_eq!(
            page_encoding(b"<meta charset=utf-16>"),
            Some(encoding_rs::UTF_8)
        );
        assert_eq!(page_encoding(b"<meta charset=bogus>"), None);
        // 多位元組字元在讀取上限處被切斷。
        assert_eq!(page_encoding(&"測試".as_bytes()[..5]), None);
        let text = "這是一份沒有宣告編碼的繁體中文網頁，內容足夠長才能猜得準確。";
        let (bytes, ..) = encoding_rs::BIG5.encode(text);
        assert_eq!(page_encoding(&bytes), Some(encoding_rs::BIG5));
    }
}
