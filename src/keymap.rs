//! 快速鍵對照表：按鍵組合 → 指令。
//!
//! 鍵盤處理、工具列提示、功能鍵列與 F1 說明都從同一張表取得快速鍵。
//! 使用者可在設定畫面修改；設定檔只存與預設不同的指令（`shortcut.<指令>=<按鍵…>`）。
//! 游標移動、Enter、Tab、Esc 等基本導覽鍵不在表內（固定不變）。

use eframe::egui::{Key, Modifiers};

/// 快速鍵預設配置方案。
///
/// - `TotalCommander`：經典 Total Commander / Windows 風格（以 `Ctrl` / `Alt` / 功能鍵為主）；
///   在 macOS 上另附 `Cmd+C` / `Cmd+V` 等 Mac 慣用備用鍵。
/// - `MacOs`：以 Mac / Finder 慣例的 `Cmd` 鍵為主要按鍵、TC 鍵為備用鍵（僅 macOS 提供）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeymapPreset {
    TotalCommander,
    MacOs,
}

impl Default for KeymapPreset {
    fn default() -> Self {
        if cfg!(target_os = "macos") {
            KeymapPreset::MacOs
        } else {
            KeymapPreset::TotalCommander
        }
    }
}

impl KeymapPreset {
    /// 所有配置方案。
    pub const ALL: [KeymapPreset; 2] = [KeymapPreset::TotalCommander, KeymapPreset::MacOs];

    /// 目前平台可用的配置方案（設定畫面依此順序顯示）。
    /// macOS 方案以 `Cmd` 為主要按鍵，其他平台按不出來，因此只在 macOS 提供。
    pub fn available() -> &'static [KeymapPreset] {
        if cfg!(target_os = "macos") {
            &KeymapPreset::ALL
        } else {
            &[KeymapPreset::TotalCommander]
        }
    }

    /// 供 `rscommander.ini` 儲存的識別碼。
    pub fn code(self) -> &'static str {
        match self {
            KeymapPreset::TotalCommander => "total_commander",
            KeymapPreset::MacOs => "macos",
        }
    }

    /// 由設定檔字串還原配置方案；未知值或本平台不提供的方案回退為平台預設。
    pub fn from_code(code: &str) -> KeymapPreset {
        KeymapPreset::available()
            .iter()
            .copied()
            .find(|p| p.code().eq_ignore_ascii_case(code.trim()))
            .unwrap_or_default()
    }

    /// 顯示名稱。
    pub fn label(self) -> &'static str {
        match self {
            KeymapPreset::TotalCommander => tr!("Total Commander"),
            KeymapPreset::MacOs => tr!("macOS"),
        }
    }
}

/// 可綁定快速鍵的指令。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Command {
    // 導覽
    DrivesLeft,
    DrivesRight,
    Back,
    Forward,
    GoUp,
    GoToRoot,
    OpenCursor,
    OpenInNewTab,
    SyncToLeft,
    SyncToRight,
    SameFolder,
    SwapDirs,
    SwapPanels,
    NewTab,
    NewTabBackground,
    CloseTab,
    ToggleLockTab,
    ReopenClosedTab,
    NextTab,
    PrevTab,
    DirectoryHotlist,
    // 選取與檢視
    SelectAll,
    DeselectAll,
    InvertSelection,
    SaveSelection,
    RestoreSelection,
    SelectMask,
    DeselectMask,
    SelectSameExt,
    DeselectSameExt,
    QuickFilter,
    ToggleShowHidden,
    ToggleDirsFirst,
    SortName,
    SortExt,
    SortDate,
    SortSize,
    Refresh,
    QuickView,
    QuickViewWindow,
    CompareLists,
    CompareListsRecursive,
    ListDifferences,
    HideSame,
    CopyPathToCommandLine,
    CalculateSpace,
    CalculateAllDirSizes,
    BranchView,
    ViewModeBrief,
    ViewModeFull,
    ViewModeThumbnails,
    // 檔案作業
    View,
    Edit,
    NewFile,
    Copy,
    CopyInPlace,
    Pack,
    ExtractToOtherPanel,
    ExtractHere,
    OpenWithDefaultApp,
    RevealInFileManager,
    Move,
    RenameInPlace,
    NewFolder,
    NewFolderInOtherPanel,
    Delete,
    DeletePermanently,
    MultiRename,
    CopyFiles,
    CutFiles,
    PasteFiles,
    Undo,
    CopyFileName,
    CopyFullPath,
    CopyParentPath,
    CopySelectedPaths,
    Properties,
    ChangeAttributes,
    CreateLink,
    // 工具
    Help,
    Settings,
    FindFiles,
    Compare,
    SyncDirs,
    CreateChecksum,
    VerifyChecksum,
    TestArchive,
    SplitFile,
    CombineFiles,
    CommandHistory,
    OpenTerminal,
    TransferManager,
    RemoteConnect,
    RemoteDisconnect,
}

/// 說明畫面的分類。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    Navigation,
    Selection,
    Files,
    Tools,
}

impl Category {
    pub const ALL: [Category; 4] = [
        Category::Navigation,
        Category::Selection,
        Category::Files,
        Category::Tools,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Category::Navigation => tr!("Navigation"),
            Category::Selection => tr!("Selection & view"),
            Category::Files => tr!("File operations"),
            Category::Tools => tr!("Tools"),
        }
    }
}

impl Command {
    /// 所有指令（說明畫面依此順序列出）。
    pub const ALL: [Command; 94] = [
        Command::DrivesLeft,
        Command::DrivesRight,
        Command::Back,
        Command::Forward,
        Command::GoUp,
        Command::GoToRoot,
        Command::OpenCursor,
        Command::OpenInNewTab,
        Command::SyncToLeft,
        Command::SyncToRight,
        Command::SameFolder,
        Command::SwapDirs,
        Command::SwapPanels,
        Command::NewTab,
        Command::NewTabBackground,
        Command::CloseTab,
        Command::ToggleLockTab,
        Command::ReopenClosedTab,
        Command::NextTab,
        Command::PrevTab,
        Command::DirectoryHotlist,
        Command::SelectAll,
        Command::DeselectAll,
        Command::InvertSelection,
        Command::SaveSelection,
        Command::RestoreSelection,
        Command::SelectMask,
        Command::DeselectMask,
        Command::SelectSameExt,
        Command::DeselectSameExt,
        Command::QuickFilter,
        Command::ToggleShowHidden,
        Command::ToggleDirsFirst,
        Command::SortName,
        Command::SortExt,
        Command::SortDate,
        Command::SortSize,
        Command::Refresh,
        Command::QuickView,
        Command::QuickViewWindow,
        Command::CompareLists,
        Command::CompareListsRecursive,
        Command::ListDifferences,
        Command::HideSame,
        Command::CopyPathToCommandLine,
        Command::CalculateSpace,
        Command::CalculateAllDirSizes,
        Command::BranchView,
        Command::ViewModeBrief,
        Command::ViewModeFull,
        Command::ViewModeThumbnails,
        Command::View,
        Command::Edit,
        Command::NewFile,
        Command::Copy,
        Command::CopyInPlace,
        Command::Pack,
        Command::ExtractToOtherPanel,
        Command::ExtractHere,
        Command::OpenWithDefaultApp,
        Command::RevealInFileManager,
        Command::Move,
        Command::RenameInPlace,
        Command::NewFolder,
        Command::NewFolderInOtherPanel,
        Command::Delete,
        Command::DeletePermanently,
        Command::MultiRename,
        Command::CopyFiles,
        Command::CutFiles,
        Command::PasteFiles,
        Command::Undo,
        Command::CopyFileName,
        Command::CopyFullPath,
        Command::CopyParentPath,
        Command::CopySelectedPaths,
        Command::Properties,
        Command::ChangeAttributes,
        Command::CreateLink,
        Command::Help,
        Command::Settings,
        Command::FindFiles,
        Command::Compare,
        Command::SyncDirs,
        Command::CreateChecksum,
        Command::VerifyChecksum,
        Command::TestArchive,
        Command::SplitFile,
        Command::CombineFiles,
        Command::CommandHistory,
        Command::OpenTerminal,
        Command::TransferManager,
        Command::RemoteConnect,
        Command::RemoteDisconnect,
    ];

