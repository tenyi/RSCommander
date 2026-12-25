//! Word／PowerPoint 共用的內文模型與繪製（白色紙張、段落、表格與圖片）。

use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::text_selection::LabelSelectionState;
use eframe::egui::{
    self, Align, Color32, FontId, Rect, Role, Sense, Stroke, StrokeKind, UiBuilder, Vec2,
    WidgetInfo,
};

/// 紙張內容的最大寬度。
const MAX_PAPER_WIDTH: f32 = 860.0;
const PAPER_MARGIN: f32 = 24.0;
const CELL_PADDING: f32 = 5.0;
pub(super) const BODY_SIZE: f32 = 14.0;
const INK: Color32 = Color32::from_gray(0x1c);

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Style {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub size: f32,
    pub color: Option<Color32>,
}

#[derive(Clone, Debug)]
pub(super) struct Run {
    pub text: String,
    pub style: Style,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Marker {
    Bullet,
    Number(String),
}

#[derive(Clone, Debug)]
pub(super) struct Paragraph {
    pub runs: Vec<Run>,
    pub marker: Option<Marker>,
    pub indent: f32,
    pub align: Align,
    pub space_before: f32,
}

impl Default for Paragraph {
    fn default() -> Self {
        Self {
            runs: Vec::new(),
            marker: None,
            indent: 0.0,
            align: Align::Min,
            space_before: 0.0,
        }
    }
}

impl Paragraph {
    pub(super) fn text(&self) -> String {
        self.runs.iter().map(|r| r.text.as_str()).collect()
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct TableCell {
    pub paragraphs: Vec<Paragraph>,
    /// 橫跨的欄數。
    pub span: usize,
    pub fill: Option<Color32>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Table {
    /// 各欄的相對寬度。
    pub columns: Vec<f32>,
    pub rows: Vec<Vec<TableCell>>,
}

#[derive(Clone, Debug)]
pub(super) enum Block {
    Paragraph(Paragraph),
    Table(Table),
    Image {
        /// [`Document::images`] 的索引；`None` 表示格式不支援。
        image: Option<usize>,
        /// 文件指定的顯示寬度（點）。
        width: Option<f32>,
    },
    /// 投影片的開頭與編號。
    Slide(usize),
}

#[derive(Default)]
pub(super) struct Document {
    pub blocks: Vec<Block>,
    pub images: Vec<egui::ColorImage>,
}

impl Document {
    pub(super) fn from_plain_text(text: &str) -> Self {
        let blocks = text
            .lines()
            .map(|line| {
                Block::Paragraph(Paragraph {
                    runs: vec![Run {
                        text: line.replace('\t', "    "),
                        style: Style {
                            size: BODY_SIZE,
                            ..Default::default()
                        },
                    }],
                    ..Default::default()
                })
            })
            .collect();
        Self {
            blocks,
            images: Vec::new(),
        }
    }
}

pub(super) struct RichView {
    doc: Document,
    textures: Vec<Option<egui::TextureHandle>>,
    /// 各區塊在 `heights_width` 寬度下的高度；已知高度且在畫面外的區塊不必排版。
    heights: Vec<Option<f32>>,
    heights_width: f32,
}

impl RichView {
    pub(super) fn new(doc: Document) -> Self {
        Self {
            textures: vec![None; doc.images.len()],
            heights: vec![None; doc.blocks.len()],
            heights_width: 0.0,
            doc,
        }
    }

    pub(super) fn slide_count(&self) -> usize {
        self.doc
            .blocks
            .iter()
            .filter(|b| matches!(b, Block::Slide(_)))
            .count()
    }

    pub(super) fn text(&self) -> String {
        let mut out = String::new();
        for block in &self.doc.blocks {
            match block {
                Block::Paragraph(p) => {
                    if let Some(Marker::Number(number)) = &p.marker {
                        out.push_str(number);
                        out.push(' ');
                    }
                    out.push_str(&p.text());
                    out.push('\n');
                }
                Block::Table(table) => {
                    for row in &table.rows {
                        let cells: Vec<String> = row
                            .iter()
                            .map(|cell| {
                                let lines: Vec<_> =
                                    cell.paragraphs.iter().map(Paragraph::text).collect();
                                lines.join(" ").replace('\n', " ")
                            })
                            .collect();
                        out.push_str(&cells.join("\t"));
                        out.push('\n');
                    }
                }
                Block::Image { .. } => {}
                Block::Slide(number) => {
                    out.push_str(&format!("\n--- {number} ---\n"));
                }
            }
        }
        out
    }

    pub(super) fn ui(&mut self, ui: &mut egui::Ui, max_height: f32) {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .max_height(max_height)
            .show(ui, |ui| {
                let room = ui.available_width() - 4.0;
                let paper = room.min(MAX_PAPER_WIDTH);
                let left = ui.max_rect().left() + (room - paper) / 2.0;
                let top = ui.max_rect().top();
                let background = ui.painter().add(egui::Shape::Noop);
                let margin = PAPER_MARGIN.min(paper * 0.06);
                let content = Rect::from_min_size(
                    egui::pos2(left + margin, top + margin),
                    Vec2::new((paper - margin * 2.0).max(40.0), 0.0),
                );
                let bottom = ui
                    .scope_builder(UiBuilder::new().max_rect(content), |ui| {
                        ui.spacing_mut().item_spacing.y = 5.0;
                        self.blocks_ui(ui);
                        ui.min_rect().bottom()
                    })
                    .inner;
                let paper_rect = Rect::from_min_max(
                    egui::pos2(left, top),
                    egui::pos2(left + paper, bottom + margin),
                );
                ui.painter().set(
                    background,
                    egui::Shape::rect_filled(paper_rect, 2.0, Color32::WHITE),
                );
                ui.allocate_rect(paper_rect, Sense::hover());
            });
    }

    fn blocks_ui(&mut self, ui: &mut egui::Ui) {
        let width = ui.available_width();
        if self.heights_width != width {
            self.heights_width = width;
            self.heights.fill(None);
        }
        let clip = ui.clip_rect().expand(200.0);
        for (index, block) in self.doc.blocks.iter().enumerate() {
            let top = ui.cursor().top();
            if let Some(height) = self.heights[index]
                && (top + height < clip.top() || top > clip.bottom())
            {
                ui.allocate_space(Vec2::new(width, height));
                continue;
            }
            let response = ui.push_id(index, |ui| match block {
                Block::Paragraph(p) => paragraph_ui(ui, p),
                Block::Table(table) => table_ui(ui, table),
                Block::Image { image, width } => {
                    let Some(i) = *image else {
                        ui.colored_label(Color32::GRAY, tr!("[Picture]"));
                        return;
                    };
                    let source = &self.doc.images[i];
                    let texture = self.textures[i].get_or_insert_with(|| {
                        ui.ctx().load_texture(
                            format!("document_image_{i}"),
                            source.clone(),
                            egui::TextureOptions::LINEAR,
                        )
                    });
                    let natural = source.source_size();
                    let shown = width
                        .unwrap_or(natural.x)
                        .min(ui.available_width())
                        .max(1.0);
                    let size = Vec2::new(shown, shown * natural.y / natural.x.max(1.0));
                    ui.image((texture.id(), size));
                }
                Block::Slide(number) => {
                    if index > 0 {
                        ui.add_space(14.0);
                        let (rect, _) =
                            ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
                        ui.painter()
                            .rect_filled(rect, 0.0, Color32::from_gray(0xc4));
                    }
                    ui.colored_label(Color32::GRAY, tr!("Slide {}", number));
                }
            });
            self.heights[index] = Some(response.response.rect.height());
        }
    }
}

fn paragraph_ui(ui: &mut egui::Ui, p: &Paragraph) {
    ui.add_space(p.space_before);
    let width = ui.available_width();
    let indent = p.indent.min(width * 0.5);
    let job = layout_job(std::slice::from_ref(p), false, p.align, width - indent);
    let galley = ui.fonts_mut(|f| f.layout_job(job.clone()));
    let sense = if galley.is_empty() {
        Sense::hover()
    } else {
        Sense::click_and_drag() - Sense::FOCUSABLE
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, galley.size().y), sense);
    let text_rect = rect.with_min_x(rect.left() + indent);
    if let Some(marker) = &p.marker {
        let size = p.runs.first().map_or(BODY_SIZE, |r| r.style.size);
        let first_line = galley.rows.first().map_or(size, |row| row.height());
        let center = rect.top() + first_line / 2.0;
        match marker {
            // 直接畫圓點，不依賴字型是否有項目符號字元。
            Marker::Bullet => {
                ui.painter().circle_filled(
                    egui::pos2(text_rect.left() - 11.0, center),
                    size * 0.17,
                    INK,
                );
            }
            Marker::Number(number) => {
                ui.painter().text(
                    egui::pos2(text_rect.left() - 5.0, center),
                    egui::Align2::RIGHT_CENTER,
                    number,
                    FontId::proportional(size),
                    INK,
                );
            }
        }
    }
    let bold = p.runs.iter().any(|r| r.style.bold);
    let overlay = bold.then(|| layout_job(std::slice::from_ref(p), true, p.align, width - indent));
    paint_text(ui, &response, text_rect, p.align, galley, overlay);
}

/// 繪製可選取的文字；粗體以錯開半點再畫一次模擬，因為介面字型只載入一種字重。
fn paint_text(
    ui: &egui::Ui,
    response: &egui::Response,
    rect: Rect,
    align: Align,
    galley: std::sync::Arc<egui::Galley>,
    bold_overlay: Option<LayoutJob>,
) {
    let label = galley.text().to_string();
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &label));
    let x = match align {
        Align::Min => rect.left(),
        Align::Center => rect.center().x,
        Align::Max => rect.right(),
    };
    let pos = egui::pos2(x, rect.top());
    LabelSelectionState::label_text_selection(ui, response, pos, galley, INK, Stroke::NONE);
    if let Some(job) = bold_overlay {
        let galley = ui.fonts_mut(|f| f.layout_job(job));
        ui.painter().galley(pos + Vec2::new(0.5, 0.0), galley, INK);
    }
}

/// 把段落排成一份 `LayoutJob`；`bold_only` 時非粗體文字設為透明，供粗體疊印。
fn layout_job(paragraphs: &[Paragraph], bold_only: bool, align: Align, width: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = width.max(1.0);
    job.halign = align;
    for (i, p) in paragraphs.iter().enumerate() {
        let base = p.runs.first().map(|r| r.style.clone()).unwrap_or(Style {
            size: BODY_SIZE,
            ..Default::default()
        });
        if i > 0 {
            job.append("\n", 0.0, text_format(&base, bold_only));
        }
        match &p.marker {
            // 儲存格內的清單沒有縮排空間，直接把編號併入文字。
            Some(Marker::Number(number)) if paragraphs.len() > 1 => {
                job.append(&format!("{number} "), 0.0, text_format(&base, bold_only));
            }
            Some(Marker::Bullet) if paragraphs.len() > 1 => {
                job.append("- ", 0.0, text_format(&base, bold_only));
            }
            _ => {}
        }
        for run in &p.runs {
            job.append(&run.text, 0.0, text_format(&run.style, bold_only));
        }
        if p.runs.is_empty() {
            job.append("", 0.0, text_format(&base, bold_only));
        }
    }
    job
}

fn text_format(style: &Style, bold_only: bool) -> TextFormat {
    let color = if bold_only && !style.bold {
        Color32::TRANSPARENT
    } else {
        style.color.unwrap_or(INK)
    };
    let line = |on: bool| {
        if on {
            Stroke::new(1.0, color)
        } else {
            Stroke::NONE
        }
    };
    TextFormat {
        font_id: FontId::proportional(style.size),
        color,
        italics: style.italic,
        underline: line(style.underline),
        strikethrough: line(style.strike),
        ..Default::default()
    }
}

fn table_ui(ui: &mut egui::Ui, table: &Table) {
    let total: f32 = table.columns.iter().sum();
    let width = ui.available_width();
    if total <= 0.0 {
        return;
    }
    let columns: Vec<f32> = table.columns.iter().map(|c| c / total * width).collect();
    let border = Stroke::new(1.0, Color32::from_gray(0xa8));
    ui.spacing_mut().item_spacing.y = 0.0;
    for (r, row) in table.rows.iter().enumerate() {
        let mut next = 0;
        let mut height = BODY_SIZE + CELL_PADDING * 2.0;
        let mut cells = Vec::with_capacity(row.len());
        for cell in row {
            let end = (next + cell.span.max(1)).min(columns.len());
            let cell_width: f32 = columns[next.min(end)..end].iter().sum();
            let x: f32 = columns[..next.min(end)].iter().sum();
            next = end;
            let align = cell.paragraphs.first().map_or(Align::Min, |p| p.align);
            let inner = cell_width - CELL_PADDING * 2.0;
            let job = layout_job(&cell.paragraphs, false, align, inner);
            let galley = ui.fonts_mut(|f| f.layout_job(job));
            height = height.max(galley.size().y + CELL_PADDING * 2.0);
            cells.push((cell, x, cell_width, align, galley));
        }
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
        for (c, (cell, x, cell_width, align, galley)) in cells.into_iter().enumerate() {
            let cell_rect = Rect::from_min_size(
                egui::pos2(rect.left() + x, rect.top()),
                Vec2::new(cell_width, height),
            );
            ui.painter().rect(
                cell_rect,
                0.0,
                cell.fill.unwrap_or(Color32::TRANSPARENT),
                border,
                StrokeKind::Middle,
            );
            if galley.is_empty() {
                continue;
            }
            let text_rect = cell_rect.shrink(CELL_PADDING);
            let response = ui.interact(
                text_rect,
                ui.scope_id().with((r, c)),
                Sense::click_and_drag() - Sense::FOCUSABLE,
            );
            let bold = cell
                .paragraphs
                .iter()
                .any(|p| p.runs.iter().any(|r| r.style.bold));
            let overlay =
                bold.then(|| layout_job(&cell.paragraphs, true, align, text_rect.width()));
            paint_text(ui, &response, text_rect, align, galley, overlay);
        }
    }
}
