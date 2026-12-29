//! 獨立 Lister 視窗與 Quick View 獨立預覽視窗。
//!
//! 透過 `egui::Context::show_viewport_deferred` 在原生環境開啟獨立作業系統視窗，
//! 不依賴主視窗重繪：Wayland 不會要求完全看不到的主視窗重繪，立即型子視窗會跟著凍結。
//! 在無多視窗後端的測試環境（`egui_kittest`）自動退回內嵌視窗；
//! 支援文字（含行索引、自動換行與即時搜尋）、十六進位（前 64 KiB）、
//! 圖片（含 GPU 貼圖上限安全縮圖）與 Markdown／Mermaid 預覽，以及「跟隨游標」模式。

use std::io::{ErrorKind, Read};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use eframe::egui::mutex::{Mutex, MutexGuard};
use eframe::egui::{
    self, Align, Color32, Key, Layout, RichText, Stroke, Vec2, ViewportBuilder, ViewportClass,
    ViewportCommand, ViewportId,
};
use encoding_rs::Encoding;

use crate::core::archive::{
    ArchiveEntryData, archive_listing_is_slow, archive_tag, detect_archive_format,
    inner_path_from_entry, is_slow_archive, list_archive_directory, read_archive_entry_cancellable,
};
use crate::core::entry::FileEntry;
use crate::core::format::{display_path, format_size};
use crate::core::platform::{open_file, same_path};
use crate::docview::{DocView, is_document_extension, loading_ui};
use crate::mdview::{MarkdownView, Markup, render_svg};
use crate::panel::Tab;
use crate::settings_ui::AppPrefs;
use crate::skin::{self, Tone};
use crate::viewer::{
    MAX_HEX_BYTES, TEXT_ENCODINGS, decode_text_as, decode_text_bytes, find_matching_lines,
    hex_dump, is_binary_bytes, line_ranges, load_file_prefix,
};

/// 同時允許開啟的獨立 Lister 視窗上限，避免誤連按 F3 耗盡 GPU／系統視窗資源。
pub(crate) const MAX_LISTER_WINDOWS: usize = 16;

/// SVG 繪製的最大單邊像素數。
const MAX_SVG_SIDE: f32 = 4096.0;

/// 圖片預覽可讀取的最大檔案大小（位元組）。
pub(crate) const MAX_IMAGE_BYTES: u64 = 24 * 1024 * 1024;

/// 圖片預覽允許解碼的最大單邊像素數（防止小檔宣告超大尺寸的解壓縮炸彈）。
pub(crate) const MAX_IMAGE_SIDE: u32 = 8192;

/// 檢視器與 Quick View 的排版設定。
#[derive(Clone, Copy, Debug)]
pub(crate) struct ViewerRenderOpts {
    pub(crate) word_wrap: bool,
    pub(crate) font_size: f32,
    pub(crate) tab_width: usize,
}

impl ViewerRenderOpts {
    pub(crate) fn from_prefs(prefs: &AppPrefs) -> Self {
        Self {
            word_wrap: prefs.viewer_word_wrap,
            font_size: prefs.viewer_font_size,
            tab_width: prefs.viewer_tab_width,
        }
    }

    pub(crate) fn effective_font_size(self) -> f32 {
        if self.font_size > 0.0 {
            self.font_size
        } else {
            12.0
        }
    }

    pub(crate) fn expand_tabs(self, line: &str) -> std::borrow::Cow<'_, str> {
        if !line.contains('\t') {
            return std::borrow::Cow::Borrowed(line);
        }
        let spaces = " ".repeat(self.tab_width.clamp(1, 16));
        std::borrow::Cow::Owned(line.replace('\t', &spaces))
    }
}

/// 獨立 Lister 視窗載入與渲染時所需的偏好設定。
#[derive(Clone, Copy, Debug)]
pub(crate) struct ListerRenderConfig {
    pub(crate) viewer: ViewerRenderOpts,
    pub(crate) render_markdown: bool,
    pub(crate) max_text_bytes: usize,
}

impl ListerRenderConfig {
    pub(crate) fn from_prefs(prefs: &AppPrefs) -> Self {
        Self {
            viewer: ViewerRenderOpts::from_prefs(prefs),
            render_markdown: prefs.quick_view_markdown,
            max_text_bytes: prefs.viewer_max_mb.saturating_mul(1024 * 1024),
        }
    }
}

/// 判斷副檔名是否為內建支援的圖片預覽格式。
pub(crate) fn is_image_extension(name: &str) -> bool {
    let ext = Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tif" | "tiff" | "ico" | "svg"
    )
}

/// 檔案開頭是否像 SVG（XML 宣告與註解之後出現 `<svg`）。
fn looks_like_svg(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(MAX_HEX_BYTES)];
    let text = head.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(head);
    text.trim_ascii_start().starts_with(b"<") && text.windows(4).any(|w| w == b"<svg")
}

/// 以宣告的尺寸繪製 SVG；不載入外部檔案。
fn decode_svg(bytes: &[u8]) -> image::ImageResult<image::DynamicImage> {
    let (pixmap, _) = render_svg(bytes, 1.0, MAX_SVG_SIDE).map_err(|err| {
        image::ImageError::Decoding(image::error::DecodingError::new(
            image::error::ImageFormatHint::Name("SVG".to_string()),
            err,
        ))
    })?;
    let (width, height) = (pixmap.width(), pixmap.height());
    image::RgbaImage::from_raw(width, height, pixmap.take_demultiplied())
        .map(image::DynamicImage::ImageRgba8)
        .ok_or_else(|| {
            image::ImageError::Limits(image::error::LimitError::from_kind(
                image::error::LimitErrorKind::DimensionError,
            ))
        })
}

/// 先讀標頭檢查尺寸，再在記憶體上限內解碼，避免小檔案宣告巨大尺寸（解壓縮炸彈）。
pub(crate) fn decode_preview_image(bytes: &[u8]) -> image::ImageResult<image::DynamicImage> {
    if image::guess_format(bytes).is_err() && looks_like_svg(bytes) {
        return decode_svg(bytes);
    }
    let reader = || image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format();
    let (width, height) = reader()?.into_dimensions()?;
    if width == 0 || height == 0 || width > MAX_IMAGE_SIDE || height > MAX_IMAGE_SIDE {
        return Err(image::ImageError::Limits(
            image::error::LimitError::from_kind(image::error::LimitErrorKind::DimensionError),
        ));
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_SIDE);
    limits.max_image_height = Some(MAX_IMAGE_SIDE);
    limits.max_alloc = Some(u64::from(MAX_IMAGE_SIDE) * u64::from(MAX_IMAGE_SIDE) * 4);
    let mut reader = reader()?;
    reader.limits(limits);
    reader.decode()
}

/// 圖片讀取失敗分類：區分「超過預覽大小上限（可退回前綴 bytes 檢視）」與一般 I/O 錯誤。
enum ImageReadError {
    TooLarge(String),
    Io(String),
}

impl ImageReadError {
    fn into_message(self) -> String {
        match self {
            ImageReadError::TooLarge(msg) | ImageReadError::Io(msg) => msg,
        }
    }
}

/// 安全讀取磁碟上的圖片位元組（先檢查 `meta.is_file()` 避免 FIFO 阻塞，並嚴格檢查上限）。
pub(crate) fn read_image_file_bytes(path: &Path) -> Result<(Vec<u8>, u64), String> {
    read_image_file_bytes_checked(path).map_err(ImageReadError::into_message)
}

fn read_image_file_bytes_checked(path: &Path) -> Result<(Vec<u8>, u64), ImageReadError> {
    let meta = std::fs::metadata(path)
        .map_err(|err| ImageReadError::Io(tr!("Cannot read image: {}", err)))?;
    if !meta.is_file() {
        return Err(ImageReadError::Io(
            tr!("This is not a regular file.").to_string(),
        ));
    }
    if meta.len() > MAX_IMAGE_BYTES {
        return Err(ImageReadError::TooLarge(tr!(
            "Image too large for preview ({} bytes)",
            format_size(meta.len())
        )));
    }
    let mut file = std::fs::File::open(path)
        .map_err(|err| ImageReadError::Io(tr!("Cannot read image: {}", err)))?;
    // 多讀 1 位元組判斷檔案是否於 metadata 之後長大而超過上限。
    let cap = MAX_IMAGE_BYTES + 1;
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let remaining = (cap as usize).saturating_sub(bytes.len());
        if remaining == 0 {
            break;
        }
        let to_read = remaining.min(chunk.len());
        match file.read(&mut chunk[..to_read]) {
            Ok(0) => break,
            Ok(n) => bytes.extend_from_slice(&chunk[..n]),
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(ImageReadError::Io(tr!("Cannot read image: {}", err))),
        }
    }
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return Err(ImageReadError::TooLarge(tr!(
            "Image too large for preview ({} bytes)",
            format_size(bytes.len() as u64)
        )));
    }
    Ok((bytes, meta.len()))
}

/// 解碼並上傳圖片為 egui 貼圖；若超過目前 GPU 的 `max_texture_side` 會自動等比縮放，
/// 回傳 `(texture, 原始寬度, 原始高度)`。
pub(crate) fn load_image_texture(
    ctx: &egui::Context,
    bytes: &[u8],
    name_prefix: &str,
) -> Result<(egui::TextureHandle, u32, u32), String> {
    static NEXT_TEXTURE: AtomicUsize = AtomicUsize::new(1);
    let img = decode_preview_image(bytes).map_err(|err| tr!("Cannot decode image: {}", err))?;
    let orig_w = img.width();
    let orig_h = img.height();
    if orig_w == 0 || orig_h == 0 || orig_w > MAX_IMAGE_SIDE || orig_h > MAX_IMAGE_SIDE {
        return Err(tr!(
            "Image dimensions not supported: {} x {}",
            orig_w,
            orig_h
        ));
    }
    // 遵守 GPU／egui_kittest 的最大貼圖邊長限制，避免觸發 debug_assert panic。
    let gpu_max = ctx
        .input(|i| i.max_texture_side)
        .clamp(256, MAX_IMAGE_SIDE as usize) as u32;
    let rgba = if orig_w > gpu_max || orig_h > gpu_max {
        img.resize(gpu_max, gpu_max, image::imageops::FilterType::Triangle)
            .to_rgba8()
    } else {
        img.to_rgba8()
    };
    let (tex_w, tex_h) = (rgba.width(), rgba.height());
    let color_image =
        egui::ColorImage::from_rgba_unmultiplied([tex_w as usize, tex_h as usize], rgba.as_raw());
    let texture = ctx.load_texture(
        format!(
            "{}_{}",
            name_prefix,
            NEXT_TEXTURE.fetch_add(1, Ordering::Relaxed)
        ),
        color_image,
        egui::TextureOptions::LINEAR,
    );
    Ok((texture, orig_w, orig_h))
}

