//! 3D 擬物化（skeuomorphic，iOS 5 時代風格）圖示。
//!
//! 所有圖示都由這裡的小型 CPU 光柵器即時畫出：以有號距離場（SDF）描述形狀，
//! 搭配漸層、柔和陰影、上半部光澤與描邊。不使用任何外部圖檔，也不複製既有
//! 產品的圖示；繪製座標一律使用 64 x 64 的設計單位。

use crate::core::config::{AppIconStyle, IconTheme};
use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use std::collections::HashMap;

/// 可繪製的圖示種類。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    Parent,
    Folder,
    File,
    Text,
    Code,
    Image,
    Audio,
    Video,
    Archive,
    Pdf,
    Document,
    Spreadsheet,
    Executable,
    Drive,
    LinkBadge,
    // 工具列 / 功能鍵列
    Back,
    Forward,
    Help,
    Settings,
    Filter,
    SelectMask,
    QuickView,
    Find,
    Compare,
    Sync,
    CompareLists,
    HideSame,
    Refresh,
    View,
    Edit,
    Copy,
    Move,
    NewFolder,
    Delete,
    SelectAll,
    SelectNone,
    Invert,
    Rename,
    Cut,
    CopyClip,
    Paste,
    Run,
    History,
    Checksum,
    Split,
    Combine,
    Bookmark,
    Queue,
    Remote,
    Terminal,
}

impl Icon {
    pub const ALL: [Icon; 50] = [
        Icon::Parent,
        Icon::Folder,
        Icon::File,
        Icon::Text,
        Icon::Code,
        Icon::Image,
        Icon::Audio,
        Icon::Video,
        Icon::Archive,
        Icon::Pdf,
        Icon::Document,
        Icon::Spreadsheet,
        Icon::Executable,
        Icon::Drive,
        Icon::LinkBadge,
        Icon::Back,
        Icon::Forward,
        Icon::Help,
        Icon::Settings,
        Icon::Filter,
        Icon::SelectMask,
        Icon::QuickView,
        Icon::Find,
        Icon::Compare,
        Icon::Sync,
        Icon::CompareLists,
        Icon::HideSame,
        Icon::Refresh,
        Icon::View,
        Icon::Edit,
        Icon::Copy,
        Icon::Move,
        Icon::NewFolder,
        Icon::Delete,
        Icon::SelectAll,
        Icon::SelectNone,
        Icon::Invert,
        Icon::Rename,
        Icon::Cut,
        Icon::CopyClip,
        Icon::Paste,
        Icon::Run,
        Icon::History,
        Icon::Checksum,
        Icon::Split,
        Icon::Combine,
        Icon::Bookmark,
        Icon::Queue,
        Icon::Remote,
        Icon::Terminal,
    ];
}

/// 依副檔名（不含點、不分大小寫）挑選檔案圖示。
pub fn icon_for_extension(ext: &str) -> Icon {
    match ext.to_ascii_lowercase().as_str() {
        "txt" | "md" | "log" | "ini" | "cfg" | "conf" | "csv" | "nfo" | "rtf" | "sha256"
        | "md5" | "crc" => Icon::Text,
        "rs" | "c" | "h" | "cpp" | "hpp" | "cc" | "cs" | "java" | "kt" | "py" | "js" | "ts"
        | "tsx" | "jsx" | "go" | "rb" | "php" | "swift" | "m" | "sh" | "zsh" | "bat" | "ps1"
        | "html" | "htm" | "css" | "json" | "toml" | "yaml" | "yml" | "xml" | "sql" | "lua" => {
            Icon::Code
        }
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tif" | "tiff" | "ico" | "svg"
        | "heic" | "psd" => Icon::Image,
        "mp3" | "wav" | "flac" | "aac" | "m4a" | "ogg" | "wma" | "aiff" | "aif" | "opus" => {
            Icon::Audio
        }
        "mp4" | "mov" | "mkv" | "avi" | "wmv" | "webm" | "m4v" | "flv" | "mpg" | "mpeg" => {
            Icon::Video
        }
        "zip" | "7z" | "rar" | "gz" | "tgz" | "bz2" | "xz" | "zst" | "tzst" | "tar" | "cab"
        | "dmg" | "iso" | "jar" => Icon::Archive,
        "pdf" => Icon::Pdf,
        "doc" | "docx" | "odt" | "pages" => Icon::Document,
        "xls" | "xlsx" | "ods" | "numbers" => Icon::Spreadsheet,
        "exe" | "com" | "msi" | "app" | "dll" | "so" | "dylib" | "bin" | "apk" | "pkg" => {
            Icon::Executable
        }
        _ => Icon::File,
    }
}

/// 依圖示主題與圖示種類回傳內嵌的高解析去背 PNG 位元組（若無則回退程式化 SDF 繪製）。
fn embedded_toolbar_png(theme: IconTheme, icon: Icon) -> Option<&'static [u8]> {
    match theme {
        IconTheme::Classic => None,
        IconTheme::CraftedSkeuo => Some(match icon {
            Icon::Help => include_bytes!("../assets/icons/crafted_skeuo/help.png"),
            Icon::Settings => include_bytes!("../assets/icons/crafted_skeuo/settings.png"),
            Icon::Filter => include_bytes!("../assets/icons/crafted_skeuo/filter.png"),
            Icon::SelectMask => include_bytes!("../assets/icons/crafted_skeuo/select_mask.png"),
            Icon::Drive => include_bytes!("../assets/icons/crafted_skeuo/drive.png"),
            Icon::QuickView => include_bytes!("../assets/icons/crafted_skeuo/quick_view.png"),
            Icon::Find => include_bytes!("../assets/icons/crafted_skeuo/find.png"),
            Icon::Compare => include_bytes!("../assets/icons/crafted_skeuo/compare.png"),
            Icon::Sync => include_bytes!("../assets/icons/crafted_skeuo/sync.png"),
            Icon::CompareLists => {
                include_bytes!("../assets/icons/crafted_skeuo/compare_lists.png")
            }
            Icon::HideSame => include_bytes!("../assets/icons/crafted_skeuo/hide_same.png"),
            Icon::Folder => include_bytes!("../assets/icons/crafted_skeuo/folder.png"),
            _ => return None,
        }),
        IconTheme::MacOs3D => Some(match icon {
            Icon::Help => include_bytes!("../assets/icons/macos_3d/help.png"),
            Icon::Settings => include_bytes!("../assets/icons/macos_3d/settings.png"),
            Icon::Filter => include_bytes!("../assets/icons/macos_3d/filter.png"),
            Icon::SelectMask => include_bytes!("../assets/icons/macos_3d/select_mask.png"),
            Icon::Drive => include_bytes!("../assets/icons/macos_3d/drive.png"),
            Icon::QuickView => include_bytes!("../assets/icons/macos_3d/quick_view.png"),
            Icon::Find => include_bytes!("../assets/icons/macos_3d/find.png"),
            Icon::Compare => include_bytes!("../assets/icons/macos_3d/compare.png"),
            Icon::Sync => include_bytes!("../assets/icons/macos_3d/sync.png"),
            Icon::CompareLists => include_bytes!("../assets/icons/macos_3d/compare_lists.png"),
            Icon::HideSame => include_bytes!("../assets/icons/macos_3d/hide_same.png"),
            Icon::Folder => include_bytes!("../assets/icons/macos_3d/folder.png"),
            _ => return None,
        }),
        IconTheme::ModernDuotone => Some(match icon {
            Icon::Help => include_bytes!("../assets/icons/modern_duotone/help.png"),
            Icon::Settings => include_bytes!("../assets/icons/modern_duotone/settings.png"),
            Icon::Filter => include_bytes!("../assets/icons/modern_duotone/filter.png"),
            Icon::SelectMask => include_bytes!("../assets/icons/modern_duotone/select_mask.png"),
            Icon::Drive => include_bytes!("../assets/icons/modern_duotone/drive.png"),
            Icon::QuickView => include_bytes!("../assets/icons/modern_duotone/quick_view.png"),
            Icon::Find => include_bytes!("../assets/icons/modern_duotone/find.png"),
            Icon::Compare => include_bytes!("../assets/icons/modern_duotone/compare.png"),
            Icon::Sync => include_bytes!("../assets/icons/modern_duotone/sync.png"),
            Icon::CompareLists => {
                include_bytes!("../assets/icons/modern_duotone/compare_lists.png")
            }
            Icon::HideSame => include_bytes!("../assets/icons/modern_duotone/hide_same.png"),
            Icon::Folder => include_bytes!("../assets/icons/modern_duotone/folder.png"),
            _ => return None,
        }),
    }
}

/// 依應用程式圖示樣式回傳內嵌的 512×512 去背 PNG 位元組。
fn embedded_app_icon_png(style: AppIconStyle) -> &'static [u8] {
    match style {
        AppIconStyle::SplitSlate => include_bytes!("../assets/icons/app/split_slate.png"),
        AppIconStyle::FolioRust => include_bytes!("../assets/icons/app/folio_rust.png"),
        AppIconStyle::GlassRust => include_bytes!("../assets/icons/app/glass_rust.png"),
        AppIconStyle::RibbonRust => include_bytes!("../assets/icons/app/ribbon_rust.png"),
        AppIconStyle::TabsRust => include_bytes!("../assets/icons/app/tabs_rust.png"),
        AppIconStyle::StarRust => include_bytes!("../assets/icons/app/star_rust.png"),
        AppIconStyle::SplitBlue => include_bytes!("../assets/icons/app/split_blue.png"),
        AppIconStyle::FolioBlue => include_bytes!("../assets/icons/app/folio_blue.png"),
        AppIconStyle::GlassBlue => include_bytes!("../assets/icons/app/glass_blue.png"),
        AppIconStyle::RibbonBlue => include_bytes!("../assets/icons/app/ribbon_blue.png"),
        AppIconStyle::TabsBlue => include_bytes!("../assets/icons/app/tabs_blue.png"),
        AppIconStyle::StarBlue => include_bytes!("../assets/icons/app/star_blue.png"),
        AppIconStyle::RustCopper => include_bytes!("../assets/icons/app/rust_copper.png"),
        AppIconStyle::DualPane => include_bytes!("../assets/icons/app/dual_pane.png"),
        AppIconStyle::ClassicCompass => include_bytes!("../assets/icons/app/classic_compass.png"),
        AppIconStyle::LiquidGlass => include_bytes!("../assets/icons/app/liquid_glass.png"),
    }
}

/// 將內嵌 PNG 解碼為 `egui::ColorImage`。
fn decode_png_color_image(bytes: &[u8]) -> ColorImage {
    let img = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .expect("embedded icon PNG must be valid")
        .to_rgba8();
    let (w, h) = img.dimensions();
    ColorImage::from_rgba_unmultiplied([w as usize, h as usize], img.as_raw())
}

/// 支援高解析主題切換的 12 個工具列與資料夾圖示清單。
const THEMED_ICONS: [Icon; 12] = [
    Icon::Help,
    Icon::Settings,
    Icon::Filter,
    Icon::SelectMask,
    Icon::Drive,
    Icon::QuickView,
    Icon::Find,
    Icon::Compare,
    Icon::Sync,
    Icon::CompareLists,
    Icon::HideSame,
    Icon::Folder,
];

