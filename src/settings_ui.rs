//! 設定視窗 UI（仿 macOS 系統設定版面：左側彩色圖示分類欄＋右側圓角分組卡片）。
//!
//! 分為 7 大分頁：
//! 1. General（一般）：啟動還原、預設路徑、指令歷史上限、介面元件顯示開關。
//! 2. Display（顯示）：語言、字型、隱藏檔／排序方式、大小／日期格式、顯示欄位與列高密度。
//! 3. Appearance（外觀）：深淺色模式、面板與標記配色、斑馬紋、檔案圖示開關、工具列圖示風格與 App Icon。
//! 4. Operation（操作）：刪除預設方式與確認、複製／移動衝突原則與確認、單擊開啟、右鍵選取模式。
//! 5. Tools & Viewer（工具與檢視）：自訂外部編輯器／終端機、F3 檢視器與 Quick View 偏好。
//! 6. Archives（壓縮與封存）：預設壓縮方式、雙擊開啟行為、解壓縮建立子資料夾。
//! 7. Shortcuts（快速鍵）：可搜尋過濾的指令快速鍵編輯器。

use eframe::egui::{
    self, Align, Align2, Color32, FontId, Key, Layout, RichText, Stroke, TextStyle, Vec2,
};

use crate::core::archive::{ExternalArchiveTools, PackFormat, rar_tool_status_summary};
use crate::core::config::{
    AppIconStyle, ArchiveOpenAction, BOTTOM_BUTTONS, ColumnKind, Config, DEFAULT_FONT_SIZE,
    DEFAULT_HISTORY_LIMIT, DEFAULT_PANEL_SPLIT_RATIO, DEFAULT_VIEWER_MAX_MB, DateFormat,
    DefaultConflictPolicy, IconTheme, MAX_COL_WIDTH, MAX_FONT_SIZE, MAX_HISTORY_LIMIT,
    MAX_PANEL_SPLIT_RATIO, MAX_VIEWER_MAX_MB, MIN_COL_WIDTH, MIN_FONT_SIZE, MIN_HISTORY_LIMIT,
    MIN_PANEL_SPLIT_RATIO, MIN_VIEWER_MAX_MB, NameColor, RowDensity, SizeFormat, ThemeMode,
    ToolbarButton, ToolbarCommand, ViewMode,
};
use crate::core::entry::FileEntry;
use crate::core::fonts::{self, FontEntry};
use crate::core::platform;
use crate::core::wildcard::matches_mask;
use crate::i18n::Language;
use crate::icons::IconSet;
use crate::keymap::{Category, Command, Keymap, KeymapPreset, Shortcut};
use crate::skin::{self, Tone};

const SETTINGS_SIDEBAR_WIDTH: f32 = 176.0;
const SETTINGS_CONTENT_WIDTH: f32 = 476.0;

/// 使用者可設定的配色（淺色與深色各保存一組）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ThemeSettings {
    /// 面板背景色。
    pub(crate) panel_bg: Color32,
    /// 一般文字色。
    pub(crate) text: Color32,
    /// 游標／選取高亮色。
    pub(crate) selection: Color32,
    /// 標記選取檔案文字色。
    pub(crate) marked: Color32,
}

impl Default for ThemeSettings {
    fn default() -> Self {
        Self {
            panel_bg: Color32::from_rgb(236, 236, 236),
            text: Color32::from_rgb(20, 20, 20),
            selection: Color32::from_rgb(0, 120, 215),
            marked: Color32::from_rgb(176, 0, 0),
        }
    }
}

impl ThemeSettings {
    /// 深色外觀的預設配色。
    pub(crate) fn dark_default() -> Self {
        Self {
            panel_bg: Color32::from_rgb(32, 33, 36),
            text: Color32::from_rgb(228, 230, 233),
            selection: Color32::from_rgb(10, 100, 200),
            marked: Color32::from_rgb(255, 110, 100),
        }
    }

    /// 由設定檔的 hex 字串建立配色；空白或格式錯誤時用 `fallback` 的對應色。
    pub(crate) fn from_hex(
        panel_bg: &str,
        text: &str,
        selection: &str,
        marked: &str,
        fallback: ThemeSettings,
    ) -> Self {
        Self {
            panel_bg: hex_to_color(panel_bg, fallback.panel_bg),
            text: hex_to_color(text, fallback.text),
            selection: hex_to_color(selection, fallback.selection),
            marked: hex_to_color(marked, fallback.marked),
        }
    }
}

/// 顏色轉成 `rrggbb` 十六進位字串（寫進設定檔）。
pub(crate) fn color_to_hex(color: Color32) -> String {
    format!("{:02x}{:02x}{:02x}", color.r(), color.g(), color.b())
}

/// 由 `rrggbb` 十六進位字串解析顏色；格式不正確時用預設色。
pub(crate) fn hex_to_color(text: &str, fallback: Color32) -> Color32 {
    let trimmed = text.trim();
    if trimmed.len() == 6
        && let Ok(value) = u32::from_str_radix(trimmed, 16)
    {
        return Color32::from_rgb(
            ((value >> 16) & 0xff) as u8,
            ((value >> 8) & 0xff) as u8,
            (value & 0xff) as u8,
        );
    }
    fallback
}

/// 除字型與配色外的全域行為與介面偏好設定。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AppPrefs {
    // --- General ---
    pub(crate) restore_tabs_on_startup: bool,
    pub(crate) default_left_path: String,
    pub(crate) default_right_path: String,
    pub(crate) save_on_exit: bool,
    pub(crate) auto_check_updates: bool,
    pub(crate) update_in_background: bool,
    pub(crate) command_history_limit: usize,
    pub(crate) show_toolbar: bool,
    pub(crate) show_menubar: bool,
    pub(crate) show_tray_icon: bool,
    pub(crate) show_drive_bar: bool,
    pub(crate) show_command_line: bool,
    pub(crate) show_function_bar: bool,
    pub(crate) hide_single_tab: bool,
    pub(crate) show_tab_close: bool,
    pub(crate) hidden_toolbar_buttons: Vec<ToolbarButton>,
    pub(crate) hidden_bottom_buttons: Vec<Command>,
    pub(crate) toolbar_commands: Vec<ToolbarCommand>,
    pub(crate) name_colors: Vec<NameColor>,
    // --- Display ---
    pub(crate) dirs_sort_by_name: bool,
    pub(crate) natural_sort: bool,
    pub(crate) size_format: SizeFormat,
    pub(crate) date_format: DateFormat,
    pub(crate) show_col_ext: bool,
    pub(crate) show_col_size: bool,
    pub(crate) show_col_date: bool,
    pub(crate) show_col_attr: bool,
    pub(crate) column_order: Vec<ColumnKind>,
    pub(crate) col_width_ext: f32,
    pub(crate) col_width_size: f32,
    pub(crate) col_width_date: f32,
    pub(crate) col_width_attr: f32,
    pub(crate) left_view_mode: ViewMode,
    pub(crate) right_view_mode: ViewMode,
    pub(crate) panel_split_ratio: f32,
    pub(crate) row_density: RowDensity,
    // --- Appearance ---
    pub(crate) striped_rows: bool,
    pub(crate) show_file_icons: bool,
    // --- Operation ---
    pub(crate) delete_to_trash: bool,
    pub(crate) confirm_delete: bool,
    pub(crate) default_conflict_policy: DefaultConflictPolicy,
    pub(crate) confirm_transfer: bool,
    pub(crate) verify_copies: bool,
    pub(crate) single_click_open: bool,
    pub(crate) slow_click_rename: bool,
    pub(crate) right_click_select: bool,
    pub(crate) left_click_clears_selection: bool,
    // --- Tools & Viewer ---
    pub(crate) builtin_editor: bool,
    pub(crate) external_editor: String,
    pub(crate) builtin_compare: bool,
    pub(crate) external_compare: String,
    pub(crate) external_terminal: String,
    pub(crate) viewer_word_wrap: bool,
    pub(crate) viewer_font_size: f32,
    pub(crate) viewer_tab_width: usize,
    pub(crate) quick_view_markdown: bool,
    pub(crate) quick_view_window: bool,
    pub(crate) viewer_max_mb: usize,
    // --- Archives ---
    pub(crate) default_pack_format: PackFormat,
    pub(crate) zip_compress_default: bool,
    pub(crate) archive_open_action: ArchiveOpenAction,
    pub(crate) extract_to_subfolder: bool,
    pub(crate) rar_path: String,
    pub(crate) unrar_path: String,
    pub(crate) external_rar: bool,
}

impl Default for AppPrefs {
    fn default() -> Self {
        Self::from_config(&Config::default())
    }
}

impl AppPrefs {
    /// 由 `Config` 抽取所有行為與介面偏好欄位。
    pub(crate) fn from_config(cfg: &Config) -> Self {
        Self {
            restore_tabs_on_startup: cfg.restore_tabs_on_startup,
            default_left_path: cfg.default_left_path.clone(),
            default_right_path: cfg.default_right_path.clone(),
            save_on_exit: cfg.save_on_exit,
            auto_check_updates: cfg.auto_check_updates,
            update_in_background: cfg.update_in_background,
            command_history_limit: cfg
                .command_history_limit
                .clamp(MIN_HISTORY_LIMIT, MAX_HISTORY_LIMIT),
            show_toolbar: cfg.show_toolbar,
            show_menubar: cfg.show_menubar,
            show_tray_icon: cfg.show_tray_icon,
            show_drive_bar: cfg.show_drive_bar,
            show_command_line: cfg.show_command_line,
            show_function_bar: cfg.show_function_bar,
            hide_single_tab: cfg.hide_single_tab,
            show_tab_close: cfg.show_tab_close,
            hidden_toolbar_buttons: cfg.hidden_toolbar_buttons.clone(),
            hidden_bottom_buttons: cfg.hidden_bottom_buttons.clone(),
            toolbar_commands: cfg.toolbar_commands.clone(),
            name_colors: cfg.name_colors.clone(),
            dirs_sort_by_name: cfg.dirs_sort_by_name,
            natural_sort: cfg.natural_sort,
            size_format: cfg.size_format,
            date_format: cfg.date_format,
            show_col_ext: cfg.show_col_ext,
            show_col_size: cfg.show_col_size,
            show_col_date: cfg.show_col_date,
            show_col_attr: cfg.show_col_attr,
            column_order: cfg.column_order.clone(),
            col_width_ext: cfg.col_width_ext.clamp(MIN_COL_WIDTH, MAX_COL_WIDTH),
            col_width_size: cfg.col_width_size.clamp(MIN_COL_WIDTH, MAX_COL_WIDTH),
            col_width_date: cfg.col_width_date.clamp(MIN_COL_WIDTH, MAX_COL_WIDTH),
            col_width_attr: cfg.col_width_attr.clamp(MIN_COL_WIDTH, MAX_COL_WIDTH),
            left_view_mode: cfg.left_view_mode,
            right_view_mode: cfg.right_view_mode,
            panel_split_ratio: cfg
                .panel_split_ratio
                .clamp(MIN_PANEL_SPLIT_RATIO, MAX_PANEL_SPLIT_RATIO),
            row_density: cfg.row_density,
            striped_rows: cfg.striped_rows,
            show_file_icons: cfg.show_file_icons,
            delete_to_trash: cfg.delete_to_trash,
            confirm_delete: cfg.confirm_delete,
            default_conflict_policy: cfg.default_conflict_policy,
            confirm_transfer: cfg.confirm_transfer,
            verify_copies: cfg.verify_copies,
            single_click_open: cfg.single_click_open,
            slow_click_rename: cfg.slow_click_rename,
            right_click_select: cfg.right_click_select,
            left_click_clears_selection: cfg.left_click_clears_selection,
            builtin_editor: cfg.builtin_editor,
            external_editor: cfg.external_editor.clone(),
            builtin_compare: cfg.builtin_compare,
            external_compare: cfg.external_compare.clone(),
            external_terminal: cfg.external_terminal.clone(),
            viewer_word_wrap: cfg.viewer_word_wrap,
            viewer_font_size: cfg.viewer_font_size,
            viewer_tab_width: cfg.viewer_tab_width,
            quick_view_markdown: cfg.quick_view_markdown,
            quick_view_window: cfg.quick_view_window,
            viewer_max_mb: cfg
                .viewer_max_mb
                .clamp(MIN_VIEWER_MAX_MB, MAX_VIEWER_MAX_MB),
            default_pack_format: cfg.default_pack_format,
            zip_compress_default: cfg.zip_compress_default,
            archive_open_action: cfg.archive_open_action,
            extract_to_subfolder: cfg.extract_to_subfolder,
            rar_path: cfg.rar_path.clone(),
            unrar_path: cfg.unrar_path.clone(),
            external_rar: cfg.external_rar,
        }
    }

    /// 檔名遮罩指定的文字色；資料夾不套用。
    pub(crate) fn name_color(&self, entry: &FileEntry) -> Option<Color32> {
        if entry.is_dir_like() {
            return None;
        }
        self.name_colors
            .iter()
            .find(|rule| !rule.mask.trim().is_empty() && matches_mask(&rule.mask, &entry.name))
            .map(|rule| Color32::from_rgb(rule.color[0], rule.color[1], rule.color[2]))
    }

    /// 查詢指定附加欄位是否顯示。
    pub(crate) fn is_col_visible(&self, col: ColumnKind) -> bool {
        match col {
            ColumnKind::Ext => self.show_col_ext,
            ColumnKind::Size => self.show_col_size,
            ColumnKind::Date => self.show_col_date,
            ColumnKind::Attr => self.show_col_attr,
        }
    }

    /// 查詢指定附加欄位的自訂寬度（邏輯像素）。
    pub(crate) fn col_width(&self, col: ColumnKind) -> f32 {
        match col {
            ColumnKind::Ext => self.col_width_ext,
            ColumnKind::Size => self.col_width_size,
            ColumnKind::Date => self.col_width_date,
            ColumnKind::Attr => self.col_width_attr,
        }
    }

    pub(crate) fn set_col_width(&mut self, col: ColumnKind, width: f32) {
        let clamped = width.clamp(MIN_COL_WIDTH, MAX_COL_WIDTH).round();
        match col {
            ColumnKind::Ext => self.col_width_ext = clamped,
            ColumnKind::Size => self.col_width_size = clamped,
            ColumnKind::Date => self.col_width_date = clamped,
            ColumnKind::Attr => self.col_width_attr = clamped,
        }
    }