    /// 顯示名稱（說明畫面、工具列提示與功能鍵列共用）。
    pub fn name(self) -> &'static str {
        match self {
            Command::DrivesLeft => tr!("Drives (left panel)"),
            Command::DrivesRight => tr!("Drives (right panel)"),
            Command::Back => tr!("Back"),
            Command::Forward => tr!("Forward"),
            Command::GoUp => tr!("Go to parent folder"),
            Command::GoToRoot => tr!("Go to root folder"),
            Command::OpenCursor => tr!("Open folder"),
            Command::OpenInNewTab => tr!("Open folder in new tab"),
            Command::SyncToLeft => tr!("Open folder in left panel"),
            Command::SyncToRight => tr!("Open folder in right panel"),
            Command::SameFolder => tr!("Same folder in other panel"),
            Command::SwapDirs => tr!("Swap panel folders"),
            Command::SwapPanels => tr!("Swap whole panels"),
            Command::NewTab => tr!("New tab"),
            Command::NewTabBackground => tr!("New tab in background"),
            Command::CloseTab => tr!("Close tab"),
            Command::ToggleLockTab => tr!("Lock / unlock tab"),
            Command::ReopenClosedTab => tr!("Reopen closed tab"),
            Command::NextTab => tr!("Next tab"),
            Command::PrevTab => tr!("Previous tab"),
            Command::DirectoryHotlist => tr!("Directory Hotlist"),
            Command::SelectAll => tr!("Select All"),
            Command::DeselectAll => tr!("Deselect all"),
            Command::InvertSelection => tr!("Invert selection"),
            Command::SaveSelection => tr!("Save selection"),
            Command::RestoreSelection => tr!("Restore selection"),
            Command::SelectMask => tr!("Select mask"),
            Command::DeselectMask => tr!("Deselect by mask"),
            Command::SelectSameExt => tr!("Select same extension"),
            Command::DeselectSameExt => tr!("Deselect same extension"),
            Command::QuickFilter => tr!("Quick filter"),
            Command::ToggleShowHidden => tr!("Show hidden files"),
            Command::ToggleDirsFirst => tr!("Folders first"),
            Command::SortName => tr!("Sort by name"),
            Command::SortExt => tr!("Sort by extension"),
            Command::SortDate => tr!("Sort by date"),
            Command::SortSize => tr!("Sort by size"),
            Command::Refresh => tr!("Refresh"),
            Command::QuickView => tr!("Quick View"),
            Command::QuickViewWindow => tr!("Quick View in separate window"),
            Command::CompareLists => tr!("Compare Lists"),
            Command::CompareListsRecursive => tr!("Compare Lists with subfolders"),
            Command::ListDifferences => tr!("List Differences"),
            Command::HideSame => tr!("Hide Same"),
            Command::CopyPathToCommandLine => tr!("Copy path to command line"),
            Command::CalculateSpace => tr!("Calculate occupied space"),
            Command::CalculateAllDirSizes => tr!("Calculate all folder sizes"),
            Command::BranchView => tr!("Branch View (flat subfolders)"),
            Command::ViewModeBrief => tr!("View mode: Brief"),
            Command::ViewModeFull => tr!("View mode: Full"),
            Command::ViewModeThumbnails => tr!("View mode: Thumbnails"),
            Command::View => tr!("View"),
            Command::Edit => tr!("Edit"),
            Command::NewFile => tr!("New text file"),
            Command::Copy => tr!("Copy"),
            Command::CopyInPlace => tr!("Copy with a new name"),
            Command::Pack => tr!("Pack ZIP"),
            Command::ExtractToOtherPanel => tr!("Extract to other panel..."),
            Command::ExtractHere => tr!("Extract here (folder)"),
            Command::OpenWithDefaultApp => tr!("Open with default app"),
            Command::RevealInFileManager => {
                if cfg!(target_os = "macos") {
                    tr!("Reveal in Finder")
                } else {
                    tr!("Show in File Manager")
                }
            }
            Command::Move => tr!("Move"),
            Command::RenameInPlace => tr!("Rename in place"),
            Command::NewFolder => tr!("New Folder"),
            Command::NewFolderInOtherPanel => tr!("New folder in other panel"),
            Command::Delete => tr!("Delete"),
            Command::DeletePermanently => tr!("Delete permanently"),
            Command::MultiRename => tr!("Multi Rename"),
            Command::CopyFiles => tr!("Copy Files"),
            Command::CutFiles => tr!("Cut Files"),
            Command::PasteFiles => tr!("Paste"),
            Command::Undo => tr!("Undo last operation"),
            Command::CopyFileName => tr!("Copy file name"),
            Command::CopyFullPath => tr!("Copy full path"),
            Command::CopyParentPath => tr!("Copy parent folder path"),
            Command::CopySelectedPaths => tr!("Copy all selected paths"),
            Command::Properties => tr!("Properties"),
            Command::ChangeAttributes => tr!("Change Attributes"),
            Command::CreateLink => tr!("Create Link"),
            Command::Help => tr!("Help"),
            Command::Settings => tr!("Settings"),
            Command::FindFiles => tr!("Find Files"),
            Command::Compare => tr!("Compare"),
            Command::SyncDirs => tr!("Sync Dirs"),
            Command::CreateChecksum => tr!("Create Checksum File"),
            Command::VerifyChecksum => tr!("Verify Checksums"),
            Command::TestArchive => tr!("Test Archive"),
            Command::SplitFile => tr!("Split File"),
            Command::CombineFiles => tr!("Combine Files"),
            Command::CommandHistory => tr!("Command history"),
            Command::OpenTerminal => tr!("Open terminal here"),
            Command::TransferManager => tr!("Background Transfer Manager"),
            Command::RemoteConnect => tr!("Remote Connections (FTP / SFTP / SMB)"),
            Command::RemoteDisconnect => tr!("Disconnect Remote Session"),
        }
    }

    /// 設定檔使用的識別字（列舉名稱，例如 `RenameInPlace`）。
    pub fn id(self) -> String {
        format!("{self:?}")
    }

    pub fn from_id(id: &str) -> Option<Command> {
        Command::ALL.into_iter().find(|c| c.id() == id.trim())
    }

    pub fn category(self) -> Category {
        use Command::*;
        match self {
            DrivesLeft | DrivesRight | Back | Forward | GoUp | GoToRoot | OpenCursor
            | OpenInNewTab | SyncToLeft | SyncToRight | SameFolder | SwapDirs | SwapPanels
            | NewTab | NewTabBackground | CloseTab | ToggleLockTab | ReopenClosedTab | NextTab
            | PrevTab | DirectoryHotlist => Category::Navigation,
            SelectAll
            | DeselectAll
            | InvertSelection
            | SaveSelection
            | RestoreSelection
            | SelectMask
            | DeselectMask
            | SelectSameExt
            | DeselectSameExt
            | QuickFilter
            | ToggleShowHidden
            | ToggleDirsFirst
            | SortName
            | SortExt
            | SortDate
            | SortSize
            | Refresh
            | QuickView
            | QuickViewWindow
            | CompareLists
            | CompareListsRecursive
            | ListDifferences
            | HideSame
            | CopyPathToCommandLine
            | CalculateSpace
            | CalculateAllDirSizes
            | BranchView
            | ViewModeBrief
            | ViewModeFull
            | ViewModeThumbnails => Category::Selection,
            View
            | Edit
            | NewFile
            | Copy
            | CopyInPlace
            | Pack
            | ExtractToOtherPanel
            | ExtractHere
            | OpenWithDefaultApp
            | RevealInFileManager
            | Move
            | RenameInPlace
            | NewFolder
            | NewFolderInOtherPanel
            | Delete
            | DeletePermanently
            | MultiRename
            | CopyFiles
            | CutFiles
            | PasteFiles
            | Undo
            | CopyFileName
            | CopyFullPath
            | CopyParentPath
            | CopySelectedPaths
            | Properties
            | ChangeAttributes
            | CreateLink => Category::Files,
            Help | Settings | FindFiles | Compare | SyncDirs | CreateChecksum | VerifyChecksum
            | TestArchive | SplitFile | CombineFiles | CommandHistory | OpenTerminal
            | TransferManager | RemoteConnect | RemoteDisconnect => Category::Tools,
        }
    }
}

