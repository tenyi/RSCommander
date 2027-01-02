//! Small, dependency-free persisted settings file (`rscommander.ini`).
//!
//! The format is intentionally simple `key=value` lines (UTF-8), stored next
//! to the executable when possible (portable, like Total Commander's INI).

use std::fs;
use std::path::{Path, PathBuf};

use super::archive::PackFormat;
use super::listing::{SortColumn, SortOrder};
use super::remote::{RemoteProfile, RemoteProtocol};
use super::rename::{RenamePreset, RenameRules};
use crate::i18n::Language;
use crate::keymap::{Command, KeymapPreset};

#[derive(Clone, Debug)]
pub struct TabConfig {
    pub path: String,
    pub sort_column: SortColumn,
    pub sort_order: SortOrder,
    pub filter: String,
    /// 分頁是否已鎖定（鎖定分頁不可被關閉，直到解鎖）。
    pub locked: bool,
}

/// 使用者自訂的工具列按鈕；命令列的代號見 [`super::platform::expand_command`]。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolbarCommand {
    pub title: String,
    pub command: String,
}

/// 檔名符合遮罩時使用的文字色。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameColor {
    /// 可用分號分隔多個，例如 `*.zip;*.7z`。
    pub mask: String,
    pub color: [u8; 3],
}

impl NameColor {
    /// 解析 `RRGGBB 遮罩`。
    fn parse(text: &str) -> Option<Self> {
        let (color, mask) = text.split_once(' ')?;
        let value = u32::from_str_radix(color, 16).ok()?;
        let [0, r, g, b] = value.to_be_bytes() else {
            return None;
        };
        let mask = mask.trim();
        (!mask.is_empty()).then(|| Self {
            mask: mask.to_string(),
            color: [r, g, b],
        })
    }
}

/// 目錄熱清單（Directory Hotlist）中的單一書籤項目。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HotlistItem {
    /// 書籤顯示名稱。
    pub title: String,
    /// 點選後作用中面板要切換的目錄路徑。
    pub path: String,
    /// 選填：同時切換對面面板的目錄路徑（留空則不動對面面板）。
    pub target_path: String,
}

impl Default for TabConfig {
    fn default() -> Self {
        Self {
            path: String::new(),
            sort_column: SortColumn::Name,
            sort_order: SortOrder::Ascending,
            filter: String::new(),
            locked: false,
        }
    }
}

/// 檔案面板檢視模式（每側面板可獨立切換）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ViewMode {
    /// 完整詳細模式：顯示檔名與所有啟用中的自訂欄位。
    #[default]
    Full,
    /// 精簡模式：僅顯示圖示與檔名，最大化清單寬度。
    Brief,
    /// 縮圖網格模式：以卡片與圖片縮圖呈現檔案。
    Thumbnails,
}

impl ViewMode {
    pub const ALL: [ViewMode; 3] = [ViewMode::Full, ViewMode::Brief, ViewMode::Thumbnails];

    pub fn code(self) -> &'static str {
        match self {
            ViewMode::Full => "full",
            ViewMode::Brief => "brief",
            ViewMode::Thumbnails => "thumbnails",
        }
    }

    pub fn from_code(code: &str) -> ViewMode {
        ViewMode::ALL
            .into_iter()
            .find(|m| m.code().eq_ignore_ascii_case(code.trim()))
            .unwrap_or_default()
    }

    /// 路徑列精簡徽章字元（F / B / T）。
    pub fn short_badge(self) -> &'static str {
        match self {
            ViewMode::Full => "F",
            ViewMode::Brief => "B",
            ViewMode::Thumbnails => "T",
        }
    }

    /// 循環至下一個檢視模式。
    pub fn next(self) -> ViewMode {
        match self {
            ViewMode::Full => ViewMode::Brief,
            ViewMode::Brief => ViewMode::Thumbnails,
            ViewMode::Thumbnails => ViewMode::Full,
        }
    }
}

/// 可自訂順序與寬度的附加欄位種類（`Name` 永遠固定在第一欄）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColumnKind {
    Ext,
    Size,
    Date,
    Attr,
}

impl ColumnKind {
    /// 預設欄位順序。
    pub const DEFAULT_ORDER: [ColumnKind; 4] = [
        ColumnKind::Ext,
        ColumnKind::Size,
        ColumnKind::Date,
        ColumnKind::Attr,
    ];

    pub fn code(self) -> &'static str {
        match self {
            ColumnKind::Ext => "ext",
            ColumnKind::Size => "size",
            ColumnKind::Date => "date",
            ColumnKind::Attr => "attr",
        }
    }

    pub fn from_code(code: &str) -> Option<ColumnKind> {
        match code.trim().to_ascii_lowercase().as_str() {
            "ext" => Some(ColumnKind::Ext),
            "size" => Some(ColumnKind::Size),
            "date" => Some(ColumnKind::Date),
            "attr" => Some(ColumnKind::Attr),
            _ => None,
        }
    }

    /// 解析以逗號分隔的欄位順序字串，自動去重並補齊漏列欄位。
    pub fn parse_order(text: &str) -> Vec<ColumnKind> {
        let mut out = Vec::with_capacity(4);
        for part in text.split(',') {
            if let Some(col) = Self::from_code(part)
                && !out.contains(&col)
            {
                out.push(col);
            }
        }
        for col in Self::DEFAULT_ORDER {
            if !out.contains(&col) {
                out.push(col);
            }
        }
        out
    }

    /// 序列化為以逗號分隔的穩定代碼字串。
    pub fn format_order(order: &[ColumnKind]) -> String {
        order.iter().map(|c| c.code()).collect::<Vec<_>>().join(",")
    }
}

/// 頂部工具列可自訂顯示／隱藏的按鈕識別。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolbarButton {
    Back,
    Forward,
    Help,
    Settings,
    Filter,
    SelectMask,
    Drive,
    Hotlist,
    QuickView,
    Find,
    Compare,
    Sync,
    CompareLists,
    HideSame,
    Checksum,
    Split,
    Queue,
    Remote,
    Terminal,
}

impl ToolbarButton {
    pub const ALL: [ToolbarButton; 19] = [
        ToolbarButton::Back,
        ToolbarButton::Forward,
        ToolbarButton::Help,
        ToolbarButton::Settings,
        ToolbarButton::Filter,
        ToolbarButton::SelectMask,
        ToolbarButton::Drive,
        ToolbarButton::Hotlist,
        ToolbarButton::QuickView,
        ToolbarButton::Find,
        ToolbarButton::Compare,
        ToolbarButton::Sync,
        ToolbarButton::CompareLists,
        ToolbarButton::HideSame,
        ToolbarButton::Checksum,
        ToolbarButton::Split,
        ToolbarButton::Queue,
        ToolbarButton::Remote,
        ToolbarButton::Terminal,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Self::Back => "back",
            Self::Forward => "forward",
            Self::Help => "help",
            Self::Settings => "settings",
            Self::Filter => "filter",
            Self::SelectMask => "select",
            Self::Drive => "drives",
            Self::Hotlist => "hotlist",
            Self::QuickView => "quick_view",
            Self::Find => "find",
            Self::Compare => "compare",
            Self::Sync => "sync",
            Self::CompareLists => "compare_lists",
            Self::HideSame => "hide_same",
            Self::Checksum => "checksum",
            Self::Split => "split",
            Self::Queue => "queue",
            Self::Remote => "remote",
            Self::Terminal => "terminal",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|b| b.code().eq_ignore_ascii_case(code.trim()))
    }

    pub fn parse_list(text: &str) -> Vec<Self> {
        let mut out = Vec::new();
        for part in text.split(',') {
            if let Some(btn) = Self::from_code(part)
                && !out.contains(&btn)
            {
                out.push(btn);
            }
        }
        out
    }

    pub fn format_list(list: &[Self]) -> String {
        list.iter().map(|b| b.code()).collect::<Vec<_>>().join(",")
    }
}

/// 底部功能鍵列可個別隱藏的項目，依畫面順序排列。
pub const BOTTOM_BUTTONS: [Command; 17] = [
    Command::Refresh,
    Command::View,
    Command::Edit,
    Command::Copy,
    Command::Move,
    Command::NewFolder,
    Command::Delete,
    Command::SelectAll,
    Command::DeselectAll,
    Command::InvertSelection,
    Command::CutFiles,
    Command::CopyFiles,
    Command::PasteFiles,
    Command::MultiRename,
    Command::Pack,
    Command::ToggleShowHidden,
    Command::ToggleDirsFirst,
];

/// 左右面板分割比例上下限與預設值。
pub const MIN_PANEL_SPLIT_RATIO: f32 = 0.2;
pub const MAX_PANEL_SPLIT_RATIO: f32 = 0.8;
pub const DEFAULT_PANEL_SPLIT_RATIO: f32 = 0.5;

/// 欄位寬度上下限與預設值（邏輯像素）。
pub const MIN_COL_WIDTH: f32 = 32.0;
pub const MAX_COL_WIDTH: f32 = 320.0;
pub const DEFAULT_COL_WIDTH_EXT: f32 = 54.0;
pub const DEFAULT_COL_WIDTH_SIZE: f32 = 88.0;
pub const DEFAULT_COL_WIDTH_DATE: f32 = 126.0;
pub const DEFAULT_COL_WIDTH_ATTR: f32 = 52.0;

/// 介面外觀：跟隨系統、固定淺色或固定深色。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    pub const ALL: [ThemeMode; 3] = [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark];

    pub fn code(self) -> &'static str {
        match self {
            ThemeMode::System => "system",
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        }
    }

    pub fn from_code(code: &str) -> ThemeMode {
        ThemeMode::ALL
            .into_iter()
            .find(|m| m.code().eq_ignore_ascii_case(code.trim()))
            .unwrap_or_default()
    }
}

/// 工具列與資料夾圖示風格（使用者可於設定中自由切換，預設為經典精品擬物風 C）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum IconTheme {
    /// 風格 C：經典精品擬物風（拉絲金屬與玻璃質感，預設）
    #[default]
    CraftedSkeuo,
    /// 風格 A：現代 macOS 3D 玻璃立體風
    MacOs3D,
    /// 風格 B：現代開發者雙色微光風
    ModernDuotone,
    /// 內建經典：程式化 SDF 繪製風格
    Classic,
}

impl IconTheme {
    pub const ALL: [IconTheme; 4] = [
        IconTheme::CraftedSkeuo,
        IconTheme::MacOs3D,
        IconTheme::ModernDuotone,
        IconTheme::Classic,
    ];

    /// 供 `rscommander.ini` 儲存的識別碼。
    pub fn code(self) -> &'static str {
        match self {
            IconTheme::CraftedSkeuo => "crafted_skeuo",
            IconTheme::MacOs3D => "macos_3d",
            IconTheme::ModernDuotone => "modern_duotone",
            IconTheme::Classic => "classic",
        }
    }

    /// 由設定檔字串還原圖示風格，未知值回退為預設。
    pub fn from_code(code: &str) -> IconTheme {
        IconTheme::ALL
            .into_iter()
            .find(|m| m.code().eq_ignore_ascii_case(code.trim()))
            .unwrap_or_default()
    }
}

