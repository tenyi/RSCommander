//! PDF 預覽：`hayro` 在背景執行緒把頁面畫成點陣圖，也可取出文字。

use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, LazyLock, Weak};

use eframe::egui::{self, Color32, Pos2, Rect, Stroke, StrokeKind, Vec2};
use hayro::hayro_interpret::font::{FontData, FontQuery, GlyphRun};
use hayro::hayro_interpret::hayro_cmap::{BfString, CidFamily};
use hayro::hayro_interpret::{
    BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps,
    InterpreterCache, InterpreterSettings, SoftMask, interpret_page,
};
use hayro::hayro_syntax::page::Page;
use hayro::hayro_syntax::{DecryptionError, LoadPdfError, Pdf};
use hayro::kurbo::{Affine, BezPath, Point};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings};
use resvg::usvg::fontdb;

use super::{Message, OpenError, POLL_INTERVAL, guarded};
use crate::skin;

/// 頁面點陣圖的最大邊長（像素）。
const MAX_PAGE_SIDE: f32 = 4096.0;
/// 頁面之間的間距。
const PAGE_GAP: f32 = 10.0;
/// 可見範圍外保留貼圖的頁數。
const KEEP_PAGES: usize = 3;
/// 取出文字的長度上限（位元組）。
const MAX_TEXT_BYTES: usize = 16 * 1024 * 1024;

pub(super) enum Request {
    Page {
        index: usize,
        /// 目標寬度（像素）。
        width: u32,
        max_side: u32,
    },
    Text,
}

/// 開啟 PDF，並取得每一頁的尺寸（點）。
pub(super) fn open(bytes: Arc<Vec<u8>>, password: &str) -> Result<(Pdf, Vec<Vec2>), OpenError> {
    let pdf = Pdf::new_with_password(bytes, password).map_err(|err| match err {
        LoadPdfError::Decryption(DecryptionError::PasswordProtected) => OpenError::Password,
        LoadPdfError::Decryption(err) => {
            OpenError::Failed(tr!("Cannot decrypt this document: {}", err))
        }
        LoadPdfError::Invalid => OpenError::unreadable(),
    })?;
    let pages: Vec<Vec2> = pdf
        .pages()
        .iter()
        .map(|page| {
            let (w, h) = page.render_dimensions();
            Vec2::new(w.max(1.0), h.max(1.0))
        })
        .collect();
    if pages.is_empty() {
        return Err(OpenError::unreadable());
    }
    Ok((pdf, pages))
}

/// 處理 UI 的要求，直到檢視器關閉。
pub(super) fn serve(pdf: &Pdf, inbox: &Receiver<Request>, tx: &Sender<Message>, alive: &Weak<()>) {
    let settings = InterpreterSettings {
        font_resolver: Arc::new(resolve_font),
        ..Default::default()
    };
    let mut cache = RenderCache::new();
    while let Ok(request) = inbox.recv() {
        let message = match request {
            Request::Page {
                index,
                width,
                max_side,
            } => {
                let image = guarded(|| {
                    render_page(&pdf.pages()[index], &cache, &settings, width, max_side)
                });
                if image.is_none() {
                    // panic 後快取可能停在不一致的狀態。
                    cache = RenderCache::new();
                }
                Message::PdfPage { index, image }
            }
            Request::Text => Message::PdfText(extract_text(pdf, &settings, alive)),
        };
        if tx.send(message).is_err() {
            return;
        }
    }
}

fn render_page<'a>(
    page: &'a Page<'a>,
    cache: &RenderCache<'a>,
    settings: &InterpreterSettings,
    width: u32,
    max_side: u32,
) -> egui::ColorImage {
    let (w, h) = page.render_dimensions();
    let (w, h) = (w.max(1.0), h.max(1.0));
    let max_side = max_side as f32;
    let scale = (width as f32 / w).min(max_side / w).min(max_side / h);
    // 長寬比極端的頁面，短邊仍至少要有 1 像素。
    let pixmap = hayro::render(
        page,
        cache,
        settings,
        &RenderSettings::default(),
        &PixmapSettings {
            x_scale: scale.max(1.0 / w),
            y_scale: scale.max(1.0 / h),
            bg_color: WHITE,
        },
    );
    egui::ColorImage::from_rgba_premultiplied(
        [pixmap.width() as usize, pixmap.height() as usize],
        pixmap.data_as_u8_slice(),
    )
}