    /// 依設定順序回傳目前啟用的附加欄位清單。
    pub(crate) fn visible_columns(&self) -> Vec<ColumnKind> {
        self.column_order
            .iter()
            .copied()
            .filter(|&c| self.is_col_visible(c))
            .collect()
    }
}

/// 一組可於設定畫面編輯並即時預覽的完整設定快照。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DisplaySettings {
    /// 字型家族名稱；空字串代表內建字型。
    pub(crate) family: String,
    /// 字型大小（點）。
    pub(crate) size: f32,
    /// 是否使用粗體字重。
    pub(crate) bold: bool,
    /// 是否使用斜體字型。
    pub(crate) italic: bool,
    /// 淺色外觀的配色。
    pub(crate) theme: ThemeSettings,
    /// 深色外觀的配色。
    pub(crate) dark_theme: ThemeSettings,
    /// 外觀：跟隨系統 / 淺色 / 深色。
    pub(crate) theme_mode: ThemeMode,
    /// 工具列與資料夾圖示風格。
    pub(crate) icon_theme: IconTheme,
    /// 應用程式視窗／Dock 圖示樣式。
    pub(crate) app_icon: AppIconStyle,
    /// 介面語言。
    pub(crate) language: Language,
    /// 是否顯示隱藏檔與系統檔。
    pub(crate) show_hidden: bool,
    /// 資料夾是否排在檔案前面。
    pub(crate) dirs_first: bool,
    /// 其餘分頁的所有偏好設定。
    pub(crate) prefs: AppPrefs,
}

/// 設定畫面的 7 個分頁。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SettingsTab {
    /// 一般：啟動、預設路徑、歷史記錄、介面元件開關。
    General,
    /// 顯示：語言、字型、隱藏檔／排序、大小／日期格式、欄位與密度。
    Display,
    /// 外觀：深淺色模式、配色、斑馬紋、圖示風格與 App Icon。
    Appearance,
    /// 操作：刪除、衝突原則、確認對話框、滑鼠選取模式。
    Operation,
    /// 工具與檢視：外部編輯器、終端機、F3 檢視器與 Quick View。
    Tools,
    /// 壓縮與封存：預設壓縮、雙擊行為、解壓縮子資料夾。
    Archives,
    /// 快速鍵：搜尋、新增、移除與還原各指令的按鍵。
    Shortcuts,
}

/// 設定對話框的編輯狀態。
pub(crate) struct SettingsDialog {
    /// 目前顯示的分頁。
    pub(crate) tab: SettingsTab,
    /// 目前編輯中的設定。
    pub(crate) settings: DisplaySettings,
    /// 可供選取的已安裝字型（含同一家族的不同字重）。
    pub(crate) fonts: Vec<FontEntry>,
    /// 已套用到 egui 的設定；用來判斷是否需要重新套用。
    pub(crate) applied: Option<DisplaySettings>,
    /// 開啟對話框前的設定；Cancel / Esc 時要還原。
    pub(crate) original: DisplaySettings,
    /// 套用失敗的訊息。
    pub(crate) error: Option<String>,
    /// 提示訊息（例如所選家族沒有粗體字重）。
    pub(crate) notice: Option<String>,
    /// 編輯中的快速鍵；按 OK 才套用。
    pub(crate) keymap: Keymap,
    /// 正在等待使用者按鍵、要加快速鍵的指令。
    pub(crate) capturing: Option<Command>,
    /// 快速鍵分頁的搜尋過濾字串。
    pub(crate) shortcut_filter: String,
    /// 使用者是否於 General 分頁按了「清除指令歷史記錄」。
    pub(crate) clear_history: bool,
    /// 目前指令歷史記錄筆數（供 General 分頁顯示）。
    pub(crate) history_count: usize,
}

/// 設定對話框按下 OK 時回傳的完整結果。
pub(crate) struct SettingsSave {
    pub(crate) settings: DisplaySettings,
    pub(crate) keymap: Keymap,
    pub(crate) clear_history: bool,
}

/// 設定對話框回傳給 `App` 的結果。
pub(crate) enum SettingsOutcome {
    Keep,
    Cancel,
    Save(Box<SettingsSave>),
}

/// macOS 系統設定風格的配色（依淺色 / 深色模式）。
struct SettingsPalette {
    sidebar: Color32,
    card: Color32,
    card_stroke: Color32,
    separator: Color32,
    secondary: Color32,
    accent: Color32,
}

impl SettingsPalette {
    fn new(dark: bool) -> Self {
        if dark {
            Self {
                sidebar: Color32::from_gray(38),
                card: Color32::from_gray(46),
                card_stroke: Color32::from_gray(58),
                separator: Color32::from_gray(62),
                secondary: Color32::from_gray(160),
                accent: Color32::from_rgb(0x2F, 0x7C, 0xF6),
            }
        } else {
            Self {
                sidebar: Color32::from_gray(232),
                card: Color32::WHITE,
                card_stroke: Color32::from_gray(218),
                separator: Color32::from_gray(226),
                secondary: Color32::from_gray(110),
                accent: Color32::from_rgb(0x2F, 0x7C, 0xF6),
            }
        }
    }
}

fn error_red() -> Color32 {
    if skin::is_dark() {
        Color32::from_rgb(255, 120, 110)
    } else {
        Color32::from_rgb(190, 30, 30)
    }
}

/// 去掉標籤尾端的冒號（macOS 設定列不使用冒號）。
fn settings_label(text: &str) -> &str {
    text.trim_end_matches([':', '：'])
}

/// 版面仿 macOS「系統設定」：左側為帶彩色圖示的分類欄，右側為標題卡與圓角分組卡片。
pub(crate) fn render_settings_dialog(
    ctx: &egui::Context,
    dialog: &mut SettingsDialog,
    icons: &mut IconSet,
    apply_pending: impl FnOnce(&egui::Context, &mut SettingsDialog, &mut IconSet),
    restore_original: impl FnOnce(&egui::Context, &mut SettingsDialog, &mut IconSet),
) -> SettingsOutcome {
    let mut outcome = SettingsOutcome::Keep;
    let frame = egui::Frame::window(&ctx.global_style())
        .inner_margin(0.0)
        .corner_radius(12.0);
    egui::Window::new(tr!("Settings"))
        .title_bar(false)
        .frame(frame)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            let palette = SettingsPalette::new(ui.visuals().dark_mode);
            let sidebar_bg = ui.painter().add(egui::Shape::Noop);
            let mut sidebar_right = 0.0;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                // 左側分類欄（7 個分頁）。
                let sidebar = egui::Frame::NONE
                    .inner_margin(egui::Margin::symmetric(10, 14))
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(SETTINGS_SIDEBAR_WIDTH);
                            ui.spacing_mut().item_spacing.y = 2.0;
                            for (tab, label) in [
                                (SettingsTab::General, tr!("General")),
                                (SettingsTab::Display, tr!("Display")),
                                (SettingsTab::Appearance, tr!("Appearance")),
                                (SettingsTab::Operation, tr!("Operation")),
                                (SettingsTab::Tools, tr!("Tools & Viewer")),
                                (SettingsTab::Archives, tr!("Archives")),
                                (SettingsTab::Shortcuts, tr!("Shortcuts")),
                            ] {
                                if settings_sidebar_item(
                                    ui,
                                    &palette,
                                    tab,
                                    dialog.tab == tab,
                                    label,
                                )
                                .clicked()
                                {
                                    dialog.tab = tab;
                                    // 其他分頁不處理等待中的按鍵，離開時一併取消。
                                    if dialog.capturing.take().is_some() {
                                        dialog.notice = None;
                                    }
                                }
                            }
                        })
                    });
                sidebar_right = sidebar.response.rect.right();

                // 右側內容。
                egui::Frame::NONE
                    .inner_margin(egui::Margin::symmetric(18, 16))
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(SETTINGS_CONTENT_WIDTH);
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let max_height = (ctx.content_rect().height() - 210.0).max(200.0);
                            egui::ScrollArea::vertical()
                                .id_salt(("settings_scroll", dialog.tab))
                                .min_scrolled_height(max_height)
                                .max_height(max_height)
                                .show(ui, |ui| {
                                    ui.set_width(SETTINGS_CONTENT_WIDTH);
                                    settings_header(ui, &palette, dialog.tab);
                                    match dialog.tab {
                                        SettingsTab::General => {
                                            render_settings_general_tab(ui, &palette, dialog)
                                        }
                                        SettingsTab::Display => {
                                            render_settings_display_tab(ui, &palette, dialog)
                                        }
                                        SettingsTab::Appearance => render_settings_appearance_tab(
                                            ui, &palette, dialog, icons,
                                        ),
                                        SettingsTab::Operation => {
                                            render_settings_operation_tab(ui, &palette, dialog)
                                        }
                                        SettingsTab::Tools => {
                                            render_settings_tools_tab(ui, &palette, dialog)
                                        }
                                        SettingsTab::Archives => {
                                            render_settings_archives_tab(ui, &palette, dialog)
                                        }
                                        SettingsTab::Shortcuts => {
                                            render_settings_shortcuts_tab(ui, &palette, dialog)
                                        }
                                    }
                                });

                            if let Some(err) = &dialog.error {
                                ui.colored_label(error_red(), err);
                            }
                            if let Some(notice) = &dialog.notice {
                                ui.colored_label(palette.secondary, notice);
                            }

                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                if skin::button(ui, tr!("Restore defaults")).clicked() {
                                    restore_tab_defaults(dialog);
                                }
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    // 快速鍵分頁的 Enter 用於篩選與擷取按鍵，不當成確定。
                                    if skin::button_tone(ui, tr!("OK"), Tone::Blue).clicked()
                                        || (dialog.tab != SettingsTab::Shortcuts
                                            && crate::dialogs::focus::enter_pressed(ctx))
                                    {
                                        let settings = dialog.settings.clone();
                                        if settings.family.trim().is_empty()
                                            || fonts::find_font_file(
                                                &dialog.fonts,
                                                &settings.family,
                                            )
                                            .is_some()
                                        {
                                            outcome =
                                                SettingsOutcome::Save(Box::new(SettingsSave {
                                                    settings,
                                                    keymap: dialog.keymap.clone(),
                                                    clear_history: dialog.clear_history,
                                                }));
                                        } else {
                                            dialog.error = Some(tr!(
                                                "Font not found: {}",
                                                settings.family.trim()
                                            ));
                                        }
                                    }
                                    if skin::button(ui, tr!("Cancel")).clicked() {
                                        restore_original(ctx, dialog, icons);
                                        outcome = SettingsOutcome::Cancel;
                                    }
                                });
                            });
                        })
                    });
            });
            let window = ui.min_rect();
            let rect = egui::Rect::from_x_y_ranges(window.left()..=sidebar_right, window.y_range());
            ui.painter().set(
                sidebar_bg,
                egui::Shape::rect_filled(
                    rect,
                    egui::CornerRadius {
                        nw: 12,
                        sw: 12,
                        ne: 0,
                        se: 0,
                    },
                    palette.sidebar,
                ),
            );
            ui.painter().vline(
                sidebar_right,
                window.y_range(),
                Stroke::new(1.0, palette.separator),
            );
        });

    if matches!(outcome, SettingsOutcome::Keep) {
        apply_pending(ctx, dialog, icons);
    }
    outcome
}

/// 僅還原目前所在分頁的設定為預設值。
fn restore_tab_defaults(dialog: &mut SettingsDialog) {
    let def = AppPrefs::default();
    match dialog.tab {
        SettingsTab::General => {
            dialog.settings.prefs.restore_tabs_on_startup = def.restore_tabs_on_startup;
            dialog.settings.prefs.default_left_path = def.default_left_path;
            dialog.settings.prefs.default_right_path = def.default_right_path;
            dialog.settings.prefs.save_on_exit = def.save_on_exit;
            dialog.settings.prefs.auto_check_updates = def.auto_check_updates;
            dialog.settings.prefs.update_in_background = def.update_in_background;
            dialog.settings.prefs.command_history_limit = def.command_history_limit;
            dialog.settings.prefs.show_toolbar = def.show_toolbar;
            dialog.settings.prefs.show_menubar = def.show_menubar;
            dialog.settings.prefs.show_tray_icon = def.show_tray_icon;
            dialog.settings.prefs.show_drive_bar = def.show_drive_bar;
            dialog.settings.prefs.show_command_line = def.show_command_line;
            dialog.settings.prefs.show_function_bar = def.show_function_bar;
            dialog.settings.prefs.hide_single_tab = def.hide_single_tab;
            dialog.settings.prefs.show_tab_close = def.show_tab_close;
            dialog.settings.prefs.hidden_toolbar_buttons = def.hidden_toolbar_buttons;
            dialog.settings.prefs.hidden_bottom_buttons = def.hidden_bottom_buttons;
            dialog.clear_history = false;
        }
        SettingsTab::Display => {
            dialog.settings.family.clear();
            dialog.settings.size = DEFAULT_FONT_SIZE;
            dialog.settings.bold = false;
            dialog.settings.italic = false;
            dialog.settings.show_hidden = true;
            dialog.settings.dirs_first = true;
            dialog.settings.prefs.dirs_sort_by_name = def.dirs_sort_by_name;
            dialog.settings.prefs.natural_sort = def.natural_sort;
            dialog.settings.prefs.size_format = def.size_format;
            dialog.settings.prefs.date_format = def.date_format;
            dialog.settings.prefs.show_col_ext = def.show_col_ext;
            dialog.settings.prefs.show_col_size = def.show_col_size;
            dialog.settings.prefs.show_col_date = def.show_col_date;
            dialog.settings.prefs.show_col_attr = def.show_col_attr;
            dialog.settings.prefs.column_order = def.column_order;
            dialog.settings.prefs.col_width_ext = def.col_width_ext;
            dialog.settings.prefs.col_width_size = def.col_width_size;
            dialog.settings.prefs.col_width_date = def.col_width_date;
            dialog.settings.prefs.col_width_attr = def.col_width_attr;
            dialog.settings.prefs.left_view_mode = def.left_view_mode;
            dialog.settings.prefs.right_view_mode = def.right_view_mode;
            dialog.settings.prefs.panel_split_ratio = def.panel_split_ratio;
            dialog.settings.prefs.row_density = def.row_density;
        }
        SettingsTab::Appearance => {
            dialog.settings.theme = ThemeSettings::default();
            dialog.settings.dark_theme = ThemeSettings::dark_default();
            dialog.settings.theme_mode = ThemeMode::System;
            dialog.settings.icon_theme = IconTheme::default();
            dialog.settings.app_icon = AppIconStyle::default();
            dialog.settings.prefs.striped_rows = def.striped_rows;
            dialog.settings.prefs.show_file_icons = def.show_file_icons;
            dialog.settings.prefs.name_colors = def.name_colors;
        }
        SettingsTab::Operation => {
            dialog.settings.prefs.delete_to_trash = def.delete_to_trash;
            dialog.settings.prefs.confirm_delete = def.confirm_delete;
            dialog.settings.prefs.default_conflict_policy = def.default_conflict_policy;
            dialog.settings.prefs.confirm_transfer = def.confirm_transfer;
            dialog.settings.prefs.verify_copies = def.verify_copies;
            dialog.settings.prefs.single_click_open = def.single_click_open;
            dialog.settings.prefs.slow_click_rename = def.slow_click_rename;
            dialog.settings.prefs.right_click_select = def.right_click_select;
            dialog.settings.prefs.left_click_clears_selection = def.left_click_clears_selection;
        }
        SettingsTab::Tools => {
            dialog.settings.prefs.builtin_editor = def.builtin_editor;
            dialog.settings.prefs.external_editor = def.external_editor;
            dialog.settings.prefs.builtin_compare = def.builtin_compare;
            dialog.settings.prefs.external_compare = def.external_compare;
            dialog.settings.prefs.toolbar_commands = def.toolbar_commands;
            dialog.settings.prefs.external_terminal = def.external_terminal;
            dialog.settings.prefs.viewer_word_wrap = def.viewer_word_wrap;
            dialog.settings.prefs.viewer_font_size = def.viewer_font_size;
            dialog.settings.prefs.viewer_tab_width = def.viewer_tab_width;
            dialog.settings.prefs.quick_view_markdown = def.quick_view_markdown;
            dialog.settings.prefs.quick_view_window = def.quick_view_window;
            dialog.settings.prefs.viewer_max_mb = def.viewer_max_mb;
        }
        SettingsTab::Archives => {
            dialog.settings.prefs.default_pack_format = def.default_pack_format;
            dialog.settings.prefs.zip_compress_default = def.zip_compress_default;
            dialog.settings.prefs.archive_open_action = def.archive_open_action;
            dialog.settings.prefs.extract_to_subfolder = def.extract_to_subfolder;
            dialog.settings.prefs.rar_path = def.rar_path;
            dialog.settings.prefs.unrar_path = def.unrar_path;
            dialog.settings.prefs.external_rar = def.external_rar;
        }
        SettingsTab::Shortcuts => {
            dialog.keymap = Keymap::default();
            dialog.capturing = None;
            dialog.notice = None;
        }
    }
}