/// 應用程式圖示樣式（預設為 Rust 暖橘銅／深石板藍活頁索引資料夾 `TabsRust`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AppIconStyle {
    /// Rust 暖橘銅／深石板藍：光暗雙面清單
    SplitSlate,
    /// Rust 暖橘銅／深石板藍：雙頁書扉
    FolioRust,
    /// Rust 暖橘銅／深石板藍：錯位毛玻璃卡
    GlassRust,
    /// Rust 暖橘銅／深石板藍：雙色折帶
    RibbonRust,
    /// Rust 暖橘銅／深石板藍：活頁索引資料夾（預設）
    #[default]
    TabsRust,
    /// Rust 暖橘銅／深石板藍：指揮官星芒
    StarRust,
    /// 冷藍青系：光暗雙面清單
    SplitBlue,
    /// 冷藍青系：雙頁書扉
    FolioBlue,
    /// 冷藍青系：錯位毛玻璃卡
    GlassBlue,
    /// 冷藍青系：雙色折帶
    RibbonBlue,
    /// 冷藍青系：活頁索引資料夾
    TabsBlue,
    /// 冷藍青系：指揮官星芒
    StarBlue,
    /// 經典 Option 2：深槍灰鈦金屬框＋Rust 銅橘色雙面板
    RustCopper,
    /// 經典 Option 1：深海藍金屬底＋琥珀金／鋼藍雙面板
    DualPane,
    /// 經典 Option 3：拉絲鋁合金框＋雙金色資料夾與藍寶石羅盤
    ClassicCompass,
    /// 經典 Option 4：藍紫毛玻璃＋懸浮雙欄卡片
    LiquidGlass,
}

impl AppIconStyle {
    pub const RUST_SERIES: [AppIconStyle; 6] = [
        AppIconStyle::SplitSlate,
        AppIconStyle::FolioRust,
        AppIconStyle::GlassRust,
        AppIconStyle::RibbonRust,
        AppIconStyle::TabsRust,
        AppIconStyle::StarRust,
    ];

    pub const BLUE_SERIES: [AppIconStyle; 6] = [
        AppIconStyle::SplitBlue,
        AppIconStyle::FolioBlue,
        AppIconStyle::GlassBlue,
        AppIconStyle::RibbonBlue,
        AppIconStyle::TabsBlue,
        AppIconStyle::StarBlue,
    ];

    pub const CLASSIC_SERIES: [AppIconStyle; 4] = [
        AppIconStyle::RustCopper,
        AppIconStyle::DualPane,
        AppIconStyle::ClassicCompass,
        AppIconStyle::LiquidGlass,
    ];

    pub const ALL: [AppIconStyle; 16] = [
        AppIconStyle::SplitSlate,
        AppIconStyle::FolioRust,
        AppIconStyle::GlassRust,
        AppIconStyle::RibbonRust,
        AppIconStyle::TabsRust,
        AppIconStyle::StarRust,
        AppIconStyle::SplitBlue,
        AppIconStyle::FolioBlue,
        AppIconStyle::GlassBlue,
        AppIconStyle::RibbonBlue,
        AppIconStyle::TabsBlue,
        AppIconStyle::StarBlue,
        AppIconStyle::RustCopper,
        AppIconStyle::DualPane,
        AppIconStyle::ClassicCompass,
        AppIconStyle::LiquidGlass,
    ];

    /// 供 `rscommander.ini` 與打包腳本使用的識別碼。
    pub fn code(self) -> &'static str {
        match self {
            AppIconStyle::SplitSlate => "split_slate",
            AppIconStyle::FolioRust => "folio_rust",
            AppIconStyle::GlassRust => "glass_rust",
            AppIconStyle::RibbonRust => "ribbon_rust",
            AppIconStyle::TabsRust => "tabs_rust",
            AppIconStyle::StarRust => "star_rust",
            AppIconStyle::SplitBlue => "split_blue",
            AppIconStyle::FolioBlue => "folio_blue",
            AppIconStyle::GlassBlue => "glass_blue",
            AppIconStyle::RibbonBlue => "ribbon_blue",
            AppIconStyle::TabsBlue => "tabs_blue",
            AppIconStyle::StarBlue => "star_blue",
            AppIconStyle::RustCopper => "rust_copper",
            AppIconStyle::DualPane => "dual_pane",
            AppIconStyle::ClassicCompass => "classic_compass",
            AppIconStyle::LiquidGlass => "liquid_glass",
        }
    }

    /// 由設定檔或命令列參數還原應用程式圖示樣式，未知值回退為預設。
    pub fn from_code(code: &str) -> AppIconStyle {
        AppIconStyle::ALL
            .into_iter()
            .find(|m| m.code().eq_ignore_ascii_case(code.trim()))
            .unwrap_or_default()
    }
}

/// 檔案大小顯示格式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SizeFormat {
    /// 精確位元組（含千分位逗號，例如 `1,234,567`）。
    #[default]
    Exact,
    /// 自動單位（例如 `1.2 MB`）。
    Auto,
    /// 固定以 KB 顯示（例如 `1,206 KB`）。
    Kilobytes,
}

impl SizeFormat {
    pub const ALL: [SizeFormat; 3] = [SizeFormat::Exact, SizeFormat::Auto, SizeFormat::Kilobytes];

    pub fn code(self) -> &'static str {
        match self {
            SizeFormat::Exact => "exact",
            SizeFormat::Auto => "auto",
            SizeFormat::Kilobytes => "kb",
        }
    }

    pub fn from_code(code: &str) -> SizeFormat {
        SizeFormat::ALL
            .into_iter()
            .find(|m| m.code().eq_ignore_ascii_case(code.trim()))
            .unwrap_or_default()
    }
}

/// 日期時間顯示格式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DateFormat {
    /// 標準格式：`YYYY-MM-DD HH:MM`。
    #[default]
    Standard,
    /// 含秒數：`YYYY-MM-DD HH:MM:SS`。
    WithSeconds,
    /// 僅日期：`YYYY-MM-DD`。
    DateOnly,
}

impl DateFormat {
    pub const ALL: [DateFormat; 3] = [
        DateFormat::Standard,
        DateFormat::WithSeconds,
        DateFormat::DateOnly,
    ];

    pub fn code(self) -> &'static str {
        match self {
            DateFormat::Standard => "standard",
            DateFormat::WithSeconds => "seconds",
            DateFormat::DateOnly => "date_only",
        }
    }

    pub fn from_code(code: &str) -> DateFormat {
        DateFormat::ALL
            .into_iter()
            .find(|m| m.code().eq_ignore_ascii_case(code.trim()))
            .unwrap_or_default()
    }
}

/// 檔案清單列高密度。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RowDensity {
    /// 緊湊（較多列同時可見）。
    Compact,
    /// 標準（預設）。
    #[default]
    Normal,
    /// 寬鬆（較好點擊與閱讀）。
    Comfortable,
}

impl RowDensity {
    pub const ALL: [RowDensity; 3] = [
        RowDensity::Compact,
        RowDensity::Normal,
        RowDensity::Comfortable,
    ];

    pub fn code(self) -> &'static str {
        match self {
            RowDensity::Compact => "compact",
            RowDensity::Normal => "normal",
            RowDensity::Comfortable => "comfortable",
        }
    }

    pub fn from_code(code: &str) -> RowDensity {
        RowDensity::ALL
            .into_iter()
            .find(|m| m.code().eq_ignore_ascii_case(code.trim()))
            .unwrap_or_default()
    }

    /// 對應表格每列高度（邏輯像素）。
    pub fn row_height(self) -> f32 {
        match self {
            RowDensity::Compact => 20.0,
            RowDensity::Normal => 24.0,
            RowDensity::Comfortable => 30.0,
        }
    }
}

/// 複製／移動遇到同名檔案時的預設處理方式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DefaultConflictPolicy {
    /// 每次詢問（顯示衝突清單讓使用者決定）。
    #[default]
    Ask,
    /// 直接覆寫目標檔案。
    Overwrite,
    /// 略過已存在的檔案。
    Skip,
}

impl DefaultConflictPolicy {
    pub const ALL: [DefaultConflictPolicy; 3] = [
        DefaultConflictPolicy::Ask,
        DefaultConflictPolicy::Overwrite,
        DefaultConflictPolicy::Skip,
    ];

    pub fn code(self) -> &'static str {
        match self {
            DefaultConflictPolicy::Ask => "ask",
            DefaultConflictPolicy::Overwrite => "overwrite",
            DefaultConflictPolicy::Skip => "skip",
        }
    }

    pub fn from_code(code: &str) -> DefaultConflictPolicy {
        DefaultConflictPolicy::ALL
            .into_iter()
            .find(|m| m.code().eq_ignore_ascii_case(code.trim()))
            .unwrap_or_default()
    }
}

/// 雙擊／按 Enter 開啟壓縮檔的行為。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ArchiveOpenAction {
    /// 像資料夾一樣進入瀏覽（預設）。
    #[default]
    Browse,
    /// 跳出解壓縮對話框。
    Extract,
    /// 交由系統預設程式開啟。
    SystemOpen,
}

impl ArchiveOpenAction {
    pub const ALL: [ArchiveOpenAction; 3] = [
        ArchiveOpenAction::Browse,
        ArchiveOpenAction::Extract,
        ArchiveOpenAction::SystemOpen,
    ];

