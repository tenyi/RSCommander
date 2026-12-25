//! 試算表預覽：`calamine` 讀取儲存格，格線只繪製可見範圍。

use std::io::Cursor;

use calamine::{Data, Reader, SheetType, SheetVisible, open_workbook_auto_from_rs};
use eframe::egui::{self, Align, Align2, Color32, FontId, Layout, Rect, Stroke, UiBuilder, Vec2};

/// 全部工作表合計最多保留的儲存格數。
const MAX_CELLS: usize = 1_000_000;
/// ZIP 格式宣告的解壓縮後大小上限，避免解壓縮炸彈。
const MAX_UNPACKED_BYTES: u64 = 1024 * 1024 * 1024;
/// 估算欄寬時檢查的列數。
const WIDTH_SAMPLE_ROWS: usize = 300;

#[derive(Default)]
struct Cell {
    text: String,
    /// 數字與日期靠右。
    right: bool,
}

struct Sheet {
    name: String,
    /// 資料第一列／第一欄在工作表中的位置（從 0 起算）。
    first_row: usize,
    first_col: usize,
    rows: Vec<Vec<Cell>>,
    /// 各欄左緣位置，最後一項是總寬度（以字型大小為單位）。
    edges: Vec<f32>,
    /// 讀取失敗或內容被截斷的說明。
    notice: Option<String>,
}

pub(super) struct Workbook {
    sheets: Vec<Sheet>,
}

pub(super) fn parse(bytes: &[u8]) -> Result<Workbook, String> {
    if bytes.starts_with(b"PK") {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(unreadable)?;
        let unpacked: u64 = (0..archive.len())
            .filter_map(|i| archive.by_index_raw(i).ok().map(|f| f.size()))
            .fold(0, u64::saturating_add);
        if unpacked > MAX_UNPACKED_BYTES {
            return Err(unreadable("too large"));
        }
    }
    let mut book = open_workbook_auto_from_rs(Cursor::new(bytes)).map_err(unreadable)?;
    let names: Vec<String> = book
        .sheets_metadata()
        .iter()
        .filter(|s| s.typ == SheetType::WorkSheet && s.visible == SheetVisible::Visible)
        .map(|s| s.name.clone())
        .collect();
    let mut budget = MAX_CELLS;
    let sheets: Vec<Sheet> = names
        .into_iter()
        .map(|name| match book.worksheet_range(&name) {
            Ok(range) => {
                let (row, col) = range.start().unwrap_or_default();
                let mut truncated = false;
                let mut rows = Vec::new();
                for source in range.rows() {
                    let used = source.iter().rposition(|c| *c != Data::Empty);
                    let used = used.map_or(0, |last| last + 1);
                    // 空白列也占用額度，避免只有末端有值的巨大工作表。
                    if budget <= used {
                        truncated = true;
                        break;
                    }
                    budget -= used + 1;
                    rows.push(source[..used].iter().map(cell_from_data).collect());
                }
                let notice = truncated.then(|| tr!("(truncated preview)").to_string());
                build_sheet(name, row as usize, col as usize, rows, notice)
            }
            Err(err) => build_sheet(name, 0, 0, Vec::new(), Some(unreadable(err))),
        })
        .collect();
    if sheets.is_empty() {
        return Err(tr!("This workbook has no visible sheets.").to_string());
    }
    Ok(Workbook { sheets })
}

fn unreadable(err: impl std::fmt::Display) -> String {
    tr!("Cannot read workbook: {}", err)
}

fn build_sheet(
    name: String,
    first_row: usize,
    first_col: usize,
    rows: Vec<Vec<Cell>>,
    notice: Option<String>,
) -> Sheet {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut widths = vec![4.0_f32; columns];
    for row in rows.iter().take(WIDTH_SAMPLE_ROWS) {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = width.max(text_width(&cell.text) + 1.2).min(26.0);
        }
    }
    let mut edges = vec![0.0];
    let mut x = 0.0;
    for width in widths {
        x += width;
        edges.push(x);
    }
    Sheet {
        name,
        first_row,
        first_col,
        rows,
        edges,
        notice,
    }
}