/// 一組按鍵組合。`cmd` 只用於 macOS 的 Command 鍵；其他平台的 Ctrl 一律記為 `ctrl`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shortcut {
    pub key: Key,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub cmd: bool,
}

impl Shortcut {
    pub const fn key(key: Key) -> Self {
        Self {
            key,
            ctrl: false,
            alt: false,
            shift: false,
            cmd: false,
        }
    }
    pub const fn ctrl(mut self) -> Self {
        self.ctrl = true;
        self
    }
    pub const fn alt(mut self) -> Self {
        self.alt = true;
        self
    }
    pub const fn shift(mut self) -> Self {
        self.shift = true;
        self
    }
    pub const fn cmd(mut self) -> Self {
        self.cmd = true;
        self
    }

    /// 由 egui 的按鍵事件建立。macOS 上 Ctrl 與 Command 分開；
    /// 其他平台 egui 的 `command` 就是 Ctrl。
    /// `+` 在多數鍵盤上要按 Shift+=，所以 `=`／`+` 一律視為 Plus 且忽略 Shift。
    /// `{`／`}` 是 Shift+`[`／`]` 的結果，還原成方括號鍵（Shift 保留）。
    pub fn from_event(key: Key, m: Modifiers) -> Self {
        let mac = cfg!(target_os = "macos");
        let plus = matches!(key, Key::Plus | Key::Equals);
        let key = match key {
            Key::OpenCurlyBracket => Key::OpenBracket,
            Key::CloseCurlyBracket => Key::CloseBracket,
            other => other,
        };
        Self {
            key: if plus { Key::Plus } else { key },
            ctrl: if mac { m.ctrl } else { m.ctrl || m.command },
            alt: m.alt,
            shift: m.shift && !plus,
            cmd: mac && (m.mac_cmd || (m.command && !m.ctrl)),
        }
    }

    /// 功能鍵（F1–F12）在文字框有焦點時仍然有效。
    pub fn is_function_key(&self) -> bool {
        matches!(
            self.key,
            Key::F1
                | Key::F2
                | Key::F3
                | Key::F4
                | Key::F5
                | Key::F6
                | Key::F7
                | Key::F8
                | Key::F9
                | Key::F10
                | Key::F11
                | Key::F12
        )
    }

    /// 能否讓使用者綁定：沒有 Ctrl / Alt / Cmd 的一般鍵保留給導覽與快速搜尋，
    /// 只有功能鍵、Delete 與 +/- 例外。
    pub fn is_bindable(&self) -> bool {
        self.ctrl
            || self.alt
            || self.cmd
            || self.is_function_key()
            || matches!(self.key, Key::Delete | Key::Plus | Key::Minus)
    }

    /// 解析 [`Shortcut::label`] 產生的文字。
    pub fn parse(text: &str) -> Option<Shortcut> {
        let mut parts: Vec<&str> = text.trim().split('+').collect();
        let key = match parts.pop()? {
            "Left" => Key::ArrowLeft,
            "Right" => Key::ArrowRight,
            "Up" => Key::ArrowUp,
            "Down" => Key::ArrowDown,
            "PgUp" => Key::PageUp,
            "PgDn" => Key::PageDown,
            "Plus" => Key::Plus,
            "Minus" => Key::Minus,
            "," => Key::Comma,
            "." => Key::Period,
            "\\" => Key::Backslash,
            "[" => Key::OpenBracket,
            "]" => Key::CloseBracket,
            name => Key::from_name(name)?,
        };
        let mut shortcut = Shortcut::key(key);
        for part in parts {
            match part {
                "Ctrl" => shortcut.ctrl = true,
                "Alt" | "Opt" => shortcut.alt = true,
                "Shift" => shortcut.shift = true,
                "Cmd" => shortcut.cmd = true,
                _ => return None,
            }
        }
        Some(shortcut)
    }

    /// 序列化與跨平台內部表示文字，例如 `Ctrl+Shift+F2`。
    /// 與 [`Shortcut::parse`] 一對一對應，用於 `rscommander.ini`。
    pub fn label(&self) -> String {
        let mut out = String::new();
        for (on, name) in [
            (self.ctrl, "Ctrl+"),
            (self.alt, "Alt+"),
            (self.shift, "Shift+"),
            (self.cmd, "Cmd+"),
        ] {
            if on {
                out.push_str(name);
            }
        }
        out.push_str(self.key_name());
        out
    }

    /// 介面顯示用文字：在 macOS 上將 `Alt` 顯示為 `Opt` 並把 `Cmd` 排在最前
    /// （例如 `Cmd+Opt+C`）；其他平台與 [`Shortcut::label`] 相同。
    pub fn display_label(&self) -> String {
        if !cfg!(target_os = "macos") {
            return self.label();
        }
        let mut out = String::new();
        for (on, name) in [
            (self.cmd, "Cmd+"),
            (self.ctrl, "Ctrl+"),
            (self.alt, "Opt+"),
            (self.shift, "Shift+"),
        ] {
            if on {
                out.push_str(name);
            }
        }
        out.push_str(self.key_name());
        out
    }

