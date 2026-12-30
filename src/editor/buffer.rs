//! 文字內容、游標、選取與復原紀錄；不依賴 UI。

use std::ops::Range;
use std::time::Instant;

/// 游標位置；`col` 是行內的位元組位置，一定落在字元邊界。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Pos {
    pub(crate) line: usize,
    pub(crate) col: usize,
}

impl Pos {
    pub(crate) fn new(line: usize, col: usize) -> Self {
        Self { line, col }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Selection {
    pub(crate) anchor: Pos,
    pub(crate) head: Pos,
}

impl Selection {
    pub(crate) fn range(self) -> Range<Pos> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }
}

/// 一筆復原紀錄：把 `start` 起的 `old` 換成 `new`。
struct Edit {
    start: Pos,
    old: String,
    new: String,
    before: Selection,
    after: Selection,
    typing: bool,
    /// 編輯的時間；比對視窗據此決定先復原哪一側。
    at: Instant,
    /// 套用前與套用後的內容編號，用來判斷是否與存檔時相同。
    serial_before: u64,
    serial_after: u64,
}

pub(crate) struct Buffer {
    /// 不含換行字元；至少有一行。
    pub(crate) lines: Vec<String>,
    pub(crate) sel: Selection,
    /// 上下移動時想維持的字元欄。
    goal: Option<usize>,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    serial: u64,
    next_serial: u64,
    saved_serial: u64,
    /// 自上次取走後最早變動的行，供語法快取失效。
    dirty_from: Option<usize>,
}

impl Buffer {
    pub(crate) fn new(text: &str) -> Self {
        Self {
            lines: split_lines(text),
            sel: Selection::default(),
            goal: None,
            undo: Vec::new(),
            redo: Vec::new(),
            serial: 0,
            next_serial: 1,
            saved_serial: 0,
            dirty_from: Some(0),
        }
    }

    pub(crate) fn text(&self, newline: &str) -> String {
        self.lines.join(newline)
    }

    pub(crate) fn is_modified(&self) -> bool {
        self.serial != self.saved_serial
    }

    /// 內容編號；內容改變時不同，復原後回到原編號。
    pub(crate) fn serial(&self) -> u64 {
        self.serial
    }

    pub(crate) fn mark_saved(&mut self) {
        self.saved_serial = self.serial;
    }

    pub(crate) fn take_dirty(&mut self) -> Option<usize> {
        self.dirty_from.take()
    }

    pub(crate) fn end(&self) -> Pos {
        let line = self.lines.len() - 1;
        Pos::new(line, self.lines[line].len())
    }

    pub(crate) fn slice(&self, range: Range<Pos>) -> String {
        let Range { start, end } = range;
        if start.line == end.line {
            return self.lines[start.line][start.col..end.col].to_string();
        }
        let mut out = self.lines[start.line][start.col..].to_string();
        for line in &self.lines[start.line + 1..end.line] {
            out.push('\n');
            out.push_str(line);
        }
        out.push('\n');
        out.push_str(&self.lines[end.line][..end.col]);
        out
    }

    pub(crate) fn selected_text(&self) -> String {
        self.slice(self.sel.range())
    }

    /// 換掉一段文字並回傳新內容的結尾；不記錄復原。`text` 只能用 `\n` 換行。
    fn splice(&mut self, range: Range<Pos>, text: &str) -> Pos {
        let Range { start, end } = range;
        let tail = self.lines[end.line][end.col..].to_string();
        let mut new: Vec<String> = text.split('\n').map(str::to_string).collect();
        new[0].insert_str(0, &self.lines[start.line][..start.col]);
        let last = new.len() - 1;
        let stop = Pos::new(start.line + last, new[last].len());
        new[last].push_str(&tail);
        self.lines.splice(start.line..=end.line, new);
        self.dirty_from = Some(self.dirty_from.map_or(start.line, |l| l.min(start.line)));
        stop
    }

    /// 所有編輯的唯一入口：換掉 `range`，游標停在新內容之後。
    pub(crate) fn replace(&mut self, range: Range<Pos>, text: &str) {
        self.edit(range, text, false);
    }

