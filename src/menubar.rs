//! 視窗內選單列（Linux / Windows）。
//!
//! macOS 由原生 NSMenu 取代（見 menu_macos 模組），此模組只負責其他平台的
//! 視窗內選單列。項目定義與原生選單、D-Bus 全域選單共用 crate::menu。

use eframe::egui::{self, RichText};

use crate::core::config::ViewMode;
use crate::keymap::{Command, Keymap};
use crate::menu::{MenuEntry, TOP_MENUS};

/// 選單列繪製時需要的應用程式狀態。
pub struct MenubarState<'a> {
    /// 快捷鍵對照表（用於顯示每個項目的快捷鍵）。
    pub keymap: &'a Keymap,
    /// 作用中面板的檢視模式（用於打勾記號）。
    pub active_view_mode: ViewMode,
    /// 是否顯示隱藏檔（用於「顯示隱藏檔」打勾記號）。
    pub show_hidden: bool,
    /// 是否資料夾優先排序（用於「資料夾優先」打勾記號）。
    pub dirs_first: bool,
    /// 指令目前不能執行的原因；可以執行時回傳 `None`。
    pub disabled_reason: &'a dyn Fn(Command) -> Option<String>,
}

/// 該指令在目前檢視模式下是否為作用中的狀態（顯示打勾記號）。
fn is_active(cmd: Command, mode: ViewMode) -> bool {
    match cmd {
        Command::ViewModeFull => mode == ViewMode::Full,
        Command::ViewModeBrief => mode == ViewMode::Brief,
        Command::ViewModeThumbnails => mode == ViewMode::Thumbnails,
        _ => false,
    }
}

/// 繪製選單列，回傳被點選的項目（沒有人點選時回傳 None）。
///
/// 目前不能執行的項目會變灰，滑鼠停留時顯示原因。
pub fn draw(ui: &mut egui::Ui, state: &MenubarState<'_>) -> Option<MenuEntry> {
    let mut picked = None;
    egui::MenuBar::new().ui(ui, |ui| {
        for menu in TOP_MENUS {
            ui.menu_button(menu.label(), |ui| {
                for entry in menu.entries {
                    match *entry {
                        MenuEntry::Separator => {
                            ui.separator();
                        }
                        MenuEntry::Command(cmd) => {
                            let shortcut = state.keymap.label(cmd);
                            let active = is_active(cmd, state.active_view_mode)
                                || (cmd == Command::ToggleShowHidden && state.show_hidden)
                                || (cmd == Command::ToggleDirsFirst && state.dirs_first);
                            let disabled = (state.disabled_reason)(cmd);
                            let response =
                                item_row(ui, cmd.name(), &shortcut, active, disabled.as_deref());
                            if response.clicked() {
                                picked = Some(MenuEntry::Command(cmd));
                                ui.close();
                            }
                        }
                        MenuEntry::Action(action) => {
                            let response = item_row(ui, action.label(), "", false, None);
                            if response.clicked() {
                                picked = Some(MenuEntry::Action(action));
                                ui.close();
                            }
                        }
                    }
                }
            });
        }
    });
    picked
}

