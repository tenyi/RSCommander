//! Small, dependency-free persisted settings file (`rscommander.ini`).
//!
//! The format is intentionally simple `key=value` lines (UTF-8), stored next
//! to the executable when possible (portable, like Total Commander's INI).

use std::fs;
use std::path::{Path, PathBuf};

use super::listing::{SortColumn, SortOrder};
use crate::i18n::Language;

#[derive(Clone, Debug)]
pub struct TabConfig {
    pub path: String,
    pub sort_column: SortColumn,
    pub sort_order: SortOrder,
    pub filter: String,
}

impl Default for TabConfig {
    fn default() -> Self {
        Self {
            path: String::new(),
            sort_column: SortColumn::Name,
            sort_order: SortOrder::Ascending,
            filter: String::new(),
        }
    }
}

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

/// 應用程式圖示樣式（預設為 Option 2：Rust 銅橘金屬雙面板）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum AppIconStyle {
    /// Option 2：深槍灰鈦金屬框＋Rust 銅橘色雙面板（預設）
    #[default]
    RustCopper,
    /// Option 1：深海藍金屬底＋琥珀金／鋼藍雙面板
    DualPane,
    /// Option 3：拉絲鋁合金框＋雙金色資料夾與藍寶石羅盤
    ClassicCompass,
    /// Option 4：藍紫毛玻璃＋懸浮雙欄卡片
    LiquidGlass,
}

impl AppIconStyle {
    pub const ALL: [AppIconStyle; 4] = [
        AppIconStyle::RustCopper,
        AppIconStyle::DualPane,
        AppIconStyle::ClassicCompass,
        AppIconStyle::LiquidGlass,
    ];