/// 計算面板目前游標項目的識別字串，供 Quick View 與 Follow 模式判斷是否需要重新載入。
pub(crate) fn quick_view_identity(tab: &Tab, entry: Option<&FileEntry>) -> String {
    let Some(entry) = entry else {
        return "none".to_string();
    };
    let mtime = entry
        .modified
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let archive_key = match &tab.archive {
        Some(arch) => {
            let zip_mtime = arch
                .zip_mtime
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            format!(
                "zip:{}|{}|{}",
                display_path(&arch.zip_path),
                arch.inner_dir,
                zip_mtime
            )
        }
        None => String::new(),
    };
    format!(
        "{:?}|{}|{}|{}|{}|{}",
        entry.kind,
        entry.name,
        entry.size,
        mtime,
        display_path(&entry.path),
        archive_key
    )
}

/// Lister 視窗目前的檢視模式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ListerMode {
    /// 圖片或 Markdown＋Mermaid 渲染預覽。
    Preview,
    /// 純文字檢視（支援自動換行與文字搜尋）。
    Text,
    /// 十六進位檢視（前 64 KiB）。
    Hex,
}

/// Lister 視窗綁定的檔案來源（鎖定模式時使用）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ListerSource {
    /// 磁碟上的一般檔案。
    File(PathBuf),
    /// ZIP 封存檔內的單一項目。
    ArchiveEntry {
        zip_path: PathBuf,
        inner_path: String,
        display_name: String,
    },
    /// 遠端檔案前綴快照（透過 FTP / FTPS / SFTP 非同步載入）。
    RemoteBuffer {
        display_name: String,
        remote_url: String,
        bytes: Vec<u8>,
        total_size: u64,
    },
    /// 僅保留快照（例如從 Follow 鎖定在資料夾或空項目時）。
    Snapshot {
        title_name: String,
        subtitle: String,
    },
}

impl ListerSource {
    fn display_name(&self) -> String {
        match self {
            ListerSource::File(path) => path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| display_path(path)),
            ListerSource::ArchiveEntry { display_name, .. } => display_name.clone(),
            ListerSource::RemoteBuffer { display_name, .. } => display_name.clone(),
            ListerSource::Snapshot { title_name, .. } => title_name.clone(),
        }
    }

    fn status_path(&self) -> String {
        match self {
            ListerSource::File(path) => display_path(path),
            ListerSource::ArchiveEntry {
                zip_path,
                inner_path,
                ..
            } => format!("{} :: {}", display_path(zip_path), inner_path),
            ListerSource::RemoteBuffer { remote_url, .. } => remote_url.clone(),
            ListerSource::Snapshot { subtitle, .. } => subtitle.clone(),
        }
    }

    /// 來源在封存檔內時，回傳標題用的格式標記。
    fn archive_tag(&self) -> Option<String> {
        match self {
            ListerSource::ArchiveEntry { zip_path, .. } => Some(archive_tag(zip_path)),
            _ => None,
        }
    }
}

/// 已解碼並建立行索引的文字快取。
pub(crate) struct TextCache {
    pub(crate) text: String,
    pub(crate) encoding: &'static str,
    pub(crate) truncated: bool,
    pub(crate) lines: Vec<Range<usize>>,
    /// 自動換行模式的視覺列快取（寬度或字型改變時重建）。
    wrap: Option<WrapCache>,
}

/// 自動換行的視覺列：每列為 `(行索引, 該行展開 Tab 後的位元組區間)`。
struct WrapCache {
    /// 建立時的 `(換行寬度, 字型大小, Tab 寬度)`，任一改變即重建。
    key: (u32, u32, usize),
    rows: Vec<(usize, Range<usize>)>,
}

/// 已產生的十六進位傾印快取。
pub(crate) struct HexCache {
    pub(crate) lines: Vec<String>,
    pub(crate) truncated: bool,
}

/// Markdown／Mermaid 預覽快取（記錄建立時的深淺色模式以自動同步主題）。
pub(crate) struct MarkdownCache {
    view: MarkdownView,
    dark_mode: bool,
}

/// 圖片貼圖快取（保留原始寬高供狀態列與縮放計算）。
pub(crate) struct ImageCache {
    texture: egui::TextureHandle,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

/// 已載入檔案的快取結構（以 `Box` 包裝避免 `ListerDoc` 列舉體積膨脹）。
pub(crate) struct LoadedDoc {
    /// 原始前綴位元組（圖片解碼後僅保留前 `MAX_HEX_BYTES` 節省記憶體）。
    bytes: Vec<u8>,
    file_size: u64,
    /// 可顯示為排版後頁面的標記格式。
    markup: Option<Markup>,
    is_image: bool,
    pub(crate) text: Option<TextCache>,
    pub(crate) hex: Option<HexCache>,
    pub(crate) markdown: Option<MarkdownCache>,
    pub(crate) image: Option<ImageCache>,
    /// PDF／Office 文件；內容在背景載入，`bytes` 只保留檔案開頭供 Hex 檢視。
    pub(crate) document: Option<DocView>,
    /// 圖片無法預覽而改以文字／Hex 檢視時的原因，顯示於狀態列。
    pub(crate) notice: Option<String>,
}

/// Lister 視窗載入後的文件內容。
pub(crate) enum ListerDoc {
    Empty(String),
    Folder(String),
    Message(String),
    /// 封存檔項目正在背景解碼。
    Reading(ArchiveRead),
    Loaded(Box<LoadedDoc>),
}

/// 小型封存檔項目通常很快讀完，先等一下可避免閃過「載入中」；逾時才改在背景繼續。
#[cfg(not(test))]
const ARCHIVE_READ_GRACE: Duration = Duration::from_millis(30);
/// 測試機忙碌時也要在同一幀讀完，結果才固定；大型壓縮 tar 不等待。
#[cfg(test)]
const ARCHIVE_READ_GRACE: Duration = Duration::from_secs(60);

/// 背景讀取中的封存檔項目；丟棄時通知執行緒停止解碼。
pub(crate) struct ArchiveRead {
    rx: mpsc::Receiver<std::io::Result<ArchiveEntryData>>,
    name: String,
    cancel: Arc<AtomicBool>,
}

impl Drop for ArchiveRead {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// 主視窗與 Lister 視窗共用的狀態；兩邊各自重繪，存取時才鎖定。
#[derive(Clone)]
pub(crate) struct ListerHandle(Arc<Mutex<ListerWindow>>);

impl ListerHandle {
    pub(crate) fn new(window: ListerWindow) -> Self {
        Self(Arc::new(Mutex::new(window)))
    }

    /// 鎖定視窗狀態；持有期間不可再呼叫 [`Self::show`]。
    pub(crate) fn lock(&self) -> MutexGuard<'_, ListerWindow> {
        self.0.lock()
    }

    /// 由主視窗每幀呼叫：同步內容並維持視窗開啟；回傳 `false` 表示使用者已關閉。
    pub(crate) fn show(
        &self,
        ctx: &egui::Context,
        active_tab: &Tab,
        cfg: ListerRenderConfig,
    ) -> bool {
        let (id, builder) = {
            let mut window = self.lock();
            if window.closed {
                return false;
            }
            window.sync_content(ctx, active_tab, cfg);
            let id = window.viewport_id();
            if std::mem::take(&mut window.pending_focus) {
                ctx.send_viewport_cmd_to(id, ViewportCommand::Focus);
            }
            (id, window.viewport_builder())
        };
        self.register(ctx, id, builder, cfg);
        // 設定、主題或跟隨的檔案可能已改變；獨立重繪的視窗不會自己知道。
        if !ctx.embed_viewports() {
            ctx.request_repaint_of(id);
        }
        !self.lock().closed
    }

    fn register(
        &self,
        ctx: &egui::Context,
        id: ViewportId,
        builder: ViewportBuilder,
        cfg: ListerRenderConfig,
    ) {
        let handle = self.clone();
        ctx.show_viewport_deferred(id, builder, move |ui, class| handle.draw(ui, class, cfg));
    }

    /// 繪製視窗內容；由 egui 在此視窗需要重繪時呼叫，主視窗可能正被隱藏。
    fn draw(&self, ui: &mut egui::Ui, class: ViewportClass, cfg: ListerRenderConfig) {
        let mut window = self.lock();
        let native = class != ViewportClass::EmbeddedWindow;
        if native && ui.ctx().input(|i| i.viewport().close_requested()) {
            window.closed = true;
        }
        if !window.closed {
            if native {
                if !window.follow_cursor {
                    window.sync_locked_content(ui.ctx(), cfg);
                }
            } else {
                // 內嵌視窗（如測試環境）設定明確最小尺寸，避免首幀高度未定導致版面塌縮。
                ui.set_min_size(Vec2::new(660.0, 440.0));
            }
            window.poll_archive_read(ui.ctx(), cfg);
            if !window.render_inner(ui, class, cfg) {
                window.closed = true;
            }
        }
        if window.closed {
            ui.ctx().request_repaint_of(ViewportId::ROOT);
            if native {
                if window.detach == DetachState::Attached {
                    window.detach = DetachState::Detached(Instant::now());
                    let (id, builder) = (window.viewport_id(), window.viewport_builder());
                    drop(window);
                    self.detach(ui.ctx(), id, builder, cfg);
                } else {
                    window.detach = DetachState::Finished;
                }
            }
        }
    }

    /// 視窗關閉後由主視窗每幀呼叫，清除 [`Self::detach`] 留下的殘留；回傳 `true` 表示已處理完。
    ///
    /// 主視窗隱藏時，eframe 仍可能因為 Lister 還看得見而跑一次主視窗的 UI，且早於 Lister 的
    /// 最後一輪。此時不可登記：主視窗之後不再重繪，沒有人能移除它，而 Wayland 又不能隱藏
    /// 視窗，結果留下黑色的空白視窗。所以先等 Lister 自己移除；它也被隱藏而不重繪時，逾時
    /// 才由主視窗接手。
    ///
    /// egui 在視窗最後一輪結束時會重新建立它的空白狀態，且父視窗仍是它自己，因此不會被
    /// 移除，主視窗重繪時就變成空白視窗。這裡以隱藏的視窗登記回主視窗名下；主視窗下一輪
    /// 不再登記，便會移除。
    pub(crate) fn release(&self, ctx: &egui::Context) -> bool {
        let (id, detach) = {
            let window = self.lock();
            (window.viewport_id(), window.detach)
        };
        match detach {
            DetachState::Attached => return true,
            DetachState::Detached(since) => {
                let waited = since.elapsed();
                if waited < DETACH_TIMEOUT {
                    ctx.request_repaint_after(DETACH_TIMEOUT - waited);
                    return false;
                }
            }
            DetachState::Finished => {}
        }
        let hidden = ViewportBuilder::default().with_visible(false);
        ctx.show_viewport_deferred(id, hidden, |_, _| {});
        ctx.request_repaint();
        true
    }