    fn edit(&mut self, range: Range<Pos>, text: &str, typing: bool) {
        let new = if text.contains('\r') {
            text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            text.to_string()
        };
        let old = self.slice(range.clone());
        self.goal = None;
        let before = self.sel;
        let end = self.splice(range.clone(), &new);
        self.set_caret(end, false);
        if old == new {
            return;
        }
        self.redo.clear();
        // 連續打字合併成一筆；已存檔的紀錄不再合併，否則存檔後的輸入不會被視為修改。
        if typing
            && old.is_empty()
            && new != "\n"
            && self.is_modified()
            && let Some(last) = self.undo.last_mut()
            && last.typing
            && last.after == before
            && before.anchor == before.head
        {
            last.new.push_str(&new);
            last.after = self.sel;
            last.at = Instant::now();
            last.serial_after = self.next_serial;
            self.serial = self.next_serial;
            self.next_serial += 1;
            return;
        }
        self.undo.push(Edit {
            start: range.start,
            typing: typing && new != "\n",
            at: Instant::now(),
            old,
            new,
            before,
            after: self.sel,
            serial_before: self.serial,
            serial_after: self.next_serial,
        });
        self.serial = self.next_serial;
        self.next_serial += 1;
    }

    /// 以打字方式取代選取範圍。
    pub(crate) fn insert(&mut self, text: &str) {
        self.edit(self.sel.range(), text, true);
    }

    /// 換行並沿用目前行的縮排。
    pub(crate) fn newline(&mut self) {
        let start = self.sel.range().start;
        let line = &self.lines[start.line][..start.col];
        let indent = &line[..line.len() - line.trim_start_matches([' ', '\t']).len()];
        let text = format!("\n{indent}");
        self.edit(self.sel.range(), &text, false);
    }

    /// 刪除選取範圍；沒有選取時刪到 `to`。
    fn delete_to(&mut self, to: Pos) {
        let range = if self.sel.anchor == self.sel.head {
            let head = self.sel.head;
            head.min(to)..head.max(to)
        } else {
            self.sel.range()
        };
        if range.start != range.end {
            self.edit(range, "", false);
        }
    }

    pub(crate) fn backspace(&mut self, word: bool) {
        self.delete_to(self.step(false, word));
    }

    pub(crate) fn delete(&mut self, word: bool) {
        self.delete_to(self.step(true, word));
    }

    pub(crate) fn undo(&mut self) -> bool {
        let Some(edit) = self.undo.pop() else {
            return false;
        };
        self.splice(edit.start..advance(edit.start, &edit.new), &edit.old);
        self.sel = edit.before;
        self.goal = None;
        self.serial = edit.serial_before;
        self.redo.push(edit);
        true
    }

    pub(crate) fn redo(&mut self) -> bool {
        let Some(edit) = self.redo.pop() else {
            return false;
        };
        self.splice(edit.start..advance(edit.start, &edit.old), &edit.new);
        self.sel = edit.after;
        self.goal = None;
        self.serial = edit.serial_after;
        self.undo.push(edit);
        true
    }

    /// 下一筆可復原與可重做的編輯發生的時間。
    pub(crate) fn undo_redo_times(&self) -> (Option<Instant>, Option<Instant>) {
        let at = |list: &[Edit]| list.last().map(|edit| edit.at);
        (at(&self.undo), at(&self.redo))
    }

    /// 以單一編輯把 `range` 內的行換成 `lines`；空範圍表示插在該行之前。
    pub(crate) fn replace_lines(&mut self, range: Range<usize>, lines: &[String]) {
        let Range { start, end } = range;
        let total = self.lines.len();
        let eol = |line: usize| Pos::new(line, self.lines[line].len());
        let text = lines.join("\n");
        let (range, text) = if start < end && !lines.is_empty() {
            (Pos::new(start, 0)..eol(end - 1), text)
        } else if start == end {
            if lines.is_empty() {
                return;
            } else if start < total {
                (Pos::new(start, 0)..Pos::new(start, 0), text + "\n")
            } else {
                (self.end()..self.end(), format!("\n{text}"))
            }
        } else if end < total {
            (Pos::new(start, 0)..Pos::new(end, 0), text)
        } else if start > 0 {
            (eol(start - 1)..eol(end - 1), text)
        } else {
            (Pos::default()..self.end(), text)
        };
        self.replace(range, &text);
    }