/// 選單列中的一個項目：左側名稱、右側快捷鍵、目前狀態以選取樣式表示。
///
/// 快捷鍵交給 `Button::shortcut_text` 在同一列右側繪製；若另外用 layout 放，
/// 會在垂直選單中獨佔一列，把每個項目的高度撐成兩倍。
/// 打勾狀態也不手畫「✓」字元：內建字型沒有該字形，缺字時 egui 會 panic。
fn item_row(
    ui: &mut egui::Ui,
    label: &str,
    shortcut: &str,
    active: bool,
    disabled: Option<&str>,
) -> egui::Response {
    let mut button = egui::Button::selectable(active, label).min_size(egui::vec2(160.0, 0.0));
    if !shortcut.is_empty() {
        button = button.shortcut_text(RichText::new(shortcut).weak().small());
    }
    let response = ui.add_enabled(disabled.is_none(), button);
    match disabled {
        Some(reason) => response.on_disabled_hover_text(reason),
        None => response,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::Keymap;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use std::cell::RefCell;
    use std::rc::Rc;

    type Picked = Rc<RefCell<Option<MenuEntry>>>;

    fn harness(mode: ViewMode) -> (Harness<'static>, Picked) {
        harness_with(mode, |_| None)
    }

    fn harness_with(
        mode: ViewMode,
        disabled_reason: fn(Command) -> Option<String>,
    ) -> (Harness<'static>, Picked) {
        let picked: Picked = Rc::new(RefCell::new(None));
        let sink = picked.clone();
        let harness = Harness::new_ui(move |ui| {
            let state = MenubarState {
                keymap: &Keymap::default(),
                active_view_mode: mode,
                show_hidden: false,
                dirs_first: true,
                disabled_reason: &disabled_reason,
            };
            if let Some(entry) = draw(ui, &state) {
                *sink.borrow_mut() = Some(entry);
            }
        });
        (harness, picked)
    }

    /// 項目的無障礙標籤：名稱後面接快捷鍵（沒有快捷鍵時只有名稱）。
    fn item_label(cmd: Command) -> String {
        let shortcut = Keymap::default().label(cmd);
        if shortcut.is_empty() {
            cmd.name().to_string()
        } else {
            format!("{} {}", cmd.name(), shortcut)
        }
    }

    fn open_menu(harness: &mut Harness<'static>, index: usize) {
        harness.run();
        let title = TOP_MENUS[index].label();
        harness
            .get_by_role_and_label(egui::Role::Button, title)
            .click();
        harness.run();
    }

    #[test]
    fn menu_bar_opens_top_menu_with_command_items() {
        let (mut harness, _) = harness(ViewMode::Full);
        open_menu(&mut harness, 0);
        harness.get_by_role_and_label(egui::Role::Button, &item_label(Command::OpenCursor));
    }

    #[test]
    fn every_top_menu_is_on_the_bar() {
        let (mut harness, _) = harness(ViewMode::Full);
        harness.run();
        for menu in TOP_MENUS {
            harness.get_by_role_and_label(egui::Role::Button, menu.label());
        }
    }

    #[test]
    fn clicking_enabled_command_reports_it() {
        let (mut harness, picked) = harness(ViewMode::Full);
        open_menu(&mut harness, 0);
        harness
            .get_by_role_and_label(egui::Role::Button, &item_label(Command::NewFolder))
            .click();
        harness.run();
        assert_eq!(
            *picked.borrow(),
            Some(MenuEntry::Command(Command::NewFolder))
        );
    }

    #[test]
    fn disabled_command_cannot_be_picked_and_explains_why() {
        let (mut harness, picked) = harness_with(ViewMode::Full, |cmd| {
            (cmd == Command::Delete).then(|| "No target".to_string())
        });
        open_menu(&mut harness, 0);
        let label = item_label(Command::Delete);
        let delete = harness.get_by_role_and_label(egui::Role::Button, &label);
        assert!(delete.accesskit_node().is_disabled());
        delete.hover();
        // 提示要停留一段時間才會出現。
        harness.run_steps(60);
        harness.get_by_label("No target");
        harness
            .get_by_role_and_label(egui::Role::Button, &label)
            .click();
        harness.run();
        assert_eq!(*picked.borrow(), None);
    }

    #[test]
    fn available_command_is_clickable() {
        let (mut harness, picked) = harness(ViewMode::Full);
        open_menu(&mut harness, 0);
        let label = item_label(Command::Delete);
        let delete = harness.get_by_role_and_label(egui::Role::Button, &label);
        assert!(!delete.accesskit_node().is_disabled());
        delete.click();
        harness.run();
        assert_eq!(*picked.borrow(), Some(MenuEntry::Command(Command::Delete)));
    }

    #[test]
    fn current_view_mode_is_selected() {
        let (mut harness, _) = harness(ViewMode::Brief);
        open_menu(&mut harness, 2);
        let selected = |harness: &Harness<'static>, cmd: Command| {
            harness
                .get_by_role_and_label(egui::Role::Button, &item_label(cmd))
                .accesskit_node()
                .toggled()
        };
        assert_eq!(
            selected(&harness, Command::ViewModeBrief),
            Some(egui::accesskit::Toggled::True)
        );
        assert_ne!(
            selected(&harness, Command::ViewModeFull),
            Some(egui::accesskit::Toggled::True)
        );
    }

    #[test]
    fn folders_first_shows_its_state() {
        let (mut harness, _) = harness(ViewMode::Full);
        open_menu(&mut harness, 2);
        assert_eq!(
            harness
                .get_by_role_and_label(egui::Role::Button, &item_label(Command::ToggleDirsFirst))
                .accesskit_node()
                .toggled(),
            Some(egui::accesskit::Toggled::True)
        );
    }

    #[test]
    fn menu_items_stack_without_extra_rows_for_shortcuts() {
        // 快捷鍵必須與項目同列；若獨佔一列，相鄰項目的間距會被撐大。
        let (mut harness, _) = harness(ViewMode::Full);
        open_menu(&mut harness, 0);
        let a = harness
            .get_by_role_and_label(egui::Role::Button, &item_label(Command::Copy))
            .rect();
        let b = harness
            .get_by_role_and_label(egui::Role::Button, &item_label(Command::CopyInPlace))
            .rect();
        let pitch = b.top() - a.top();
        assert!(
            pitch < a.height() * 1.8,
            "相鄰項目間距 {pitch} 過大（項目高 {}），快捷鍵疑似另起一列",
            a.height()
        );
    }

    #[test]
    fn is_active_only_matches_current_view_mode() {
        assert!(is_active(Command::ViewModeFull, ViewMode::Full));
        assert!(!is_active(Command::ViewModeFull, ViewMode::Brief));
        assert!(is_active(Command::ViewModeThumbnails, ViewMode::Thumbnails));
        assert!(!is_active(Command::Refresh, ViewMode::Full));
    }
}