    fn key_name(&self) -> &'static str {
        match self.key {
            Key::ArrowLeft => "Left",
            Key::ArrowRight => "Right",
            Key::ArrowUp => "Up",
            Key::ArrowDown => "Down",
            Key::PageUp => "PgUp",
            Key::PageDown => "PgDn",
            Key::Plus => "Plus",
            Key::Minus => "Minus",
            Key::Comma => ",",
            Key::Period => ".",
            Key::Backslash => "\\",
            Key::OpenBracket => "[",
            Key::CloseBracket => "]",
            other => other.name(),
        }
    }
}

/// 快速鍵對照表；同一指令可綁多組按鍵，第一組為顯示用的主要按鍵。
#[derive(Clone, Debug)]
pub struct Keymap {
    preset: KeymapPreset,
    bindings: Vec<(Shortcut, Command)>,
}

impl Default for Keymap {
    fn default() -> Self {
        Self::for_preset(KeymapPreset::default())
    }
}

impl Keymap {
    /// 依指定的預設配置方案建立快速鍵對照表。
    pub fn for_preset(preset: KeymapPreset) -> Self {
        let bindings = match preset {
            KeymapPreset::TotalCommander => {
                let mut bindings = Self::total_commander_bindings();
                if cfg!(target_os = "macos") {
                    bindings.extend(Self::total_commander_mac_extras());
                }
                bindings
            }
            KeymapPreset::MacOs => Self::macos_bindings(),
        };
        Self { preset, bindings }
    }

    /// 經典 Total Commander / Windows 預設快速鍵表。
    fn total_commander_bindings() -> Vec<(Shortcut, Command)> {
        use Command::*;
        let k = Shortcut::key;
        let settings_shortcut = if cfg!(target_os = "macos") {
            k(Key::Comma).cmd()
        } else {
            k(Key::Comma).ctrl()
        };
        vec![
            // 導覽
            (k(Key::F1).alt(), DrivesLeft),
            (k(Key::F2).alt(), DrivesRight),
            (k(Key::ArrowLeft).alt(), Back),
            (k(Key::ArrowRight).alt(), Forward),
            (k(Key::PageUp).ctrl(), GoUp),
            (k(Key::Backslash).ctrl(), GoToRoot),
            (k(Key::ArrowDown).ctrl(), OpenCursor),
            (k(Key::PageDown).ctrl(), OpenCursor),
            (k(Key::ArrowUp).ctrl(), OpenInNewTab),
            (k(Key::ArrowLeft).ctrl(), SyncToLeft),
            (k(Key::ArrowRight).ctrl(), SyncToRight),
            (k(Key::E).ctrl(), SameFolder),
            (k(Key::U).ctrl(), SwapDirs),
            (k(Key::U).ctrl().shift(), SwapPanels),
            (k(Key::T).ctrl(), NewTab),
            (k(Key::T).ctrl().shift(), NewTabBackground),
            (k(Key::W).ctrl(), CloseTab),
            (k(Key::L).alt(), ToggleLockTab),
            (k(Key::T).ctrl().alt(), ReopenClosedTab),
            (k(Key::Tab).ctrl(), NextTab),
            (k(Key::Tab).ctrl().shift(), PrevTab),
            (k(Key::D).ctrl(), DirectoryHotlist),
            // 選取與檢視
            (k(Key::A).ctrl(), SelectAll),
            (k(Key::Plus).ctrl(), SelectAll),
            (k(Key::Minus).ctrl(), DeselectAll),
            (k(Key::I).ctrl(), InvertSelection),
            (k(Key::M).alt().shift(), SaveSelection),
            (k(Key::R).alt().shift(), RestoreSelection),
            (k(Key::Plus), SelectMask),
            (k(Key::Minus), DeselectMask),
            (k(Key::Plus).alt(), SelectSameExt),
            (k(Key::Minus).alt(), DeselectSameExt),
            (k(Key::S).ctrl(), QuickFilter),
            (k(Key::H).ctrl(), ToggleShowHidden),
            (k(Key::F3).ctrl(), SortName),
            (k(Key::F4).ctrl(), SortExt),
            (k(Key::F5).ctrl(), SortDate),
            (k(Key::F6).ctrl(), SortSize),
            (k(Key::F2), Refresh),
            (k(Key::R).ctrl(), Refresh),
            (k(Key::Y).ctrl(), QuickView),
            (k(Key::Y).ctrl().shift(), QuickViewWindow),
            (k(Key::F2).shift(), CompareLists),
            (k(Key::F2).alt().shift(), CompareListsRecursive),
            (k(Key::C).alt().shift(), ListDifferences),
            (k(Key::F2).ctrl().shift(), HideSame),
            (k(Key::P).ctrl(), CopyPathToCommandLine),
            (k(Key::L).ctrl(), CalculateSpace),
            (k(Key::Enter).alt().shift(), CalculateAllDirSizes),
            (k(Key::B).ctrl(), BranchView),
            (k(Key::F1).ctrl(), ViewModeBrief),
            (k(Key::F2).ctrl(), ViewModeFull),
            (k(Key::F1).ctrl().shift(), ViewModeThumbnails),
            // 檔案作業
            (k(Key::F3), View),
            (k(Key::F4), Edit),
            (k(Key::F4).shift(), NewFile),
            (k(Key::F5), Copy),
            (k(Key::F5).shift(), CopyInPlace),
            (k(Key::F5).alt(), Pack),
            (k(Key::F6), Move),
            (k(Key::F6).shift(), RenameInPlace),
            (k(Key::F7), NewFolder),
            (k(Key::F7).shift(), NewFolderInOtherPanel),
            (k(Key::F8), Delete),
            (k(Key::Delete), Delete),
            (k(Key::F8).shift(), DeletePermanently),
            (k(Key::Delete).shift(), DeletePermanently),
            (k(Key::M).ctrl(), MultiRename),
            (k(Key::C).ctrl(), CopyFiles),
            (k(Key::X).ctrl(), CutFiles),
            (k(Key::V).ctrl(), PasteFiles),
            (k(Key::Z).ctrl(), Undo),
            (k(Key::Enter).alt(), Properties),
            (k(Key::A).alt().shift(), ChangeAttributes),
            (k(Key::F6).alt(), CreateLink),
            // 工具
            (k(Key::F1), Help),
            (k(Key::O).alt(), Settings),
            (settings_shortcut, Settings),
            (k(Key::F7).alt(), FindFiles),
            (k(Key::C).alt(), Compare),
            (k(Key::S).alt(), SyncDirs),
            (k(Key::H).ctrl().shift(), CreateChecksum),
            (k(Key::H).alt().shift(), VerifyChecksum),
            (k(Key::F9).alt().shift(), TestArchive),
            (k(Key::S).ctrl().shift(), SplitFile),
            (k(Key::S).alt().shift(), CombineFiles),
            (k(Key::F8).alt(), CommandHistory),
            (k(Key::T).alt(), OpenTerminal),
            (k(Key::B).ctrl().shift(), TransferManager),
            (k(Key::F).ctrl(), RemoteConnect),
            (k(Key::F).ctrl().shift(), RemoteDisconnect),
        ]
    }