/// 沒有內嵌的字型：中日韓字型改用系統字型，其餘用 `hayro` 內建的標準字型。
fn resolve_font(query: &FontQuery) -> Option<(FontData, u32)> {
    match query {
        FontQuery::Standard(font) => Some(font.get_font_data()),
        FontQuery::Fallback(fallback) => {
            let families: &[&str] = match fallback.character_collection.as_ref().map(|c| &c.family)
            {
                Some(CidFamily::AdobeCNS1) => &[
                    "Heiti TC",
                    "Songti TC",
                    "Microsoft JhengHei",
                    "PMingLiU",
                    "Noto Sans CJK TC",
                    "Noto Sans TC",
                ],
                Some(CidFamily::AdobeGB1) => &[
                    "Heiti SC",
                    "Songti SC",
                    "Microsoft YaHei",
                    "SimSun",
                    "Noto Sans CJK SC",
                    "Noto Sans SC",
                ],
                Some(CidFamily::AdobeJapan1) => &[
                    "Hiragino Sans",
                    "Yu Gothic",
                    "MS Gothic",
                    "Noto Sans CJK JP",
                    "Noto Sans JP",
                ],
                Some(CidFamily::AdobeKorea1) => &[
                    "Apple SD Gothic Neo",
                    "Malgun Gothic",
                    "Noto Sans CJK KR",
                    "Noto Sans KR",
                ],
                _ => &[],
            };
            (!families.is_empty())
                .then(|| system_font(families, fallback.is_bold))
                .flatten()
                .or_else(|| Some(fallback.pick_standard_font().get_font_data()))
        }
    }
}

fn system_font(families: &[&str], bold: bool) -> Option<(FontData, u32)> {
    static FONTS: LazyLock<fontdb::Database> = LazyLock::new(|| {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        db
    });
    let families: Vec<_> = families.iter().map(|f| fontdb::Family::Name(f)).collect();
    let id = FONTS.query(&fontdb::Query {
        families: &families,
        weight: if bold {
            fontdb::Weight::BOLD
        } else {
            fontdb::Weight::NORMAL
        },
        ..Default::default()
    })?;
    let (source, index) = FONTS.face_source(id)?;
    let data: FontData = match source {
        fontdb::Source::Binary(data) | fontdb::Source::SharedFile(_, data) => data,
        fontdb::Source::File(path) => Arc::new(std::fs::read(path).ok()?),
    };
    Some((data, index))
}

/// 只收集文字的繪圖裝置，依內容串流的順序輸出。
#[derive(Default)]
struct TextDevice {
    text: String,
    last: Option<(Point, f64)>,
}

impl<'a> Device<'a> for TextDevice {
    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
        for glyph in run.glyphs() {
            let transform = props.transform * glyph.transform();
            let pos = transform * Point::ZERO;
            // 字形座標以 1000 單位為一個 em。
            let em = (transform * Point::new(0.0, 1000.0) - pos).hypot().max(0.1);
            if let Some((last, last_em)) = self.last {
                let em = em.max(last_em);
                if (pos.y - last.y).abs() > em * 0.5 {
                    self.text.push('\n');
                } else if (pos.x - last.x > em * 1.3 || pos.x < last.x - em)
                    && !self.text.ends_with([' ', '\n'])
                {
                    self.text.push(' ');
                }
            }
            match glyph.as_unicode() {
                Some(BfString::Char(c)) => self.text.push(c),
                Some(BfString::String(s)) => self.text.push_str(&s),
                None => {}
            }
            self.last = Some((pos, em));
        }
    }

    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(
        &mut self,
        _: f32,
        _: Option<SoftMask<'a>>,
        _: BlendMode,
        _: bool,
        _: bool,
    ) {
    }
    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}