/// 粗估文字寬度（em）；全形字約為半形字的兩倍寬。
fn text_width(text: &str) -> f32 {
    text.chars()
        .take(60)
        .map(|c| if c < '\u{1100}' { 0.58 } else { 1.0 })
        .sum()
}

fn cell_from_data(data: &Data) -> Cell {
    let (text, right) = match data {
        Data::Float(value) => (format_number(*value), true),
        Data::Int(value) => (value.to_string(), true),
        Data::DateTime(value) if value.is_duration() => {
            let minutes = (value.as_f64() * 24.0 * 60.0).round() as i64;
            (format!("{}:{:02}", minutes / 60, minutes % 60), true)
        }
        Data::DateTime(value) => {
            let (y, mo, d, h, mi, s, _) = value.to_ymd_hms_milli();
            let time = if s == 0 {
                format!("{h:02}:{mi:02}")
            } else {
                format!("{h:02}:{mi:02}:{s:02}")
            };
            let text = if value.as_f64() < 1.0 {
                time
            } else if value.as_f64().fract() == 0.0 {
                format!("{y:04}-{mo:02}-{d:02}")
            } else {
                format!("{y:04}-{mo:02}-{d:02} {time}")
            };
            (text, true)
        }
        Data::Bool(value) => (value.to_string().to_uppercase(), false),
        other => (other.to_string().replace(['\n', '\r', '\t'], " "), false),
    };
    Cell { text, right }
}

/// 和試算表軟體一樣只保留 15 位有效數字，避免 `0.30000000000000004`。
fn format_number(value: f64) -> String {
    let rounded: f64 = format!("{value:.14e}").parse().unwrap_or(value);
    if rounded != 0.0 && !(1e-9..1e15).contains(&rounded.abs()) {
        format!("{rounded:E}")
    } else {
        rounded.to_string()
    }
}

/// 從 0 起算的欄號轉為 `A`、`Z`、`AA` 這類名稱。
fn column_name(mut index: usize) -> String {
    let mut name = Vec::new();
    loop {
        name.push(b'A' + (index % 26) as u8);
        if index < 26 {
            break;
        }
        index = index / 26 - 1;
    }
    name.reverse();
    String::from_utf8(name).unwrap_or_default()
}

pub(super) struct SheetView {
    book: Workbook,
    current: usize,
}

impl SheetView {
    pub(super) fn new(book: Workbook) -> Self {
        Self { book, current: 0 }
    }

    pub(super) fn sheet_count(&self) -> usize {
        self.book.sheets.len()
    }

    pub(super) fn text(&self) -> String {
        let mut out = String::new();
        for sheet in &self.book.sheets {
            out.push_str(&format!("[{}]\n", sheet.name));
            for row in &sheet.rows {
                for (i, cell) in row.iter().enumerate() {
                    if i > 0 {
                        out.push('\t');
                    }
                    out.push_str(&cell.text);
                }
                out.push('\n');
            }
            out.push('\n');
        }
        out
    }

    pub(super) fn ui(&mut self, ui: &mut egui::Ui, max_height: f32) {
        let top = ui.cursor().top();
        egui::ScrollArea::horizontal()
            .id_salt("sheet_tabs")
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (i, sheet) in self.book.sheets.iter().enumerate() {
                        if ui
                            .selectable_label(i == self.current, &sheet.name)
                            .clicked()
                        {
                            self.current = i;
                        }
                    }
                });
            });
        let sheet = &self.book.sheets[self.current];
        if let Some(notice) = &sheet.notice {
            ui.label(notice.as_str());
        }
        if sheet.rows.is_empty() {
            if sheet.notice.is_none() {
                ui.label(tr!("(empty)"));
            }
            return;
        }
        let height = (max_height - (ui.cursor().top() - top)).max(60.0);
        ui.push_id(self.current, |ui| grid_ui(ui, sheet, height));
    }
}

