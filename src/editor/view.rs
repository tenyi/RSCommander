//! 文字編輯區：只排版看得到的行與字元，檔案再大也不影響每幀成本。

use std::ops::Range;
use std::sync::Arc;

use eframe::egui::text::{CCursor, LayoutJob, TextFormat};
use eframe::egui::{
    self, Align2, Color32, Event, EventFilter, FontId, Galley, Id, ImeEvent, Key, Pos2, Rect, Role,
    Sense, Stroke, Vec2, WidgetInfo,
};

use super::buffer::{Buffer, Pos, byte_col};
use super::highlight::{Highlight, Span};

/// 超過這個長度的行只排版看得到的片段。
const WHOLE_LINE_BYTES: usize = 512;
/// 長行片段的起點每隔這麼多字元對齊一次，水平捲動時才不會抖動。
const SEGMENT_CHARS: usize = 64;
const SCROLLBAR_WIDTH: f32 = 12.0;

pub(crate) struct View {
    id: Id,
    /// 畫面最上方的列，含小數。
    pub(super) top: f32,
    /// 水平捲動的點數。
    pub(super) left: f32,
    /// 上一幀一頁的列數。
    pub(super) page: f32,
    /// 這一幀滑鼠點到的列。
    pub(super) clicked: Option<usize>,
    reveal: bool,
    focus: bool,
    /// 輸入法組字中的文字。
    preedit: String,
}

impl Default for View {
    fn default() -> Self {
        Self {
            focus: true,
            ..Self::new(Id::unique("editor_view"))
        }
    }
}

/// 比對視窗用的列對照：兩側的行對齊到共同的列。
pub(super) struct Rows<'a> {
    pub(super) lines: &'a [Option<usize>],
    pub(super) row_of: &'a [usize],
    pub(super) equal: &'a [bool],
    /// 目前差異所在的列。
    pub(super) current: Range<usize>,
    /// 某一列中不同的位元組範圍。
    pub(super) marks: &'a dyn Fn(usize) -> Vec<Range<usize>>,
    pub(super) mark_color: Color32,
}

impl Rows<'_> {
    /// 整行分成一般與標示的片段。
    pub(super) fn spans(&self, row: usize, len: usize, color: Color32) -> Vec<Span> {
        let mut spans = Vec::new();
        let mut push = |range: Range<usize>, color: Color32| {
            if !range.is_empty() {
                spans.push(Span {
                    range,
                    rgb: [color.r(), color.g(), color.b()],
                    italic: false,
                });
            }
        };
        let mut at = 0;
        for mark in (self.marks)(row) {
            push(at..mark.start, color);
            at = mark.end;
            push(mark, self.mark_color);
        }
        push(at..len, color);
        spans
    }
}

/// 編輯區的外觀與行為。
pub(super) struct Look<'a> {
    pub(super) highlight: Option<&'a mut Highlight>,
    pub(super) rows: Option<Rows<'a>>,
    pub(super) font: FontId,
    pub(super) color: Color32,
    pub(super) enabled: bool,
    pub(super) label: &'a str,
}

impl Look<'_> {
    fn row_count(&self, buffer: &Buffer) -> usize {
        self.rows
            .as_ref()
            .map_or(buffer.lines.len(), |rows| rows.lines.len())
    }

    fn row_of(&self, line: usize) -> usize {
        self.rows.as_ref().map_or(line, |rows| rows.row_of[line])
    }

    fn line_of(&self, row: usize) -> Option<usize> {
        self.rows.as_ref().map_or(Some(row), |rows| rows.lines[row])
    }

    /// 最靠近某一列的行；空白列取下一行。
    fn nearest_line(&self, row: usize, buffer: &Buffer) -> usize {
        (row..self.row_count(buffer))
            .find_map(|row| self.line_of(row))
            .unwrap_or(buffer.lines.len() - 1)
    }
}

impl View {
    pub(super) fn new(id: Id) -> Self {
        Self {
            id,
            top: 0.0,
            left: 0.0,
            page: 1.0,
            clicked: None,
            reveal: false,
            focus: false,
            preedit: String::new(),
        }
    }
}

/// 一行中已排版的片段。
struct Segment {
    galley: Arc<Galley>,
    /// 片段左緣相對行首的位置。
    x: f32,
    bytes: Range<usize>,
}