fn extract_text(pdf: &Pdf, settings: &InterpreterSettings, alive: &Weak<()>) -> String {
    let mut text = String::new();
    for page in pdf.pages().iter() {
        if alive.strong_count() == 0 || text.len() > MAX_TEXT_BYTES {
            break;
        }
        let page_text = guarded(|| {
            let cache = InterpreterCache::new();
            let (w, h) = page.render_dimensions();
            let mut context = Context::new(
                to_affine(page),
                hayro::kurbo::Rect::new(0.0, 0.0, w as f64, h as f64),
                &cache,
                page.xref(),
                settings.clone(),
            );
            let mut device = TextDevice::default();
            interpret_page(page, &mut context, &mut device);
            device.text
        });
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(page_text.unwrap_or_default().trim_end());
    }
    text
}

fn to_affine(page: &Page<'_>) -> Affine {
    use hayro::hayro_interpret::TransformExt;
    page.initial_transform(true).to_kurbo()
}

struct PageSlot {
    /// 頁面尺寸（點）。
    size: Vec2,
    texture: Option<egui::TextureHandle>,
    /// 已繪製（或繪製失敗）時要求的寬度（像素）。
    rendered_width: u32,
    failed: bool,
}

pub(super) struct PdfView {
    pages: Vec<PageSlot>,
    requests: Sender<Request>,
    /// 正在繪製的 `(頁碼, 寬度)`；一次只要求一頁，捲動時不會累積過期的工作。
    pending: Option<(usize, u32)>,
    finished: Option<(usize, Option<egui::ColorImage>)>,
    text_requested: bool,
    text: Option<String>,
    zoom: f32,
    current: usize,
}

impl PdfView {
    pub(super) fn new(pages: Vec<Vec2>, requests: Sender<Request>) -> Self {
        Self {
            pages: pages
                .into_iter()
                .map(|size| PageSlot {
                    size,
                    texture: None,
                    rendered_width: 0,
                    failed: false,
                })
                .collect(),
            requests,
            pending: None,
            finished: None,
            text_requested: false,
            text: None,
            zoom: 1.0,
            current: 0,
        }
    }

    pub(super) fn page_count(&self) -> usize {
        self.pages.len()
    }

    pub(super) fn page_ready(&mut self, index: usize, image: Option<egui::ColorImage>) {
        self.finished = Some((index, image));
    }

    pub(super) fn text_ready(&mut self, text: String) {
        self.text = Some(text);
    }

    pub(super) fn text(&mut self) -> Option<String> {
        if !self.text_requested {
            self.text_requested = true;
            if self.requests.send(Request::Text).is_err() {
                self.text = Some(String::new());
            }
        }
        self.text.clone()
    }

    fn accept_finished(&mut self, ctx: &egui::Context) {
        let Some((index, image)) = self.finished.take() else {
            return;
        };
        let width = self.pending.take().map_or(0, |(_, width)| width);
        let slot = &mut self.pages[index];
        slot.rendered_width = width;
        slot.failed = image.is_none();
        slot.texture = image.map(|image| {
            ctx.load_texture(
                format!("pdf_page_{index}"),
                image,
                egui::TextureOptions::LINEAR,
            )
        });
    }

