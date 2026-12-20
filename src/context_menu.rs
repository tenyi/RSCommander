//! 右鍵選單模組（Total Commander 風格）。
//!
//! 依點擊位置分成四大情境：
//! - 檔案 / 目錄項目（`render_entry_menu`）
//! - 列表空白處或 `..` 上層目錄列（`render_background_menu`）
//! - 分頁標籤（`render_tab_menu`）
//! - 路徑輸入列（`render_path_menu`）
//!
//! 本模組只負責組裝選單 UI 與啟用狀態，回傳 `Option<ContextMenuAction>` 交由 `App` 執行。

use eframe::egui::{self, Color32, RichText};

use crate::core::config::ViewMode;
use crate::core::listing::{SortColumn, SortOrder};
use crate::icons::{Icon, IconSet};
use crate::keymap::{Command, Keymap};

/// 右鍵選單項目觸發的動作。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextMenuAction {
    // 檔案 / 目錄操作
    Open { panel: usize },
    OpenWithSystem { panel: usize },
    OpenInNewTab { panel: usize },
    OpenInOtherPanel { panel: usize },
    RevealInFileManager { panel: usize },
    OpenTerminal { panel: usize },
    View { panel: usize },
    QuickView { panel: usize },
    Edit { panel: usize },
    Cut { panel: usize },
    CopyFiles { panel: usize },
    Paste { panel: usize },
    CopyName { panel: usize },
    CopyFullPath { panel: usize },
    CopyParentDir { panel: usize },
    CopySelectedPaths { panel: usize },
    CopyPathToCommandLine { panel: usize },
    RenameInPlace { panel: usize },
    MultiRename { panel: usize },
    CopyToOtherPanel { panel: usize },
    CopyInPlace { panel: usize },
    Move { panel: usize },
    Delete { panel: usize },
    DeletePermanently { panel: usize },
    PackZip { panel: usize },
    ExtractToOtherPanel { panel: usize },
    ExtractHere { panel: usize },
    CompareByContent { panel: usize },
    FindInFolder { panel: usize },
    SyncDirs { panel: usize },
    CreateChecksum { panel: usize },
    VerifyChecksum { panel: usize },
    SplitFile { panel: usize },
    CombineFiles { panel: usize },
    CalculateSpace { panel: usize },
    Properties { panel: usize },

    // 目錄空白處 / 排序 / 檢視 / 選取
    Refresh { panel: usize },
    NewFolder { panel: usize },
    NewFolderInOtherPanel { panel: usize },
    NewFile { panel: usize },
    Sort { panel: usize, column: SortColumn },
    SetViewMode { panel: usize, mode: ViewMode },
    ToggleDirsFirst,
    ToggleShowHidden,
    SelectAll { panel: usize },
    DeselectAll { panel: usize },
    InvertSelection { panel: usize },
    SelectSameExt { panel: usize },
    DeselectSameExt { panel: usize },
    SelectMask { panel: usize },
    QuickFilter { panel: usize },
    CompareLists { panel: usize, hide_same: bool },
    CopyCurrentDirPath { panel: usize },
    RevealCurrentDir { panel: usize },
    OpenTerminalCurrentDir { panel: usize },
    CurrentDirProperties { panel: usize },

    // 分頁操作
    NewTab { panel: usize },
    DuplicateTab { panel: usize, idx: usize },
    OpenTabInOtherPanel { panel: usize, idx: usize },
    CloseTab { panel: usize, idx: usize },
    CloseOtherTabs { panel: usize, idx: usize },
    CloseTabsToRight { panel: usize, idx: usize },
    CopyTabPath { panel: usize, idx: usize },

    // 路徑列
    EditPath { panel: usize },
}

/// 檔案 / 目錄右鍵選單所需的情境資訊。
#[derive(Clone, Copy, Debug)]
pub struct EntryMenuContext {
    pub panel: usize,
    pub is_dir: bool,
    pub is_zip: bool,
    pub is_checksum: bool,
    pub is_combinable: bool,
    pub in_archive: bool,
    pub in_search_feed: bool,
    pub target_count: usize,
    pub has_extension: bool,
}