    /// 讓視窗不必等主視窗重繪就能關閉。
    ///
    /// egui 只在「父視窗」跑完一輪而沒有再次登記子視窗時，才移除子視窗；主視窗隱藏時
    /// 不會跑。這裡從視窗自己的繪製中重新登記，父視窗因此變成它自己；下一輪繪製不再
    /// 登記，視窗隨即移除。
    fn detach(
        &self,
        ctx: &egui::Context,
        id: ViewportId,
        builder: ViewportBuilder,
        cfg: ListerRenderConfig,
    ) {
        self.register(ctx, id, builder, cfg);
        ctx.request_repaint_of(id);
    }
}

/// 等 Lister 自己移除視窗的時間上限（見 [`ListerHandle::release`]）。
const DETACH_TIMEOUT: Duration = Duration::from_millis(500);

/// Lister 視窗關閉時脫離主視窗的進度。
#[derive(Clone, Copy, PartialEq, Eq)]
enum DetachState {
    Attached,
    /// 已脫離，等待最後一輪繪製。
    Detached(Instant),
    /// 最後一輪繪製已執行，視窗已移除。
    Finished,
}

/// 單一獨立 Lister／Quick View 視窗的完整狀態。
pub(crate) struct ListerWindow {
    pub(crate) id: u64,
    pub(crate) title: String,
    pub(crate) source: ListerSource,
    /// `true` 時隨主視窗目前作用中面板游標自動切換預覽（Quick View 獨立視窗模式）。
    pub(crate) follow_cursor: bool,
    pub(crate) mode: ListerMode,
    pub(crate) word_wrap: bool,
    pub(crate) image_fit: bool,
    /// 使用者指定的文字編碼；`None` 為自動判斷。
    encoding: Option<&'static Encoding>,
    pub(crate) doc: ListerDoc,
    /// 同一視窗一次只解碼一個封存檔項目，快速移動游標時不會同時跑很多個。
    pub(crate) read_slot: Arc<std::sync::Mutex<()>>,
    /// Follow 模式下用於比對是否需要重建預覽的識別鍵。
    identity: String,
    /// 是否需要在下一幀載入內容（支援無 `egui::Context` 時建立視窗）。
    needs_load: bool,
    /// 使用者已關閉此視窗，等主視窗下次繪製時移除。
    closed: bool,
    /// 關閉時脫離主視窗的進度（見 [`ListerHandle::detach`]）。
    detach: DetachState,
    /// 是否需要在下一幀送出 Focus 指令把既有視窗帶到前景。
    pending_focus: bool,
    /// 搜尋列展開狀態與查詢字串。
    pub(crate) find_open: bool,
    pub(crate) find_query: String,
    pub(crate) find_case_sensitive: bool,
    find_focus_next: bool,
    find_last: Option<(String, bool)>,
    pub(crate) find_matches: Vec<usize>,
    pub(crate) find_current: Option<usize>,
    scroll_to_line: Option<usize>,
}

impl ListerWindow {
    /// 建立獨立 Lister 視窗；`follow_cursor` 為 `true` 時為跟隨主視窗游標的 Quick View。
    pub(crate) fn new(id: u64, source: ListerSource, follow_cursor: bool, word_wrap: bool) -> Self {
        let title = format_lister_title(&source, follow_cursor);
        Self {
            id,
            title,
            source,
            follow_cursor,
            mode: ListerMode::Text,
            word_wrap,
            image_fit: true,
            encoding: None,
            doc: ListerDoc::Empty(tr!("Loading preview...").to_string()),
            read_slot: Arc::default(),
            identity: String::new(),
            needs_load: true,
            closed: false,
            detach: DetachState::Attached,
            pending_focus: false,
            find_open: false,
            find_query: String::new(),
            find_case_sensitive: false,
            find_focus_next: false,
            find_last: None,
            find_matches: Vec::new(),
            find_current: None,
            scroll_to_line: None,
        }
    }

    /// 取得此獨立視窗專屬且唯一的 `ViewportId`。
    pub(crate) fn viewport_id(&self) -> ViewportId {
        ViewportId::from_hash_of(("rscommander_lister", self.id))
    }

    /// 判斷此視窗是否正鎖定檢視指定的磁碟檔案。
    pub(crate) fn matches_file(&self, path: &Path) -> bool {
        !self.follow_cursor && matches!(&self.source, ListerSource::File(p) if same_path(p, path))
    }

    /// 判斷此視窗是否正鎖定檢視指定的封存檔項目。
    pub(crate) fn matches_archive_entry(&self, zip_path: &Path, inner_path: &str) -> bool {
        !self.follow_cursor
            && matches!(
                &self.source,
                ListerSource::ArchiveEntry {
                    zip_path: z,
                    inner_path: i,
                    ..
                } if same_path(z, zip_path) && i == inner_path
            )
    }

    /// 標記於下一幀重新載入（不搶焦點）。
    pub(crate) fn request_reload(&mut self) {
        self.needs_load = true;
    }

    /// 標記於下一幀重新載入並將視窗帶至前景。
    /// 仍在背景讀取時不重新開始，以免重複按 F3 讓進度歸零。
    pub(crate) fn request_reload_and_focus(&mut self) {
        if !matches!(self.doc, ListerDoc::Reading(_)) {
            self.needs_load = true;
        }
        self.pending_focus = true;
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed
    }

    /// 標記於下一幀將視窗帶至前景。
    pub(crate) fn request_focus(&mut self) {
        self.pending_focus = true;
    }

    /// 清除搜尋快取，迫使下次對新載入的文件重新計算匹配行。
    fn reset_search_results(&mut self) {
        self.find_matches.clear();
        self.find_current = None;
        self.scroll_to_line = None;
        self.find_last = None;
    }

    /// 確保目前顯示模式所需的快取（文字／Hex／Markdown）已就緒，並同步深淺色主題。
    /// 丟棄以其他編碼解出的文字，下次 [`Self::ensure_mode_cache`] 會重新解碼。
    fn discard_decoded_text(&mut self) {
        if let ListerDoc::Loaded(loaded) = &mut self.doc
            && loaded.document.is_none()
        {
            loaded.text = None;
            loaded.markdown = None;
        }
    }

    fn set_encoding(&mut self, ctx: &egui::Context, encoding: Option<&'static Encoding>) {
        self.encoding = encoding;
        self.discard_decoded_text();
        self.ensure_mode_cache(ctx);
        self.reset_search_results();
        if self.find_open && !self.find_query.is_empty() {
            self.sync_search(false);
        }
    }

    fn ensure_mode_cache(&mut self, ctx: &egui::Context) {
        let dark_mode = ctx.global_style().visuals.dark_mode;
        let ListerDoc::Loaded(loaded) = &mut self.doc else {
            return;
        };
        if let Some(document) = &mut loaded.document {
            if !document.poll() {
                return;
            }
            loaded.file_size = document.size();
            if loaded.bytes.is_empty() {
                loaded.bytes = document.take_head();
            }
            if self.mode == ListerMode::Text && loaded.text.is_none() {
                let Some(text) = document.text() else {
                    return;
                };
                loaded.text = Some(TextCache {
                    lines: line_ranges(&text),
                    text,
                    encoding: tr!("Extracted text"),
                    truncated: false,
                    wrap: None,
                });
                // 文字晚於搜尋字串到達時，重新搜尋一次。
                self.find_last = None;
                if self.find_open && !self.find_query.is_empty() {
                    self.sync_search(false);
                }
                return;
            }
        }
        match self.mode {
            ListerMode::Text => {
                if loaded.text.is_none() {
                    loaded.text = Some(build_text_cache(
                        &loaded.bytes,
                        loaded.file_size,
                        self.encoding
                            .or_else(|| loaded.markup.and_then(|m| m.encoding(&loaded.bytes))),
                    ));
                }
            }
            ListerMode::Hex => {
                if loaded.hex.is_none() {
                    loaded.hex = Some(build_hex_cache(&loaded.bytes, loaded.file_size));
                }
            }
            ListerMode::Preview => {
                if let Some(markup) = loaded.markup {
                    if loaded.text.is_none() {
                        loaded.text = Some(build_text_cache(
                            &loaded.bytes,
                            loaded.file_size,
                            self.encoding.or_else(|| markup.encoding(&loaded.bytes)),
                        ));
                    }
                    let needs_rebuild = loaded
                        .markdown
                        .as_ref()
                        .is_none_or(|cache| cache.dark_mode != dark_mode);
                    if needs_rebuild && let Some(text_cache) = loaded.text.as_ref() {
                        loaded.markdown = Some(MarkdownCache {
                            view: markup.view(ctx, &text_cache.text),
                            dark_mode,
                        });
                    }
                }
            }
        }
    }

    /// 依目前 `source` 或 `follow_cursor` 狀態載入／同步文件內容。
    pub(crate) fn sync_content(
        &mut self,
        ctx: &egui::Context,
        active_tab: &Tab,
        cfg: ListerRenderConfig,
    ) {
        let dark_mode = ctx.global_style().visuals.dark_mode;
        if self.follow_cursor {
            let entry = active_tab.cursor_entry();
            let id = format!(
                "{}|{}|{}|{}",
                quick_view_identity(active_tab, entry),
                dark_mode,
                cfg.render_markdown,
                cfg.max_text_bytes,
            );
            if !self.needs_load && id == self.identity {
                self.ensure_mode_cache(ctx);
                return;
            }
            self.needs_load = false;
            self.identity = id;
            let (source, doc, default_mode) =
                load_from_tab_entry(ctx, active_tab, entry, cfg, &self.read_slot);
            self.source = source;
            self.title = format_lister_title(&self.source, true);
            self.set_doc(ctx, doc, default_mode);
            return;
        }

        self.sync_locked_content(ctx, cfg);
    }

    /// 載入鎖定檔案的內容並備妥目前模式的快取；不需要主視窗的面板狀態。
    fn sync_locked_content(&mut self, ctx: &egui::Context, cfg: ListerRenderConfig) {
        if self.needs_load {
            self.needs_load = false;
            let (doc, default_mode) = load_from_source(ctx, &self.source, cfg, &self.read_slot);
            self.title = format_lister_title(&self.source, false);
            self.set_doc(ctx, doc, default_mode);
            return;
        }
        self.ensure_mode_cache(ctx);
    }

    /// 換上新載入的內容，並備妥顯示與搜尋所需的快取。
    fn set_doc(&mut self, ctx: &egui::Context, doc: ListerDoc, default_mode: ListerMode) {
        self.doc = doc;
        if self.encoding.is_some() {
            self.discard_decoded_text();
        }
        self.mode = default_mode;
        self.reset_search_results();
        self.ensure_mode_cache(ctx);
        if self.find_open && !self.find_query.is_empty() {
            self.sync_search(false);
        }
    }

    /// 收取背景讀取的封存檔項目；由視窗自己的繪製呼叫，主視窗隱藏時也能更新。
    fn poll_archive_read(&mut self, ctx: &egui::Context, cfg: ListerRenderConfig) {
        let ListerDoc::Reading(read) = &self.doc else {
            return;
        };
        let result = match read.rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => Err(archive_reader_stopped()),
        };
        let (doc, mode) = build_archive_doc(ctx, result, &read.name, cfg);
        self.set_doc(ctx, doc, mode);
    }