fn grid_ui(ui: &mut egui::Ui, sheet: &Sheet, height: f32) {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let em = font.size;
    let row_height = em + 8.0;
    let last_row = sheet.first_row + sheet.rows.len();
    let gutter = (last_row.to_string().len() as f32 * 0.6 + 1.2) * em;
    let columns = sheet.edges.len() - 1;
    let line = Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color);

    let (area, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), height),
        egui::Sense::hover(),
    );
    let body = Rect::from_min_max(area.min + Vec2::new(gutter, row_height), area.max);
    let mut body_ui = ui.new_child(UiBuilder::new().max_rect(body));
    let mut visible = (0..0, 0..0);
    let output = egui::ScrollArea::both()
        .auto_shrink([false, false])
        .show_viewport(&mut body_ui, |ui, viewport| {
            let origin = ui.max_rect().min;
            ui.set_min_size(Vec2::new(
                sheet.edges[columns] * em,
                sheet.rows.len() as f32 * row_height,
            ));
            let first = (viewport.top() / row_height).max(0.0) as usize;
            let last =
                ((viewport.bottom() / row_height).ceil().max(0.0) as usize).min(sheet.rows.len());
            let left = sheet.edges.partition_point(|x| x * em <= viewport.left());
            let right = sheet.edges.partition_point(|x| x * em < viewport.right());
            visible = (
                first.min(last)..last,
                left.saturating_sub(1)..right.min(columns),
            );
            for r in visible.0.clone() {
                let y = origin.y + r as f32 * row_height;
                for c in visible.1.clone() {
                    let rect = Rect::from_min_max(
                        egui::pos2(origin.x + sheet.edges[c] * em, y),
                        egui::pos2(origin.x + sheet.edges[c + 1] * em, y + row_height),
                    );
                    ui.painter().hline(rect.x_range(), rect.bottom(), line);
                    ui.painter().vline(rect.right(), rect.y_range(), line);
                    let Some(cell) = sheet.rows[r].get(c).filter(|c| !c.text.is_empty()) else {
                        continue;
                    };
                    let layout = if cell.right {
                        Layout::right_to_left(Align::Center)
                    } else {
                        Layout::left_to_right(Align::Center)
                    };
                    let builder = UiBuilder::new()
                        .id_salt((r, c))
                        .max_rect(rect.shrink2(Vec2::new(4.0, 0.0)))
                        .layout(layout);
                    ui.scope_builder(builder, |ui| {
                        ui.add(egui::Label::new(cell.text.as_str()).truncate());
                    });
                }
            }
        });

    // 固定的欄名與列號，跟著捲動位置移動。
    let origin = output.inner_rect.min - output.state.clamped_offset();
    let header = Header {
        fill: ui.visuals().faint_bg_color,
        text: ui.visuals().weak_text_color(),
        font: FontId::proportional(em * 0.85),
        line,
    };
    let top_strip = Rect::from_min_max(
        egui::pos2(body.left(), area.top()),
        egui::pos2(output.inner_rect.right(), body.top()),
    );
    let side_strip = Rect::from_min_max(
        egui::pos2(area.left(), body.top()),
        egui::pos2(body.left(), output.inner_rect.bottom()),
    );
    let painter = ui.painter_at(top_strip);
    for c in visible.1 {
        let rect = Rect::from_min_max(
            egui::pos2(origin.x + sheet.edges[c] * em, top_strip.top()),
            egui::pos2(origin.x + sheet.edges[c + 1] * em, top_strip.bottom()),
        );
        header.paint(&painter, rect, column_name(sheet.first_col + c));
    }
    let painter = ui.painter_at(side_strip);
    for r in visible.0 {
        let y = origin.y + r as f32 * row_height;
        let rect = Rect::from_min_max(
            egui::pos2(side_strip.left(), y),
            egui::pos2(side_strip.right(), y + row_height),
        );
        header.paint(&painter, rect, (sheet.first_row + r + 1).to_string());
    }
}