/// 目錄空白處右鍵選單所需的情境資訊。
#[derive(Clone, Copy, Debug)]
pub struct BackgroundMenuContext {
    pub panel: usize,
    pub in_archive: bool,
    pub in_search_feed: bool,
    pub sort_column: SortColumn,
    pub sort_order: SortOrder,
    pub view_mode: ViewMode,
    pub dirs_first: bool,
    pub show_hidden: bool,
}

/// 分頁標籤右鍵選單所需的情境資訊。
#[derive(Clone, Copy, Debug)]
pub struct TabMenuContext {
    pub panel: usize,
    pub idx: usize,
    pub tab_count: usize,
}

/// 路徑列右鍵選單所需的情境資訊。
#[derive(Clone, Copy, Debug)]
pub struct PathMenuContext {
    pub panel: usize,
    pub in_archive: bool,
}

const MENU_ICON_SIZE: f32 = 16.0;
const MENU_MIN_WIDTH: f32 = 220.0;

fn danger_color(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgb(255, 118, 118)
    } else {
        Color32::from_rgb(196, 36, 36)
    }
}

fn reveal_label() -> &'static str {
    if cfg!(target_os = "macos") {
        tr!("Reveal in Finder")
    } else {
        tr!("Show in File Manager")
    }
}

fn menu_item(
    ui: &mut egui::Ui,
    icons: &IconSet,
    icon: Option<Icon>,
    label: &str,
    shortcut: &str,
    enabled: bool,
    danger: bool,
) -> bool {
    let text = if danger && enabled {
        RichText::new(label).color(danger_color(ui))
    } else {
        RichText::new(label)
    };
    let mut button = match icon {
        Some(ic) => egui::Button::image_and_text(icons.image(ic, MENU_ICON_SIZE), text),
        None => egui::Button::new(text),
    };
    if !shortcut.is_empty() {
        button = button.shortcut_text(shortcut);
    }
    let clicked = ui.add_enabled(enabled, button).clicked();
    if clicked {
        ui.close();
    }
    clicked
}

fn sort_label(base: &str, active: bool, order: SortOrder) -> String {
    if !active {
        base.to_string()
    } else {
        let dir = match order {
            SortOrder::Ascending => tr!("Asc"),
            SortOrder::Descending => tr!("Desc"),
        };
        format!("[*] {base} ({dir})")
    }
}