    pub(crate) fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub(crate) fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub(crate) fn set_caret(&mut self, pos: Pos, extend: bool) {
        self.goal = None;
        self.sel.head = pos;
        if !extend {
            self.sel.anchor = pos;
        }
    }

    pub(crate) fn select(&mut self, range: Range<Pos>) {
        self.goal = None;
        self.sel = Selection {
            anchor: range.start,
            head: range.end,
        };
    }

    /// 往前或往後一個字元（或一個單字）的位置。
    fn step(&self, forward: bool, word: bool) -> Pos {
        let head = self.sel.head;
        let line = &self.lines[head.line];
        if forward {
            let rest = &line[head.col..];
            if rest.is_empty() {
                return if head.line + 1 < self.lines.len() {
                    Pos::new(head.line + 1, 0)
                } else {
                    head
                };
            }
            let len = if word {
                word_len(rest.chars())
            } else {
                rest.chars().next().map_or(0, char::len_utf8)
            };
            Pos::new(head.line, head.col + len)
        } else {
            let rest = &line[..head.col];
            if rest.is_empty() {
                return if head.line > 0 {
                    Pos::new(head.line - 1, self.lines[head.line - 1].len())
                } else {
                    head
                };
            }
            let len = if word {
                word_len(rest.chars().rev())
            } else {
                rest.chars().next_back().map_or(0, char::len_utf8)
            };
            Pos::new(head.line, head.col - len)
        }
    }

    pub(crate) fn move_horizontal(&mut self, forward: bool, word: bool, extend: bool) {
        // 有選取時不加 Shift 的左右鍵是取消選取，停在該側邊緣。
        if !extend && !word && self.sel.anchor != self.sel.head {
            let range = self.sel.range();
            self.set_caret(if forward { range.end } else { range.start }, false);
        } else {
            self.set_caret(self.step(forward, word), extend);
        }
    }

    pub(crate) fn move_vertical(&mut self, delta: isize, extend: bool) {
        let head = self.sel.head;
        let goal = self
            .goal
            .unwrap_or_else(|| self.lines[head.line][..head.col].chars().count());
        let line = head
            .line
            .saturating_add_signed(delta)
            .min(self.lines.len() - 1);
        self.set_caret(Pos::new(line, byte_col(&self.lines[line], goal)), extend);
        self.goal = Some(goal);
    }

    /// 行首：先到第一個非空白字元，已經在那裡時才到第 0 欄。
    pub(crate) fn move_home(&mut self, extend: bool) {
        let head = self.sel.head;
        let line = &self.lines[head.line];
        let indent = line.len() - line.trim_start().len();
        let col = if head.col == indent { 0 } else { indent };
        self.set_caret(Pos::new(head.line, col), extend);
    }

    pub(crate) fn move_end(&mut self, extend: bool) {
        let line = self.sel.head.line;
        self.set_caret(Pos::new(line, self.lines[line].len()), extend);
    }

    pub(crate) fn select_all(&mut self) {
        self.select(Pos::default()..self.end());
    }

    pub(crate) fn select_word(&mut self, pos: Pos) {
        let line = &self.lines[pos.line];
        let Some(class) = line[pos.col..].chars().next().map(char_class) else {
            return;
        };
        let same = |c: &char| char_class(*c) == class;
        let len = |n: usize, c: char| n + c.len_utf8();
        let before = line[..pos.col].chars().rev().take_while(same).fold(0, len);
        let after = line[pos.col..].chars().take_while(same).fold(0, len);
        self.select(Pos::new(pos.line, pos.col - before)..Pos::new(pos.line, pos.col + after));
    }

    /// Tab 鍵：選取跨行時整段縮排，否則插入一個縮排單位。
    pub(crate) fn indent(&mut self) {
        let range = self.sel.range();
        let unit = self.indent_unit();
        if range.start.line == range.end.line {
            self.insert(unit);
        } else {
            self.map_lines(|line| {
                if line.is_empty() {
                    String::new()
                } else {
                    format!("{unit}{line}")
                }
            });
        }
    }

    /// Shift+Tab：每行減少一個縮排單位。
    pub(crate) fn outdent(&mut self) {
        self.map_lines(|line| {
            let cut = if line.starts_with('\t') {
                1
            } else {
                line.bytes().take(4).take_while(|b| *b == b' ').count()
            };
            line[cut..].to_string()
        });
    }