    pub(super) fn ui(&mut self, ui: &mut egui::Ui, max_height: f32) {
        self.accept_finished(ui.ctx());
        let top = ui.cursor().top();
        ui.horizontal(|ui| {
            ui.label(tr!("Page {} / {}", self.current + 1, self.pages.len()));
            ui.separator();
            if ui
                .small_button("-")
                .on_hover_text(tr!("Zoom out"))
                .clicked()
            {
                self.zoom = (self.zoom / 1.25).max(0.25);
            }
            if ui.small_button("+").on_hover_text(tr!("Zoom in")).clicked() {
                self.zoom = (self.zoom * 1.25).min(5.0);
            }
            if ui.small_button(tr!("Fit width")).clicked() {
                self.zoom = 1.0;
            }
        });
        let height = (max_height - (ui.cursor().top() - top)).max(60.0);

        let widest = self.pages.iter().map(|p| p.size.x).fold(1.0, f32::max);
        let room = (ui.available_width() - ui.spacing().scroll.bar_width - 12.0).max(40.0);
        // 視窗很寬時不把小頁面放得過大。
        let scale = (room / widest).min(2.0) * self.zoom;
        let content = Vec2::new(
            (widest * scale).max(room),
            self.pages
                .iter()
                .map(|p| p.size.y * scale + PAGE_GAP)
                .sum::<f32>(),
        );
        let mut visible: Option<(usize, usize)> = None;
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .max_height(height)
            .show_viewport(ui, |ui, viewport| {
                let origin = ui.max_rect().min;
                ui.set_min_size(content);
                let mut y = 0.0;
                for (index, page) in self.pages.iter().enumerate() {
                    let size = page.size * scale;
                    let bottom = y + size.y + PAGE_GAP;
                    if bottom >= viewport.top() && y <= viewport.bottom() {
                        visible = Some((visible.map_or(index, |(first, _)| first), index));
                        let x = (content.x - size.x) / 2.0;
                        paint_page(
                            ui,
                            page,
                            Rect::from_min_size(origin + Vec2::new(x, y), size),
                        );
                    }
                    y = bottom;
                }
            });
        if let Some((first, last)) = visible {
            self.current = first;
            self.request_pages(ui.ctx(), first, last, scale);
        }
        if self.pending.is_some() {
            ui.ctx().request_repaint_after(POLL_INTERVAL);
        }
    }

    /// 釋放遠處頁面的貼圖，並要求下一張需要的頁面（先可見頁，再前後一頁）。
    fn request_pages(&mut self, ctx: &egui::Context, first: usize, last: usize, scale: f32) {
        for (index, page) in self.pages.iter_mut().enumerate() {
            if index + KEEP_PAGES < first || index > last + KEEP_PAGES {
                page.texture = None;
                page.rendered_width = 0;
            }
        }
        if self.pending.is_some() {
            return;
        }
        let max_side = ctx
            .input(|i| i.max_texture_side as f32)
            .clamp(256.0, MAX_PAGE_SIDE);
        let pixels = ctx.pixels_per_point();
        let nearby = (first..=last).chain([last + 1, first.saturating_sub(1)]);
        for index in nearby {
            let Some(page) = self.pages.get(index) else {
                continue;
            };
            let limit = max_side * (page.size.x / page.size.y).min(1.0);
            let width = (page.size.x * scale * pixels).min(limit).round().max(1.0) as u32;
            if page.rendered_width == width || page.failed {
                continue;
            }
            let request = Request::Page {
                index,
                width,
                max_side: max_side as u32,
            };
            if self.requests.send(request).is_ok() {
                self.pending = Some((index, width));
            }
            return;
        }
    }
}

fn paint_page(ui: &egui::Ui, page: &PageSlot, rect: Rect) {
    let painter = ui.painter();
    painter.rect_filled(rect, 0.0, Color32::WHITE);
    if let Some(texture) = &page.texture {
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        painter.image(texture.id(), rect, uv, Color32::WHITE);
    } else {
        let text = if page.failed {
            tr!("Cannot draw this page.")
        } else {
            tr!("Loading preview...")
        };
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            text,
            egui::FontId::proportional(13.0),
            Color32::GRAY,
        );
    }
    let border = Color32::from_gray(if skin::is_dark() { 0x20 } else { 0xb0 });
    painter.rect_stroke(rect, 0.0, Stroke::new(1.0, border), StrokeKind::Outside);
}
