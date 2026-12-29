//! Markdown preview for Quick View: `egui_commonmark` draws the Markdown and
//! ```mermaid fences are rendered to SVG by `fermaid`, then rasterised with
//! `resvg` into a texture.

use std::path::Path;
use std::sync::OnceLock;

use eframe::egui::{self, Color32, RichText};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use encoding_rs::Encoding;

use crate::core::platform;
use crate::htmlview::{html_to_markdown, is_html_extension, page_encoding};

/// Body text size in the preview, in points.
const BODY_FONT_SIZE: f32 = 15.0;

pub fn is_markdown_extension(name: &str) -> bool {
    let ext = Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    matches!(ext.as_str(), "md" | "markdown" | "mdown" | "mkd")
}

/// Markup that the viewers can show as a formatted page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Markup {
    Markdown,
    Html,
}

impl Markup {
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        if is_markdown_extension(name) {
            Some(Self::Markdown)
        } else {
            is_html_extension(name).then_some(Self::Html)
        }
    }

    pub(crate) fn view(self, ctx: &egui::Context, text: &str) -> MarkdownView {
        match self {
            Self::Markdown => MarkdownView::build(ctx, text),
            Self::Html => MarkdownView::from_blocks(
                html_to_markdown(text)
                    .into_iter()
                    .map(Block::Markdown)
                    .collect(),
            ),
        }
    }

    /// Encoding declared by or guessed for the page; `None` keeps the default decoding.
    pub(crate) fn encoding(self, bytes: &[u8]) -> Option<&'static Encoding> {
        match self {
            Self::Markdown => None,
            Self::Html => page_encoding(bytes),
        }
    }
}

/// A piece of the document: Markdown text or the source of a Mermaid diagram.
#[derive(Debug, PartialEq)]
enum Segment {
    Markdown(String),
    Mermaid(String),
}

/// `(fence char, fence length)` when `line` opens a ```mermaid fence.
fn mermaid_fence_open(line: &str) -> Option<(char, usize)> {
    let (ch, n, info) = fence_open(line)?;
    (info.split_whitespace().next() == Some("mermaid")).then_some((ch, n))
}

/// `(fence char, fence length, info string)` when `line` opens any code fence.
fn fence_open(line: &str) -> Option<(char, usize, &str)> {
    let t = line.trim_start();
    // More than three spaces of indent is an indented code block, not a fence.
    if line.len() - t.len() > 3 {
        return None;
    }
    let ch = t.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let n = t.chars().take_while(|c| *c == ch).count();
    (n >= 3).then(|| (ch, n, &t[n..]))
}

fn is_fence_close(line: &str, ch: char, n: usize) -> bool {
    let t = line.trim();
    t.chars().count() >= n && t.chars().all(|c| c == ch)
}

/// Split Markdown into plain Markdown and Mermaid sources. A mermaid fence
/// inside another code block is left alone.
fn split_mermaid(text: &str) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut md = String::new();
    let mut other_fence: Option<(char, usize)> = None;
    let mut lines = text.split_inclusive('\n');
    while let Some(line) = lines.next() {
        let body = line.trim_end_matches(['\r', '\n']);
        if let Some((ch, n)) = other_fence {
            if is_fence_close(body, ch, n) {
                other_fence = None;
            }
            md.push_str(line);
            continue;
        }
        if let Some((ch, n)) = mermaid_fence_open(body) {
            if !md.is_empty() {
                out.push(Segment::Markdown(std::mem::take(&mut md)));
            }
            let mut src = String::new();
            // No closing fence: the diagram runs to the end of the document.
            for l in lines.by_ref() {
                if is_fence_close(l.trim_end_matches(['\r', '\n']), ch, n) {
                    break;
                }
                src.push_str(l);
            }
            out.push(Segment::Mermaid(src));
            continue;
        }
        if let Some((ch, n, _)) = fence_open(body) {
            other_fence = Some((ch, n));
        }
        md.push_str(line);
    }
    if !md.is_empty() {
        out.push(Segment::Markdown(md));
    }
    out
}

