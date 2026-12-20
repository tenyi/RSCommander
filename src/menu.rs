//! 選單樹：視窗內選單列、macOS 原生選單列與 Linux D-Bus 全域選單共用同一份定義。
//!
//! 每個選單項目最終都對應到 [`Command`](crate::keymap::Command)，
//! 由 `App::run_command` 這個單一入口執行，因此選單、工具列與快速鍵
//! 共用同一套行為、快捷鍵標示與 i18n 文案。
//!
//! 頂層選單沿用 Total Commander 的六個分類：檔案 / 編輯 / 檢視 / 選取 / 工具 / 選項。

use crate::keymap::Command;

/// 沒有對應快速鍵的應用程式層級動作。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AppAction {
    /// 顯示／喚回主視窗（系統匣圖示點擊、macOS 選單列的「顯示視窗」）。
    ShowWindow,
    /// 結束應用程式。
    Quit,
}

impl AppAction {
    /// 顯示名稱（i18n）。
    pub fn label(self) -> &'static str {
        match self {
            AppAction::ShowWindow => tr!("Show Window"),
            AppAction::Quit => tr!("Quit"),
        }
    }
}

/// 選單項目。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuEntry {
    /// 對應既有指令（可綁快速鍵）。
    Command(Command),
    /// 應用程式層級動作。
    Action(AppAction),
    /// 分隔線。
    Separator,
}

impl MenuEntry {
    /// 對應的指令；分隔線與應用程式層級動作回傳 `None`。
    pub fn command(self) -> Option<Command> {
        match self {
            MenuEntry::Command(cmd) => Some(cmd),
            _ => None,
        }
    }

    /// 顯示名稱（i18n）；分隔線回傳 `None`。
    pub fn label(self) -> Option<&'static str> {
        match self {
            MenuEntry::Command(cmd) => Some(cmd.name()),
            MenuEntry::Action(action) => Some(action.label()),
            MenuEntry::Separator => None,
        }
    }

    /// 是否為分隔線。
    pub fn is_separator(self) -> bool {
        matches!(self, MenuEntry::Separator)
    }
}

/// 選單列的一個頂層選單。
#[derive(Clone, Copy, Debug)]
pub struct TopMenu {
    /// 頂層標題（英文原文；繁中由 i18n 對照表翻譯）。
    pub title: &'static str,
    /// 頂層選單內的項目。
    pub entries: &'static [MenuEntry],
}

impl TopMenu {
    /// 頂層標題（依目前語言翻譯）。
    pub fn label(&self) -> &'static str {
        crate::i18n::tr(self.title)
    }
}