    /// 檔案開頭部分若以 Tab 縮排就沿用 Tab，否則用四個空白。
    fn indent_unit(&self) -> &'static str {
        let tabs = self
            .lines
            .iter()
            .take(1000)
            .find_map(|l| match l.as_bytes().first() {
                Some(b'\t') => Some(true),
                Some(b' ') => Some(false),
                _ => None,
            });
        if tabs == Some(true) { "\t" } else { "    " }
    }

    /// 改寫選取範圍涵蓋的每一行，並讓選取維持涵蓋這些行。
    fn map_lines(&mut self, f: impl Fn(&str) -> String) {
        let Range { start, end } = self.sel.range();
        // 選取剛好停在行首時，那一行並沒有被選到。
        let last = if end.col == 0 && end.line > start.line {
            end.line - 1
        } else {
            end.line
        };
        let new: Vec<String> = self.lines[start.line..=last].iter().map(|l| f(l)).collect();
        if new == self.lines[start.line..=last] {
            return;
        }
        let from = Pos::new(start.line, 0);
        self.replace(
            from..Pos::new(last, self.lines[last].len()),
            &new.join("\n"),
        );
        let to = self.sel.head;
        self.select(from..to);
        // 重做後也要選到相同範圍。
        if let Some(edit) = self.undo.last_mut() {
            edit.after = self.sel;
        }
    }
}

/// 依 `\r\n`、`\n`、`\r` 分行；空字串也有一行。
fn split_lines(text: &str) -> Vec<String> {
    if text.contains('\r') {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        text.split('\n').map(str::to_string).collect()
    } else {
        text.split('\n').map(str::to_string).collect()
    }
}

/// 從 `start` 起放入 `text` 之後的結尾位置。
fn advance(start: Pos, text: &str) -> Pos {
    match text.rfind('\n') {
        None => Pos::new(start.line, start.col + text.len()),
        Some(at) => Pos::new(start.line + text.matches('\n').count(), text.len() - at - 1),
    }
}

/// 第 `chars` 個字元的位元組位置；超過行尾時停在行尾。
pub(crate) fn byte_col(line: &str, chars: usize) -> usize {
    line.char_indices()
        .nth(chars)
        .map_or(line.len(), |(at, _)| at)
}

fn char_class(c: char) -> u8 {
    if c.is_whitespace() {
        0
    } else if c.is_alphanumeric() || c == '_' {
        1
    } else {
        2
    }
}