    /// Total Commander 方案在 macOS 上附加的 `Cmd` 備用鍵（排在 TC 主鍵之後，
    /// 不改變工具列與功能鍵列顯示），讓 Mac 慣用的複製／貼上等按鍵仍可使用。
    fn total_commander_mac_extras() -> Vec<(Shortcut, Command)> {
        use Command::*;
        let k = Shortcut::key;
        vec![
            (k(Key::OpenBracket).cmd(), Back),
            (k(Key::CloseBracket).cmd(), Forward),
            (k(Key::ArrowUp).cmd(), GoUp),
            (k(Key::ArrowDown).cmd(), OpenCursor),
            (k(Key::T).cmd(), NewTab),
            (k(Key::T).cmd().shift(), NewTabBackground),
            (k(Key::W).cmd(), CloseTab),
            (k(Key::A).cmd(), SelectAll),
            (k(Key::R).cmd(), Refresh),
            (k(Key::Y).cmd(), QuickView),
            (k(Key::Y).cmd().shift(), QuickViewWindow),
            (k(Key::D).cmd(), CopyInPlace),
            (k(Key::N).cmd().shift(), NewFolder),
            (k(Key::Backspace).cmd(), Delete),
            (k(Key::Backspace).cmd().alt(), DeletePermanently),
            (k(Key::C).cmd(), CopyFiles),
            (k(Key::X).cmd(), CutFiles),
            (k(Key::V).cmd(), PasteFiles),
            (k(Key::Z).cmd(), Undo),
            (k(Key::I).cmd(), Properties),
            (k(Key::F).cmd(), FindFiles),
        ]
    }

    /// macOS 預設快速鍵表：每個指令先列 Mac / Finder 慣用的 `Cmd` 鍵（主要顯示），
    /// 再列原 TC 鍵作為相容備用鍵。底部功能鍵列的指令（F2–F8）仍以 F 鍵為主。
    ///
    /// 主要鍵避開系統保留鍵：`Cmd+Q/H/M`、`Cmd+Opt+H/M`、`Cmd+Space`、`Ctrl+Space`、
    /// `Ctrl+方向鍵`（Mission Control）與 `Ctrl+F1`–`F8`（鍵盤導覽）。
    /// 相容備用鍵（如 `Ctrl+F3`、`Ctrl+Up`、`Opt+F1`）可能被系統先攔截，
    /// 只有在使用者關閉對應系統快捷鍵時才會生效。
    fn macos_bindings() -> Vec<(Shortcut, Command)> {
        use Command::*;
        let k = Shortcut::key;
        vec![
            // 導覽
            (k(Key::Num1).cmd(), DrivesLeft),
            (k(Key::F1).alt(), DrivesLeft),
            (k(Key::Num2).cmd(), DrivesRight),
            (k(Key::F2).alt(), DrivesRight),
            (k(Key::OpenBracket).cmd(), Back),
            (k(Key::ArrowLeft).cmd(), Back),
            (k(Key::ArrowLeft).alt(), Back),
            (k(Key::CloseBracket).cmd(), Forward),
            (k(Key::ArrowRight).cmd(), Forward),
            (k(Key::ArrowRight).alt(), Forward),
            (k(Key::ArrowUp).cmd(), GoUp),
            (k(Key::PageUp).ctrl(), GoUp),
            (k(Key::Backslash).cmd(), GoToRoot),
            (k(Key::Backslash).ctrl(), GoToRoot),
            (k(Key::ArrowDown).cmd(), OpenCursor),
            (k(Key::PageDown).ctrl(), OpenCursor),
            (k(Key::ArrowDown).cmd().shift(), OpenInNewTab),
            (k(Key::ArrowUp).ctrl(), OpenInNewTab),
            (k(Key::ArrowLeft).cmd().alt(), SyncToLeft),
            (k(Key::ArrowLeft).ctrl(), SyncToLeft),
            (k(Key::ArrowRight).cmd().alt(), SyncToRight),
            (k(Key::ArrowRight).ctrl(), SyncToRight),
            (k(Key::E).cmd(), SameFolder),
            (k(Key::E).ctrl(), SameFolder),
            (k(Key::U).cmd(), SwapDirs),
            (k(Key::U).ctrl(), SwapDirs),
            (k(Key::U).cmd().shift(), SwapPanels),
            (k(Key::U).ctrl().shift(), SwapPanels),
            (k(Key::T).cmd(), NewTab),
            (k(Key::T).ctrl(), NewTab),
            (k(Key::T).cmd().shift(), NewTabBackground),
            (k(Key::T).ctrl().shift(), NewTabBackground),
            (k(Key::W).cmd(), CloseTab),
            (k(Key::W).ctrl(), CloseTab),
            (k(Key::L).cmd().shift(), ToggleLockTab),
            (k(Key::L).alt(), ToggleLockTab),
            (k(Key::T).cmd().alt().shift(), ReopenClosedTab),
            (k(Key::T).ctrl().alt(), ReopenClosedTab),
            (k(Key::Tab).ctrl(), NextTab),
            (k(Key::CloseBracket).cmd().shift(), NextTab),
            (k(Key::Tab).ctrl().shift(), PrevTab),
            (k(Key::OpenBracket).cmd().shift(), PrevTab),
            (k(Key::B).cmd(), DirectoryHotlist),
            (k(Key::D).ctrl(), DirectoryHotlist),
            // 選取與檢視
            (k(Key::A).cmd(), SelectAll),
            (k(Key::A).ctrl(), SelectAll),
            (k(Key::Plus).ctrl(), SelectAll),
            (k(Key::A).cmd().alt(), DeselectAll),
            (k(Key::Minus).ctrl(), DeselectAll),
            (k(Key::I).cmd().alt(), InvertSelection),
            (k(Key::I).ctrl(), InvertSelection),
            (k(Key::M).alt().shift(), SaveSelection),
            (k(Key::R).alt().shift(), RestoreSelection),
            (k(Key::Plus), SelectMask),
            (k(Key::Minus), DeselectMask),
            (k(Key::Plus).alt(), SelectSameExt),
            (k(Key::Minus).alt(), DeselectSameExt),
            (k(Key::F).cmd().shift(), QuickFilter),
            (k(Key::S).ctrl(), QuickFilter),
            (k(Key::Period).cmd().shift(), ToggleShowHidden),
            (k(Key::H).ctrl(), ToggleShowHidden),
            (k(Key::Num1).cmd().alt(), SortName),
            (k(Key::F3).ctrl(), SortName),
            (k(Key::Num2).cmd().alt(), SortExt),
            (k(Key::F4).ctrl(), SortExt),
            (k(Key::Num3).cmd().alt(), SortDate),
            (k(Key::F5).ctrl(), SortDate),
            (k(Key::Num4).cmd().alt(), SortSize),
            (k(Key::F6).ctrl(), SortSize),
            (k(Key::F2), Refresh),
            (k(Key::R).cmd(), Refresh),
            (k(Key::R).ctrl(), Refresh),
            (k(Key::Y).cmd(), QuickView),
            (k(Key::Y).cmd().shift(), QuickViewWindow),
            (k(Key::Y).ctrl(), QuickView),
            (k(Key::Y).ctrl().shift(), QuickViewWindow),
            (k(Key::F2).shift(), CompareLists),
            (k(Key::F2).alt().shift(), CompareListsRecursive),
            (k(Key::C).alt().shift(), ListDifferences),
            (k(Key::F2).ctrl().shift(), HideSame),
            (k(Key::P).ctrl(), CopyPathToCommandLine),
            (k(Key::L).ctrl(), CalculateSpace),
            (k(Key::Enter).cmd().alt(), CalculateAllDirSizes),
            (k(Key::Enter).alt().shift(), CalculateAllDirSizes),
            (k(Key::B).cmd().alt(), BranchView),
            (k(Key::B).ctrl(), BranchView),
            (k(Key::Num5).cmd().alt(), ViewModeBrief),
            (k(Key::F1).ctrl(), ViewModeBrief),
            (k(Key::Num6).cmd().alt(), ViewModeFull),
            (k(Key::F2).ctrl(), ViewModeFull),
            (k(Key::Num7).cmd().alt(), ViewModeThumbnails),
            (k(Key::F1).ctrl().shift(), ViewModeThumbnails),
            // 檔案作業（F3–F8 維持為底部功能鍵列主鍵）
            (k(Key::F3), View),
            (k(Key::F4), Edit),
            (k(Key::F4).shift(), NewFile),
            (k(Key::F5), Copy),
            (k(Key::F5).shift(), CopyInPlace),
            (k(Key::D).cmd(), CopyInPlace),
            (k(Key::P).cmd().alt(), Pack),
            (k(Key::F5).alt(), Pack),
            (k(Key::F6), Move),
            (k(Key::F6).shift(), RenameInPlace),
            (k(Key::F7), NewFolder),
            (k(Key::N).cmd().shift(), NewFolder),
            (k(Key::F7).shift(), NewFolderInOtherPanel),
            (k(Key::F8), Delete),
            (k(Key::Backspace).cmd(), Delete),
            (k(Key::Delete), Delete),
            (k(Key::F8).shift(), DeletePermanently),
            (k(Key::Backspace).cmd().alt(), DeletePermanently),
            (k(Key::Delete).shift(), DeletePermanently),
            (k(Key::M).cmd().shift(), MultiRename),
            (k(Key::M).ctrl(), MultiRename),
            (k(Key::C).cmd(), CopyFiles),
            (k(Key::C).ctrl(), CopyFiles),
            (k(Key::X).cmd(), CutFiles),
            (k(Key::X).ctrl(), CutFiles),
            (k(Key::V).cmd(), PasteFiles),
            (k(Key::V).ctrl(), PasteFiles),
            (k(Key::Z).cmd(), Undo),
            (k(Key::Z).ctrl(), Undo),
            (k(Key::I).cmd(), Properties),
            (k(Key::Enter).alt(), Properties),
            (k(Key::A).cmd().shift(), ChangeAttributes),
            (k(Key::A).alt().shift(), ChangeAttributes),
            (k(Key::N).cmd().alt(), CreateLink),
            (k(Key::F6).alt(), CreateLink),
            // 工具
            (k(Key::F1), Help),
            (k(Key::Comma).cmd(), Settings),
            (k(Key::O).alt(), Settings),
            (k(Key::F).cmd(), FindFiles),
            (k(Key::F7).alt(), FindFiles),
            (k(Key::C).cmd().alt(), Compare),
            (k(Key::C).alt(), Compare),
            (k(Key::S).cmd().alt(), SyncDirs),
            (k(Key::S).alt(), SyncDirs),
            (k(Key::H).cmd().shift(), CreateChecksum),
            (k(Key::H).ctrl().shift(), CreateChecksum),
            (k(Key::V).cmd().alt(), VerifyChecksum),
            (k(Key::H).alt().shift(), VerifyChecksum),
            (k(Key::F9).alt().shift(), TestArchive),
            (k(Key::S).cmd().shift(), SplitFile),
            (k(Key::S).ctrl().shift(), SplitFile),
            (k(Key::J).cmd().shift(), CombineFiles),
            (k(Key::S).alt().shift(), CombineFiles),
            (k(Key::L).cmd().alt(), CommandHistory),
            (k(Key::F8).alt(), CommandHistory),
            (k(Key::T).cmd().alt(), OpenTerminal),
            (k(Key::T).alt(), OpenTerminal),
            (k(Key::B).cmd().shift(), TransferManager),
            (k(Key::B).ctrl().shift(), TransferManager),
            (k(Key::K).cmd(), RemoteConnect),
            (k(Key::F).ctrl(), RemoteConnect),
            (k(Key::K).cmd().shift(), RemoteDisconnect),
            (k(Key::F).ctrl().shift(), RemoteDisconnect),
        ]
    }