enum Block {
    Markdown(String),
    Diagram {
        texture: egui::TextureHandle,
        /// Natural size in points.
        size: egui::Vec2,
    },
    Error(String),
}

pub struct MarkdownView {
    blocks: Vec<Block>,
    /// Height of each block at `layout_width`, once it has been laid out.
    heights: Vec<Option<f32>>,
    layout_width: f32,
    cache: CommonMarkCache,
    /// Opens a clicked link; tests replace it.
    open_url: fn(&str) -> std::io::Result<()>,
    /// Why the last clicked link was not opened.
    notice: Option<String>,
}

impl MarkdownView {
    pub fn build(ctx: &egui::Context, text: &str) -> Self {
        let visuals = ctx.global_style().visuals.clone();
        let mut palette = if visuals.dark_mode {
            fermaid::Palette::dark()
        } else {
            fermaid::Palette::light()
        };
        // Edge labels sit on patches of `bg`; match the panel so they do not show as boxes.
        let fill = visuals.panel_fill;
        palette.bg = format!("#{:02x}{:02x}{:02x}", fill.r(), fill.g(), fill.b());
        let opts = fermaid::RenderOptions {
            palette: Some(palette),
            ..Default::default()
        };
        let blocks = split_mermaid(text)
            .into_iter()
            .enumerate()
            .map(|(i, seg)| match seg {
                Segment::Markdown(md) => Block::Markdown(md),
                Segment::Mermaid(src) => match fermaid::render(&src, &opts) {
                    Ok(r) => match rasterize(ctx, &r.svg, i) {
                        Ok((texture, size)) => Block::Diagram { texture, size },
                        Err(err) => Block::Error(tr!("Cannot draw diagram: {}", err)),
                    },
                    Err(e) => Block::Error(tr!(
                        "Mermaid error (line {}, column {}): {}",
                        e.line,
                        e.column,
                        e.message
                    )),
                },
            })
            .collect();
        Self::from_blocks(blocks)
    }

    fn from_blocks(blocks: Vec<Block>) -> Self {
        Self {
            heights: vec![None; blocks.len()],
            blocks,
            layout_width: 0.0,
            cache: CommonMarkCache::default(),
            open_url: platform::open_url,
            notice: None,
        }
    }

    #[cfg(test)]
    fn diagram_count(&self) -> usize {
        self.blocks
            .iter()
            .filter(|b| matches!(b, Block::Diagram { .. }))
            .count()
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, max_height: f32) {
        let top = ui.cursor().top();
        if let Some(notice) = &self.notice {
            ui.colored_label(Color32::from_rgb(0xd0, 0x30, 0x30), notice);
        }
        let max_height = max_height - (ui.cursor().top() - top);
        let earlier_commands = ui.output(|output| output.commands.len());
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .max_height(max_height)
            .show(ui, |ui| {
                // The panels use compact text and spacing; prose needs more room.
                let offset = BODY_FONT_SIZE - ui.style().text_styles[&egui::TextStyle::Body].size;
                let style = ui.style_mut();
                for font in style.text_styles.values_mut() {
                    // 使用者字型比內文預設大時 offset 為負，避免縮到不可讀或負值。
                    font.size = (font.size + offset).max(6.0);
                }
                style.spacing.item_spacing.y = 8.0;
                // The link text can differ from its target, so show the target.
                style.url_in_tooltip = true;
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(10, 8))
                    .show(ui, |ui| self.blocks_ui(ui));
            });
        self.open_clicked_links(ui, earlier_commands);
    }

    /// Opens the links clicked in this view. egui only queues them, and eframe is
    /// built without the feature that would open them (it also accepts `file:`).
    fn open_clicked_links(&mut self, ui: &egui::Ui, earlier_commands: usize) {
        let mut urls = Vec::new();
        ui.output_mut(|output| {
            let mut index = 0;
            output.commands.retain(|command| {
                index += 1;
                match command {
                    egui::OutputCommand::OpenUrl(link) if index > earlier_commands => {
                        urls.push(link.url.clone());
                        false
                    }
                    _ => true,
                }
            });
        });
        for url in urls {
            self.notice = (self.open_url)(&url)
                .err()
                .map(|err| tr!("Cannot open: {}", err));
            ui.ctx().request_repaint();
        }
    }

    fn blocks_ui(&mut self, ui: &mut egui::Ui) {
        if self.layout_width != ui.available_width() {
            self.layout_width = ui.available_width();
            self.heights.fill(None);
        }
        for (i, block) in self.blocks.iter().enumerate() {
            if i > 0 {
                ui.add_space(8.0);
            }
            // Laying out a long page on every frame makes scrolling slow.
            if let Some(height) = self.heights[i] {
                let size = egui::vec2(self.layout_width, height);
                let rect = egui::Rect::from_min_size(ui.cursor().min, size);
                if !ui.is_rect_visible(rect) {
                    ui.allocate_space(size);
                    continue;
                }
            }
            let response = ui.push_id(i, |ui| match block {
                Block::Markdown(md) => {
                    CommonMarkViewer::new().show(ui, &mut self.cache, md);
                }
                Block::Diagram { texture, size } => {
                    let scale = (ui.available_width().max(0.0) / size.x.max(1.0)).min(1.0);
                    ui.add(egui::Image::from_texture(egui::load::SizedTexture::new(
                        texture.id(),
                        *size * scale,
                    )));
                }
                Block::Error(msg) => {
                    ui.label(
                        RichText::new(msg)
                            .monospace()
                            .color(Color32::from_rgb(0xd0, 0x30, 0x30)),
                    );
                }
            });
            self.heights[i] = Some(response.response.rect.height());
        }
    }
}

