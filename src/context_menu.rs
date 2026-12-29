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
    TestArchive { panel: usize },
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
    ToggleLockTab { panel: usize, idx: usize },
    ReopenClosedTab { panel: usize },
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
    pub is_locked: bool,
    pub can_reopen_closed: bool,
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
        Some(Icon::Terminal),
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
        if menu_item(
            ui,
            icons,
            Some(Icon::Archive),
            tr!("Test archive"),
            &keymap.label(Command::TestArchive),
            true,
            false,
        ) {
            picked = Some(ContextMenuAction::TestArchive { panel });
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
        Some(Icon::Terminal),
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
        Some(Icon::Settings),
        if ctx.is_locked {
            tr!("Unlock tab")
        } else {
            tr!("Lock tab")
        },
        &keymap.label(Command::ToggleLockTab),
        true,
        ctx.is_locked,
    ) {
        picked = Some(ContextMenuAction::ToggleLockTab { panel, idx });
    }
    if menu_item(
        ui,
        icons,
        Some(Icon::History),
        tr!("Reopen closed tab"),
        &keymap.label(Command::ReopenClosedTab),
        ctx.can_reopen_closed,
        false,
    ) {
        picked = Some(ContextMenuAction::ReopenClosedTab { panel });
    }

    ui.separator();

    if menu_item(
        ui,
        icons,
        Some(Icon::Delete),
        tr!("Close tab"),
        &keymap.label(Command::CloseTab),
        has_others && !ctx.is_locked,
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
        Some(Icon::Terminal),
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

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use std::cell::RefCell;
    use std::rc::Rc;

    type Picked = Rc<RefCell<Option<ContextMenuAction>>>;

    const PANEL: usize = 1;

    /// 直接在一個 Ui 中畫出選單，並記錄最後點選的動作。
    fn harness(
        render: impl Fn(&mut egui::Ui, &IconSet, &Keymap) -> Option<ContextMenuAction> + 'static,
    ) -> (Harness<'static>, Picked) {
        let picked: Picked = Rc::new(RefCell::new(None));
        let sink = picked.clone();
        let mut icons: Option<IconSet> = None;
        let mut harness = Harness::builder()
            .with_size(egui::Vec2::new(800.0, 1400.0))
            .build_ui(move |ui| {
                let icons = icons.get_or_insert_with(|| IconSet::new(ui.ctx()));
                if let Some(action) = render(ui, icons, &Keymap::default()) {
                    *sink.borrow_mut() = Some(action);
                }
            });
        harness.run();
        (harness, picked)
    }

    fn entry_harness(ctx: EntryMenuContext) -> (Harness<'static>, Picked) {
        harness(move |ui, icons, keymap| render_entry_menu(ui, icons, keymap, ctx))
    }

    fn background_harness(ctx: BackgroundMenuContext) -> (Harness<'static>, Picked) {
        harness(move |ui, icons, keymap| render_background_menu(ui, icons, keymap, ctx))
    }

    fn tab_harness(idx: usize, tab_count: usize) -> (Harness<'static>, Picked) {
        let ctx = TabMenuContext {
            panel: PANEL,
            idx,
            tab_count,
            is_locked: false,
            can_reopen_closed: false,
        };
        harness(move |ui, icons, keymap| render_tab_menu(ui, icons, keymap, ctx))
    }

    fn path_harness(in_archive: bool) -> (Harness<'static>, Picked) {
        let ctx = PathMenuContext {
            panel: PANEL,
            in_archive,
        };
        harness(move |ui, icons, _| render_path_menu(ui, icons, ctx))
    }

    /// 一般資料夾中的單一文字檔。
    fn file_ctx() -> EntryMenuContext {
        EntryMenuContext {
            panel: PANEL,
            is_dir: false,
            is_zip: false,
            is_checksum: false,
            is_combinable: false,
            in_archive: false,
            in_search_feed: false,
            target_count: 1,
            has_extension: true,
        }
    }

    fn background_ctx() -> BackgroundMenuContext {
        BackgroundMenuContext {
            panel: PANEL,
            in_archive: false,
            in_search_feed: false,
            sort_column: SortColumn::Date,
            sort_order: SortOrder::Descending,
            view_mode: ViewMode::Brief,
            dirs_first: true,
            show_hidden: false,
        }
    }

    /// 有快捷鍵的項目，其無障礙標籤為「名稱 快捷鍵」。
    fn with_key(name: &str, command: Command) -> String {
        format!("{name} {}", Keymap::default().label(command))
    }

    /// 項目是否啟用；不在選單中時回傳 None。
    fn enabled(harness: &Harness<'static>, label: &str) -> Option<bool> {
        harness
            .query_by_role_and_label(egui::Role::Button, label)
            .map(|node| !node.accesskit_node().is_disabled())
    }

    fn click(harness: &mut Harness<'static>, label: &str) {
        harness
            .get_by_role_and_label(egui::Role::Button, label)
            .click();
        harness.run();
    }

    /// 會修改檔案的項目。
    fn modifying_items() -> Vec<String> {
        vec![
            with_key("Cut", Command::CutFiles),
            with_key("Paste", Command::PasteFiles),
            with_key("Rename", Command::RenameInPlace),
            with_key("Multi-rename tool...", Command::MultiRename),
            with_key("Copy with a new name...", Command::CopyInPlace),
            with_key("Move / Rename...", Command::Move),
            with_key("Delete (Trash)", Command::Delete),
            with_key("Delete permanently", Command::DeletePermanently),
            with_key("Pack ZIP...", Command::Pack),
        ]
    }

    #[test]
    fn entry_menu_reports_modifying_actions_for_its_panel() {
        let panel = PANEL;
        for (label, expected) in modifying_items().into_iter().zip([
            ContextMenuAction::Cut { panel },
            ContextMenuAction::Paste { panel },
            ContextMenuAction::RenameInPlace { panel },
            ContextMenuAction::MultiRename { panel },
            ContextMenuAction::CopyInPlace { panel },
            ContextMenuAction::Move { panel },
            ContextMenuAction::Delete { panel },
            ContextMenuAction::DeletePermanently { panel },
            ContextMenuAction::PackZip { panel },
        ]) {
            let (mut harness, picked) = entry_harness(file_ctx());
            assert_eq!(enabled(&harness, &label), Some(true), "{label}");
            click(&mut harness, &label);
            assert_eq!(*picked.borrow(), Some(expected), "{label}");
        }
    }

    #[test]
    fn entry_menu_in_archive_disables_modifying_items() {
        let (mut harness, picked) = entry_harness(EntryMenuContext {
            in_archive: true,
            ..file_ctx()
        });
        for label in modifying_items() {
            assert_eq!(enabled(&harness, &label), Some(false), "{label}");
            click(&mut harness, &label);
            assert_eq!(*picked.borrow(), None, "停用的項目不應送出動作：{label}");
        }
        // 複製在封存中改為解壓到另一面板。
        click(
            &mut harness,
            &with_key("Extract to other panel...", Command::Copy),
        );
        assert_eq!(
            *picked.borrow(),
            Some(ContextMenuAction::CopyToOtherPanel { panel: PANEL })
        );
    }

    #[test]
    fn entry_menu_with_multiple_targets_disables_single_item_actions() {
        let (harness, _) = entry_harness(EntryMenuContext {
            target_count: 3,
            ..file_ctx()
        });
        harness.get_by_label("3 item(s) selected");
        for (label, expected) in [
            (with_key("Rename", Command::RenameInPlace), Some(false)),
            (
                with_key("Copy with a new name...", Command::CopyInPlace),
                Some(false),
            ),
            (with_key("Edit", Command::Edit), Some(false)),
            (with_key("Split file...", Command::SplitFile), None),
            (with_key("Move / Rename...", Command::Move), Some(true)),
            (with_key("Delete (Trash)", Command::Delete), Some(true)),
        ] {
            assert_eq!(enabled(&harness, &label), expected, "{label}");
        }
    }

    #[test]
    fn entry_menu_shows_items_by_entry_kind() {
        let open_tab = with_key("Open in new tab", Command::OpenInNewTab);
        let view = with_key("View", Command::View);
        let split = with_key("Split file...", Command::SplitFile);
        let combine = with_key("Combine files...", Command::CombineFiles);
        let verify = with_key("Verify checksums", Command::VerifyChecksum);
        let extract = "Extract here (folder)".to_string();
        let labels = [open_tab, view, split, combine, verify, extract];
        let (yes, no) = (Some(true), Some(false));
        for (name, ctx, expected) in [
            ("file", file_ctx(), [None, yes, yes, None, None, None]),
            (
                "dir",
                EntryMenuContext {
                    is_dir: true,
                    has_extension: false,
                    ..file_ctx()
                },
                [yes, no, None, None, None, None],
            ),
            (
                "zip",
                EntryMenuContext {
                    is_zip: true,
                    ..file_ctx()
                },
                [yes, yes, yes, None, None, yes],
            ),
            (
                "checksum",
                EntryMenuContext {
                    is_checksum: true,
                    ..file_ctx()
                },
                [None, yes, yes, None, yes, None],
            ),
            (
                "split part",
                EntryMenuContext {
                    is_combinable: true,
                    ..file_ctx()
                },
                [None, yes, yes, yes, None, None],
            ),
        ] {
            let (harness, _) = entry_harness(ctx);
            for (label, expected) in labels.iter().zip(expected) {
                assert_eq!(enabled(&harness, label), expected, "{name}: {label}");
            }
        }
    }

    #[test]
    fn background_menu_new_submenu_follows_writable_state() {
        let panel = PANEL;
        for (label, expected) in [
            (
                with_key("New Folder", Command::NewFolder),
                ContextMenuAction::NewFolder { panel },
            ),
            (
                with_key("New folder in other panel", Command::NewFolderInOtherPanel),
                ContextMenuAction::NewFolderInOtherPanel { panel },
            ),
            (
                with_key("New text file", Command::NewFile),
                ContextMenuAction::NewFile { panel },
            ),
        ] {
            let (mut harness, picked) = background_harness(background_ctx());
            click(&mut harness, "New");
            click(&mut harness, &label);
            assert_eq!(*picked.borrow(), Some(expected), "{label}");

            // 封存與搜尋結果清單都不是真正的資料夾，不能新增或貼上。
            for (in_archive, in_search_feed) in [(true, false), (false, true)] {
                let (mut harness, _) = background_harness(BackgroundMenuContext {
                    in_archive,
                    in_search_feed,
                    ..background_ctx()
                });
                assert_eq!(
                    enabled(&harness, &with_key("Paste", Command::PasteFiles)),
                    Some(false)
                );
                click(&mut harness, "New");
                assert_eq!(enabled(&harness, &label), Some(false), "{label}");
            }
        }
    }

    #[test]
    fn background_menu_marks_current_view_and_sort() {
        let (mut harness, picked) = background_harness(background_ctx());
        click(&mut harness, "View mode");
        let full = with_key("[ ] Full (Details)", Command::ViewModeFull);
        let brief = with_key("[x] Brief (Names only)", Command::ViewModeBrief);
        assert_eq!(enabled(&harness, &brief), Some(true));
        click(&mut harness, &full);
        assert_eq!(
            *picked.borrow(),
            Some(ContextMenuAction::SetViewMode {
                panel: PANEL,
                mode: ViewMode::Full
            })
        );

        let (mut harness, picked) = background_harness(background_ctx());
        click(&mut harness, "Sort by");
        let date = with_key("[*] Date (Desc)", Command::SortDate);
        assert_eq!(enabled(&harness, &date), Some(true));
        assert_eq!(enabled(&harness, "[x] Folders first"), Some(true));
        assert_eq!(enabled(&harness, "[ ] Show hidden files"), Some(true));
        click(&mut harness, &with_key("Size", Command::SortSize));
        assert_eq!(
            *picked.borrow(),
            Some(ContextMenuAction::Sort {
                panel: PANEL,
                column: SortColumn::Size
            })
        );
    }

    #[test]
    fn tab_menu_close_items_depend_on_tab_position() {
        let close = with_key("Close tab", Command::CloseTab);
        for (idx, tab_count, expected) in [
            (0, 1, [false, false, false]),
            (0, 3, [true, true, true]),
            (2, 3, [true, true, false]),
        ] {
            let (harness, _) = tab_harness(idx, tab_count);
            for (label, expected) in [&close, "Close other tabs", "Close tabs to the right"]
                .into_iter()
                .zip(expected)
            {
                assert_eq!(
                    enabled(&harness, label),
                    Some(expected),
                    "{label} ({idx}/{tab_count})"
                );
            }
        }

        let (mut harness, picked) = tab_harness(1, 3);
        click(&mut harness, "Close tabs to the right");
        assert_eq!(
            *picked.borrow(),
            Some(ContextMenuAction::CloseTabsToRight {
                panel: PANEL,
                idx: 1
            })
        );
    }

    #[test]
    fn path_menu_reports_actions_and_limits_archive_paths() {
        let panel = PANEL;
        for (label, in_archive_enabled, expected) in [
            (
                "Copy current folder path",
                true,
                ContextMenuAction::CopyCurrentDirPath { panel },
            ),
            (
                reveal_label(),
                false,
                ContextMenuAction::RevealCurrentDir { panel },
            ),
            (
                "Open terminal here",
                false,
                ContextMenuAction::OpenTerminalCurrentDir { panel },
            ),
            ("Edit path", true, ContextMenuAction::EditPath { panel }),
        ] {
            let (mut harness, picked) = path_harness(false);
            click(&mut harness, label);
            assert_eq!(*picked.borrow(), Some(expected), "{label}");

            let (harness, _) = path_harness(true);
            assert_eq!(
                enabled(&harness, label),
                Some(in_archive_enabled),
                "{label}"
            );
        }
    }
}