    /// 目前使用的預設配置方案。
    pub fn preset(&self) -> KeymapPreset {
        self.preset
    }

    /// 切換配置方案並重設為該方案的預設快速鍵。
    pub fn set_preset(&mut self, preset: KeymapPreset) {
        *self = Self::for_preset(preset);
    }

    /// 以指定配置方案為基底，套用設定檔中的自訂值：(指令識別字, 以空白分隔的按鍵文字)。
    /// 無法辨識的指令或按鍵直接略過。
    pub fn with_overrides<'a>(
        preset: KeymapPreset,
        overrides: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Self {
        let mut keymap = Keymap::for_preset(preset);
        for (id, keys) in overrides {
            let Some(command) = Command::from_id(id) else {
                continue;
            };
            let shortcuts: Vec<Shortcut> = keys
                .split_whitespace()
                .filter_map(Shortcut::parse)
                .filter(Shortcut::is_bindable)
                // 可攜設定檔在 macOS 以外載入時，Cmd 組合鍵按不出來，略過。
                .filter(|s| cfg!(target_os = "macos") || !s.cmd)
                .collect();
            // 空字串代表刻意不綁按鍵；有文字但全部無效時保留預設，避免快速鍵被清空。
            if shortcuts.is_empty() && !keys.trim().is_empty() {
                continue;
            }
            keymap.bindings.retain(|(_, c)| *c != command);
            for shortcut in shortcuts {
                keymap.add(command, shortcut);
            }
        }
        keymap
    }

    /// 與目前配置方案預設不同的指令，格式同 [`Keymap::with_overrides`]；空字串代表沒有按鍵。
    pub fn overrides(&self) -> Vec<(String, String)> {
        let defaults = Keymap::for_preset(self.preset);
        Command::ALL
            .into_iter()
            .filter(|c| !self.shortcuts(*c).eq(defaults.shortcuts(*c)))
            .map(|c| {
                let keys: Vec<String> = self.shortcuts(c).map(|s| s.label()).collect();
                (c.id(), keys.join(" "))
            })
            .collect()
    }

    /// 替指令加一組按鍵；若原本屬於其他指令，從該指令移除並回傳它。
    pub fn add(&mut self, command: Command, shortcut: Shortcut) -> Option<Command> {
        let previous = self.lookup(shortcut);
        self.bindings.retain(|(s, _)| *s != shortcut);
        self.bindings.push((shortcut, command));
        previous.filter(|p| *p != command)
    }

    pub fn remove(&mut self, command: Command, shortcut: Shortcut) {
        self.bindings
            .retain(|(s, c)| !(*s == shortcut && *c == command));
    }

    /// 指令恢復為目前配置方案的預設按鍵（被其他指令占用的會搶回來）。
    pub fn reset(&mut self, command: Command) {
        self.bindings.retain(|(_, c)| *c != command);
        for shortcut in Keymap::for_preset(self.preset)
            .shortcuts(command)
            .collect::<Vec<_>>()
        {
            self.add(command, shortcut);
        }
    }