/// 分類圖示：漸層圓角方塊＋簡潔符號。
fn paint_settings_icon(painter: &egui::Painter, rect: egui::Rect, tab: SettingsTab) {
    let radius = rect.width() * 0.24;
    let (top, bottom) = match tab {
        SettingsTab::General => (
            Color32::from_rgb(0x8E, 0x98, 0xA6),
            Color32::from_rgb(0x52, 0x5B, 0x67),
        ),
        SettingsTab::Display => (
            Color32::from_rgb(0x6C, 0xB4, 0xFF),
            Color32::from_rgb(0x1F, 0x6F, 0xEB),
        ),
        SettingsTab::Appearance => (
            Color32::from_rgb(0xC9, 0x8B, 0xFF),
            Color32::from_rgb(0x84, 0x3F, 0xE0),
        ),
        SettingsTab::Operation => (
            Color32::from_rgb(0x57, 0xD1, 0x82),
            Color32::from_rgb(0x1F, 0x9A, 0x4E),
        ),
        SettingsTab::Tools => (
            Color32::from_rgb(0x4E, 0xC5, 0xD4),
            Color32::from_rgb(0x1D, 0x80, 0x96),
        ),
        SettingsTab::Archives => (
            Color32::from_rgb(0xFF, 0xB8, 0x5C),
            Color32::from_rgb(0xD9, 0x77, 0x1E),
        ),
        SettingsTab::Shortcuts => (
            Color32::from_rgb(0x9A, 0xA3, 0xAE),
            Color32::from_rgb(0x5A, 0x62, 0x6C),
        ),
    };
    painter.add(skin::gradient_shape(
        rect,
        radius,
        &[(0.0, top), (1.0, bottom)],
    ));
    match tab {
        SettingsTab::General => {
            // 齒輪圓環圖示。
            let c = rect.center();
            let r = rect.width() * 0.26;
            painter.circle_stroke(c, r, Stroke::new(rect.width() * 0.1, Color32::WHITE));
            painter.circle_filled(c, rect.width() * 0.08, Color32::WHITE);
        }
        SettingsTab::Display => {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "Aa",
                FontId::proportional(rect.height() * 0.5),
                Color32::WHITE,
            );
        }
        SettingsTab::Appearance => {
            let r = rect.width() * 0.17;
            let c = rect.center();
            let d = rect.width() * 0.16;
            for (offset, color) in [
                (Vec2::new(0.0, -d), Color32::from_rgb(0xFF, 0x5F, 0x57)),
                (Vec2::new(-d, d * 0.75), Color32::from_rgb(0x28, 0xC8, 0x40)),
                (Vec2::new(d, d * 0.75), Color32::from_rgb(0x3B, 0x8E, 0xFF)),
            ] {
                painter.circle(c + offset, r, color, Stroke::new(1.0, Color32::WHITE));
            }
        }
        SettingsTab::Operation => {
            // 純向量繪製雙向水平箭頭（不依賴字型字形）。
            let stroke = Stroke::new((rect.width() * 0.08).max(1.4), Color32::WHITE);
            let left = rect.left() + rect.width() * 0.22;
            let right = rect.right() - rect.width() * 0.22;
            let y_top = rect.center().y - rect.height() * 0.14;
            let y_bot = rect.center().y + rect.height() * 0.14;
            let head = rect.width() * 0.13;
            // 上方往右箭頭
            painter.line_segment([egui::pos2(left, y_top), egui::pos2(right, y_top)], stroke);
            painter.line_segment(
                [
                    egui::pos2(right - head, y_top - head * 0.7),
                    egui::pos2(right, y_top),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(right - head, y_top + head * 0.7),
                    egui::pos2(right, y_top),
                ],
                stroke,
            );
            // 下方往左箭頭
            painter.line_segment([egui::pos2(left, y_bot), egui::pos2(right, y_bot)], stroke);
            painter.line_segment(
                [
                    egui::pos2(left + head, y_bot - head * 0.7),
                    egui::pos2(left, y_bot),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(left + head, y_bot + head * 0.7),
                    egui::pos2(left, y_bot),
                ],
                stroke,
            );
        }
        SettingsTab::Tools => {
            // 命令提示符號「>_」。
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                ">_",
                FontId::monospace(rect.height() * 0.44),
                Color32::WHITE,
            );
        }
        SettingsTab::Archives => {
            // 壓縮包箱盒外框＋拉鍊線。
            let box_rect = rect.shrink(rect.width() * 0.22);
            painter.rect_stroke(
                box_rect,
                rect.width() * 0.08,
                Stroke::new(rect.width() * 0.08, Color32::WHITE),
                egui::StrokeKind::Inside,
            );
            painter.vline(
                box_rect.center().x,
                box_rect.y_range(),
                Stroke::new(rect.width() * 0.07, Color32::WHITE),
            );
        }
        SettingsTab::Shortcuts => {
            let cap = rect.shrink(rect.width() * 0.2);
            painter.rect_filled(cap, rect.width() * 0.1, Color32::WHITE);
            painter.text(
                cap.center(),
                Align2::CENTER_CENTER,
                "Fn",
                FontId::proportional(rect.height() * 0.32),
                Color32::from_rgb(0x5A, 0x62, 0x6C),
            );
        }
    }
}

/// 側欄的一列：圖示 + 名稱；選取時為藍色圓角底、白字。
fn settings_sidebar_item(
    ui: &mut egui::Ui,
    palette: &SettingsPalette,
    tab: SettingsTab,
    selected: bool,
    label: &str,
) -> egui::Response {
    let height = ui.text_style_height(&TextStyle::Body).max(20.0) + 12.0;
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), height),
        egui::Sense::click(),
    );
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, selected, label));
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, 8.0, palette.accent);
    } else if response.hovered() {
        painter.rect_filled(rect, 8.0, Color32::from_black_alpha(18));
    }
    let icon = egui::Rect::from_min_size(
        egui::Pos2::new(rect.left() + 8.0, rect.center().y - 11.0),
        Vec2::splat(22.0),
    );
    paint_settings_icon(painter, icon, tab);
    let color = if selected {
        Color32::WHITE
    } else {
        ui.visuals().text_color()
    };
    painter.text(
        egui::Pos2::new(icon.right() + 9.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        TextStyle::Body.resolve(ui.style()),
        color,
    );
    response
}

/// 右側頂端的標題卡：大圖示、粗體標題與說明。
fn settings_header(ui: &mut egui::Ui, palette: &SettingsPalette, tab: SettingsTab) {
    let (title, description) = match tab {
        SettingsTab::General => (
            tr!("General"),
            tr!("Configure startup folders, session persistence and visible interface bars."),
        ),
        SettingsTab::Display => (
            tr!("Display"),
            tr!("Choose language, font, sorting rules, columns and date/size formats."),
        ),
        SettingsTab::Appearance => (
            tr!("Appearance"),
            tr!("Choose light, dark or automatic appearance and customize colors and icons."),
        ),
        SettingsTab::Operation => (
            tr!("Operation"),
            tr!("Configure delete behavior, conflict handling, confirmations and mouse selection."),
        ),
        SettingsTab::Tools => (
            tr!("Tools & Viewer"),
            tr!("Configure external editor, terminal, built-in F3 viewer and Quick View."),
        ),
        SettingsTab::Archives => (
            tr!("Archives"),
            tr!("Configure ZIP packing defaults, double-click action and extraction behavior."),
        ),
        SettingsTab::Shortcuts => (
            tr!("Shortcuts"),
            tr!("Click + and press keys to add a shortcut; click a shortcut to remove it."),
        ),
    };
    settings_card(ui, palette, |ui| {
        ui.vertical_centered(|ui| {
            ui.add_space(10.0);
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(52.0), egui::Sense::hover());
            paint_settings_icon(ui.painter(), rect, tab);
            ui.add_space(4.0);
            ui.label(RichText::new(title).heading().strong());
            ui.label(RichText::new(description).color(palette.secondary));
            ui.add_space(8.0);
        });
    });
}

/// 分組小標題（置於卡片上方）。
fn settings_section_title(ui: &mut egui::Ui, palette: &SettingsPalette, text: &str) {
    ui.label(RichText::new(text).color(palette.secondary).small());
    ui.add_space(4.0);
}

/// 圓角分組卡片。
fn settings_card(ui: &mut egui::Ui, palette: &SettingsPalette, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::NONE
        .fill(palette.card)
        .stroke(Stroke::new(1.0, palette.card_stroke))
        .corner_radius(10.0)
        .inner_margin(egui::Margin::symmetric(14, 2))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            add(ui);
        });
    ui.add_space(10.0);
}

/// 卡片中的一列：左邊標籤，右邊控制項。
fn settings_row(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_height(36.0);
        ui.label(settings_label(label));
        ui.with_layout(Layout::right_to_left(Align::Center), add);
    });
}

/// 卡片中的勾選列。
fn settings_checkbox_row(ui: &mut egui::Ui, checked: &mut bool, label: &str) {
    ui.horizontal(|ui| {
        ui.set_min_height(34.0);
        skin::checkbox(ui, checked, label);
    });
}

/// 卡片中各列之間的細分隔線。
fn settings_row_separator(ui: &mut egui::Ui, palette: &SettingsPalette) {
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        Stroke::new(1.0, palette.separator),
    );
}

// =========================================================================
// 1. General 分頁
// =========================================================================

