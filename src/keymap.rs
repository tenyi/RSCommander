//! 快速鍵對照表：按鍵組合 → 指令。
//!
//! 鍵盤處理、工具列提示、功能鍵列與 F1 說明都從同一張表取得快速鍵。
//! 使用者可在設定畫面修改；設定檔只存與預設不同的指令（`shortcut.<指令>=<按鍵…>`）。
//! 游標移動、Enter、Tab、Esc 等基本導覽鍵不在表內（固定不變）。

use eframe::egui::{Key, Modifiers};

/// 可綁定快速鍵的指令。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Command {
    // 導覽
    DrivesLeft,
    DrivesRight,
    Back,
    Forward,
    GoUp,
    OpenCursor,
    OpenInNewTab,
    SwapDirs,
    SwapPanels,
    NewTab,
    NewTabBackground,
    CloseTab,
    NextTab,
    PrevTab,
    // 選取與檢視
    SelectAll,
    DeselectAll,
    SelectMask,
    DeselectMask,
    SelectSameExt,
    DeselectSameExt,
    QuickFilter,
    SortName,
    SortExt,
    SortDate,
    SortSize,
    Refresh,
    QuickView,
    CompareLists,
    HideSame,
    CopyPathToCommandLine,
    CalculateSpace,
    // 檔案作業
    View,
    Edit,
    NewFile,
    Copy,
    CopyInPlace,
    Pack,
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
    Properties,
    // 工具
    Help,
    Settings,
    FindFiles,
    Compare,
    SyncDirs,
    CommandHistory,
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
    pub const ALL: [Command; 54] = [
        Command::DrivesLeft,
        Command::DrivesRight,
        Command::Back,
        Command::Forward,
        Command::GoUp,
        Command::OpenCursor,
        Command::OpenInNewTab,
        Command::SwapDirs,
        Command::SwapPanels,
        Command::NewTab,
        Command::NewTabBackground,
        Command::CloseTab,
        Command::NextTab,
        Command::PrevTab,
        Command::SelectAll,
        Command::DeselectAll,
        Command::SelectMask,
        Command::DeselectMask,
        Command::SelectSameExt,
        Command::DeselectSameExt,
        Command::QuickFilter,
        Command::SortName,
        Command::SortExt,
        Command::SortDate,
        Command::SortSize,
        Command::Refresh,
        Command::QuickView,
        Command::CompareLists,
        Command::HideSame,
        Command::CopyPathToCommandLine,
        Command::CalculateSpace,
        Command::View,
        Command::Edit,
        Command::NewFile,
        Command::Copy,
        Command::CopyInPlace,
        Command::Pack,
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
        Command::Properties,
        Command::Help,
        Command::Settings,
        Command::FindFiles,
        Command::Compare,
        Command::SyncDirs,
        Command::CommandHistory,
    ];

    /// 顯示名稱（說明畫面、工具列提示與功能鍵列共用）。
    pub fn name(self) -> &'static str {
        match self {
            Command::DrivesLeft => tr!("Drives (left panel)"),
            Command::DrivesRight => tr!("Drives (right panel)"),
            Command::Back => tr!("Back"),
            Command::Forward => tr!("Forward"),
            Command::GoUp => tr!("Go to parent folder"),
            Command::OpenCursor => tr!("Open folder"),
            Command::OpenInNewTab => tr!("Open folder in new tab"),
            Command::SwapDirs => tr!("Swap panel folders"),
            Command::SwapPanels => tr!("Swap whole panels"),
            Command::NewTab => tr!("New tab"),
            Command::NewTabBackground => tr!("New tab in background"),
            Command::CloseTab => tr!("Close tab"),
            Command::NextTab => tr!("Next tab"),
            Command::PrevTab => tr!("Previous tab"),
            Command::SelectAll => tr!("Select All"),
            Command::DeselectAll => tr!("Deselect all"),
            Command::SelectMask => tr!("Select mask"),
            Command::DeselectMask => tr!("Deselect by mask"),
            Command::SelectSameExt => tr!("Select same extension"),
            Command::DeselectSameExt => tr!("Deselect same extension"),
            Command::QuickFilter => tr!("Quick filter"),
            Command::SortName => tr!("Sort by name"),
            Command::SortExt => tr!("Sort by extension"),
            Command::SortDate => tr!("Sort by date"),
            Command::SortSize => tr!("Sort by size"),
            Command::Refresh => tr!("Refresh"),
            Command::QuickView => tr!("Quick View"),
            Command::CompareLists => tr!("Compare Lists"),
            Command::HideSame => tr!("Hide Same"),
            Command::CopyPathToCommandLine => tr!("Copy path to command line"),
            Command::CalculateSpace => tr!("Calculate occupied space"),
            Command::View => tr!("View"),
            Command::Edit => tr!("Edit"),
            Command::NewFile => tr!("New text file"),
            Command::Copy => tr!("Copy"),
            Command::CopyInPlace => tr!("Copy with a new name"),
            Command::Pack => tr!("Pack ZIP"),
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
            Command::Properties => tr!("Properties"),
            Command::Help => tr!("Help"),
            Command::Settings => tr!("Settings"),
            Command::FindFiles => tr!("Find Files"),
            Command::Compare => tr!("Compare"),
            Command::SyncDirs => tr!("Sync Dirs"),
            Command::CommandHistory => tr!("Command history"),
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
            DrivesLeft | DrivesRight | Back | Forward | GoUp | OpenCursor | OpenInNewTab
            | SwapDirs | SwapPanels | NewTab | NewTabBackground | CloseTab | NextTab | PrevTab => {
                Category::Navigation
            }
            SelectAll
            | DeselectAll
            | SelectMask
            | DeselectMask
            | SelectSameExt
            | DeselectSameExt
            | QuickFilter
            | SortName
            | SortExt
            | SortDate
            | SortSize
            | Refresh
            | QuickView
            | CompareLists
            | HideSame
            | CopyPathToCommandLine
            | CalculateSpace => Category::Selection,
            View
            | Edit
            | NewFile
            | Copy
            | CopyInPlace
            | Pack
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
            | Properties => Category::Files,
            Help | Settings | FindFiles | Compare | SyncDirs | CommandHistory => Category::Tools,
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
    pub fn from_event(key: Key, m: Modifiers) -> Self {
        let mac = cfg!(target_os = "macos");
        let plus = matches!(key, Key::Plus | Key::Equals);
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
            name => Key::from_name(name)?,
        };
        let mut shortcut = Shortcut::key(key);
        for part in parts {
            match part {
                "Ctrl" => shortcut.ctrl = true,
                "Alt" => shortcut.alt = true,
                "Shift" => shortcut.shift = true,
                "Cmd" => shortcut.cmd = true,
                _ => return None,
            }
        }
        Some(shortcut)
    }

    /// 顯示用文字，例如 `Ctrl+Shift+F2`。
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
        out.push_str(match self.key {
            Key::ArrowLeft => "Left",
            Key::ArrowRight => "Right",
            Key::ArrowUp => "Up",
            Key::ArrowDown => "Down",
            Key::PageUp => "PgUp",
            Key::PageDown => "PgDn",
            Key::Plus => "Plus",
            Key::Minus => "Minus",
            Key::Comma => ",",
            other => other.name(),
        });
        out
    }
}