/// 已上傳到 egui 的圖示貼圖（含目前圖示主題與 4 款 App Icon 預覽貼圖）。
pub struct IconSet {
    theme: IconTheme,
    textures: HashMap<Icon, TextureHandle>,
    /// App Icon 預覽只在設定畫面用到：第一次需要時才解碼縮放（Lanczos3 很耗時）。
    app_icons: std::cell::RefCell<HashMap<AppIconStyle, TextureHandle>>,
    ctx: egui::Context,
}

/// 檔案列表圖示的光柵化尺寸（像素）；顯示時再由 GPU 以 mipmap 縮小。
const ICON_PIXELS: usize = 64;

fn icon_texture_options() -> TextureOptions {
    TextureOptions {
        magnification: egui::TextureFilter::Linear,
        minification: egui::TextureFilter::Linear,
        wrap_mode: egui::TextureWrapMode::ClampToEdge,
        mipmap_mode: Some(egui::TextureFilter::Linear),
    }
}

fn build_icon_image(theme: IconTheme, icon: Icon) -> ColorImage {
    if let Some(bytes) = embedded_toolbar_png(theme, icon) {
        decode_png_color_image(bytes)
    } else {
        render_icon(icon, ICON_PIXELS).to_color_image()
    }
}

impl IconSet {
    pub fn new(ctx: &egui::Context) -> IconSet {
        Self::new_with_theme(ctx, IconTheme::default())
    }

    /// 依指定的工具列圖示主題建立貼圖快取。
    pub fn new_with_theme(ctx: &egui::Context, theme: IconTheme) -> IconSet {
        let options = icon_texture_options();
        let textures = Icon::ALL
            .iter()
            .map(|&icon| {
                let image = build_icon_image(theme, icon);
                let handle = ctx.load_texture(format!("rsc_icon_{icon:?}"), image, options);
                (icon, handle)
            })
            .collect();
        IconSet {
            theme,
            textures,
            app_icons: Default::default(),
            ctx: ctx.clone(),
        }
    }

    /// 切換圖示主題；僅在主題變更時更新有對應高解析素材的貼圖。
    pub fn set_theme(&mut self, ctx: &egui::Context, theme: IconTheme) {
        if self.theme == theme {
            return;
        }
        self.theme = theme;
        let options = icon_texture_options();
        for icon in THEMED_ICONS {
            let image = build_icon_image(theme, icon);
            let handle = ctx.load_texture(format!("rsc_icon_{icon:?}"), image, options);
            self.textures.insert(icon, handle);
        }
    }

    pub fn texture(&self, icon: Icon) -> &TextureHandle {
        &self.textures[&icon]
    }

    /// 在 `rect` 內畫出圖示；`dimmed` 用於隱藏檔，`link` 在左下角加上捷徑標記。
    pub fn paint(
        &self,
        painter: &egui::Painter,
        rect: egui::Rect,
        icon: Icon,
        dimmed: bool,
        link: bool,
    ) {
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        let tint = if dimmed {
            egui::Color32::from_white_alpha(130)
        } else {
            egui::Color32::WHITE
        };
        painter.image(self.texture(icon).id(), rect, uv, tint);
        if link {
            painter.image(self.texture(Icon::LinkBadge).id(), rect, uv, tint);
        }
    }

    /// 給 `egui::Image` / `Button::image` 使用的圖片來源。
    pub fn image(&self, icon: Icon, size: f32) -> egui::Image<'static> {
        egui::Image::new(egui::load::SizedTexture::new(
            self.texture(icon).id(),
            egui::vec2(size, size),
        ))
    }

    /// 給設定畫面預覽 4 款 App Icon 使用的圖片來源。
    pub fn app_icon_image(&self, style: AppIconStyle, size: f32) -> egui::Image<'static> {
        let id = self
            .app_icons
            .borrow_mut()
            .entry(style)
            .or_insert_with(|| {
                let rgba = app_icon_rgba_for(style, 128);
                let image = ColorImage::from_rgba_unmultiplied([128, 128], &rgba);
                self.ctx.load_texture(
                    format!("rsc_app_icon_{style:?}"),
                    image,
                    icon_texture_options(),
                )
            })
            .id();
        egui::Image::new(egui::load::SizedTexture::new(id, egui::vec2(size, size)))
    }
}

/// 依指定的應用程式圖示樣式產生未預乘 alpha 的 RGBA 位元組。
pub fn app_icon_rgba_for(style: AppIconStyle, size: usize) -> Vec<u8> {
    let img =
        image::load_from_memory_with_format(embedded_app_icon_png(style), image::ImageFormat::Png)
            .expect("embedded app icon PNG must be valid");
    let resized = if img.width() as usize == size && img.height() as usize == size {
        img.to_rgba8()
    } else {
        img.resize_exact(
            size as u32,
            size as u32,
            image::imageops::FilterType::Lanczos3,
        )
        .to_rgba8()
    };
    resized.into_raw()
}

/// 建立供 egui 視窗與 Dock 使用的 `IconData`。
pub fn app_icon_data(style: AppIconStyle, size: usize) -> egui::IconData {
    egui::IconData {
        rgba: app_icon_rgba_for(style, size),
        width: size as u32,
        height: size as u32,
    }
}

/// 預設應用程式圖示（未預乘 alpha 的 RGBA），供視窗 / Dock 圖示與 `.icns` 打包使用。
pub fn app_icon_rgba(size: usize) -> Vec<u8> {
    app_icon_rgba_for(AppIconStyle::default(), size)
}

// ---------------------------------------------------------------------------
// 光柵器
// ---------------------------------------------------------------------------

type Rgba = [f32; 4];

/// 以預乘 alpha 儲存的浮點畫布；座標使用設計單位（預設 64）。
pub struct Canvas {
    size: usize,
    scale: f32,
    px: Vec<Rgba>,
    /// 目前的座標轉換：設計座標 = (畫布座標 - 平移) / 縮放；用來重用既有圖示
    /// （例如縮小的頁面、角落的徽章）。
    offset: (f32, f32),
    zoom: f32,
}

impl Canvas {
    pub fn new(size: usize, units: f32) -> Canvas {
        let size = size.max(1);
        Canvas {
            size,
            scale: size as f32 / units,
            px: vec![[0.0; 4]; size * size],
            offset: (0.0, 0.0),
            zoom: 1.0,
        }
    }

    /// 在平移 `(ox, oy)`、縮放 `zoom` 的座標系中執行 `draw`。
    fn transformed(&mut self, ox: f32, oy: f32, zoom: f32, draw: impl FnOnce(&mut Canvas)) {
        let saved = (self.offset, self.zoom);
        self.offset = (
            self.offset.0 + ox * self.zoom,
            self.offset.1 + oy * self.zoom,
        );
        self.zoom *= zoom;
        draw(self);
        (self.offset, self.zoom) = saved;
    }

    /// 以 1 像素的抗鋸齒寬度填滿 `sdf <= 0` 的區域。
    fn fill(&mut self, sdf: impl Fn(f32, f32) -> f32, paint: impl Fn(f32, f32) -> Rgba) {
        self.fill_soft(sdf, paint, 0.0);
    }

    /// 填滿區域；`blur`（設計單位）大於 0 時邊緣柔化，用於陰影與光暈。
    fn fill_soft(
        &mut self,
        sdf: impl Fn(f32, f32) -> f32,
        paint: impl Fn(f32, f32) -> Rgba,
        blur: f32,
    ) {
        let width = (1.0 / self.scale).max(blur * self.zoom);
        let (ox, oy) = self.offset;
        let zoom = self.zoom;
        for py in 0..self.size {
            let y = ((py as f32 + 0.5) / self.scale - oy) / zoom;
            for px in 0..self.size {
                let x = ((px as f32 + 0.5) / self.scale - ox) / zoom;
                let d = sdf(x, y) * zoom;
                let t = (0.5 - d / width).clamp(0.0, 1.0);
                if t <= 0.0 {
                    continue;
                }
                let coverage = if blur > 0.0 {
                    t * t * (3.0 - 2.0 * t)
                } else {
                    t
                };
                let c = paint(x, y);
                let a = (c[3] * coverage).clamp(0.0, 1.0);
                if a <= 0.0 {
                    continue;
                }
                let dst = &mut self.px[py * self.size + px];
                dst[0] = c[0] * a + dst[0] * (1.0 - a);
                dst[1] = c[1] * a + dst[1] * (1.0 - a);
                dst[2] = c[2] * a + dst[2] * (1.0 - a);
                dst[3] = a + dst[3] * (1.0 - a);
            }
        }
    }

    /// 沿形狀邊緣描線。
    fn stroke(&mut self, sdf: impl Fn(f32, f32) -> f32, width: f32, color: Rgba) {
        self.fill(|x, y| sdf(x, y).abs() - width * 0.5, |_, _| color);
    }