    /// 更新文字搜尋結果；若查詢有變更或檔案切換則重新掃描。
    fn sync_search(&mut self, jump_to_first: bool) {
        if self.mode != ListerMode::Text {
            return;
        }
        let unchanged = self
            .find_last
            .as_ref()
            .is_some_and(|(q, c)| q == &self.find_query && *c == self.find_case_sensitive);
        if unchanged {
            return;
        }
        self.find_last = Some((self.find_query.clone(), self.find_case_sensitive));
        self.find_matches.clear();
        self.find_current = None;

        if self.find_query.is_empty() {
            return;
        }
        let ListerDoc::Loaded(loaded) = &self.doc else {
            return;
        };
        let Some(text_cache) = loaded.text.as_ref() else {
            return;
        };
        self.find_matches = find_matching_lines(
            &text_cache.text,
            &text_cache.lines,
            &self.find_query,
            self.find_case_sensitive,
        );
        if !self.find_matches.is_empty() {
            self.find_current = Some(0);
            if jump_to_first {
                self.scroll_to_line = Some(self.find_matches[0]);
            }
        }
    }

    /// 跳至上一個或下一個搜尋匹配行。
    pub(crate) fn step_search(&mut self, forward: bool) {
        self.sync_search(false);
        let len = self.find_matches.len();
        if len == 0 {
            self.find_current = None;
            return;
        }
        let next = match self.find_current {
            Some(cur) if forward => (cur + 1) % len,
            Some(cur) => (cur + len - 1) % len,
            None => 0,
        };
        self.find_current = Some(next);
        self.scroll_to_line = Some(self.find_matches[next]);
    }

    fn viewport_builder(&self) -> ViewportBuilder {
        ViewportBuilder::default()
            .with_title(self.title.clone())
            .with_inner_size([860.0, 620.0])
            .with_min_inner_size([440.0, 320.0])
    }

    /// 渲染視窗內部（頂部工具列、可選搜尋列、底部狀態列與主內容區）。
    fn render_inner(
        &mut self,
        ui: &mut egui::Ui,
        viewport_class: ViewportClass,
        cfg: ListerRenderConfig,
    ) -> bool {
        let mut keep_open = true;
        let is_loaded = matches!(self.doc, ListerDoc::Loaded(_));
        let has_preview = matches!(
            &self.doc,
            ListerDoc::Loaded(loaded) if loaded.is_image || loaded.markup.is_some() || loaded.document.is_some()
        );

        // 原生獨立視窗直接處理視窗專屬快捷鍵（EmbeddedWindow 避免與主視窗快捷鍵衝突）。
        if viewport_class == ViewportClass::Deferred {
            let wants_kb = ui.ctx().egui_wants_keyboard_input();
            let (
                pressed_esc,
                pressed_close_cmd,
                pressed_find,
                pressed_next,
                pressed_prev,
                pressed_reload,
                pressed_1,
                pressed_2,
                pressed_3,
                pressed_w,
            ) = ui.ctx().input(|i| {
                let cmd = i.modifiers.command || i.modifiers.ctrl;
                let no_mod = !i.modifiers.any();
                (
                    i.key_pressed(Key::Escape),
                    cmd && i.key_pressed(Key::W),
                    cmd && i.key_pressed(Key::F),
                    !i.modifiers.shift && i.key_pressed(Key::F3),
                    i.modifiers.shift && i.key_pressed(Key::F3),
                    (cmd && i.key_pressed(Key::R)) || (no_mod && i.key_pressed(Key::F5)),
                    !wants_kb && no_mod && i.key_pressed(Key::Num1),
                    !wants_kb && no_mod && i.key_pressed(Key::Num2),
                    !wants_kb && no_mod && i.key_pressed(Key::Num3),
                    !wants_kb && no_mod && i.key_pressed(Key::W),
                )
            });
            if pressed_close_cmd {
                return false;
            }
            if pressed_esc {
                if self.find_open {
                    self.find_open = false;
                } else {
                    return false;
                }
            }
            if pressed_find && is_loaded {
                self.mode = ListerMode::Text;
                self.ensure_mode_cache(ui.ctx());
                self.find_open = true;
                self.find_focus_next = true;
                if !self.find_query.is_empty() {
                    self.sync_search(false);
                }
            }
            if pressed_next && self.mode == ListerMode::Text && !self.find_query.is_empty() {
                self.step_search(true);
            }
            if pressed_prev && self.mode == ListerMode::Text && !self.find_query.is_empty() {
                self.step_search(false);
            }
            if pressed_reload {
                self.needs_load = true;
                self.identity.clear();
                // 立即型子視窗由主視窗驅動，重載時須通知 ROOT 重繪。
                ui.ctx().request_repaint_of(ViewportId::ROOT);
            }
            if is_loaded {
                if pressed_1 {
                    self.mode = ListerMode::Text;
                    self.ensure_mode_cache(ui.ctx());
                    if self.find_open && !self.find_query.is_empty() {
                        self.sync_search(false);
                    }
                } else if pressed_2 {
                    self.mode = ListerMode::Hex;
                    self.ensure_mode_cache(ui.ctx());
                } else if pressed_3 && has_preview {
                    self.mode = ListerMode::Preview;
                    self.ensure_mode_cache(ui.ctx());
                }
                if pressed_w && self.mode == ListerMode::Text {
                    self.word_wrap = !self.word_wrap;
                }
            }
        }

        // 頂部工具列＋搜尋列。
        egui::Panel::top(("lister_top", self.id))
            .resizable(false)
            .frame(egui::Frame::new().inner_margin(egui::Margin::same(4)))
            .show(ui, |ui| {
                skin::with_toolbar_background(ui, 4.0, false, |ui| {
                    ui.horizontal(|ui| {
                        if is_loaded {
                            if has_preview {
                                let tone = if self.mode == ListerMode::Preview {
                                    Tone::Blue
                                } else {
                                    Tone::Silver
                                };
                                if skin::button_tone(ui, tr!("Preview"), tone).clicked() {
                                    self.mode = ListerMode::Preview;
                                    self.ensure_mode_cache(ui.ctx());
                                }
                            }
                            let text_tone = if self.mode == ListerMode::Text {
                                Tone::Blue
                            } else {
                                Tone::Silver
                            };
                            if skin::button_tone(ui, tr!("Text"), text_tone).clicked() {
                                self.mode = ListerMode::Text;
                                self.ensure_mode_cache(ui.ctx());
                                if self.find_open && !self.find_query.is_empty() {
                                    self.sync_search(false);
                                }
                            }
                            let hex_tone = if self.mode == ListerMode::Hex {
                                Tone::Blue
                            } else {
                                Tone::Silver
                            };
                            if skin::button_tone(ui, tr!("Hex"), hex_tone).clicked() {
                                self.mode = ListerMode::Hex;
                                self.ensure_mode_cache(ui.ctx());
                            }
                            ui.separator();

                            if self.mode == ListerMode::Text {
                                let wrap_tone = if self.word_wrap {
                                    Tone::Blue
                                } else {
                                    Tone::Silver
                                };
                                if skin::button_tone(ui, tr!("Wrap"), wrap_tone).clicked() {
                                    self.word_wrap = !self.word_wrap;
                                }
                                let decoded_from_bytes = matches!(
                                    &self.doc,
                                    ListerDoc::Loaded(loaded) if loaded.document.is_none()
                                );
                                if decoded_from_bytes {
                                    let mut picked = self.encoding;
                                    let auto = tr!("Encoding: auto");
                                    egui::ComboBox::from_id_salt(("lister_encoding", self.id))
                                        .selected_text(picked.map_or(auto, Encoding::name))
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(&mut picked, None, auto);
                                            for encoding in TEXT_ENCODINGS {
                                                ui.selectable_value(
                                                    &mut picked,
                                                    Some(encoding),
                                                    encoding.name(),
                                                );
                                            }
                                        });
                                    if picked != self.encoding {
                                        self.set_encoding(ui.ctx(), picked);
                                    }
                                }
                                let find_tone = if self.find_open {
                                    Tone::Blue
                                } else {
                                    Tone::Silver
                                };
                                if skin::button_tone(ui, tr!("Find"), find_tone).clicked() {
                                    self.find_open = !self.find_open;
                                    if self.find_open {
                                        self.find_focus_next = true;
                                        if !self.find_query.is_empty() {
                                            self.sync_search(false);
                                        }
                                    }
                                }
                            } else if self.mode == ListerMode::Preview
                                && matches!(&self.doc, ListerDoc::Loaded(loaded) if loaded.is_image)
                            {
                                let fit_label = if self.image_fit {
                                    tr!("Fit window")
                                } else {
                                    tr!("Actual size (100%)")
                                };
                                if skin::button(ui, fit_label).clicked() {
                                    self.image_fit = !self.image_fit;
                                }
                            }
                        }

                        let follow_tone = if self.follow_cursor {
                            Tone::Blue
                        } else {
                            Tone::Silver
                        };
                        if skin::button_tone(ui, tr!("Follow cursor"), follow_tone)
                            .on_hover_text(tr!(
                                "Automatically preview the item under the cursor in the main window"
                            ))
                            .clicked()
                        {
                            self.follow_cursor = !self.follow_cursor;
                            if self.follow_cursor {
                                self.identity.clear();
                                self.needs_load = true;
                                ui.ctx().request_repaint_of(ViewportId::ROOT);
                            } else {
                                self.title = format_lister_title(&self.source, false);
                            }
                        }

                        // 封存檔內與遠端的檔案沒有可以交給瀏覽器的本機路徑。
                        if matches!(&self.doc, ListerDoc::Loaded(loaded) if loaded.markup == Some(Markup::Html))
                            && let ListerSource::File(path) = &self.source
                            && skin::button(ui, tr!("Open in browser"))
                                .on_hover_text(tr!(
                                    "Open with the default application. The browser runs scripts and loads external content."
                                ))
                                .clicked()
                            && let Err(err) = open_file(path)
                            && let ListerDoc::Loaded(loaded) = &mut self.doc
                        {
                            loaded.notice = Some(tr!("Cannot open: {}", err));
                        }

                        if !matches!(self.source, ListerSource::Snapshot { .. })
                            && skin::button(ui, tr!("Reload")).clicked()
                        {
                            self.needs_load = true;
                            self.identity.clear();
                            ui.ctx().request_repaint_of(ViewportId::ROOT);
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if skin::button(ui, tr!("Close")).clicked() {
                                keep_open = false;
                            }
                        });
                    });

                    // 搜尋列（僅在文字模式展開）。
                    if self.find_open && self.mode == ListerMode::Text && is_loaded {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label(tr!("Find:"));
                            let resp = skin::field(
                                ui,
                                egui::TextEdit::singleline(&mut self.find_query)
                                    .desired_width(220.0)
                                    .hint_text(tr!("Search text..."))
                                    // 停用預設 Enter 交出焦點，讓 Enter 與 Shift+Enter 都能穩定保留焦點並跳轉。
                                    .return_key(None),
                            );
                            if self.find_focus_next {
                                self.find_focus_next = false;
                                resp.request_focus();
                            }
                            if resp.changed() {
                                self.sync_search(true);
                            }
                            if resp.has_focus() && ui.ctx().input(|i| i.key_pressed(Key::Enter)) {
                                let backward = ui.ctx().input(|i| i.modifiers.shift);
                                self.step_search(!backward);
                            }
                            let case_tone = if self.find_case_sensitive {
                                Tone::Blue
                            } else {
                                Tone::Silver
                            };
                            if skin::button_tone(ui, tr!("Aa"), case_tone)
                                .on_hover_text(tr!("Match case"))
                                .clicked()
                            {
                                self.find_case_sensitive = !self.find_case_sensitive;
                                self.sync_search(true);
                            }
                            if skin::button(ui, tr!("Prev")).clicked() {
                                self.step_search(false);
                            }
                            if skin::button(ui, tr!("Next")).clicked() {
                                self.step_search(true);
                            }
                            if !self.find_query.is_empty() {
                                if self.find_matches.is_empty() {
                                    ui.colored_label(
                                        Color32::from_rgb(0xd0, 0x38, 0x38),
                                        RichText::new(tr!("No matches")).small(),
                                    );
                                } else {
                                    let cur = self.find_current.map(|i| i + 1).unwrap_or(0);
                                    ui.label(
                                        RichText::new(tr!(
                                            "{} / {} line(s)",
                                            cur,
                                            self.find_matches.len()
                                        ))
                                        .small(),
                                    );
                                }
                            }
                            if skin::small_button(ui, "x").clicked() {
                                self.find_open = false;
                            }
                        });
                    }
                });
            });

        // 底部狀態列。
        let status_summary = self.build_status_summary();
        egui::Panel::bottom(("lister_bottom", self.id))
            .resizable(false)
            .frame(egui::Frame::new().inner_margin(egui::Margin::same(4)))
            .show(ui, |ui| {
                skin::with_toolbar_background(ui, 4.0, true, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&status_summary.left)
                                    .small()
                                    .color(text_gray()),
                            )
                            .truncate(),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if status_summary.truncated {
                                ui.colored_label(
                                    error_red(),
                                    RichText::new(tr!("(truncated preview)")).small(),
                                );
                            }
                            if !status_summary.right.is_empty() {
                                ui.label(
                                    RichText::new(&status_summary.right)
                                        .small()
                                        .color(text_gray()),
                                );
                            }
                            if let ListerDoc::Loaded(loaded) = &self.doc
                                && let Some(notice) = &loaded.notice
                            {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(notice).small().color(error_red()),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(notice);
                            }
                        });
                    });
                });
            });

        // 中央主內容區（以視窗 ID 隔離 ScrollArea 狀態，避免多開內嵌視窗互相影響）。
        let win_id = self.id;
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(ui.visuals().panel_fill)
                    .inner_margin(egui::Margin::same(6)),
            )
            .show(ui, |ui| {
                ui.push_id(("lister_body", win_id), |ui| {
                    self.render_body(ui, cfg.viewer);
                });
            });

        keep_open
    }

    /// 繪製主內容區（文字／Hex／圖片／Markdown／資料夾摘要／錯誤訊息）。
    fn render_body(&mut self, ui: &mut egui::Ui, viewer_opts: ViewerRenderOpts) {
        let font_size = viewer_opts.effective_font_size();
        let avail_h = ui.available_height().max(80.0);

        // 文件在背景載入；結果到達後才能建立文字與 Hex 快取。
        self.ensure_mode_cache(ui.ctx());
        if self.mode != ListerMode::Hex
            && let ListerDoc::Loaded(loaded) = &mut self.doc
            && let Some(document) = &mut loaded.document
            && document.needs_password()
        {
            document.ui(ui, avail_h);
            return;
        }
        match &mut self.doc {
            ListerDoc::Empty(msg) | ListerDoc::Folder(msg) => {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .max_height(avail_h)
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(
                            RichText::new(msg.as_str()).monospace().size(font_size),
                        ));
                    });
            }
            ListerDoc::Message(msg) => {
                ui.colored_label(error_red(), msg.as_str());
            }
            ListerDoc::Reading(_) => loading_ui(ui),
            ListerDoc::Loaded(loaded) => match self.mode {
                ListerMode::Preview => {
                    if let Some(document) = &mut loaded.document {
                        document.ui(ui, avail_h);
                    } else if let Some(img) = &loaded.image {
                        render_image_body(ui, img, avail_h, self.image_fit);
                    } else if let Some(md) = &mut loaded.markdown {
                        md.view.ui(ui, avail_h);
                    } else if let Some(text_cache) = &mut loaded.text {
                        render_text_body(
                            ui,
                            text_cache,
                            avail_h,
                            viewer_opts,
                            self.word_wrap,
                            &self.find_matches,
                            self.find_current,
                            &mut self.scroll_to_line,
                        );
                    } else {
                        ui.label(tr!("Preview not available for this file."));
                    }
                }
                ListerMode::Text => {
                    if let Some(text_cache) = &mut loaded.text {
                        render_text_body(
                            ui,
                            text_cache,
                            avail_h,
                            viewer_opts,
                            self.word_wrap,
                            &self.find_matches,
                            self.find_current,
                            &mut self.scroll_to_line,
                        );
                    } else {
                        loading_ui(ui);
                    }
                }
                ListerMode::Hex => {
                    if let Some(hex_cache) = &loaded.hex {
                        render_hex_body(ui, hex_cache, avail_h, font_size);
                    } else {
                        loading_ui(ui);
                    }
                }
            },
        }
    }

    /// 組合底部狀態列文字。
    fn build_status_summary(&self) -> StatusSummary {
        let left = self.source.status_path();
        match &self.doc {
            ListerDoc::Empty(_)
            | ListerDoc::Folder(_)
            | ListerDoc::Message(_)
            | ListerDoc::Reading(_) => StatusSummary {
                left,
                right: String::new(),
                truncated: false,
            },
            ListerDoc::Loaded(loaded) => match self.mode {
                ListerMode::Preview => {
                    if let Some(document) = &loaded.document {
                        StatusSummary {
                            left,
                            right: format!(
                                "{} | {}",
                                document.summary(),
                                format_size(document.size())
                            )
                            .trim_start_matches(" | ")
                            .to_string(),
                            truncated: false,
                        }
                    } else if let Some(img) = &loaded.image {
                        StatusSummary {
                            left,
                            right: format!(
                                "{} x {} | {}",
                                img.width,
                                img.height,
                                format_size(loaded.file_size)
                            ),
                            truncated: false,
                        }
                    } else if let Some(t) = &loaded.text {
                        StatusSummary {
                            left,
                            right: if loaded.markup == Some(Markup::Html) {
                                format!("HTML | {} | {}", t.encoding, format_size(loaded.file_size))
                            } else {
                                tr!(
                                    "Markdown | {} | {} line(s)",
                                    format_size(loaded.file_size),
                                    t.lines.len()
                                )
                            },
                            truncated: t.truncated,
                        }
                    } else {
                        StatusSummary {
                            left,
                            right: format_size(loaded.file_size),
                            truncated: false,
                        }
                    }
                }
                ListerMode::Text => {
                    if let Some(t) = &loaded.text {
                        StatusSummary {
                            left,
                            right: format!(
                                "{} | {} | {}",
                                t.encoding,
                                tr!("{} line(s)", t.lines.len()),
                                format_size(loaded.file_size)
                            ),
                            truncated: t.truncated,
                        }
                    } else {
                        StatusSummary {
                            left,
                            right: format_size(loaded.file_size),
                            truncated: false,
                        }
                    }
                }
                ListerMode::Hex => StatusSummary {
                    left,
                    right: tr!("Hex | {}", format_size(loaded.file_size)),
                    truncated: loaded.hex.as_ref().is_some_and(|h| h.truncated),
                },
            },
        }
    }
}