/// 快速鍵對照表；同一指令可綁多組按鍵，第一組為顯示用的主要按鍵。
#[derive(Clone, Debug)]
pub struct Keymap {
    bindings: Vec<(Shortcut, Command)>,
}

impl Default for Keymap {
    fn default() -> Self {
        use Command::*;
        let k = Shortcut::key;
        let settings_shortcut = if cfg!(target_os = "macos") {
            k(Key::Comma).cmd()
        } else {
            k(Key::Comma).ctrl()
        };
        let mut bindings = vec![
            // 導覽
            (k(Key::F1).alt(), DrivesLeft),
            (k(Key::F2).alt(), DrivesRight),
            (k(Key::ArrowLeft).alt(), Back),
            (k(Key::ArrowRight).alt(), Forward),
            (k(Key::PageUp).ctrl(), GoUp),
            (k(Key::ArrowDown).ctrl(), OpenCursor),
            (k(Key::PageDown).ctrl(), OpenCursor),
            (k(Key::ArrowUp).ctrl(), OpenInNewTab),
            (k(Key::U).ctrl(), SwapDirs),
            (k(Key::U).ctrl().shift(), SwapPanels),
            (k(Key::T).ctrl(), NewTab),
            (k(Key::T).ctrl().shift(), NewTabBackground),
            (k(Key::W).ctrl(), CloseTab),
            (k(Key::Tab).ctrl(), NextTab),
            (k(Key::Tab).ctrl().shift(), PrevTab),
            // 選取與檢視
            (k(Key::A).ctrl(), SelectAll),
            (k(Key::Plus).ctrl(), SelectAll),
            (k(Key::Minus).ctrl(), DeselectAll),
            (k(Key::Plus), SelectMask),
            (k(Key::Minus), DeselectMask),
            (k(Key::Plus).alt(), SelectSameExt),
            (k(Key::Minus).alt(), DeselectSameExt),
            (k(Key::S).ctrl(), QuickFilter),
            (k(Key::F3).ctrl(), SortName),
            (k(Key::F4).ctrl(), SortExt),
            (k(Key::F5).ctrl(), SortDate),
            (k(Key::F6).ctrl(), SortSize),
            (k(Key::F2), Refresh),
            (k(Key::R).ctrl(), Refresh),
            (k(Key::Q).ctrl(), QuickView),
            (k(Key::F2).shift(), CompareLists),
            (k(Key::F2).ctrl().shift(), HideSame),
            (k(Key::P).ctrl(), CopyPathToCommandLine),
            (k(Key::L).ctrl(), CalculateSpace),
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
            (k(Key::Enter).alt(), Properties),
            // 工具
            (k(Key::F1), Help),
            (k(Key::O).alt(), Settings),
            (settings_shortcut, Settings),
            (k(Key::F7).alt(), FindFiles),
            (k(Key::C).alt(), Compare),
            (k(Key::S).alt(), SyncDirs),
            (k(Key::F8).alt(), CommandHistory),
        ];
        // macOS 慣用 Cmd 快速鍵（附於主要按鍵之後，保留原本工具列提示與 F 鍵習慣，
        // 避開系統保留的 Cmd+Q / Cmd+H / Cmd+M）
        if cfg!(target_os = "macos") {
            bindings.extend([
                (k(Key::ArrowLeft).cmd(), Back),
                (k(Key::ArrowRight).cmd(), Forward),
                (k(Key::ArrowUp).cmd(), GoUp),
                (k(Key::ArrowDown).cmd(), OpenCursor),
                (k(Key::T).cmd(), NewTab),
                (k(Key::T).cmd().shift(), NewTabBackground),
                (k(Key::W).cmd(), CloseTab),
                (k(Key::A).cmd(), SelectAll),
                (k(Key::R).cmd(), Refresh),
                (k(Key::N).cmd().shift(), NewFolder),
                (k(Key::Backspace).cmd(), Delete),
                (k(Key::Backspace).cmd().shift(), DeletePermanently),
                (k(Key::C).cmd(), CopyFiles),
                (k(Key::X).cmd(), CutFiles),
                (k(Key::V).cmd(), PasteFiles),
                (k(Key::I).cmd(), Properties),
                (k(Key::F).cmd(), FindFiles),
            ]);
        }
        Self { bindings }
    }
}