/// 在背景執行緒預先載入系統字型，第一次顯示 Mermaid 圖表時不必在 UI 執行緒等待。
pub fn warm_up_in_background() {
    std::thread::spawn(|| {
        svg_fonts();
    });
}

/// The system fonts, loaded once (slow, so only on first use).
fn svg_fonts() -> &'static resvg::usvg::FontdbResolver {
    static FONTS: OnceLock<resvg::usvg::FontdbResolver> = OnceLock::new();
    FONTS.get_or_init(|| {
        // 在這裡就載入，而不是等第一次繪製文字，背景預先載入才有效。
        let mut db = resvg::usvg::fontdb::Database::new();
        db.load_system_fonts();
        resvg::usvg::FontdbResolver::new(move || db)
    })
}

/// Render an SVG at `scale`, reduced so that neither side exceeds `max_side`.
/// Returns the pixels and the size declared by the SVG. Links to other files
/// are ignored: only images embedded as `data:` URLs are drawn.
pub(crate) fn render_svg(
    svg: &[u8],
    scale: f32,
    max_side: f32,
) -> Result<(resvg::tiny_skia::Pixmap, egui::Vec2), String> {
    let resolvers = resvg::usvg::Resolvers {
        image_href: resvg::usvg::ImageHrefResolver {
            resolve_data: resvg::usvg::ImageHrefResolver::default_data_resolver(),
            resolve_string: Box::new(|_, _, _| None),
        },
        font: svg_fonts(),
    };
    let tree = resvg::usvg::Tree::from_data(svg, &resvg::usvg::Options::default(), &resolvers)
        .map_err(|e| e.to_string())?;
    let size = tree.size();
    let (w, h) = (size.width(), size.height());
    let scale = scale.min(max_side / w).min(max_side / h);
    let (pw, ph) = ((w * scale).ceil() as u32, (h * scale).ceil() as u32);
    let mut pixmap =
        resvg::tiny_skia::Pixmap::new(pw.max(1), ph.max(1)).ok_or("pixmap allocation failed")?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Ok((pixmap, egui::vec2(w, h)))
}