struct StatusSummary {
    left: String,
    right: String,
    truncated: bool,
}

fn format_lister_title(source: &ListerSource, follow_cursor: bool) -> String {
    let name = source.display_name();
    if follow_cursor {
        if name.is_empty() {
            tr!("Quick View").to_string()
        } else if let Some(tag) = source.archive_tag() {
            tr!("Quick View - {} [{}]", name, tag)
        } else {
            tr!("Quick View - {}", name)
        }
    } else if let Some(tag) = source.archive_tag() {
        tr!("Lister - {} [{}]", name, tag)
    } else {
        tr!("Lister - {}", name)
    }
}

/// `encoding` 為 `None` 時自動判斷。
fn build_text_cache(
    bytes: &[u8],
    file_size: u64,
    encoding: Option<&'static Encoding>,
) -> TextCache {
    let decoded = match encoding {
        Some(encoding) => decode_text_as(bytes, file_size, encoding),
        None => decode_text_bytes(bytes, file_size),
    };
    let lines = line_ranges(&decoded.text);
    TextCache {
        text: decoded.text,
        encoding: decoded.encoding,
        truncated: decoded.truncated,
        lines,
        wrap: None,
    }
}

fn build_hex_cache(bytes: &[u8], file_size: u64) -> HexCache {
    let hex_limit = bytes.len().min(MAX_HEX_BYTES);
    let lines = hex_dump(&bytes[..hex_limit]);
    let truncated = file_size > hex_limit as u64;
    HexCache { lines, truncated }
}

/// 依 `ListerSource` 載入檔案內容與預設檢視模式。
fn load_from_source(
    ctx: &egui::Context,
    source: &ListerSource,
    cfg: ListerRenderConfig,
    slot: &Arc<std::sync::Mutex<()>>,
) -> (ListerDoc, ListerMode) {
    match source {
        ListerSource::File(path) => {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            load_disk_file(ctx, path, &name, cfg)
        }
        ListerSource::ArchiveEntry {
            zip_path,
            inner_path,
            display_name,
        } => load_archive_file(ctx, zip_path, inner_path, display_name, cfg, slot),
        ListerSource::RemoteBuffer {
            display_name,
            bytes,
            total_size,
            ..
        } => {
            let size = (*total_size).max(bytes.len() as u64);
            if is_image_extension(display_name)
                && bytes.len() as u64 <= MAX_IMAGE_BYTES
                && let Ok(img_doc) = build_image_doc(ctx, bytes.clone(), size)
            {
                return img_doc;
            }
            if is_document_extension(display_name) && bytes.len() as u64 >= size {
                return build_document_doc(DocView::open_bytes(bytes.clone(), display_name));
            }
            build_bytes_doc(ctx, bytes.clone(), size, display_name, cfg)
        }
        ListerSource::Snapshot { .. } => (
            ListerDoc::Empty(tr!("No item under the cursor.").to_string()),
            ListerMode::Text,
        ),
    }
}