struct Header {
    fill: Color32,
    text: Color32,
    font: FontId,
    line: Stroke,
}

impl Header {
    fn paint(&self, painter: &egui::Painter, rect: Rect, label: String) {
        painter.rect_filled(rect, 0.0, self.fill);
        painter.hline(rect.x_range(), rect.bottom(), self.line);
        painter.vline(rect.right(), rect.y_range(), self.line);
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            self.font.clone(),
            self.text,
        );
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::docview::tests::zip_bytes;

    /// 兩個可見工作表與一個隱藏工作表；資料從 B2 開始。
    pub(crate) fn sample_xlsx() -> Vec<u8> {
        let main = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
        let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        let package = "http://schemas.openxmlformats.org/package/2006";
        let sheet = |cells: &str| {
            format!("<worksheet xmlns=\"{main}\"><sheetData>{cells}</sheetData></worksheet>")
        };
        zip_bytes(&[
            (
                "[Content_Types].xml",
                &format!("<Types xmlns=\"{package}/content-types\"/>"),
            ),
            (
                "_rels/.rels",
                &format!(
                    "<Relationships xmlns=\"{package}/relationships\"><Relationship Id=\"rId1\" \
                     Type=\"{rel}/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>"
                ),
            ),
            (
                "xl/workbook.xml",
                &format!(
                    "<workbook xmlns=\"{main}\" xmlns:r=\"{rel}\"><sheets>\
                     <sheet name=\"Stock\" sheetId=\"1\" r:id=\"rId1\"/>\
                     <sheet name=\"Other\" sheetId=\"2\" r:id=\"rId2\"/>\
                     <sheet name=\"Secret\" sheetId=\"3\" state=\"hidden\" r:id=\"rId2\"/>\
                     </sheets></workbook>"
                ),
            ),
            (
                "xl/_rels/workbook.xml.rels",
                &format!(
                    "<Relationships xmlns=\"{package}/relationships\">\
                     <Relationship Id=\"rId1\" Type=\"{rel}/worksheet\" Target=\"worksheets/sheet1.xml\"/>\
                     <Relationship Id=\"rId2\" Type=\"{rel}/worksheet\" Target=\"worksheets/sheet2.xml\"/>\
                     </Relationships>"
                ),
            ),
            (
                "xl/worksheets/sheet1.xml",
                &sheet(
                    "<row r=\"2\"><c r=\"B2\" t=\"inlineStr\"><is><t>Bolt</t></is></c>\
                     <c r=\"C2\"><v>0.30000000000000004</v></c></row>",
                ),
            ),
            (
                "xl/worksheets/sheet2.xml",
                &sheet("<row r=\"1\"><c r=\"A1\" t=\"b\"><v>1</v></c></row>"),
            ),
        ])
    }

    #[test]
    fn reads_visible_sheets_with_their_position() {
        let book = parse(&sample_xlsx()).unwrap();
        let names: Vec<_> = book.sheets.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Stock", "Other"]);
        assert_eq!((book.sheets[0].first_row, book.sheets[0].first_col), (1, 1));
        let view = SheetView::new(book);
        assert_eq!(view.text(), "[Stock]\nBolt\t0.3\n\n[Other]\nTRUE\n\n");
    }

    #[test]
    fn formats_numbers_and_column_names() {
        assert_eq!(format_number(1234.5), "1234.5");
        assert_eq!(format_number(0.1 + 0.2), "0.3");
        assert_eq!(format_number(0.0), "0");
        assert_eq!(format_number(1.5e20), "1.5E20");
        let names: Vec<_> = [0, 25, 26, 701, 702].map(column_name).into();
        assert_eq!(names, ["A", "Z", "AA", "ZZ", "AAA"]);
    }
}