fn rasterize(
    ctx: &egui::Context,
    svg: &str,
    index: usize,
) -> Result<(egui::TextureHandle, egui::Vec2), String> {
    // Draw at the screen's pixel density, kept within a safe texture size.
    let (pixmap, size) = render_svg(svg.as_bytes(), ctx.pixels_per_point(), 4096.0)?;
    if size.x <= 0.0 || size.y <= 0.0 {
        return Err(tr!("empty diagram").to_string());
    }
    let image = egui::ColorImage::from_rgba_premultiplied(
        [pixmap.width() as usize, pixmap.height() as usize],
        pixmap.data(),
    );
    let texture = ctx.load_texture(
        format!("md_diagram_{index}"),
        image,
        egui::TextureOptions::LINEAR,
    );
    Ok((texture, size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_mermaid_fences_but_not_nested_ones() {
        let text = "# T\n\n```mermaid\nflowchart LR\nA-->B\n```\ntail\n````text\n```mermaid\nx\n```\n````\n";
        let segs = split_mermaid(text);
        assert_eq!(
            segs,
            vec![
                Segment::Markdown("# T\n\n".into()),
                Segment::Mermaid("flowchart LR\nA-->B\n".into()),
                Segment::Markdown("tail\n````text\n```mermaid\nx\n```\n````\n".into()),
            ]
        );
    }

    #[test]
    fn recognises_markdown_extensions() {
        assert!(is_markdown_extension("README.md"));
        assert!(is_markdown_extension("a.MARKDOWN"));
        assert!(!is_markdown_extension("a.txt"));
    }

    /// Blocks outside the visible area keep their height, so the page length does not change.
    #[test]
    fn hidden_blocks_are_skipped_without_changing_the_layout() {
        let page = "<h2>Title</h2><p>Some text</p><ul><li>a<li>b</ul>".repeat(2_000);
        let view = std::cell::RefCell::new(Markup::Html.view(&egui::Context::default(), &page));
        let mut harness = egui_kittest::Harness::new_ui(|ui| view.borrow_mut().ui(ui, 400.0));
        harness.step();
        let heights = view.borrow().heights.clone();
        assert!(heights.len() > 10 && heights.iter().all(|height| height.is_some()));
        // Skipped blocks are not laid out again, so a wrong height stays.
        let last = heights.len() - 1;
        view.borrow_mut().heights[last] = Some(1.0);
        harness.step();
        let view = view.borrow();
        assert_eq!(view.heights[..last], heights[..last]);
        assert_eq!(view.heights[last], Some(1.0));
    }

    #[test]
    fn clicked_links_are_opened_and_failures_are_shown() {
        use egui_kittest::kittest::Queryable as _;
        use std::cell::RefCell;

        thread_local!(static OPENED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) });
        let pages = [
            (
                Markup::Markdown,
                "[web](https://a.test/?a=1&b=2) [bad](file:///x)",
            ),
            (
                Markup::Html,
                "<a href='https://a.test/?a=1&amp;b=2'>web</a>",
            ),
        ];
        for (markup, page) in pages {
            let mut view = markup.view(&egui::Context::default(), page);
            view.open_url = |url| {
                if url.starts_with("file:") {
                    return Err(std::io::Error::other("blocked"));
                }
                OPENED.with_borrow_mut(|opened| opened.push(url.to_string()));
                Ok(())
            };
            let mut harness = egui_kittest::Harness::new_ui(|ui| view.ui(ui, 400.0));
            if markup == Markup::Markdown {
                harness.get_by_label("bad").click();
                harness.run();
                harness.get_by_label_contains("blocked");
            }
            harness.get_by_label("web").click();
            harness.run();
            assert!(harness.query_by_label_contains("blocked").is_none());
            assert_eq!(OPENED.take(), ["https://a.test/?a=1&b=2"]);
        }
    }

    #[test]
    fn builds_diagram_and_reports_errors() {
        let ctx = egui::Context::default();
        let view = MarkdownView::build(
            &ctx,
            "# Hi\n\n```mermaid\nflowchart LR\n  A[開始] --> B[結束]\n```\n\n```mermaid\nnot a diagram\n```\n",
        );
        assert_eq!(view.diagram_count(), 1);
        assert!(view.blocks.iter().any(|b| matches!(b, Block::Error(_))));
    }
}