/// 依面板目前游標項目載入（供 Follow 獨立 Quick View 模式使用）。
fn load_from_tab_entry(
    ctx: &egui::Context,
    tab: &Tab,
    entry: Option<&FileEntry>,
    cfg: ListerRenderConfig,
    slot: &Arc<std::sync::Mutex<()>>,
) -> (ListerSource, ListerDoc, ListerMode) {
    let Some(entry) = entry else {
        return (
            ListerSource::Snapshot {
                title_name: String::new(),
                subtitle: String::new(),
            },
            ListerDoc::Empty(tr!("No item under the cursor.").to_string()),
            ListerMode::Text,
        );
    };
    if entry.is_parent() {
        return (
            ListerSource::Snapshot {
                title_name: entry.name.clone(),
                subtitle: display_path(&tab.path),
            },
            ListerDoc::Folder(tr!("Parent folder\nPress Enter or Backspace to go up.").to_string()),
            ListerMode::Text,
        );
    }
    if let Some(rem) = &tab.remote {
        let remote_url = format!("{}{}", rem.endpoint, entry.path.to_string_lossy());
        return (
            ListerSource::Snapshot {
                title_name: entry.name.clone(),
                subtitle: remote_url.clone(),
            },
            ListerDoc::Folder(tr!("Remote item\n{}\nPress F3 to view.", remote_url)),
            ListerMode::Text,
        );
    }
    if entry.is_dir_like() {
        let text = if let Some(arch) = &tab.archive {
            let inner = inner_path_from_entry(&arch.zip_path, &entry.path).unwrap_or_default();
            tr!(
                "Folder inside archive\nArchive: {}\nPath: {}/",
                display_path(&arch.zip_path),
                inner.trim_matches('/')
            )
        } else {
            tr!("Folder\n{}", display_path(&entry.path))
        };
        return (
            ListerSource::Snapshot {
                title_name: entry.name.clone(),
                subtitle: display_path(&entry.path),
            },
            ListerDoc::Folder(text),
            ListerMode::Text,
        );
    }
    // OOXML 檔案本身是 ZIP，不列出封存檔摘要。
    if !tab.is_archive()
        && !is_document_extension(&entry.name)
        && let Some(format) = detect_archive_format(&entry.path)
    {
        let format_title = format.title();
        let listing = if archive_listing_is_slow(&entry.path) {
            None
        } else {
            Some(list_archive_directory(&entry.path, ""))
        };
        let summary = match listing {
            None => crate::app::slow_archive_summary(entry, format_title),
            Some(Ok(entries)) => {
                let count = entries.iter().filter(|e| e.is_selectable()).count();
                let mut lines = vec![
                    format_title.to_string(),
                    display_path(&entry.path),
                    tr!("{} item(s) at archive root", count),
                    String::new(),
                ];
                for item in entries.iter().filter(|e| e.is_selectable()).take(50) {
                    if item.is_dir() {
                        lines.push(tr!("[DIR] {}", item.name));
                    } else {
                        lines.push(format!("{:>12}  {}", format_size(item.size), item.name));
                    }
                }
                if count > 50 {
                    lines.push(tr!("... and {} more", count - 50));
                }
                lines.join("\n")
            }
            Some(Err(err)) => tr!("Cannot read archive: {}", err),
        };
        return (
            ListerSource::Snapshot {
                title_name: entry.name.clone(),
                subtitle: display_path(&entry.path),
            },
            ListerDoc::Folder(summary),
            ListerMode::Text,
        );
    }

    if let Some(arch) = &tab.archive {
        let Some(inner) = inner_path_from_entry(&arch.zip_path, &entry.path) else {
            return (
                ListerSource::Snapshot {
                    title_name: entry.name.clone(),
                    subtitle: display_path(&arch.zip_path),
                },
                ListerDoc::Message(tr!("Cannot resolve archive entry.").to_string()),
                ListerMode::Text,
            );
        };
        let source = ListerSource::ArchiveEntry {
            zip_path: arch.zip_path.clone(),
            inner_path: inner.clone(),
            display_name: entry.name.clone(),
        };
        let (doc, mode) = load_archive_file(ctx, &arch.zip_path, &inner, &entry.name, cfg, slot);
        (source, doc, mode)
    } else {
        let source = ListerSource::File(entry.path.clone());
        let (doc, mode) = load_disk_file(ctx, &entry.path, &entry.name, cfg);
        (source, doc, mode)
    }
}

/// 載入磁碟一般檔案（支援圖片、Markdown、純文字與二進位）。
fn load_disk_file(
    ctx: &egui::Context,
    path: &Path,
    name: &str,
    cfg: ListerRenderConfig,
) -> (ListerDoc, ListerMode) {
    if is_document_extension(name) {
        return build_document_doc(DocView::open_file(path.to_path_buf(), name));
    }
    let image_err = if is_image_extension(name) {
        match read_image_file_bytes_checked(path) {
            Ok((bytes, file_size)) => match build_image_doc(ctx, bytes, file_size) {
                Ok(doc) => return doc,
                // 解碼失敗時直接重用已讀入的位元組，不再重開檔案讀第二次。
                Err((mut bytes, err)) => {
                    let limit = cfg.max_text_bytes.max(MAX_HEX_BYTES);
                    bytes.truncate(limit);
                    bytes.shrink_to_fit();
                    let doc = build_bytes_doc(ctx, bytes, file_size, name, cfg);
                    return with_notice(doc, Some(err));
                }
            },
            Err(ImageReadError::TooLarge(err)) => Some(err),
            Err(ImageReadError::Io(err)) => return (ListerDoc::Message(err), ListerMode::Text),
        }
    } else {
        None
    };
    let doc = match load_file_prefix(path, cfg.max_text_bytes) {
        Ok(loaded) => build_bytes_doc(ctx, loaded.bytes, loaded.file_size, name, cfg),
        Err(err) => (ListerDoc::Message(err), ListerMode::Text),
    };
    with_notice(doc, image_err)
}

/// 載入封存檔內的單一檔案（支援圖片、Markdown、純文字與二進位）。
/// 在背景解碼；短時間內沒有讀完就先傳回 [`ListerDoc::Reading`]。
fn load_archive_file(
    ctx: &egui::Context,
    zip_path: &Path,
    inner_path: &str,
    name: &str,
    cfg: ListerRenderConfig,
    slot: &Arc<std::sync::Mutex<()>>,
) -> (ListerDoc, ListerMode) {
    if is_document_extension(name) {
        return build_document_doc(DocView::open_archive_entry(
            zip_path.to_path_buf(),
            inner_path.to_string(),
            name,
        ));
    }
    let mut limit = cfg.max_text_bytes.max(MAX_HEX_BYTES) as u64;
    if is_image_extension(name) {
        // 多讀 1 位元組以判斷是否超過圖片預覽上限。
        limit = limit.max(MAX_IMAGE_BYTES + 1);
    }
    let (tx, rx) = mpsc::channel();
    let read = ArchiveRead {
        rx,
        name: name.to_string(),
        cancel: Arc::default(),
    };
    let (path, inner) = (zip_path.to_path_buf(), inner_path.to_string());
    let (cancel, slot) = (read.cancel.clone(), slot.clone());
    let spawned = std::thread::Builder::new()
        .name("archive-preview".to_string())
        .spawn(move || {
            let _turn = slot.lock().unwrap_or_else(PoisonError::into_inner);
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send(read_archive_entry_cancellable(
                    &path,
                    &inner,
                    Some(limit),
                    &cancel,
                ));
            }
        });
    if let Err(err) = spawned {
        return build_archive_doc(ctx, Err(err), name, cfg);
    }
    let grace = if is_slow_archive(zip_path) {
        Duration::ZERO
    } else {
        ARCHIVE_READ_GRACE
    };
    let result = match read.rx.recv_timeout(grace) {
        Ok(result) => result,
        Err(RecvTimeoutError::Timeout) => return (ListerDoc::Reading(read), ListerMode::Text),
        Err(RecvTimeoutError::Disconnected) => Err(archive_reader_stopped()),
    };
    build_archive_doc(ctx, result, name, cfg)
}

/// 背景執行緒沒有送回結果就結束（例如解碼器 panic）。
fn archive_reader_stopped() -> std::io::Error {
    std::io::Error::other(tr!("Calculation failed."))
}

/// 從已讀出的封存檔項目建立圖片、Markdown、文字或 Hex 內容。
fn build_archive_doc(
    ctx: &egui::Context,
    result: std::io::Result<ArchiveEntryData>,
    name: &str,
    cfg: ListerRenderConfig,
) -> (ListerDoc, ListerMode) {
    let data = match result {
        Ok(data) => data,
        Err(err) => {
            return (
                ListerDoc::Message(tr!("Cannot read archive entry: {}", err)),
                ListerMode::Text,
            );
        }
    };
    let (mut bytes, size) = (data.bytes, data.size);
    let mut notice = None;
    if is_image_extension(name) {
        if size > MAX_IMAGE_BYTES || bytes.len() as u64 > MAX_IMAGE_BYTES {
            notice = Some(tr!(
                "Image too large for preview ({} bytes)",
                format_size(size)
            ));
        } else {
            match build_image_doc(ctx, bytes, size) {
                Ok(doc) => return doc,
                // 解碼失敗時直接重用已解壓的位元組。
                Err((original, err)) => {
                    bytes = original;
                    notice = Some(err);
                }
            }
        }
        bytes.truncate(cfg.max_text_bytes.max(MAX_HEX_BYTES));
        bytes.shrink_to_fit();
    }
    with_notice(build_bytes_doc(ctx, bytes, size, name, cfg), notice)
}

/// 圖片無法預覽而改以文字／Hex 檢視時，把原因附在文件上供狀態列顯示。
fn with_notice(
    (mut doc, mode): (ListerDoc, ListerMode),
    notice: Option<String>,
) -> (ListerDoc, ListerMode) {
    if let ListerDoc::Loaded(loaded) = &mut doc {
        loaded.notice = notice;
    }
    (doc, mode)
}

/// 從圖片位元組建立圖片 `ListerDoc`（解碼後只留前 64 KiB 供切換 Hex；失敗時歸還原始位元組）。
fn build_image_doc(
    ctx: &egui::Context,
    mut bytes: Vec<u8>,
    file_size: u64,
) -> Result<(ListerDoc, ListerMode), (Vec<u8>, String)> {
    let (texture, width, height) = match load_image_texture(ctx, &bytes, "lister_img") {
        Ok(ok) => ok,
        Err(err) => return Err((bytes, err)),
    };
    bytes.truncate(MAX_HEX_BYTES);
    bytes.shrink_to_fit();
    Ok((
        ListerDoc::Loaded(Box::new(LoadedDoc {
            bytes,
            file_size,
            markup: None,
            is_image: true,
            text: None,
            hex: None,
            markdown: None,
            image: Some(ImageCache {
                texture,
                width,
                height,
            }),
            document: None,
            notice: None,
        })),
        ListerMode::Preview,
    ))
}

/// 建立在背景載入的 PDF／Office `ListerDoc`。
fn build_document_doc(document: DocView) -> (ListerDoc, ListerMode) {
    (
        ListerDoc::Loaded(Box::new(LoadedDoc {
            bytes: Vec::new(),
            file_size: 0,
            markup: None,
            is_image: false,
            text: None,
            hex: None,
            markdown: None,
            image: None,
            document: Some(document),
            notice: None,
        })),
        ListerMode::Preview,
    )
}