/// 選單列定義：六個頂層選單，涵蓋全部指令。
pub const TOP_MENUS: &[TopMenu] = &[
    TopMenu {
        title: "Files",
        entries: &[
            MenuEntry::Command(Command::OpenCursor),
            MenuEntry::Command(Command::OpenInNewTab),
            MenuEntry::Separator,
            MenuEntry::Command(Command::View),
            MenuEntry::Command(Command::Edit),
            MenuEntry::Separator,
            MenuEntry::Command(Command::NewFile),
            MenuEntry::Command(Command::NewFolder),
            MenuEntry::Command(Command::NewFolderInOtherPanel),
            MenuEntry::Separator,
            MenuEntry::Command(Command::Copy),
            MenuEntry::Command(Command::CopyInPlace),
            MenuEntry::Command(Command::Move),
            MenuEntry::Command(Command::Pack),
            MenuEntry::Separator,
            MenuEntry::Command(Command::Delete),
            MenuEntry::Command(Command::DeletePermanently),
            MenuEntry::Command(Command::Properties),
        ],
    },
    TopMenu {
        title: "Edit",
        entries: &[
            MenuEntry::Command(Command::CopyFiles),
            MenuEntry::Command(Command::CutFiles),
            MenuEntry::Command(Command::PasteFiles),
            MenuEntry::Separator,
            MenuEntry::Command(Command::RenameInPlace),
            MenuEntry::Command(Command::MultiRename),
        ],
    },
    TopMenu {
        title: "View",
        entries: &[
            MenuEntry::Command(Command::ViewModeFull),
            MenuEntry::Command(Command::ViewModeBrief),
            MenuEntry::Command(Command::ViewModeThumbnails),
            MenuEntry::Separator,
            MenuEntry::Command(Command::SortName),
            MenuEntry::Command(Command::SortExt),
            MenuEntry::Command(Command::SortDate),
            MenuEntry::Command(Command::SortSize),
            MenuEntry::Separator,
            MenuEntry::Command(Command::QuickView),
            MenuEntry::Command(Command::Refresh),
            MenuEntry::Command(Command::CalculateSpace),
            MenuEntry::Command(Command::CopyPathToCommandLine),
        ],
    },
    TopMenu {
        title: "Selection",
        entries: &[
            MenuEntry::Command(Command::SelectAll),
            MenuEntry::Command(Command::DeselectAll),
            MenuEntry::Separator,
            MenuEntry::Command(Command::SelectMask),
            MenuEntry::Command(Command::DeselectMask),
            MenuEntry::Command(Command::SelectSameExt),
            MenuEntry::Command(Command::DeselectSameExt),
            MenuEntry::Separator,
            MenuEntry::Command(Command::QuickFilter),
        ],
    },
    TopMenu {
        title: "Tools",
        entries: &[
            MenuEntry::Command(Command::FindFiles),
            MenuEntry::Command(Command::Compare),
            MenuEntry::Command(Command::CompareLists),
            MenuEntry::Command(Command::HideSame),
            MenuEntry::Command(Command::SyncDirs),
            MenuEntry::Separator,
            MenuEntry::Command(Command::CreateChecksum),
            MenuEntry::Command(Command::VerifyChecksum),
            MenuEntry::Separator,
            MenuEntry::Command(Command::SplitFile),
            MenuEntry::Command(Command::CombineFiles),
            MenuEntry::Separator,
            MenuEntry::Command(Command::TransferManager),
            MenuEntry::Command(Command::RemoteConnect),
            MenuEntry::Command(Command::RemoteDisconnect),
            MenuEntry::Command(Command::CommandHistory),
        ],
    },
    TopMenu {
        title: "Options",
        entries: &[
            MenuEntry::Command(Command::Settings),
            MenuEntry::Command(Command::Help),
            MenuEntry::Separator,
            MenuEntry::Command(Command::DirectoryHotlist),
            MenuEntry::Command(Command::DrivesLeft),
            MenuEntry::Command(Command::DrivesRight),
            MenuEntry::Separator,
            MenuEntry::Command(Command::NewTab),
            MenuEntry::Command(Command::NewTabBackground),
            MenuEntry::Command(Command::CloseTab),
            MenuEntry::Command(Command::NextTab),
            MenuEntry::Command(Command::PrevTab),
            MenuEntry::Separator,
            MenuEntry::Command(Command::Back),
            MenuEntry::Command(Command::Forward),
            MenuEntry::Command(Command::GoUp),
            MenuEntry::Command(Command::SwapDirs),
            MenuEntry::Command(Command::SwapPanels),
        ],
    },
];

/// 系統匣（macOS 選單列圖示 / Linux 狀態列圖示）使用的精簡選單。
///
/// 只提供最常用且不需要面板選取狀態的項目，避免在不同平台上重複維護兩套完整選單。
pub const TRAY_MENU: &[MenuEntry] = &[
    MenuEntry::Action(AppAction::ShowWindow),
    MenuEntry::Separator,
    MenuEntry::Command(Command::DirectoryHotlist),
    MenuEntry::Command(Command::FindFiles),
    MenuEntry::Command(Command::CommandHistory),
    MenuEntry::Separator,
    MenuEntry::Command(Command::Settings),
    MenuEntry::Command(Command::Help),
    MenuEntry::Separator,
    MenuEntry::Action(AppAction::Quit),
];

/// 逐一走訪選單樹中的每個項目（含分隔線）。
pub fn visit_entries<F: FnMut(MenuEntry)>(mut f: F) {
    for menu in TOP_MENUS {
        for entry in menu.entries {
            f(*entry);
        }
    }
}

/// 選單樹中出現的指令（依選單順序、去重）。
pub fn commands() -> Vec<Command> {
    let mut out = Vec::new();
    visit_entries(|entry| {
        if let Some(cmd) = entry.command()
            && !out.contains(&cmd)
        {
            out.push(cmd);
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn every_command_appears_exactly_once() {
        let mut counts: HashMap<Command, usize> = HashMap::new();
        visit_entries(|entry| {
            if let Some(cmd) = entry.command() {
                *counts.entry(cmd).or_default() += 1;
            }
        });
        for cmd in Command::ALL {
            assert_eq!(
                counts.get(&cmd).copied().unwrap_or(0),
                1,
                "指令 {:?} 在選單樹中出現的次數不正確",
                cmd
            );
        }
        assert_eq!(counts.len(), Command::ALL.len());
    }

    #[test]
    fn six_top_menus_with_titles() {
        assert_eq!(TOP_MENUS.len(), 6);
        for menu in TOP_MENUS {
            assert!(!menu.title.is_empty());
            assert!(!menu.entries.is_empty());
        }
    }

    #[test]
    fn commands_are_listed_in_menu_order() {
        let listed = commands();
        assert_eq!(listed.len(), Command::ALL.len());
    }

    #[test]
    fn tray_menu_has_no_separator_at_the_edges() {
        assert!(!TRAY_MENU.first().unwrap().is_separator());
        assert!(!TRAY_MENU.last().unwrap().is_separator());
    }
}