impl Segment {
    fn x_of(&self, line: &str, col: usize) -> f32 {
        let col = col.clamp(self.bytes.start, self.bytes.end);
        let chars = line[self.bytes.start..col].chars().count();
        self.x + self.galley.pos_from_cursor(CCursor::new(chars)).left()
    }

    fn col_at(&self, line: &str, x: f32) -> usize {
        let cursor = self.galley.cursor_from_pos(Vec2::new(x - self.x, 0.0));
        let text = &line[self.bytes.clone()];
        self.bytes.start + byte_col(text, cursor.index.into())
    }
}

impl View {
    pub(crate) fn has_focus(&self, ctx: &egui::Context) -> bool {
        ctx.memory(|m| m.has_focus(self.id))
    }

    /// 下一幀捲動到游標處。
    pub(crate) fn reveal(&mut self) {
        self.reveal = true;
    }

    /// 下一幀取得鍵盤焦點。
    pub(crate) fn focus(&mut self) {
        self.focus = true;
    }

    /// 處理鍵盤輸入，要在 `show` 之前呼叫。唯讀時只接受移動、選取與複製。
    pub(super) fn keys(&mut self, ui: &egui::Ui, buffer: &mut Buffer, editable: bool) {
        if !self.has_focus(ui) {
            return;
        }
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                self.id,
                EventFilter {
                    tab: editable,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: false,
                },
            );
        });
        self.keyboard(ui, buffer, self.page as isize - 1, editable);
    }

    /// `look.rows` 必須對應 `buffer` 目前的內容。
    pub(super) fn show(&mut self, ui: &mut egui::Ui, buffer: &mut Buffer, mut look: Look<'_>) {
        let font = look.font.clone();
        let enabled = look.enabled;
        let (row, digit) =
            ui.fonts_mut(|f| (f.row_height(&font).ceil(), f.glyph_width(&font, '0')));
        let (outer, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
        let digits = buffer.lines.len().ilog10().max(2) + 1;
        let gutter = digit * (digits as f32 + 2.0);
        let mut area = outer;
        area.max.x -= SCROLLBAR_WIDTH;
        let mut text_area = area;
        text_area.min.x += gutter;

        let id = self.id;
        let sense = if enabled {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        };
        let response = ui
            .interact(area, id, sense)
            .on_hover_cursor(egui::CursorIcon::Text);
        if enabled && std::mem::take(&mut self.focus) || response.is_pointer_button_down_on() {
            response.request_focus();
        }
        let page = (area.height() / row).floor().max(1.0);
        self.page = page;
        if let Some(line) = buffer.take_dirty()
            && let Some(highlight) = &mut look.highlight
        {
            highlight.invalidate(line);
        }

        if response.hovered() {
            let delta = ui.input(|i| i.smooth_scroll_delta());
            self.top -= delta.y / row;
            self.left -= delta.x;
        }
        self.clicked = None;
        self.drag(ui, buffer, &response, text_area, row, &look);
        if std::mem::take(&mut self.reveal) {
            let head = buffer.sel.head;
            let line = look.row_of(head.line) as f32;
            self.top = self.top.clamp((line + 1.0 - page).min(line), line);
            let x = text_width(ui, &font, &buffer.lines[head.line][..head.col]);
            let room = (text_area.width() - digit * 4.0).max(digit);
            self.left = self.left.clamp((x - room).max(0.0), x);
        }
        // 最後一頁停在檔尾，不捲出空白。
        let total = look.row_count(buffer);
        let max_top = (total as f32 - page).max(0.0);
        self.scrollbar(ui, outer, total, page, max_top);
        self.top = self.top.clamp(0.0, max_top);
        self.left = self.left.max(0.0);

        let first = self.top as usize;
        let last = (first + page as usize + 2).min(total);
        if let Some(highlight) = &mut look.highlight
            && !highlight.update(&buffer.lines, first..last, ui.visuals().dark_mode)
        {
            ui.ctx().request_repaint();
        }
        self.paint(ui, buffer, &look, (area, text_area), row, first..last);
        let line = &buffer.lines[buffer.sel.head.line];
        response.widget_info(|| {
            let mut info = WidgetInfo::labeled(Role::MultilineTextInput, enabled, look.label);
            // 只提供目前這一行，避免每幀複製整份文件。
            info.current_text_value = Some(line.clone());
            info
        });
    }

    fn keyboard(&mut self, ui: &egui::Ui, buffer: &mut Buffer, page: isize, editable: bool) {
        let events = ui.input(|i| i.events.clone());
        let mac = cfg!(target_os = "macos");
        for event in events {
            let edits = match &event {
                Event::Copy => false,
                Event::Key { key, .. } => matches!(
                    key,
                    Key::Backspace | Key::Delete | Key::Enter | Key::Tab | Key::Z | Key::Y
                ),
                _ => true,
            };
            if edits && !editable {
                continue;
            }
            let mut used = true;
            match event {
                Event::Ime(ImeEvent::Preedit { text, .. }) => self.preedit = text,
                Event::Ime(ImeEvent::Commit(text)) => {
                    self.preedit.clear();
                    if !text.is_empty() {
                        buffer.insert(&text);
                    }
                }
                Event::Ime(ImeEvent::DeleteSurrounding {
                    before_chars,
                    after_chars,
                }) => {
                    for _ in 0..before_chars {
                        buffer.backspace(false);
                    }
                    for _ in 0..after_chars {
                        buffer.delete(false);
                    }
                }
                Event::Text(text) => {
                    if self.preedit.is_empty() && text != "\n" && text != "\r" {
                        buffer.insert(&text);
                    }
                }
                Event::Paste(text) => buffer.replace(buffer.sel.range(), &text),
                Event::Copy | Event::Cut => {
                    let text = buffer.selected_text();
                    if !text.is_empty() {
                        ui.ctx().copy_text(text);
                        if event == Event::Cut {
                            buffer.replace(buffer.sel.range(), "");
                        }
                    }
                }
                // 組字中的方向鍵與 Enter 屬於輸入法。
                Event::Key {
                    key,
                    pressed: true,
                    modifiers: m,
                    ..
                } if self.preedit.is_empty() => {
                    let word = if mac { m.alt } else { m.ctrl };
                    let edge = mac && m.command;
                    match key {
                        Key::ArrowLeft if edge => buffer.move_home(m.shift),
                        Key::ArrowRight if edge => buffer.move_end(m.shift),
                        Key::ArrowUp if edge => buffer.set_caret(Pos::default(), m.shift),
                        Key::ArrowDown if edge => buffer.set_caret(buffer.end(), m.shift),
                        Key::Home if m.command => buffer.set_caret(Pos::default(), m.shift),
                        Key::End if m.command => buffer.set_caret(buffer.end(), m.shift),
                        Key::ArrowLeft => buffer.move_horizontal(false, word, m.shift),
                        Key::ArrowRight => buffer.move_horizontal(true, word, m.shift),
                        Key::ArrowUp => buffer.move_vertical(-1, m.shift),
                        Key::ArrowDown => buffer.move_vertical(1, m.shift),
                        Key::PageUp => buffer.move_vertical(-page.max(1), m.shift),
                        Key::PageDown => buffer.move_vertical(page.max(1), m.shift),
                        Key::Home => buffer.move_home(m.shift),
                        Key::End => buffer.move_end(m.shift),
                        Key::Backspace => buffer.backspace(word),
                        Key::Delete => buffer.delete(word),
                        Key::Enter => buffer.newline(),
                        Key::Tab if m.shift => buffer.outdent(),
                        Key::Tab if !m.ctrl && !m.alt => buffer.indent(),
                        Key::A if m.command => {
                            buffer.select_all();
                            // 全選不移動畫面。
                            used = false;
                        }
                        Key::Z if m.command && m.shift => drop(buffer.redo()),
                        Key::Y if m.command => drop(buffer.redo()),
                        Key::Z if m.command => drop(buffer.undo()),
                        _ => used = false,
                    }
                }
                _ => used = false,
            }
            self.reveal |= used;
        }
    }

    /// 滑鼠點選、拖曳選取與連按兩下選字。
    fn drag(
        &mut self,
        ui: &egui::Ui,
        buffer: &mut Buffer,
        response: &egui::Response,
        area: Rect,
        row: f32,
        look: &Look<'_>,
    ) {
        let down = response.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_down());
        let double = response.double_clicked();
        let Some(pointer) = response.interact_pointer_pos().filter(|_| down || double) else {
            return;
        };
        // 拖到上下邊緣外時持續捲動。
        let beyond = (pointer.y - area.bottom()).max(0.0) + (pointer.y - area.top()).min(0.0);
        if beyond != 0.0 {
            self.top = (self.top + beyond / row * 0.2).max(0.0);
            ui.ctx().request_repaint();
        }
        let y = pointer.y.clamp(area.top(), area.bottom() - 1.0) - area.top();
        let at = ((self.top + y / row).max(0.0) as usize).min(look.row_count(buffer) - 1);
        self.clicked = Some(at);
        let line = look.nearest_line(at, buffer);
        let text = &buffer.lines[line];
        let segment = self.layout(ui, text, &[], &look.font, Color32::WHITE, area.width());
        let pos = Pos::new(
            line,
            segment.col_at(text, pointer.x - area.left() + self.left),
        );
        if double {
            buffer.select_word(pos);
        } else {
            let pressed = ui.input(|i| i.pointer.primary_pressed());
            let extend = !pressed || ui.input(|i| i.modifiers.shift);
            buffer.set_caret(pos, extend);
        }
    }

    fn scrollbar(&mut self, ui: &egui::Ui, outer: Rect, lines: usize, page: f32, max_top: f32) {
        if max_top <= 0.0 {
            return;
        }
        let mut track = outer;
        track.min.x = track.max.x - SCROLLBAR_WIDTH;
        let height = (track.height() * page / lines as f32).clamp(24.0, track.height());
        let travel = (track.height() - height).max(1.0);
        let response = ui.interact(track, self.id.with("scrollbar"), Sense::click_and_drag());
        if let Some(pointer) = response.interact_pointer_pos() {
            let at = (pointer.y - track.top() - height / 2.0) / travel;
            self.top = at.clamp(0.0, 1.0) * max_top;
        }
        let top = track.top() + self.top.clamp(0.0, max_top) / max_top * travel;
        let handle = Rect::from_min_size(
            Pos2::new(track.left() + 2.0, top),
            Vec2::new(SCROLLBAR_WIDTH - 4.0, height),
        );
        let visuals = ui.style().interact(&response);
        ui.painter()
            .rect_filled(handle, 4.0, visuals.fg_stroke.color.gamma_multiply(0.5));
    }

    /// 排版一行；很長的行只排版 `width` 範圍內看得到的片段。
    fn layout(
        &self,
        ui: &egui::Ui,
        line: &str,
        spans: &[Span],
        font: &FontId,
        color: Color32,
        width: f32,
    ) -> Segment {
        let (mut bytes, mut x) = (0..line.len(), 0.0);
        if line.len() > WHOLE_LINE_BYTES {
            let mut at = 0.0;
            ui.fonts_mut(|f| {
                let ascii = f.glyph_width(font, '0');
                for (count, (byte, c)) in line.char_indices().enumerate() {
                    if count % SEGMENT_CHARS == 0 {
                        if at <= self.left {
                            (bytes.start, x) = (byte, at);
                        } else if at > self.left + width {
                            bytes.end = byte;
                            break;
                        }
                    }
                    at += if c.is_ascii_graphic() || c == ' ' {
                        ascii
                    } else {
                        f.glyph_width(font, c)
                    };
                }
            });
        }
        let mut job = LayoutJob::default();
        let mut push = |range: Range<usize>, color, italics| {
            let range = range.start.max(bytes.start)..range.end.min(bytes.end);
            if !range.is_empty() {
                let format = TextFormat {
                    font_id: font.clone(),
                    color,
                    italics,
                    ..Default::default()
                };
                job.append(&line[range], 0.0, format);
            }
        };
        if spans.is_empty() {
            push(0..line.len(), color, false);
        }
        for span in spans {
            let [r, g, b] = span.rgb;
            push(span.range.clone(), Color32::from_rgb(r, g, b), span.italic);
        }
        Segment {
            galley: ui.fonts_mut(|f| f.layout_job(job)),
            x,
            bytes,
        }
    }

    fn paint(
        &self,
        ui: &egui::Ui,
        buffer: &Buffer,
        look: &Look<'_>,
        (area, text_area): (Rect, Rect),
        row: f32,
        shown: Range<usize>,
    ) {
        let (font, color) = (&look.font, look.color);
        let visuals = ui.visuals();
        let painter = ui.painter_at(area);
        painter.rect_filled(area, 0.0, visuals.extreme_bg_color);
        let clipped = painter.with_clip_rect(text_area);
        let Range { start, end } = buffer.sel.range();
        let head = buffer.sel.head;
        for at in shown {
            let y = area.top() + (at as f32 - self.top) * row;
            let mut number_color = visuals.weak_text_color();
            if let Some(rows) = &look.rows
                && !rows.equal[at]
            {
                number_color = rows.mark_color;
                let strong = rows.current.contains(&at);
                let tint = color.gamma_multiply(if strong { 0.2 } else { 0.09 });
                let size = Vec2::new(area.width(), row);
                painter.rect_filled(
                    Rect::from_min_size(Pos2::new(area.left(), y), size),
                    0.0,
                    tint,
                );
            }
            let Some(index) = look.line_of(at) else {
                continue;
            };
            let line = &buffer.lines[index];
            painter.text(
                Pos2::new(text_area.left() - 8.0, y),
                Align2::RIGHT_TOP,
                index + 1,
                font.clone(),
                number_color,
            );
            let spans = match (&look.highlight, &look.rows) {
                (Some(highlight), _) => highlight.spans(index),
                (None, Some(rows)) if !rows.equal[at] => rows.spans(at, line.len(), color).into(),
                _ => Default::default(),
            };
            let segment = self.layout(ui, line, &spans, font, color, text_area.width());
            let origin = Pos2::new(text_area.left() - self.left, y);
            if start != end && (start.line..=end.line).contains(&index) {
                let from = if index == start.line {
                    segment.x_of(line, start.col)
                } else {
                    0.0
                };
                let to = if index == end.line {
                    segment.x_of(line, end.col)
                } else {
                    // 多畫一小段代表選到了換行。
                    segment.x_of(line, line.len()) + row * 0.4
                };
                let rect =
                    Rect::from_min_max(origin + Vec2::new(from, 0.0), origin + Vec2::new(to, row));
                clipped.rect_filled(rect, 0.0, visuals.selection.bg_fill.gamma_multiply(0.6));
            }
            clipped.galley(
                origin + Vec2::new(segment.x, 0.0),
                segment.galley.clone(),
                color,
            );
            if index == head.line
                && segment.bytes.start <= head.col
                && head.col <= segment.bytes.end
            {
                let at = origin + Vec2::new(segment.x_of(line, head.col), 0.0);
                self.paint_caret(ui, &clipped, at, row, font, color, text_area);
            }
        }
    }

    #[allow(clippy::too_many_arguments)] // 同上
    fn paint_caret(
        &self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        mut at: Pos2,
        row: f32,
        font: &FontId,
        color: Color32,
        area: Rect,
    ) {
        if !self.has_focus(ui) {
            return;
        }
        if !self.preedit.is_empty() {
            let galley = painter.layout_no_wrap(self.preedit.clone(), font.clone(), color);
            let rect = Rect::from_min_size(at, Vec2::new(galley.size().x, row));
            painter.rect_filled(rect, 0.0, ui.visuals().extreme_bg_color);
            painter.galley(at, galley, color);
            painter.hline(rect.x_range(), rect.bottom() - 1.0, Stroke::new(1.0, color));
            at.x = rect.right();
        }
        let caret = Rect::from_min_size(at, Vec2::new(1.5, row));
        painter.rect_filled(caret, 0.0, color);
        ui.output_mut(|o| {
            o.mutable_text_under_cursor = true;
            o.ime = Some(egui::output::IMEOutput {
                purpose: egui::IMEPurpose::Normal,
                rect: area,
                cursor_rect: caret,
                should_interrupt_composition: false,
            });
        });
    }
}

fn text_width(ui: &egui::Ui, font: &FontId, text: &str) -> f32 {
    ui.fonts_mut(|f| text.chars().map(|c| f.glyph_width(font, c)).sum())
}