fn render_settings_general_tab(
    ui: &mut egui::Ui,
    palette: &SettingsPalette,
    dialog: &mut SettingsDialog,
) {
    let prefs = &mut dialog.settings.prefs;

    settings_section_title(ui, palette, tr!("Startup & Session"));
    settings_card(ui, palette, |ui| {
        settings_checkbox_row(
            ui,
            &mut prefs.restore_tabs_on_startup,
            tr!("Restore tabs and folders on startup"),
        );
        if !prefs.restore_tabs_on_startup {
            settings_row_separator(ui, palette);
            settings_row(ui, tr!("Default left folder:"), |ui| {
                skin::field(
                    ui,
                    egui::TextEdit::singleline(&mut prefs.default_left_path)
                        .desired_width(240.0)
                        .hint_text(tr!("Leave empty for system default")),
                );
            });
            settings_row_separator(ui, palette);
            settings_row(ui, tr!("Default right folder:"), |ui| {
                skin::field(
                    ui,
                    egui::TextEdit::singleline(&mut prefs.default_right_path)
                        .desired_width(240.0)
                        .hint_text(tr!("Leave empty for system default")),
                );
            });
        }
        settings_row_separator(ui, palette);
        settings_checkbox_row(
            ui,
            &mut prefs.save_on_exit,
            tr!("Save window size and tabs on exit"),
        );
        #[cfg(feature = "update-check")]
        {
            settings_row_separator(ui, palette);
            settings_checkbox_row(
                ui,
                &mut prefs.auto_check_updates,
                tr!("Automatically check for updates"),
            );
            // Windows 鎖定執行中執行檔，僅支援先關閉再安裝；macOS / Linux 可選背景更新。
            #[cfg(not(windows))]
            {
                settings_row_separator(ui, palette);
                settings_row(ui, tr!("Update install mode:"), |ui| {
                    let selected = if prefs.update_in_background {
                        tr!("Update in background")
                    } else {
                        tr!("Close and restart automatically")
                    };
                    egui::ComboBox::from_id_salt("settings_update_install_mode")
                        .width(240.0)
                        .selected_text(selected)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut prefs.update_in_background,
                                false,
                                tr!("Close and restart automatically"),
                            );
                            ui.selectable_value(
                                &mut prefs.update_in_background,
                                true,
                                tr!("Update in background"),
                            );
                        });
                });
            }
        }
        settings_row_separator(ui, palette);
        settings_row(ui, tr!("Command history limit:"), |ui| {
            let clear_label = if dialog.clear_history {
                tr!("Will clear on OK")
            } else {
                tr!("Clear history")
            };
            if skin::enabled_button(
                ui,
                !dialog.clear_history && dialog.history_count > 0,
                clear_label,
                Tone::Silver,
            )
            .clicked()
            {
                dialog.clear_history = true;
            }
            ui.add(
                egui::DragValue::new(&mut prefs.command_history_limit)
                    .range(MIN_HISTORY_LIMIT..=MAX_HISTORY_LIMIT)
                    .speed(5),
            );
        });
    });

    settings_section_title(ui, palette, tr!("Interface Layout"));
    settings_card(ui, palette, |ui| {
        settings_checkbox_row(ui, &mut prefs.show_toolbar, tr!("Show top toolbar"));
        settings_row_separator(ui, palette);
        // macOS 由原生選單列（NSMenu）提供選單，視窗內選單列只給其他平台。
        if !cfg!(target_os = "macos") {
            settings_checkbox_row(ui, &mut prefs.show_menubar, tr!("Show menu bar"));
            settings_row_separator(ui, palette);
        }
        if cfg!(any(
            target_os = "macos",
            target_os = "linux",
            target_os = "windows"
        )) {
            settings_checkbox_row(ui, &mut prefs.show_tray_icon, tr!("Show tray icon"));
            settings_row_separator(ui, palette);
        }
        settings_checkbox_row(
            ui,
            &mut prefs.show_drive_bar,
            tr!("Show a button for every drive (off: drop-down)"),
        );
        settings_row_separator(ui, palette);
        settings_checkbox_row(
            ui,
            &mut prefs.show_function_bar,
            tr!("Show function key bar (F2-F8)"),
        );
        settings_row_separator(ui, palette);
        settings_checkbox_row(ui, &mut prefs.show_command_line, tr!("Show command line"));
        settings_row_separator(ui, palette);
        settings_checkbox_row(
            ui,
            &mut prefs.hide_single_tab,
            tr!("Hide tab bar when only one tab is open"),
        );
        settings_row_separator(ui, palette);
        settings_checkbox_row(
            ui,
            &mut prefs.show_tab_close,
            tr!("Show close button on tabs"),
        );
    });

    if prefs.show_toolbar {
        settings_section_title(ui, palette, tr!("Toolbar Buttons"));
        let items = ToolbarButton::ALL.map(|btn| (btn, toolbar_button_label(btn)));
        visible_buttons_card(ui, palette, &mut prefs.hidden_toolbar_buttons, &items);
    }

    if prefs.show_function_bar {
        settings_section_title(ui, palette, tr!("Bottom Bar Buttons"));
        let items = BOTTOM_BUTTONS.map(|command| (command, command.name()));
        visible_buttons_card(ui, palette, &mut prefs.hidden_bottom_buttons, &items);
    }
}

/// 逐一勾選要顯示的按鈕；取消勾選的項目記入 `hidden`。
fn visible_buttons_card<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    palette: &SettingsPalette,
    hidden: &mut Vec<T>,
    items: &[(T, &'static str)],
) {
    settings_card(ui, palette, |ui| {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(12.0, 6.0);
            for &(item, label) in items {
                let mut visible = !hidden.contains(&item);
                if skin::checkbox(ui, &mut visible, label).changed() {
                    if visible {
                        hidden.retain(|h| *h != item);
                    } else {
                        hidden.push(item);
                    }
                }
            }
        });
        ui.add_space(6.0);
    });
}

fn toolbar_button_label(btn: ToolbarButton) -> &'static str {
    match btn {
        ToolbarButton::Back => tr!("Back"),
        ToolbarButton::Forward => tr!("Forward"),
        ToolbarButton::Help => tr!("Help"),
        ToolbarButton::Settings => tr!("Settings"),
        ToolbarButton::Filter => tr!("Filter"),
        ToolbarButton::SelectMask => tr!("Select"),
        ToolbarButton::Drive => tr!("Drives"),
        ToolbarButton::Hotlist => tr!("Hotlist"),
        ToolbarButton::QuickView => tr!("Quick View"),
        ToolbarButton::Find => tr!("Find"),
        ToolbarButton::Compare => tr!("Compare"),
        ToolbarButton::Sync => tr!("Sync"),
        ToolbarButton::CompareLists => tr!("Compare Lists"),
        ToolbarButton::HideSame => tr!("Hide Same"),
        ToolbarButton::Checksum => tr!("Checksum"),
        ToolbarButton::Split => tr!("Split"),
        ToolbarButton::Queue => tr!("Queue"),
        ToolbarButton::Remote => tr!("Remote"),
        ToolbarButton::Terminal => tr!("Terminal"),
    }
}

fn view_mode_label(mode: ViewMode) -> &'static str {
    match mode {
        ViewMode::Full => tr!("Full (Details)"),
        ViewMode::Brief => tr!("Brief (Names only)"),
        ViewMode::Thumbnails => tr!("Thumbnails"),
    }
}

// =========================================================================
// 2. Display 分頁
// =========================================================================

fn size_format_label(fmt: SizeFormat) -> &'static str {
    match fmt {
        SizeFormat::Exact => tr!("Exact bytes (1,234,567)"),
        SizeFormat::Auto => tr!("Auto units (1.2 MB)"),
        SizeFormat::Kilobytes => tr!("Kilobytes (1,206 KB)"),
    }
}

fn date_format_label(fmt: DateFormat) -> &'static str {
    match fmt {
        DateFormat::Standard => tr!("YYYY-MM-DD HH:MM"),
        DateFormat::WithSeconds => tr!("YYYY-MM-DD HH:MM:SS"),
        DateFormat::DateOnly => tr!("YYYY-MM-DD"),
    }
}

fn row_density_label(density: RowDensity) -> &'static str {
    match density {
        RowDensity::Compact => tr!("Compact"),
        RowDensity::Normal => tr!("Normal"),
        RowDensity::Comfortable => tr!("Comfortable"),
    }
}

fn render_settings_display_tab(
    ui: &mut egui::Ui,
    palette: &SettingsPalette,
    dialog: &mut SettingsDialog,
) {
    settings_card(ui, palette, |ui| {
        settings_row(ui, tr!("Language:"), |ui| {
            egui::ComboBox::from_id_salt("settings_language")
                .selected_text(dialog.settings.language.native_name())
                .show_ui(ui, |ui| {
                    for lang in Language::ALL {
                        ui.selectable_value(
                            &mut dialog.settings.language,
                            lang,
                            lang.native_name(),
                        );
                    }
                });
        });
    });

    settings_section_title(ui, palette, tr!("Font"));
    settings_card(ui, palette, |ui| {
        settings_row(ui, tr!("Font:"), |ui| {
            egui::ComboBox::from_id_salt("settings_font_family")
                .width(240.0)
                .selected_text(if dialog.settings.family.trim().is_empty() {
                    tr!("(built-in)").to_string()
                } else {
                    dialog.settings.family.trim().to_string()
                })
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(
                            dialog.settings.family.trim().is_empty(),
                            tr!("(built-in)"),
                        )
                        .clicked()
                    {
                        dialog.settings.family.clear();
                    }
                    ui.separator();
                    egui::ScrollArea::vertical()
                        .max_height(160.0)
                        .show(ui, |ui| {
                            for name in fonts::family_names(&dialog.fonts) {
                                let selected = dialog.settings.family.trim() == name;
                                if ui.selectable_label(selected, &name).clicked() {
                                    dialog.settings.family = name.clone();
                                }
                            }
                        });
                });
        });
        settings_row_separator(ui, palette);
        settings_row(ui, tr!("Font name:"), |ui| {
            skin::field(
                ui,
                egui::TextEdit::singleline(&mut dialog.settings.family)
                    .desired_width(240.0)
                    .hint_text(tr!("Family name, e.g. Consolas")),
            );
        });
        settings_row_separator(ui, palette);
        settings_row(ui, tr!("Size:"), |ui| {
            ui.label("pt");
            ui.add(
                egui::DragValue::new(&mut dialog.settings.size)
                    .range(MIN_FONT_SIZE..=MAX_FONT_SIZE)
                    .speed(0.5),
            );
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
            for preset in [8.0f32, 10.0, 12.0, 14.0, 16.0, 18.0, 20.0, 24.0] {
                if skin::button(ui, &format!("{preset:.0}")).clicked() {
                    dialog.settings.size = preset;
                }
            }
        });
        ui.add_space(8.0);
        settings_row_separator(ui, palette);
        settings_checkbox_row(
            ui,
            &mut dialog.settings.bold,
            tr!("Bold (use the bold face of this family)"),
        );
        settings_row_separator(ui, palette);
        settings_checkbox_row(
            ui,
            &mut dialog.settings.italic,
            tr!("Italic (use the italic face of this family)"),
        );
    });

    settings_card(ui, palette, |ui| {
        ui.add_space(8.0);
        ui.label(RichText::new(settings_label(tr!("Preview:"))).color(palette.secondary));
        ui.add_space(4.0);
        ui.add(egui::Label::new(
            RichText::new(tr!(
                "The quick brown fox jumps over the lazy dog 0123456789"
            ))
            .size(dialog.settings.size),
        ));
        ui.add_space(8.0);
    });

    settings_section_title(ui, palette, tr!("File List & Sorting"));
    settings_card(ui, palette, |ui| {
        settings_checkbox_row(
            ui,
            &mut dialog.settings.show_hidden,
            tr!("Show hidden and system files"),
        );
        settings_row_separator(ui, palette);
        settings_checkbox_row(
            ui,
            &mut dialog.settings.dirs_first,
            tr!("Always show folders before files"),
        );
        settings_row_separator(ui, palette);
        settings_checkbox_row(
            ui,
            &mut dialog.settings.prefs.dirs_sort_by_name,
            tr!("Always sort folders by name"),
        );
        settings_row_separator(ui, palette);
        settings_checkbox_row(
            ui,
            &mut dialog.settings.prefs.natural_sort,
            tr!("Natural sorting (file2 before file10)"),
        );
    });

    settings_section_title(ui, palette, tr!("Formats & Columns"));
    settings_card(ui, palette, |ui| {
        let prefs = &mut dialog.settings.prefs;
        settings_row(ui, tr!("Size format:"), |ui| {
            egui::ComboBox::from_id_salt("settings_size_format")
                .width(210.0)
                .selected_text(size_format_label(prefs.size_format))
                .show_ui(ui, |ui| {
                    for fmt in SizeFormat::ALL {
                        ui.selectable_value(&mut prefs.size_format, fmt, size_format_label(fmt));
                    }
                });
        });
        settings_row_separator(ui, palette);
        settings_row(ui, tr!("Date format:"), |ui| {
            egui::ComboBox::from_id_salt("settings_date_format")
                .width(210.0)
                .selected_text(date_format_label(prefs.date_format))
                .show_ui(ui, |ui| {
                    for fmt in DateFormat::ALL {
                        ui.selectable_value(&mut prefs.date_format, fmt, date_format_label(fmt));
                    }
                });
        });
        settings_row_separator(ui, palette);
        settings_row(ui, tr!("Row density:"), |ui| {
            egui::ComboBox::from_id_salt("settings_row_density")
                .width(210.0)
                .selected_text(row_density_label(prefs.row_density))
                .show_ui(ui, |ui| {
                    for d in RowDensity::ALL {
                        ui.selectable_value(&mut prefs.row_density, d, row_density_label(d));
                    }
                });
        });
        settings_row_separator(ui, palette);
        ui.add_space(6.0);
        ui.label(
            RichText::new(tr!("Custom columns (visibility, order, width)"))
                .color(palette.secondary),
        );
        ui.add_space(4.0);
        let mut swap_action: Option<(usize, usize)> = None;
        let col_count = prefs.column_order.len();
        for idx in 0..col_count {
            let col = prefs.column_order[idx];
            let (label, checked, width) = match col {
                ColumnKind::Ext => (
                    tr!("Ext"),
                    &mut prefs.show_col_ext,
                    &mut prefs.col_width_ext,
                ),
                ColumnKind::Size => (
                    tr!("Size"),
                    &mut prefs.show_col_size,
                    &mut prefs.col_width_size,
                ),
                ColumnKind::Date => (
                    tr!("Date"),
                    &mut prefs.show_col_date,
                    &mut prefs.col_width_date,
                ),
                ColumnKind::Attr => (
                    tr!("Attr"),
                    &mut prefs.show_col_attr,
                    &mut prefs.col_width_attr,
                ),
            };
            ui.horizontal(|ui| {
                ui.set_min_height(28.0);
                skin::checkbox(ui, checked, label);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if skin::enabled_button(ui, idx + 1 < col_count, "v", Tone::Silver)
                        .on_hover_text(tr!("Move column right"))
                        .clicked()
                    {
                        swap_action = Some((idx, idx + 1));
                    }
                    if skin::enabled_button(ui, idx > 0, "^", Tone::Silver)
                        .on_hover_text(tr!("Move column left"))
                        .clicked()
                    {
                        swap_action = Some((idx - 1, idx));
                    }
                    ui.label("px");
                    ui.add(
                        egui::DragValue::new(width)
                            .range(MIN_COL_WIDTH..=MAX_COL_WIDTH)
                            .speed(2.0),
                    );
                });
            });
        }
        if let Some((a, b)) = swap_action {
            prefs.column_order.swap(a, b);
        }
        ui.add_space(6.0);
    });

    settings_section_title(ui, palette, tr!("Per-Panel View & Split"));
    settings_card(ui, palette, |ui| {
        let prefs = &mut dialog.settings.prefs;
        settings_row(ui, tr!("Left panel view mode:"), |ui| {
            egui::ComboBox::from_id_salt("settings_left_view_mode")
                .width(190.0)
                .selected_text(view_mode_label(prefs.left_view_mode))
                .show_ui(ui, |ui| {
                    for mode in ViewMode::ALL {
                        ui.selectable_value(&mut prefs.left_view_mode, mode, view_mode_label(mode));
                    }
                });
        });
        settings_row_separator(ui, palette);
        settings_row(ui, tr!("Right panel view mode:"), |ui| {
            egui::ComboBox::from_id_salt("settings_right_view_mode")
                .width(190.0)
                .selected_text(view_mode_label(prefs.right_view_mode))
                .show_ui(ui, |ui| {
                    for mode in ViewMode::ALL {
                        ui.selectable_value(
                            &mut prefs.right_view_mode,
                            mode,
                            view_mode_label(mode),
                        );
                    }
                });
        });
        settings_row_separator(ui, palette);
        settings_row(ui, tr!("Left panel width (%):"), |ui| {
            if skin::button(ui, "50%").clicked() {
                prefs.panel_split_ratio = DEFAULT_PANEL_SPLIT_RATIO;
            }
            let mut pct = (prefs.panel_split_ratio * 100.0).round();
            if ui
                .add(
                    egui::DragValue::new(&mut pct)
                        .range((MIN_PANEL_SPLIT_RATIO * 100.0)..=(MAX_PANEL_SPLIT_RATIO * 100.0))
                        .speed(1.0)
                        .suffix("%"),
                )
                .changed()
            {
                prefs.panel_split_ratio =
                    (pct / 100.0).clamp(MIN_PANEL_SPLIT_RATIO, MAX_PANEL_SPLIT_RATIO);
            }
        });
    });
}

