//! macOS 原生選單列（NSMenu）。
//!
//! 以 muda 建立 `NSMenu` 並掛到 `NSApp`，螢幕最上方就會出現系統選單列
//! （含 Apple 應用程式選單與六個頂層選單）。
//!
//! 只有 App 層級的項目綁 ⌘ 等價鍵（⌘Q 結束、⌘, 設定）；其餘快捷鍵仍由
//! egui 處理，避免 AppKit 吃掉按鍵後文字框無法複製貼上。

use std::collections::{HashMap, HashSet};

use muda::about_metadata::AboutMetadata;
use muda::accelerator::{Accelerator, Code, Modifiers};
use muda::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};

use crate::core::config::ViewMode;
use crate::keymap::Command;
use crate::menu::{AppAction, MenuEntry, TOP_MENUS};

/// 已安裝到 `NSApp` 的原生選單列。
pub struct NativeMenu {
    /// 選單本體：muda 的 `Menu` 被 drop 時會清掉 NSMenu 的項目，須保持存活。
    _menu: Menu,
    /// 三種檢視模式的打勾項目。
    view_mode_items: HashMap<ViewMode, CheckMenuItem>,
    /// 其餘指令項目，用來更新啟用狀態。
    command_items: Vec<(Command, MenuItem)>,
}

impl NativeMenu {
    /// 更新檢視模式項目的打勾狀態。
    pub fn set_view_mode(&self, mode: ViewMode) {
        for (view_mode, item) in &self.view_mode_items {
            item.set_checked(*view_mode == mode);
        }
    }

    /// 停用目前不能執行的指令，其餘啟用；檢視模式一律可用。
    pub fn set_disabled(&self, disabled: HashSet<Command>) {
        for (cmd, item) in &self.command_items {
            let enabled = !disabled.contains(cmd);
            if item.is_enabled() != enabled {
                item.set_enabled(enabled);
            }
        }
    }
}

/// 指令對應的檢視模式（僅三種檢視模式指令）。
fn view_mode_of(cmd: Command) -> Option<ViewMode> {
    match cmd {
        Command::ViewModeFull => Some(ViewMode::Full),
        Command::ViewModeBrief => Some(ViewMode::Brief),
        Command::ViewModeThumbnails => Some(ViewMode::Thumbnails),
        _ => None,
    }
}

/// 建立並安裝原生選單列（只能在主執行緒呼叫）。
///
/// 回傳 `(選單列, 項目 ID → 應用程式動作)`。
pub fn install(version: &str) -> Option<(NativeMenu, HashMap<String, MenuEntry>)> {
    let mut actions: HashMap<String, MenuEntry> = HashMap::new();
    let mut view_mode_items: HashMap<ViewMode, CheckMenuItem> = HashMap::new();
    let mut command_items = Vec::new();
    let menu = Menu::new();

    // Apple 應用程式選單：關於 / 設定 / 結束。
    let app_menu = Submenu::new("RSCommander", true);
    let about = PredefinedMenuItem::about(
        Some("About RSCommander"),
        Some(AboutMetadata {
            name: Some("RSCommander".to_string()),
            version: Some(version.to_string()),
            ..Default::default()
        }),
    );
    let _ = app_menu.append(&about);
    let _ = app_menu.append(&PredefinedMenuItem::separator());
    let settings_id = "app.settings";
    let settings = MenuItem::with_id(
        settings_id,
        "Settings\u{2026}",
        true,
        Some(Accelerator::new(Modifiers::META, Code::Comma)),
    );
    actions.insert(
        settings_id.to_string(),
        MenuEntry::Command(Command::Settings),
    );
    let _ = app_menu.append(&settings);
    let _ = app_menu.append(&PredefinedMenuItem::separator());
    let quit_id = "app.quit";
    let quit = MenuItem::with_id(
        quit_id,
        "Quit RSCommander",
        true,
        Some(Accelerator::new(Modifiers::META, Code::KeyQ)),
    );
    actions.insert(quit_id.to_string(), MenuEntry::Action(AppAction::Quit));
    let _ = app_menu.append(&quit);
    let _ = menu.append(&app_menu);

    // 六個頂層選單。
    for top in TOP_MENUS {
        let submenu = Submenu::new(top.label(), true);
        for entry in top.entries {
            match *entry {
                MenuEntry::Separator => {
                    let _ = submenu.append(&PredefinedMenuItem::separator());
                }
                MenuEntry::Command(cmd) => {
                    let id = format!("menu.command.{}", cmd.id());
                    // 檢視模式做成可打勾項目，與作用中面板的檢視模式同步。
                    if let Some(mode) = view_mode_of(cmd) {
                        let item = CheckMenuItem::with_id(&id, cmd.name(), true, false, None);
                        view_mode_items.insert(mode, item.clone());
                        let _ = submenu.append(&item);
                    } else {
                        let item = MenuItem::with_id(&id, cmd.name(), true, None);
                        let _ = submenu.append(&item);
                        command_items.push((cmd, item));
                    }
                    actions.insert(id, MenuEntry::Command(cmd));
                }
                MenuEntry::Action(action) => {
                    let id = format!("menu.action.{action:?}");
                    let item = MenuItem::with_id(&id, action.label(), true, None);
                    actions.insert(id, MenuEntry::Action(action));
                    let _ = submenu.append(&item);
                }
            }
        }
        let _ = menu.append(&submenu);
    }

    menu.init_for_nsapp();
    Some((
        NativeMenu {
            _menu: menu,
            view_mode_items,
            command_items,
        },
        actions,
    ))
}