    pub fn is_default(&self, command: Command) -> bool {
        self.shortcuts(command)
            .eq(Keymap::for_preset(self.preset).shortcuts(command))
    }

    pub fn lookup(&self, shortcut: Shortcut) -> Option<Command> {
        self.bindings
            .iter()
            .find(|(s, _)| *s == shortcut)
            .map(|(_, c)| *c)
    }

    /// 某指令的所有按鍵組合（依表中順序）。
    pub fn shortcuts(&self, command: Command) -> impl Iterator<Item = Shortcut> + '_ {
        self.bindings
            .iter()
            .filter(move |(_, c)| *c == command)
            .map(|(s, _)| *s)
    }

    /// 指令的主要按鍵顯示文字；未綁定時為空字串。
    pub fn label(&self, command: Command) -> String {
        self.shortcuts(command)
            .next()
            .map(|s| s.display_label())
            .unwrap_or_default()
    }

    /// 工具列提示：`名稱 (按鍵)`；未綁定時只有名稱。
    pub fn hint(&self, command: Command) -> String {
        let label = self.label(command);
        if label.is_empty() {
            command.name().to_string()
        } else {
            format!("{} ({label})", command.name())
        }
    }

    /// F1 說明：依分類列出每個指令的所有按鍵，最後附上固定按鍵與命令列說明。
    pub fn help_text(&self) -> String {
        let mut out = String::new();
        for category in Category::ALL {
            out.push_str(category.title());
            out.push('\n');
            for command in Command::ALL.iter().filter(|c| c.category() == category) {
                let keys: Vec<String> = self
                    .shortcuts(*command)
                    .map(|s| s.display_label())
                    .collect();
                if keys.is_empty() {
                    continue;
                }
                out.push_str(&format!("  {:<22} {}\n", keys.join(" / "), command.name()));
            }
            out.push('\n');
        }
        out.push_str(crate::i18n::tr(FIXED_KEYS_HELP));
        out
    }
}

/// 不在對照表內的固定按鍵與命令列語法（英文原文，也是翻譯 key）。
pub const FIXED_KEYS_HELP: &str = "\
Fixed keys
  Tab              Switch active panel
  Enter            Open folder / run file (Shift+Enter: via system)
  Backspace        Go to parent folder
  Insert / Space   Select item and move down
  Arrows, PgUp/PgDn, Home/End  Move cursor
  Esc              Clear quick search, filter or Quick View
  Enter on ZIP     Browse archive contents (F5 extracts, F3 views entries)

Command line
  cd <dir>         Change folder
  md <name>        Create folder
  rd <name>        Remove an empty folder
  <command>        Run through the system shell (cmd.exe / sh)
";

#[cfg(test)]
mod tests {
    use super::*;

    /// 只放進選單、刻意不占用預設按鍵的指令；使用者可在設定畫面自行綁定。
    const UNBOUND: [Command; 9] = [
        Command::ToggleDirsFirst,
        Command::ExtractToOtherPanel,
        Command::ExtractHere,
        Command::OpenWithDefaultApp,
        Command::RevealInFileManager,
        Command::CopyFileName,
        Command::CopyFullPath,
        Command::CopyParentPath,
        Command::CopySelectedPaths,
    ];

    #[test]
    fn every_command_listed_once_and_bound_in_all_presets() {
        for preset in KeymapPreset::ALL {
            let keymap = Keymap::for_preset(preset);
            for (i, command) in Command::ALL.iter().enumerate() {
                assert!(
                    !Command::ALL[..i].contains(command),
                    "{command:?} listed twice"
                );
                assert_eq!(
                    keymap.shortcuts(*command).next().is_none(),
                    UNBOUND.contains(command),
                    "{command:?} default shortcut mismatch in {preset:?}"
                );
            }
        }
    }

    #[test]
    fn default_bindings_have_no_conflicts_in_all_presets() {
        for preset in KeymapPreset::ALL {
            let keymap = Keymap::for_preset(preset);
            for (i, (shortcut, _)) in keymap.bindings.iter().enumerate() {
                assert!(
                    !keymap.bindings[..i].iter().any(|(s, _)| s == shortcut),
                    "duplicate binding {} in {preset:?}",
                    shortcut.label()
                );
            }
        }
    }

    /// egui 會攔截結束程式的快速鍵（Linux／Windows 為 `Ctrl+Q`，比對時忽略多按的
    /// Shift 與 Alt），綁在上面的指令會連帶關閉程式。
    #[test]
    fn default_bindings_avoid_egui_quit_shortcuts() {
        let quit_shortcuts = eframe::egui::Options::default().quit_shortcuts;
        assert!(!quit_shortcuts.is_empty());
        for preset in KeymapPreset::available() {
            for (shortcut, command) in &Keymap::for_preset(*preset).bindings {
                let pressed = Modifiers {
                    alt: shortcut.alt,
                    ctrl: shortcut.ctrl,
                    shift: shortcut.shift,
                    mac_cmd: shortcut.cmd,
                    command: if cfg!(target_os = "macos") {
                        shortcut.cmd
                    } else {
                        shortcut.ctrl
                    },
                };
                for quit in &quit_shortcuts {
                    assert!(
                        shortcut.key != quit.logical_key
                            || !pressed.matches_logically(quit.modifiers),
                        "{command:?} uses {}, which quits the app",
                        shortcut.label()
                    );
                }
            }
        }
    }

    #[test]
    fn lookup_and_labels() {
        let tc = Keymap::for_preset(KeymapPreset::TotalCommander);
        assert_eq!(
            tc.lookup(Shortcut::key(Key::F2).ctrl().shift()),
            Some(Command::HideSame)
        );
        assert_eq!(tc.lookup(Shortcut::key(Key::F2)), Some(Command::Refresh));
        assert_eq!(tc.label(Command::HideSame), "Ctrl+Shift+F2");
        if cfg!(target_os = "macos") {
            assert_eq!(tc.label(Command::Back), "Opt+Left");
            assert_eq!(tc.hint(Command::Compare), "Compare (Opt+C)");
        } else {
            assert_eq!(tc.label(Command::Back), "Alt+Left");
            assert_eq!(tc.hint(Command::Compare), "Compare (Alt+C)");
        }

        let mac = Keymap::for_preset(KeymapPreset::MacOs);
        assert_eq!(mac.label(Command::Back), "Cmd+[");
        assert_eq!(mac.label(Command::FindFiles), "Cmd+F");
        assert_eq!(mac.label(Command::DrivesLeft), "Cmd+1");
        if cfg!(target_os = "macos") {
            assert_eq!(mac.hint(Command::Compare), "Compare (Cmd+Opt+C)");
        }
    }

    #[test]
    fn plus_ignores_shift_and_equals_is_plus() {
        let keymap = Keymap::default();
        for (key, mods) in [
            (Key::Plus, Modifiers::SHIFT),
            (Key::Equals, Modifiers::NONE),
            (Key::Equals, Modifiers::SHIFT),
        ] {
            assert_eq!(
                keymap.lookup(Shortcut::from_event(key, mods)),
                Some(Command::SelectMask)
            );
        }
        assert_eq!(
            keymap.lookup(Shortcut::from_event(
                Key::Equals,
                Modifiers::CTRL | Modifiers::SHIFT
            )),
            Some(Command::SelectAll)
        );
    }