// =========================================================================
// 3. Appearance 分頁
// =========================================================================

fn icon_theme_label(theme: IconTheme) -> &'static str {
    match theme {
        IconTheme::CraftedSkeuo => tr!("Crafted (Classic Pro)"),
        IconTheme::MacOs3D => tr!("macOS 3D Glass"),
        IconTheme::ModernDuotone => tr!("Modern Duotone"),
        IconTheme::Classic => tr!("Built-in Classic"),
    }
}

fn app_icon_label(style: AppIconStyle) -> &'static str {
    match style {
        AppIconStyle::SplitSlate | AppIconStyle::SplitBlue => tr!("Dual List"),
        AppIconStyle::FolioRust | AppIconStyle::FolioBlue => tr!("Folio"),
        AppIconStyle::GlassRust | AppIconStyle::GlassBlue => tr!("Glass"),
        AppIconStyle::RibbonRust | AppIconStyle::RibbonBlue => tr!("Ribbon"),
        AppIconStyle::TabsRust | AppIconStyle::TabsBlue => tr!("Tabs"),
        AppIconStyle::StarRust | AppIconStyle::StarBlue => tr!("Star"),
        AppIconStyle::RustCopper => tr!("Rust Copper"),
        AppIconStyle::DualPane => tr!("Dual Pane"),
        AppIconStyle::ClassicCompass => tr!("Classic"),
        AppIconStyle::LiquidGlass => tr!("Liquid Glass"),
    }
}

fn render_settings_appearance_tab(
    ui: &mut egui::Ui,
    palette: &SettingsPalette,
    dialog: &mut SettingsDialog,
    icons: &IconSet,
) {
    settings_card(ui, palette, |ui| {
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label(tr!("Appearance"));
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                for mode in ThemeMode::ALL.into_iter().rev() {
                    let label = match mode {
                        ThemeMode::System => tr!("Auto"),
                        ThemeMode::Light => tr!("Light"),
                        ThemeMode::Dark => tr!("Dark"),
                    };
                    let selected = dialog.settings.theme_mode == mode;
                    if theme_mode_tile(ui, palette, mode, selected, label).clicked() {
                        dialog.settings.theme_mode = mode;
                    }
                }
            });
        });
        ui.add_space(10.0);
    });

    let editing_dark = skin::is_dark();
    settings_section_title(
        ui,
        palette,
        if editing_dark {
            tr!("Colors for dark appearance")
        } else {
            tr!("Colors for light appearance")
        },
    );
    let theme = if editing_dark {
        &mut dialog.settings.dark_theme
    } else {
        &mut dialog.settings.theme
    };
    settings_card(ui, palette, |ui| {
        let rows: [(&str, &mut Color32); 4] = [
            (tr!("Panel background:"), &mut theme.panel_bg),
            (tr!("Text color:"), &mut theme.text),
            (tr!("Selection color:"), &mut theme.selection),
            (tr!("Marked files color:"), &mut theme.marked),
        ];
        for (index, (label, color)) in rows.into_iter().enumerate() {
            if index > 0 {
                settings_row_separator(ui, palette);
            }
            settings_row(ui, label, |ui| {
                egui::color_picker::color_edit_button_srgba(
                    ui,
                    color,
                    egui::color_picker::Alpha::Opaque,
                );
            });
        }
    });

    settings_section_title(ui, palette, tr!("List & Icons"));
    settings_card(ui, palette, |ui| {
        settings_checkbox_row(
            ui,
            &mut dialog.settings.prefs.striped_rows,
            tr!("Alternating row colors (zebra stripes)"),
        );
        settings_row_separator(ui, palette);
        settings_checkbox_row(
            ui,
            &mut dialog.settings.prefs.show_file_icons,
            tr!("Show file and folder icons in list"),
        );
        settings_row_separator(ui, palette);
        settings_row(ui, tr!("Icon theme:"), |ui| {
            egui::ComboBox::from_id_salt("settings_icon_theme")
                .width(210.0)
                .selected_text(icon_theme_label(dialog.settings.icon_theme))
                .show_ui(ui, |ui| {
                    for icon_theme in IconTheme::ALL {
                        ui.selectable_value(
                            &mut dialog.settings.icon_theme,
                            icon_theme,
                            icon_theme_label(icon_theme),
                        );
                    }
                });
        });
        settings_row_separator(ui, palette);
        ui.add_space(10.0);
        ui.label(tr!("App icon"));
        ui.add_space(8.0);
        for (group_title, styles, tile_w, spacing) in [
            (
                tr!("Rust Slate"),
                AppIconStyle::RUST_SERIES.as_slice(),
                66.0,
                8.0,
            ),
            (
                tr!("Cool Blue"),
                AppIconStyle::BLUE_SERIES.as_slice(),
                66.0,
                8.0,
            ),
            (
                tr!("Classic Series"),
                AppIconStyle::CLASSIC_SERIES.as_slice(),
                84.0,
                14.0,
            ),
        ] {
            ui.label(
                RichText::new(group_title)
                    .size(11.5)
                    .color(palette.secondary),
            );
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = spacing;
                for &style in styles {
                    let selected = dialog.settings.app_icon == style;
                    if app_icon_tile(
                        ui,
                        palette,
                        icons,
                        style,
                        selected,
                        app_icon_label(style),
                        tile_w,
                    )
                    .clicked()
                    {
                        dialog.settings.app_icon = style;
                    }
                }
            });
            ui.add_space(8.0);
        }
        ui.add_space(2.0);
    });

    settings_section_title(ui, palette, tr!("File Name Colors"));
    settings_card(ui, palette, |ui| {
        ui.add_space(6.0);
        render_name_colors(ui, &mut dialog.settings.prefs.name_colors);
        ui.add_space(6.0);
    });
}

/// 檔名顏色規則的編輯清單；依序比對，第一個符合者生效。
fn render_name_colors(ui: &mut egui::Ui, rules: &mut Vec<NameColor>) {
    let mut move_up = None;
    let mut remove = None;
    for (index, rule) in rules.iter_mut().enumerate() {
        ui.push_id(("name_color", index), |ui| {
            ui.horizontal(|ui| {
                ui.color_edit_button_srgb(&mut rule.color);
                skin::field(
                    ui,
                    egui::TextEdit::singleline(&mut rule.mask)
                        .desired_width(300.0)
                        .hint_text(tr!("File mask, e.g. *.zip;*.7z")),
                );
                if skin::enabled_button(ui, index > 0, tr!("Move up"), Tone::Silver).clicked() {
                    move_up = Some(index);
                }
                if skin::button_tone(ui, tr!("Remove"), Tone::Red).clicked() {
                    remove = Some(index);
                }
            });
        });
        ui.add_space(2.0);
    }
    if let Some(index) = move_up {
        rules.swap(index - 1, index);
    }
    if let Some(index) = remove {
        rules.remove(index);
    }
    if skin::button(ui, tr!("Add color rule")).clicked() {
        rules.push(NameColor {
            mask: String::new(),
            color: [0x2f, 0x7c, 0xf6],
        });
    }
}

// =========================================================================
// 4. Operation 分頁
// =========================================================================

fn conflict_policy_label(policy: DefaultConflictPolicy) -> &'static str {
    match policy {
        DefaultConflictPolicy::Ask => tr!("Ask every time"),
        DefaultConflictPolicy::Overwrite => tr!("Overwrite existing files"),
        DefaultConflictPolicy::Skip => tr!("Skip existing files"),
    }
}

fn render_settings_operation_tab(
    ui: &mut egui::Ui,
    palette: &SettingsPalette,
    dialog: &mut SettingsDialog,
) {
    let prefs = &mut dialog.settings.prefs;

    settings_section_title(ui, palette, tr!("Delete & Safety"));
    settings_card(ui, palette, |ui| {
        settings_checkbox_row(
            ui,
            &mut prefs.delete_to_trash,
            tr!("Move deleted files to Trash / Recycle Bin by default"),
        );
        settings_row_separator(ui, palette);
        settings_checkbox_row(
            ui,
            &mut prefs.confirm_delete,
            tr!("Ask confirmation before moving to Trash (permanent delete always confirms)"),
        );
    });

    settings_section_title(ui, palette, tr!("Copy & Move (F5 / F6)"));
    settings_card(ui, palette, |ui| {
        settings_row(ui, tr!("When destination exists:"), |ui| {
            egui::ComboBox::from_id_salt("settings_conflict_policy")
                .width(210.0)
                .selected_text(conflict_policy_label(prefs.default_conflict_policy))
                .show_ui(ui, |ui| {
                    for p in DefaultConflictPolicy::ALL {
                        ui.selectable_value(
                            &mut prefs.default_conflict_policy,
                            p,
                            conflict_policy_label(p),
                        );
                    }
                });
        });
        settings_row_separator(ui, palette);
        settings_checkbox_row(
            ui,
            &mut prefs.confirm_transfer,
            tr!("Show confirmation dialog before Copy / Move"),
        );
        settings_row_separator(ui, palette);
        settings_checkbox_row(
            ui,
            &mut prefs.verify_copies,
            tr!("Verify file contents after copying (slower)"),
        );
    });

    settings_section_title(ui, palette, tr!("Mouse & Selection"));
    settings_card(ui, palette, |ui| {
        settings_checkbox_row(
            ui,
            &mut prefs.single_click_open,
            tr!("Single-click to open folders and files"),
        );
        settings_row_separator(ui, palette);
        // 啟用「單擊開啟」時慢點兩下就地編輯會與之衝突，故在介面上以停用狀態提示。
        ui.add_enabled_ui(!prefs.single_click_open, |ui| {
            settings_checkbox_row(
                ui,
                &mut prefs.slow_click_rename,
                tr!("Slow double-click on filename to rename inline"),
            );
        });
        settings_row_separator(ui, palette);
        settings_checkbox_row(
            ui,
            &mut prefs.right_click_select,
            tr!("Right-click marks/unmarks items (Total Commander mouse mode)"),
        );
        settings_row_separator(ui, palette);
        settings_checkbox_row(
            ui,
            &mut prefs.left_click_clears_selection,
            tr!("Left-click clears existing selection"),
        );
    });
}

// =========================================================================
// 5. Tools & Viewer 分頁
// =========================================================================

/// 自訂工具列按鈕的編輯清單：名稱、命令列、調整順序與刪除。
fn render_toolbar_commands(ui: &mut egui::Ui, commands: &mut Vec<ToolbarCommand>) {
    enum Edit {
        MoveUp(usize),
        Remove(usize),
    }
    let mut edit = None;
    for (index, item) in commands.iter_mut().enumerate() {
        ui.push_id(("toolbar_command", index), |ui| {
            ui.horizontal(|ui| {
                skin::field(
                    ui,
                    egui::TextEdit::singleline(&mut item.title)
                        .desired_width(110.0)
                        .hint_text(tr!("Button name")),
                );
                // 按鈕靠右、命令列填滿其餘寬度，才不會撐寬整個分頁。
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if skin::button_tone(ui, tr!("Remove"), Tone::Red).clicked() {
                        edit = Some(Edit::Remove(index));
                    }
                    if skin::enabled_button(ui, index > 0, tr!("Move up"), Tone::Silver).clicked() {
                        edit = Some(Edit::MoveUp(index));
                    }
                    skin::field(
                        ui,
                        egui::TextEdit::singleline(&mut item.command)
                            .desired_width(f32::INFINITY)
                            .hint_text(tr!("Command, e.g. code %s")),
                    );
                });
            });
        });
        ui.add_space(2.0);
    }
    match edit {
        Some(Edit::MoveUp(index)) => commands.swap(index - 1, index),
        Some(Edit::Remove(index)) => {
            commands.remove(index);
        }
        None => {}
    }
    if skin::button(ui, tr!("Add button")).clicked() {
        commands.push(ToolbarCommand::default());
    }
}

