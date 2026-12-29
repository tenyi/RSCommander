//! 搜尋與取代；逐行比對，不支援跨行。

use std::ops::Range;

use regex::{NoExpand, Regex, RegexBuilder};

use super::buffer::{Buffer, Pos};

#[derive(Default)]
pub(crate) struct Find {
    pub(crate) open: bool,
    pub(crate) query: String,
    pub(crate) replacement: String,
    pub(crate) match_case: bool,
    pub(crate) regex: bool,
}

impl Find {
    /// 沒有輸入時回傳 `None`；語法錯誤時回傳錯誤訊息。
    pub(crate) fn compile(&self) -> Result<Option<Regex>, String> {
        if self.query.is_empty() {
            return Ok(None);
        }
        let pattern = if self.regex {
            self.query.clone()
        } else {
            regex::escape(&self.query)
        };
        RegexBuilder::new(&pattern)
            .case_insensitive(!self.match_case)
            .build()
            .map(Some)
            .map_err(|err| err.to_string())
    }

    /// 若選取範圍正好是一個符合處就取代它；回傳是否有取代。
    pub(crate) fn replace_current(&self, buffer: &mut Buffer, re: &Regex) -> bool {
        let Range { start, end } = buffer.sel.range();
        if start.line != end.line || start == end {
            return false;
        }
        let line = &buffer.lines[start.line];
        let Some(caps) = re.captures_at(line, start.col) else {
            return false;
        };
        if caps.get_match().range() != (start.col..end.col) {
            return false;
        }
        let mut new = String::new();
        if self.regex {
            caps.expand(&self.replacement, &mut new);
        } else {
            new.clone_from(&self.replacement);
        }
        buffer.replace(start..end, &new);
        true
    }

    /// 取代全部，算一次復原；回傳取代的數量。
    pub(crate) fn replace_all(&self, buffer: &mut Buffer, re: &Regex) -> usize {
        let mut count = 0;
        let mut changed: Option<Range<usize>> = None;
        let mut new = Vec::new();
        for (index, line) in buffer.lines.iter().enumerate() {
            let hits = re.find_iter(line).count();
            if hits > 0 {
                count += hits;
                changed = Some(changed.map_or(index, |c| c.start)..index + 1);
            }
            if changed.is_some() {
                new.push(if hits == 0 {
                    line.clone()
                } else if self.regex {
                    re.replace_all(line, self.replacement.as_str()).into_owned()
                } else {
                    re.replace_all(line, NoExpand(&self.replacement))
                        .into_owned()
                });
            }
        }
        if let Some(range) = changed {
            new.truncate(range.len());
            let end = Pos::new(range.end - 1, buffer.lines[range.end - 1].len());
            let caret = buffer.sel.head;
            buffer.replace(Pos::new(range.start, 0)..end, &new.join("\n"));
            let line = caret.line.min(buffer.lines.len() - 1);
            let text = &buffer.lines[line];
            let col = (0..=caret.col.min(text.len()))
                .rev()
                .find(|c| text.is_char_boundary(*c))
                .unwrap_or(0);
            buffer.set_caret(Pos::new(line, col), false);
        }
        count
    }
}

/// 選取下一個（或上一個）符合處，找到檔尾後從頭繼續；回傳是否找到。
pub(crate) fn select_next(buffer: &mut Buffer, re: &Regex, forward: bool) -> bool {
    let Range { start, end } = buffer.sel.range();
    let total = buffer.lines.len();
    let origin = if forward { end } else { start };
    // 最後再看一次起始行，涵蓋游標另一側的符合處。
    for step in 0..=total {
        let line = if forward {
            (origin.line + step) % total
        } else {
            (origin.line + total - step % total) % total
        };
        let first = step == 0;
        let hit = |m: &regex::Match<'_>| {
            !m.is_empty()
                && (!first
                    || if forward {
                        m.start() >= origin.col
                    } else {
                        m.end() <= origin.col
                    })
        };
        let mut hits = re.find_iter(&buffer.lines[line]).filter(hit);
        let found = if forward { hits.next() } else { hits.last() };
        if let Some(range) = found.map(|m| m.range()) {
            buffer.select(Pos::new(line, range.start)..Pos::new(line, range.end));
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_wraps_in_both_directions() {
        let mut b = Buffer::new("Foo foo\nbar\nfoo");
        let find = Find {
            query: "foo".into(),
            ..Find::default()
        };
        let re = find.compile().unwrap().unwrap();
        let mut seen = |forward| {
            assert!(select_next(&mut b, &re, forward));
            (b.sel.anchor.line, b.sel.anchor.col)
        };
        assert_eq!(
            [(); 4].map(|()| seen(true)),
            [(0, 0), (0, 4), (2, 0), (0, 0)]
        );
        assert_eq!([(); 3].map(|()| seen(false)), [(2, 0), (0, 4), (0, 0)]);
        assert!(!select_next(&mut b, &Regex::new("zzz").unwrap(), true));
        // 只能比對到空字串的樣式不可卡住。
        assert!(!select_next(&mut b, &Regex::new("x*").unwrap(), true));
    }

    #[test]
    fn replace_supports_groups_and_undoes_in_one_step() {
        let text = "a=1\nkeep\nb=22 c=3\nend";
        let mut b = Buffer::new(text);
        let mut find = Find {
            query: r"(\w)=(\d+)".into(),
            replacement: "$2:$1".into(),
            regex: true,
            ..Find::default()
        };
        let re = find.compile().unwrap().unwrap();
        assert!(!find.replace_current(&mut b, &re));
        select_next(&mut b, &re, true);
        assert!(find.replace_current(&mut b, &re));
        assert_eq!(b.lines[0], "1:a");
        assert_eq!(find.replace_all(&mut b, &re), 2);
        assert_eq!(b.text("\n"), "1:a\nkeep\n22:b 3:c\nend");
        b.undo();
        b.undo();
        assert_eq!(b.text("\n"), text);

        // 非正則模式的 `$2` 與 `.` 都是一般文字。
        find.regex = false;
        find.query = "1".into();
        let re = find.compile().unwrap().unwrap();
        assert_eq!(find.replace_all(&mut b, &re), 1);
        assert_eq!(b.lines[0], "a=$2:$1");
        find.query = ".".into();
        assert_eq!(
            find.replace_all(&mut b, &find.compile().unwrap().unwrap()),
            0
        );
        find.regex = true;
        find.query = "(".into();
        assert!(find.compile().is_err());
    }
}