    #[test]
    fn labels_parse_back() {
        for preset in KeymapPreset::ALL {
            let keymap = Keymap::for_preset(preset);
            for (shortcut, _) in &keymap.bindings {
                assert_eq!(Shortcut::parse(&shortcut.label()), Some(*shortcut));
                assert_eq!(Shortcut::parse(&shortcut.display_label()), Some(*shortcut));
            }
        }
        assert_eq!(Shortcut::parse("Ctrl+Nope"), None);
    }

    #[test]
    fn overrides_round_trip_and_steal_keys() {
        let mut keymap = Keymap::for_preset(KeymapPreset::TotalCommander);
        assert_eq!(
            keymap.add(Command::RenameInPlace, Shortcut::key(Key::F2)),
            Some(Command::Refresh)
        );
        // macOS 上 TC 方案附加 Cmd+R 備用鍵
        let expected_refresh = if cfg!(target_os = "macos") {
            "Ctrl+R Cmd+R"
        } else {
            "Ctrl+R"
        };
        let overrides = keymap.overrides();
        assert_eq!(
            overrides,
            vec![
                ("Refresh".to_string(), expected_refresh.to_string()),
                ("RenameInPlace".to_string(), "Shift+F6 F2".to_string()),
            ]
        );
        let loaded = Keymap::with_overrides(
            KeymapPreset::TotalCommander,
            overrides.iter().map(|(a, b)| (a.as_str(), b.as_str())),
        );
        assert_eq!(loaded.overrides(), overrides);
        assert_eq!(
            loaded.lookup(Shortcut::key(Key::F2)),
            Some(Command::RenameInPlace)
        );

        keymap.reset(Command::Refresh);
        assert_eq!(
            keymap.lookup(Shortcut::key(Key::F2)),
            Some(Command::Refresh)
        );
        assert!(keymap.is_default(Command::Refresh));
        assert!(keymap.is_default(Command::RenameInPlace));
        assert!(keymap.overrides().is_empty());

        keymap.set_preset(KeymapPreset::MacOs);
        assert_eq!(keymap.preset(), KeymapPreset::MacOs);
        assert!(keymap.overrides().is_empty());
        assert_eq!(keymap.label(Command::FindFiles), "Cmd+F");
    }

    #[test]
    fn plain_letters_are_not_bindable() {
        assert!(!Shortcut::key(Key::A).is_bindable());
        assert!(!Shortcut::key(Key::Enter).shift().is_bindable());
        assert!(Shortcut::key(Key::A).ctrl().is_bindable());
        assert!(Shortcut::key(Key::F2).is_bindable());
    }

    #[test]
    fn ctrl_event_maps_to_ctrl_shortcut() {
        let shortcut = Shortcut::from_event(Key::C, Modifiers::CTRL);
        assert_eq!(shortcut, Shortcut::key(Key::C).ctrl());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_default_cmd_shortcuts() {
        let keymap = Keymap::default();
        assert_eq!(keymap.preset(), KeymapPreset::MacOs);
        let cmd = Modifiers::MAC_CMD;
        let cmd_shift = Modifiers::MAC_CMD | Modifiers::SHIFT;
        let cmd_alt = Modifiers::MAC_CMD | Modifiers::ALT;

        assert_eq!(
            keymap.lookup(Shortcut::from_event(Key::C, cmd)),
            Some(Command::CopyFiles)
        );
        assert_eq!(
            keymap.lookup(Shortcut::from_event(Key::X, cmd)),
            Some(Command::CutFiles)
        );
        assert_eq!(
            keymap.lookup(Shortcut::from_event(Key::V, cmd)),
            Some(Command::PasteFiles)
        );
        assert_eq!(
            keymap.lookup(Shortcut::from_event(Key::A, cmd)),
            Some(Command::SelectAll)
        );
        assert_eq!(
            keymap.lookup(Shortcut::from_event(Key::Backspace, cmd)),
            Some(Command::Delete)
        );
        // Finder 慣例：Cmd+Opt+Backspace 立即刪除；Cmd+Shift+Backspace（清空垃圾桶）不綁
        assert_eq!(
            keymap.lookup(Shortcut::from_event(Key::Backspace, cmd_alt)),
            Some(Command::DeletePermanently)
        );
        assert_eq!(
            keymap.lookup(Shortcut::from_event(Key::Backspace, cmd_shift)),
            None
        );
        // Cmd+Opt+H 是系統「隱藏其他」，不可綁定
        assert_eq!(keymap.lookup(Shortcut::from_event(Key::H, cmd_alt)), None);
        assert_eq!(keymap.label(Command::CommandHistory), "Cmd+Opt+L");
        assert_eq!(keymap.label(Command::Back), "Cmd+[");
        assert_eq!(keymap.label(Command::SortName), "Cmd+Opt+1");
        // Shift+] 由 egui 回報為 `}`，仍對應 Cmd+Shift+]
        assert_eq!(
            keymap.lookup(Shortcut::from_event(Key::CloseCurlyBracket, cmd_shift)),
            Some(Command::NextTab)
        );
        assert_eq!(
            keymap.lookup(Shortcut::from_event(Key::F, cmd)),
            Some(Command::FindFiles)
        );
        assert_eq!(
            keymap.lookup(Shortcut::from_event(Key::N, cmd_shift)),
            Some(Command::NewFolder)
        );
        assert_eq!(
            keymap.lookup(Shortcut::from_event(Key::C, cmd_alt)),
            Some(Command::Compare)
        );
        assert_eq!(
            keymap.lookup(Shortcut::from_event(Key::Y, cmd)),
            Some(Command::QuickView)
        );
        // 底部功能鍵列保留 F 鍵為主顯示；一般操作改顯示 Cmd
        assert_eq!(keymap.label(Command::Delete), "F8");
        assert_eq!(keymap.label(Command::CopyFiles), "Cmd+C");
        assert_eq!(keymap.label(Command::Compare), "Cmd+Opt+C");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn total_commander_preset_keeps_cmd_extras_on_macos() {
        let keymap = Keymap::for_preset(KeymapPreset::TotalCommander);
        let cmd = Modifiers::MAC_CMD;
        for (key, command) in [
            (Key::C, Command::CopyFiles),
            (Key::X, Command::CutFiles),
            (Key::V, Command::PasteFiles),
            (Key::A, Command::SelectAll),
            (Key::F, Command::FindFiles),
        ] {
            assert_eq!(keymap.lookup(Shortcut::from_event(key, cmd)), Some(command));
        }
        // TC 主鍵仍為主要顯示
        assert_eq!(keymap.label(Command::CopyFiles), "Ctrl+C");
        assert_eq!(keymap.label(Command::Back), "Opt+Left");
        assert_eq!(KeymapPreset::from_code("macos"), KeymapPreset::MacOs);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn macos_preset_unavailable_elsewhere() {
        assert_eq!(KeymapPreset::available(), &[KeymapPreset::TotalCommander]);
        assert_eq!(
            KeymapPreset::from_code("macos"),
            KeymapPreset::TotalCommander
        );
    }
}