/// 繪製「檔案 / 目錄」右鍵選單（情境 A）。
pub fn render_entry_menu(
    ui: &mut egui::Ui,
    icons: &IconSet,
    keymap: &Keymap,
    ctx: EntryMenuContext,
) -> Option<ContextMenuAction> {
    ui.set_min_width(MENU_MIN_WIDTH);
    let mut picked: Option<ContextMenuAction> = None;
    let panel = ctx.panel;
    let single = ctx.target_count <= 1;
    let writable = !ctx.in_archive;
    let can_open_container = ctx.is_dir || ctx.is_zip;
    let is_regular_file = !ctx.is_dir;

    // 多選時在頂端提示作用項目數。
    if ctx.target_count > 1 {
        ui.label(
            RichText::new(tr!("{} item(s) selected", ctx.target_count))
                .small()
                .strong(),
        );
        ui.separator();
    }

    // 1. 開啟與檢視
    let open_icon = if ctx.is_dir {
        Icon::Folder
    } else if ctx.is_zip {
        Icon::Archive
    } else {
        Icon::File
    };
    let open_label = if ctx.is_dir || ctx.is_zip {
        tr!("Open")
    } else {
        tr!("Open with default app")
    };
    if menu_item(ui, icons, Some(open_icon), open_label, "Enter", true, false) {
        picked = Some(ContextMenuAction::Open { panel });
    }
    if can_open_container
        && !ctx.in_archive
        && menu_item(
            ui,
            icons,
            Some(Icon::Run),
            tr!("Open with default app"),
            "",
            true,
            false,
        )
    {
        picked = Some(ContextMenuAction::OpenWithSystem { panel });
    }
    if can_open_container
        && menu_item(
            ui,
            icons,
            Some(Icon::Folder),
            tr!("Open in new tab"),
            &keymap.label(Command::OpenInNewTab),
            single,
            false,
        )
    {
        picked = Some(ContextMenuAction::OpenInNewTab { panel });
    }
    if can_open_container
        && menu_item(
            ui,
            icons,
            Some(Icon::Folder),
            tr!("Open in other panel"),
            "",
            single,
            false,
        )
    {
        picked = Some(ContextMenuAction::OpenInOtherPanel { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::View),
        tr!("View"),
        &keymap.label(Command::View),
        is_regular_file,
        false,
    ) {
        picked = Some(ContextMenuAction::View { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::QuickView),
        tr!("Quick View"),
        &keymap.label(Command::QuickView),
        true,
        false,
    ) {
        picked = Some(ContextMenuAction::QuickView { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Edit),
        tr!("Edit"),
        &keymap.label(Command::Edit),
        writable && is_regular_file && single,
        false,
    ) {
        picked = Some(ContextMenuAction::Edit { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Find),
        reveal_label(),
        "",
        writable,
        false,
    ) {
        picked = Some(ContextMenuAction::RevealInFileManager { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Run),
        tr!("Open terminal here"),
        "",
        writable,
        false,
    ) {
        picked = Some(ContextMenuAction::OpenTerminal { panel });
    }

    ui.separator();

    // 2. 剪貼簿與路徑複製
    if menu_item(
        ui,
        icons,
        Some(Icon::Cut),
        tr!("Cut"),
        &keymap.label(Command::CutFiles),
        writable,
        false,
    ) {
        picked = Some(ContextMenuAction::Cut { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::CopyClip),
        tr!("Copy to clipboard"),
        &keymap.label(Command::CopyFiles),
        writable,
        false,
    ) {
        picked = Some(ContextMenuAction::CopyFiles { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Paste),
        tr!("Paste"),
        &keymap.label(Command::PasteFiles),
        writable && !ctx.in_search_feed,
        false,
    ) {
        picked = Some(ContextMenuAction::Paste { panel });
    }
    ui.menu_button(tr!("Copy name / path"), |ui| {
        ui.set_min_width(210.0);
        if menu_item(ui, icons, None, tr!("Copy file name"), "", true, false) {
            picked = Some(ContextMenuAction::CopyName { panel });
        }
        if menu_item(ui, icons, None, tr!("Copy full path"), "", true, false) {
            picked = Some(ContextMenuAction::CopyFullPath { panel });
        }
        if menu_item(
            ui,
            icons,
            None,
            tr!("Copy parent folder path"),
            "",
            writable,
            false,
        ) {
            picked = Some(ContextMenuAction::CopyParentDir { panel });
        }
        if menu_item(
            ui,
            icons,
            None,
            tr!("Copy all selected paths"),
            "",
            true,
            false,
        ) {
            picked = Some(ContextMenuAction::CopySelectedPaths { panel });
        }
        ui.separator();
        if menu_item(
            ui,
            icons,
            None,
            tr!("Copy path to command line"),
            &keymap.label(Command::CopyPathToCommandLine),
            true,
            false,
        ) {
            picked = Some(ContextMenuAction::CopyPathToCommandLine { panel });
        }
    });

    ui.separator();

    // 3. 檔案操作（TC 核心）
    if menu_item(
        ui,
        icons,
        Some(Icon::Rename),
        tr!("Rename"),
        &keymap.label(Command::RenameInPlace),
        writable && single,
        false,
    ) {
        picked = Some(ContextMenuAction::RenameInPlace { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Rename),
        tr!("Multi-rename tool..."),
        &keymap.label(Command::MultiRename),
        writable,
        false,
    ) {
        picked = Some(ContextMenuAction::MultiRename { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Copy),
        if ctx.in_archive {
            tr!("Extract to other panel...")
        } else {
            tr!("Copy to other panel...")
        },
        &keymap.label(Command::Copy),
        true,
        false,
    ) {
        picked = Some(ContextMenuAction::CopyToOtherPanel { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Copy),
        tr!("Copy with a new name..."),
        &keymap.label(Command::CopyInPlace),
        writable && single,
        false,
    ) {
        picked = Some(ContextMenuAction::CopyInPlace { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Move),
        tr!("Move / Rename..."),
        &keymap.label(Command::Move),
        writable,
        false,
    ) {
        picked = Some(ContextMenuAction::Move { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Delete),
        tr!("Delete (Trash)"),
        &keymap.label(Command::Delete),
        writable,
        false,
    ) {
        picked = Some(ContextMenuAction::Delete { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Delete),
        tr!("Delete permanently"),
        &keymap.label(Command::DeletePermanently),
        writable,
        true,
    ) {
        picked = Some(ContextMenuAction::DeletePermanently { panel });
    }

    ui.separator();

    // 4. 壓縮檔操作
    if writable && ctx.is_zip && single {
        if menu_item(
            ui,
            icons,
            Some(Icon::Archive),
            tr!("Extract to other panel..."),
            "",
            true,
            false,
        ) {
            picked = Some(ContextMenuAction::ExtractToOtherPanel { panel });
        }
        if menu_item(
            ui,
            icons,
            Some(Icon::Archive),
            tr!("Extract here (folder)"),
            "",
            true,
            false,
        ) {
            picked = Some(ContextMenuAction::ExtractHere { panel });
        }
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Archive),
        tr!("Pack ZIP..."),
        &keymap.label(Command::Pack),
        writable,
        false,
    ) {
        picked = Some(ContextMenuAction::PackZip { panel });
    }

    ui.separator();

    // 5. 比較與工具
    if menu_item(
        ui,
        icons,
        Some(Icon::Compare),
        tr!("Compare by content"),
        &keymap.label(Command::Compare),
        writable && is_regular_file,
        false,
    ) {
        picked = Some(ContextMenuAction::CompareByContent { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Find),
        tr!("Find files in folder..."),
        &keymap.label(Command::FindFiles),
        writable,
        false,
    ) {
        picked = Some(ContextMenuAction::FindInFolder { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Sync),
        tr!("Synchronize directories..."),
        &keymap.label(Command::SyncDirs),
        writable,
        false,
    ) {
        picked = Some(ContextMenuAction::SyncDirs { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Checksum),
        tr!("Create checksum file..."),
        &keymap.label(Command::CreateChecksum),
        writable,
        false,
    ) {
        picked = Some(ContextMenuAction::CreateChecksum { panel });
    }
    if writable
        && ctx.is_checksum
        && single
        && menu_item(
            ui,
            icons,
            Some(Icon::Checksum),
            tr!("Verify checksums"),
            &keymap.label(Command::VerifyChecksum),
            true,
            false,
        )
    {
        picked = Some(ContextMenuAction::VerifyChecksum { panel });
    }
    if writable
        && !ctx.is_dir
        && single
        && menu_item(
            ui,
            icons,
            Some(Icon::Split),
            tr!("Split file..."),
            &keymap.label(Command::SplitFile),
            true,
            false,
        )
    {
        picked = Some(ContextMenuAction::SplitFile { panel });
    }
    if writable
        && ctx.is_combinable
        && single
        && menu_item(
            ui,
            icons,
            Some(Icon::Combine),
            tr!("Combine files..."),
            &keymap.label(Command::CombineFiles),
            true,
            false,
        )
    {
        picked = Some(ContextMenuAction::CombineFiles { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Folder),
        tr!("Calculate occupied space"),
        &keymap.label(Command::CalculateSpace),
        writable,
        false,
    ) {
        picked = Some(ContextMenuAction::CalculateSpace { panel });
    }

    // 6. 選取子選單
    ui.menu_button(tr!("Selection"), |ui| {
        ui.set_min_width(210.0);
        if let Some(act) = render_selection_submenu(ui, icons, keymap, panel, ctx.has_extension) {
            picked = Some(act);
        }
    });

    ui.separator();

    // 7. 屬性
    if menu_item(
        ui,
        icons,
        Some(Icon::Settings),
        tr!("Properties"),
        &keymap.label(Command::Properties),
        true,
        false,
    ) {
        picked = Some(ContextMenuAction::Properties { panel });
    }

    picked
}

fn render_selection_submenu(
    ui: &mut egui::Ui,
    icons: &IconSet,
    keymap: &Keymap,
    panel: usize,
    has_extension: bool,
) -> Option<ContextMenuAction> {
    let mut picked = None;
    if menu_item(
        ui,
        icons,
        Some(Icon::SelectAll),
        tr!("Select All"),
        &keymap.label(Command::SelectAll),
        true,
        false,
    ) {
        picked = Some(ContextMenuAction::SelectAll { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::SelectNone),
        tr!("Deselect all"),
        &keymap.label(Command::DeselectAll),
        true,
        false,
    ) {
        picked = Some(ContextMenuAction::DeselectAll { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Invert),
        tr!("Invert selection"),
        "*",
        true,
        false,
    ) {
        picked = Some(ContextMenuAction::InvertSelection { panel });
    }
    ui.separator();
    if menu_item(
        ui,
        icons,
        Some(Icon::SelectMask),
        tr!("Select mask..."),
        &keymap.label(Command::SelectMask),
        true,
        false,
    ) {
        picked = Some(ContextMenuAction::SelectMask { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::SelectMask),
        tr!("Select same extension"),
        &keymap.label(Command::SelectSameExt),
        has_extension,
        false,
    ) {
        picked = Some(ContextMenuAction::SelectSameExt { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::SelectNone),
        tr!("Deselect same extension"),
        &keymap.label(Command::DeselectSameExt),
        has_extension,
        false,
    ) {
        picked = Some(ContextMenuAction::DeselectSameExt { panel });
    }
    picked
}

/// 繪製「列表空白處 / `..` 上層目錄列」右鍵選單（情境 B）。
pub fn render_background_menu(
    ui: &mut egui::Ui,
    icons: &IconSet,
    keymap: &Keymap,
    ctx: BackgroundMenuContext,
) -> Option<ContextMenuAction> {
    ui.set_min_width(MENU_MIN_WIDTH);
    let mut picked: Option<ContextMenuAction> = None;
    let panel = ctx.panel;
    let writable = !ctx.in_archive && !ctx.in_search_feed;

    if menu_item(
        ui,
        icons,
        Some(Icon::Refresh),
        tr!("Refresh"),
        &keymap.label(Command::Refresh),
        true,
        false,
    ) {
        picked = Some(ContextMenuAction::Refresh { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Paste),
        tr!("Paste"),
        &keymap.label(Command::PasteFiles),
        writable,
        false,
    ) {
        picked = Some(ContextMenuAction::Paste { panel });
    }

    ui.separator();

    // 新增子選單
    ui.menu_button(tr!("New"), |ui| {
        ui.set_min_width(210.0);
        if menu_item(
            ui,
            icons,
            Some(Icon::NewFolder),
            tr!("New Folder"),
            &keymap.label(Command::NewFolder),
            writable,
            false,
        ) {
            picked = Some(ContextMenuAction::NewFolder { panel });
        }
        if menu_item(
            ui,
            icons,
            Some(Icon::NewFolder),
            tr!("New folder in other panel"),
            &keymap.label(Command::NewFolderInOtherPanel),
            writable,
            false,
        ) {
            picked = Some(ContextMenuAction::NewFolderInOtherPanel { panel });
        }
        if menu_item(
            ui,
            icons,
            Some(Icon::Text),
            tr!("New text file"),
            &keymap.label(Command::NewFile),
            writable,
            false,
        ) {
            picked = Some(ContextMenuAction::NewFile { panel });
        }
    });

    ui.separator();

    // 檢視模式子選單
    ui.menu_button(tr!("View mode"), |ui| {
        ui.set_min_width(210.0);
        let modes = [
            (ViewMode::Full, tr!("Full (Details)"), Command::ViewModeFull),
            (
                ViewMode::Brief,
                tr!("Brief (Names only)"),
                Command::ViewModeBrief,
            ),
            (
                ViewMode::Thumbnails,
                tr!("Thumbnails"),
                Command::ViewModeThumbnails,
            ),
        ];
        for (mode, name, cmd) in modes {
            let label = if ctx.view_mode == mode {
                format!("[x] {name}")
            } else {
                format!("[ ] {name}")
            };
            if menu_item(ui, icons, None, &label, &keymap.label(cmd), true, false) {
                picked = Some(ContextMenuAction::SetViewMode { panel, mode });
            }
        }
    });

    // 排序方式子選單
    ui.menu_button(tr!("Sort by"), |ui| {
        ui.set_min_width(210.0);
        let cols = [
            (SortColumn::Name, tr!("Name"), Command::SortName),
            (SortColumn::Ext, tr!("Ext"), Command::SortExt),
            (SortColumn::Date, tr!("Date"), Command::SortDate),
            (SortColumn::Size, tr!("Size"), Command::SortSize),
        ];
        for (col, name, cmd) in cols {
            let label = sort_label(name, ctx.sort_column == col, ctx.sort_order);
            if menu_item(ui, icons, None, &label, &keymap.label(cmd), true, false) {
                picked = Some(ContextMenuAction::Sort { panel, column: col });
            }
        }
        ui.separator();
        let dirs_label = if ctx.dirs_first {
            format!("[x] {}", tr!("Folders first"))
        } else {
            format!("[ ] {}", tr!("Folders first"))
        };
        if menu_item(ui, icons, None, &dirs_label, "", true, false) {
            picked = Some(ContextMenuAction::ToggleDirsFirst);
        }
        let hidden_label = if ctx.show_hidden {
            format!("[x] {}", tr!("Show hidden files"))
        } else {
            format!("[ ] {}", tr!("Show hidden files"))
        };
        if menu_item(ui, icons, None, &hidden_label, "", true, false) {
            picked = Some(ContextMenuAction::ToggleShowHidden);
        }
    });

    // 選取子選單
    ui.menu_button(tr!("Selection"), |ui| {
        ui.set_min_width(210.0);
        if let Some(act) = render_selection_submenu(ui, icons, keymap, panel, false) {
            picked = Some(act);
        }
    });

    // 檢視與比較子選單
    ui.menu_button(tr!("View & Compare"), |ui| {
        ui.set_min_width(220.0);
        if menu_item(
            ui,
            icons,
            Some(Icon::Filter),
            tr!("Quick filter"),
            &keymap.label(Command::QuickFilter),
            true,
            false,
        ) {
            picked = Some(ContextMenuAction::QuickFilter { panel });
        }
        if menu_item(
            ui,
            icons,
            Some(Icon::CompareLists),
            tr!("Compare Lists"),
            &keymap.label(Command::CompareLists),
            !ctx.in_archive,
            false,
        ) {
            picked = Some(ContextMenuAction::CompareLists {
                panel,
                hide_same: false,
            });
        }
        if menu_item(
            ui,
            icons,
            Some(Icon::HideSame),
            tr!("Hide Same"),
            &keymap.label(Command::HideSame),
            !ctx.in_archive,
            false,
        ) {
            picked = Some(ContextMenuAction::CompareLists {
                panel,
                hide_same: true,
            });
        }
        ui.separator();
        if menu_item(
            ui,
            icons,
            Some(Icon::Find),
            tr!("Find Files"),
            &keymap.label(Command::FindFiles),
            !ctx.in_archive,
            false,
        ) {
            picked = Some(ContextMenuAction::FindInFolder { panel });
        }
        if menu_item(
            ui,
            icons,
            Some(Icon::Sync),
            tr!("Synchronize directories..."),
            &keymap.label(Command::SyncDirs),
            !ctx.in_archive,
            false,
        ) {
            picked = Some(ContextMenuAction::SyncDirs { panel });
        }
    });

    ui.separator();

    if menu_item(
        ui,
        icons,
        Some(Icon::CopyClip),
        tr!("Copy current folder path"),
        "",
        true,
        false,
    ) {
        picked = Some(ContextMenuAction::CopyCurrentDirPath { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Find),
        reveal_label(),
        "",
        !ctx.in_archive,
        false,
    ) {
        picked = Some(ContextMenuAction::RevealCurrentDir { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Run),
        tr!("Open terminal here"),
        "",
        !ctx.in_archive,
        false,
    ) {
        picked = Some(ContextMenuAction::OpenTerminalCurrentDir { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Settings),
        tr!("Folder properties"),
        "",
        !ctx.in_archive,
        false,
    ) {
        picked = Some(ContextMenuAction::CurrentDirProperties { panel });
    }

    picked
}

/// 繪製「分頁標籤」右鍵選單（情境 C）。
pub fn render_tab_menu(
    ui: &mut egui::Ui,
    icons: &IconSet,
    keymap: &Keymap,
    ctx: TabMenuContext,
) -> Option<ContextMenuAction> {
    ui.set_min_width(MENU_MIN_WIDTH);
    let mut picked: Option<ContextMenuAction> = None;
    let panel = ctx.panel;
    let idx = ctx.idx;
    let has_others = ctx.tab_count > 1;
    let has_right = ctx.idx + 1 < ctx.tab_count;

    if menu_item(
        ui,
        icons,
        Some(Icon::Folder),
        tr!("New tab"),
        &keymap.label(Command::NewTab),
        true,
        false,
    ) {
        picked = Some(ContextMenuAction::NewTab { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Copy),
        tr!("Duplicate tab"),
        "",
        true,
        false,
    ) {
        picked = Some(ContextMenuAction::DuplicateTab { panel, idx });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Folder),
        tr!("Open in other panel"),
        "",
        true,
        false,
    ) {
        picked = Some(ContextMenuAction::OpenTabInOtherPanel { panel, idx });
    }

    ui.separator();

    if menu_item(
        ui,
        icons,
        Some(Icon::Delete),
        tr!("Close tab"),
        &keymap.label(Command::CloseTab),
        has_others,
        false,
    ) {
        picked = Some(ContextMenuAction::CloseTab { panel, idx });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Delete),
        tr!("Close other tabs"),
        "",
        has_others,
        false,
    ) {
        picked = Some(ContextMenuAction::CloseOtherTabs { panel, idx });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Delete),
        tr!("Close tabs to the right"),
        "",
        has_right,
        false,
    ) {
        picked = Some(ContextMenuAction::CloseTabsToRight { panel, idx });
    }

    ui.separator();

    if menu_item(
        ui,
        icons,
        Some(Icon::CopyClip),
        tr!("Copy tab path"),
        "",
        true,
        false,
    ) {
        picked = Some(ContextMenuAction::CopyTabPath { panel, idx });
    }

    picked
}

/// 繪製「路徑列」右鍵選單（情境 D）。
pub fn render_path_menu(
    ui: &mut egui::Ui,
    icons: &IconSet,
    ctx: PathMenuContext,
) -> Option<ContextMenuAction> {
    ui.set_min_width(MENU_MIN_WIDTH);
    let mut picked: Option<ContextMenuAction> = None;
    let panel = ctx.panel;

    if menu_item(
        ui,
        icons,
        Some(Icon::CopyClip),
        tr!("Copy current folder path"),
        "",
        true,
        false,
    ) {
        picked = Some(ContextMenuAction::CopyCurrentDirPath { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Find),
        reveal_label(),
        "",
        !ctx.in_archive,
        false,
    ) {
        picked = Some(ContextMenuAction::RevealCurrentDir { panel });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::Run),
        tr!("Open terminal here"),
        "",
        !ctx.in_archive,
        false,
    ) {
        picked = Some(ContextMenuAction::OpenTerminalCurrentDir { panel });
    }
    ui.separator();
    if menu_item(
        ui,
        icons,
        Some(Icon::Edit),
        tr!("Edit path"),
        "",
        true,
        false,
    ) {
        picked = Some(ContextMenuAction::EditPath { panel });
    }

    picked
}