/// 跳過空白，再跳過一段同類字元，回傳位元組數。
fn word_len(chars: impl Iterator<Item = char>) -> usize {
    let mut len = 0;
    let mut class = 0;
    for c in chars {
        let this = char_class(c);
        if class != 0 && this != class {
            break;
        }
        class = this;
        len += c.len_utf8();
    }
    len
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(line: usize, col: usize) -> Pos {
        Pos::new(line, col)
    }

    #[test]
    fn replace_lines_handles_insert_delete_and_file_ends() {
        let check = |range: Range<usize>, new: &[&str], expected: &str| {
            let mut buffer = Buffer::new("a\nb\nc");
            let new: Vec<String> = new.iter().map(|s| s.to_string()).collect();
            buffer.replace_lines(range, &new);
            assert_eq!(buffer.text("\n"), expected);
            if expected != "a\nb\nc" {
                assert!(buffer.undo() && !buffer.can_undo());
                assert_eq!(buffer.text("\n"), "a\nb\nc");
            }
        };
        check(1..2, &["x", "y"], "a\nx\ny\nc");
        check(0..0, &["x"], "x\na\nb\nc");
        check(3..3, &["x", ""], "a\nb\nc\nx\n");
        check(1..2, &[], "a\nc");
        check(1..3, &[], "a");
        check(0..3, &[], "");
        check(1..1, &[], "a\nb\nc");
        check(1..2, &[""], "a\n\nc");
    }

    #[test]
    fn typing_merges_into_one_undo_step_and_tracks_saved_state() {
        let mut b = Buffer::new("ab");
        b.set_caret(at(0, 1), false);
        b.insert("中");
        b.insert("文");
        assert_eq!(b.text("\n"), "a中文b");
        assert!(b.is_modified());
        b.mark_saved();
        assert!(!b.is_modified());
        b.insert("x");
        assert!(b.is_modified());
        assert!(b.undo());
        assert_eq!(b.text("\n"), "a中文b");
        assert!(!b.is_modified());
        assert!(b.undo());
        assert_eq!(b.text("\n"), "ab");
        assert!(b.is_modified());
        assert!(!b.undo());
        assert!(b.redo() && b.redo() && !b.redo());
        assert_eq!(b.text("\n"), "a中文xb");
    }

    #[test]
    fn multi_line_edits_undo_and_redo_exactly() {
        let mut b = Buffer::new("one\ntwo\nthree");
        b.select(at(0, 1)..at(2, 2));
        assert_eq!(b.selected_text(), "ne\ntwo\nth");
        b.replace(b.sel.range(), "X\r\nY\rZ");
        assert_eq!(b.text("\r\n"), "oX\r\nY\r\nZree");
        assert_eq!(b.sel.head, at(2, 1));
        b.undo();
        assert_eq!(b.text("\n"), "one\ntwo\nthree");
        assert_eq!(b.selected_text(), "ne\ntwo\nth");
        b.redo();
        assert_eq!(b.text("\n"), "oX\nY\nZree");
    }

    #[test]
    fn random_edits_undo_back_to_the_start_and_redo_to_the_end() {
        let original = "fn main() {\n\tprintln!(\"中文\");\n}\n";
        let mut b = Buffer::new(original);
        let mut seed = 7usize;
        let mut below = |n: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345) & 0x7fff_ffff;
            (seed >> 8) % n.max(1)
        };
        for _ in 0..500 {
            let pick = |b: &Buffer, below: &mut dyn FnMut(usize) -> usize| {
                let line = below(b.lines.len());
                let chars = b.lines[line].chars().count();
                at(line, byte_col(&b.lines[line], below(chars + 1)))
            };
            let (x, y) = (pick(&b, &mut below), pick(&b, &mut below));
            match below(7) {
                0 => {
                    b.set_caret(x, false);
                    b.insert("字");
                }
                1 => {
                    b.set_caret(x, false);
                    b.newline();
                }
                2 => {
                    b.set_caret(x, false);
                    b.backspace(true);
                }
                3 => {
                    b.set_caret(x, false);
                    b.delete(false);
                }
                4 => {
                    b.select(x.min(y)..x.max(y));
                    b.indent();
                }
                5 => {
                    b.select(x.min(y)..x.max(y));
                    b.outdent();
                }
                _ => b.replace(x..x, "a\nb"),
            }
        }
        let last = b.text("\n");
        while b.undo() {}
        assert_eq!(b.text("\n"), original);
        assert!(!b.is_modified());
        while b.redo() {}
        assert_eq!(b.text("\n"), last);
    }

    #[test]
    fn caret_moves_by_character_word_and_line() {
        let mut b = Buffer::new("  foo_1 中文.bar\nx\n12345678");
        b.move_horizontal(true, true, false);
        assert_eq!(b.sel.head, at(0, 7));
        b.move_horizontal(true, false, false);
        b.move_horizontal(true, false, false);
        assert_eq!(b.sel.head, at(0, 11));
        b.move_vertical(1, false);
        assert_eq!(b.sel.head, at(1, 1));
        // 經過短行之後回到原本的欄。
        b.move_vertical(1, true);
        assert_eq!(b.sel.head, at(2, 8));
        b.move_vertical(-9, false);
        assert_eq!(b.sel.head, at(0, 11));
        b.move_home(false);
        assert_eq!(b.sel.head, at(0, 2));
        b.move_home(false);
        assert_eq!(b.sel.head, at(0, 0));
        b.select_word(at(0, 3));
        assert_eq!(b.selected_text(), "foo_1");
        b.move_horizontal(false, false, false);
        assert_eq!(b.sel.head, at(0, 2));
    }

    #[test]
    fn newline_keeps_indent_and_tab_indents_blocks() {
        let mut b = Buffer::new("\tif x {\n\ty\n");
        b.set_caret(at(0, 7), false);
        b.newline();
        assert_eq!(b.lines[1], "\t");
        b.undo();
        b.select(at(0, 0)..at(2, 0));
        b.indent();
        assert_eq!(b.text("\n"), "\t\tif x {\n\t\ty\n");
        b.outdent();
        b.outdent();
        assert_eq!(b.text("\n"), "if x {\ny\n");
    }
}
