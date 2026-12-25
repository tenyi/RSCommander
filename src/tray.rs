//! 系統匣圖示（Windows 通知區域 / macOS 選單列圖示 / Linux 狀態列圖示）。
//!
//! - Windows：`tray-icon` 使用 Win32 `Shell_NotifyIconW`，右鍵顯示原生彈出選單，
//!   左鍵或雙擊還原並聚焦主視窗。
//! - macOS：`tray-icon` 使用 AppKit 的 `NSStatusItem`，選單為原生 `NSMenu`。
//! - Linux：`tray-icon` 的 KSNI（StatusNotifierItem）後端，選單透過
//!   `com.canonical.dbusmenu` 匯出，不需要 GTK。
//!
//! 圖示沿用應用程式圖示（`icons::app_icon_data`），選單項目定義與
//! `crate::menu::TRAY_MENU` 共用。

use std::collections::HashMap;

use muda::{Menu, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::core::config::AppIconStyle;
use crate::icons;
use crate::menu::{MenuEntry, TRAY_MENU};

/// 系統匣圖示。欄位存在的目的是讓圖示與選單在程式結束前保持存活。
pub struct Tray {
    icon: TrayIcon,
}

impl Tray {
    /// 即時更新系統匣圖示樣式（例如在設定畫面切換 App Icon 後）。
    pub fn set_icon(&self, icon_style: AppIconStyle) {
        if let Some(icon) = build_icon(icon_style) {
            let _ = self.icon.set_icon(Some(icon));
        }
    }

    /// 依目前介面語言重建系統匣選單並回傳新的項目 ID 對照表。
    pub fn rebuild_menu(&self) -> HashMap<String, MenuEntry> {
        let (menu, actions) = build_menu();
        self.icon.set_menu(Some(Box::new(menu)));
        actions
    }
}

/// 判斷系統匣點擊事件是否應還原並聚焦主視窗（Windows 慣例：左鍵放開或左鍵雙擊）。
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn is_activate_event(event: &TrayIconEvent) -> bool {
    matches!(
        event,
        TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } | TrayIconEvent::DoubleClick {
            button: MouseButton::Left,
            ..
        }
    )
}

fn build_icon(icon_style: AppIconStyle) -> Option<Icon> {
    let icon_data = icons::app_icon_data(icon_style, 64);
    Icon::from_rgba(icon_data.rgba, icon_data.width, icon_data.height).ok()
}

/// 建立系統匣圖示與選單。
///
/// 回傳 `(圖示, 項目 ID → 應用程式動作)`；點擊事件由呼叫端透過 muda 的
/// 全域事件接收器取出並交給主迴圈執行。
pub fn install(icon_style: AppIconStyle) -> Option<(Tray, HashMap<String, MenuEntry>)> {
    let icon = build_icon(icon_style)?;
    let (menu, actions) = build_menu();
    let builder = TrayIconBuilder::new()
        // 固定 ID：桌面環境的系統匣以 ID 記住「釘選」狀態，ID 變動就會失去釘選。
        .with_id("rscommander")
        .with_menu(Box::new(menu))
        .with_icon(icon)
        .with_tooltip("RSCommander")
        // macOS 慣例是左鍵開啟選單；Windows 慣例是右鍵開啟選單、左鍵顯示主視窗。
        .with_menu_on_left_click(cfg!(target_os = "macos"));
    // Linux 的標題只供桌面環境辨識；macOS 會把它顯示在圖示旁，擠掉選單列空間。
    #[cfg(target_os = "linux")]
    let builder = builder.with_title("RSCommander");
    let tray = builder.build().ok()?;
    Some((Tray { icon: tray }, actions))
}

/// 建立系統匣選單。
fn build_menu() -> (Menu, HashMap<String, MenuEntry>) {
    let menu = Menu::new();
    let mut actions: HashMap<String, MenuEntry> = HashMap::new();
    for entry in TRAY_MENU {
        match *entry {
            MenuEntry::Separator => {
                let _ = menu.append(&PredefinedMenuItem::separator());
            }
            MenuEntry::Command(cmd) => {
                let id = format!("tray.command.{}", cmd.id());
                let item = MenuItem::with_id(&id, cmd.name(), true, None);
                actions.insert(id, MenuEntry::Command(cmd));
                let _ = menu.append(&item);
            }
            MenuEntry::Action(action) => {
                let id = format!("tray.action.{action:?}");
                let item = MenuItem::with_id(&id, action.label(), true, None);
                actions.insert(id, MenuEntry::Action(action));
                let _ = menu.append(&item);
            }
        }
    }
    (menu, actions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tray_icon::dpi::PhysicalPosition;
    use tray_icon::{Rect, TrayIconId};

    #[test]
    fn activate_event_matches_left_click_release_and_double_click() {
        let id = TrayIconId::new("rscommander");
        let position = PhysicalPosition::new(0.0, 0.0);
        let rect = Rect::default();

        assert!(is_activate_event(&TrayIconEvent::Click {
            id: id.clone(),
            position,
            rect,
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            activation_token: None,
        }));
        assert!(is_activate_event(&TrayIconEvent::DoubleClick {
            id: id.clone(),
            position,
            rect,
            button: MouseButton::Left,
        }));
        assert!(!is_activate_event(&TrayIconEvent::Click {
            id: id.clone(),
            position,
            rect,
            button: MouseButton::Left,
            button_state: MouseButtonState::Down,
            activation_token: None,
        }));
        assert!(!is_activate_event(&TrayIconEvent::Click {
            id: id.clone(),
            position,
            rect,
            button: MouseButton::Right,
            button_state: MouseButtonState::Up,
            activation_token: None,
        }));
        assert!(!is_activate_event(&TrayIconEvent::Move {
            id,
            position,
            rect,
        }));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn build_menu_registers_all_non_separator_entries() {
        let (_menu, actions) = build_menu();
        let expected = TRAY_MENU
            .iter()
            .filter(|e| !matches!(e, MenuEntry::Separator))
            .count();
        assert_eq!(actions.len(), expected);
        assert!(
            actions
                .values()
                .any(|e| matches!(e, MenuEntry::Action(crate::menu::AppAction::ShowWindow)))
        );
        assert!(
            actions
                .values()
                .any(|e| matches!(e, MenuEntry::Action(crate::menu::AppAction::Quit)))
        );
    }
}