    pub fn to_color_image(&self) -> ColorImage {
        let bytes: Vec<u8> = self
            .px
            .iter()
            .flat_map(|p| p.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8))
            .collect();
        ColorImage::from_rgba_premultiplied([self.size, self.size], &bytes)
    }

    pub fn to_straight_rgba(&self) -> Vec<u8> {
        self.px
            .iter()
            .flat_map(|p| {
                let a = p[3];
                let un = |v: f32| {
                    if a > 0.0 {
                        (v / a).clamp(0.0, 1.0)
                    } else {
                        0.0
                    }
                };
                [un(p[0]), un(p[1]), un(p[2]), a.clamp(0.0, 1.0)].map(|v| (v * 255.0).round() as u8)
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------
// SDF 與色彩工具
// ---------------------------------------------------------------------------

fn rbox(x: f32, y: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> f32 {
    let (cx, cy) = ((x0 + x1) * 0.5, (y0 + y1) * 0.5);
    let (hw, hh) = ((x1 - x0) * 0.5 - r, (y1 - y0) * 0.5 - r);
    let qx = (x - cx).abs() - hw;
    let qy = (y - cy).abs() - hh;
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - r
}

fn circle(x: f32, y: f32, cx: f32, cy: f32, r: f32) -> f32 {
    ((x - cx).powi(2) + (y - cy).powi(2)).sqrt() - r
}

fn ellipse(x: f32, y: f32, cx: f32, cy: f32, rx: f32, ry: f32) -> f32 {
    let k = (((x - cx) / rx).powi(2) + ((y - cy) / ry).powi(2)).sqrt();
    (k - 1.0) * rx.min(ry)
}

/// 線段（膠囊）：半徑 `r`。
fn segment(x: f32, y: f32, a: (f32, f32), b: (f32, f32), r: f32) -> f32 {
    let (px, py) = (x - a.0, y - a.1);
    let (bx, by) = (b.0 - a.0, b.1 - a.1);
    // 零長度線段時分母為 0：退化成圓點，避免 NaN。
    let h = ((px * bx + py * by) / (bx * bx + by * by).max(f32::EPSILON)).clamp(0.0, 1.0);
    ((px - bx * h).powi(2) + (py - by * h).powi(2)).sqrt() - r
}

/// 任意簡單多邊形的有號距離（Inigo Quilez 演算法）。
fn polygon(x: f32, y: f32, pts: &[(f32, f32)]) -> f32 {
    let n = pts.len();
    if n == 0 {
        return f32::INFINITY;
    }
    let mut d = (x - pts[0].0).powi(2) + (y - pts[0].1).powi(2);
    let mut s = 1.0f32;
    let mut j = n - 1;
    for i in 0..n {
        let (vi, vj) = (pts[i], pts[j]);
        let (ex, ey) = (vj.0 - vi.0, vj.1 - vi.1);
        let (wx, wy) = (x - vi.0, y - vi.1);
        let h = ((wx * ex + wy * ey) / (ex * ex + ey * ey).max(f32::EPSILON)).clamp(0.0, 1.0);
        let (bx, by) = (wx - ex * h, wy - ey * h);
        d = d.min(bx * bx + by * by);
        let c1 = y >= vi.1;
        let c2 = y < vj.1;
        let c3 = ex * wy > ey * wx;
        if (c1 && c2 && c3) || (!c1 && !c2 && !c3) {
            s = -s;
        }
        j = i;
    }
    s * d.sqrt()
}

fn hex(rgb: u32) -> Rgba {
    [
        ((rgb >> 16) & 0xff) as f32 / 255.0,
        ((rgb >> 8) & 0xff) as f32 / 255.0,
        (rgb & 0xff) as f32 / 255.0,
        1.0,
    ]
}

fn alpha(mut c: Rgba, a: f32) -> Rgba {
    c[3] = a;
    c
}

fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
        a[3] + (b[3] - a[3]) * t,
    ]
}

/// 垂直線性漸層。
fn vgrad(y: f32, y0: f32, y1: f32, c0: Rgba, c1: Rgba) -> Rgba {
    mix(c0, c1, (y - y0) / (y1 - y0))
}

const WHITE: Rgba = [1.0, 1.0, 1.0, 1.0];
const BLACK: Rgba = [0.0, 0.0, 0.0, 1.0];

/// 光澤：形狀上半部（`split` 以上）覆蓋由亮到淡的白色漸層。
fn gloss(c: &mut Canvas, shape: impl Fn(f32, f32) -> f32, top: f32, split: f32, strength: f32) {
    c.fill(
        |x, y| shape(x, y).max(y - split),
        |_, y| {
            vgrad(
                y,
                top,
                split,
                alpha(WHITE, strength),
                alpha(WHITE, strength * 0.15),
            )
        },
    );
}

// ---------------------------------------------------------------------------
// 個別圖示
// ---------------------------------------------------------------------------

pub fn render_icon(icon: Icon, size: usize) -> Canvas {
    let mut c = Canvas::new(size, 64.0);
    match icon {
        Icon::Parent => draw_parent(&mut c),
        Icon::Folder => draw_folder(&mut c),
        Icon::Drive => draw_drive(&mut c),
        Icon::LinkBadge => draw_link_badge(&mut c),
        Icon::Back
        | Icon::Forward
        | Icon::Help
        | Icon::Settings
        | Icon::Filter
        | Icon::SelectMask
        | Icon::QuickView
        | Icon::Find
        | Icon::Compare
        | Icon::Sync
        | Icon::CompareLists
        | Icon::HideSame
        | Icon::Refresh
        | Icon::View
        | Icon::Edit
        | Icon::Copy
        | Icon::Move
        | Icon::NewFolder
        | Icon::Delete
        | Icon::SelectAll
        | Icon::SelectNone
        | Icon::Invert
        | Icon::Rename
        | Icon::Cut
        | Icon::CopyClip
        | Icon::Paste
        | Icon::Run
        | Icon::History
        | Icon::Checksum
        | Icon::Split
        | Icon::Combine
        | Icon::Bookmark
        | Icon::Queue
        | Icon::Remote
        | Icon::Terminal => draw_tool_icon(&mut c, icon),
        _ => {
            draw_page(&mut c);
            draw_page_decoration(&mut c, icon);
        }
    }
    c
}

fn draw_folder(c: &mut Canvas) {
    let back = |x: f32, y: f32| {
        rbox(x, y, 6.0, 13.0, 58.0, 54.0, 4.0).min(rbox(x, y, 6.0, 9.0, 27.0, 19.0, 3.0))
    };
    // 落地陰影
    c.fill_soft(
        |x, y| rbox(x, y, 7.0, 20.0, 57.0, 60.0, 6.0),
        |_, _| alpha(BLACK, 0.35),
        3.0,
    );
    c.fill(back, |_, y| {
        vgrad(y, 9.0, 54.0, hex(0xE3A93F), hex(0xB27416))
    });
    c.stroke(back, 1.0, alpha(hex(0x6B4106), 0.55));
    // 夾在裡面的紙張
    let paper = |x: f32, y: f32| rbox(x, y, 11.0, 16.0, 53.0, 42.0, 1.5);
    c.fill(paper, |_, y| vgrad(y, 16.0, 42.0, WHITE, hex(0xE2E2E2)));
    c.stroke(paper, 0.6, alpha(BLACK, 0.18));
    // 前片：略帶透視的梯形
    let front_pts = [(6.0, 26.0), (58.0, 26.0), (55.5, 54.0), (8.5, 54.0)];
    let front = |x: f32, y: f32| polygon(x, y, &front_pts) - 2.0;
    c.fill(front, |_, y| {
        vgrad(y, 24.0, 56.0, hex(0xFFDE85), hex(0xE59E25))
    });
    gloss(c, front, 24.0, 39.0, 0.45);
    c.fill(
        |x, y| segment(x, y, (8.0, 25.2), (56.0, 25.2), 0.6),
        |_, _| alpha(WHITE, 0.9),
    );
    c.stroke(front, 1.0, alpha(hex(0x7A4A08), 0.65));
}

fn draw_parent(c: &mut Canvas) {
    let ball = |x: f32, y: f32| circle(x, y, 32.0, 32.0, 26.0);
    c.fill_soft(
        |x, y| circle(x, y, 32.0, 35.0, 26.0),
        |_, _| alpha(BLACK, 0.4),
        3.0,
    );
    c.fill(ball, |_, y| {
        vgrad(y, 6.0, 58.0, hex(0x86CBFF), hex(0x145DC2))
    });
    c.fill(
        |x, y| ellipse(x, y, 32.0, 21.0, 21.0, 14.0),
        |_, y| vgrad(y, 7.0, 34.0, alpha(WHITE, 0.6), alpha(WHITE, 0.05)),
    );
    let arrow = [
        (32.0, 13.0),
        (47.0, 30.0),
        (37.5, 30.0),
        (37.5, 49.0),
        (26.5, 49.0),
        (26.5, 30.0),
        (17.0, 30.0),
    ];
    c.fill_soft(
        |x, y| polygon(x, y + 1.5, &arrow) - 0.5,
        |_, _| alpha(hex(0x0A3C80), 0.6),
        1.5,
    );
    c.fill(
        |x, y| polygon(x, y, &arrow) - 0.5,
        |_, y| vgrad(y, 13.0, 49.0, WHITE, hex(0xDCEBFA)),
    );
    c.stroke(ball, 1.2, alpha(hex(0x0B3F86), 0.8));
}

fn draw_drive(c: &mut Canvas) {
    let body = |x: f32, y: f32| rbox(x, y, 4.0, 17.0, 60.0, 49.0, 6.0);
    c.fill_soft(
        |x, y| rbox(x, y, 5.0, 21.0, 59.0, 53.0, 6.0),
        |_, _| alpha(BLACK, 0.4),
        3.0,
    );
    c.fill(body, |_, y| {
        vgrad(y, 17.0, 49.0, hex(0xFBFBFB), hex(0xB3B6BA))
    });
    // 下方深色面板
    let band = |x: f32, y: f32| body(x, y).max(36.0 - y);
    c.fill(band, |_, y| {
        vgrad(y, 36.0, 49.0, hex(0x8D9297), hex(0x5F6368))
    });
    c.fill(
        |x, y| segment(x, y, (8.0, 36.3), (56.0, 36.3), 0.45),
        |_, _| alpha(WHITE, 0.55),
    );
    gloss(c, body, 17.0, 28.0, 0.5);
    // 指示燈與光暈
    c.fill_soft(
        |x, y| circle(x, y, 51.0, 42.5, 4.0),
        |_, _| alpha(hex(0x5CFF5C), 0.6),
        3.0,
    );
    c.fill(|x, y| circle(x, y, 51.0, 42.5, 2.2), |_, _| hex(0xB6FFB0));
    // 通風孔
    for i in 0..5 {
        let x0 = 10.0 + i as f32 * 5.0;
        c.fill(
            |x, y| segment(x, y, (x0, 40.0), (x0, 45.5), 0.9),
            |_, _| alpha(hex(0x3A3D40), 0.8),
        );
    }
    c.stroke(body, 1.0, alpha(hex(0x4B4F54), 0.8));
}

fn draw_link_badge(c: &mut Canvas) {
    let bubble = |x: f32, y: f32| circle(x, y, 16.0, 47.0, 13.5);
    c.fill_soft(
        |x, y| circle(x, y, 16.0, 48.5, 13.5),
        |_, _| alpha(BLACK, 0.4),
        2.0,
    );
    c.fill(bubble, |_, y| vgrad(y, 33.0, 61.0, WHITE, hex(0xD5DAE0)));
    c.stroke(bubble, 1.0, alpha(hex(0x5A6470), 0.8));
    let blue = hex(0x1F6FD6);
    c.fill(
        |x, y| segment(x, y, (10.0, 55.0), (12.5, 45.0), 2.3),
        |_, _| blue,
    );
    c.fill(
        |x, y| segment(x, y, (12.5, 45.0), (19.0, 41.5), 2.3),
        |_, _| blue,
    );
    c.fill(
        |x, y| polygon(x, y, &[(18.0, 35.0), (26.0, 41.5), (18.0, 48.0)]),
        |_, _| blue,
    );
}

const PAGE: [(f32, f32); 5] = [
    (13.5, 5.5),
    (41.5, 5.5),
    (52.5, 16.5),
    (52.5, 58.5),
    (13.5, 58.5),
];

fn page_sdf(x: f32, y: f32) -> f32 {
    polygon(x, y, &PAGE) - 1.5
}

fn draw_page(c: &mut Canvas) {
    c.fill_soft(
        |x, y| page_sdf(x - 1.0, y - 2.0),
        |_, _| alpha(BLACK, 0.35),
        2.5,
    );
    c.fill(page_sdf, |_, y| vgrad(y, 4.0, 60.0, WHITE, hex(0xE1E6EC)));
    c.stroke(page_sdf, 1.0, alpha(hex(0x6F7A86), 0.75));
    // 摺角與它的陰影
    let fold = [(42.0, 4.0), (42.0, 16.0), (54.0, 16.0)];
    c.fill_soft(
        |x, y| polygon(x + 1.0, y - 1.5, &fold).max(page_sdf(x, y)),
        |_, _| alpha(BLACK, 0.25),
        1.5,
    );
    c.fill(
        |x, y| polygon(x, y, &fold) - 0.3,
        |x, y| mix(WHITE, hex(0xC3CAD3), ((x - 42.0) + (16.0 - y)) / 24.0),
    );
    c.stroke(|x, y| polygon(x, y, &fold), 0.8, alpha(hex(0x6F7A86), 0.75));
}

fn text_lines(c: &mut Canvas, y0: f32, rows: &[(f32, f32, Rgba)]) {
    for (i, &(x0, x1, color)) in rows.iter().enumerate() {
        let y = y0 + i as f32 * 5.0;
        c.fill(|x, yy| segment(x, yy, (x0, y), (x1, y), 1.1), |_, _| color);
    }
}

fn draw_page_decoration(c: &mut Canvas, icon: Icon) {
    let gray = hex(0xA9B2BD);
    match icon {
        Icon::File => {
            text_lines(
                c,
                26.0,
                &[
                    (19.0, 46.0, alpha(gray, 0.6)),
                    (19.0, 42.0, alpha(gray, 0.6)),
                    (19.0, 45.0, alpha(gray, 0.6)),
                ],
            );
        }
        Icon::Text => {
            text_lines(
                c,
                22.0,
                &[
                    (19.0, 40.0, gray),
                    (19.0, 47.0, gray),
                    (19.0, 46.0, gray),
                    (19.0, 44.0, gray),
                    (19.0, 47.0, gray),
                    (19.0, 46.0, gray),
                    (19.0, 36.0, gray),
                ],
            );
        }
        Icon::Code => {
            let (blue, green, orange, purple) =
                (hex(0x2D7BE0), hex(0x2FA84F), hex(0xE58A1F), hex(0x9B4FD1));
            text_lines(
                c,
                22.0,
                &[
                    (19.0, 33.0, purple),
                    (23.0, 41.0, blue),
                    (27.0, 46.0, green),
                    (27.0, 40.0, orange),
                    (23.0, 36.0, blue),
                    (19.0, 25.0, purple),
                    (19.0, 44.0, gray),
                ],
            );
        }
        Icon::Image => {
            let frame = |x: f32, y: f32| rbox(x, y, 18.0, 23.0, 48.0, 49.0, 2.0);
            c.fill(frame, |_, y| {
                vgrad(y, 23.0, 49.0, hex(0x4FA8EE), hex(0xC4E6FF))
            });
            c.fill(|x, y| circle(x, y, 40.5, 30.5, 3.6), |_, _| hex(0xFFE45C));
            c.fill(
                |x, y| circle(x, y, 26.0, 62.0, 18.0).max(frame(x, y)),
                |_, y| vgrad(y, 44.0, 49.0, hex(0x7DD957), hex(0x3E9A2A)),
            );
            c.fill(
                |x, y| circle(x, y, 46.0, 66.0, 20.0).max(frame(x, y)),
                |_, y| vgrad(y, 46.0, 49.0, hex(0x5CC03C), hex(0x2B7A1C)),
            );
            c.stroke(frame, 1.6, WHITE);
            c.stroke(|x, y| frame(x, y) - 0.8, 0.6, alpha(BLACK, 0.3));
        }
        Icon::Audio => {
            let disc = |x: f32, y: f32| circle(x, y, 33.0, 38.0, 12.5);
            c.fill_soft(
                |x, y| circle(x, y, 33.0, 39.5, 12.5),
                |_, _| alpha(BLACK, 0.3),
                1.5,
            );
            c.fill(disc, |_, y| {
                vgrad(y, 25.0, 51.0, hex(0xD08CFF), hex(0x6417B0))
            });
            gloss(c, disc, 25.5, 37.0, 0.45);
            c.fill(|x, y| ellipse(x, y, 30.0, 43.5, 3.4, 2.7), |_, _| WHITE);
            c.fill(
                |x, y| segment(x, y, (33.0, 43.0), (33.0, 30.5), 0.9),
                |_, _| WHITE,
            );
            c.fill(
                |x, y| segment(x, y, (33.0, 30.5), (38.5, 33.5), 1.1),
                |_, _| WHITE,
            );
        }
        Icon::Video => {
            let film = |x: f32, y: f32| rbox(x, y, 17.0, 23.0, 49.0, 51.0, 2.5);
            c.fill(film, |_, y| {
                vgrad(y, 23.0, 51.0, hex(0x50565F), hex(0x1C1F24))
            });
            for i in 0..5 {
                let y = 25.0 + i as f32 * 5.3;
                c.fill(
                    |x, yy| rbox(x, yy, 18.6, y, 21.4, y + 2.6, 0.6),
                    |_, _| alpha(WHITE, 0.85),
                );
                c.fill(
                    |x, yy| rbox(x, yy, 44.6, y, 47.4, y + 2.6, 0.6),
                    |_, _| alpha(WHITE, 0.85),
                );
            }
            c.fill(
                |x, y| polygon(x, y, &[(29.0, 30.0), (29.0, 44.0), (40.0, 37.0)]) - 0.6,
                |_, y| vgrad(y, 30.0, 44.0, WHITE, hex(0xC9D2DC)),
            );
            gloss(c, film, 23.0, 35.0, 0.25);
        }
        Icon::Archive => {
            text_lines(
                c,
                22.0,
                &[
                    (19.0, 27.0, gray),
                    (39.0, 47.0, gray),
                    (19.0, 27.0, gray),
                    (39.0, 46.0, gray),
                ],
            );
            let tape = |x: f32, y: f32| rbox(x, y, 29.0, 4.5, 37.0, 42.0, 0.5).max(page_sdf(x, y));
            c.fill(tape, |x, _| {
                mix(hex(0x5A5F66), hex(0x2E3236), ((x - 33.0).abs()) / 4.0)
            });
            for i in 0..8 {
                let y = 7.0 + i as f32 * 4.3;
                let (x0, x1) = if i % 2 == 0 {
                    (29.5, 33.5)
                } else {
                    (32.5, 36.5)
                };
                c.fill(
                    |x, yy| rbox(x, yy, x0, y, x1, y + 2.4, 0.6),
                    |_, yy| vgrad(yy, y, y + 2.4, hex(0xF4F4F4), hex(0x9DA3A9)),
                );
            }
            let pull = |x: f32, y: f32| rbox(x, y, 28.5, 40.0, 37.5, 53.0, 2.5);
            c.fill_soft(
                |x, y| pull(x - 0.5, y - 1.5),
                |_, _| alpha(BLACK, 0.35),
                1.5,
            );
            c.fill(pull, |x, _| {
                mix(hex(0xFAFAFA), hex(0x8F969D), (x - 28.5) / 9.0)
            });
            c.fill(
                |x, y| rbox(x, y, 31.3, 45.0, 34.7, 50.0, 1.2),
                |_, _| hex(0x3E4348),
            );
            c.stroke(pull, 0.7, alpha(hex(0x4B5057), 0.9));
        }
        Icon::Pdf => {
            text_lines(
                c,
                21.0,
                &[(19.0, 46.0, gray), (19.0, 44.0, gray), (19.0, 40.0, gray)],
            );
            let band = |x: f32, y: f32| rbox(x, y, 8.0, 38.0, 50.0, 52.0, 2.0);
            c.fill_soft(|x, y| band(x, y - 1.5), |_, _| alpha(BLACK, 0.35), 1.5);
            c.fill(band, |_, y| {
                vgrad(y, 38.0, 52.0, hex(0xFF6B6B), hex(0xB3121B))
            });
            gloss(c, band, 38.0, 45.0, 0.45);
            // 抽象化的白色字樣
            c.fill(
                |x, y| segment(x, y, (14.0, 45.0), (22.0, 45.0), 1.4),
                |_, _| WHITE,
            );
            c.fill(
                |x, y| segment(x, y, (25.0, 45.0), (33.0, 45.0), 1.4),
                |_, _| WHITE,
            );
            c.fill(
                |x, y| segment(x, y, (36.0, 45.0), (44.0, 45.0), 1.4),
                |_, _| WHITE,
            );
            c.stroke(band, 0.7, alpha(hex(0x7A0A10), 0.9));
        }
        Icon::Document => {
            let head = |x: f32, y: f32| rbox(x, y, 18.0, 20.0, 47.0, 28.0, 1.8);
            c.fill(head, |_, y| {
                vgrad(y, 20.0, 28.0, hex(0x6FAEFF), hex(0x1F5FC4))
            });
            gloss(c, head, 20.0, 24.0, 0.5);
            text_lines(
                c,
                33.0,
                &[
                    (19.0, 47.0, gray),
                    (19.0, 45.0, gray),
                    (19.0, 46.0, gray),
                    (19.0, 38.0, gray),
                ],
            );
        }
        Icon::Spreadsheet => {
            let sheet = |x: f32, y: f32| rbox(x, y, 18.0, 21.0, 48.0, 52.0, 1.5);
            c.fill(sheet, |_, _| WHITE);
            let head = |x: f32, y: f32| sheet(x, y).max(y - 27.0);
            c.fill(head, |_, y| {
                vgrad(y, 21.0, 27.0, hex(0x7EDB78), hex(0x258A2B))
            });
            for gx in [25.5, 33.0, 40.5] {
                c.fill(
                    |x, y| segment(x, y, (gx, 21.5), (gx, 51.5), 0.35),
                    |_, _| alpha(hex(0x6C8F70), 0.8),
                );
            }
            for i in 0..5 {
                let gy = 27.0 + i as f32 * 5.0;
                c.fill(
                    |x, y| segment(x, y, (18.5, gy), (47.5, gy), 0.35),
                    |_, _| alpha(hex(0x6C8F70), 0.8),
                );
            }
            c.stroke(sheet, 0.8, alpha(hex(0x2B5E30), 0.9));
        }
        Icon::Executable => {
            let gear = |x: f32, y: f32| {
                let (cx, cy) = (33.0, 37.0);
                let (dx, dy) = (x - cx, y - cy);
                let mut d = circle(x, y, cx, cy, 9.5);
                for k in 0..8 {
                    let a = k as f32 * std::f32::consts::PI / 4.0;
                    let (s, co) = a.sin_cos();
                    let rx = dx * co + dy * s;
                    let ry = -dx * s + dy * co;
                    d = d.min(rbox(rx, ry, 7.0, -2.6, 13.5, 2.6, 1.0));
                }
                d.max(-circle(x, y, cx, cy, 4.0))
            };
            c.fill_soft(|x, y| gear(x, y - 1.5), |_, _| alpha(BLACK, 0.35), 1.5);
            c.fill(gear, |x, y| {
                mix(
                    hex(0xF7F7F7),
                    hex(0x80878F),
                    ((x - 20.0) + (y - 24.0)) / 26.0,
                )
            });
            c.stroke(gear, 0.8, alpha(hex(0x3E4349), 0.9));
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// 工具列圖示
// ---------------------------------------------------------------------------

fn ring(x: f32, y: f32, cx: f32, cy: f32, r: f32, half_width: f32) -> f32 {
    circle(x, y, cx, cy, r).abs() - half_width
}

/// 以 (cx, cy) 為中心旋轉 `angle` 弧度後的座標（用於斜放的鉛筆、刀片等）。
fn rotate(x: f32, y: f32, cx: f32, cy: f32, angle: f32) -> (f32, f32) {
    let (s, c) = angle.sin_cos();
    let (dx, dy) = (x - cx, y - cy);
    (cx + dx * c + dy * s, cy - dx * s + dy * c)
}

/// 玻璃質感的圓球（iOS 5 按鈕常見的造型）。
fn glossy_ball(c: &mut Canvas, cx: f32, cy: f32, r: f32, top: u32, bottom: u32, edge: u32) {
    let ball = move |x: f32, y: f32| circle(x, y, cx, cy, r);
    c.fill_soft(
        move |x, y| circle(x, y, cx, cy + r * 0.1, r),
        |_, _| alpha(BLACK, 0.4),
        r * 0.12,
    );
    c.fill(ball, move |_, y| {
        vgrad(y, cy - r, cy + r, hex(top), hex(bottom))
    });
    c.fill(
        move |x, y| ellipse(x, y, cx, cy - r * 0.42, r * 0.8, r * 0.52),
        move |_, y| {
            vgrad(
                y,
                cy - r * 0.95,
                cy + r * 0.1,
                alpha(WHITE, 0.6),
                alpha(WHITE, 0.04),
            )
        },
    );
    c.stroke(ball, r * 0.06, alpha(hex(edge), 0.85));
}

/// 右下角的小徽章：綠色加號。
fn badge_plus(c: &mut Canvas) {
    glossy_ball(c, 47.0, 47.0, 13.0, 0x8BE36B, 0x1E8A1E, 0x0F5A10);
    c.fill(
        |x, y| segment(x, y, (40.5, 47.0), (53.5, 47.0), 2.2),
        |_, _| WHITE,
    );
    c.fill(
        |x, y| segment(x, y, (47.0, 40.5), (47.0, 53.5), 2.2),
        |_, _| WHITE,
    );
}

/// 右下角的小徽章：指向右的箭頭（顏色可選）。
fn badge_arrow(c: &mut Canvas, top: u32, bottom: u32, edge: u32) {
    glossy_ball(c, 47.0, 47.0, 13.0, top, bottom, edge);
    c.fill(
        |x, y| {
            polygon(
                x,
                y,
                &[
                    (39.0, 44.5),
                    (46.0, 44.5),
                    (46.0, 39.5),
                    (55.0, 47.0),
                    (46.0, 54.5),
                    (46.0, 49.5),
                    (39.0, 49.5),
                ],
            ) - 0.4
        },
        |_, _| WHITE,
    );
}

fn small_page(c: &mut Canvas, ox: f32, oy: f32, zoom: f32, lines: bool) {
    c.transformed(ox, oy, zoom, |c| {
        draw_page(c);
        if lines {
            draw_page_decoration(c, Icon::Text);
        }
    });
}

fn draw_magnifier(c: &mut Canvas, cx: f32, cy: f32, r: f32) {
    let handle_a = (cx + r * 0.75, cy + r * 0.75);
    let handle_b = (cx + r * 1.75, cy + r * 1.75);
    c.fill_soft(
        move |x, y| segment(x, y - 1.5, handle_a, handle_b, r * 0.33),
        |_, _| alpha(BLACK, 0.35),
        1.5,
    );
    c.fill(
        move |x, y| segment(x, y, handle_a, handle_b, r * 0.3),
        move |x, y| {
            mix(
                hex(0x6B4B2A),
                hex(0x2B1B0C),
                ((x - cx) + (y - cy)) / (r * 3.5),
            )
        },
    );
    let rim = move |x: f32, y: f32| circle(x, y, cx, cy, r);
    c.fill_soft(
        move |x, y| circle(x, y - 1.5, cx, cy, r),
        |_, _| alpha(BLACK, 0.35),
        1.5,
    );
    c.fill(rim, move |_, y| {
        vgrad(y, cy - r, cy + r, hex(0xF2F4F7), hex(0x7E8791))
    });
    let glass = move |x: f32, y: f32| circle(x, y, cx, cy, r * 0.76);
    c.fill(glass, move |_, y| {
        vgrad(y, cy - r, cy + r, hex(0xD8F0FF), hex(0x7BB8E8))
    });
    c.fill(
        move |x, y| ellipse(x, y, cx - r * 0.15, cy - r * 0.35, r * 0.5, r * 0.3),
        |_, _| alpha(WHITE, 0.7),
    );
    c.stroke(rim, 0.9, alpha(hex(0x3E4349), 0.8));
    c.stroke(glass, 0.7, alpha(hex(0x3E4349), 0.5));
}

fn draw_eye(c: &mut Canvas) {
    let lens = |x: f32, y: f32| circle(x, y, 32.0, 63.0, 41.0).max(circle(x, y, 32.0, 1.0, 41.0));
    c.fill_soft(|x, y| lens(x, y - 2.0), |_, _| alpha(BLACK, 0.35), 2.5);
    c.fill(lens, |_, y| vgrad(y, 18.0, 46.0, WHITE, hex(0xD7DDE4)));
    let iris = |x: f32, y: f32| circle(x, y, 32.0, 32.0, 11.5).max(lens(x, y));
    c.fill(iris, |_, y| {
        vgrad(y, 20.0, 44.0, hex(0x5FB0FF), hex(0x0C4FA8))
    });
    c.fill(|x, y| circle(x, y, 32.0, 32.0, 5.0), |_, _| hex(0x0A0F18));
    c.fill(
        |x, y| circle(x, y, 28.5, 28.5, 2.6),
        |_, _| alpha(WHITE, 0.95),
    );
    c.stroke(lens, 1.4, alpha(hex(0x3A4450), 0.9));
}

/// 一列核取方塊；`checked` 決定是否畫綠色勾。
fn check_row(c: &mut Canvas, y: f32, checked: bool) {
    let bx = move |x: f32, yy: f32| rbox(x, yy, 8.0, y - 7.0, 22.0, y + 7.0, 3.0);
    c.fill_soft(move |x, yy| bx(x, yy - 1.0), |_, _| alpha(BLACK, 0.3), 1.2);
    c.fill(bx, move |_, yy| {
        vgrad(yy, y - 7.0, y + 7.0, WHITE, hex(0xD2D8E0))
    });
    c.stroke(bx, 0.9, alpha(hex(0x5A6470), 0.9));
    if checked {
        let green = hex(0x1E9A2A);
        c.fill(
            move |x, yy| segment(x, yy, (10.5, y), (14.5, y + 4.0), 2.0),
            |_, _| green,
        );
        c.fill(
            move |x, yy| segment(x, yy, (14.5, y + 4.0), (21.5, y - 6.0), 2.0),
            |_, _| green,
        );
    }
    c.fill(
        move |x, yy| segment(x, yy, (28.0, y), (56.0, y), 2.2),
        |_, _| hex(0x8A96A6),
    );
}

fn draw_tool_icon(c: &mut Canvas, icon: Icon) {
    match icon {
        Icon::Back | Icon::Forward => {
            glossy_ball(c, 32.0, 32.0, 27.0, 0x86CBFF, 0x145DC2, 0x0B3F86);
            // 箭頭以向左為準，「下一頁」左右鏡射。
            let arrow = |x: f32, y: f32| {
                let x = if icon == Icon::Forward { 64.0 - x } else { x };
                polygon(
                    x,
                    y,
                    &[
                        (13.0, 32.0),
                        (30.0, 17.0),
                        (30.0, 26.5),
                        (49.0, 26.5),
                        (49.0, 37.5),
                        (30.0, 37.5),
                        (30.0, 47.0),
                    ],
                ) - 0.5
            };
            c.fill(arrow, |_, _| WHITE);
        }
        Icon::Help => {
            glossy_ball(c, 32.0, 32.0, 27.0, 0x86CBFF, 0x145DC2, 0x0B3F86);
            let arc =
                |x: f32, y: f32| ring(x, y, 32.0, 24.0, 8.5, 2.9).max((y - 25.0).min(32.0 - x));
            c.fill(arc, |_, _| WHITE);
            c.fill(
                |x, y| segment(x, y, (39.0, 28.5), (32.0, 34.0), 2.9),
                |_, _| WHITE,
            );
            c.fill(
                |x, y| segment(x, y, (32.0, 34.0), (32.0, 37.5), 2.9),
                |_, _| WHITE,
            );
            c.fill(|x, y| circle(x, y, 32.0, 46.0, 3.4), |_, _| WHITE);
        }
        Icon::Settings => {
            let gear = |x: f32, y: f32| {
                let mut d = circle(x, y, 32.0, 32.0, 18.0);
                for k in 0..10 {
                    let (rx, ry) = rotate(x, y, 32.0, 32.0, k as f32 * std::f32::consts::PI / 5.0);
                    d = d.min(rbox(rx, ry, 28.0, 4.0, 36.0, 16.0, 1.6));
                }
                d.max(-circle(x, y, 32.0, 32.0, 7.5))
            };
            c.fill_soft(|x, y| gear(x, y - 2.0), |_, _| alpha(BLACK, 0.4), 2.5);
            c.fill(gear, |x, y| {
                mix(hex(0xFBFBFB), hex(0x767E87), ((x - 8.0) + (y - 8.0)) / 56.0)
            });
            c.fill(
                |x, y| ring(x, y, 32.0, 32.0, 12.5, 0.8),
                |_, _| alpha(hex(0x5A616A), 0.6),
            );
            gloss(c, gear, 4.0, 30.0, 0.35);
            c.stroke(gear, 1.1, alpha(hex(0x343A40), 0.9));
        }
        Icon::Filter => {
            let funnel_pts = [
                (6.0, 10.0),
                (58.0, 10.0),
                (38.0, 34.0),
                (38.0, 55.0),
                (26.0, 48.0),
                (26.0, 34.0),
            ];
            let funnel = |x: f32, y: f32| polygon(x, y, &funnel_pts) - 1.5;
            c.fill_soft(|x, y| funnel(x, y - 2.0), |_, _| alpha(BLACK, 0.35), 2.5);
            c.fill(funnel, |_, y| {
                vgrad(y, 8.0, 56.0, hex(0x7FC6FF), hex(0x1450A8))
            });
            gloss(c, funnel, 8.0, 24.0, 0.5);
            c.fill(
                |x, y| ellipse(x, y, 32.0, 11.0, 25.0, 3.2),
                |_, _| alpha(WHITE, 0.6),
            );
            c.stroke(funnel, 1.1, alpha(hex(0x0B3F86), 0.9));
        }
        Icon::SelectMask => {
            check_row(c, 16.0, true);
            check_row(c, 34.0, false);
            c.transformed(14.0, 14.0, 0.75, |c| draw_magnifier(c, 32.0, 32.0, 10.0));
        }
        Icon::QuickView => draw_eye(c),
        Icon::HideSame => {
            draw_eye(c);
            c.fill(
                |x, y| segment(x, y, (12.0, 54.0), (52.0, 10.0), 4.5),
                |_, _| WHITE,
            );
            c.fill(
                |x, y| segment(x, y, (12.0, 54.0), (52.0, 10.0), 2.8),
                |x, y| mix(hex(0xFF6B6B), hex(0xB3121B), (y - 10.0 + 52.0 - x) / 84.0),
            );
        }
        Icon::Find => draw_magnifier(c, 26.0, 26.0, 16.0),
        Icon::Compare => {
            small_page(c, -8.0, 4.0, 0.78, true);
            small_page(c, 16.0, 8.0, 0.78, true);
            c.fill(
                |x, y| rbox(x, y, 6.0, 29.0, 31.0, 33.0, 1.0),
                |_, _| alpha(hex(0xE0393E), 0.75),
            );
            c.fill(
                |x, y| rbox(x, y, 30.0, 33.0, 55.0, 37.0, 1.0),
                |_, _| alpha(hex(0x2FA84F), 0.75),
            );
        }
        Icon::CompareLists => {
            for (x0, x1) in [(5.0, 30.0), (34.0, 59.0)] {
                let panel = move |x: f32, y: f32| rbox(x, y, x0, 8.0, x1, 56.0, 3.0);
                c.fill_soft(
                    move |x, y| panel(x, y - 1.5),
                    |_, _| alpha(BLACK, 0.35),
                    2.0,
                );
                c.fill(panel, |_, y| vgrad(y, 8.0, 56.0, WHITE, hex(0xD3DBE6)));
                for row in 0..6 {
                    let y = 15.0 + row as f32 * 7.0;
                    let highlight = match (x0 < 20.0, row) {
                        (true, 1) | (true, 4) => Some(0xFF8A8A),
                        (false, 2) => Some(0x7EDB78),
                        _ => None,
                    };
                    if let Some(color) = highlight {
                        c.fill(
                            move |x, yy| rbox(x, yy, x0 + 1.5, y - 2.6, x1 - 1.5, y + 2.6, 1.0),
                            move |_, _| alpha(hex(color), 0.8),
                        );
                    }
                    c.fill(
                        move |x, yy| segment(x, yy, (x0 + 4.0, y), (x1 - 6.0, y), 1.1),
                        |_, _| hex(0x6A7686),
                    );
                }
                c.stroke(panel, 0.9, alpha(hex(0x3A4450), 0.9));
            }
        }
        Icon::Sync | Icon::Refresh => {
            let (top, bottom, edge) = if icon == Icon::Sync {
                (0x8BE36B, 0x1E8A1E, 0x0F5A10)
            } else {
                (0x7FC6FF, 0x1450A8, 0x0B3F86)
            };
            type ArcSpec = (Box<dyn Fn(f32, f32) -> f32>, [(f32, f32); 3]);
            let arcs: Vec<ArcSpec> = if icon == Icon::Sync {
                vec![
                    (
                        Box::new(|x: f32, y: f32| {
                            ring(x, y, 32.0, 32.0, 18.0, 4.5)
                                .max(y - 28.0)
                                .max(x - 46.0)
                        }),
                        [(40.0, 26.0), (58.0, 26.0), (49.0, 38.0)],
                    ),
                    (
                        Box::new(|x: f32, y: f32| {
                            ring(x, y, 32.0, 32.0, 18.0, 4.5)
                                .max(36.0 - y)
                                .max(18.0 - x)
                        }),
                        [(6.0, 38.0), (24.0, 38.0), (15.0, 26.0)],
                    ),
                ]
            } else {
                vec![(
                    Box::new(|x: f32, y: f32| {
                        ring(x, y, 32.0, 32.0, 19.0, 5.0).max(-((32.0 - x).max(y - 32.0)))
                    }),
                    [(30.0, 3.0), (30.0, 23.0), (44.0, 13.0)],
                )]
            };
            for (arc, head) in &arcs {
                let shape = |x: f32, y: f32| arc(x, y).min(polygon(x, y, head) - 0.8);
                c.fill_soft(|x, y| shape(x, y - 2.0), |_, _| alpha(BLACK, 0.35), 2.0);
                c.fill(shape, |_, y| vgrad(y, 8.0, 56.0, hex(top), hex(bottom)));
                gloss(c, shape, 8.0, 30.0, 0.35);
                c.stroke(shape, 1.0, alpha(hex(edge), 0.9));
            }
        }
        Icon::View => {
            small_page(c, -6.0, -2.0, 0.92, true);
            c.transformed(18.0, 18.0, 0.6, |c| draw_magnifier(c, 26.0, 26.0, 16.0));
        }
        Icon::Edit => {
            small_page(c, -6.0, -2.0, 0.92, true);
            let axis = std::f32::consts::FRAC_PI_4;
            let pencil = |x: f32, y: f32| {
                let (rx, ry) = rotate(x, y, 38.0, 30.0, -axis);
                (rx, ry)
            };
            // 筆身（黃）、金屬套、橡皮擦、筆尖
            c.fill_soft(
                |x, y| {
                    let (rx, ry) = pencil(x, y - 2.0);
                    rbox(rx, ry, 16.0, 25.0, 62.0, 35.0, 2.0)
                },
                |_, _| alpha(BLACK, 0.35),
                2.0,
            );
            c.fill(
                |x, y| {
                    let (rx, ry) = pencil(x, y);
                    rbox(rx, ry, 24.0, 25.0, 52.0, 35.0, 0.5)
                },
                |x, y| {
                    let (_, ry) = pencil(x, y);
                    vgrad(ry, 25.0, 35.0, hex(0xFFE27A), hex(0xE09A16))
                },
            );
            c.fill(
                |x, y| {
                    let (rx, ry) = pencil(x, y);
                    rbox(rx, ry, 52.0, 25.0, 56.0, 35.0, 0.3)
                },
                |x, y| {
                    let (_, ry) = pencil(x, y);
                    vgrad(ry, 25.0, 35.0, hex(0xF2F2F2), hex(0x8A9096))
                },
            );
            c.fill(
                |x, y| {
                    let (rx, ry) = pencil(x, y);
                    rbox(rx, ry, 56.0, 25.0, 62.0, 35.0, 2.0)
                },
                |x, y| {
                    let (_, ry) = pencil(x, y);
                    vgrad(ry, 25.0, 35.0, hex(0xFFA3B5), hex(0xD9506E))
                },
            );
            c.fill(
                |x, y| {
                    let (rx, ry) = pencil(x, y);
                    polygon(rx, ry, &[(24.0, 25.0), (24.0, 35.0), (13.0, 30.0)])
                },
                |_, _| hex(0xF1D3A6),
            );
            c.fill(
                |x, y| {
                    let (rx, ry) = pencil(x, y);
                    polygon(rx, ry, &[(17.0, 28.2), (17.0, 31.8), (13.0, 30.0)])
                },
                |_, _| hex(0x30343A),
            );
            c.stroke(
                |x, y| {
                    let (rx, ry) = pencil(x, y);
                    rbox(rx, ry, 24.0, 25.0, 62.0, 35.0, 0.5).min(polygon(
                        rx,
                        ry,
                        &[(24.0, 25.0), (24.0, 35.0), (13.0, 30.0)],
                    ))
                },
                0.8,
                alpha(hex(0x5A3A08), 0.8),
            );
        }
        Icon::Copy => {
            small_page(c, -8.0, -4.0, 0.8, false);
            small_page(c, 2.0, 4.0, 0.8, true);
            badge_arrow(c, 0x8BE36B, 0x1E8A1E, 0x0F5A10);
        }
        Icon::Move => {
            small_page(c, -4.0, -2.0, 0.9, true);
            badge_arrow(c, 0x7FC6FF, 0x1450A8, 0x0B3F86);
        }
        Icon::CopyClip => {
            small_page(c, -6.0, -4.0, 0.82, false);
            small_page(c, 6.0, 6.0, 0.82, true);
        }
        Icon::NewFolder => {
            draw_folder(c);
            badge_plus(c);
        }
        Icon::Delete => {
            let body_pts = [(15.0, 20.0), (49.0, 20.0), (45.5, 58.0), (18.5, 58.0)];
            let body = |x: f32, y: f32| polygon(x, y, &body_pts) - 1.5;
            c.fill_soft(|x, y| body(x, y - 2.0), |_, _| alpha(BLACK, 0.4), 2.5);
            c.fill(body, |x, _| {
                let t = ((x - 32.0) / 17.0).abs();
                mix(hex(0xF4F5F7), hex(0x8C949D), t)
            });
            for gx in [24.0, 32.0, 40.0] {
                c.fill(
                    move |x, y| segment(x, y, (gx, 25.0), (gx * 0.94 + 1.9, 53.0), 1.1),
                    |_, _| alpha(hex(0x5E666F), 0.75),
                );
            }
            let lid = |x: f32, y: f32| rbox(x, y, 11.0, 12.0, 53.0, 20.0, 2.5);
            let handle = |x: f32, y: f32| {
                rbox(x, y, 25.0, 6.0, 39.0, 14.0, 3.0).max(-rbox(x, y, 28.0, 9.0, 36.0, 15.0, 1.5))
            };
            c.fill(handle, |_, y| {
                vgrad(y, 6.0, 14.0, hex(0xE9ECEF), hex(0x7C848D))
            });
            c.stroke(handle, 0.8, alpha(hex(0x3E454D), 0.9));
            c.fill(lid, |_, y| {
                vgrad(y, 12.0, 20.0, hex(0xFBFCFD), hex(0x9AA2AB))
            });
            c.stroke(lid, 0.9, alpha(hex(0x3E454D), 0.9));
            c.stroke(body, 0.9, alpha(hex(0x3E454D), 0.9));
        }
        Icon::SelectAll => {
            check_row(c, 14.0, true);
            check_row(c, 32.0, true);
            check_row(c, 50.0, true);
        }
        Icon::SelectNone => {
            check_row(c, 14.0, false);
            check_row(c, 32.0, false);
            check_row(c, 50.0, false);
        }
        Icon::Invert => {
            check_row(c, 14.0, true);
            check_row(c, 32.0, false);
            check_row(c, 50.0, true);
        }
        Icon::Rename => {
            let tag_pts = [
                (6.0, 20.0),
                (42.0, 20.0),
                (58.0, 32.0),
                (42.0, 44.0),
                (6.0, 44.0),
            ];
            let tag = |x: f32, y: f32| {
                (polygon(x, y, &tag_pts) - 2.0).max(-circle(x, y, 47.0, 32.0, 3.2))
            };
            c.fill_soft(|x, y| tag(x, y - 2.0), |_, _| alpha(BLACK, 0.35), 2.5);
            c.fill(tag, |_, y| {
                vgrad(y, 18.0, 46.0, hex(0xFFE27A), hex(0xE09A16))
            });
            gloss(c, tag, 18.0, 31.0, 0.45);
            c.stroke(tag, 1.0, alpha(hex(0x7A4A08), 0.85));
            // 文字游標（I 形）
            let ink = hex(0x1D2833);
            c.fill(
                |x, y| segment(x, y, (22.0, 25.0), (22.0, 39.0), 1.2),
                |_, _| ink,
            );
            c.fill(
                |x, y| segment(x, y, (18.5, 25.0), (25.5, 25.0), 1.0),
                |_, _| ink,
            );
            c.fill(
                |x, y| segment(x, y, (18.5, 39.0), (25.5, 39.0), 1.0),
                |_, _| ink,
            );
            c.fill(
                |x, y| segment(x, y, (29.0, 32.0), (38.0, 32.0), 1.4),
                |_, _| alpha(ink, 0.6),
            );
        }
        Icon::Cut => {
            for (a, b) in [((24.0, 40.0), (42.0, 6.0)), ((40.0, 40.0), (22.0, 6.0))] {
                c.fill_soft(
                    move |x, y| segment(x, y - 1.5, a, b, 2.6),
                    |_, _| alpha(BLACK, 0.3),
                    1.5,
                );
                c.fill(
                    move |x, y| segment(x, y, a, b, 2.6),
                    |x, _| mix(hex(0xFAFBFC), hex(0x8A929B), (x - 20.0) / 24.0),
                );
                c.stroke(
                    move |x, y| segment(x, y, a, b, 2.6),
                    0.7,
                    alpha(hex(0x3E454D), 0.9),
                );
            }
            c.fill(|x, y| circle(x, y, 32.0, 25.5, 1.8), |_, _| hex(0x3E454D));
            for cx in [20.0, 44.0] {
                let handle = move |x: f32, y: f32| ring(x, y, cx, 48.0, 8.5, 3.2);
                c.fill_soft(
                    move |x, y| handle(x, y - 1.5),
                    |_, _| alpha(BLACK, 0.35),
                    1.5,
                );
                c.fill(handle, |_, y| {
                    vgrad(y, 36.0, 60.0, hex(0xFF6B6B), hex(0xA30F17))
                });
                c.stroke(handle, 0.8, alpha(hex(0x5C060B), 0.9));
            }
        }
        Icon::Paste => {
            let board = |x: f32, y: f32| rbox(x, y, 11.0, 9.0, 53.0, 60.0, 5.0);
            c.fill_soft(|x, y| board(x, y - 2.0), |_, _| alpha(BLACK, 0.4), 2.5);
            c.fill(board, |x, y| {
                mix(
                    hex(0xC88A4E),
                    hex(0x7A4A1E),
                    ((x - 11.0) + (y - 9.0)) / 93.0,
                )
            });
            c.stroke(board, 1.0, alpha(hex(0x4A2A0E), 0.9));
            let paper = |x: f32, y: f32| rbox(x, y, 16.0, 17.0, 48.0, 55.0, 1.0);
            c.fill(paper, |_, y| vgrad(y, 17.0, 55.0, WHITE, hex(0xE4E8EE)));
            text_lines(
                c,
                26.0,
                &[
                    (20.0, 44.0, hex(0xA9B2BD)),
                    (20.0, 41.0, hex(0xA9B2BD)),
                    (20.0, 43.0, hex(0xA9B2BD)),
                    (20.0, 36.0, hex(0xA9B2BD)),
                    (20.0, 42.0, hex(0xA9B2BD)),
                ],
            );
            let clip = |x: f32, y: f32| rbox(x, y, 23.0, 5.0, 41.0, 17.0, 3.0);
            c.fill_soft(|x, y| clip(x, y - 1.5), |_, _| alpha(BLACK, 0.35), 1.5);
            c.fill(clip, |_, y| {
                vgrad(y, 5.0, 17.0, hex(0xFBFCFD), hex(0x8A929B))
            });
            c.fill(
                |x, y| rbox(x, y, 28.0, 8.0, 36.0, 11.0, 1.2),
                |_, _| hex(0x4A5158),
            );
            c.stroke(clip, 0.8, alpha(hex(0x3E454D), 0.9));
        }
        Icon::Run => {
            glossy_ball(c, 32.0, 32.0, 27.0, 0x8BE36B, 0x1E8A1E, 0x0F5A10);
            c.fill(
                |x, y| polygon(x, y, &[(25.0, 18.0), (25.0, 46.0), (47.0, 32.0)]) - 1.0,
                |_, _| WHITE,
            );
        }
        Icon::History => {
            let face = |x: f32, y: f32| circle(x, y, 32.0, 32.0, 26.0);
            c.fill_soft(
                |x, y| circle(x, y - 2.0, 32.0, 32.0, 26.0),
                |_, _| alpha(BLACK, 0.4),
                2.5,
            );
            c.fill(face, |_, y| {
                vgrad(y, 6.0, 58.0, hex(0xFBFCFD), hex(0x8A929B))
            });
            c.fill(
                |x, y| circle(x, y, 32.0, 32.0, 21.0),
                |_, y| vgrad(y, 11.0, 53.0, WHITE, hex(0xE4E8EE)),
            );
            for k in 0..12 {
                let a = k as f32 * std::f32::consts::PI / 6.0;
                let (s, co) = a.sin_cos();
                let (ix, iy) = (32.0 + s * 16.5, 32.0 - co * 16.5);
                let (ox, oy) = (32.0 + s * 19.0, 32.0 - co * 19.0);
                c.fill(
                    move |x, y| segment(x, y, (ix, iy), (ox, oy), 0.8),
                    |_, _| hex(0x4A5158),
                );
            }
            let ink = hex(0x1D2833);
            c.fill(
                |x, y| segment(x, y, (32.0, 32.0), (32.0, 17.0), 1.6),
                |_, _| ink,
            );
            c.fill(
                |x, y| segment(x, y, (32.0, 32.0), (42.0, 38.0), 1.6),
                |_, _| ink,
            );
            c.fill(
                |x, y| segment(x, y, (32.0, 36.0), (24.0, 22.0), 0.6),
                |_, _| hex(0xD9262A),
            );
            c.fill(|x, y| circle(x, y, 32.0, 32.0, 2.2), |_, _| hex(0xD9262A));
            gloss(c, face, 6.0, 28.0, 0.3);
            c.stroke(face, 1.0, alpha(hex(0x3E454D), 0.9));
        }
        Icon::Checksum => {
            // 3D 擬物化翡翠綠盾牌＋白色打勾，象徵雜湊與完整性驗證。
            let shield = |x: f32, y: f32| {
                polygon(
                    x,
                    y,
                    &[
                        (32.0, 7.0),
                        (53.0, 14.0),
                        (51.0, 35.0),
                        (32.0, 56.0),
                        (13.0, 35.0),
                        (11.0, 14.0),
                    ],
                ) - 2.0
            };
            c.fill_soft(|x, y| shield(x, y - 2.5), |_, _| alpha(BLACK, 0.42), 2.5);
            c.fill(shield, |_, y| {
                vgrad(y, 6.0, 58.0, hex(0x52D88A), hex(0x167844))
            });
            c.stroke(shield, 1.4, alpha(hex(0x0B4A28), 0.92));
            gloss(c, shield, 6.0, 30.0, 0.38);
            // 白色打勾（附微弱陰影增加立體感）
            let check = |x: f32, y: f32| {
                segment(x, y, (21.5, 32.5), (29.0, 40.5), 3.1).min(segment(
                    x,
                    y,
                    (29.0, 40.5),
                    (43.5, 23.0),
                    3.1,
                ))
            };
            c.fill_soft(|x, y| check(x, y - 1.5), |_, _| alpha(BLACK, 0.35), 1.5);
            c.fill(check, |_, _| WHITE);
        }
        Icon::Split => {
            // 3D 擬物化琥珀橘上下分離方塊＋中央裁切虛線，象徵將大檔分割成多片。
            let top = |x: f32, y: f32| rbox(x, y, 13.0, 8.5, 51.0, 27.5, 4.0);
            let bot = |x: f32, y: f32| rbox(x, y, 13.0, 36.5, 51.0, 55.5, 4.0);
            c.fill_soft(|x, y| top(x, y - 2.0), |_, _| alpha(BLACK, 0.38), 2.0);
            c.fill(top, |_, y| {
                vgrad(y, 8.0, 28.0, hex(0xFFBA52), hex(0xD96B16))
            });
            c.stroke(top, 1.3, alpha(hex(0x7A3706), 0.9));
            gloss(c, top, 8.0, 20.0, 0.36);

            c.fill_soft(|x, y| bot(x, y - 2.0), |_, _| alpha(BLACK, 0.38), 2.0);
            c.fill(bot, |_, y| {
                vgrad(y, 36.0, 56.0, hex(0xFFBA52), hex(0xD96B16))
            });
            c.stroke(bot, 1.3, alpha(hex(0x7A3706), 0.9));
            gloss(c, bot, 36.0, 46.0, 0.32);

            // 中央三段水平虛線
            for &(x0, x1) in &[(11.0, 21.0), (27.0, 37.0), (43.0, 53.0)] {
                let dash = |x: f32, y: f32| segment(x, y, (x0, 32.0), (x1, 32.0), 2.0);
                c.fill(dash, |_, _| hex(0xF5F7FA));
            }
        }
        Icon::Combine => {
            // 3D 擬物化天藍上下合體方塊＋中央接縫光條，象徵將多片合併為單一檔案。
            let body = |x: f32, y: f32| rbox(x, y, 13.0, 11.0, 51.0, 53.0, 5.0);
            c.fill_soft(|x, y| body(x, y - 2.2), |_, _| alpha(BLACK, 0.42), 2.4);
            c.fill(body, |_, y| {
                vgrad(y, 11.0, 53.0, hex(0x63C2FF), hex(0x1E6BB8))
            });
            c.stroke(body, 1.4, alpha(hex(0x0E3D70), 0.92));
            gloss(c, body, 11.0, 32.0, 0.38);

            // 上下向內合攏的白色箭頭
            let up_arrow = |x: f32, y: f32| {
                segment(x, y, (32.0, 17.0), (32.0, 27.0), 2.2)
                    .min(segment(x, y, (26.5, 22.5), (32.0, 28.0), 2.2))
                    .min(segment(x, y, (37.5, 22.5), (32.0, 28.0), 2.2))
            };
            let down_arrow = |x: f32, y: f32| {
                segment(x, y, (32.0, 47.0), (32.0, 37.0), 2.2)
                    .min(segment(x, y, (26.5, 41.5), (32.0, 36.0), 2.2))
                    .min(segment(x, y, (37.5, 41.5), (32.0, 36.0), 2.2))
            };
            c.fill(up_arrow, |_, _| WHITE);
            c.fill(down_arrow, |_, _| WHITE);
        }
        Icon::Bookmark => {
            // 3D 擬物化琥珀金立體書籤徽章＋中央白色五角星，用於目錄熱清單。
            let badge = |x: f32, y: f32| rbox(x, y, 10.0, 10.0, 54.0, 54.0, 10.0);
            c.fill_soft(|x, y| badge(x, y - 2.2), |_, _| alpha(BLACK, 0.42), 2.4);
            c.fill(badge, |_, y| {
                vgrad(y, 10.0, 54.0, hex(0xFFE066), hex(0xD97706))
            });
            c.stroke(badge, 1.4, alpha(hex(0x92400E), 0.92));
            gloss(c, badge, 10.0, 31.0, 0.44);

            // 中央五角星（以 5 條從中心射出的光束線段組成，乾淨對稱）。
            let star = |x: f32, y: f32| {
                let cx = 32.0;
                let cy = 33.0;
                let mut d = circle(x, y, cx, cy, 5.5);
                for k in 0..5 {
                    let angle =
                        -std::f32::consts::FRAC_PI_2 + (k as f32) * std::f32::consts::TAU / 5.0;
                    let tip = (cx + angle.cos() * 14.5, cy + angle.sin() * 14.5);
                    d = d.min(segment(x, y, (cx, cy), tip, 2.8));
                }
                d
            };
            c.fill_soft(
                |x, y| star(x, y - 1.2),
                |_, _| alpha(hex(0x78350F), 0.55),
                1.4,
            );
            c.fill(star, |_, y| vgrad(y, 18.0, 48.0, WHITE, hex(0xFFFBEB)));
        }
        Icon::Queue => {
            // 3D 擬物化鈷藍立體徽章＋三列傳輸佇列條與右下角綠色傳輸箭頭，用於背景作業佇列。
            let badge = |x: f32, y: f32| rbox(x, y, 8.0, 10.0, 56.0, 54.0, 10.0);
            c.fill_soft(|x, y| badge(x, y - 2.2), |_, _| alpha(BLACK, 0.42), 2.4);
            c.fill(badge, |_, y| {
                vgrad(y, 10.0, 54.0, hex(0x5BB3FF), hex(0x1D5FB8))
            });
            c.stroke(badge, 1.4, alpha(hex(0x0E3A78), 0.92));
            gloss(c, badge, 10.0, 30.0, 0.42);

            // 三條佇列任務橫條（第一條最長表示進行中，其餘兩條表示排隊項目）。
            let bar1 = |x: f32, y: f32| rbox(x, y, 16.0, 19.0, 48.0, 25.0, 2.5);
            let bar2 = |x: f32, y: f32| rbox(x, y, 16.0, 29.0, 42.0, 35.0, 2.5);
            let bar3 = |x: f32, y: f32| rbox(x, y, 16.0, 39.0, 34.0, 45.0, 2.5);
            c.fill(bar1, |_, _| WHITE);
            c.fill(bar2, |_, _| alpha(WHITE, 0.88));
            c.fill(bar3, |_, _| alpha(WHITE, 0.74));

            // 右下角綠色圓形背景與右箭頭，象徵背景傳輸執行中。
            let dot = |x: f32, y: f32| circle(x, y, 47.0, 45.0, 11.0);
            c.fill_soft(|x, y| dot(x, y - 1.4), |_, _| alpha(BLACK, 0.45), 1.6);
            c.fill(dot, |_, y| {
                vgrad(y, 34.0, 56.0, hex(0x6EE787), hex(0x16803C))
            });
            c.stroke(dot, 1.2, alpha(hex(0x0B4F24), 0.92));
            let arrow = |x: f32, y: f32| {
                let shaft = segment(x, y, (41.5, 45.0), (51.5, 45.0), 1.8);
                let top = segment(x, y, (47.5, 40.5), (52.0, 45.0), 1.7);
                let bot = segment(x, y, (47.5, 49.5), (52.0, 45.0), 1.7);
                shaft.min(top).min(bot)
            };
            c.fill(arrow, |_, _| WHITE);
        }
        Icon::Remote => {
            // 3D 擬物化玻璃地球儀＋下方金屬網路連線底座，用於 FTP / FTPS / SFTP 遠端連線。
            let globe = |x: f32, y: f32| circle(x, y, 32.0, 27.0, 19.0);
            c.fill_soft(|x, y| globe(x, y - 2.0), |_, _| alpha(BLACK, 0.42), 2.2);
            c.fill(globe, |x, y| {
                let dx = (x - 26.0) / 24.0;
                let dy = (y - 20.0) / 24.0;
                let t = (dx * dx + dy * dy).sqrt().clamp(0.0, 1.0);
                vgrad(t, 0.0, 1.0, hex(0x69D2FF), hex(0x0E4E9A))
            });
            // 地球經緯線（限於球體內部）。
            let grid = |x: f32, y: f32| {
                let inside = globe(x, y);
                let eq = (y - 27.0).abs() - 1.1;
                let lat1 = (y - 18.5).abs() - 0.9;
                let lat2 = (y - 35.5).abs() - 0.9;
                let mer0 = (x - 32.0).abs() - 1.1;
                let rx = (x - 32.0) / 9.5;
                let ry = (y - 27.0) / 18.5;
                let ell = ((rx * rx + ry * ry).sqrt() - 1.0).abs() * 9.5 - 1.0;
                let lines = eq.min(lat1).min(lat2).min(mer0).min(ell);
                inside.max(lines)
            };
            c.fill(grid, |_, _| alpha(WHITE, 0.62));
            c.stroke(globe, 1.4, alpha(hex(0x0B336B), 0.92));
            gloss(c, globe, 8.0, 26.0, 0.45);

            // 下方金屬底座與網路連線條。
            let stem = |x: f32, y: f32| rbox(x, y, 29.0, 45.0, 35.0, 53.0, 1.2);
            let bar = |x: f32, y: f32| rbox(x, y, 13.0, 51.0, 51.0, 56.5, 2.5);
            let node = |x: f32, y: f32| rbox(x, y, 25.0, 49.5, 39.0, 58.0, 3.0);
            c.fill(stem, |_, y| {
                vgrad(y, 45.0, 53.0, hex(0xCFD7E2), hex(0x697687))
            });
            c.fill(bar, |_, y| {
                vgrad(y, 51.0, 56.5, hex(0xE2E8F0), hex(0x748192))
            });
            c.stroke(bar, 1.0, alpha(hex(0x3B4552), 0.9));
            c.fill(node, |_, y| {
                vgrad(y, 49.5, 58.0, hex(0x5EE87C), hex(0x16803C))
            });
            c.stroke(node, 1.1, alpha(hex(0x0B4F24), 0.92));
        }
        Icon::Terminal => {
            // 金屬外框＋深色玻璃螢幕，裡面是綠色提示符號與游標底線。
            let frame = |x: f32, y: f32| rbox(x, y, 5.0, 9.0, 59.0, 55.0, 7.0);
            let screen = |x: f32, y: f32| rbox(x, y, 9.0, 13.0, 55.0, 51.0, 4.0);
            c.fill_soft(|x, y| frame(x, y - 2.2), |_, _| alpha(BLACK, 0.42), 2.4);
            c.fill(frame, |_, y| {
                vgrad(y, 9.0, 55.0, hex(0xF1F4F8), hex(0x8490A0))
            });
            c.stroke(frame, 1.2, alpha(hex(0x3B4552), 0.92));
            c.fill(screen, |_, y| {
                vgrad(y, 13.0, 51.0, hex(0x3A4656), hex(0x0B1017))
            });
            c.stroke(screen, 1.0, alpha(BLACK, 0.8));
            let prompt = |x: f32, y: f32| {
                segment(x, y, (17.0, 23.0), (26.0, 31.0), 2.2)
                    .min(segment(x, y, (26.0, 31.0), (17.0, 39.0), 2.2))
                    .min(segment(x, y, (31.0, 40.0), (43.0, 40.0), 2.0))
            };
            c.fill(prompt, |_, _| hex(0x7CF29A));
            gloss(c, screen, 13.0, 30.0, 0.3);
        }
        _ => {}
    }
}

/// App 圖示（舊版程式化 SDF 備援）：深藍玻璃質感的圓角方塊，裡面是兩個並排的檔案面板。
#[allow(dead_code)]
fn render_app_icon(size: usize) -> Canvas {
    let mut c = Canvas::new(size, 64.0);
    let base = |x: f32, y: f32| rbox(x, y, 3.0, 3.0, 61.0, 61.0, 13.0);
    c.fill_soft(
        |x, y| rbox(x, y, 4.0, 5.0, 60.0, 63.0, 13.0),
        |_, _| alpha(BLACK, 0.45),
        2.0,
    );
    c.fill(base, |_, y| {
        vgrad(y, 3.0, 61.0, hex(0x4A7FD0), hex(0x0F2550))
    });
    for (x0, x1, selected_row) in [(9.0, 31.0, 2), (33.0, 55.0, 4)] {
        let panel = move |x: f32, y: f32| rbox(x, y, x0, 13.0, x1, 53.0, 2.5);
        c.fill_soft(move |x, y| panel(x, y - 1.2), |_, _| alpha(BLACK, 0.5), 1.5);
        c.fill(panel, |_, y| vgrad(y, 13.0, 53.0, WHITE, hex(0xCBD5E3)));
        let title = move |x: f32, y: f32| panel(x, y).max(y - 19.0);
        c.fill(title, |_, y| {
            vgrad(y, 13.0, 19.0, hex(0xE6EBF2), hex(0xA9B5C6))
        });
        for row in 0..7 {
            let y = 23.0 + row as f32 * 4.2;
            if row == selected_row {
                c.fill(
                    move |x, yy| rbox(x, yy, x0 + 1.0, y - 1.8, x1 - 1.0, y + 1.8, 0.8),
                    |_, yy| vgrad(yy, y - 1.8, y + 1.8, hex(0xFFDA7A), hex(0xE09A22)),
                );
            }
            // 小資料夾 / 檔案標記與檔名線條
            let mark = if row < 3 {
                hex(0xE3A93F)
            } else {
                hex(0x8D9AAD)
            };
            c.fill(
                move |x, yy| rbox(x, yy, x0 + 2.0, y - 1.1, x0 + 4.2, y + 1.1, 0.4),
                |_, _| mark,
            );
            let len = [12.0, 9.0, 14.0, 10.0, 13.0, 8.0, 11.0][row];
            c.fill(
                move |x, yy| segment(x, yy, (x0 + 6.0, y), (x0 + 6.0 + len, y), 0.6),
                |_, _| alpha(hex(0x44526A), 0.85),
            );
        }
        c.stroke(panel, 0.6, alpha(hex(0x081833), 0.8));
    }
    // 經典的上半部玻璃光澤：大圓與底座交集。
    c.fill(
        |x, y| base(x, y).max(circle(x, y, 32.0, -38.0, 68.0)),
        |_, y| vgrad(y, 3.0, 30.0, alpha(WHITE, 0.42), alpha(WHITE, 0.08)),
    );
    c.stroke(base, 1.0, alpha(hex(0x06142E), 0.9));
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_extensions_to_icons() {
        assert_eq!(icon_for_extension("PNG"), Icon::Image);
        assert_eq!(icon_for_extension("rs"), Icon::Code);
        assert_eq!(icon_for_extension("zip"), Icon::Archive);
        assert_eq!(icon_for_extension("weird"), Icon::File);
    }

    #[test]
    fn renders_every_icon_with_visible_pixels() {
        for icon in Icon::ALL {
            let canvas = render_icon(icon, 32);
            let opaque = canvas.px.iter().filter(|p| p[3] > 0.5).count();
            assert!(opaque > 40, "{icon:?} drew too little");
            assert!(canvas.px.iter().all(|p| p.iter().all(|v| v.is_finite())));
        }
        let app = app_icon_rgba(64);
        assert_eq!(app.len(), 64 * 64 * 4);
        // 角落透明、中央不透明。
        assert_eq!(app[3], 0);
        assert_eq!(app[(32 * 64 + 32) * 4 + 3], 255);
    }

    #[test]
    fn embedded_icon_themes_and_app_icons_decode_cleanly() {
        for theme in IconTheme::ALL {
            for icon in THEMED_ICONS {
                let img = build_icon_image(theme, icon);
                assert!(img.width() >= 64 && img.height() >= 64);
                let visible = img.pixels().iter().filter(|p| p.a() > 20).count();
                assert!(
                    visible > 100,
                    "{theme:?}/{icon:?} has too few visible pixels"
                );
            }
        }
        for style in AppIconStyle::ALL {
            let rgba = app_icon_rgba_for(style, 64);
            assert_eq!(rgba.len(), 64 * 64 * 4);
            assert_eq!(
                rgba[3], 0,
                "{style:?} top-left corner should be transparent"
            );
            assert_eq!(
                rgba[(32 * 64 + 32) * 4 + 3],
                255,
                "{style:?} center should be opaque"
            );
        }
    }
}