    pub fn code(self) -> &'static str {
        match self {
            ArchiveOpenAction::Browse => "browse",
            ArchiveOpenAction::Extract => "extract",
            ArchiveOpenAction::SystemOpen => "system_open",
        }
    }

    pub fn from_code(code: &str) -> ArchiveOpenAction {
        ArchiveOpenAction::ALL
            .into_iter()
            .find(|m| m.code().eq_ignore_ascii_case(code.trim()))
            .unwrap_or_default()
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub show_hidden: bool,
    pub dirs_first: bool,
    /// 資料夾永遠依名稱排序（不隨目前排序欄位變化）。
    pub dirs_sort_by_name: bool,
    /// 啟用自然排序（`file2` 排在 `file10` 之前）。
    pub natural_sort: bool,
    pub left_tabs: Vec<TabConfig>,
    pub right_tabs: Vec<TabConfig>,
    pub left_active: usize,
    pub right_active: usize,
    pub command_history: Vec<String>,
    /// 指令歷史記錄上限（10..=500）。
    pub command_history_limit: usize,
    pub window_width: f32,
    pub window_height: f32,
    /// 啟動時是否還原上次開啟的分頁與路徑。
    pub restore_tabs_on_startup: bool,
    /// 未還原分頁時的左面板預設起始目錄（空字串＝系統預設）。
    pub default_left_path: String,
    /// 未還原分頁時的右面板預設起始目錄（空字串＝系統預設）。
    pub default_right_path: String,
    /// 結束時是否自動儲存視窗大小與分頁狀態。
    pub save_on_exit: bool,
    /// 啟動時是否自動檢查線上更新（關閉 `update-check` feature 時保留欄位以免遺失設定）。
    pub auto_check_updates: bool,
    /// macOS / Linux 安裝更新時是否在背景執行（維持主程式開啟，完成後再由使用者決定重啟）；
    /// 預設 `false`，與 Windows 一致：先關閉舊主程式，安裝完成後自動重啟新版。
    pub update_in_background: bool,
    /// 上次成功檢查更新的 Unix 時間戳（秒）；0 代表尚未檢查。
    pub last_update_check: u64,
    /// 使用者選擇略過的版本標籤（例如 `v0.15.0`）。
    pub skipped_update: String,
    /// 是否顯示上方工具列。
    pub show_toolbar: bool,
    /// 是否顯示視窗內選單列（macOS 由原生選單列取代，不受此設定影響）。
    pub show_menubar: bool,
    /// 是否在系統匣（macOS 選單列圖示 / Linux 狀態列圖示）顯示圖示。
    pub show_tray_icon: bool,
    /// 各面板是否列出所有磁碟機按鈕；否則只顯示一顆下拉按鈕。
    pub show_drive_bar: bool,
    /// 是否顯示底部命令列。
    pub show_command_line: bool,
    /// 是否顯示底部功能鍵列。
    pub show_function_bar: bool,
    /// 僅單一分頁時是否隱藏分頁列。
    pub hide_single_tab: bool,
    /// 是否在分頁右側顯示 × 關閉鈕。
    pub show_tab_close: bool,
    /// 檔案大小顯示格式。
    pub size_format: SizeFormat,
    /// 日期時間顯示格式。
    pub date_format: DateFormat,
    /// 顯示副檔名欄位。
    pub show_col_ext: bool,
    /// 顯示大小欄位。
    pub show_col_size: bool,
    /// 顯示日期欄位。
    pub show_col_date: bool,
    /// 顯示屬性欄位。
    pub show_col_attr: bool,
    /// 自訂欄位顯示順序（預設 Ext, Size, Date, Attr）。
    pub column_order: Vec<ColumnKind>,
    /// 各附加欄位的自訂寬度（邏輯像素）。
    pub col_width_ext: f32,
    pub col_width_size: f32,
    pub col_width_date: f32,
    pub col_width_attr: f32,
    /// 左／右面板各自的檢視模式（Full / Brief / Thumbnails）。
    pub left_view_mode: ViewMode,
    pub right_view_mode: ViewMode,
    /// 左右面板寬度分割比例（0.2..=0.8，預設 0.5）。
    pub panel_split_ratio: f32,
    /// 使用者於頂部工具列中隱藏的按鈕清單（預設空＝全部顯示）。
    pub hidden_toolbar_buttons: Vec<ToolbarButton>,
    /// 使用者於底部功能鍵列中隱藏的項目（預設空＝全部顯示）。
    pub hidden_bottom_buttons: Vec<Command>,
    /// 檔案清單列高密度。
    pub row_density: RowDensity,
    /// 使用者選擇的字型家族名稱；空字串代表使用內建字型。
    pub font_family: String,
    /// 字型大小（點）。
    pub font_size: f32,
    /// 是否使用所選家族的粗體字重。
    pub font_bold: bool,
    /// 是否使用所選家族的斜體字型。
    pub font_italic: bool,
    /// 面板背景色（hex，例如 `ececec`）；空字串代表使用預設色。
    pub panel_bg: String,
    /// 一般文字色（hex）；空字串代表使用預設色。
    pub text_color: String,
    /// 游標／選取高亮色（hex）；空字串代表使用預設色。
    pub selection_color: String,
    /// 淺色外觀的標記檔案文字色（hex）；空字串代表使用預設紅色。
    pub marked_color: String,
    /// 深色外觀的面板背景色（hex）；空字串代表使用預設色。
    pub dark_panel_bg: String,
    /// 深色外觀的文字色（hex）。
    pub dark_text_color: String,
    /// 深色外觀的選取高亮色（hex）。
    pub dark_selection_color: String,
    /// 深色外觀的標記檔案文字色（hex）；空字串代表使用預設紅色。
    pub dark_marked_color: String,
    /// 是否顯示交錯列背景色（斑馬紋）。
    pub striped_rows: bool,
    /// 檔案清單是否顯示檔案／資料夾圖示。
    pub show_file_icons: bool,
    /// 介面外觀（跟隨系統 / 淺色 / 深色）。
    pub theme: ThemeMode,
    /// 工具列與資料夾圖示風格。
    pub icon_theme: IconTheme,
    /// 應用程式視窗／Dock 圖示樣式。
    pub app_icon: AppIconStyle,
    /// 介面語言。
    pub language: Language,
    /// 刪除預設是否移至垃圾桶／回收筒（false 則預設永久刪除）。
    pub delete_to_trash: bool,
    /// 刪除（移至垃圾桶）前是否顯示確認對話框；永久刪除一律確認以防呆。
    pub confirm_delete: bool,
    /// 複製／移動遇到同名檔時的預設處理方式。
    pub default_conflict_policy: DefaultConflictPolicy,
    /// F5/F6 複製／移動前是否顯示確認對話框。
    pub confirm_transfer: bool,
    /// 複製後是否重新讀取目標並比對內容。
    pub verify_copies: bool,
    /// 是否啟用單擊開啟資料夾／檔案（預設雙擊）。
    pub single_click_open: bool,
    /// 是否啟用慢點兩下就地編輯檔名（點擊已選中列的檔名後進入就地編輯；單擊開啟時自動停用）。
    pub slow_click_rename: bool,
    /// Total Commander 滑鼠模式：右鍵標記／取消選取項目。
    pub right_click_select: bool,
    /// 左鍵單擊其他項目時清除現有多選（現代檔案管理員模式）。
    pub left_click_clears_selection: bool,
    /// F4 使用內建編輯器；關閉時改用 `external_editor`。
    pub builtin_editor: bool,
    /// 自訂外部編輯器命令列（空字串＝系統預設，可用 `%1` 代表檔案路徑）。
    pub external_editor: String,
    /// Compare by content 使用內建比對視窗；關閉時改用 `external_compare`。
    pub builtin_compare: bool,
    /// 外部比對工具命令列（`%1` 代表左側檔案、`%2` 代表右側檔案）。
    pub external_compare: String,
    /// 自訂外部終端機命令列（空字串＝系統預設，可用 `%d` 代表目錄路徑）。
    pub external_terminal: String,
    /// F3 檢視器與 Quick View 是否預設自動換行。
    pub viewer_word_wrap: bool,
    /// 檢視器等寬字型大小覆寫（0.0 代表跟隨介面字型）。
    pub viewer_font_size: f32,
    /// 檢視器 Tab 展開寬度（2 / 4 / 8）。
    pub viewer_tab_width: usize,
    /// Quick View 是否啟用 Markdown 與 Mermaid 圖表預覽。
    pub quick_view_markdown: bool,
    /// Quick View 是否預設在獨立視窗開啟；false 為顯示在另一個面板。
    pub quick_view_window: bool,
    /// 檢視器文字預覽檔案大小上限（MB，1..=64）。
    pub viewer_max_mb: usize,
    /// 封存（Pack）對話框預設封存格式。
    pub default_pack_format: PackFormat,
    /// 封存（Pack）對話框預設是否啟用壓縮；false 為僅儲存（Store）或最低等級。
    pub zip_compress_default: bool,
    /// 雙擊／Enter 開啟壓縮檔的行為。
    pub archive_open_action: ArchiveOpenAction,
    /// 解壓縮預設是否建立與壓縮檔同名的子資料夾。
    pub extract_to_subfolder: bool,
    /// 外部 `rar` 執行檔路徑（壓縮／加密用，留空則自動偵測）。
    pub rar_path: String,
    /// 外部 `unrar` 執行檔路徑（瀏覽／解壓用，留空則自動偵測）。
    pub unrar_path: String,
    /// 瀏覽與解壓 RAR 改用外部 `unrar`/`rar`；false 為內建。
    pub external_rar: bool,
    /// 快速鍵預設配置方案（Total Commander 或 macOS）。
    pub keymap_preset: KeymapPreset,
    /// 自訂快速鍵：(指令識別字, 以空白分隔的按鍵)，只含與目前方案預設不同的指令。
    pub shortcuts: Vec<(String, String)>,
    /// 目錄熱清單（常用資料夾書籤）。
    pub hotlist: Vec<HotlistItem>,
    /// 自訂工具列按鈕。
    pub toolbar_commands: Vec<ToolbarCommand>,
    /// 多重改名的規則預設組。
    pub rename_presets: Vec<RenamePreset>,
    /// 依檔名遮罩設定的文字色，依序比對，第一個符合者生效。
    pub name_colors: Vec<NameColor>,
    /// 遠端連線設定清單（FTP / FTPS / SFTP；絕不包含密碼）。
    pub remote_profiles: Vec<RemoteProfile>,
}

/// 主視窗預設、最小與最大邏輯尺寸（點）。
pub const DEFAULT_WINDOW_WIDTH: f32 = 1200.0;
pub const DEFAULT_WINDOW_HEIGHT: f32 = 760.0;
pub const MIN_WINDOW_WIDTH: f32 = 760.0;
pub const MIN_WINDOW_HEIGHT: f32 = 480.0;
pub const MAX_WINDOW_SIZE: f32 = 10000.0;

/// 字型大小下限：太小會難以閱讀。
pub const MIN_FONT_SIZE: f32 = 6.0;
/// 字型大小上限。
pub const MAX_FONT_SIZE: f32 = 48.0;
/// 未設定時使用的預設字型大小。
pub const DEFAULT_FONT_SIZE: f32 = 13.0;
/// 指令歷史記錄上限範圍與預設值。
pub const MIN_HISTORY_LIMIT: usize = 10;
pub const MAX_HISTORY_LIMIT: usize = 500;
pub const DEFAULT_HISTORY_LIMIT: usize = 50;
/// 檢視器文字預覽上限（MB）範圍與預設值。
pub const MIN_VIEWER_MAX_MB: usize = 1;
pub const MAX_VIEWER_MAX_MB: usize = 64;
pub const DEFAULT_VIEWER_MAX_MB: usize = 2;