fn render_settings_tools_tab(
    ui: &mut egui::Ui,
    palette: &SettingsPalette,
    dialog: &mut SettingsDialog,
) {
    let prefs = &mut dialog.settings.prefs;

    settings_section_title(ui, palette, tr!("External Programs"));
    settings_card(ui, palette, |ui| {
        settings_checkbox_row(
            ui,
            &mut prefs.builtin_editor,
            tr!("Edit files with the built-in editor (F4)"),
        );
        settings_row_separator(ui, palette);
        ui.add_enabled_ui(!prefs.builtin_editor, |ui| {
            settings_row(ui, tr!("External editor (F4):"), |ui| {
                skin::field(
                    ui,
                    egui::TextEdit::singleline(&mut prefs.external_editor)
                        .desired_width(240.0)
                        .hint_text(tr!("Empty = system default, e.g. code -g \"%1\"")),
                );
            });
        });
        settings_row_separator(ui, palette);
        settings_checkbox_row(
            ui,
            &mut prefs.builtin_compare,
            tr!("Compare files with the built-in compare tool"),
        );
        settings_row_separator(ui, palette);
        ui.add_enabled_ui(!prefs.builtin_compare, |ui| {
            let command = &mut prefs.external_compare;
            settings_row(ui, tr!("External compare tool:"), |ui| {
                let selected = if command.trim().is_empty() {
                    tr!("(not set)")
                } else {
                    platform::compare_tool_name(command).unwrap_or(tr!("(custom command)"))
                };
                egui::ComboBox::from_id_salt("settings_compare_tool")
                    .width(240.0)
                    .selected_text(selected)
                    .show_ui(ui, |ui| {
                        let tools = platform::installed_compare_tools();
                        if tools.is_empty() {
                            ui.label(tr!("No known compare tool found. Enter its command below."));
                        }
                        for (name, preset) in tools {
                            ui.selectable_value(command, preset, name);
                        }
                    });
            });
            settings_row(ui, tr!("Compare command:"), |ui| {
                skin::field(
                    ui,
                    egui::TextEdit::singleline(command)
                        .desired_width(240.0)
                        .hint_text(tr!("%1 = left file, %2 = right file")),
                );
            });
        });
        settings_row_separator(ui, palette);
        settings_row(ui, tr!("Default terminal:"), |ui| {
            let command = &mut prefs.external_terminal;
            let selected = if command.trim().is_empty() {
                tr!("(system default)")
            } else {
                platform::terminal_name(command).unwrap_or(tr!("(custom command)"))
            };
            egui::ComboBox::from_id_salt("settings_terminal")
                .width(240.0)
                .selected_text(selected)
                .show_ui(ui, |ui| {
                    ui.selectable_value(command, String::new(), tr!("(system default)"));
                    for (name, preset) in platform::installed_terminals() {
                        ui.selectable_value(command, preset.to_string(), name);
                    }
                });
        });
        settings_row_separator(ui, palette);
        settings_row(ui, tr!("Terminal command:"), |ui| {
            skin::field(
                ui,
                egui::TextEdit::singleline(&mut prefs.external_terminal)
                    .desired_width(240.0)
                    .hint_text(tr!("Empty = system default, %d = folder")),
            );
        });
    });

    settings_section_title(ui, palette, tr!("Custom Toolbar Buttons"));
    settings_card(ui, palette, |ui| {
        ui.label(
            RichText::new(tr!(
                "%1 = file under cursor, %s = all selected items, %d = current folder, %t = folder in other panel"
            ))
            .small(),
        );
        ui.add_space(4.0);
        render_toolbar_commands(ui, &mut prefs.toolbar_commands);
        ui.add_space(4.0);
    });

    settings_section_title(ui, palette, tr!("Built-in Viewer (F3) & Quick View"));
    settings_card(ui, palette, |ui| {
        settings_checkbox_row(
            ui,
            &mut prefs.viewer_word_wrap,
            tr!("Wrap long lines in text viewer"),
        );
        settings_row_separator(ui, palette);
        settings_row(ui, tr!("Viewer font size:"), |ui| {
            ui.label(if prefs.viewer_font_size <= 0.0 {
                tr!("(auto)")
            } else {
                "pt"
            });
            ui.add(
                egui::DragValue::new(&mut prefs.viewer_font_size)
                    .range(0.0..=36.0)
                    .speed(0.5),
            );
        });
        settings_row_separator(ui, palette);
        settings_row(ui, tr!("Tab width:"), |ui| {
            egui::ComboBox::from_id_salt("settings_tab_width")
                .width(100.0)
                .selected_text(format!("{} {}", prefs.viewer_tab_width, tr!("spaces")))
                .show_ui(ui, |ui| {
                    for w in [2usize, 4, 8] {
                        ui.selectable_value(
                            &mut prefs.viewer_tab_width,
                            w,
                            format!("{} {}", w, tr!("spaces")),
                        );
                    }
                });
        });
        settings_row_separator(ui, palette);
        settings_checkbox_row(
            ui,
            &mut prefs.quick_view_markdown,
            tr!("Show Markdown, Mermaid and HTML files as formatted pages"),
        );
        settings_row_separator(ui, palette);
        settings_checkbox_row(
            ui,
            &mut prefs.quick_view_window,
            tr!("Open Quick View in a separate window by default"),
        );
        settings_row_separator(ui, palette);
        settings_row(ui, tr!("Max preview size:"), |ui| {
            ui.label("MB");
            ui.add(
                egui::DragValue::new(&mut prefs.viewer_max_mb)
                    .range(MIN_VIEWER_MAX_MB..=MAX_VIEWER_MAX_MB)
                    .speed(1),
            );
        });
    });
    let _ = DEFAULT_HISTORY_LIMIT;
    let _ = DEFAULT_VIEWER_MAX_MB;
}

// =========================================================================
// 6. Archives 分頁
// =========================================================================

fn archive_open_label(action: ArchiveOpenAction) -> &'static str {
    match action {
        ArchiveOpenAction::Browse => tr!("Browse inside like a folder"),
        ArchiveOpenAction::Extract => tr!("Open Extract dialog"),
        ArchiveOpenAction::SystemOpen => tr!("Open with system default app"),
    }
}

fn render_settings_archives_tab(
    ui: &mut egui::Ui,
    palette: &SettingsPalette,
    dialog: &mut SettingsDialog,
) {
    let prefs = &mut dialog.settings.prefs;

    settings_section_title(ui, palette, tr!("ZIP & Archive Handling"));
    settings_card(ui, palette, |ui| {
        settings_row(ui, tr!("Opening an archive:"), |ui| {
            egui::ComboBox::from_id_salt("settings_archive_open")
                .width(220.0)
                .selected_text(archive_open_label(prefs.archive_open_action))
                .show_ui(ui, |ui| {
                    for action in ArchiveOpenAction::ALL {
                        ui.selectable_value(
                            &mut prefs.archive_open_action,
                            action,
                            archive_open_label(action),
                        );
                    }
                });
        });
        settings_row_separator(ui, palette);
        settings_row(ui, tr!("Default pack format:"), |ui| {
            egui::ComboBox::from_id_salt("settings_pack_format")
                .width(220.0)
                .selected_text(prefs.default_pack_format.label())
                .show_ui(ui, |ui| {
                    for fmt in PackFormat::ALL {
                        ui.selectable_value(&mut prefs.default_pack_format, fmt, fmt.label());
                    }
                });
        });
        settings_row_separator(ui, palette);
        settings_checkbox_row(
            ui,
            &mut prefs.zip_compress_default,
            tr!("Enable compression by default when packing"),
        );
        settings_row_separator(ui, palette);
        settings_checkbox_row(
            ui,
            &mut prefs.extract_to_subfolder,
            tr!("Extract into a subfolder named after the archive by default"),
        );
    });

    settings_section_title(ui, palette, tr!("RAR"));
    settings_card(ui, palette, |ui| {
        settings_row(ui, tr!("Browse and extract RAR with:"), |ui| {
            let label = |external| {
                if external {
                    tr!("External unrar/rar")
                } else {
                    tr!("Built-in")
                }
            };
            egui::ComboBox::from_id_salt("settings_external_rar")
                .width(220.0)
                .selected_text(label(prefs.external_rar))
                .show_ui(ui, |ui| {
                    for external in [false, true] {
                        ui.selectable_value(&mut prefs.external_rar, external, label(external));
                    }
                });
        });
        settings_row_separator(ui, palette);
        settings_row(ui, tr!("RAR executable (pack/encrypt):"), |ui| {
            skin::field(
                ui,
                egui::TextEdit::singleline(&mut prefs.rar_path)
                    .desired_width(220.0)
                    .hint_text(tr!("Auto-detect rar")),
            );
        });
        settings_row_separator(ui, palette);
        settings_row(ui, tr!("UnRAR executable (optional):"), |ui| {
            skin::field(
                ui,
                egui::TextEdit::singleline(&mut prefs.unrar_path)
                    .desired_width(220.0)
                    .hint_text(tr!("Auto-detect unrar")),
            );
        });
        settings_row_separator(ui, palette);
        let status = rar_tool_status_summary(&ExternalArchiveTools {
            rar_path: prefs.rar_path.clone(),
            unrar_path: prefs.unrar_path.clone(),
            external_rar: prefs.external_rar,
        });
        ui.label(RichText::new(status).small().color(palette.secondary));
        ui.label(
            RichText::new(tr!(
                "ZIP, 7z, tar (gz, bz2, xz, zst), and single-file compression are built-in. RAR packing always uses external rar; external unrar/rar cannot open encrypted RAR archives here."
            ))
            .small()
            .color(palette.secondary),
        );
    });
}

// =========================================================================
// 7. Shortcuts 分頁
// =========================================================================

fn render_settings_shortcuts_tab(
    ui: &mut egui::Ui,
    palette: &SettingsPalette,
    dialog: &mut SettingsDialog,
) {
    if let Some(command) = dialog.capturing {
        let pressed = ui.input(|i| {
            i.events.iter().find_map(|event| match event {
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => Some((*key, *modifiers)),
                _ => None,
            })
        });
        if let Some((key, modifiers)) = pressed {
            let shortcut = Shortcut::from_event(key, modifiers);
            if key == Key::Escape {
                dialog.capturing = None;
                dialog.notice = None;
            } else if !shortcut.is_bindable() {
                dialog.notice = Some(tr!(
                    "{} is reserved for navigation or quick search.",
                    shortcut.display_label()
                ));
            } else {
                dialog.notice = dialog.keymap.add(command, shortcut).map(|previous| {
                    tr!(
                        "{} was removed from \"{}\".",
                        shortcut.display_label(),
                        previous.name()
                    )
                });
                dialog.capturing = None;
            }
        }
    }

    // 配置方案切換與搜尋過濾框（快速依指令名稱或快速鍵過濾）。
    settings_card(ui, palette, |ui| {
        // 只有一個可用方案（非 macOS）時不顯示切換列。
        if KeymapPreset::available().len() > 1 {
            let mut selected_preset = dialog.keymap.preset();
            settings_row(ui, tr!("Preset:"), |ui| {
                egui::ComboBox::from_id_salt("settings_keymap_preset")
                    .width(220.0)
                    .selected_text(selected_preset.label())
                    .show_ui(ui, |ui| {
                        for &preset in KeymapPreset::available() {
                            ui.selectable_value(&mut selected_preset, preset, preset.label());
                        }
                    })
                    .response
                    .on_hover_text(tr!(
                        "Switching presets replaces all custom shortcuts with the preset's defaults."
                    ));
            });
            if selected_preset != dialog.keymap.preset() {
                dialog.keymap.set_preset(selected_preset);
                dialog.capturing = None;
                dialog.notice = None;
            }
            settings_row_separator(ui, palette);
        }
        settings_row(ui, tr!("Filter:"), |ui| {
            if !dialog.shortcut_filter.is_empty() && skin::small_button(ui, "x").clicked() {
                dialog.shortcut_filter.clear();
            }
            skin::field(
                ui,
                egui::TextEdit::singleline(&mut dialog.shortcut_filter)
                    // 固定 ID：清除鈕出現時才不會失去焦點。
                    .id_salt("settings_shortcut_filter")
                    .desired_width(280.0)
                    .hint_text(tr!("Search command or shortcut...")),
            );
        });
    });

    let query = dialog.shortcut_filter.trim().to_lowercase();

    for category in Category::ALL {
        let commands: Vec<Command> = Command::ALL
            .iter()
            .copied()
            .filter(|cmd| cmd.category() == category)
            .filter(|cmd| {
                if query.is_empty() {
                    return true;
                }
                if cmd.name().to_lowercase().contains(&query) {
                    return true;
                }
                dialog.keymap.shortcuts(*cmd).any(|s| {
                    s.display_label().to_lowercase().contains(&query)
                        || s.label().to_lowercase().contains(&query)
                })
            })
            .collect();
        if commands.is_empty() {
            continue;
        }
        settings_section_title(ui, palette, category.title());
        settings_card(ui, palette, |ui| {
            for (index, command) in commands.into_iter().enumerate() {
                if index > 0 {
                    settings_row_separator(ui, palette);
                }
                let capturing = dialog.capturing == Some(command);
                settings_row(ui, command.name(), |ui| {
                    if capturing {
                        if skin::button(ui, tr!("Cancel")).clicked() {
                            dialog.capturing = None;
                        }
                        ui.colored_label(palette.accent, tr!("Press key..."));
                    } else if skin::small_button(ui, "+")
                        .on_hover_text(tr!("Add shortcut"))
                        .clicked()
                    {
                        dialog.capturing = Some(command);
                        dialog.notice = None;
                    }
                    let keys: Vec<Shortcut> = dialog.keymap.shortcuts(command).collect();
                    for shortcut in keys.into_iter().rev() {
                        let label = shortcut.display_label();
                        if skin::button(ui, &label)
                            .on_hover_text(tr!("Click to remove"))
                            .clicked()
                        {
                            dialog.keymap.remove(command, shortcut);
                        }
                    }
                });
            }
        });
    }
}

/// 單個 App Icon 選項縮圖卡片；選取時顯示藍色外框。
fn app_icon_tile(
    ui: &mut egui::Ui,
    palette: &SettingsPalette,
    icons: &IconSet,
    style: AppIconStyle,
    selected: bool,
    label: &str,
    tile_width: f32,
) -> egui::Response {
    let icon_size = if tile_width < 72.0 { 46.0 } else { 48.0 };
    let total = Vec2::new(tile_width, icon_size + 26.0);
    let (rect, response) = ui.allocate_exact_size(total, egui::Sense::click());
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, label));
    let frame_rect = egui::Rect::from_center_size(
        egui::pos2(rect.center().x, rect.top() + icon_size / 2.0 + 3.0),
        Vec2::splat(icon_size + 6.0),
    );
    let icon_rect = egui::Rect::from_center_size(frame_rect.center(), Vec2::splat(icon_size));
    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    let img = icons.app_icon_image(style, icon_size);
    if let egui::ImageSource::Texture(sized) = img.source(ui.ctx()) {
        ui.painter().image(sized.id, icon_rect, uv, Color32::WHITE);
    }
    let border = if selected {
        Stroke::new(2.5, palette.accent)
    } else if response.hovered() {
        Stroke::new(1.5, palette.secondary)
    } else {
        Stroke::new(1.0, palette.card_stroke)
    };
    ui.painter().rect_stroke(
        frame_rect,
        egui::CornerRadius::same(12),
        border,
        egui::StrokeKind::Outside,
    );
    let text_color = if selected {
        ui.visuals().text_color()
    } else {
        palette.secondary
    };
    ui.painter().text(
        egui::pos2(rect.center().x, frame_rect.bottom() + 6.0),
        Align2::CENTER_TOP,
        label,
        FontId::proportional(11.5),
        text_color,
    );
    response
}