/// 從一般檔案位元組建立文字／Hex／Markdown `ListerDoc`。
fn build_bytes_doc(
    ctx: &egui::Context,
    bytes: Vec<u8>,
    file_size: u64,
    name: &str,
    cfg: ListerRenderConfig,
) -> (ListerDoc, ListerMode) {
    if bytes.is_empty() && file_size == 0 {
        return (
            ListerDoc::Empty(tr!("The file is empty.").to_string()),
            ListerMode::Text,
        );
    }
    if is_binary_bytes(&bytes) {
        let hex = build_hex_cache(&bytes, file_size);
        return (
            ListerDoc::Loaded(Box::new(LoadedDoc {
                bytes,
                file_size,
                markup: None,
                is_image: false,
                text: None,
                hex: Some(hex),
                markdown: None,
                image: None,
                document: None,
                notice: None,
            })),
            ListerMode::Hex,
        );
    }
    let markup = Markup::from_name(name);
    let text_cache = build_text_cache(&bytes, file_size, markup.and_then(|m| m.encoding(&bytes)));
    let (markdown, mode) = if let Some(markup) = markup.filter(|_| cfg.render_markdown) {
        let dark_mode = ctx.global_style().visuals.dark_mode;
        let view = markup.view(ctx, &text_cache.text);
        (Some(MarkdownCache { view, dark_mode }), ListerMode::Preview)
    } else {
        (None, ListerMode::Text)
    };
    (
        ListerDoc::Loaded(Box::new(LoadedDoc {
            bytes,
            file_size,
            markup,
            is_image: false,
            text: Some(text_cache),
            hex: None,
            markdown,
            image: None,
            document: None,
            notice: None,
        })),
        mode,
    )
}

fn render_image_body(ui: &mut egui::Ui, img: &ImageCache, max_height: f32, fit_window: bool) {
    if fit_window {
        let avail_w = ui.available_width().max(80.0);
        let avail_h = (max_height - 8.0).max(80.0);
        let scale = (avail_w / img.width as f32)
            .min(avail_h / img.height as f32)
            .clamp(0.01, 1.0);
        let size = Vec2::new(
            (img.width as f32 * scale).max(1.0),
            (img.height as f32 * scale).max(1.0),
        );
        ui.vertical_centered(|ui| {
            ui.add(egui::Image::from_texture(egui::load::SizedTexture::new(
                img.texture.id(),
                size,
            )));
        });
    } else {
        let size = Vec2::new(img.width as f32, img.height as f32);
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .max_height(max_height)
            .show(ui, |ui| {
                ui.add(egui::Image::from_texture(egui::load::SizedTexture::new(
                    img.texture.id(),
                    size,
                )));
            });
    }
}