impl Default for Config {
    fn default() -> Self {
        Self {
            show_hidden: true,
            dirs_first: true,
            dirs_sort_by_name: false,
            natural_sort: false,
            left_tabs: Vec::new(),
            right_tabs: Vec::new(),
            left_active: 0,
            right_active: 0,
            command_history: Vec::new(),
            command_history_limit: DEFAULT_HISTORY_LIMIT,
            window_width: DEFAULT_WINDOW_WIDTH,
            window_height: DEFAULT_WINDOW_HEIGHT,
            restore_tabs_on_startup: true,
            default_left_path: String::new(),
            default_right_path: String::new(),
            save_on_exit: true,
            auto_check_updates: true,
            update_in_background: false,
            last_update_check: 0,
            skipped_update: String::new(),
            show_toolbar: true,
            show_menubar: true,
            show_tray_icon: true,
            show_drive_bar: false,
            show_command_line: true,
            show_function_bar: true,
            hide_single_tab: false,
            show_tab_close: false,
            size_format: SizeFormat::default(),
            date_format: DateFormat::default(),
            show_col_ext: true,
            show_col_size: true,
            show_col_date: true,
            show_col_attr: true,
            column_order: ColumnKind::DEFAULT_ORDER.to_vec(),
            col_width_ext: DEFAULT_COL_WIDTH_EXT,
            col_width_size: DEFAULT_COL_WIDTH_SIZE,
            col_width_date: DEFAULT_COL_WIDTH_DATE,
            col_width_attr: DEFAULT_COL_WIDTH_ATTR,
            left_view_mode: ViewMode::default(),
            right_view_mode: ViewMode::default(),
            panel_split_ratio: DEFAULT_PANEL_SPLIT_RATIO,
            hidden_toolbar_buttons: Vec::new(),
            hidden_bottom_buttons: Vec::new(),
            row_density: RowDensity::default(),
            font_family: String::new(),
            font_size: DEFAULT_FONT_SIZE,
            font_bold: false,
            font_italic: false,
            panel_bg: String::new(),
            text_color: String::new(),
            selection_color: String::new(),
            marked_color: String::new(),
            dark_panel_bg: String::new(),
            dark_text_color: String::new(),
            dark_selection_color: String::new(),
            dark_marked_color: String::new(),
            striped_rows: true,
            show_file_icons: true,
            theme: ThemeMode::default(),
            icon_theme: IconTheme::default(),
            app_icon: AppIconStyle::default(),
            language: Language::default(),
            delete_to_trash: true,
            confirm_delete: true,
            default_conflict_policy: DefaultConflictPolicy::default(),
            confirm_transfer: true,
            verify_copies: false,
            single_click_open: false,
            slow_click_rename: true,
            right_click_select: false,
            left_click_clears_selection: false,
            builtin_editor: true,
            external_editor: String::new(),
            builtin_compare: true,
            external_compare: String::new(),
            external_terminal: String::new(),
            viewer_word_wrap: false,
            viewer_font_size: 0.0,
            viewer_tab_width: 4,
            quick_view_markdown: true,
            quick_view_window: false,
            viewer_max_mb: DEFAULT_VIEWER_MAX_MB,
            default_pack_format: PackFormat::default(),
            zip_compress_default: true,
            archive_open_action: ArchiveOpenAction::default(),
            extract_to_subfolder: false,
            rar_path: String::new(),
            unrar_path: String::new(),
            external_rar: false,
            keymap_preset: KeymapPreset::default(),
            shortcuts: Vec::new(),
            hotlist: Vec::new(),
            toolbar_commands: Vec::new(),
            rename_presets: Vec::new(),
            name_colors: Vec::new(),
            remote_profiles: Vec::new(),
        }
    }
}

pub fn sort_column_key(col: SortColumn) -> &'static str {
    match col {
        SortColumn::Name => "name",
        SortColumn::Ext => "ext",
        SortColumn::Size => "size",
        SortColumn::Date => "date",
    }
}

pub fn sort_column_from_key(key: &str) -> SortColumn {
    match key.trim().to_lowercase().as_str() {
        "ext" => SortColumn::Ext,
        "size" => SortColumn::Size,
        "date" => SortColumn::Date,
        _ => SortColumn::Name,
    }
}

pub fn sort_order_key(order: SortOrder) -> &'static str {
    match order {
        SortOrder::Ascending => "asc",
        SortOrder::Descending => "desc",
    }
}

pub fn sort_order_from_key(key: &str) -> SortOrder {
    match key.trim().to_lowercase().as_str() {
        "desc" => SortOrder::Descending,
        _ => SortOrder::Ascending,
    }
}

fn encode_value(value: &str) -> String {
    // Line based format: escape newlines and backslashes rarely present in
    // Windows paths. '=' inside values is fine because we split on the first.
    value.replace('\r', "").replace('\n', " ")
}

/// 判斷執行檔是否位於 macOS `.app` 套件內部（`<Name>.app/Contents/MacOS/<bin>`）。
pub fn is_inside_macos_app_bundle(exe: &Path) -> bool {
    let Some(macos_dir) = exe.parent() else {
        return false;
    };
    if macos_dir.file_name().and_then(|n| n.to_str()) != Some("MacOS") {
        return false;
    }
    let Some(contents_dir) = macos_dir.parent() else {
        return false;
    };
    if contents_dir.file_name().and_then(|n| n.to_str()) != Some("Contents") {
        return false;
    }
    let Some(app_dir) = contents_dir.parent() else {
        return false;
    };
    app_dir
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("app"))
        .unwrap_or(false)
}

impl Config {
    /// 依執行檔路徑決定預設設定檔位置：
    /// - 一般情況（可攜式）：執行檔旁邊的 `rscommander.ini`。
    /// - macOS `.app` 打包啟動：改用 `user_path`（`~/Library/Application Support/RSCommander/rscommander.ini`），
    ///   避免寫入 `.app` 套件內部破壞簽章或遇到唯讀磁碟映像。
    pub fn default_path_for_exe(exe: Option<&Path>, user_path: Option<PathBuf>) -> PathBuf {
        if let Some(exe_path) = exe {
            if cfg!(target_os = "macos")
                && is_inside_macos_app_bundle(exe_path)
                && let Some(user) = user_path
            {
                return user;
            }
            if let Some(dir) = exe_path.parent() {
                return dir.join("rscommander.ini");
            }
        }
        PathBuf::from("rscommander.ini")
    }

    /// Default portable location: a file next to the running executable (or
    /// `Config::user_path()` when launched from inside a macOS `.app` bundle).
    pub fn default_path() -> PathBuf {
        let exe = std::env::current_exe().ok();
        Self::default_path_for_exe(exe.as_deref(), Self::user_path())
    }