/// 仿 macOS 外觀選擇縮圖：Light / Dark / Auto（左淺右深）。
fn theme_mode_tile(
    ui: &mut egui::Ui,
    palette: &SettingsPalette,
    mode: ThemeMode,
    selected: bool,
    label: &str,
) -> egui::Response {
    let preview_size = Vec2::new(68.0, 44.0);
    let total = Vec2::new(preview_size.x, preview_size.y + 20.0);
    let (rect, response) = ui.allocate_exact_size(total, egui::Sense::click());
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, label));
    let preview = egui::Rect::from_min_size(rect.min, preview_size);
    let painter = ui.painter();

    let paint_half = |clip: egui::Rect, dark: bool| {
        let p = painter.with_clip_rect(clip);
        let bg = if dark {
            Color32::from_rgb(38, 42, 52)
        } else {
            Color32::from_rgb(238, 241, 247)
        };
        let win = if dark {
            Color32::from_rgb(56, 60, 70)
        } else {
            Color32::WHITE
        };
        let bar = if dark {
            Color32::from_rgb(72, 76, 86)
        } else {
            Color32::from_rgb(225, 228, 234)
        };
        p.rect_filled(preview, 6.0, bg);
        let inner = preview.shrink2(Vec2::new(7.0, 6.0));
        p.rect_filled(inner, 3.0, win);
        let header = egui::Rect::from_min_size(inner.min, Vec2::new(inner.width(), 7.0));
        p.rect_filled(header, 2.0, bar);
        for (idx, dot) in [
            Color32::from_rgb(0xFF, 0x5F, 0x57),
            Color32::from_rgb(0xFE, 0xBC, 0x2E),
            Color32::from_rgb(0x28, 0xC8, 0x40),
        ]
        .into_iter()
        .enumerate()
        {
            p.circle_filled(
                egui::Pos2::new(header.left() + 4.5 + idx as f32 * 4.5, header.center().y),
                1.4,
                dot,
            );
        }
    };

    match mode {
        ThemeMode::Light => paint_half(preview, false),
        ThemeMode::Dark => paint_half(preview, true),
        ThemeMode::System => {
            let mid = preview.center().x;
            paint_half(
                egui::Rect::from_min_max(preview.min, egui::Pos2::new(mid, preview.max.y)),
                false,
            );
            paint_half(
                egui::Rect::from_min_max(egui::Pos2::new(mid, preview.min.y), preview.max),
                true,
            );
        }
    }

    let stroke = if selected {
        Stroke::new(2.5, palette.accent)
    } else {
        Stroke::new(1.0, palette.card_stroke)
    };
    painter.rect_stroke(preview, 6.0, stroke, egui::StrokeKind::Outside);
    painter.text(
        egui::Pos2::new(preview.center().x, preview.bottom() + 12.0),
        Align2::CENTER_CENTER,
        label,
        TextStyle::Small.resolve(ui.style()),
        if selected {
            ui.visuals().text_color()
        } else {
            palette.secondary
        },
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Role;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use std::collections::BTreeMap;

    const ALL_TABS: [SettingsTab; 7] = [
        SettingsTab::General,
        SettingsTab::Display,
        SettingsTab::Appearance,
        SettingsTab::Operation,
        SettingsTab::Tools,
        SettingsTab::Archives,
        SettingsTab::Shortcuts,
    ];

    fn default_settings() -> DisplaySettings {
        let cfg = Config::default();
        DisplaySettings {
            family: cfg.font_family.clone(),
            size: cfg.font_size,
            bold: cfg.font_bold,
            italic: cfg.font_italic,
            theme: ThemeSettings::default(),
            dark_theme: ThemeSettings::dark_default(),
            theme_mode: cfg.theme,
            icon_theme: cfg.icon_theme,
            app_icon: cfg.app_icon,
            language: cfg.language,
            show_hidden: cfg.show_hidden,
            dirs_first: cfg.dirs_first,
            prefs: AppPrefs::from_config(&cfg),
        }
    }

    /// 每個欄位都不是預設值；刻意不用 `..`，新增欄位時會編譯失敗提醒補上。
    fn changed_settings() -> DisplaySettings {
        let odd = ThemeSettings {
            panel_bg: Color32::from_rgb(1, 2, 3),
            text: Color32::from_rgb(4, 5, 6),
            selection: Color32::from_rgb(7, 8, 9),
            marked: Color32::from_rgb(10, 11, 12),
        };
        DisplaySettings {
            family: "Some Font".to_string(),
            size: 20.0,
            bold: true,
            italic: true,
            theme: odd,
            dark_theme: odd,
            theme_mode: ThemeMode::Dark,
            icon_theme: IconTheme::MacOs3D,
            app_icon: AppIconStyle::LiquidGlass,
            language: Language::TraditionalChinese,
            show_hidden: false,
            dirs_first: false,
            prefs: AppPrefs {
                restore_tabs_on_startup: false,
                default_left_path: "left".to_string(),
                default_right_path: "right".to_string(),
                save_on_exit: false,
                auto_check_updates: false,
                update_in_background: true,
                command_history_limit: 99,
                show_toolbar: false,
                show_menubar: false,
                show_tray_icon: false,
                show_drive_bar: true,
                show_command_line: false,
                show_function_bar: false,
                hide_single_tab: true,
                show_tab_close: true,
                hidden_toolbar_buttons: vec![ToolbarButton::Help],
                hidden_bottom_buttons: vec![Command::Pack],
                toolbar_commands: vec![ToolbarCommand::default()],
                dirs_sort_by_name: !AppPrefs::default().dirs_sort_by_name,
                natural_sort: !AppPrefs::default().natural_sort,
                size_format: SizeFormat::Auto,
                date_format: DateFormat::DateOnly,
                show_col_ext: false,
                show_col_size: false,
                show_col_date: false,
                show_col_attr: false,
                column_order: vec![
                    ColumnKind::Attr,
                    ColumnKind::Date,
                    ColumnKind::Size,
                    ColumnKind::Ext,
                ],
                col_width_ext: 101.0,
                col_width_size: 102.0,
                col_width_date: 103.0,
                col_width_attr: 104.0,
                left_view_mode: ViewMode::Brief,
                right_view_mode: ViewMode::Thumbnails,
                panel_split_ratio: 0.7,
                row_density: RowDensity::Compact,
                striped_rows: false,
                show_file_icons: false,
                delete_to_trash: false,
                confirm_delete: false,
                default_conflict_policy: DefaultConflictPolicy::Skip,
                confirm_transfer: false,
                verify_copies: true,
                name_colors: vec![NameColor {
                    mask: "*.zip".to_string(),
                    color: [1, 2, 3],
                }],
                single_click_open: true,
                slow_click_rename: false,
                right_click_select: true,
                left_click_clears_selection: true,
                builtin_editor: false,
                external_editor: "editor".to_string(),
                builtin_compare: false,
                external_compare: "compare".to_string(),
                external_terminal: "terminal".to_string(),
                viewer_word_wrap: true,
                viewer_font_size: 17.0,
                viewer_tab_width: 8,
                quick_view_markdown: false,
                quick_view_window: true,
                viewer_max_mb: 9,
                default_pack_format: PackFormat::SevenZ,
                zip_compress_default: false,
                archive_open_action: ArchiveOpenAction::Extract,
                extract_to_subfolder: true,
                rar_path: "rar".to_string(),
                unrar_path: "unrar".to_string(),
                external_rar: true,
            },
        }
    }

    fn dialog(tab: SettingsTab, settings: DisplaySettings) -> SettingsDialog {
        SettingsDialog {
            tab,
            settings: settings.clone(),
            fonts: Vec::new(),
            applied: Some(settings.clone()),
            original: settings,
            error: None,
            notice: None,
            keymap: Keymap::default(),
            capturing: None,
            shortcut_filter: String::new(),
            clear_history: false,
            history_count: 0,
        }
    }

    /// 把 `{:#?}` 輸出拆成「欄位名稱 -> 值」，用來逐欄比較。
    fn fields(value: &impl std::fmt::Debug) -> BTreeMap<String, String> {
        let text = format!("{value:#?}");
        let mut out: BTreeMap<String, String> = BTreeMap::new();
        let mut current = String::new();
        for line in text.lines() {
            let top_level = line.starts_with("    ") && !line.starts_with("     ");
            if let Some((name, rest)) = line.trim().split_once(": ").filter(|_| top_level) {
                current = name.to_string();
                out.insert(current.clone(), rest.to_string());
            } else if let Some(value) = out.get_mut(&current) {
                value.push_str(line);
            }
        }
        out
    }

    fn all_fields(settings: &DisplaySettings) -> BTreeMap<String, String> {
        let mut all = fields(settings);
        all.remove("prefs");
        all.extend(fields(&settings.prefs));
        all
    }

    struct State {
        dialog: SettingsDialog,
        icons: Option<IconSet>,
        applied: usize,
        restored: usize,
        cancelled: bool,
        saved: Option<Box<SettingsSave>>,
    }

    /// 只畫設定視窗；套用與還原只計數，不碰全域的外觀與語言。
    fn harness(dialog: SettingsDialog) -> Harness<'static, State> {
        let mut harness = Harness::builder()
            // 夠高，讓每個分頁不必捲動就能點到所有列。
            .with_size(Vec2::new(1000.0, 3600.0))
            // 下拉選單與數字欄目前沒有無障礙名稱，這裡只測行為。
            .with_accessibility_check(false)
            .build_ui_state(
                |ui, state: &mut State| {
                    let ctx = ui.ctx().clone();
                    let icons = state.icons.get_or_insert_with(|| IconSet::new(&ctx));
                    match render_settings_dialog(
                        &ctx,
                        &mut state.dialog,
                        icons,
                        |_, _, _| state.applied += 1,
                        |_, _, _| state.restored += 1,
                    ) {
                        SettingsOutcome::Keep => {}
                        SettingsOutcome::Cancel => state.cancelled = true,
                        SettingsOutcome::Save(save) => state.saved = Some(save),
                    }
                },
                State {
                    dialog,
                    icons: None,
                    applied: 0,
                    restored: 0,
                    cancelled: false,
                    saved: None,
                },
            );
        settle(&mut harness);
        harness
    }

    fn open(tab: SettingsTab) -> Harness<'static, State> {
        harness(dialog(tab, default_settings()))
    }

    /// 視窗尺寸要幾幀才穩定，之後點擊位置才準。
    fn settle(harness: &mut Harness<'static, State>) {
        for _ in 0..4 {
            harness.step();
        }
    }

    fn click(harness: &mut Harness<'static, State>, role: Role, label: &str) {
        harness.get_by_role_and_label(role, label).click();
        settle(harness);
    }

    fn count(harness: &Harness<'static, State>, role: Role, label: &str) -> usize {
        harness.query_all_by_role_and_label(role, label).count()
    }

    fn prefs<'a>(harness: &'a Harness<'static, State>) -> &'a AppPrefs {
        &harness.state().dialog.settings.prefs
    }

    #[test]
    fn hex_colors_round_trip_and_fall_back() {
        let color = Color32::from_rgb(0x0a, 0xb0, 0xff);
        assert_eq!(color_to_hex(color), "0ab0ff");
        assert_eq!(hex_to_color("0ab0ff", Color32::RED), color);
        assert_eq!(hex_to_color("  0AB0FF ", Color32::RED), color);
        for bad in ["", "fff", "0ab0ff00", "gggggg", "#0ab0f", "#0ab0ff"] {
            assert_eq!(hex_to_color(bad, Color32::RED), Color32::RED, "{bad}");
        }

        let theme = ThemeSettings::from_hex("010203", "", "bad", "0a0b0c", Default::default());
        assert_eq!(
            theme,
            ThemeSettings {
                panel_bg: Color32::from_rgb(1, 2, 3),
                marked: Color32::from_rgb(10, 11, 12),
                ..ThemeSettings::default()
            }
        );
    }

    #[test]
    fn prefs_clamp_out_of_range_values() {
        let build = |history, width, split| {
            AppPrefs::from_config(&Config {
                command_history_limit: history,
                col_width_ext: width,
                col_width_size: width,
                col_width_date: width,
                col_width_attr: width,
                panel_split_ratio: split,
                ..Config::default()
            })
        };
        let columns = ColumnKind::DEFAULT_ORDER;
        let low = build(0, 0.0, 0.0);
        assert_eq!(low.command_history_limit, MIN_HISTORY_LIMIT);
        assert!(columns.iter().all(|&c| low.col_width(c) == MIN_COL_WIDTH));
        assert_eq!(low.panel_split_ratio, MIN_PANEL_SPLIT_RATIO);
        let high = build(usize::MAX, 9999.0, 1.0);
        assert_eq!(high.command_history_limit, MAX_HISTORY_LIMIT);
        assert!(columns.iter().all(|&c| high.col_width(c) == MAX_COL_WIDTH));
        assert_eq!(high.panel_split_ratio, MAX_PANEL_SPLIT_RATIO);
    }

    #[test]
    fn visible_columns_follow_custom_order() {
        let prefs = AppPrefs {
            column_order: vec![
                ColumnKind::Attr,
                ColumnKind::Date,
                ColumnKind::Size,
                ColumnKind::Ext,
            ],
            show_col_date: false,
            ..AppPrefs::default()
        };
        assert_eq!(
            prefs.visible_columns(),
            [ColumnKind::Attr, ColumnKind::Size, ColumnKind::Ext]
        );
    }

    #[test]
    fn settings_label_drops_trailing_colon() {
        assert_eq!(settings_label("Size:"), "Size");
        assert_eq!(settings_label("大小："), "大小");
        assert_eq!(settings_label("a:b"), "a:b");
    }

    /// 「Restore defaults」只管目前分頁：每個欄位都恰好由一個分頁還原。
    #[test]
    fn every_setting_is_restored_by_exactly_one_tab() {
        let default = all_fields(&default_settings());
        let changed = all_fields(&changed_settings());
        for (name, value) in &changed {
            assert_ne!(value, &default[name], "{name} 需設成非預設值");
        }

        let mut owners: BTreeMap<&String, Vec<SettingsTab>> = BTreeMap::new();
        for tab in ALL_TABS {
            let mut dialog = dialog(tab, changed_settings());
            restore_tab_defaults(&mut dialog);
            let after = all_fields(&dialog.settings);
            for (name, value) in &changed {
                if &after[name] == value {
                    continue;
                }
                assert_eq!(after[name], default[name], "{name} 沒有還原成預設值");
                owners.entry(name).or_default().push(tab);
            }
        }
        // 介面語言不隨「Restore defaults」改變。
        for name in changed.keys().filter(|name| *name != "language") {
            let tabs = owners.get(name).map_or(0, Vec::len);
            assert_eq!(tabs, 1, "{name} 由 {:?} 還原", owners.get(name));
        }
        assert_eq!(owners[&"show_toolbar".to_string()], [SettingsTab::General]);
        assert_eq!(owners[&"size".to_string()], [SettingsTab::Display]);
        assert_eq!(owners[&"theme".to_string()], [SettingsTab::Appearance]);
        assert_eq!(
            owners[&"confirm_delete".to_string()],
            [SettingsTab::Operation]
        );
        assert_eq!(owners[&"viewer_max_mb".to_string()], [SettingsTab::Tools]);
        assert_eq!(owners[&"rar_path".to_string()], [SettingsTab::Archives]);
    }

    #[test]
    fn restoring_shortcuts_resets_keymap_only_on_that_tab() {
        let mut dialog = dialog(SettingsTab::General, changed_settings());
        let key = Shortcut::key(Key::F2);
        dialog.keymap.add(Command::RenameInPlace, key);
        dialog.capturing = Some(Command::Refresh);
        dialog.clear_history = true;

        restore_tab_defaults(&mut dialog);
        assert!(!dialog.clear_history);
        assert_eq!(dialog.keymap.lookup(key), Some(Command::RenameInPlace));

        dialog.tab = SettingsTab::Shortcuts;
        restore_tab_defaults(&mut dialog);
        assert_eq!(dialog.keymap.lookup(key), Some(Command::Refresh));
        assert!(dialog.capturing.is_none());
    }

    #[test]
    fn sidebar_switches_between_all_tabs() {
        let mut harness = open(SettingsTab::Shortcuts);
        for (tab, label) in ALL_TABS.into_iter().zip([
            "General",
            "Display",
            "Appearance",
            "Operation",
            "Tools & Viewer",
            "Archives",
            "Shortcuts",
        ]) {
            click(&mut harness, Role::Tab, label);
            assert_eq!(harness.state().dialog.tab, tab);
        }
    }

    #[test]
    fn ok_returns_edited_settings_keymap_and_clear_history() {
        let mut dialog = dialog(SettingsTab::General, default_settings());
        let key = Shortcut::key(Key::F2);
        dialog.settings.prefs.viewer_max_mb = 9;
        dialog.keymap.add(Command::RenameInPlace, key);
        dialog.clear_history = true;
        let mut harness = harness(dialog);
        assert!(harness.state().applied > 0, "編輯期間應即時套用");

        click(&mut harness, Role::Button, "OK");
        let state = harness.state();
        let saved = state.saved.as_ref().expect("OK 應回傳設定");
        assert_eq!(saved.settings.prefs.viewer_max_mb, 9);
        assert_eq!(saved.keymap.lookup(key), Some(Command::RenameInPlace));
        assert!(saved.clear_history);
        assert_eq!(state.restored, 0);
    }

    #[test]
    fn ok_with_unknown_font_shows_error_and_stays_open() {
        let mut dialog = dialog(SettingsTab::General, default_settings());
        dialog.settings.family = " NoSuchFontXYZ ".to_string();
        let mut harness = harness(dialog);
        click(&mut harness, Role::Button, "OK");
        assert!(harness.state().saved.is_none());
        harness.get_by_label("Font not found: NoSuchFontXYZ");
    }

    #[test]
    fn cancel_restores_original_without_saving() {
        let mut harness = open(SettingsTab::General);
        click(&mut harness, Role::Button, "Cancel");
        let state = harness.state();
        assert!(state.cancelled);
        assert_eq!(state.restored, 1);
        assert!(state.saved.is_none());
    }

    #[test]
    fn general_tab_shows_dependent_rows() {
        let mut harness = open(SettingsTab::General);
        assert!(harness.query_by_label("Default left folder").is_none());
        click(
            &mut harness,
            Role::CheckBox,
            "Restore tabs and folders on startup",
        );
        assert!(!prefs(&harness).restore_tabs_on_startup);
        harness.get_by_label("Default left folder");
        harness.get_by_label("Default right folder");

        click(&mut harness, Role::CheckBox, "Hotlist");
        assert_eq!(
            prefs(&harness).hidden_toolbar_buttons,
            [ToolbarButton::Hotlist]
        );
        click(&mut harness, Role::CheckBox, "Hotlist");
        assert!(prefs(&harness).hidden_toolbar_buttons.is_empty());

        click(&mut harness, Role::CheckBox, "Show top toolbar");
        assert!(!prefs(&harness).show_toolbar);
        assert_eq!(count(&harness, Role::CheckBox, "Hotlist"), 0);

        click(&mut harness, Role::CheckBox, "Pack ZIP");
        assert_eq!(prefs(&harness).hidden_bottom_buttons, [Command::Pack]);
        click(&mut harness, Role::CheckBox, "Pack ZIP");
        assert!(prefs(&harness).hidden_bottom_buttons.is_empty());
        click(
            &mut harness,
            Role::CheckBox,
            "Show function key bar (F2-F8)",
        );
        assert_eq!(count(&harness, Role::CheckBox, "Pack ZIP"), 0);

        // 選單列與系統匣只在有支援的平台提供開關。
        assert_eq!(
            count(&harness, Role::CheckBox, "Show menu bar"),
            usize::from(!cfg!(target_os = "macos"))
        );
        assert_eq!(
            count(&harness, Role::CheckBox, "Show tray icon"),
            usize::from(cfg!(any(
                target_os = "macos",
                target_os = "linux",
                target_os = "windows"
            )))
        );
    }

    #[test]
    fn clear_history_needs_history_and_waits_for_ok() {
        let mut harness = open(SettingsTab::General);
        click(&mut harness, Role::Button, "Clear history");
        assert!(!harness.state().dialog.clear_history, "沒有歷史時應停用");

        harness.state_mut().dialog.history_count = 3;
        settle(&mut harness);
        click(&mut harness, Role::Button, "Clear history");
        assert!(harness.state().dialog.clear_history);
        assert_eq!(count(&harness, Role::Button, "Will clear on OK"), 1);
    }

    #[test]
    fn display_tab_buttons_change_size_order_and_split() {
        let mut settings = default_settings();
        settings.prefs.panel_split_ratio = 0.7;
        let mut harness = harness(dialog(SettingsTab::Display, settings));

        click(&mut harness, Role::Button, "18");
        assert_eq!(harness.state().dialog.settings.size, 18.0);
        click(&mut harness, Role::Button, "50%");
        assert_eq!(prefs(&harness).panel_split_ratio, DEFAULT_PANEL_SPLIT_RATIO);

        harness.get_by_value("Exact bytes (1,234,567)").click();
        settle(&mut harness);
        click(&mut harness, Role::Button, "Auto units (1.2 MB)");
        assert_eq!(prefs(&harness).size_format, SizeFormat::Auto);

        let original = prefs(&harness).column_order.clone();
        let last = original.len() - 1;
        let press = |harness: &mut Harness<'static, State>, label: &str, row: usize| {
            harness
                .get_all_by_role_and_label(Role::Button, label)
                .nth(row)
                .unwrap()
                .click();
            settle(harness);
        };
        // 第一列不能再往前、最後一列不能再往後。
        press(&mut harness, "^", 0);
        press(&mut harness, "v", last);
        assert_eq!(prefs(&harness).column_order, original);

        press(&mut harness, "v", 0);
        let mut swapped = original.clone();
        swapped.swap(0, 1);
        assert_eq!(prefs(&harness).column_order, swapped);
        press(&mut harness, "^", 1);
        assert_eq!(prefs(&harness).column_order, original);
    }

    #[test]
    fn appearance_tab_selects_mode_and_app_icon() {
        let mut harness = open(SettingsTab::Appearance);
        click(&mut harness, Role::RadioButton, "Light");
        assert_eq!(harness.state().dialog.settings.theme_mode, ThemeMode::Light);
        click(&mut harness, Role::RadioButton, "Liquid Glass");
        assert_eq!(
            harness.state().dialog.settings.app_icon,
            AppIconStyle::LiquidGlass
        );
    }

    #[test]
    fn operation_tab_disables_slow_rename_with_single_click_open() {
        const SLOW: &str = "Slow double-click on filename to rename inline";
        let mut harness = open(SettingsTab::Operation);
        click(&mut harness, Role::CheckBox, SLOW);
        assert!(!prefs(&harness).slow_click_rename);
        click(&mut harness, Role::CheckBox, SLOW);
        assert!(prefs(&harness).slow_click_rename);

        click(
            &mut harness,
            Role::CheckBox,
            "Single-click to open folders and files",
        );
        assert!(prefs(&harness).single_click_open);
        assert!(
            harness
                .get_by_role_and_label(Role::CheckBox, SLOW)
                .accesskit_node()
                .is_disabled()
        );
        click(&mut harness, Role::CheckBox, SLOW);
        assert!(prefs(&harness).slow_click_rename, "停用時點擊無效");

        harness.get_by_value("Ask every time").click();
        settle(&mut harness);
        click(&mut harness, Role::Button, "Skip existing files");
        assert_eq!(
            prefs(&harness).default_conflict_policy,
            DefaultConflictPolicy::Skip
        );
    }

    #[test]
    fn tools_tab_selects_default_terminal() {
        let mut harness = open(SettingsTab::Tools);
        // 依本機已安裝的終端機測試；macOS 一定有 Terminal.app。
        if let Some((name, command)) = platform::installed_terminals().pop() {
            harness.get_by_value("(system default)").click();
            settle(&mut harness);
            click(&mut harness, Role::Button, name);
            assert_eq!(prefs(&harness).external_terminal, command);

            harness
                .query_all_by_value(name)
                .next()
                .expect("下拉選單應顯示選取的終端機")
                .click();
            settle(&mut harness);
            click(&mut harness, Role::Button, "(system default)");
            assert_eq!(prefs(&harness).external_terminal, "");
        }

        harness.state_mut().dialog.settings.prefs.external_terminal =
            "my-terminal --here".to_string();
        settle(&mut harness);
        assert!(harness.query_by_value("(custom command)").is_some());
    }

    #[test]
    fn shortcuts_can_be_filtered_added_and_removed() {
        let mut harness = open(SettingsTab::Shortcuts);
        assert_eq!(count(&harness, Role::Button, "+"), Command::ALL.len());
        harness.state_mut().dialog.shortcut_filter = "no such command".to_string();
        settle(&mut harness);
        assert_eq!(count(&harness, Role::Button, "+"), 0);
        // 也能用按鍵名稱搜尋。
        harness.state_mut().dialog.shortcut_filter = "CTRL+R".to_string();
        settle(&mut harness);
        harness.get_by_label("Refresh");
        click(&mut harness, Role::Button, "x");
        assert_eq!(count(&harness, Role::Button, "+"), Command::ALL.len());

        harness.state_mut().dialog.shortcut_filter = " refresh ".to_string();
        settle(&mut harness);
        click(&mut harness, Role::Button, "+");
        assert_eq!(harness.state().dialog.capturing, Some(Command::Refresh));
        harness.get_by_label("Press key...");
        // 列上的 Cancel 只取消等待按鍵，不關閉視窗。
        harness
            .get_all_by_role_and_label(Role::Button, "Cancel")
            .next()
            .unwrap()
            .click();
        settle(&mut harness);
        assert!(harness.state().dialog.capturing.is_none());
        assert!(!harness.state().cancelled);

        let key = Shortcut::key(Key::F2);
        assert_eq!(
            harness.state().dialog.keymap.lookup(key),
            Some(Command::Refresh)
        );
        click(&mut harness, Role::Button, &key.display_label());
        assert_eq!(harness.state().dialog.keymap.lookup(key), None);
    }

    #[test]
    fn shortcut_filter_keeps_focus_while_typing() {
        let mut harness = open(SettingsTab::Shortcuts);
        harness.get_by_role(Role::TextInput).click();
        settle(&mut harness);
        for ch in ["r", "e", "f"] {
            harness.event(egui::Event::Text(ch.to_string()));
            settle(&mut harness);
        }
        assert_eq!(harness.state().dialog.shortcut_filter, "ref");
    }

    #[test]
    fn switching_tab_cancels_shortcut_capture() {
        let mut dialog = dialog(SettingsTab::Shortcuts, default_settings());
        dialog.capturing = Some(Command::Refresh);
        let mut harness = harness(dialog);
        click(&mut harness, Role::Tab, "General");
        assert_eq!(harness.state().dialog.tab, SettingsTab::General);
        assert!(harness.state().dialog.capturing.is_none());
    }

    #[test]
    fn name_color_rules_are_edited_and_first_match_wins() {
        let mut harness = open(SettingsTab::Appearance);
        for _ in 0..2 {
            click(&mut harness, Role::Button, "Add color rule");
        }
        let rules = &mut harness.state_mut().dialog.settings.prefs.name_colors;
        assert_eq!(rules.len(), 2);
        rules[0].mask = "*.zip;*.7z".to_string();
        rules[0].color = [1, 2, 3];
        rules[1].mask = "a*".to_string();
        rules[1].color = [4, 5, 6];
        settle(&mut harness);

        let entry = |name: &str, kind| FileEntry {
            name: name.to_string(),
            kind,
            ..FileEntry::parent_entry(std::path::Path::new("/a")).unwrap()
        };
        let color = |harness: &Harness<'static, State>, name: &str| {
            prefs(harness).name_color(&entry(name, crate::core::EntryKind::File))
        };
        let (first, second) = (Color32::from_rgb(1, 2, 3), Color32::from_rgb(4, 5, 6));
        assert_eq!(color(&harness, "A.ZIP"), Some(first));
        assert_eq!(color(&harness, "abc.txt"), Some(second));
        assert_eq!(color(&harness, "b.txt"), None);
        assert_eq!(
            prefs(&harness).name_color(&entry("a.zip", crate::core::EntryKind::Directory)),
            None
        );

        let up = harness.get_all_by_label("Move up").last().unwrap();
        up.click();
        settle(&mut harness);
        assert_eq!(color(&harness, "a.zip"), Some(second));
        let remove = harness.get_all_by_label("Remove").next().unwrap();
        remove.click();
        settle(&mut harness);
        assert_eq!(color(&harness, "abc.txt"), None);
    }

    #[cfg(all(feature = "update-check", not(windows)))]
    #[test]
    fn general_tab_toggles_update_install_mode() {
        let mut harness = open(SettingsTab::General);
        // 預設採用與 Windows 相同的「關閉程式並自動重啟」模式。
        assert!(!prefs(&harness).update_in_background);
        harness
            .get_by_value("Close and restart automatically")
            .click();
        settle(&mut harness);
        click(&mut harness, Role::Button, "Update in background");
        assert!(prefs(&harness).update_in_background);
    }
}