#[allow(clippy::too_many_arguments)]
fn render_text_body(
    ui: &mut egui::Ui,
    cache: &mut TextCache,
    max_height: f32,
    opts: ViewerRenderOpts,
    word_wrap: bool,
    find_matches: &[usize],
    find_current: Option<usize>,
    scroll_to_line: &mut Option<usize>,
) {
    let font_size = opts.effective_font_size();
    let active_match_line = find_current.and_then(|idx| find_matches.get(idx).copied());
    let dark = skin::is_dark();
    let match_bg = if dark {
        Color32::from_rgb(0x4b, 0x3d, 0x16)
    } else {
        Color32::from_rgb(0xff, 0xf2, 0xb2)
    };
    let current_bg = if dark {
        Color32::from_rgb(0x70, 0x52, 0x12)
    } else {
        Color32::from_rgb(0xff, 0xd1, 0x66)
    };
    let current_stroke = if dark {
        Color32::from_rgb(0xe0, 0xa8, 0x30)
    } else {
        Color32::from_rgb(0xc8, 0x82, 0x10)
    };

    // `show_rows` 接受不含 `item_spacing.y` 的列高（內部會自動加上間距），
    // 計算捲動偏移時須乘上實際列距 `row_pitch`。
    let row_height = ui
        .fonts_mut(|f| f.row_height(&egui::FontId::monospace(font_size)))
        .max(font_size + 1.0);
    let row_pitch = row_height + ui.spacing().item_spacing.y;
    if word_wrap {
        // 先依字元寬度切成視覺列，再只繪製可見列，避免每幀排版整份大檔。
        let wrap_width =
            (ui.available_width() - ui.spacing().scroll.bar_width - 8.0).max(font_size * 4.0);
        let key = (
            wrap_width.round() as u32,
            font_size.to_bits(),
            opts.tab_width,
        );
        if cache.wrap.as_ref().is_none_or(|w| w.key != key) {
            let rows = build_wrap_rows(ui.ctx(), cache, opts, font_size, wrap_width.round());
            cache.wrap = Some(WrapCache { key, rows });
        }
        let Some(wrap) = cache.wrap.as_ref() else {
            return;
        };
        let mut scroll = egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .max_height(max_height);
        if let Some(target_line) = scroll_to_line.take() {
            let row = wrap.rows.partition_point(|(line, _)| *line < target_line);
            scroll = scroll.vertical_scroll_offset(row.saturating_sub(3) as f32 * row_pitch);
        }
        scroll.show_rows(ui, row_height, wrap.rows.len().max(1), |ui, rows| {
            // 連續視覺列屬於同一邏輯行時重用已展開的 Tab 字串，避免超長單行每列重配。
            let mut last_expanded: Option<(usize, std::borrow::Cow<'_, str>)> = None;
            for row_idx in rows {
                let Some((line_idx, range)) = wrap.rows.get(row_idx) else {
                    continue;
                };
                let Some(line_range) = cache.lines.get(*line_idx) else {
                    continue;
                };
                if last_expanded
                    .as_ref()
                    .is_none_or(|(idx, _)| *idx != *line_idx)
                {
                    let expanded = opts.expand_tabs(&cache.text[line_range.clone()]);
                    last_expanded = Some((*line_idx, expanded));
                }
                let Some((_, expanded)) = last_expanded.as_ref() else {
                    continue;
                };
                let is_current = active_match_line == Some(*line_idx);
                let is_match = is_current || find_matches.binary_search(line_idx).is_ok();
                paint_text_line(
                    ui,
                    &expanded[range.clone()],
                    font_size,
                    is_match,
                    is_current,
                    match_bg,
                    current_bg,
                    current_stroke,
                );
            }
        });
    } else {
        let total_rows = cache.lines.len().max(1);
        let mut scroll = egui::ScrollArea::both()
            .auto_shrink([false, false])
            .max_height(max_height);
        if let Some(target_line) = scroll_to_line.take() {
            let offset_y = target_line.saturating_sub(3) as f32 * row_pitch;
            scroll = scroll.vertical_scroll_offset(offset_y);
        }
        scroll.show_rows(ui, row_height, total_rows, |ui, rows| {
            for line_idx in rows {
                let Some(range) = cache.lines.get(line_idx) else {
                    continue;
                };
                let line = &cache.text[range.clone()];
                let expanded = opts.expand_tabs(line);
                let is_current = active_match_line == Some(line_idx);
                let is_match = is_current || find_matches.binary_search(&line_idx).is_ok();
                paint_text_line(
                    ui,
                    expanded.as_ref(),
                    font_size,
                    is_match,
                    is_current,
                    match_bg,
                    current_bg,
                    current_stroke,
                );
            }
        });
    }
}

/// 以等寬字型的字元寬度貪婪切出換行後的視覺列（行內位元組區間以展開 Tab 後的字串為準）。
fn build_wrap_rows(
    ctx: &egui::Context,
    cache: &TextCache,
    opts: ViewerRenderOpts,
    font_size: f32,
    wrap_width: f32,
) -> Vec<(usize, Range<usize>)> {
    let font_id = egui::FontId::monospace(font_size);
    ctx.fonts_mut(|fonts| {
        let mut rows = Vec::with_capacity(cache.lines.len());
        for (line_idx, range) in cache.lines.iter().enumerate() {
            let line = opts.expand_tabs(&cache.text[range.clone()]);
            let mut start = 0;
            let mut width = 0.0;
            for (pos, ch) in line.char_indices() {
                let glyph = fonts.glyph_width(&font_id, ch);
                if pos > start && width + glyph > wrap_width {
                    rows.push((line_idx, start..pos));
                    start = pos;
                    width = 0.0;
                }
                width += glyph;
            }
            rows.push((line_idx, start..line.len()));
        }
        rows
    })
}

#[allow(clippy::too_many_arguments)]
fn paint_text_line(
    ui: &mut egui::Ui,
    text: &str,
    font_size: f32,
    is_match: bool,
    is_current: bool,
    match_bg: Color32,
    current_bg: Color32,
    current_stroke: Color32,
) -> egui::Response {
    let label = egui::Label::new(RichText::new(text).monospace().size(font_size)).extend();
    if is_match {
        let bg = if is_current { current_bg } else { match_bg };
        let stroke = if is_current {
            Stroke::new(1.0, current_stroke)
        } else {
            Stroke::NONE
        };
        egui::Frame::new()
            .fill(bg)
            .stroke(stroke)
            .corner_radius(2)
            .show(ui, |ui| ui.add(label))
            .response
    } else {
        ui.add(label)
    }
}

fn render_hex_body(ui: &mut egui::Ui, cache: &HexCache, max_height: f32, font_size: f32) {
    let row_height = ui
        .fonts_mut(|f| f.row_height(&egui::FontId::monospace(font_size)))
        .max(font_size + 1.0);
    egui::ScrollArea::both()
        .auto_shrink([false, false])
        .max_height(max_height)
        .show_rows(ui, row_height, cache.lines.len(), |ui, rows| {
            for line in &cache.lines[rows] {
                ui.add(egui::Label::new(
                    RichText::new(line).monospace().size(font_size),
                ));
            }
        });
}

fn text_gray() -> Color32 {
    if skin::is_dark() {
        Color32::from_rgb(0x9a, 0xa2, 0xae)
    } else {
        Color32::from_rgb(0x60, 0x60, 0x60)
    }
}

fn error_red() -> Color32 {
    if skin::is_dark() {
        Color32::from_rgb(0xff, 0x70, 0x70)
    } else {
        Color32::from_rgb(0xb0, 0x10, 0x10)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_image_scales_down_to_gpu_texture_limit() {
        // 預設無後端的 egui::Context 之 max_texture_side 為 2048；
        // 建立寬 2200 的圖片驗證會等比縮圖上傳而不觸發 debug_assert panic，並保留原始尺寸。
        let img = image::RgbaImage::from_pixel(2200, 100, image::Rgba([40, 120, 200, 255]));
        let mut png_bytes = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut png_bytes),
            image::ImageFormat::Png,
        )
        .unwrap();

        let ctx = egui::Context::default();
        let (texture, orig_w, orig_h) =
            load_image_texture(&ctx, &png_bytes, "test_oversized").unwrap();
        assert_eq!((orig_w, orig_h), (2200, 100));
        let max_side = ctx.input(|i| i.max_texture_side);
        assert!(texture.resolution()[0] <= max_side);
        assert!(texture.resolution()[1] <= max_side);
    }

    #[test]
    fn undecodable_image_falls_back_to_bytes_view_with_notice() {
        let path = std::env::temp_dir().join(format!(
            "rscommander_lister_fake_{}.png",
            std::process::id()
        ));
        std::fs::write(&path, b"not really a png\n").unwrap();
        let ctx = egui::Context::default();
        let cfg = ListerRenderConfig {
            viewer: ViewerRenderOpts {
                word_wrap: false,
                font_size: 12.0,
                tab_width: 4,
            },
            render_markdown: false,
            max_text_bytes: 1024,
        };
        let (doc, mode) = load_disk_file(&ctx, &path, "fake.png", cfg);
        let _ = std::fs::remove_file(&path);
        assert_eq!(mode, ListerMode::Text);
        match doc {
            ListerDoc::Loaded(loaded) => {
                assert!(!loaded.is_image);
                assert!(loaded.text.is_some());
                assert!(loaded.notice.is_some());
            }
            _ => panic!("expected bytes fallback"),
        }
    }

    #[test]
    fn document_text_can_be_searched() {
        let [(name, bytes), ..] = crate::docview::tests::samples();
        let source = ListerSource::RemoteBuffer {
            display_name: name.to_string(),
            remote_url: String::new(),
            total_size: bytes.len() as u64,
            bytes,
        };
        let ctx = egui::Context::default();
        let cfg = ListerRenderConfig::from_prefs(&AppPrefs::default());
        let mut window = ListerWindow::new(1, source, false, false);
        window.sync_locked_content(&ctx, cfg);
        assert_eq!(window.mode, ListerMode::Preview);
        window.mode = ListerMode::Text;
        window.find_open = true;
        window.find_query = "NESTED".to_string();
        for _ in 0..500 {
            window.sync_locked_content(&ctx, cfg);
            if !window.find_matches.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(window.find_matches, [3]);
        window.mode = ListerMode::Hex;
        window.sync_locked_content(&ctx, cfg);
        let ListerDoc::Loaded(loaded) = &window.doc else {
            panic!("expected a loaded document");
        };
        assert!(loaded.hex.as_ref().unwrap().lines[0].contains("50 4B 03 04"));
    }

    #[test]
    fn wrap_rows_split_long_lines_and_keep_line_index() {
        let text = "abcdefghij\nxy".to_string();
        let cache = TextCache {
            lines: crate::viewer::line_ranges(&text),
            text,
            encoding: "UTF-8",
            truncated: false,
            wrap: None,
        };
        let opts = ViewerRenderOpts {
            word_wrap: true,
            font_size: 12.0,
            tab_width: 4,
        };
        let ctx = egui::Context::default();
        let mut rows = Vec::new();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let glyph = ui
                .ctx()
                .fonts_mut(|f| f.glyph_width(&egui::FontId::monospace(12.0), 'a'));
            rows = build_wrap_rows(ui.ctx(), &cache, opts, 12.0, glyph * 4.5);
        });
        output.textures_delta.clear();
        assert_eq!(rows, vec![(0, 0..4), (0, 4..8), (0, 8..10), (1, 0..2)]);
    }

    #[test]
    fn rejects_directory_as_image_file() {
        let dir = std::env::temp_dir();
        let err = read_image_file_bytes(&dir).unwrap_err();
        assert!(!err.is_empty());
    }

    #[test]
    fn missing_image_returns_message_without_bytes_fallback() {
        let missing = std::env::temp_dir().join(format!(
            "rscommander_lister_missing_{}.png",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&missing);
        let ctx = egui::Context::default();
        let cfg = ListerRenderConfig {
            viewer: ViewerRenderOpts {
                word_wrap: false,
                font_size: 12.0,
                tab_width: 4,
            },
            render_markdown: false,
            max_text_bytes: 1024,
        };
        let (doc, mode) = load_disk_file(&ctx, &missing, "missing.png", cfg);
        assert_eq!(mode, ListerMode::Text);
        assert!(matches!(doc, ListerDoc::Message(_)));
    }

    /// 主視窗隱藏時不會再跑 UI：Lister 要能自己處理按鍵並關閉。
    /// 關閉的做法依賴 egui 移除子視窗的規則（見 `ListerHandle::detach`），升級 egui 時靠此測試把關。
    #[test]
    fn hidden_main_window_does_not_block_closing() {
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(false);
        let source = ListerSource::Snapshot {
            title_name: "x".to_string(),
            subtitle: String::new(),
        };
        let handle = ListerHandle::new(ListerWindow::new(1, source, false, false));
        let id = handle.lock().viewport_id();
        let cfg = ListerRenderConfig::from_prefs(&AppPrefs::default());
        let input = |viewport_id, events| egui::RawInput {
            viewport_id,
            viewports: [ViewportId::ROOT, id]
                .into_iter()
                .map(|id| (id, egui::ViewportInfo::default()))
                .collect(),
            events,
            ..Default::default()
        };
        // 主視窗只在一開始登記 Lister，之後都沒有再跑。
        let output = ctx.run_ui(input(ViewportId::ROOT, Vec::new()), |ui| {
            let builder = handle.lock().viewport_builder();
            handle.register(ui.ctx(), id, builder, cfg);
        });
        assert!(output.viewport_output.contains_key(&id));
        output.drop_without_applying_deltas();

        let escape = egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let mut open = Vec::new();
        for events in [Vec::new(), vec![escape], Vec::new()] {
            // 主視窗可能在 Lister 的最後一輪之前先跑一次；此時不可接手。
            if handle.lock().is_closed() {
                let output = ctx.run_ui(input(ViewportId::ROOT, Vec::new()), |ui| {
                    assert!(!handle.release(ui.ctx()), "released too early");
                });
                let builder = &output.viewport_output[&id].builder;
                assert_ne!(builder.visible, Some(false));
                output.drop_without_applying_deltas();
            }
            let output = ctx.run_ui(input(id, events), |ui| {
                handle.draw(ui, ViewportClass::Deferred, cfg);
            });
            open.push(output.viewport_output.contains_key(&id));
            output.drop_without_applying_deltas();
        }
        assert!(handle.lock().is_closed());
        assert!(open[0], "closed too early");
        assert!(!open[2], "the window is still open");

        // 主視窗恢復後不可再出現殘留的空白視窗：清理的那一輪只能是隱藏的，之後完全移除。
        let mut left = Vec::new();
        for pass in 0..2 {
            let output = ctx.run_ui(input(ViewportId::ROOT, Vec::new()), |ui| {
                if pass == 0 {
                    assert!(handle.release(ui.ctx()));
                }
            });
            left.push(
                output
                    .viewport_output
                    .get(&id)
                    .map(|viewport| viewport.builder.visible),
            );
            output.drop_without_applying_deltas();
        }
        assert_eq!(left, [Some(Some(false)), None]);
    }

    #[test]
    fn title_shows_the_real_archive_format() {
        let source = ListerSource::ArchiveEntry {
            zip_path: PathBuf::from("/tmp/bundle.rar"),
            inner_path: "a.txt".to_string(),
            display_name: "a.txt".to_string(),
        };
        assert!(format_lister_title(&source, false).ends_with("a.txt [rar]"));
        assert!(format_lister_title(&source, true).ends_with("a.txt [rar]"));
    }

    fn bytes_window(name: &str, bytes: Vec<u8>) -> (egui::Context, ListerWindow) {
        let source = ListerSource::RemoteBuffer {
            display_name: name.to_string(),
            remote_url: String::new(),
            total_size: bytes.len() as u64,
            bytes,
        };
        let ctx = egui::Context::default();
        let mut window = ListerWindow::new(1, source, false, false);
        window.sync_locked_content(&ctx, ListerRenderConfig::from_prefs(&AppPrefs::default()));
        (ctx, window)
    }

    #[test]
    fn svg_tiff_and_ico_are_previewed() {
        let img = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            32,
            16,
            image::Rgba([10, 200, 30, 255]),
        ));
        let encode = |format| {
            let mut out = std::io::Cursor::new(Vec::new());
            img.write_to(&mut out, format).unwrap();
            out.into_inner()
        };
        let svg = "\u{feff}<?xml version=\"1.0\"?>\n<!-- c -->\n<svg xmlns=\"http://www.w3.org/2000/svg\" \
            width=\"32\" height=\"16\"><rect width=\"32\" height=\"16\" fill=\"#0ac81e\"/></svg>";
        for (name, bytes) in [
            ("a.svg", svg.as_bytes().to_vec()),
            ("a.TIFF", encode(image::ImageFormat::Tiff)),
            ("a.ico", encode(image::ImageFormat::Ico)),
        ] {
            let decoded = decode_preview_image(&bytes).unwrap().to_rgba8();
            assert_eq!(decoded.dimensions(), (32, 16), "{name}");
            assert_eq!(decoded.get_pixel(5, 5).0, [10, 200, 30, 255], "{name}");
            let (_, window) = bytes_window(name, bytes);
            assert_eq!(window.mode, ListerMode::Preview, "{name}");
        }
        // 宣告巨大尺寸時縮到上限內。
        let huge = br#"<svg xmlns="http://www.w3.org/2000/svg" width="900000" height="450000"/>"#;
        let decoded = decode_preview_image(huge).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (4096, 2048));
        assert!(decode_preview_image(b"<svg broken").is_err());
    }

    /// SVG 不可藉由連結讀取其他檔案；內嵌的圖片照常顯示。
    #[test]
    fn svg_ignores_links_to_other_files() {
        use std::io::Write;
        let path = std::env::temp_dir().join(format!("rscmd_svg_{}.png", std::process::id()));
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(8, 8, image::Rgba([255, 0, 0, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let png = png.into_inner();
        std::fs::File::create(&path)
            .unwrap()
            .write_all(&png)
            .unwrap();
        let hex: String = png.iter().map(|b| format!("%{b:02X}")).collect();
        let alpha = |href: &str| {
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><image href="{href}" width="8" height="8"/></svg>"#
            );
            decode_preview_image(svg.as_bytes()).unwrap().to_rgba8()[(4, 4)].0[3]
        };
        let linked = alpha(&path.to_string_lossy());
        let _ = std::fs::remove_file(&path);
        assert_eq!(linked, 0, "外部檔案不可載入");
        assert_eq!(alpha(&format!("data:image/png,{hex}")), 255);
    }

    #[test]
    fn text_encoding_can_be_chosen_and_survives_reload() {
        let (big5, _, _) = encoding_rs::BIG5.encode("第一行\n繁體中文\n");
        let (ctx, mut window) = bytes_window("a.txt", big5.into_owned());
        let text = |window: &ListerWindow| {
            let ListerDoc::Loaded(loaded) = &window.doc else {
                panic!("expected a loaded document");
            };
            let text = loaded.text.as_ref().unwrap();
            (text.text.clone(), text.encoding)
        };
        assert!(!text(&window).0.contains("繁體"));
        window.find_open = true;
        window.find_query = "繁體".to_string();
        window.set_encoding(&ctx, Some(encoding_rs::BIG5));
        assert_eq!(text(&window), ("第一行\n繁體中文\n".to_string(), "Big5"));
        assert_eq!(window.find_matches, [1]);

        window.needs_load = true;
        window.sync_locked_content(&ctx, ListerRenderConfig::from_prefs(&AppPrefs::default()));
        assert_eq!(text(&window).1, "Big5");
        window.set_encoding(&ctx, None);
        assert!(!text(&window).0.contains("繁體"));

        // 沒有 BOM 的 UTF-16 會被當成二進位檔，仍可手動改以文字檢視。
        let utf16 = "abc".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let (ctx, mut window) = bytes_window("b.txt", utf16);
        assert_eq!(window.mode, ListerMode::Hex);
        window.mode = ListerMode::Text;
        window.set_encoding(&ctx, Some(encoding_rs::UTF_16LE));
        assert_eq!(text(&window).0, "abc");
    }
}