    /// 供 `rscommander.ini` 與打包腳本使用的識別碼。
    pub fn code(self) -> &'static str {
        match self {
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

#[derive(Clone, Debug)]
pub struct Config {
    pub show_hidden: bool,
    pub dirs_first: bool,
    pub left_tabs: Vec<TabConfig>,
    pub right_tabs: Vec<TabConfig>,
    pub left_active: usize,
    pub right_active: usize,
    pub command_history: Vec<String>,
    pub window_width: f32,
    pub window_height: f32,
    /// 使用者選擇的字型家族名稱；空字串代表使用內建字型。
    pub font_family: String,
    /// 字型大小（點）。
    pub font_size: f32,
    /// 是否使用所選家族的粗體字重。
    pub font_bold: bool,
    /// 面板背景色（hex，例如 `ececec`）；空字串代表使用預設色。
    pub panel_bg: String,
    /// 一般文字色（hex）；空字串代表使用預設色。
    pub text_color: String,
    /// 游標／選取高亮色（hex）；空字串代表使用預設色。
    pub selection_color: String,
    /// 深色外觀的面板背景色（hex）；空字串代表使用預設色。
    pub dark_panel_bg: String,
    /// 深色外觀的文字色（hex）。
    pub dark_text_color: String,
    /// 深色外觀的選取高亮色（hex）。
    pub dark_selection_color: String,
    /// 介面外觀（跟隨系統 / 淺色 / 深色）。
    pub theme: ThemeMode,
    /// 工具列與資料夾圖示風格。
    pub icon_theme: IconTheme,
    /// 應用程式視窗／Dock 圖示樣式。
    pub app_icon: AppIconStyle,
    /// 介面語言。
    pub language: Language,
    /// 自訂快速鍵：(指令識別字, 以空白分隔的按鍵)，只含與預設不同的指令。
    pub shortcuts: Vec<(String, String)>,
}

/// 字型大小下限：太小會難以閱讀。
pub const MIN_FONT_SIZE: f32 = 6.0;
/// 字型大小上限。
pub const MAX_FONT_SIZE: f32 = 48.0;
/// 未設定時使用的預設字型大小。
pub const DEFAULT_FONT_SIZE: f32 = 13.0;

impl Default for Config {
    fn default() -> Self {
        Self {
            show_hidden: true,
            dirs_first: true,
            left_tabs: Vec::new(),
            right_tabs: Vec::new(),
            left_active: 0,
            right_active: 0,
            command_history: Vec::new(),
            window_width: 1200.0,
            window_height: 760.0,
            font_family: String::new(),
            font_size: DEFAULT_FONT_SIZE,
            font_bold: false,
            panel_bg: String::new(),
            text_color: String::new(),
            selection_color: String::new(),
            dark_panel_bg: String::new(),
            dark_text_color: String::new(),
            dark_selection_color: String::new(),
            theme: ThemeMode::default(),
            icon_theme: IconTheme::default(),
            app_icon: AppIconStyle::default(),
            language: Language::default(),
            shortcuts: Vec::new(),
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
                "window_width" => {
                    if let Some(v) = number {
                        cfg.window_width = v.clamp(480.0, 10000.0);
                    }
                }
                "window_height" => {
                    if let Some(v) = number {
                        cfg.window_height = v.clamp(320.0, 10000.0);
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
                "panel_bg" => cfg.panel_bg = value.trim().to_string(),
                "text_color" => cfg.text_color = value.trim().to_string(),
                "selection_color" => cfg.selection_color = value.trim().to_string(),
                "dark_panel_bg" => cfg.dark_panel_bg = value.trim().to_string(),
                "dark_text_color" => cfg.dark_text_color = value.trim().to_string(),
                "dark_selection_color" => cfg.dark_selection_color = value.trim().to_string(),
                "theme" => cfg.theme = ThemeMode::from_code(&value),
                "icon_theme" => cfg.icon_theme = IconTheme::from_code(&value),
                "app_icon" => cfg.app_icon = AppIconStyle::from_code(&value),
                "language" => cfg.language = Language::from_code(&value).unwrap_or_default(),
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
        cfg.left_active = left_active.min(left_tabs.len() - 1);
        cfg.right_active = right_active.min(right_tabs.len() - 1);
        cfg.left_tabs = left_tabs;
        cfg.right_tabs = right_tabs;
        if cfg.command_history.len() > 50 {
            let drain = cfg.command_history.len() - 50;
            cfg.command_history.drain(0..drain);
        }
        cfg
    }

    pub fn serialize(&self) -> String {
        let mut out = String::new();
        out.push_str("# RSCommander settings (generated)\n");
        out.push_str(&format!(
            "show_hidden={}\n",
            if self.show_hidden { 1 } else { 0 }
        ));
        out.push_str(&format!(
            "dirs_first={}\n",
            if self.dirs_first { 1 } else { 0 }
        ));
        out.push_str(&format!("window_width={:.1}\n", self.window_width));
        out.push_str(&format!("window_height={:.1}\n", self.window_height));
        out.push_str(&format!("left_active={}\n", self.left_active));
        out.push_str(&format!("right_active={}\n", self.right_active));
        out.push_str(&format!(
            "font_family={}\n",
            encode_value(self.font_family.trim())
        ));
        out.push_str(&format!("font_size={:.1}\n", self.font_size));
        out.push_str(&format!(
            "font_bold={}\n",
            if self.font_bold { 1 } else { 0 }
        ));
        out.push_str(&format!(
            "panel_bg={}\n",
            encode_value(self.panel_bg.trim())
        ));
        out.push_str(&format!(
            "text_color={}\n",
            encode_value(self.text_color.trim())
        ));
        out.push_str(&format!(
            "selection_color={}\n",
            encode_value(self.selection_color.trim())
        ));
        for (key, value) in [
            ("dark_panel_bg", &self.dark_panel_bg),
            ("dark_text_color", &self.dark_text_color),
            ("dark_selection_color", &self.dark_selection_color),
        ] {
            out.push_str(&format!("{key}={}\n", encode_value(value.trim())));
        }
        out.push_str(&format!("theme={}\n", self.theme.code()));
        out.push_str(&format!("icon_theme={}\n", self.icon_theme.code()));
        out.push_str(&format!("app_icon={}\n", self.app_icon.code()));
        out.push_str(&format!("language={}\n", self.language.code()));
        for (id, keys) in &self.shortcuts {
            out.push_str(&format!("shortcut.{id}={}\n", encode_value(keys)));
        }
        for tab in &self.left_tabs {
            out.push_str(&format!("left_tab={}\n", encode_value(&tab.path)));
            out.push_str(&format!(
                "left_tab_sort={}:{}\n",
                sort_column_key(tab.sort_column),
                sort_order_key(tab.sort_order)
            ));
            out.push_str(&format!("left_tab_filter={}\n", encode_value(&tab.filter)));
        }
        for tab in &self.right_tabs {
            out.push_str(&format!("right_tab={}\n", encode_value(&tab.path)));
            out.push_str(&format!(
                "right_tab_sort={}:{}\n",
                sort_column_key(tab.sort_column),
                sort_order_key(tab.sort_order)
            ));
            out.push_str(&format!("right_tab_filter={}\n", encode_value(&tab.filter)));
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

    #[test]
    fn round_trips_settings() {
        let cfg = Config {
            show_hidden: false,
            left_tabs: vec![TabConfig {
                path: r"C:\Windows".to_string(),
                sort_column: SortColumn::Size,
                sort_order: SortOrder::Descending,
                filter: "*.exe".to_string(),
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
}