impl Keymap {
    /// 預設表套用設定檔中的自訂值：(指令識別字, 以空白分隔的按鍵文字)。
    /// 無法辨識的指令或按鍵直接略過。
    pub fn with_overrides<'a>(overrides: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let mut keymap = Keymap::default();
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

    /// 與預設不同的指令，格式同 [`Keymap::with_overrides`]；空字串代表沒有按鍵。
    pub fn overrides(&self) -> Vec<(String, String)> {
        let defaults = Keymap::default();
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

    /// 指令恢復預設按鍵（被其他指令占用的會搶回來）。
    pub fn reset(&mut self, command: Command) {
        self.bindings.retain(|(_, c)| *c != command);
        for shortcut in Keymap::default().shortcuts(command).collect::<Vec<_>>() {
            self.add(command, shortcut);
        }
    }

    pub fn is_default(&self, command: Command) -> bool {
        self.shortcuts(command)
            .eq(Keymap::default().shortcuts(command))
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

    /// 指令的主要按鍵文字；未綁定時為空字串。
    pub fn label(&self, command: Command) -> String {
        self.shortcuts(command)
            .next()
            .map(|s| s.label())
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
                let keys: Vec<String> = self.shortcuts(*command).map(|s| s.label()).collect();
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

    #[test]
    fn every_command_listed_once_and_bound() {
        let keymap = Keymap::default();
        for (i, command) in Command::ALL.iter().enumerate() {
            assert!(
                !Command::ALL[..i].contains(command),
                "{command:?} listed twice"
            );
            assert!(
                keymap.shortcuts(*command).next().is_some(),
                "{command:?} has no default shortcut"
            );
        }
    }

    #[test]
    fn default_bindings_have_no_conflicts() {
        let keymap = Keymap::default();
        for (i, (shortcut, _)) in keymap.bindings.iter().enumerate() {
            assert!(
                !keymap.bindings[..i].iter().any(|(s, _)| s == shortcut),
                "duplicate binding {}",
                shortcut.label()
            );
        }
    }

    #[test]
    fn lookup_and_labels() {
        let keymap = Keymap::default();
        assert_eq!(
            keymap.lookup(Shortcut::key(Key::F2).ctrl().shift()),
            Some(Command::HideSame)
        );
        assert_eq!(
            keymap.lookup(Shortcut::key(Key::F2)),
            Some(Command::Refresh)
        );
        assert_eq!(keymap.label(Command::HideSame), "Ctrl+Shift+F2");
        assert_eq!(keymap.label(Command::Back), "Alt+Left");
        assert_eq!(keymap.hint(Command::Compare), "Compare (Alt+C)");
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
        let keymap = Keymap::default();
        for (shortcut, _) in &keymap.bindings {
            assert_eq!(Shortcut::parse(&shortcut.label()), Some(*shortcut));
        }
        assert_eq!(Shortcut::parse("Ctrl+Nope"), None);
    }

    #[test]
    fn overrides_round_trip_and_steal_keys() {
        let mut keymap = Keymap::default();
        assert_eq!(
            keymap.add(Command::RenameInPlace, Shortcut::key(Key::F2)),
            Some(Command::Refresh)
        );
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
        let loaded =
            Keymap::with_overrides(overrides.iter().map(|(a, b)| (a.as_str(), b.as_str())));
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
        let cmd = Modifiers::MAC_CMD;
        let cmd_shift = Modifiers::MAC_CMD | Modifiers::SHIFT;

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
        assert_eq!(
            keymap.lookup(Shortcut::from_event(Key::Backspace, cmd_shift)),
            Some(Command::DeletePermanently)
        );
        assert_eq!(
            keymap.lookup(Shortcut::from_event(Key::F, cmd)),
            Some(Command::FindFiles)
        );
        assert_eq!(
            keymap.lookup(Shortcut::from_event(Key::N, cmd_shift)),
            Some(Command::NewFolder)
        );
        // 主要顯示按鍵維持原本設定，不影響工具列與按鈕提示
        assert_eq!(keymap.label(Command::Delete), "F8");
        assert_eq!(keymap.label(Command::CopyFiles), "Ctrl+C");
    }
}