    /// Fallback per-user location: `%APPDATA%\\RSCommander` on Windows,
    /// `~/Library/Application Support/RSCommander` on macOS and
    /// `$XDG_CONFIG_HOME/RSCommander` (or `~/.config/RSCommander`) elsewhere.
    pub fn user_path() -> Option<PathBuf> {
        let base = if cfg!(windows) {
            PathBuf::from(std::env::var_os("APPDATA")?)
        } else if cfg!(target_os = "macos") {
            PathBuf::from(std::env::var_os("HOME")?)
                .join("Library")
                .join("Application Support")
        } else if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            PathBuf::from(xdg)
        } else {
            PathBuf::from(std::env::var_os("HOME")?).join(".config")
        };
        Some(base.join("RSCommander").join("rscommander.ini"))
    }

    pub fn load(path: &Path) -> Config {
        Config::try_load(path).unwrap_or_default()
    }

    /// Load `path`; a missing file gives the defaults, while an unreadable
    /// or non-UTF-8 file is an error (so the caller does not overwrite it).
    pub fn try_load(path: &Path) -> std::io::Result<Config> {
        match fs::read_to_string(path) {
            Ok(text) => Ok(Config::parse(&text)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(err) => Err(err),
        }
    }

    pub fn load_first(path: &Path) -> Config {
        Config::try_load_first(path).unwrap_or_default()
    }

    /// 取得限制在合法範圍內的主視窗邏輯尺寸（點），供啟動建立視窗時套用。
    pub fn window_size(&self) -> [f32; 2] {
        let width = if self.window_width.is_finite() {
            self.window_width
        } else {
            DEFAULT_WINDOW_WIDTH
        };
        let height = if self.window_height.is_finite() {
            self.window_height
        } else {
            DEFAULT_WINDOW_HEIGHT
        };
        [
            width.clamp(MIN_WINDOW_WIDTH, MAX_WINDOW_SIZE),
            height.clamp(MIN_WINDOW_HEIGHT, MAX_WINDOW_SIZE),
        ]
    }

    /// Like [`Config::load_first`], reporting a file that exists but cannot be read.
    pub fn try_load_first(path: &Path) -> std::io::Result<Config> {
        if path.exists() {
            return Config::try_load(path);
        }
        match Config::user_path() {
            Some(user) if user.exists() => Config::try_load(&user),
            _ => Ok(Config::default()),
        }
    }

    pub fn parse(text: &str) -> Config {
        let mut cfg = Config::default();
        let mut builtin_editor = None;
        let mut left_tabs: Vec<TabConfig> = Vec::new();
        let mut right_tabs: Vec<TabConfig> = Vec::new();
        let mut left_active = 0usize;
        let mut right_active = 0usize;

        for raw_line in text.lines() {
            let line = raw_line.trim_end_matches('\r');
            let first = line.trim_start();
            if first.starts_with('#') || first.starts_with(';') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            // Numbers and switches ignore surrounding spaces; text values
            // (paths, commands) keep them.
            let flag = value.trim() == "1" || value.trim() == "true";
            let number = value.trim().parse::<f32>().ok().filter(|v| v.is_finite());
            let index = value.trim().parse::<usize>().ok();
            let value = value.to_string();
            match key {
                "show_hidden" => cfg.show_hidden = flag,
                "dirs_first" => cfg.dirs_first = flag,
                "dirs_sort_by_name" => cfg.dirs_sort_by_name = flag,
                "natural_sort" => cfg.natural_sort = flag,
                "restore_tabs_on_startup" => cfg.restore_tabs_on_startup = flag,
                "default_left_path" => cfg.default_left_path = value.trim().to_string(),
                "default_right_path" => cfg.default_right_path = value.trim().to_string(),
                "save_on_exit" => cfg.save_on_exit = flag,
                "auto_check_updates" => cfg.auto_check_updates = flag,
                "update_in_background" => cfg.update_in_background = flag,
                "last_update_check" => {
                    if let Ok(ts) = value.trim().parse::<u64>() {
                        cfg.last_update_check = ts;
                    }
                }
                "skipped_update" => cfg.skipped_update = value.trim().to_string(),
                "command_history_limit" => {
                    if let Some(v) = index {
                        cfg.command_history_limit = v.clamp(MIN_HISTORY_LIMIT, MAX_HISTORY_LIMIT);
                    }
                }
                "show_toolbar" => cfg.show_toolbar = flag,
                "show_menubar" => cfg.show_menubar = flag,
                "show_tray_icon" => cfg.show_tray_icon = flag,
                "show_drive_bar" => cfg.show_drive_bar = flag,
                "show_command_line" => cfg.show_command_line = flag,
                "show_function_bar" => cfg.show_function_bar = flag,
                "hide_single_tab" => cfg.hide_single_tab = flag,
                "show_tab_close" => cfg.show_tab_close = flag,
                "size_format" => cfg.size_format = SizeFormat::from_code(&value),
                "date_format" => cfg.date_format = DateFormat::from_code(&value),
                "show_col_ext" => cfg.show_col_ext = flag,
                "show_col_size" => cfg.show_col_size = flag,
                "show_col_date" => cfg.show_col_date = flag,
                "show_col_attr" => cfg.show_col_attr = flag,
                "column_order" => cfg.column_order = ColumnKind::parse_order(&value),
                "col_width_ext" => {
                    if let Some(v) = number {
                        cfg.col_width_ext = v.clamp(MIN_COL_WIDTH, MAX_COL_WIDTH);
                    }
                }
                "col_width_size" => {
                    if let Some(v) = number {
                        cfg.col_width_size = v.clamp(MIN_COL_WIDTH, MAX_COL_WIDTH);
                    }
                }
                "col_width_date" => {
                    if let Some(v) = number {
                        cfg.col_width_date = v.clamp(MIN_COL_WIDTH, MAX_COL_WIDTH);
                    }
                }
                "col_width_attr" => {
                    if let Some(v) = number {
                        cfg.col_width_attr = v.clamp(MIN_COL_WIDTH, MAX_COL_WIDTH);
                    }
                }
                "left_view_mode" => cfg.left_view_mode = ViewMode::from_code(&value),
                "right_view_mode" => cfg.right_view_mode = ViewMode::from_code(&value),
                "panel_split_ratio" => {
                    if let Some(v) = number {
                        cfg.panel_split_ratio =
                            v.clamp(MIN_PANEL_SPLIT_RATIO, MAX_PANEL_SPLIT_RATIO);
                    }
                }
                "toolbar_hidden" => {
                    cfg.hidden_toolbar_buttons = ToolbarButton::parse_list(&value);
                }
                "bottom_hidden" => {
                    let ids: Vec<&str> = value.split(',').map(str::trim).collect();
                    cfg.hidden_bottom_buttons = BOTTOM_BUTTONS
                        .into_iter()
                        .filter(|c| ids.contains(&c.id().as_str()))
                        .collect();
                }
                "row_density" => cfg.row_density = RowDensity::from_code(&value),
                "window_width" => {
                    if let Some(v) = number {
                        cfg.window_width = v.clamp(MIN_WINDOW_WIDTH, MAX_WINDOW_SIZE);
                    }
                }
                "window_height" => {
                    if let Some(v) = number {
                        cfg.window_height = v.clamp(MIN_WINDOW_HEIGHT, MAX_WINDOW_SIZE);
                    }
                }
                "left_active" => {
                    if let Some(v) = index {
                        left_active = v;
                    }
                }
                "font_family" => cfg.font_family = value.trim().to_string(),
                "font_size" => {
                    if let Some(v) = number {
                        cfg.font_size = v.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
                    }
                }
                "font_bold" => cfg.font_bold = flag,
                "font_italic" => cfg.font_italic = flag,
                "panel_bg" => cfg.panel_bg = value.trim().to_string(),
                "text_color" => cfg.text_color = value.trim().to_string(),
                "selection_color" => cfg.selection_color = value.trim().to_string(),
                "marked_color" => cfg.marked_color = value.trim().to_string(),
                "dark_panel_bg" => cfg.dark_panel_bg = value.trim().to_string(),
                "dark_text_color" => cfg.dark_text_color = value.trim().to_string(),
                "dark_selection_color" => cfg.dark_selection_color = value.trim().to_string(),
                "dark_marked_color" => cfg.dark_marked_color = value.trim().to_string(),
                "striped_rows" => cfg.striped_rows = flag,
                "show_file_icons" => cfg.show_file_icons = flag,
                "theme" => cfg.theme = ThemeMode::from_code(&value),
                "icon_theme" => cfg.icon_theme = IconTheme::from_code(&value),
                "app_icon" => cfg.app_icon = AppIconStyle::from_code(&value),
                "language" => cfg.language = Language::from_code(&value).unwrap_or_default(),
                "delete_to_trash" => cfg.delete_to_trash = flag,
                "confirm_delete" => cfg.confirm_delete = flag,
                "default_conflict_policy" => {
                    cfg.default_conflict_policy = DefaultConflictPolicy::from_code(&value)
                }
                "confirm_transfer" => cfg.confirm_transfer = flag,
                "verify_copies" => cfg.verify_copies = flag,
                "name_color" => cfg.name_colors.extend(NameColor::parse(&value)),
                "single_click_open" => cfg.single_click_open = flag,
                "slow_click_rename" => cfg.slow_click_rename = flag,
                "right_click_select" => cfg.right_click_select = flag,
                "left_click_clears_selection" => cfg.left_click_clears_selection = flag,
                "builtin_editor" => builtin_editor = Some(flag),
                "builtin_compare" => cfg.builtin_compare = flag,
                "external_compare" => cfg.external_compare = value.trim().to_string(),
                "external_editor" => cfg.external_editor = value.trim().to_string(),
                "external_terminal" => cfg.external_terminal = value.trim().to_string(),
                "viewer_word_wrap" => cfg.viewer_word_wrap = flag,
                "viewer_font_size" => {
                    if let Some(v) = number {
                        cfg.viewer_font_size = if v <= 0.0 { 0.0 } else { v.clamp(8.0, 36.0) };
                    }
                }
                "viewer_tab_width" => {
                    if let Some(v) = index {
                        cfg.viewer_tab_width = match v {
                            2 => 2,
                            8 => 8,
                            _ => 4,
                        };
                    }
                }
                "quick_view_markdown" => cfg.quick_view_markdown = flag,
                "quick_view_window" => cfg.quick_view_window = flag,
                "viewer_max_mb" => {
                    if let Some(v) = index {
                        cfg.viewer_max_mb = v.clamp(MIN_VIEWER_MAX_MB, MAX_VIEWER_MAX_MB);
                    }
                }
                "default_pack_format" => {
                    if let Some(fmt) = PackFormat::from_code(&value) {
                        cfg.default_pack_format = fmt;
                    }
                }
                "zip_compress_default" => cfg.zip_compress_default = flag,
                "archive_open_action" => {
                    cfg.archive_open_action = ArchiveOpenAction::from_code(&value)
                }
                "extract_to_subfolder" => cfg.extract_to_subfolder = flag,
                "rar_path" => cfg.rar_path = value,
                "unrar_path" => cfg.unrar_path = value,
                "external_rar" => cfg.external_rar = flag,
                "keymap_preset" => cfg.keymap_preset = KeymapPreset::from_code(&value),
                "right_active" => {
                    if let Some(v) = index {
                        right_active = v;
                    }
                }
                "starts_with" => {} // reserved / ignored
                "command" => {
                    if !value.is_empty() {
                        cfg.command_history.push(value);
                    }
                }
                "rename_preset" => cfg.rename_presets.push(RenamePreset {
                    name: value,
                    rules: RenameRules::default(),
                }),
                key if key.starts_with("rename_preset.") => {
                    if let Some(preset) = cfg.rename_presets.last_mut() {
                        preset
                            .rules
                            .set_field(&key["rename_preset.".len()..], &value);
                    }
                }
                "toolbar_command_title" => cfg.toolbar_commands.push(ToolbarCommand {
                    title: value,
                    command: String::new(),
                }),
                "toolbar_command_line" => {
                    if let Some(item) = cfg.toolbar_commands.last_mut() {
                        item.command = value;
                    }
                }
                "hotlist_title" => {
                    cfg.hotlist.push(HotlistItem {
                        title: value,
                        path: String::new(),
                        target_path: String::new(),
                    });
                }
                "hotlist_path" => {
                    if let Some(item) = cfg.hotlist.last_mut() {
                        item.path = value;
                    }
                }
                "hotlist_target" => {
                    if let Some(item) = cfg.hotlist.last_mut() {
                        item.target_path = value;
                    }
                }
                "remote_name" => {
                    cfg.remote_profiles.push(RemoteProfile {
                        name: value,
                        ..RemoteProfile::default()
                    });
                }
                "remote_protocol" => {
                    if let Some(profile) = cfg.remote_profiles.last_mut() {
                        profile.protocol = RemoteProtocol::from_code(&value);
                    }
                }
                "remote_host" => {
                    if let Some(profile) = cfg.remote_profiles.last_mut() {
                        profile.host = value.trim().to_string();
                    }
                }
                "remote_port" => {
                    if let Some(profile) = cfg.remote_profiles.last_mut()
                        && let Ok(p) = value.trim().parse::<u16>()
                        && p > 0
                    {
                        profile.port = p;
                    }
                }
                "remote_user" => {
                    if let Some(profile) = cfg.remote_profiles.last_mut() {
                        profile.username = value;
                    }
                }
                "remote_dir" => {
                    if let Some(profile) = cfg.remote_profiles.last_mut() {
                        profile.remote_dir = value;
                    }
                }
                "remote_key" => {
                    if let Some(profile) = cfg.remote_profiles.last_mut() {
                        profile.key_path = value;
                    }
                }
                "remote_accept_invalid_certs" => {
                    if let Some(profile) = cfg.remote_profiles.last_mut() {
                        profile.accept_invalid_certs = flag;
                    }
                }
                _ if key.starts_with("shortcut.") => {
                    let id = &key["shortcut.".len()..];
                    cfg.shortcuts
                        .push((id.to_string(), value.trim().to_string()));
                }
                _ => {
                    // Generalized tab keys:
                    //   left_tab=<path>
                    //   left_tab_sort=<col>:<asc|desc>
                    //   left_tab_filter=<mask>
                    //   right_tab=...
                    let (side, rest) = if let Some(rest) = key.strip_prefix("left_tab") {
                        (&mut left_tabs, rest)
                    } else if let Some(rest) = key.strip_prefix("right_tab") {
                        (&mut right_tabs, rest)
                    } else {
                        continue;
                    };
                    match rest {
                        "" => side.push(TabConfig {
                            path: value,
                            ..TabConfig::default()
                        }),
                        "_sort" => {
                            if let Some(tab) = side.last_mut()
                                && let Some((col, order)) = value.split_once(':')
                            {
                                tab.sort_column = sort_column_from_key(col);
                                tab.sort_order = sort_order_from_key(order);
                            }
                        }
                        "_filter" => {
                            if let Some(tab) = side.last_mut() {
                                tab.filter = value;
                            }
                        }
                        "_locked" => {
                            if let Some(tab) = side.last_mut() {
                                tab.locked = matches!(
                                    value.trim().to_ascii_lowercase().as_str(),
                                    "1" | "true" | "yes"
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        if left_tabs.is_empty() {
            left_tabs.push(TabConfig::default());
        }
        if right_tabs.is_empty() {
            right_tabs.push(TabConfig::default());
        }
        // 舊設定檔沒有這個欄位：已指定外部編輯器的人繼續用原本的編輯器。
        cfg.builtin_editor =
            builtin_editor.unwrap_or_else(|| cfg.external_editor.trim().is_empty());
        cfg.left_active = left_active.min(left_tabs.len() - 1);
        cfg.right_active = right_active.min(right_tabs.len() - 1);
        cfg.left_tabs = left_tabs;
        cfg.right_tabs = right_tabs;
        // 移除缺少有效路徑的殘缺熱清單項目。
        cfg.hotlist.retain(|item| !item.path.trim().is_empty());
        cfg.toolbar_commands
            .retain(|item| !item.command.trim().is_empty());
        // 移除缺少主機名稱的殘缺遠端連線設定。
        cfg.remote_profiles
            .retain(|profile| !profile.host.trim().is_empty());
        let limit = cfg
            .command_history_limit
            .clamp(MIN_HISTORY_LIMIT, MAX_HISTORY_LIMIT);
        if cfg.command_history.len() > limit {
            let drain = cfg.command_history.len() - limit;
            cfg.command_history.drain(0..drain);
        }
        cfg
    }

    pub fn serialize(&self) -> String {
        let mut out = String::new();
        out.push_str("# RSCommander settings (generated)\n");
        let bool_line = |out: &mut String, key: &str, val: bool| {
            out.push_str(&format!("{key}={}\n", if val { 1 } else { 0 }));
        };
        bool_line(&mut out, "show_hidden", self.show_hidden);
        bool_line(&mut out, "dirs_first", self.dirs_first);
        bool_line(&mut out, "dirs_sort_by_name", self.dirs_sort_by_name);
        bool_line(&mut out, "natural_sort", self.natural_sort);
        bool_line(
            &mut out,
            "restore_tabs_on_startup",
            self.restore_tabs_on_startup,
        );
        out.push_str(&format!(
            "default_left_path={}\n",
            encode_value(self.default_left_path.trim())
        ));
        out.push_str(&format!(
            "default_right_path={}\n",
            encode_value(self.default_right_path.trim())
        ));
        bool_line(&mut out, "save_on_exit", self.save_on_exit);
        bool_line(&mut out, "auto_check_updates", self.auto_check_updates);
        bool_line(&mut out, "update_in_background", self.update_in_background);
        out.push_str(&format!("last_update_check={}\n", self.last_update_check));
        if !self.skipped_update.trim().is_empty() {
            out.push_str(&format!(
                "skipped_update={}\n",
                encode_value(self.skipped_update.trim())
            ));
        }
        out.push_str(&format!(
            "command_history_limit={}\n",
            self.command_history_limit
                .clamp(MIN_HISTORY_LIMIT, MAX_HISTORY_LIMIT)
        ));
        bool_line(&mut out, "show_toolbar", self.show_toolbar);
        bool_line(&mut out, "show_menubar", self.show_menubar);
        bool_line(&mut out, "show_tray_icon", self.show_tray_icon);
        bool_line(&mut out, "show_drive_bar", self.show_drive_bar);
        bool_line(&mut out, "show_command_line", self.show_command_line);
        bool_line(&mut out, "show_function_bar", self.show_function_bar);
        bool_line(&mut out, "hide_single_tab", self.hide_single_tab);
        bool_line(&mut out, "show_tab_close", self.show_tab_close);
        out.push_str(&format!("size_format={}\n", self.size_format.code()));
        out.push_str(&format!("date_format={}\n", self.date_format.code()));
        bool_line(&mut out, "show_col_ext", self.show_col_ext);
        bool_line(&mut out, "show_col_size", self.show_col_size);
        bool_line(&mut out, "show_col_date", self.show_col_date);
        bool_line(&mut out, "show_col_attr", self.show_col_attr);
        out.push_str(&format!(
            "column_order={}\n",
            ColumnKind::format_order(&self.column_order)
        ));
        out.push_str(&format!(
            "col_width_ext={:.0}\n",
            self.col_width_ext.clamp(MIN_COL_WIDTH, MAX_COL_WIDTH)
        ));
        out.push_str(&format!(
            "col_width_size={:.0}\n",
            self.col_width_size.clamp(MIN_COL_WIDTH, MAX_COL_WIDTH)
        ));
        out.push_str(&format!(
            "col_width_date={:.0}\n",
            self.col_width_date.clamp(MIN_COL_WIDTH, MAX_COL_WIDTH)
        ));
        out.push_str(&format!(
            "col_width_attr={:.0}\n",
            self.col_width_attr.clamp(MIN_COL_WIDTH, MAX_COL_WIDTH)
        ));
        out.push_str(&format!("left_view_mode={}\n", self.left_view_mode.code()));
        out.push_str(&format!(
            "right_view_mode={}\n",
            self.right_view_mode.code()
        ));
        out.push_str(&format!(
            "panel_split_ratio={:.2}\n",
            self.panel_split_ratio
                .clamp(MIN_PANEL_SPLIT_RATIO, MAX_PANEL_SPLIT_RATIO)
        ));
        if !self.hidden_toolbar_buttons.is_empty() {
            out.push_str(&format!(
                "toolbar_hidden={}\n",
                ToolbarButton::format_list(&self.hidden_toolbar_buttons)
            ));
        }
        if !self.hidden_bottom_buttons.is_empty() {
            let ids: Vec<String> = self.hidden_bottom_buttons.iter().map(|c| c.id()).collect();
            out.push_str(&format!("bottom_hidden={}\n", ids.join(",")));
        }
        out.push_str(&format!("row_density={}\n", self.row_density.code()));
        out.push_str(&format!("window_width={:.1}\n", self.window_width));
        out.push_str(&format!("window_height={:.1}\n", self.window_height));
        out.push_str(&format!("left_active={}\n", self.left_active));
        out.push_str(&format!("right_active={}\n", self.right_active));
        out.push_str(&format!(
            "font_family={}\n",
            encode_value(self.font_family.trim())
        ));
        out.push_str(&format!("font_size={:.1}\n", self.font_size));
        bool_line(&mut out, "font_bold", self.font_bold);
        bool_line(&mut out, "font_italic", self.font_italic);
        for (key, value) in [
            ("panel_bg", &self.panel_bg),
            ("text_color", &self.text_color),
            ("selection_color", &self.selection_color),
            ("marked_color", &self.marked_color),
            ("dark_panel_bg", &self.dark_panel_bg),
            ("dark_text_color", &self.dark_text_color),
            ("dark_selection_color", &self.dark_selection_color),
            ("dark_marked_color", &self.dark_marked_color),
        ] {
            out.push_str(&format!("{key}={}\n", encode_value(value.trim())));
        }
        bool_line(&mut out, "striped_rows", self.striped_rows);
        bool_line(&mut out, "show_file_icons", self.show_file_icons);
        out.push_str(&format!("theme={}\n", self.theme.code()));
        out.push_str(&format!("icon_theme={}\n", self.icon_theme.code()));
        out.push_str(&format!("app_icon={}\n", self.app_icon.code()));
        out.push_str(&format!("language={}\n", self.language.code()));
        bool_line(&mut out, "delete_to_trash", self.delete_to_trash);
        bool_line(&mut out, "confirm_delete", self.confirm_delete);
        out.push_str(&format!(
            "default_conflict_policy={}\n",
            self.default_conflict_policy.code()
        ));
        bool_line(&mut out, "confirm_transfer", self.confirm_transfer);
        bool_line(&mut out, "verify_copies", self.verify_copies);
        bool_line(&mut out, "single_click_open", self.single_click_open);
        bool_line(&mut out, "slow_click_rename", self.slow_click_rename);
        bool_line(&mut out, "right_click_select", self.right_click_select);
        bool_line(
            &mut out,
            "left_click_clears_selection",
            self.left_click_clears_selection,
        );
        bool_line(&mut out, "builtin_editor", self.builtin_editor);
        out.push_str(&format!(
            "external_editor={}\n",
            encode_value(self.external_editor.trim())
        ));
        bool_line(&mut out, "builtin_compare", self.builtin_compare);
        out.push_str(&format!(
            "external_compare={}\n",
            encode_value(self.external_compare.trim())
        ));
        out.push_str(&format!(
            "external_terminal={}\n",
            encode_value(self.external_terminal.trim())
        ));
        bool_line(&mut out, "viewer_word_wrap", self.viewer_word_wrap);
        out.push_str(&format!("viewer_font_size={:.1}\n", self.viewer_font_size));
        out.push_str(&format!("viewer_tab_width={}\n", self.viewer_tab_width));
        bool_line(&mut out, "quick_view_markdown", self.quick_view_markdown);
        bool_line(&mut out, "quick_view_window", self.quick_view_window);
        out.push_str(&format!(
            "viewer_max_mb={}\n",
            self.viewer_max_mb
                .clamp(MIN_VIEWER_MAX_MB, MAX_VIEWER_MAX_MB)
        ));
        out.push_str(&format!(
            "default_pack_format={}\n",
            self.default_pack_format.code()
        ));
        bool_line(&mut out, "zip_compress_default", self.zip_compress_default);
        out.push_str(&format!(
            "archive_open_action={}\n",
            self.archive_open_action.code()
        ));
        bool_line(&mut out, "extract_to_subfolder", self.extract_to_subfolder);
        out.push_str(&format!("rar_path={}\n", encode_value(&self.rar_path)));
        out.push_str(&format!("unrar_path={}\n", encode_value(&self.unrar_path)));
        bool_line(&mut out, "external_rar", self.external_rar);
        out.push_str(&format!("keymap_preset={}\n", self.keymap_preset.code()));
        for (id, keys) in &self.shortcuts {
            out.push_str(&format!("shortcut.{id}={}\n", encode_value(keys)));
        }
        for item in &self.name_colors {
            if item.mask.trim().is_empty() {
                continue;
            }
            let [r, g, b] = item.color;
            out.push_str(&format!(
                "name_color={r:02x}{g:02x}{b:02x} {}\n",
                encode_value(&item.mask)
            ));
        }
        for preset in &self.rename_presets {
            out.push_str(&format!("rename_preset={}\n", encode_value(&preset.name)));
            for (key, value) in preset.rules.to_fields() {
                out.push_str(&format!("rename_preset.{key}={}\n", encode_value(&value)));
            }
        }
        for item in &self.toolbar_commands {
            if item.command.trim().is_empty() {
                continue;
            }
            out.push_str(&format!(
                "toolbar_command_title={}\n",
                encode_value(&item.title)
            ));
            out.push_str(&format!(
                "toolbar_command_line={}\n",
                encode_value(&item.command)
            ));
        }
        for item in &self.hotlist {
            if item.path.trim().is_empty() {
                continue;
            }
            out.push_str(&format!("hotlist_title={}\n", encode_value(&item.title)));
            out.push_str(&format!("hotlist_path={}\n", encode_value(&item.path)));
            if !item.target_path.trim().is_empty() {
                out.push_str(&format!(
                    "hotlist_target={}\n",
                    encode_value(&item.target_path)
                ));
            }
        }
        // 遠端連線設定（僅存連線參數，絕不寫入密碼或金鑰口令）。
        for profile in &self.remote_profiles {
            if profile.host.trim().is_empty() {
                continue;
            }
            out.push_str(&format!("remote_name={}\n", encode_value(&profile.name)));
            out.push_str(&format!("remote_protocol={}\n", profile.protocol.code()));
            out.push_str(&format!(
                "remote_host={}\n",
                encode_value(profile.host.trim())
            ));
            out.push_str(&format!("remote_port={}\n", profile.port));
            if !profile.username.is_empty() {
                out.push_str(&format!(
                    "remote_user={}\n",
                    encode_value(&profile.username)
                ));
            }
            if !profile.remote_dir.trim().is_empty() {
                out.push_str(&format!(
                    "remote_dir={}\n",
                    encode_value(profile.remote_dir.trim())
                ));
            }
            if !profile.key_path.trim().is_empty() {
                out.push_str(&format!(
                    "remote_key={}\n",
                    encode_value(profile.key_path.trim())
                ));
            }
            if profile.accept_invalid_certs {
                out.push_str("remote_accept_invalid_certs=1\n");
            }
        }
        for tab in &self.left_tabs {
            out.push_str(&format!("left_tab={}\n", encode_value(&tab.path)));
            out.push_str(&format!(
                "left_tab_sort={}:{}\n",
                sort_column_key(tab.sort_column),
                sort_order_key(tab.sort_order)
            ));
            out.push_str(&format!("left_tab_filter={}\n", encode_value(&tab.filter)));
            if tab.locked {
                out.push_str("left_tab_locked=1\n");
            }
        }
        for tab in &self.right_tabs {
            out.push_str(&format!("right_tab={}\n", encode_value(&tab.path)));
            out.push_str(&format!(
                "right_tab_sort={}:{}\n",
                sort_column_key(tab.sort_column),
                sort_order_key(tab.sort_order)
            ));
            out.push_str(&format!("right_tab_filter={}\n", encode_value(&tab.filter)));
            if tab.locked {
                out.push_str("right_tab_locked=1\n");
            }
        }
        for command in &self.command_history {
            out.push_str(&format!("command={}\n", encode_value(command)));
        }
        out
    }

    /// Save to `path`, falling back to the per-user path when the portable
    /// location is not writable.
    pub fn save(&self, path: &Path) -> std::io::Result<PathBuf> {
        match self.save_exact(path) {
            Ok(()) => Ok(path.to_path_buf()),
            Err(first_err) => {
                if let Some(user) = Config::user_path() {
                    if user == path {
                        return Err(first_err);
                    }
                    if let Some(parent) = user.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    self.save_exact(&user)?;
                    Ok(user)
                } else {
                    Err(first_err)
                }
            }
        }
    }

    /// Save to exactly `path` (no fallback). The file is written to a
    /// temporary sibling, flushed, then renamed over `path`, so a crash or a
    /// full disk never leaves a truncated settings file.
    pub fn save_exact(&self, path: &Path) -> std::io::Result<()> {
        use std::io::Write;
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "rscommander.ini".to_string());
        let temp = path.with_file_name(format!("{file_name}.{}.tmp", std::process::id()));
        let result = (|| {
            let mut file = fs::File::create(&temp)?;
            file.write_all(self.serialize().as_bytes())?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::rename::CaseMode;

    #[test]
    fn round_trips_settings() {
        let cfg = Config {
            show_hidden: false,
            left_tabs: vec![TabConfig {
                path: r"C:\Windows".to_string(),
                sort_column: SortColumn::Size,
                sort_order: SortOrder::Descending,
                filter: "*.exe".to_string(),
                locked: true,
            }],
            right_tabs: vec![TabConfig {
                path: r"D:\Work = stuff".to_string(),
                ..TabConfig::default()
            }],
            command_history: vec!["notepad.exe".to_string(), "cmd /c dir".to_string()],
            font_family: "Consolas".to_string(),
            font_size: 16.0,
            font_bold: true,
            panel_bg: "ececec".to_string(),
            text_color: "141414".to_string(),
            selection_color: "0078d7".to_string(),
            language: Language::TraditionalChinese,
            theme: ThemeMode::Dark,
            icon_theme: IconTheme::MacOs3D,
            app_icon: AppIconStyle::LiquidGlass,
            dark_panel_bg: "1e1e1e".to_string(),
            shortcuts: vec![
                ("RenameInPlace".to_string(), "Shift+F6 F2".to_string()),
                ("Refresh".to_string(), String::new()),
            ],
            ..Config::default()
        };

        let text = cfg.serialize();
        let parsed = Config::parse(&text);
        assert!(!parsed.show_hidden);
        assert_eq!(parsed.left_tabs.len(), 1);
        assert_eq!(parsed.left_tabs[0].path, r"C:\Windows");
        assert_eq!(parsed.left_tabs[0].sort_column, SortColumn::Size);
        assert_eq!(parsed.left_tabs[0].sort_order, SortOrder::Descending);
        assert_eq!(parsed.left_tabs[0].filter, "*.exe");
        assert_eq!(parsed.right_tabs[0].path, r"D:\Work = stuff");
        assert_eq!(parsed.command_history, cfg.command_history);
        assert_eq!(parsed.shortcuts, cfg.shortcuts);
        assert_eq!(parsed.font_family, "Consolas");
        assert_eq!(parsed.font_size, 16.0);
        assert!(parsed.font_bold);
        assert_eq!(parsed.panel_bg, "ececec");
        assert_eq!(parsed.text_color, "141414");
        assert_eq!(parsed.selection_color, "0078d7");
        assert_eq!(parsed.language, Language::TraditionalChinese);
        assert_eq!(parsed.theme, ThemeMode::Dark);
        assert_eq!(parsed.icon_theme, IconTheme::MacOs3D);
        assert_eq!(parsed.app_icon, AppIconStyle::LiquidGlass);
        assert_eq!(parsed.dark_panel_bg, "1e1e1e");
    }

    #[test]
    fn round_trips_extended_settings() {
        let cfg = Config {
            dirs_sort_by_name: true,
            natural_sort: true,
            restore_tabs_on_startup: false,
            default_left_path: "/tmp/left".to_string(),
            default_right_path: "/tmp/right".to_string(),
            save_on_exit: false,
            command_history_limit: 120,
            show_toolbar: false,
            show_drive_bar: true,
            show_command_line: false,
            show_function_bar: false,
            hide_single_tab: true,
            show_tab_close: true,
            size_format: SizeFormat::Auto,
            date_format: DateFormat::WithSeconds,
            show_col_ext: false,
            show_col_size: false,
            show_col_date: false,
            show_col_attr: false,
            column_order: vec![
                ColumnKind::Size,
                ColumnKind::Date,
                ColumnKind::Ext,
                ColumnKind::Attr,
            ],
            col_width_ext: 72.0,
            col_width_size: 110.0,
            col_width_date: 150.0,
            col_width_attr: 64.0,
            left_view_mode: ViewMode::Brief,
            right_view_mode: ViewMode::Thumbnails,
            panel_split_ratio: 0.65,
            hidden_toolbar_buttons: vec![ToolbarButton::Help, ToolbarButton::Split],
            // Undo 不在底部列，讀回時應忽略。
            hidden_bottom_buttons: vec![Command::SelectAll, Command::Pack, Command::Undo],
            rename_presets: vec![
                RenamePreset {
                    name: "照片 = 日期".to_string(),
                    rules: RenameRules {
                        pattern: "[YYYY]-[MM]_[N]".to_string(),
                        search: r"(\d+)=".to_string(),
                        replace: "$1 ".to_string(),
                        regex: true,
                        case_mode: CaseMode::Upper,
                        prefix: " a".to_string(),
                        suffix: "# ".to_string(),
                        counter_start: 7,
                        counter_digits: 4,
                    },
                },
                RenamePreset {
                    name: "second".to_string(),
                    rules: RenameRules::default(),
                },
            ],
            toolbar_commands: vec![
                ToolbarCommand {
                    title: "壓縮 = 100%".to_string(),
                    command: r#""C:\My Tools\a.exe" --x=1 %s"#.to_string(),
                },
                ToolbarCommand {
                    title: String::new(),
                    command: "git status".to_string(),
                },
                ToolbarCommand {
                    title: "no command".to_string(),
                    command: " ".to_string(),
                },
            ],
            row_density: RowDensity::Comfortable,
            font_italic: true,
            marked_color: "cc2200".to_string(),
            dark_marked_color: "ff8877".to_string(),
            striped_rows: false,
            show_file_icons: false,
            delete_to_trash: false,
            confirm_delete: false,
            default_conflict_policy: DefaultConflictPolicy::Overwrite,
            confirm_transfer: false,
            verify_copies: true,
            name_colors: vec![
                NameColor {
                    mask: "*.zip;*.7z".to_string(),
                    color: [0x0a, 0x64, 0xc8],
                },
                NameColor {
                    mask: " ".to_string(),
                    color: [1, 2, 3],
                },
            ],
            single_click_open: true,
            slow_click_rename: false,
            right_click_select: true,
            left_click_clears_selection: true,
            builtin_editor: true,
            external_editor: "code -g \"%1\"".to_string(),
            builtin_compare: false,
            external_compare: "meld \"%1\" \"%2\"".to_string(),
            external_terminal: "open -a iTerm \"%d\"".to_string(),
            viewer_word_wrap: true,
            viewer_font_size: 15.0,
            viewer_tab_width: 2,
            quick_view_markdown: false,
            quick_view_window: true,
            viewer_max_mb: 16,
            default_pack_format: PackFormat::SevenZ,
            zip_compress_default: false,
            archive_open_action: ArchiveOpenAction::Extract,
            extract_to_subfolder: true,
            rar_path: "/opt/homebrew/bin/rar".to_string(),
            unrar_path: "/opt/homebrew/bin/unrar".to_string(),
            external_rar: true,
            hotlist: vec![
                HotlistItem {
                    title: "Projects".to_string(),
                    path: "/tmp/projects".to_string(),
                    target_path: "/tmp/deploy".to_string(),
                },
                HotlistItem {
                    title: "Downloads".to_string(),
                    path: "/tmp/downloads".to_string(),
                    target_path: String::new(),
                },
            ],
            ..Config::default()
        };

        let text = cfg.serialize();
        let parsed = Config::parse(&text);
        assert!(parsed.dirs_sort_by_name);
        assert!(parsed.natural_sort);
        assert!(!parsed.restore_tabs_on_startup);
        assert_eq!(parsed.default_left_path, "/tmp/left");
        assert_eq!(parsed.default_right_path, "/tmp/right");
        assert!(!parsed.save_on_exit);
        assert_eq!(parsed.command_history_limit, 120);
        assert!(!parsed.show_toolbar);
        assert!(parsed.show_drive_bar);
        assert!(!parsed.show_command_line);
        assert!(!parsed.show_function_bar);
        assert!(parsed.hide_single_tab);
        assert!(parsed.show_tab_close);
        assert_eq!(parsed.size_format, SizeFormat::Auto);
        assert_eq!(parsed.date_format, DateFormat::WithSeconds);
        assert!(!parsed.show_col_ext);
        assert!(!parsed.show_col_size);
        assert!(!parsed.show_col_date);
        assert!(!parsed.show_col_attr);
        assert_eq!(
            parsed.column_order,
            vec![
                ColumnKind::Size,
                ColumnKind::Date,
                ColumnKind::Ext,
                ColumnKind::Attr,
            ]
        );
        assert_eq!(parsed.col_width_ext, 72.0);
        assert_eq!(parsed.col_width_size, 110.0);
        assert_eq!(parsed.col_width_date, 150.0);
        assert_eq!(parsed.col_width_attr, 64.0);
        assert_eq!(parsed.left_view_mode, ViewMode::Brief);
        assert_eq!(parsed.right_view_mode, ViewMode::Thumbnails);
        assert!((parsed.panel_split_ratio - 0.65).abs() < 0.01);
        assert_eq!(
            parsed.hidden_toolbar_buttons,
            vec![ToolbarButton::Help, ToolbarButton::Split]
        );
        assert_eq!(
            parsed.hidden_bottom_buttons,
            [Command::SelectAll, Command::Pack]
        );
        // 沒有命令的按鈕不保存；其餘順序與特殊字元不變。
        assert_eq!(parsed.toolbar_commands, cfg.toolbar_commands[..2]);
        assert!(parsed.font_italic);
        assert_eq!(parsed.row_density, RowDensity::Comfortable);
        assert_eq!(parsed.marked_color, "cc2200");
        assert_eq!(parsed.dark_marked_color, "ff8877");
        assert!(!parsed.striped_rows);
        assert!(!parsed.show_file_icons);
        assert!(!parsed.delete_to_trash);
        assert!(!parsed.confirm_delete);
        assert_eq!(
            parsed.default_conflict_policy,
            DefaultConflictPolicy::Overwrite
        );
        assert!(!parsed.confirm_transfer);
        assert!(parsed.verify_copies);
        assert_eq!(parsed.rename_presets, cfg.rename_presets);
        assert_eq!(parsed.name_colors, cfg.name_colors[..1]);
        assert!(parsed.single_click_open);
        assert!(!parsed.slow_click_rename);
        assert!(parsed.right_click_select);
        assert!(parsed.left_click_clears_selection);
        assert_eq!(parsed.external_editor, "code -g \"%1\"");
        assert!(!parsed.builtin_compare);
        assert_eq!(parsed.external_compare, "meld \"%1\" \"%2\"");
        assert!(Config::parse("").builtin_compare);
        assert!(parsed.builtin_editor);
        assert!(!Config::parse("external_editor=vim\n").builtin_editor);
        assert!(Config::parse("external_editor=\n").builtin_editor);
        assert_eq!(parsed.external_terminal, "open -a iTerm \"%d\"");
        assert!(parsed.viewer_word_wrap);
        assert_eq!(parsed.viewer_font_size, 15.0);
        assert_eq!(parsed.viewer_tab_width, 2);
        assert!(!parsed.quick_view_markdown);
        assert!(parsed.quick_view_window);
        assert_eq!(parsed.viewer_max_mb, 16);
        assert_eq!(parsed.default_pack_format, PackFormat::SevenZ);
        assert!(!parsed.zip_compress_default);
        assert_eq!(parsed.archive_open_action, ArchiveOpenAction::Extract);
        assert!(parsed.extract_to_subfolder);
        assert_eq!(parsed.rar_path, "/opt/homebrew/bin/rar");
        assert_eq!(parsed.unrar_path, "/opt/homebrew/bin/unrar");
        assert!(parsed.external_rar);
        assert_eq!(parsed.hotlist.len(), 2);
        assert_eq!(parsed.hotlist[0].title, "Projects");
        assert_eq!(parsed.hotlist[0].path, "/tmp/projects");
        assert_eq!(parsed.hotlist[0].target_path, "/tmp/deploy");
        assert_eq!(parsed.hotlist[1].title, "Downloads");
        assert_eq!(parsed.hotlist[1].target_path, "");
    }

    #[test]
    fn clamps_font_size_and_defaults_font_family() {
        let parsed = Config::parse("font_size=900\nfont_size=abc\n");
        assert_eq!(parsed.font_size, MAX_FONT_SIZE);
        assert_eq!(parsed.font_family, "");
        assert_eq!(Config::default().font_size, DEFAULT_FONT_SIZE);
    }

    #[test]
    fn ignores_nan_and_trims_numbers_and_switches() {
        let parsed = Config::parse(
            "window_width=NaN\nfont_size= 14 \nshow_hidden= 1\n# window_height=500\n",
        );
        assert_eq!(parsed.window_width, Config::default().window_width);
        assert_eq!(parsed.font_size, 14.0);
        assert!(parsed.show_hidden);
        assert_eq!(parsed.window_height, Config::default().window_height);
    }

    #[test]
    fn window_size_clamps_out_of_range_and_non_finite_values() {
        let small = Config::parse("window_width=100\nwindow_height=50\n");
        assert_eq!(small.window_size(), [MIN_WINDOW_WIDTH, MIN_WINDOW_HEIGHT]);

        let huge = Config::parse("window_width=99999\nwindow_height=88888\n");
        assert_eq!(huge.window_size(), [MAX_WINDOW_SIZE, MAX_WINDOW_SIZE]);

        let custom = Config::parse("window_width=1440.5\nwindow_height=900.0\n");
        assert_eq!(custom.window_size(), [1440.5, 900.0]);

        let bad = Config {
            window_width: f32::NAN,
            window_height: f32::INFINITY,
            ..Config::default()
        };
        assert_eq!(
            bad.window_size(),
            [DEFAULT_WINDOW_WIDTH, DEFAULT_WINDOW_HEIGHT]
        );
    }

    #[test]
    fn saves_atomically_and_reports_unreadable_files() {
        let dir = std::env::temp_dir().join(format!("rscommander_cfg_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rscommander.ini");
        let cfg = Config {
            show_hidden: true,
            ..Config::default()
        };
        cfg.save_exact(&path).unwrap();
        assert!(Config::try_load(&path).unwrap().show_hidden);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        assert!(Config::try_load(&path).is_err());
        assert!(Config::try_load(&dir.join("missing.ini")).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn defaults_on_garbage() {
        let parsed = Config::parse("this is not a config\nfoo=bar\n");
        assert!(parsed.show_hidden);
        assert_eq!(parsed.left_tabs.len(), 1);
        assert_eq!(parsed.left_tabs[0].sort_column, SortColumn::Name);
    }

    #[test]
    fn detects_macos_app_bundle_and_uses_user_path() {
        let bundled = Path::new("/Applications/RSCommander.app/Contents/MacOS/rscommander");
        let standalone = Path::new("/usr/local/bin/rscommander");
        assert!(is_inside_macos_app_bundle(bundled));
        assert!(!is_inside_macos_app_bundle(standalone));

        let user_ini =
            PathBuf::from("/Users/demo/Library/Application Support/RSCommander/rscommander.ini");
        let picked_bundled = Config::default_path_for_exe(Some(bundled), Some(user_ini.clone()));
        if cfg!(target_os = "macos") {
            assert_eq!(picked_bundled, user_ini);
        } else {
            assert_eq!(
                picked_bundled,
                PathBuf::from("/Applications/RSCommander.app/Contents/MacOS/rscommander.ini")
            );
        }
        let picked_standalone = Config::default_path_for_exe(Some(standalone), Some(user_ini));
        assert_eq!(
            picked_standalone,
            PathBuf::from("/usr/local/bin/rscommander.ini")
        );
    }

    #[test]
    fn round_trips_remote_profiles_without_passwords() {
        let mut cfg = Config::default();
        cfg.remote_profiles.push(RemoteProfile {
            name: "Prod SFTP".to_string(),
            protocol: RemoteProtocol::Sftp,
            host: "sftp.example.com".to_string(),
            port: 2222,
            username: "deploy".to_string(),
            remote_dir: "/srv/app".to_string(),
            key_path: "/Users/me/.ssh/id_ed25519".to_string(),
            accept_invalid_certs: false,
        });
        cfg.remote_profiles.push(RemoteProfile {
            name: "NAS FTPS".to_string(),
            protocol: RemoteProtocol::Ftps,
            host: "192.168.1.50".to_string(),
            port: 21,
            username: "backup".to_string(),
            remote_dir: "/backups".to_string(),
            key_path: String::new(),
            accept_invalid_certs: true,
        });
        cfg.remote_profiles.push(RemoteProfile {
            name: "Office SMB".to_string(),
            protocol: RemoteProtocol::Smb,
            host: "192.168.1.10".to_string(),
            port: 445,
            username: r"WORKGROUP\alice".to_string(),
            remote_dir: "/docs/2026".to_string(),
            key_path: String::new(),
            accept_invalid_certs: false,
        });
        // 缺少 host 的殘缺項目不應被序列化或保留。
        cfg.remote_profiles.push(RemoteProfile {
            name: "Broken".to_string(),
            host: "   ".to_string(),
            ..RemoteProfile::default()
        });

        let text = cfg.serialize();
        assert!(!text.contains("password"));
        let parsed = Config::parse(&text);
        assert_eq!(parsed.remote_profiles.len(), 3);
        assert_eq!(parsed.remote_profiles[0], cfg.remote_profiles[0]);
        assert_eq!(parsed.remote_profiles[1], cfg.remote_profiles[1]);
        assert_eq!(parsed.remote_profiles[2], cfg.remote_profiles[2]);
    }

    #[test]
    fn round_trips_update_check_settings() {
        let mut cfg = Config::default();
        assert!(cfg.auto_check_updates);
        assert!(!cfg.update_in_background);
        assert_eq!(cfg.last_update_check, 0);
        assert!(cfg.skipped_update.is_empty());

        cfg.auto_check_updates = false;
        cfg.update_in_background = true;
        cfg.last_update_check = 1_700_000_123;
        cfg.skipped_update = "v0.15.0".to_string();

        let text = cfg.serialize();
        let parsed = Config::parse(&text);
        assert!(!parsed.auto_check_updates);
        assert!(parsed.update_in_background);
        assert_eq!(parsed.last_update_check, 1_700_000_123);
        assert_eq!(parsed.skipped_update, "v0.15.0");
    }
}
